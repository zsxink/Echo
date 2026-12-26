//! Join upload planning: verify local songs, lyrics, covers and counters and
//! publish them through the shared conditional writer before any download.

use super::super::compare::JoinPreview;
use super::super::manifest::LocalManifest;
use super::super::remote::RemoteManifest;
use super::super::support::{audio_mime, ensure_uploaded, local_counters, operation_id};
use super::super::JoinError;
use super::{publish_error, Join};
use crate::application::object_store::publication::{Goal, Progress, Publisher};
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::StoreError;
use crate::domain::object_store::journal::{Recovery, Scope};
use crate::domain::object_store::writer::Intent;
use crate::domain::object_store::{Digest, Kind, ObjectKey, Record, Resource, ResourceKind};
use std::collections::BTreeMap;
use std::io::Cursor;
use uuid::Uuid;

impl Join<'_> {
    pub(super) fn publish_uploads(
        &self,
        scope: Scope,
        manifest: &LocalManifest,
        fresh: &JoinPreview,
        remote: &RemoteManifest,
    ) -> Result<(), JoinError> {
        let durable = self.durable()?;
        let replay = durable.recover(self.root)?;
        let mut catalog = Catalog::load(self.version)?;
        let journal = self.journal(scope);
        let mut recovery = Recovery::read(scope, replay.states())?
            .ok_or_else(|| JoinError::Invalid("bound recovery is missing".into()))?;
        journal.authorize(&recovery)?;
        let mut writer = recovery.writer.clone();
        let publisher = Publisher {
            store: self.version,
            writer_id: self.writer_id,
            installation: self.installation,
        };
        if writer.frozen().is_some() {
            let progress = publisher
                .resume(
                    &mut catalog,
                    &mut writer,
                    Goal::Apply,
                    |next| journal.save_writer(&mut recovery, next),
                    |_| Ok(()),
                )
                .map_err(publish_error)?;
            if !matches!(progress, Progress::Confirmed(_)) {
                return Err(JoinError::UnconfirmedBatch);
            }
            catalog.refresh(self.version)?;
        }
        let records = self.upload_records(manifest, fresh, &catalog, remote)?;
        let mut ids = Vec::new();
        for record in records {
            let key = ObjectKey::of(&record);
            let base = catalog.get(key).cloned();
            if base.as_ref() == Some(&record) {
                continue;
            }
            let intent = Intent {
                operation_id: operation_id(scope, &record)?,
                base,
                local: record,
            };
            let id = intent.operation_id;
            writer
                .queue(intent)
                .map_err(|_| JoinError::Invalid("invalid upload intent".into()))?;
            ids.push(id);
        }
        if ids.is_empty() {
            return Ok(());
        }
        let _prepared = publisher
            .freeze(&catalog, &mut writer, &ids, |next| {
                journal.save_writer(&mut recovery, next)
            })
            .map_err(publish_error)?;
        let progress = publisher
            .resume(
                &mut catalog,
                &mut writer,
                Goal::Apply,
                |next| journal.save_writer(&mut recovery, next),
                |_| Ok(()),
            )
            .map_err(publish_error)?;
        match progress {
            Progress::Confirmed(_) => Ok(()),
            Progress::Maintenance | Progress::Contended => Err(JoinError::UnconfirmedBatch),
        }
    }

    #[allow(clippy::too_many_lines)] // One cohesive shared-record upload plan.
    fn upload_records(
        &self,
        manifest: &LocalManifest,
        fresh: &JoinPreview,
        catalog: &Catalog,
        remote: &RemoteManifest,
    ) -> Result<Vec<Record>, JoinError> {
        let mut records = Vec::new();
        let head_space = catalog.snapshot().head.resource_space_id;
        let mut resources: BTreeMap<Digest, (Resource, Uuid)> = BTreeMap::new();
        let mut lyrics_resources: BTreeMap<Digest, Resource> = BTreeMap::new();
        for (&id, playlist) in &manifest.playlists {
            if catalog.get(ObjectKey::uuid(Kind::Playlist, id)).is_some() {
                continue;
            }
            let cover = match &playlist.cover_asset {
                Some(asset) => {
                    let digest = asset.content_hash.parse::<Digest>().map_err(|_| {
                        JoinError::Invalid("playlist cover digest is invalid".into())
                    })?;
                    let resource = match catalog.get(ObjectKey::resource(digest)) {
                        Some(Record::Resource { resource }) => {
                            if resource.kind != ResourceKind::Image
                                || resource.byte_len != asset.byte_len
                                || resource.mime != asset.mime
                            {
                                return Err(JoinError::Invalid(
                                    "playlist cover resource contradicts asset".into(),
                                ));
                            }
                            resource.clone()
                        }
                        Some(_) => {
                            return Err(JoinError::Invalid(
                                "playlist cover digest collides with another resource".into(),
                            ))
                        }
                        None => {
                            let bytes = self
                                .local_asset(&asset.content_hash)?
                                .ok_or(JoinError::SourceUnavailable(id))?;
                            if bytes.len() as u64 != asset.byte_len || Digest::of(&bytes) != digest
                            {
                                return Err(JoinError::SourceChanged(id));
                            }
                            let resource = Resource {
                                digest,
                                byte_len: asset.byte_len,
                                resource_space_id: head_space,
                                kind: ResourceKind::Image,
                                mime: asset.mime.clone(),
                                songs: vec![],
                            };
                            let mut reader = Cursor::new(bytes);
                            ensure_uploaded(self.content, &resource, &mut reader).map_err(
                                |error| {
                                    if error == StoreError::Invalid {
                                        JoinError::SourceChanged(id)
                                    } else {
                                        JoinError::Store(error)
                                    }
                                },
                            )?;
                            resource
                        }
                    };
                    if catalog.get(ObjectKey::resource(digest))
                        != Some(&Record::Resource {
                            resource: resource.clone(),
                        })
                        && !records.iter().any(|record| {
                            matches!(record, Record::Resource { resource: current }
                                if current.digest == digest)
                        })
                    {
                        records.push(Record::Resource { resource });
                    }
                    Some(digest)
                }
                None => None,
            };
            records.push(Record::Playlist {
                playlist_id: id,
                name: playlist.display_name.clone(),
                created_at: playlist.created_at,
                cover,
            });
        }
        for item in &fresh.uploads {
            let local = item.local;
            let shared = item.shared;
            let Some(song) = manifest.songs.get(&local) else {
                return Err(JoinError::SourceUnavailable(local));
            };
            let mut lyrics = None;
            if let Some(overlay) = manifest.overrides.get(&local) {
                if let Some(text) = &overlay.lyrics_text {
                    if !text.is_empty() {
                        let bytes = text.as_bytes();
                        let digest = Digest::of(bytes);
                        let resource = match catalog.get(ObjectKey::resource(digest)) {
                            Some(Record::Resource { resource })
                                if resource.kind == ResourceKind::Lyrics
                                    && resource.byte_len == bytes.len() as u64 =>
                            {
                                resource.clone()
                            }
                            Some(_) => {
                                return Err(JoinError::Invalid(
                                    "lyrics resource contradicts text".into(),
                                ))
                            }
                            None => Resource {
                                digest,
                                byte_len: bytes.len() as u64,
                                resource_space_id: head_space,
                                kind: ResourceKind::Lyrics,
                                mime: "text/plain".into(),
                                songs: vec![],
                            },
                        };
                        if let std::collections::btree_map::Entry::Vacant(entry) =
                            lyrics_resources.entry(digest)
                        {
                            let mut reader = Cursor::new(bytes);
                            ensure_uploaded(self.content, &resource, &mut reader).map_err(
                                |error| {
                                    if error == StoreError::Invalid {
                                        JoinError::SourceChanged(local)
                                    } else {
                                        JoinError::Store(error)
                                    }
                                },
                            )?;
                            entry.insert(resource);
                        }
                        lyrics = Some(digest);
                    }
                }
                let key = ObjectKey::uuid(Kind::Overlay, shared);
                if catalog.get(key).is_none() {
                    records.push(Record::Overlay {
                        song_id: shared,
                        title: overlay.title.clone(),
                        artist: overlay.artist.clone(),
                        album: overlay.album.clone(),
                        lyrics,
                        cover: None,
                    });
                }
            }
            let song_key = ObjectKey::uuid(Kind::Song, shared);
            if catalog.get(song_key).is_none() {
                records.push(Record::Song {
                    song_id: shared,
                    audio: item.audio.digest,
                    path: item.path.clone(),
                    added_at: item.added_at,
                    title: item.title.clone(),
                    artist: item.artist.clone(),
                    album: item.album.clone(),
                    lyrics,
                    cover: None,
                });
            }
            if let Some(favorite) = manifest.favorites.get(&local) {
                if catalog
                    .get(ObjectKey::uuid(Kind::Favorite, shared))
                    .is_none()
                {
                    records.push(Record::Favorite {
                        song_id: shared,
                        liked: favorite.is_favorite,
                    });
                }
            }
            if let Some(stats) = manifest.stats.get(&local) {
                let counters = local_counters(stats, self.writer_id);
                if !counters.is_empty()
                    && catalog
                        .get(ObjectKey::uuid(Kind::Statistics, shared))
                        .is_none()
                {
                    records.push(Record::Statistics {
                        song_id: shared,
                        counters,
                    });
                }
            }
            for member in manifest.members.values() {
                if member.song_uuid != local {
                    continue;
                }
                let key = ObjectKey::uuid(Kind::Member, member.item_uuid);
                if catalog.get(key).is_some() {
                    continue;
                }
                if manifest.playlists.contains_key(&member.playlist_uuid)
                    || catalog
                        .get(ObjectKey::uuid(Kind::Playlist, member.playlist_uuid))
                        .is_some()
                {
                    records.push(Record::Member {
                        member_id: member.item_uuid,
                        playlist_id: member.playlist_uuid,
                        song_id: shared,
                        append_key: member.position,
                        writer_id: self.writer_id,
                        added_at: member.added_at,
                    });
                }
            }
            if let Some(existing) = remote.resources.get(&item.audio.digest) {
                if existing.kind != ResourceKind::Audio || existing.byte_len != item.audio.byte_len
                {
                    return Err(JoinError::Invalid(
                        "remote resource contradicts audio".into(),
                    ));
                }
            }
            let (resource, _) = resources.entry(item.audio.digest).or_insert_with(|| {
                let mut songs = remote
                    .resources
                    .get(&item.audio.digest)
                    .map(|resource| resource.songs.clone())
                    .unwrap_or_default();
                songs.push(shared);
                songs.sort_unstable();
                songs.dedup();
                (
                    Resource {
                        digest: item.audio.digest,
                        byte_len: item.audio.byte_len,
                        resource_space_id: remote
                            .resources
                            .get(&item.audio.digest)
                            .map_or(head_space, |resource| resource.resource_space_id),
                        kind: ResourceKind::Audio,
                        mime: audio_mime(&song.record.media_path),
                        songs,
                    },
                    local,
                )
            });
            if !resource.songs.contains(&shared) {
                resource.songs.push(shared);
                resource.songs.sort_unstable();
            }
        }
        for (digest, resource) in lyrics_resources {
            if catalog.get(ObjectKey::resource(digest))
                != Some(&Record::Resource {
                    resource: resource.clone(),
                })
            {
                records.push(Record::Resource { resource });
            }
        }
        for (digest, (resource, local)) in resources {
            let song = manifest
                .songs
                .get(&local)
                .ok_or(JoinError::SourceUnavailable(local))?;
            let mut source = self
                .originals
                .open(self.root, &song.record.media_path)?
                .ok_or(JoinError::SourceUnavailable(local))?;
            ensure_uploaded(self.content, &resource, source.as_mut()).map_err(|error| {
                if error == StoreError::Invalid {
                    JoinError::SourceChanged(local)
                } else {
                    JoinError::Store(error)
                }
            })?;
            if catalog.get(ObjectKey::resource(digest))
                != Some(&Record::Resource {
                    resource: resource.clone(),
                })
            {
                records.push(Record::Resource { resource });
            }
        }
        for record in &records {
            record
                .validate()
                .map_err(|_| JoinError::Invalid("invalid upload record".into()))?;
        }
        Ok(records)
    }
}
