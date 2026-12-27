//! Serialized fake recording preserves directory event identity across retries.
use super::{
    candidate, commit_then_project, project_records, ChangeOrigin, ControlPlanePort, DeviceId,
    Error, LibraryBatch, LibraryRootId, MemoryDatabase, PortableRecord, PortableRecordEnvelope,
    RecordKind, Revision,
};
use crate::application::ports::{PlaybackEditPort, PlaybackRecordRequest};
use crate::domain::ids::OperationId;
use crate::domain::library::durability::{DurableStateChange, PlaybackEvent, StateKind};
use crate::domain::library::{next_hlc, HybridLogicalClock, PlayStatsRecord};
use std::collections::BTreeSet;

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

impl PlaybackEditPort for MemoryDatabase {
    fn record_library_playbacks(
        &self,
        control: &dyn ControlPlanePort,
        root: LibraryRootId,
        device: DeviceId,
        entries: &[PlaybackRecordRequest],
    ) -> Result<Vec<bool>, Error> {
        let mut store = self.lock();
        if device != store.device_id {
            return Err(Error::conflict("playback author is not the local device"));
        }
        let mut songs = BTreeSet::new();
        for entry in entries {
            if !songs.insert(entry.song) {
                return Err(Error::conflict("a playback batch must not repeat a song"));
            }
        }
        let durable = control
            .durability()
            .ok_or_else(|| Error::unavailable("playback", "directory adapter missing"))?;
        let replay = durable.recover(root)?;
        let manifest = control
            .read_manifest(root)?
            .ok_or_else(|| Error::unavailable("playback", "manifest missing"))?;
        let mut planned = store.clone();
        project_records(&mut planned, root, &replay);

        let operation_id = batch_operation_id(entries);
        let mut counted = vec![false; entries.len()];
        let mut records = Vec::new();
        let mut changes = Vec::new();
        let mut sorted: Vec<(usize, &PlaybackRecordRequest)> = entries.iter().enumerate().collect();
        sorted.sort_by_key(|(_, entry)| entry.song.as_uuid());
        for (index, entry) in sorted {
            let session = entry.session;
            let song = entry.song;
            if let Some(saved) = replay.states().find(|state| {
                state.kind == StateKind::PlaybackEvent && state.id == session.as_uuid()
            }) {
                let event: PlaybackEvent = saved
                    .payload
                    .decode()
                    .map_err(|error| Error::unavailable("playback event", error.to_string()))?;
                if event.song_uuid != song.as_uuid() {
                    return Err(Error::conflict("playback session belongs to another song"));
                }
                if self.fail_commit.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(Error::saved_pending_projection(
                        OperationId::from_uuid(operation_id),
                        Error::unavailable("test transaction", "simulated commit failure"),
                    ));
                }
                continue;
            }
            if !planned.songs.get(&song).is_some_and(|current| {
                current.root() == root && current.availability().is_visible()
            }) {
                continue;
            }
            let mut stats =
                match control.read_record(root, RecordKind::PlayStats, &song.to_string())? {
                    Some(PortableRecord::PlayStats(stats)) => stats,
                    _ => PlayStatsRecord {
                        song_uuid: song.as_uuid(),
                        revision: Revision::INITIAL,
                        updated_by_device_id: device,
                        hlc: HybridLogicalClock::default(),
                        by_device: std::collections::BTreeMap::default(),
                    },
                };
            let now = entry.qualified_at;
            let count = stats.by_device.entry(device.as_uuid()).or_default();
            *count = count
                .checked_add(1)
                .ok_or_else(|| Error::conflict("play count exhausted"))?;
            stats.revision = Revision::from_u64(
                stats
                    .revision
                    .as_u64()
                    .checked_add(1)
                    .ok_or_else(|| Error::conflict("playback revision exhausted"))?,
            );
            stats.hlc = next_hlc(stats.hlc, now / 1000);
            stats.updated_by_device_id = device;
            let record = PortableRecord::PlayStats(stats);
            records.push(PortableRecordEnvelope::new(record.clone(), None)?);
            changes.extend(candidate::freeze(
                &replay,
                manifest.library_id,
                crate::domain::sync::DeviceId::from_uuid(device.as_uuid()),
                &record,
                now,
            )?);
            changes.push(DurableStateChange::new(
                StateKind::PlaybackEvent,
                session.as_uuid(),
                serde_json::json!({"song_uuid":song.as_uuid(),"recorded_at":now}),
            ));
            counted[index] = true;
        }
        if records.is_empty() {
            *store = planned;
            return Ok(counted);
        }
        let mut batch = LibraryBatch::new(
            operation_id,
            manifest.library_id,
            ChangeOrigin::LocalEdit,
            records,
        );
        batch.state = changes;
        commit_then_project(control, root, &batch, |_| {
            let replay = durable.recover(root)?;
            let mut planned = store.clone();
            project_records(&mut planned, root, &replay);
            if self.fail_commit.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(Error::unavailable(
                    "test transaction",
                    "simulated commit failure",
                ));
            }
            *store = planned;
            Ok(())
        })?;
        Ok(counted)
    }
}
