//! Join downloads and collection restore: fetch referenced assets before audio,
//! receive each verified original with its portable after-images, then commit
//! identity mappings and restored playlist/collection records together.

use super::super::compare::DownloadItem;
use super::super::manifest::LocalManifest;
use super::super::remote::{RemoteManifest, RemoteSong};
use super::super::support::lyrics_text;
use super::super::JoinError;
use super::Join;
use crate::application::object_store::identity::Evidence;
use crate::application::object_store::receive::{self, Receiver};
use crate::application::object_store::{Catalog, ObjectKey};
use crate::application::ports::object_store::StoreError;
use crate::application::ports::LibraryDurabilityPort;
use crate::domain::library::durability::{
    ChangeOrigin, DurableResource, ExpectedRecord, LibraryBatch, LibraryReplay,
};
use crate::domain::library::{
    FavoriteRecord, HybridLogicalClock, OverrideRecord, PlayStatsRecord, PlaylistItemRecord,
    PlaylistRecord, PortableAssetReference, PortableRecord, PortableRecordEnvelope, SongRecord,
};
use crate::domain::object_store::identity::{Audio, Basis, IdentityMap, Mapping, Status};
use crate::domain::object_store::journal::{Body, Fact, Recovery, Scope};
use crate::domain::object_store::repair::{RepairFailure, RepairReason};
use crate::domain::object_store::{Head, Kind, Record, ResourceKind};
use crate::Revision;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

