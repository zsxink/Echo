use super::resume::stale_operations;
use super::{Import, ImportError, ImportItem};
use crate::application::object_store::identity::{Choice, Decision, Evidence};
use crate::application::object_store::incremental::{Incoming, Incremental};
use crate::domain::library::durability::{ChangeOrigin, LibraryBatch};
use crate::domain::library::{
    DeviceId, FavoriteRecord, HybridLogicalClock, OverrideRecord, PlayStatsRecord,
    PlaylistItemRecord, PlaylistRecord, PortableAssetReference, PortableRecord,
    PortableRecordEnvelope, RecordKind, TombstoneRecord,
};
use crate::domain::object_store::identity::Status;
use crate::domain::object_store::journal::LocalKey;
use crate::domain::object_store::{Digest, Kind, ObjectKey, ProtocolError, Record, ResourceKind};
use crate::error::Error as LocalError;
use crate::Revision;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(super) enum PrepareResult {
    Ready(Box<Incremental>),
    Review(Vec<Uuid>),
}

impl Import<'_> {
    pub(super) fn prepare(
        &self,
        mut pass: Incremental,
        evidence: &Evidence,
        items: &[ImportItem],
        device: DeviceId,
        local_songs: &mut BTreeMap<Uuid, PortableRecord>,
    ) -> Result<PrepareResult, ImportError> {
        for _ in 0..3 {
            self.check_root(pass.catalog())?;
            let preview = self.journal.preview_identities(pass.catalog(), evidence)?;
            let mut choices = Vec::new();
            let mut proposed = Vec::new();
            let mut review = Vec::new();
            let mut superseded = BTreeSet::new();
            let mut accepted_existing = BTreeSet::new();
            for item in items {
                match preview.decision(item.local) {
                    Decision::New => {
                        choices.push(Choice::Propose {
                            local: item.local,
                            shared: item.local,
                        });
                        proposed.push(item.local);
                    }
                    Decision::Unique(shared) => {
                        if let Some(old) = pass.identities().by_local(item.local) {
                            if old.status == Status::Proposed && old.shared != shared {
                                superseded.insert(old.shared);
                            }
                        }
                        let key = LocalKey {
                            kind: RecordKind::Song,
                            id: item.local,
                        };
                        if let Some(&source) = pass.state().candidates.get(&key) {
                            local_songs.insert(item.local, self.journal.candidate(key, source)?);
                        }
                        accepted_existing.insert(item.local);
                        choices.push(Choice::Accept(item.local));
                    }
                    Decision::Proposed(shared) => {
                        if preview.candidates(item.local) == [shared] {
                            choices.push(Choice::Acknowledge(item.local));
                        } else {
                            proposed.push(item.local);
                        }
                    }
                    Decision::Existing(_) => {}
                    Decision::Review
                    | Decision::MissingEvidence
                    | Decision::AwaitCompletion
                    | Decision::Deleted => review.push(item.local),
                }
            }
            if !review.is_empty() {
                return Ok(PrepareResult::Review(review));
            }
            if !choices.is_empty() {
                let batch = LibraryBatch::new(
                    Uuid::new_v4(),
                    self.journal.scope.local,
                    ChangeOrigin::Remote,
                    Vec::new(),
                );
                if self
                    .journal
                    .confirm_identities(self.store, &preview, evidence, &choices, batch)
                    .is_err()
                {
                    pass = Incremental::open(&self.journal, self.store)?;
                    continue;
                }
                pass = Incremental::open(&self.journal, self.store)?;
            }
            if !accepted_existing.is_empty() {
                self.resolve_existing(&pass, &accepted_existing)?;
                pass = Incremental::open(&self.journal, self.store)?;
            }
            pass = self.drain_incoming(pass, evidence, local_songs, device)?;
            if !superseded.is_empty() {
                self.rebind_dependents(&pass, &superseded)?;
                pass = Incremental::open(&self.journal, self.store)?;
            }
            self.admit_proposed(&mut pass, proposed, items)?;
            pass.admit_edits(&self.journal, device)?;
            return Ok(PrepareResult::Ready(Box::new(pass)));
        }
        Err(ImportError::Core(LocalError::conflict(
            "identity preview kept changing during import",
        )))
    }

    fn admit_proposed(
        &self,
        pass: &mut Incremental,
        proposed: Vec<Uuid>,
        items: &[ImportItem],
    ) -> Result<(), ImportError> {
        for local in proposed {
            let Some(mapping) = pass.identities().by_local(local) else {
                continue;
            };
            if mapping.status != Status::Proposed {
                continue;
            }
            // Admission consumes the source candidate before the original
            // is verified. A retry must reuse that durable intent, unless
            // a new local edit has supplied a fresh candidate.
            let key = LocalKey {
                kind: RecordKind::Song,
                id: local,
            };
            if !pass.state().candidates.contains_key(&key)
                && pass.state().writer.pending().iter().any(|op| {
                    matches!(&op.local, Record::Song { song_id, audio, .. }
                            if *song_id == mapping.shared && *audio == mapping.audio.digest)
                })
            {
                continue;
            }
            let mime = items
                .iter()
                .find(|item| item.local == local)
                .map_or("audio/flac", |item| item.mime.as_str());
            pass.admit_new_song(&self.journal, local, mime)?;
        }
        Ok(())
    }

    fn resolve_existing(
        &self,
        pass: &Incremental,
        locals: &BTreeSet<Uuid>,
    ) -> Result<(), ImportError> {
        let mut next = pass.state().clone();
        let mut stale = BTreeSet::new();
        let mut changed = false;
        for &local in locals {
            let key = LocalKey {
                kind: RecordKind::Song,
                id: local,
            };
            if next.candidates.remove(&key).is_some() {
                next.baselines.remove(&key);
                changed = true;
            }
            stale.extend(stale_operations(&next.writer, &BTreeSet::from([local])));
        }
        if !stale.is_empty() {
            next.writer.discard_pending(&stale)?;
            changed = true;
        }
        if !changed {
            return Ok(());
        }
        let batch = LibraryBatch::new(
            Uuid::new_v4(),
            self.journal.scope.local,
            ChangeOrigin::Remote,
            Vec::new(),
        );
        self.journal.commit(Some(pass.state()), &next, batch)?;
        Ok(())
    }

    fn drain_incoming(
        &self,
        mut pass: Incremental,
        evidence: &Evidence,
        local_songs: &BTreeMap<Uuid, PortableRecord>,
        device: DeviceId,
    ) -> Result<Incremental, ImportError> {
        loop {
            let Some(incoming) = pass.incoming()? else {
                return Ok(pass);
            };
            if !self.originals_ready(&pass, evidence, &incoming.originals) {
                return Ok(pass);
            }
            let Some(batch) = self.incoming_batch(&pass, &incoming, local_songs, device)? else {
                return Ok(pass);
            };
            let applied = pass.apply_next(&self.journal, |_, _| Ok(Some(batch.clone())))?;
            if !applied {
                return Ok(pass);
            }
        }
    }

    fn originals_ready(
        &self,
        pass: &Incremental,
        evidence: &Evidence,
        originals: &BTreeSet<Digest>,
    ) -> bool {
        let durability = self.journal.control.durability();
        originals.iter().all(|digest| {
            let Some(Record::Resource { resource }) =
                pass.catalog().get(ObjectKey::resource(*digest))
            else {
                return false;
            };
            match resource.kind {
                ResourceKind::Audio => evidence
                    .verified
                    .values()
                    .any(|audio| audio.digest == *digest && audio.byte_len == resource.byte_len),
                ResourceKind::Image | ResourceKind::Lyrics => {
                    durability.is_some_and(|durability| {
                        durability
                            .read_asset(self.journal.root, &digest.to_string())
                            .ok()
                            .flatten()
                            .is_some_and(|bytes| bytes.len() as u64 == resource.byte_len)
                    })
                }
            }
        })
    }

    fn incoming_batch(
        &self,
        pass: &Incremental,
        incoming: &Incoming,
        local_songs: &BTreeMap<Uuid, PortableRecord>,
        device: DeviceId,
    ) -> Result<Option<LibraryBatch>, ImportError> {
        let mut records = Vec::new();
        for record in incoming.local_records(pass.identities())? {
            if matches!(record, Record::Resource { .. }) {
                continue;
            }
            let Some(portable) = self.incoming_record(pass, record, local_songs, device)? else {
                return Ok(None);
            };
            records.push(PortableRecordEnvelope::new(portable, None)?);
        }
        Ok(Some(LibraryBatch::new(
            Uuid::new_v4(),
            self.journal.scope.local,
            ChangeOrigin::Remote,
            records,
        )))
    }

    fn incoming_record(
        &self,
        pass: &Incremental,
        record: Record,
        local_songs: &BTreeMap<Uuid, PortableRecord>,
        device: DeviceId,
    ) -> Result<Option<PortableRecord>, ImportError> {
        let portable = match record {
            Record::Resource { .. } | Record::ArtistCover { .. } => return Ok(None),
            Record::Song { song_id, .. } => {
                let Some(portable) = self.incoming_song(pass, song_id, local_songs)? else {
                    return Ok(None);
                };
                portable
            }
            Record::Playlist {
                playlist_id,
                name,
                created_at,
                cover,
            } => {
                let Some(portable) =
                    self.incoming_playlist(pass, playlist_id, name, created_at, cover, device)?
                else {
                    return Ok(None);
                };
                portable
            }
            Record::Member {
                member_id,
                playlist_id,
                song_id,
                append_key,
                added_at,
                ..
            } => PortableRecord::PlaylistItem(PlaylistItemRecord {
                item_uuid: member_id,
                revision: Revision::INITIAL,
                updated_by_device_id: device,
                hlc: HybridLogicalClock::new(1, 0),
                playlist_uuid: playlist_id,
                song_uuid: song_id,
                position: append_key,
                added_at,
            }),
            Record::Favorite { song_id, liked } => PortableRecord::Favorite(FavoriteRecord {
                song_uuid: song_id,
                revision: Revision::INITIAL,
                updated_by_device_id: device,
                hlc: HybridLogicalClock::new(1, 0),
                is_favorite: liked,
                favorited_at: None,
            }),
            Record::Overlay {
                song_id,
                title,
                artist,
                album,
                lyrics,
                ..
            } => PortableRecord::Override(OverrideRecord {
                song_uuid: song_id,
                revision: Revision::INITIAL,
                updated_by_device_id: device,
                hlc: HybridLogicalClock::new(1, 0),
                title,
                artist,
                album,
                lyrics_text: self.incoming_lyrics(lyrics),
            }),
            Record::Statistics { song_id, counters } => {
                let total = counters
                    .iter()
                    .try_fold(0u64, |sum, counter| sum.checked_add(counter.count))
                    .ok_or(ProtocolError::Capacity)?;
                let mut by_device = BTreeMap::new();
                if total > 0 {
                    by_device.insert(device.as_uuid(), total);
                }
                PortableRecord::PlayStats(PlayStatsRecord {
                    song_uuid: song_id,
                    revision: Revision::INITIAL,
                    updated_by_device_id: device,
                    hlc: HybridLogicalClock::new(1, 0),
                    by_device,
                })
            }
            Record::Tombstone {
                target, object_id, ..
            } => {
                let Some(portable) = incoming_tombstone(target, object_id, device) else {
                    return Ok(None);
                };
                portable
            }
        };
        Ok(Some(portable))
    }

    fn incoming_song(
        &self,
        pass: &Incremental,
        song_id: Uuid,
        local_songs: &BTreeMap<Uuid, PortableRecord>,
    ) -> Result<Option<PortableRecord>, ImportError> {
        if let Some(local) = local_songs.get(&song_id) {
            return Ok(Some(local.clone()));
        }
        let key = LocalKey {
            kind: RecordKind::Song,
            id: song_id,
        };
        let Some(&source) = pass.state().candidates.get(&key) else {
            // The candidate can already have been admitted or resolved before
            // the incoming page applies (for example when a competing device
            // published the same digest first). The local directory record is
            // then the authoritative local after-image.
            return self
                .journal
                .control
                .read_record(self.journal.root, RecordKind::Song, &song_id.to_string())
                .map_err(ImportError::Core);
        };
        Ok(Some(self.journal.candidate(key, source)?))
    }

    fn incoming_playlist(
        &self,
        pass: &Incremental,
        playlist_id: Uuid,
        name: String,
        created_at: Option<u64>,
        cover: Option<Digest>,
        device: DeviceId,
    ) -> Result<Option<PortableRecord>, ImportError> {
        let key = LocalKey {
            kind: RecordKind::Playlist,
            id: playlist_id,
        };
        if let Some(&source) = pass.state().candidates.get(&key) {
            return Ok(Some(self.journal.candidate(key, source)?));
        }
        let cover_asset = match cover {
            Some(digest) => {
                let Some(Record::Resource { resource }) =
                    pass.catalog().get(ObjectKey::resource(digest))
                else {
                    return Ok(None);
                };
                if resource.kind != ResourceKind::Image {
                    return Ok(None);
                }
                Some(PortableAssetReference {
                    content_hash: digest.to_string(),
                    byte_len: resource.byte_len,
                    mime: resource.mime.clone(),
                })
            }
            None => None,
        };
        Ok(Some(PortableRecord::Playlist(PlaylistRecord {
            playlist_uuid: playlist_id,
            revision: Revision::INITIAL,
            updated_by_device_id: device,
            hlc: HybridLogicalClock::new(1, 0),
            display_name: name,
            created_at,
            cover_asset,
        })))
    }

    fn incoming_lyrics(&self, digest: Option<Digest>) -> Option<String> {
        let digest = digest?;
        let durability = self.journal.control.durability()?;
        let bytes = durability
            .read_asset(self.journal.root, &digest.to_string())
            .ok()
            .flatten()?;
        (Digest::of(&bytes) == digest)
            .then(|| String::from_utf8(bytes).ok())
            .flatten()
    }
}

const fn incoming_tombstone(
    target: Kind,
    object_id: Uuid,
    device: DeviceId,
) -> Option<PortableRecord> {
    let deleted_kind = match target {
        Kind::Song => RecordKind::Song,
        Kind::Favorite => RecordKind::Favorite,
        Kind::Playlist => RecordKind::Playlist,
        Kind::Member => RecordKind::PlaylistItem,
        Kind::Overlay => RecordKind::Override,
        Kind::Statistics => RecordKind::PlayStats,
        _ => return None,
    };
    Some(PortableRecord::Tombstone(TombstoneRecord {
        object_uuid: object_id,
        deleted_kind,
        revision: Revision::INITIAL,
        updated_by_device_id: device,
        hlc: HybridLogicalClock::new(1, 0),
    }))
}
