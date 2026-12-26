//! In-memory local directory, projection, files and store wrapper for join tests.
//! The directory keeps a compact checkpoint plus operation receipts so large
//! 5,000-song scenarios exercise the real comparison/publication logic without
//! SQLite or a remote service.
#![allow(dead_code, clippy::wildcard_imports, clippy::missing_panics_doc)]

use crate::memory::MemoryStore;
use echo_core::application::ports::object_store::download::*;
use echo_core::application::ports::object_store::*;
use echo_core::application::ports::*;
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::library::durability::*;
use echo_core::domain::library::*;
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::*;
use echo_core::{error::Error, LibraryRootId};
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Cursor, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub fn audio(bytes: &[u8]) -> identity::Audio {
    identity::Audio {
        digest: Digest::of(bytes),
        byte_len: bytes.len() as u64,
    }
}

pub fn song_record(id: Uuid, path: &str, bytes: &[u8]) -> SongRecord {
    SongRecord {
        song_uuid: id,
        revision: echo_core::domain::ids::Revision::INITIAL,
        updated_by_device_id: DeviceId::from_uuid(Uuid::from_u128(7)),
        hlc: HybridLogicalClock::new(1, 0),
        media_path: LibraryRelativePath::new(path).unwrap(),
        content_hash: Digest::of(bytes).to_string(),
        added_at: 1,
        title: Some(format!("song-{id}")),
        artist: None,
        album: None,
    }
}

pub fn envelope(record: PortableRecord) -> PortableRecordEnvelope {
    PortableRecordEnvelope::new(record, None).unwrap()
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
}

pub struct JoinControl {
    local: LibraryId,
    state: Mutex<ControlState>,
    assets: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl JoinControl {
    pub fn new(root: LibraryRootId, local: LibraryId) -> Self {
        let _ = root;
        Self {
            local,
            assets: Mutex::default(),
            state: Mutex::new(ControlState {
                manifest: Some(LibraryManifest::new(local, "join-test")),
                records: BTreeMap::new(),
                state: BTreeMap::new(),
                state_order: Vec::new(),
                resources: BTreeMap::new(),
                seq: 0,
                head_digest: String::new(),
                operations: HashMap::new(),
                outcomes: HashMap::new(),
            }),
        }
    }

    pub fn apply(&self, batch: &LibraryBatch) -> Result<CommitOutcome, Error> {
        self.commit_batch(batch)
    }

    pub fn recovered_seq(&self) -> u64 {
        self.state.lock().unwrap().seq
    }

    fn commit_batch(&self, batch: &LibraryBatch) -> Result<CommitOutcome, Error> {
        batch.validate()?;
        let mut state = self.state.lock().unwrap();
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
            resources: if full {
                state.resources.values().cloned().collect()
            } else {
                Vec::new()
            },
        }
    }

    fn replay(&self, full: bool) -> Arc<LibraryReplay> {
        let state = self.state.lock().unwrap();
        Arc::new(LibraryReplay {
            checkpoint: Some(self.checkpoint(&state, full)),
            commits: Vec::new(),
        })
    }
}

pub struct JoinSession<'a> {
    control: &'a JoinControl,
    replay: Arc<LibraryReplay>,
}

impl LibraryWriteSession for JoinSession<'_> {
    fn replay(&self) -> &Arc<LibraryReplay> {
        &self.replay
    }

    fn commit(&mut self, batch: &LibraryBatch) -> Result<CommitOutcome, Error> {
        let outcome = self.control.commit_batch(batch)?;
        self.replay = self.control.replay(false);
        Ok(outcome)
    }
}

impl ControlPlaneInventoryPort for JoinControl {
    fn records_present(&self, _root: LibraryRootId) -> Result<bool, Error> {
        Ok(false)
    }
}

impl ControlPlanePort for JoinControl {
    fn durability(&self) -> Option<&dyn LibraryDurabilityPort> {
        Some(self)
    }

    fn write_manifest(
        &self,
        _root: LibraryRootId,
        manifest: &LibraryManifest,
    ) -> Result<(), Error> {
        self.state.lock().unwrap().manifest = Some(manifest.clone());
        Ok(())
    }

    fn read_manifest(&self, _root: LibraryRootId) -> Result<Option<LibraryManifest>, Error> {
        Ok(self.state.lock().unwrap().manifest.clone())
    }

    fn write_record(&self, _root: LibraryRootId, record: &PortableRecord) -> Result<(), Error> {
        let item = envelope(record.clone());
        self.state
            .lock()
            .unwrap()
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
            .unwrap()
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
        self.state.lock().unwrap().records.remove(&(kind, id));
        Ok(())
    }

