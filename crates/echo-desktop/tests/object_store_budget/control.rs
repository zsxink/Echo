//! Compact in-memory local directory for the large budget fixtures.
//!
//! It exercises the real `ControlPlanePort`, durability journal, identity
//! mapping and publication paths without rewriting a SQLite snapshot for every
//! one of 50,000 songs. Local control operations and returned records are
//! counted; local directory disk I/O is therefore reported as not modelled.

use super::metrics::ControlStats;
use echo_core::application::ports::object_store::download::DownloadFiles;
use echo_core::application::ports::*;
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::library::durability::*;
use echo_core::domain::library::*;
use echo_core::domain::object_store::journal::{Body, Fact, LocalKey, Scope};
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::*;
use echo_core::error::Error;
use echo_core::LibraryRootId;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

struct ControlState {
    manifest: Option<LibraryManifest>,
    records: BTreeMap<(RecordKind, Uuid), PortableRecordEnvelope>,
    state: BTreeMap<String, DurableStateChange>,
    state_order: Vec<String>,
    resources: BTreeMap<String, DurableResource>,
    seq: u64,
    head_digest: String,
    operations: HashMap<Uuid, LibraryCommit>,
    outcomes: HashMap<Uuid, CommitOutcome>,
    stats: ControlStats,
}

fn active_scope(state: &ControlState) -> Result<Option<Scope>, Error> {
    let mut active = None;
    for change in state
        .state_order
        .iter()
        .filter_map(|key| state.state.get(key))
    {
        if change.kind == StateKind::ObjectStore
            && change
                .payload
                .pointer("/body/fact")
                .and_then(serde_json::Value::as_str)
                == Some("binding")
        {
            let fact = Fact::decode(change)?;
            if let Body::Binding { enabled } = fact.body {
                active = enabled.then_some(fact.scope);
            }
        }
    }
    Ok(active)
}

fn capture_candidates(
    state: &ControlState,
    batch: &LibraryBatch,
) -> Result<Option<LibraryBatch>, Error> {
    if !matches!(
        batch.origin,
        ChangeOrigin::LocalEdit | ChangeOrigin::Import | ChangeOrigin::Scan
    ) || batch.records.is_empty()
    {
        return Ok(None);
    }
    let Some(scope) = active_scope(state)? else {
        return Ok(None);
    };
    let wanted: std::collections::BTreeSet<LocalKey> = batch
        .records
        .iter()
        .map(|envelope| LocalKey::of(envelope.record()))
        .collect();
    let mut existing = std::collections::BTreeMap::new();
    for change in state
        .state_order
        .iter()
        .filter_map(|key| state.state.get(key))
    {
        if change.kind == StateKind::ObjectStore
            && change
                .payload
                .pointer("/body/fact")
                .and_then(serde_json::Value::as_str)
                == Some("candidate")
        {
            let fact = Fact::decode(change)?;
            if fact.scope == scope {
                if let Body::Candidate { key, operation } = fact.body {
                    if wanted.contains(&key) {
                        existing.insert(key, operation);
                    }
                }
            }
        }
    }
    let mut augmented: Option<LibraryBatch> = None;
    for envelope in &batch.records {
        let record = envelope.record();
        let key = LocalKey::of(record);
        let target = augmented.get_or_insert_with(|| batch.clone());
        if existing.get(&key).copied().flatten().is_none() {
            if let Some(old) = state.records.get(&(key.kind, key.id)) {
                target.state.push(Fact::change(
                    scope,
                    Body::Baseline {
                        key,
                        previous: Some(Box::new(old.record().clone())),
                    },
                )?);
            }
        }
        target.state.push(Fact::change(
            scope,
            Body::Candidate {
                key,
                operation: Some(batch.operation_id),
            },
        )?);
    }
    Ok(augmented)
}

pub struct LocalControl {
    local: LibraryId,
    state: Mutex<ControlState>,
}

