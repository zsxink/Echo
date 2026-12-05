//! Freeze private listen events and their actual shared bucket candidates
//! together, in one durable commit per batch.
use super::{
    storage, ChangeOrigin, ControlPlanePort, DeviceId, Error, LibraryBatch, LibraryRootId,
    ObjectKey, PortableRecord, RecordKind, Revision, SqliteDatabase,
};
use crate::application::ports::{PlaybackEditPort, PlaybackRecordRequest};
use crate::domain::library::durability::{DurableStateChange, PlaybackEvent, StateKind};
use crate::domain::library::{next_hlc, HybridLogicalClock, PlayStatsRecord};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeSet;

/// A stable directory operation identity for one batch of sessions.
///
/// The batch is atomic, so its identity must depend only on which sessions it
/// carries: replanning a retry of the same set must produce the same operation,
/// which is what makes a lost response idempotent at the directory boundary.
///
/// A single listen keeps its session as the operation identity, so the private
/// event and the directory commit stay one-to-one exactly as before batching.
fn batch_operation_id(entries: &[PlaybackRecordRequest]) -> uuid::Uuid {
    if let [only] = entries {
        return only.session.as_uuid();
    }
    let mut sessions: Vec<uuid::Uuid> = entries
        .iter()
        .map(|entry| entry.session.as_uuid())
        .collect();
    sessions.sort_unstable();
    let mut hasher = blake3::Hasher::new();
    for session in sessions {
        hasher.update(session.as_bytes());
    }
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest.as_bytes()[..16]);
    uuid::Uuid::from_bytes(bytes)
}

/// Plan one song's frozen record, its local mutation facts and its outbox row.
///
/// Returns `None` when nothing may be committed for this entry: the session was
/// already recorded for the same song, or the song is not visible in this root.
#[allow(clippy::too_many_arguments)]
fn plan_entry(
    c: &Connection,
    authority: &dyn ControlPlanePort,
    root: LibraryRootId,
    library: crate::domain::library::LibraryId,
    device: DeviceId,
    sequence: u64,
    entry: &PlaybackRecordRequest,
) -> Result<Option<(PortableRecord, Vec<DurableStateChange>)>, Error> {
    let session = entry.session;
    let song = entry.song;
    let saved: Option<String> = c
        .query_row(
            "SELECT song_uuid FROM recorded_play_sessions WHERE playback_session_uuid=?1",
            [session.to_string()],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    if let Some(saved) = saved {
        if saved != song.to_string() {
            return Err(Error::conflict("playback session belongs to another song"));
        }
        return Ok(None);
    }
    let visible: bool = c
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM songs WHERE uuid=?1 AND library_root_uuid=?2 AND availability<>'pending_delete')",
            params![song.to_string(), root.to_string()],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if !visible {
        return Ok(None);
    }
    let before = authority.read_record(root, RecordKind::PlayStats, &song.to_string())?;
    // Use the caller's saved intent time, never the retry clock: a
    // prepared-but-unsaved operation must replan to the same payload.
    let now = entry.qualified_at;
    let mut counts = super::super::read_device_play_counts(c, song)?;
    let count = counts.entry(device.as_uuid()).or_default();
    *count = count
        .checked_add(1)
        .ok_or_else(|| Error::conflict("play count exhausted"))?;
    let revision = super::super::sync::current_outbox_revision(c, "play-stats", &song.to_string())?
        .checked_add(1)
        .ok_or_else(|| Error::conflict("playback revision exhausted"))?;
    let stats = PlayStatsRecord {
        song_uuid: song.as_uuid(),
        revision: Revision::from_u64(u64::try_from(revision).map_err(storage)?),
        updated_by_device_id: device,
        hlc: next_hlc(
            before
                .as_ref()
                .map_or_else(HybridLogicalClock::default, PortableRecord::hlc),
            now / 1000,
        ),
        by_device: counts,
    };
    // A rebuilt library can retain another author's unconfirmed bucket.
    // Preserve it in the local record, but only the authenticated author
    // may increase a bucket in a new event. The host merges omitted
    // confirmed buckets by max; it must never see A's pending delta as
    // a claim made by a new author B.
    let mut upload = stats.clone();
    upload
        .by_device
        .retain(|author, _| *author == device.as_uuid());
    super::statements::enqueue_object_snapshot_with_id(
        c,
        "play-stats",
        &song.to_string(),
        &serde_json::to_value(&upload).map_err(storage)?,
        "upsert",
        Some(
            &super::super::sync::durability::identity("playback-mutation", &session.to_string())
                .to_string(),
        ),
        Some(now),
    )?;
    let mut changes = super::super::sync::durability::capture_local_object_mutation(
        c,
        root,
        ObjectKey::PlayStats(song),
        library,
        crate::domain::sync::DeviceId::from_uuid(device.as_uuid()),
        sequence,
    )?;
    changes.push(DurableStateChange::new(
        StateKind::PlaybackEvent,
        session.as_uuid(),
        serde_json::to_value(PlaybackEvent {
            song_uuid: song.as_uuid(),
            recorded_at: now,
        })
        .map_err(storage)?,
    ));
    Ok(Some((PortableRecord::PlayStats(stats), changes)))
}

impl PlaybackEditPort for SqliteDatabase {
    fn record_library_playbacks(
        &self,
        control: &dyn ControlPlanePort,
        root: LibraryRootId,
        device: DeviceId,
        entries: &[PlaybackRecordRequest],
    ) -> Result<Vec<bool>, Error> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        // One batch carries at most one mutation per object. Two listens of the
        // same song would need two frozen records for the same object, which the
        // single-mutation capture contract deliberately rejects.
        let mut songs = BTreeSet::new();
        for entry in entries {
            if !songs.insert(entry.song) {
                return Err(Error::conflict("a playback batch must not repeat a song"));
            }
        }
        let operation_id = batch_operation_id(entries);
        // The planning closure must own its inputs.
        let requested = entries.to_vec();
        let mut sorted = requested.clone();
        sorted.sort_by_key(|entry| entry.song.as_uuid());
        self.plan_library_change(
            control,
            root,
            device,
            Some(operation_id),
            false,
            move |c, authority, library, sequence, _| {
                let mut counted = vec![false; requested.len()];
                let mut records = Vec::new();
                let mut changes = Vec::new();
                for entry in &sorted {
                    let Some((record, entry_state)) =
                        plan_entry(c, authority, root, library, device, sequence, entry)?
                    else {
                        continue;
                    };
                    records.push(crate::domain::library::PortableRecordEnvelope::new(
                        record, None,
                    )?);
                    changes.extend(entry_state);
                    if let Some(index) = requested.iter().position(|other| other == entry) {
                        counted[index] = true;
                    }
                }
                if records.is_empty() {
                    return Ok((
                        LibraryBatch::new(operation_id, library, ChangeOrigin::LocalEdit, vec![]),
                        counted,
                    ));
                }
                let mut batch =
                    LibraryBatch::new(operation_id, library, ChangeOrigin::LocalEdit, records);
                batch.state = changes;
                Ok((batch, counted))
            },
        )
    }
}
