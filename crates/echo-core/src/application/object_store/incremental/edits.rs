//! Drain a burst of already durable user edits in a single local transaction.
//! The original operation receipts, including individual play sessions, stay
//! in the directory. Only the latest per-key values enter the publication.
use super::{batch, Error, Incremental, Result};
use crate::application::object_store::{recovery::Journal, ObjectKey};
use crate::domain::library::durability::{ChangeOrigin, LibraryBatch, PlaybackEvent, StateKind};
use crate::domain::library::{DeviceId, PlayStatsRecord, PortableRecord, RecordKind};
use crate::domain::object_store::{
    identity::{Direction, Status},
    journal::LocalKey,
    Counter, Digest, Kind, ProtocolError, Record,
};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Result of a local edit pass, scoped to the active shared library.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EditAdmission {
    pub admitted: usize,
    /// Each unavailable original is listed once, even when several artists
    /// share it. Their saved edits remain candidates until the file is valid.
    pub artist_repairs: BTreeSet<Digest>,
}

impl Incremental {
    /// Convert saved artist covers, favorites, playlists and attributed listens
    /// together. The local device ID identifies the SQLite play bucket. The
    /// installed object-store writer can be different. Missing mappings, old
    /// backups and removals remain candidates for the relevant resolver.
    /// Use [`Self::admit_edits_with_repairs`] to also report missing images
    /// when independent edits have been admitted.
    ///
    /// # Errors
    /// Refuses inconsistent receipts, counters or a concurrent directory edit.
    /// Reports the first missing image when no other edit could be admitted.
    pub fn admit_edits(&mut self, journal: &Journal<'_>, device: DeviceId) -> Result<usize> {
        let report = self.admit_edits_with_repairs(journal, device)?;
        if report.admitted == 0 {
            if let Some(&image) = report.artist_repairs.first() {
                return Err(Error::ArtistRepair {
                    library_id: self.state.scope.shared,
                    image,
                });
            }
        }
        Ok(report.admitted)
    }

    /// Admit independent edits and report missing artwork in the same pass.
    ///
    /// # Errors
    /// Refuses inconsistent receipts, counters or a concurrent directory edit.
    #[allow(clippy::too_many_lines)] // One ordered edit-admission pass with artist repair.
    pub fn admit_edits_with_repairs(
        &mut self,
        journal: &Journal<'_>,
        device: DeviceId,
    ) -> Result<EditAdmission> {
        self.verify(journal)?;
        let mut next = self.state.clone();
        let mut artist_repairs = BTreeSet::new();
        let mut admitted = self.admit_artists(journal, &mut next, &mut artist_repairs)?;
        for (&key, &source) in &self.state.candidates {
            if !matches!(
                key.kind,
                RecordKind::Favorite
                    | RecordKind::Playlist
                    | RecordKind::PlaylistItem
                    | RecordKind::Override
                    | RecordKind::PlayStats
            ) {
                continue;
            }
            let (local, receipt) = journal.candidate_receipt(key, source)?;
            if receipt.origin != ChangeOrigin::LocalEdit {
                continue;
            }
            let converted = match local {
                PortableRecord::Favorite(value) if self.shared_song(value.song_uuid).is_some() => {
                    Record::Favorite {
                        song_id: value.song_uuid,
                        liked: value.is_favorite,
                    }
                }
                PortableRecord::Playlist(value) => Record::Playlist {
                    playlist_id: value.playlist_uuid,
                    name: value.display_name,
                    created_at: value.created_at,
                    cover: value
                        .cover_asset
                        .map(|a| a.content_hash.parse())
                        .transpose()?,
                },
                PortableRecord::PlaylistItem(value)
                    if self.shared_song(value.song_uuid).is_some() =>
                {
                    let previous = self.confirmed(ObjectKey::uuid(Kind::Member, value.item_uuid));
                    let (append_key, writer_id) = match previous {
                        Some(Record::Member {
                            append_key,
                            writer_id,
                            ..
                        }) => (*append_key, *writer_id),
                        _ => (value.position, self.state.scope.writer),
                    };
                    Record::Member {
                        member_id: value.item_uuid,
                        playlist_id: value.playlist_uuid,
                        song_id: value.song_uuid,
                        append_key,
                        writer_id,
                        added_at: value.added_at,
                    }
                }
                PortableRecord::Override(value) if self.shared_song(value.song_uuid).is_some() => {
                    let lyrics = value
                        .lyrics_text
                        .as_deref()
                        .filter(|text| !text.is_empty())
                        .map(|text| Digest::of(text.as_bytes()));
                    let cover =
                        match self.confirmed(ObjectKey::uuid(Kind::Overlay, value.song_uuid)) {
                            Some(Record::Overlay { cover, .. }) => *cover,
                            _ => None,
                        };
                    Record::Overlay {
                        song_id: value.song_uuid,
                        title: value.title,
                        artist: value.artist,
                        album: value.album,
                        lyrics,
                        cover,
                    }
                }
                PortableRecord::PlayStats(value) => {
                    let Some(song) = self.shared_song(value.song_uuid) else {
                        continue;
                    };
                    if !authored_play(&value, &receipt, device) {
                        continue;
                    }
                    let Some(record) = self.statistics(key, device, &value, song)? else {
                        next.candidates.remove(&key);
                        next.baselines.remove(&key);
                        admitted += 1;
                        continue;
                    };
                    record
                }
                _ => continue,
            };
            let translated = self.identities.translate(Direction::Outbound, &converted)?;
            if self.confirmed(ObjectKey::of(&translated)) == Some(&translated) {
                next.candidates.remove(&key);
                next.baselines.remove(&key);
                admitted += 1;
                continue;
            }
            self.convert_edit(&mut next, key, source, &converted)?;
            admitted += 1;
        }
        if admitted > 0 {
            self.save(journal, next, batch(&self.state))?;
        }
        Ok(EditAdmission {
            admitted,
            artist_repairs,
        })
    }