impl LocalControl {
    pub fn new(local: LibraryId) -> Self {
        Self {
            local,
            state: Mutex::new(ControlState {
                manifest: Some(LibraryManifest::new(local, "object-store-budget")),
                records: BTreeMap::new(),
                state: BTreeMap::new(),
                state_order: Vec::new(),
                resources: BTreeMap::new(),
                seq: 0,
                head_digest: String::new(),
                operations: HashMap::new(),
                outcomes: HashMap::new(),
                stats: ControlStats::default(),
            }),
        }
    }

    pub fn stats(&self) -> ControlStats {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stats
            .clone()
    }

    pub fn reset_stats(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.stats = ControlStats::default();
    }

    pub fn count_records(&self, kind: RecordKind) -> usize {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .records
            .keys()
            .filter(|(record_kind, _)| *record_kind == kind)
            .count()
    }

    pub fn playback_event_count(&self, song: Uuid) -> usize {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .state
            .values()
            .filter(|change| change.kind == StateKind::PlaybackEvent)
            .filter(|change| {
                serde_json::from_value::<PlaybackEvent>(change.payload.clone())
                    .is_ok_and(|event| event.song_uuid == song)
            })
            .count()
    }

    pub fn apply(&self, batch: &LibraryBatch) -> Result<CommitOutcome, Error> {
        self.commit_batch(batch)
    }