    fn list_records(&self, _root: LibraryRootId, kind: RecordKind) -> Result<Vec<String>, Error> {
        let state = self.state.lock().unwrap();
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
        let manifest = self.state.lock().unwrap().manifest.clone();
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
            .unwrap()
            .records
            .get(&(kind, id))
            .cloned()
            .map(PortableRecordDocument::V2))
    }
}

impl LibraryAssetPort for JoinControl {
    fn write_asset(&self, _root: LibraryRootId, bytes: &[u8]) -> Result<String, Error> {
        let hash = Digest::of(bytes).to_string();
        self.assets
            .lock()
            .unwrap()
            .insert(hash.clone(), bytes.to_vec());
        Ok(hash)
    }

    fn read_asset(&self, _root: LibraryRootId, hash: &str) -> Result<Option<Vec<u8>>, Error> {
        Ok(self.assets.lock().unwrap().get(hash).cloned())
    }
}

impl LibraryWriteSessionPort for JoinControl {
    fn begin_write(
        &self,
        _root: LibraryRootId,
    ) -> Result<Option<Box<dyn LibraryWriteSession + '_>>, Error> {
        Ok(Some(Box::new(JoinSession {
            control: self,
            replay: self.replay(false),
        })))
    }
}

impl LibraryDurabilityPort for JoinControl {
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
        Ok(self.replay(false))
    }

    fn persisted_head_sequence(&self, _root: LibraryRootId) -> Result<Option<u64>, Error> {
        Ok(Some(self.state.lock().unwrap().seq))
    }

    fn read_operation(
        &self,
        _root: LibraryRootId,
        id: Uuid,
    ) -> Result<Option<LibraryCommit>, Error> {
        Ok(self.state.lock().unwrap().operations.get(&id).cloned())
    }

    fn operation_status(
        &self,
        _root: LibraryRootId,
        id: Uuid,
    ) -> Result<Option<CommitOutcome>, Error> {
        Ok(self.state.lock().unwrap().outcomes.get(&id).cloned())
    }
}

#[derive(Default)]
pub struct JoinProjection;

impl LibraryProjectionVerifiedPort for JoinProjection {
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

impl LibraryProjectionPort for JoinProjection {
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

pub struct JoinLibraries {
    pub root: LibraryRootId,
}

impl LibraryRepository for JoinLibraries {
    fn active_root(&self) -> Result<Option<LibraryRoot>, Error> {
        Ok(Some(LibraryRoot::new(
            self.root,
            PathBuf::from("/tmp/echo-join"),
            true,
            true,
        )))
    }

    fn by_id(&self, id: LibraryRootId) -> Result<Option<LibraryRoot>, Error> {
        Ok((id == self.root)
            .then(|| LibraryRoot::new(id, PathBuf::from("/tmp/echo-join"), true, true)))
    }

    fn upsert(&self, _root: &LibraryRoot) -> Result<(), Error> {
        Ok(())
    }