    fn shared_song(&self, id: Uuid) -> Option<Uuid> {
        self.identities
            .by_local(id)
            .filter(|m| m.status == Status::Confirmed)
            .map(|m| m.shared)
    }

    fn statistics(
        &self,
        key: LocalKey,
        device: DeviceId,
        value: &PlayStatsRecord,
        shared: Uuid,
    ) -> Result<Option<Record>> {
        // The first captured before-image bounds this burst of sessions. A
        // pre-existing lifetime total may include a backup from another writer.
        let bucket = |r: &PlayStatsRecord| r.by_device.get(&device.as_uuid()).copied().unwrap_or(0);
        let before = match self.state.baselines.get(&key) {
            None => 0,
            Some(PortableRecord::PlayStats(old)) => bucket(old),
            _ => return Err(Error::Pending),
        };
        let writer_id = self.state.scope.writer;
        let target = ObjectKey::uuid(Kind::Statistics, shared);
        // A receipt may have just confirmed a lost PUT while its observed
        // range is still unapplied. Include that writer watermark exactly once.
        let pending = self
            .state
            .writer
            .pending()
            .iter()
            .find(|op| op.key() == target)
            .map(|op| &op.local);
        let high = [pending, self.confirmed(target), self.catalog.get(target)]
            .into_iter()
            .flatten()
            .filter_map(|record| match record {
                Record::Statistics { counters, .. } => counters
                    .iter()
                    .find(|c| c.writer_id == writer_id)
                    .map(|c| c.count),
                _ => None,
            })
            .max()
            .unwrap_or(0);
        let current = bucket(value);
        if high >= current {
            // The shared total already covers this local bucket (for example
            // the same state was published by first publication). Drop the
            // stale candidate instead of counting it twice.
            return Ok(None);
        }
        let delta = current
            .checked_sub(before)
            .filter(|n| *n > 0)
            .ok_or(ProtocolError::Transition)?;
        let count = high.checked_add(delta).ok_or(ProtocolError::Capacity)?;
        Ok(Some(Record::Statistics {
            song_id: value.song_uuid,
            counters: vec![Counter { writer_id, count }],
        }))
    }
}

fn authored_play(value: &PlayStatsRecord, receipt: &LibraryBatch, device: DeviceId) -> bool {
    value.updated_by_device_id == device
        && receipt.state.iter().any(|s| {
            s.kind == StateKind::PlaybackEvent
                && serde_json::from_value::<PlaybackEvent>(s.payload.clone())
                    .is_ok_and(|e| e.song_uuid == value.song_uuid)
        })
}