    /// Record one qualified local listen through the real local playback
    /// contract: a `PlayStatsRecord` bucket bump and its `PlaybackEvent`
    /// identity commit together as one `LocalEdit` batch. Candidate capture
    /// runs inside the same directory commit, so later `admit_edits` derives
    /// the shared delta from the durable record instead of a handwritten count.
    pub fn record_playback(
        &self,
        song: Uuid,
        session: Uuid,
        qualified_at: u64,
        device: DeviceId,
    ) -> Result<bool, Error> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for change in state.state.values() {
            if change.kind == StateKind::PlaybackEvent && change.id == session {
                let event: PlaybackEvent = serde_json::from_value(change.payload.clone())
                    .map_err(|_| Error::conflict("invalid playback event"))?;
                if event.song_uuid != song {
                    return Err(Error::conflict("playback session belongs to another song"));
                }
                return Ok(false);
            }
        }
        if !matches!(
            state.records.get(&(RecordKind::Song, song)),
            Some(envelope) if matches!(envelope.record(), PortableRecord::Song(_))
        ) {
            return Ok(false);
        }
        let mut stats_record = match state.records.get(&(RecordKind::PlayStats, song)) {
            Some(envelope) => match envelope.record() {
                PortableRecord::PlayStats(existing) => existing.clone(),
                _ => return Err(Error::conflict("play stats record kind mismatch")),
            },
            None => PlayStatsRecord {
                song_uuid: song,
                revision: echo_core::domain::ids::Revision::INITIAL,
                updated_by_device_id: device,
                hlc: HybridLogicalClock::default(),
                by_device: BTreeMap::new(),
            },
        };
        let count = stats_record.by_device.entry(device.as_uuid()).or_default();
        *count = count
            .checked_add(1)
            .ok_or_else(|| Error::conflict("play count exhausted"))?;
        stats_record.revision = echo_core::domain::ids::Revision::from_u64(
            stats_record
                .revision
                .as_u64()
                .checked_add(1)
                .ok_or_else(|| Error::conflict("playback revision exhausted"))?,
        );
        stats_record.hlc = next_hlc(stats_record.hlc, qualified_at / 1000);
        stats_record.updated_by_device_id = device;
        let mut batch = LibraryBatch::new(
            session,
            self.local,
            ChangeOrigin::LocalEdit,
            vec![envelope(PortableRecord::PlayStats(stats_record))],
        );
        batch.state.push(DurableStateChange::new(
            StateKind::PlaybackEvent,
            session,
            serde_json::json!({"song_uuid": song, "recorded_at": qualified_at}),
        ));
        drop(state);
        self.commit_batch(&batch)?;
        Ok(true)
    }

    fn commit_batch(&self, batch: &LibraryBatch) -> Result<CommitOutcome, Error> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let augmented = capture_candidates(&state, batch)?;
        let batch = augmented.as_ref().unwrap_or(batch);
        batch.validate()?;
        state.stats.commits = state.stats.commits.saturating_add(1);
        if let Some(existing) = state.operations.get(&batch.operation_id) {
            if existing.batch != *batch {
                return Err(Error::conflict("operation changed"));
            }
            return Ok(state.outcomes[&batch.operation_id].clone());
        }
        let seq = state.seq + 1;
        let predecessor = (state.seq > 0).then(|| state.head_digest.clone());
        let digest = LibraryCommit::calculate_digest(batch, seq, predecessor.as_deref())?;
        for item in &batch.records {
            let record = item.record();
            if let PortableRecord::Tombstone(tombstone) = record {
                state
                    .records
                    .insert((RecordKind::Tombstone, tombstone.object_uuid), item.clone());
                state
                    .records
                    .remove(&(tombstone.deleted_kind, tombstone.object_uuid));
            } else {
                state
                    .records
                    .insert((record.kind(), record.object_uuid()), item.clone());
            }
        }
        for change in &batch.state {
            let key = change.storage_key()?;
            if !state.state.contains_key(&key) {
                state.state_order.push(key.clone());
            }
            state.state.insert(key, change.clone());
        }
        for resource in &batch.resources {
            state
                .resources
                .insert(resource.content_hash.clone(), resource.clone());
        }
        let commit = LibraryCommit {
            batch: batch.clone(),
            library_commit_seq: seq,
            predecessor_digest: predecessor,
            digest: digest.clone(),
        };
        let outcome = CommitOutcome {
            operation_id: batch.operation_id,
            library_commit_seq: seq,
            status: CommitStatus::Complete,
            reason: None,
        };
        state.operations.insert(batch.operation_id, commit);
        state.outcomes.insert(batch.operation_id, outcome.clone());
        state.seq = seq;
        state.head_digest = digest;
        drop(state);
        Ok(outcome)
    }

    fn checkpoint(&self, state: &ControlState, full: bool) -> LibraryCheckpoint {
        LibraryCheckpoint {
            library_id: self.local,
            library_commit_seq: state.seq,
            head_digest: state.head_digest.clone(),
            records: if full {
                state.records.values().cloned().collect()
            } else {
                Vec::new()
            },
            state: state
                .state_order
                .iter()
                .filter_map(|key| state.state.get(key).cloned())
                .collect(),
            resources: state.resources.values().cloned().collect(),
        }
    }

    fn replay(&self, full: bool) -> Arc<LibraryReplay> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.stats.recoveries = state.stats.recoveries.saturating_add(1);
        let checkpoint = self.checkpoint(&state, full);
        state.stats.replay_records = state
            .stats
            .replay_records
            .saturating_add(checkpoint.records.len() as u64);
        drop(state);
        Arc::new(LibraryReplay {
            checkpoint: Some(checkpoint),
            commits: Vec::new(),
        })
    }
}

pub struct LocalSession<'a> {
    control: &'a LocalControl,
    replay: Arc<LibraryReplay>,
}

impl LibraryWriteSession for LocalSession<'_> {
    fn replay(&self) -> &Arc<LibraryReplay> {
        &self.replay
    }

    fn commit(&mut self, batch: &LibraryBatch) -> Result<CommitOutcome, Error> {
        let outcome = self.control.commit_batch(batch)?;
        self.replay = self.control.replay(false);
        Ok(outcome)
    }
}

impl ControlPlaneInventoryPort for LocalControl {
    fn records_present(&self, _root: LibraryRootId) -> Result<bool, Error> {
        Ok(false)
    }
}