impl Join<'_> {
    /// Download referenced images and lyrics before audio batches so restored
    /// records can carry playlist covers and lyrics. Verified local assets are
    /// reused; missing or corrupt remote assets are retained as repair context.
    #[allow(clippy::too_many_lines)] // One ordered asset download plan.
    pub(super) fn download_assets(
        &self,
        scope: Scope,
        missing: &mut Vec<super::MissingOriginal>,
    ) -> Result<(), JoinError> {
        let durable = self.durable()?;
        let replay = durable.recover(self.root)?;
        let catalog = Catalog::load(self.version)?;
        let journal = self.journal(scope);
        let recovery = Recovery::read(scope, replay.states())?
            .ok_or_else(|| JoinError::Invalid("bound recovery is missing".into()))?;
        journal.authorize(&recovery)?;
        let head = catalog.snapshot().head.clone();
        let mut referenced = BTreeSet::new();
        for record in catalog.records() {
            match record {
                Record::Song { lyrics, cover, .. } | Record::Overlay { lyrics, cover, .. } => {
                    referenced.extend(lyrics.iter().copied());
                    referenced.extend(cover.iter().copied());
                }
                Record::Playlist { cover, .. } => referenced.extend(cover.iter().copied()),
                Record::ArtistCover {
                    cover: crate::domain::object_store::Cover::Set { image },
                    ..
                } => {
                    referenced.insert(*image);
                }
                _ => (),
            }
        }
        for digest in referenced {
            let Some(Record::Resource { resource }) = catalog.get(ObjectKey::resource(digest))
            else {
                return Err(JoinError::Invalid(
                    "referenced asset resource is absent".into(),
                ));
            };
            if !matches!(resource.kind, ResourceKind::Image | ResourceKind::Lyrics) {
                return Err(JoinError::Invalid(
                    "referenced asset resource has another kind".into(),
                ));
            }
            let hash = digest.to_string();
            if let Some(bytes) = durable.read_asset(self.root, &hash)? {
                if bytes.len() as u64 == resource.byte_len {
                    continue;
                }
                return Err(JoinError::Invalid(
                    "local asset contradicts the shared resource".into(),
                ));
            }
            let operation = Uuid::new_v5(
                &scope.local.as_uuid(),
                format!("echo.join.asset.{digest}").as_bytes(),
            );
            let mut batch = LibraryBatch::new(operation, scope.local, ChangeOrigin::Remote, vec![]);
            batch.resources.push(DurableResource {
                relative_path: format!("echo/assets/{hash}"),
                content_hash: hash,
                byte_length: resource.byte_len,
            });
            batch
                .validate()
                .map_err(|_| JoinError::Invalid("invalid asset download batch".into()))?;
            let receiver = Receiver {
                journal: &journal,
                libraries: self.libraries,
                files: self.files,
                store: self.content,
            };
            match receiver.receive(resource, &batch) {
                Ok(_) => (),
                Err(receive::Error::Store(error @ (StoreError::Missing | StoreError::Invalid))) => {
                    let reason = if error == StoreError::Missing {
                        RepairReason::Missing
                    } else {
                        RepairReason::Corrupt
                    };
                    let failure = RepairFailure::for_resource(
                        head.library_id,
                        head.generation,
                        head.version,
                        resource,
                        reason,
                    )
                    .map_err(|_| JoinError::Invalid("invalid repair failure context".into()))?;
                    missing.push(super::MissingOriginal {
                        local: None,
                        shared: None,
                        audio: None,
                        path: None,
                        failure: Some(failure),
                    });
                }
                Err(error) => return Err(JoinError::Receive(error)),
            }
        }
        Ok(())
    }

    pub(super) fn download_all(
        &self,
        scope: Scope,
        downloads: &[DownloadItem],
        missing: &mut Vec<super::MissingOriginal>,
    ) -> Result<Vec<DownloadItem>, JoinError> {
        let durable = self.durable()?;
        let replay = durable.recover(self.root)?;
        let catalog = Catalog::load(self.version)?;
        let remote = RemoteManifest::read(&catalog)?;
        let journal = self.journal(scope);
        let recovery = Recovery::read(scope, replay.states())?
            .ok_or_else(|| JoinError::Invalid("bound recovery is missing".into()))?;
        journal.authorize(&recovery)?;
        let mut succeeded = Vec::new();
        for item in downloads {
            let Some(remote_song) = remote.songs.get(&item.shared).cloned() else {
                return Err(JoinError::Invalid(
                    "download song is absent remotely".into(),
                ));
            };
            let Some(Record::Resource { resource }) =
                catalog.get(ObjectKey::resource(item.audio.digest))
            else {
                return Err(JoinError::Invalid(
                    "download audio resource is absent".into(),
                ));
            };
            if resource.kind != ResourceKind::Audio
                || resource.byte_len != item.audio.byte_len
                || resource.songs.binary_search(&item.shared).is_err()
            {
                return Err(JoinError::Invalid(
                    "download resource contradicts song".into(),
                ));
            }
            let batch = self.download_batch(scope, item, &remote_song, &catalog, durable)?;
            let receiver = Receiver {
                journal: &journal,
                libraries: self.libraries,
                files: self.files,
                store: self.content,
            };
            match receiver.receive(resource, &batch) {
                Ok(_) => succeeded.push(item.clone()),
                Err(receive::Error::Store(error @ (StoreError::Missing | StoreError::Invalid))) => {
                    let reason = if error == StoreError::Missing {
                        RepairReason::Missing
                    } else {
                        RepairReason::Corrupt
                    };
                    let head = &catalog.snapshot().head;
                    let failure = RepairFailure::for_resource(
                        head.library_id,
                        head.generation,
                        head.version,
                        resource,
                        reason,
                    )
                    .map_err(|_| JoinError::Invalid("invalid repair failure context".into()))?;
                    missing.push(super::MissingOriginal {
                        local: Some(item.local),
                        shared: Some(item.shared),
                        audio: Some(item.audio),
                        path: Some(item.local_path.as_str().to_owned()),
                        failure: Some(failure),
                    });
                }
                Err(error) => return Err(JoinError::Receive(error)),
            }
        }
        Ok(succeeded)
    }

    pub(super) fn commit_mappings(
        &self,
        scope: Scope,
        fresh: &super::super::compare::JoinPreview,
        downloaded: &[DownloadItem],
        final_head: &Head,
    ) -> Result<usize, JoinError> {
        let durable = self.durable()?;
        let replay = durable.recover(self.root)?;
        let journal = self.journal(scope);
        let recovery = Recovery::read(scope, replay.states())?
            .ok_or_else(|| JoinError::Invalid("bound recovery is missing".into()))?;
        journal.authorize(&recovery)?;
        let mut map = IdentityMap::read(self.root, scope, replay.states())?
            .ok_or_else(|| JoinError::Invalid("bound identity map is unavailable".into()))?;
        let mut mappings = Vec::new();
        let mut add =
            |local: Uuid, shared: Uuid, audio: Audio, basis: Basis| -> Result<(), JoinError> {
                if map.by_local(local).is_some() {
                    return Ok(());
                }
                let mapping = Mapping {
                    local,
                    shared,
                    audio,
                    basis,
                    status: Status::Confirmed,
                    version: final_head.version,
                    publish_id: final_head.publish_id,
                };
                map.add(mapping)
                    .map_err(|_| JoinError::Invalid("identity mapping conflict".into()))?;
                mappings.push(mapping);
                Ok(())
            };
        for item in &fresh.uploads {
            add(item.local, item.shared, item.audio, Basis::LocalCreation)?;
        }
        for item in &fresh.links {
            add(item.local, item.shared, item.audio, Basis::UniqueAudio)?;
        }
        for item in downloaded {
            add(item.local, item.shared, item.audio, Basis::SharedRestore)?;
        }
        let collections = self.collection_records(&replay, &map)?;
        if mappings.is_empty() && collections.is_empty() {
            return Ok(0);
        }
        let mut batch = LibraryBatch::new(
            Uuid::new_v4(),
            scope.local,
            ChangeOrigin::HostConfirmation,
            collections,
        );
        for mapping in &mappings {
            batch
                .state
                .push(Fact::change(scope, Body::Identity { mapping: *mapping })?);
        }
        journal.commit(Some(&recovery), &recovery, batch)?;
        Ok(mappings.len())
    }

    fn collection_records(
        &self,
        replay: &LibraryReplay,
        map: &IdentityMap,
    ) -> Result<Vec<PortableRecordEnvelope>, JoinError> {
        let local = LocalManifest::read(replay, &Evidence::default())?;
        let catalog = Catalog::load(self.version)?;
        let device = self.device;
        let hlc = HybridLogicalClock::new(1, 0);
        let mut records = Vec::new();
        let mut playlists: BTreeMap<Uuid, Uuid> =
            local.playlists.keys().map(|id| (*id, *id)).collect();
        for record in catalog.records() {
            if let Record::Playlist {
                playlist_id,
                name,
                created_at,
                cover,
            } = record
            {
                if !playlists.contains_key(playlist_id) {
                    let local_id = *playlist_id;
                    playlists.insert(*playlist_id, local_id);
                    let cover_asset = match cover {
                        Some(digest) => {
                            let Some(Record::Resource { resource }) =
                                catalog.get(ObjectKey::resource(*digest))
                            else {
                                return Err(JoinError::Invalid(
                                    "playlist cover resource is absent".into(),
                                ));
                            };
                            Some(PortableAssetReference {
                                content_hash: digest.to_string(),
                                byte_len: resource.byte_len,
                                mime: resource.mime.clone(),
                            })
                        }
                        None => None,
                    };
                    records.push(envelope(PortableRecord::Playlist(PlaylistRecord {
                        playlist_uuid: local_id,
                        revision: Revision::INITIAL,
                        updated_by_device_id: device,
                        hlc,
                        display_name: name.clone(),
                        created_at: *created_at,
                        cover_asset,
                    }))?);
                }
            }
        }
        for record in catalog.records() {
            if let Record::Member {
                member_id,
                playlist_id,
                song_id,
                append_key,
                added_at,
                ..
            } = record
            {
                if local.members.contains_key(member_id) {
                    continue;
                }
                let Some(local_song) = map.by_shared(*song_id).map(|m| m.local) else {
                    continue;
                };
                let Some(local_playlist) = playlists.get(playlist_id).copied() else {
                    continue;
                };
                records.push(envelope(PortableRecord::PlaylistItem(
                    PlaylistItemRecord {
                        item_uuid: *member_id,
                        revision: Revision::INITIAL,
                        updated_by_device_id: device,
                        hlc,
                        playlist_uuid: local_playlist,
                        song_uuid: local_song,
                        position: *append_key,
                        added_at: *added_at,
                    },
                ))?);
            }
        }
        Ok(records)
    }

    fn download_batch(
        &self,
        scope: Scope,
        item: &DownloadItem,
        remote: &RemoteSong,
        catalog: &Catalog,
        durable: &dyn LibraryDurabilityPort,
    ) -> Result<LibraryBatch, JoinError> {
        let device = self.device;
        let hlc = HybridLogicalClock::new(1, 0);
        let mut records = Vec::new();
        records.push(envelope(PortableRecord::Song(SongRecord {
            song_uuid: item.local,
            revision: Revision::INITIAL,
            updated_by_device_id: device,
            hlc,
            media_path: item.local_path.clone(),
            content_hash: item.audio.digest.to_string(),
            added_at: remote.added_at,
            title: remote.title.clone(),
            artist: remote.artist.clone(),
            album: remote.album.clone(),
        }))?);
        if let Some(Record::Favorite { liked, .. }) =
            catalog.get(ObjectKey::uuid(Kind::Favorite, item.shared))
        {
            records.push(envelope(PortableRecord::Favorite(FavoriteRecord {
                song_uuid: item.local,
                revision: Revision::INITIAL,
                updated_by_device_id: device,
                hlc,
                is_favorite: *liked,
                favorited_at: None,
            }))?);
        }
        if let Some(Record::Overlay {
            title,
            artist,
            album,
            lyrics,
            ..
        }) = catalog.get(ObjectKey::uuid(Kind::Overlay, item.shared))
        {
            let lyrics_text = lyrics_text(durable, self.root, *lyrics, None);
            records.push(envelope(PortableRecord::Override(OverrideRecord {
                song_uuid: item.local,
                revision: Revision::INITIAL,
                updated_by_device_id: device,
                hlc,
                title: title.clone(),
                artist: artist.clone(),
                album: album.clone(),
                lyrics_text,
            }))?);
        }
        if let Some(Record::Statistics { counters, .. }) =
            catalog.get(ObjectKey::uuid(Kind::Statistics, item.shared))
        {
            let total = counters
                .iter()
                .try_fold(0u64, |sum, counter| sum.checked_add(counter.count))
                .ok_or_else(|| JoinError::Invalid("play statistics overflow".into()))?;
            let mut by_device = BTreeMap::new();
            if total > 0 {
                by_device.insert(device.as_uuid(), total);
            }
            records.push(envelope(PortableRecord::PlayStats(PlayStatsRecord {
                song_uuid: item.local,
                revision: Revision::INITIAL,
                updated_by_device_id: device,
                hlc,
                by_device,
            }))?);
        }
        let expected = records
            .iter()
            .map(|record| ExpectedRecord {
                kind: record.record().kind(),
                object_uuid: record.record().object_uuid(),
                content_hash: None,
            })
            .collect();
        let operation = Uuid::new_v5(
            &scope.local.as_uuid(),
            format!(
                "echo.join.download.{}.{}.{}",
                item.shared, item.local, item.audio.digest
            )
            .as_bytes(),
        );
        let mut batch = LibraryBatch::new(operation, scope.local, ChangeOrigin::Remote, records);
        batch.expected = expected;
        batch.resources.push(DurableResource {
            relative_path: item.local_path.as_str().to_owned(),
            content_hash: item.audio.digest.to_string(),
            byte_length: item.audio.byte_len,
        });
        batch
            .validate()
            .map_err(|_| JoinError::Invalid("invalid download batch".into()))?;
        Ok(batch)
    }
}

fn envelope(record: PortableRecord) -> Result<PortableRecordEnvelope, JoinError> {
    PortableRecordEnvelope::new(record, None).map_err(JoinError::Core)
}
