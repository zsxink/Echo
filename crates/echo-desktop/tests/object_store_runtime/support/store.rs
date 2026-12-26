//! Local object-store stand-in and transport double for runtime tests.

use echo_core::application::ports::object_store::maintenance::{
    MaintenanceStore, MultipartUpload, RemoteObject, VersionListing,
};
use echo_core::application::ports::object_store::{
    Condition, ContentStore, ContentStream, Snapshot, Start, StoreError, StoreResult, VersionStore,
};
use echo_core::domain::object_store::maintenance::VersioningState;
use echo_core::domain::object_store::{Digest, Document, Head, Resource, MAX_INDEX_BYTES};
use echo_desktop::runtime::object_store::{
    CredentialScope, ObjectStoreConfig, ObjectStoreCredential, ObjectStoreRoundContext,
    ObjectStoreRuntimeError, ObjectStoreSession, ObjectStoreTransport,
};
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct StoreState {
    head: Option<Snapshot>,
    objects: HashMap<String, Vec<u8>>,
    modified: HashMap<String, u64>,
    head_reads: usize,
    page_reads: usize,
    page_writes: usize,
    publications: usize,
    deletes: usize,
    deny: bool,
    deny_deletes: bool,
    lose_response: bool,
}

#[derive(Default)]
struct Gate {
    block_next: bool,
    entered: bool,
    released: bool,
}

pub struct RuntimeStore {
    state: Mutex<StoreState>,
    gate: Mutex<Gate>,
    gate_cv: Condvar,
    head_gate: Mutex<Gate>,
    head_cv: Condvar,
}

impl Default for RuntimeStore {
    fn default() -> Self {
        Self {
            state: Mutex::new(StoreState::default()),
            gate: Mutex::new(Gate::default()),
            gate_cv: Condvar::new(),
            head_gate: Mutex::new(Gate::default()),
            head_cv: Condvar::new(),
        }
    }
}

impl RuntimeStore {
    pub fn seed(&self, head: &Head) {
        let encoded = head.encode().unwrap();
        let token = Digest::of(&encoded).to_string();
        let mut state = self.state.lock().unwrap();
        state.objects.insert("head.json".into(), encoded);
        state.modified.insert("head.json".into(), 1_000_000);
        state.head = Some(Snapshot {
            head: head.clone(),
            token,
        });
    }

    pub fn clear_head(&self) {
        let mut state = self.state.lock().unwrap();
        state.head = None;
        state.objects.remove("head.json");
        state.modified.remove("head.json");
    }

    pub fn put_object(&self, key: &str, bytes: &[u8], modified_epoch_secs: u64) {
        let mut state = self.state.lock().unwrap();
        state.objects.insert(key.to_owned(), bytes.to_vec());
        state.modified.insert(key.to_owned(), modified_epoch_secs);
    }

    pub fn object(&self, key: &str) -> Option<Vec<u8>> {
        self.state.lock().unwrap().objects.get(key).cloned()
    }

    pub fn remove_object(&self, key: &str) -> Option<Vec<u8>> {
        let mut state = self.state.lock().unwrap();
        state.modified.remove(key);
        state.objects.remove(key)
    }

    pub fn object_keys(&self) -> Vec<String> {
        self.state.lock().unwrap().objects.keys().cloned().collect()
    }

    pub fn delete_count(&self) -> usize {
        self.state.lock().unwrap().deletes
    }

    pub fn set_deny_deletes(&self, deny: bool) {
        self.state.lock().unwrap().deny_deletes = deny;
    }

    pub fn reset_counters(&self) {
        let mut state = self.state.lock().unwrap();
        state.head_reads = 0;
        state.page_reads = 0;
        state.page_writes = 0;
        state.publications = 0;
        state.deletes = 0;
    }

    pub fn publications(&self) -> usize {
        self.state.lock().unwrap().publications
    }

    pub fn head_reads(&self) -> usize {
        self.state.lock().unwrap().head_reads
    }

    pub fn page_writes(&self) -> usize {
        self.state.lock().unwrap().page_writes
    }

    pub fn set_deny(&self, deny: bool) {
        self.state.lock().unwrap().deny = deny;
    }

    pub fn lose_next_response(&self) {
        self.state.lock().unwrap().lose_response = true;
    }

    pub fn block_next_head(&self) {
        let mut gate = self.head_gate.lock().unwrap();
        gate.block_next = true;
        gate.entered = false;
        gate.released = false;
    }

    pub fn wait_until_head_blocked(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut gate = self.head_gate.lock().unwrap();
        while !gate.entered {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.head_cv.wait_timeout(gate, remaining).unwrap();
            gate = next;
        }
        drop(gate);
        true
    }

    pub fn release_head(&self) {
        let mut gate = self.head_gate.lock().unwrap();
        gate.released = true;
        drop(gate);
        self.head_cv.notify_all();
    }