impl ControlPlanePort for LocalControl {
    fn durability(&self) -> Option<&dyn LibraryDurabilityPort> {
        Some(self)
    }

    fn write_manifest(
        &self,
        _root: LibraryRootId,
        manifest: &LibraryManifest,
    ) -> Result<(), Error> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .manifest = Some(manifest.clone());
        Ok(())
    }

    fn read_manifest(&self, _root: LibraryRootId) -> Result<Option<LibraryManifest>, Error> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .manifest
            .clone())
    }

    fn write_record(&self, _root: LibraryRootId, record: &PortableRecord) -> Result<(), Error> {
        let item = envelope(record.clone());
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .records
            .insert((record.kind(), record.object_uuid()), item);
        Ok(())
    }

    fn read_record(
        &self,
        _root: LibraryRootId,
        kind: RecordKind,
        object_uuid: &str,
    ) -> Result<Option<PortableRecord>, Error> {
        let id = Uuid::parse_str(object_uuid).map_err(|_| Error::conflict("invalid record id"))?;
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .records
            .get(&(kind, id))
            .map(|item| item.record().clone()))
    }

    fn delete_record(
        &self,
        _root: LibraryRootId,
        kind: RecordKind,
        object_uuid: &str,
    ) -> Result<(), Error> {
        let id = Uuid::parse_str(object_uuid).map_err(|_| Error::conflict("invalid record id"))?;
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .records
            .remove(&(kind, id));
        Ok(())
    }

    fn list_records(&self, _root: LibraryRootId, kind: RecordKind) -> Result<Vec<String>, Error> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .records
            .iter()
            .filter(|((record_kind, _), _)| *record_kind == kind)
            .map(|(_, item)| {
                serde_json::to_string(item.record()).map_err(|_| Error::conflict("encode record"))
            })
            .collect()
    }

    fn control_plane_usable(&self, _root: LibraryRootId) -> Result<bool, Error> {
        Ok(true)
    }

    fn manifest_state(&self, _root: LibraryRootId) -> Result<ManifestState, Error> {
        let manifest = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .manifest
            .clone();
        Ok(manifest.map_or(ManifestState::Absent, ManifestState::Compatible))
    }

    fn read_record_document(
        &self,
        _root: LibraryRootId,
        kind: RecordKind,
        object_uuid: &str,
    ) -> Result<Option<PortableRecordDocument>, Error> {
        let Ok(id) = Uuid::parse_str(object_uuid) else {
            return Ok(None);
        };
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .records
            .get(&(kind, id))
            .cloned()
            .map(PortableRecordDocument::V2))
    }
}

impl LibraryAssetPort for LocalControl {
    fn write_asset(&self, _root: LibraryRootId, bytes: &[u8]) -> Result<String, Error> {
        Ok(Digest::of(bytes).to_string())
    }

    fn read_asset(&self, _root: LibraryRootId, _hash: &str) -> Result<Option<Vec<u8>>, Error> {
        Ok(None)
    }
}

impl LibraryWriteSessionPort for LocalControl {
    fn begin_write(
        &self,
        _root: LibraryRootId,
    ) -> Result<Option<Box<dyn LibraryWriteSession + '_>>, Error> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stats
            .begin_writes += 1;
        Ok(Some(Box::new(LocalSession {
            control: self,
            replay: self.replay(false),
        })))
    }
}

impl LibraryDurabilityPort for LocalControl {
    fn commit(&self, _root: LibraryRootId, batch: &LibraryBatch) -> Result<CommitOutcome, Error> {
        self.commit_batch(batch)
    }

    fn recover(&self, _root: LibraryRootId) -> Result<Arc<LibraryReplay>, Error> {
        Ok(self.replay(true))
    }