    fn deactivate(&self, _id: LibraryRootId) -> Result<(), Error> {
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct MemoryFiles {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    read_bytes: Arc<AtomicU64>,
}

impl MemoryFiles {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn read_bytes(&self) -> u64 {
        self.read_bytes.load(Ordering::SeqCst)
    }

    pub fn reset_read_bytes(&self) {
        self.read_bytes.store(0, Ordering::SeqCst);
    }

    fn key(root: LibraryRootId, path: &str) -> String {
        format!("{}:{path}", root.as_uuid())
    }

    pub fn put(&self, root: LibraryRootId, path: &str, bytes: &[u8]) {
        self.files
            .lock()
            .unwrap()
            .insert(Self::key(root, path), bytes.to_vec());
    }

    pub fn get(&self, root: LibraryRootId, path: &str) -> Option<Vec<u8>> {
        self.files
            .lock()
            .unwrap()
            .get(&Self::key(root, path))
            .cloned()
    }

    pub fn remove(&self, root: LibraryRootId, path: &str) {
        self.files.lock().unwrap().remove(&Self::key(root, path));
    }

    pub fn contains(&self, root: LibraryRootId, path: &str) -> bool {
        self.files
            .lock()
            .unwrap()
            .contains_key(&Self::key(root, path))
    }

    pub fn len(&self) -> usize {
        self.files.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

struct CountingReader<R> {
    inner: R,
    read_bytes: Arc<AtomicU64>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        self.read_bytes.fetch_add(read as u64, Ordering::Relaxed);
        Ok(read)
    }
}

impl LocalOriginalSource for MemoryFiles {
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
    ) -> Result<Option<Box<dyn Read + Send>>, Error> {
        Ok(self.get(root, path.as_str()).map(|bytes| {
            Box::new(CountingReader {
                inner: Cursor::new(bytes),
                read_bytes: self.read_bytes.clone(),
            }) as Box<dyn Read + Send>
        }))
    }
}

struct MemorySlot {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    key: String,
    expected_hash: String,
    expected_len: u64,
    bytes: Vec<u8>,
}

impl MemorySlot {
    fn verify_bytes(&self) -> Result<(), Error> {
        if self.bytes.len() as u64 != self.expected_len
            || Digest::of(&self.bytes).to_string() != self.expected_hash
        {
            return Err(Error::conflict("download content mismatch"));
        }
        Ok(())
    }
}

impl Write for MemorySlot {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl DownloadSlot for MemorySlot {
    fn restore(&mut self) -> Result<Option<Prefix>, Error> {
        Ok(Some(Prefix {
            offset: 0,
            token: String::new(),
            hasher: blake3::Hasher::new(),
        }))
    }

    fn restart(&mut self) -> Result<(), Error> {
        self.bytes.clear();
        Ok(())
    }

    fn persist(&mut self, _prefix: &Prefix) -> Result<(), Error> {
        Ok(())
    }

    fn publish(&mut self) -> Result<(), Error> {
        self.verify_bytes()?;
        let mut files = self.files.lock().unwrap();
        if files.contains_key(&self.key) {
            return Err(Error::conflict("destination original already exists"));
        }
        files.insert(self.key.clone(), self.bytes.clone());
        drop(files);
        Ok(())
    }

    fn verify(&self) -> Result<(), Error> {
        self.verify_bytes()
    }
}

impl DownloadFiles for MemoryFiles {
    fn stage(&self, intent: &DownloadIntent) -> Result<Box<dyn DownloadSlot>, Error> {
        Ok(Box::new(MemorySlot {
            files: self.files.clone(),
            key: Self::key(intent.root, &intent.destination.relative_path),
            expected_hash: intent.destination.content_hash.clone(),
            expected_len: intent.destination.byte_length,
            bytes: Vec::new(),
        }))
    }

    fn complete(
        &self,
        _root: LibraryRootId,
        _operation: Uuid,
        _batch_digest: &str,
    ) -> Result<(), Error> {
        Ok(())
    }
}

pub struct CountingStore<'a> {
    pub inner: &'a MemoryStore,
    creates: AtomicUsize,
    opens: AtomicUsize,
    publications: AtomicUsize,
    pub next_publish_error: Mutex<Option<StoreError>>,
}

impl<'a> CountingStore<'a> {
    pub const fn new(inner: &'a MemoryStore) -> Self {
        Self {
            inner,
            creates: AtomicUsize::new(0),
            opens: AtomicUsize::new(0),
            publications: AtomicUsize::new(0),
            next_publish_error: Mutex::new(None),
        }
    }

    pub fn creates(&self) -> usize {
        self.creates.load(Ordering::SeqCst)
    }

    pub fn opens(&self) -> usize {
        self.opens.load(Ordering::SeqCst)
    }

    pub fn publications(&self) -> usize {
        self.publications.load(Ordering::SeqCst)
    }

    pub fn reset(&self) {
        self.creates.store(0, Ordering::SeqCst);
        self.opens.store(0, Ordering::SeqCst);
        self.publications.store(0, Ordering::SeqCst);
    }
}

impl VersionStore for CountingStore<'_> {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        self.inner.head(known)
    }

    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        self.publications.fetch_add(1, Ordering::SeqCst);
        let fault = self.next_publish_error.lock().unwrap().take();
        if let Some(error) = fault {
            return Err(error);
        }
        self.inner.publish(condition, candidate)
    }

    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        self.inner.page(reference)
    }

    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        self.inner.create_page(reference, bytes)
    }
}

impl ContentStore for CountingStore<'_> {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        self.opens.fetch_add(1, Ordering::SeqCst);
        self.inner.open(resource, start)
    }

    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
        self.creates.fetch_add(1, Ordering::SeqCst);
        self.inner.create(resource, reader)
    }
}

pub fn installation(root: LibraryRootId, local: LibraryId) -> Installation {
    Installation::load(
        root,
        local,
        Uuid::from_u128(0x1234_5678_1111_4000_8000_0000_0000_0001),
    )
    .unwrap()
}