    pub fn block_next_publish(&self) {
        let mut gate = self.gate.lock().unwrap();
        gate.block_next = true;
        gate.entered = false;
        gate.released = false;
    }

    pub fn wait_until_publish_blocked(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut gate = self.gate.lock().unwrap();
        while !gate.entered {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.gate_cv.wait_timeout(gate, remaining).unwrap();
            gate = next;
        }
        drop(gate);
        true
    }

    pub fn release_publish(&self) {
        let mut gate = self.gate.lock().unwrap();
        gate.released = true;
        drop(gate);
        self.gate_cv.notify_all();
    }

    pub fn head_version(&self) -> Option<u64> {
        self.state
            .lock()
            .unwrap()
            .head
            .as_ref()
            .map(|snapshot| snapshot.head.version)
    }

    fn enter_head_gate(&self) {
        let mut gate = self.head_gate.lock().unwrap();
        if gate.block_next {
            gate.block_next = false;
            gate.entered = true;
            self.head_cv.notify_all();
            while !gate.released {
                gate = self.head_cv.wait(gate).unwrap();
            }
            gate.entered = false;
            gate.released = false;
        }
    }

    fn enter_publish_gate(&self) {
        let mut gate = self.gate.lock().unwrap();
        if gate.block_next {
            gate.block_next = false;
            gate.entered = true;
            self.gate_cv.notify_all();
            while !gate.released {
                gate = self.gate_cv.wait(gate).unwrap();
            }
            gate.entered = false;
            gate.released = false;
        }
    }
}

impl VersionStore for RuntimeStore {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        self.enter_head_gate();
        let mut state = self.state.lock().unwrap();
        state.head_reads += 1;
        if state.deny {
            return Err(StoreError::Denied);
        }
        let snapshot = state.head.as_ref().ok_or(StoreError::Missing)?;
        let changed = (known != Some(snapshot.token.as_str())).then(|| snapshot.clone());
        drop(state);
        Ok(changed)
    }

    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        self.enter_publish_gate();
        let mut state = self.state.lock().unwrap();
        if state.deny {
            return Err(StoreError::Denied);
        }
        match (condition, &state.head) {
            (Condition::Create, None) => (),
            (Condition::Match(token), Some(snapshot)) if token == snapshot.token => {
                snapshot.head.validate_successor(candidate)?;
            }
            _ => return Err(StoreError::Changed),
        }
        let encoded = candidate.encode()?;
        let token = Digest::of(&encoded).to_string();
        state.objects.insert("head.json".into(), encoded);
        state.modified.insert("head.json".into(), 1_000_000);
        state.head = Some(Snapshot {
            head: candidate.clone(),
            token: token.clone(),
        });
        state.publications += 1;
        if std::mem::take(&mut state.lose_response) {
            return Err(StoreError::Unknown);
        }
        drop(state);
        Ok(token)
    }

    fn page(&self, reference: &echo_core::domain::object_store::PageRef) -> StoreResult<Vec<u8>> {
        let mut state = self.state.lock().unwrap();
        state.page_reads += 1;
        state
            .objects
            .get(&reference.key)
            .cloned()
            .ok_or(StoreError::Missing)
    }

    fn create_page(
        &self,
        reference: &echo_core::domain::object_store::PageRef,
        bytes: &[u8],
    ) -> StoreResult<()> {
        reference.validate(MAX_INDEX_BYTES)?;
        if reference.byte_len != bytes.len() || reference.digest != Digest::of(bytes) {
            return Err(StoreError::Invalid);
        }
        let mut state = self.state.lock().unwrap();
        if state.objects.contains_key(&reference.key) {
            return Err(StoreError::Changed);
        }
        state.objects.insert(reference.key.clone(), bytes.to_vec());
        state.page_writes += 1;
        drop(state);
        Ok(())
    }
}

impl ContentStore for RuntimeStore {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        let state = self.state.lock().unwrap();
        let bytes = state
            .objects
            .get(&resource.key())
            .cloned()
            .ok_or(StoreError::Missing)?;
        drop(state);
        let token = Digest::of(&bytes).to_string();
        let len = u64::try_from(bytes.len()).unwrap();
        let mut reader = Cursor::new(bytes);
        if let Start::Resume { offset, token: old } = start {
            if old != token || offset >= len {
                return Err(StoreError::Changed);
            }
            reader.set_position(offset);
        }
        Ok(ContentStream {
            reader: Box::new(reader),
            token,
        })
    }

    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .map_err(|_| StoreError::Unavailable)?;
        if u64::try_from(bytes.len()).unwrap() != resource.byte_len
            || Digest::of(&bytes) != resource.digest
        {
            return Err(StoreError::Invalid);
        }
        let mut state = self.state.lock().unwrap();
        if state.objects.contains_key(&resource.key()) {
            return Err(StoreError::Changed);
        }
        state.objects.insert(resource.key(), bytes);
        state.modified.insert(resource.key(), 1_000_000);
        drop(state);
        Ok(resource.digest.to_string())
    }
}