    fn replay_projection(
        &self,
        _root: LibraryRootId,
        _mode: ProjectionReplayMode,
    ) -> Result<Arc<LibraryReplay>, Error> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stats
            .replay_calls += 1;
        Ok(self.replay(false))
    }

    fn persisted_head_sequence(&self, _root: LibraryRootId) -> Result<Option<u64>, Error> {
        Ok(Some(
            self.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .seq,
        ))
    }

    fn read_operation(
        &self,
        _root: LibraryRootId,
        id: Uuid,
    ) -> Result<Option<LibraryCommit>, Error> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .operations
            .get(&id)
            .cloned())
    }

    fn operation_status(
        &self,
        _root: LibraryRootId,
        id: Uuid,
    ) -> Result<Option<CommitOutcome>, Error> {
        Ok(self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .outcomes
            .get(&id)
            .cloned())
    }
}

#[derive(Default)]
pub struct LocalProjection;

impl LibraryProjectionVerifiedPort for LocalProjection {
    fn project_verified_library_suffix(
        &self,
        _root: LibraryRootId,
        _replay: &Arc<LibraryReplay>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn project_verified_library_commit(
        &self,
        _root: LibraryRootId,
        _commit: &LibraryCommit,
    ) -> Result<bool, Error> {
        Ok(true)
    }
}

impl LibraryProjectionPort for LocalProjection {
    fn projection_status(&self, _root: LibraryRootId) -> Result<LibraryProjectionStatus, Error> {
        Ok(LibraryProjectionStatus::default())
    }

    fn read_recovery_records(&self, _root: LibraryRootId) -> Result<LibraryRecoveryRecords, Error> {
        Ok(LibraryRecoveryRecords::default())
    }

    fn project_library_commits(
        &self,
        _root: LibraryRootId,
        _replay: &Arc<LibraryReplay>,
    ) -> Result<(), Error> {
        Ok(())
    }
}

pub struct LocalLibraries {
    pub root: LibraryRootId,
    pub path: PathBuf,
}

impl LibraryRepository for LocalLibraries {
    fn active_root(&self) -> Result<Option<LibraryRoot>, Error> {
        Ok(Some(LibraryRoot::new(
            self.root,
            self.path.clone(),
            true,
            true,
        )))
    }

    fn by_id(&self, id: LibraryRootId) -> Result<Option<LibraryRoot>, Error> {
        Ok((id == self.root).then(|| LibraryRoot::new(self.root, self.path.clone(), true, true)))
    }

    fn upsert(&self, _root: &LibraryRoot) -> Result<(), Error> {
        Ok(())
    }

    fn deactivate(&self, _id: LibraryRootId) -> Result<(), Error> {
        Ok(())
    }
}

pub fn envelope(record: PortableRecord) -> PortableRecordEnvelope {
    PortableRecordEnvelope::new(record, None).expect("valid portable record envelope")
}

pub fn song_record(id: Uuid, path: &str, digest: Digest, device: DeviceId) -> SongRecord {
    SongRecord {
        song_uuid: id,
        revision: echo_core::domain::ids::Revision::INITIAL,
        updated_by_device_id: device,
        hlc: HybridLogicalClock::new(1, 0),
        media_path: LibraryRelativePath::new(path).expect("valid fixture media path"),
        content_hash: digest.to_string(),
        added_at: 1,
        title: Some(format!("song-{id}")),
        artist: None,
        album: None,
    }
}

pub fn song_batch(library: LibraryId, songs: &[SongRecord]) -> LibraryBatch {
    LibraryBatch::new(
        Uuid::new_v4(),
        library,
        ChangeOrigin::LocalEdit,
        songs
            .iter()
            .map(|song| envelope(PortableRecord::Song(song.clone())))
            .collect(),
    )
}

pub fn installation(root: LibraryRootId, local: LibraryId) -> Installation {
    Installation::load(
        root,
        local,
        Uuid::from_u128(0x1234_5678_1111_4000_8000_0000_0000_0001),
    )
    .expect("valid fixture installation")
}

#[allow(dead_code)]
fn _download_type(_: &dyn DownloadFiles) {}