impl MaintenanceStore for RuntimeStore {
    fn list_objects(&self, prefix: &str) -> StoreResult<Vec<RemoteObject>> {
        let state = self.state.lock().unwrap();
        if state.deny {
            return Err(StoreError::Denied);
        }
        let mut objects: Vec<RemoteObject> = state
            .objects
            .iter()
            .filter(|(key, _)| key.starts_with(prefix))
            .map(|(key, bytes)| RemoteObject {
                key: key.clone(),
                byte_len: u64::try_from(bytes.len()).unwrap(),
                token: Digest::of(bytes).to_string(),
                modified_epoch_secs: state.modified.get(key).copied(),
            })
            .collect();
        objects.sort_by(|left, right| left.key.cmp(&right.key));
        drop(state);
        Ok(objects)
    }

    fn head_object(&self, key: &str) -> StoreResult<RemoteObject> {
        let state = self.state.lock().unwrap();
        if state.deny {
            return Err(StoreError::Denied);
        }
        let bytes = state.objects.get(key).ok_or(StoreError::Missing)?;
        let object = RemoteObject {
            key: key.to_owned(),
            byte_len: u64::try_from(bytes.len()).unwrap(),
            token: Digest::of(bytes).to_string(),
            modified_epoch_secs: state.modified.get(key).copied(),
        };
        drop(state);
        Ok(object)
    }

    fn read_object(&self, key: &str, limit: usize) -> StoreResult<Vec<u8>> {
        let state = self.state.lock().unwrap();
        if state.deny {
            return Err(StoreError::Denied);
        }
        let bytes = state.objects.get(key).ok_or(StoreError::Missing)?;
        if bytes.len() > limit {
            return Err(StoreError::Invalid);
        }
        let result = bytes.clone();
        drop(state);
        Ok(result)
    }

    fn list_multipart_uploads(&self, _prefix: &str) -> StoreResult<Vec<MultipartUpload>> {
        if self.state.lock().unwrap().deny {
            return Err(StoreError::Denied);
        }
        Ok(Vec::new())
    }

    fn list_versions(&self, _prefix: &str) -> StoreResult<VersionListing> {
        if self.state.lock().unwrap().deny {
            return Err(StoreError::Denied);
        }
        Ok(VersionListing {
            state: VersioningState::Disabled,
            versions: Vec::new(),
        })
    }

    fn delete_object(&self, key: &str, token: &str) -> StoreResult<()> {
        let mut state = self.state.lock().unwrap();
        if state.deny || state.deny_deletes {
            return Err(StoreError::Denied);
        }
        let bytes = state.objects.get(key).ok_or(StoreError::Missing)?;
        if Digest::of(bytes).to_string() != token {
            return Err(StoreError::Changed);
        }
        state.objects.remove(key);
        state.modified.remove(key);
        state.deletes += 1;
        drop(state);
        Ok(())
    }
}

pub struct RuntimeTransport {
    pub store: Arc<RuntimeStore>,
    connects: AtomicUsize,
    last_scope: Mutex<Option<CredentialScope>>,
    last_access: Mutex<Option<String>>,
    last_context: Mutex<Option<ObjectStoreRoundContext>>,
}

impl RuntimeTransport {
    pub const fn new(store: Arc<RuntimeStore>) -> Self {
        Self {
            store,
            connects: AtomicUsize::new(0),
            last_scope: Mutex::new(None),
            last_access: Mutex::new(None),
            last_context: Mutex::new(None),
        }
    }

    pub fn connects(&self) -> usize {
        self.connects.load(Ordering::SeqCst)
    }

    pub fn last_scope(&self) -> Option<CredentialScope> {
        *self.last_scope.lock().unwrap()
    }

    pub fn last_access(&self) -> Option<String> {
        self.last_access.lock().unwrap().clone()
    }

    pub fn last_context(&self) -> Option<ObjectStoreRoundContext> {
        self.last_context.lock().unwrap().clone()
    }
}

impl ObjectStoreTransport for RuntimeTransport {
    fn connect(
        &self,
        _config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        *self.last_scope.lock().unwrap() = Some(credential.scope());
        *self.last_access.lock().unwrap() = Some(credential.access_key_id().to_owned());
        *self.last_context.lock().unwrap() = Some(context.clone());
        Ok(ObjectStoreSession {
            version: self.store.clone(),
            content: None,
            originals: None,
            download: None,
            maintenance: None,
            claims: None,
            upload: None,
        })
    }
}
