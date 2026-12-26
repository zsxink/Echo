//! In-memory maintenance port that reads the same object map as `MemoryStore`,
//! so maintenance locks published during a test are observed synchronously.
#![allow(dead_code, clippy::missing_panics_doc)]

use echo_core::application::object_store::{Catalog, Change};
use echo_core::application::ports::object_store::maintenance::{
    MaintenanceStore, MultipartUpload, ObjectVersion, RemoteObject, VersionListing,
};
use echo_core::application::ports::object_store::{
    Condition, StoreError, StoreResult, VersionStore,
};
use echo_core::domain::object_store::maintenance::VersioningState;
use echo_core::domain::object_store::{Digest, Document, Head, Mode, Outcome, Receipt, Record};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;
use uuid::Uuid;

pub struct FakeMaintenance<'a> {
    pub memory: &'a super::memory::MemoryStore,
    pub state: Mutex<MaintenanceState>,
}

pub struct MaintenanceState {
    pub extra: BTreeMap<String, RemoteObject>,
    pub bodies: BTreeMap<String, Vec<u8>>,
    pub hidden: BTreeSet<String>,
    pub uploads: Vec<MultipartUpload>,
    pub versions: VersionListing,
    pub list_error: Option<StoreError>,
    pub uploads_error: Option<StoreError>,
    pub versions_error: Option<StoreError>,
    pub head_errors: BTreeMap<String, StoreError>,
    pub read_errors: BTreeMap<String, StoreError>,
    pub delete_errors: VecDeque<StoreError>,
    pub deleted: Vec<(String, String)>,
}

impl Default for MaintenanceState {
    fn default() -> Self {
        Self {
            extra: BTreeMap::new(),
            bodies: BTreeMap::new(),
            hidden: BTreeSet::new(),
            uploads: Vec::new(),
            versions: VersionListing {
                state: VersioningState::Disabled,
                versions: Vec::new(),
            },
            list_error: None,
            uploads_error: None,
            versions_error: None,
            head_errors: BTreeMap::new(),
            read_errors: BTreeMap::new(),
            delete_errors: VecDeque::new(),
            deleted: Vec::new(),
        }
    }
}

impl<'a> FakeMaintenance<'a> {
    pub fn new(memory: &'a super::memory::MemoryStore) -> Self {
        Self {
            memory,
            state: Mutex::new(MaintenanceState {
                versions: VersionListing {
                    state: VersioningState::Disabled,
                    versions: Vec::new(),
                },
                ..MaintenanceState::default()
            }),
        }
    }

    fn head_object(memory: &super::memory::MemoryStore) -> Option<RemoteObject> {
        memory.0.lock().unwrap().head.as_ref().map(|snapshot| {
            let bytes = snapshot.head.encode().unwrap();
            RemoteObject {
                key: "head.json".into(),
                byte_len: bytes.len() as u64,
                token: snapshot.token.clone(),
                modified_epoch_secs: Some(100),
            }
        })
    }

    fn memory_object(memory: &super::memory::MemoryStore, key: &str) -> Option<RemoteObject> {
        if key == "head.json" {
            return Self::head_object(memory);
        }
        memory
            .0
            .lock()
            .unwrap()
            .objects
            .get(key)
            .map(|bytes| RemoteObject {
                key: key.into(),
                byte_len: bytes.len() as u64,
                token: format!("token:{key}"),
                modified_epoch_secs: Some(100),
            })
    }

    fn memory_body(memory: &super::memory::MemoryStore, key: &str) -> Option<Vec<u8>> {
        if key == "head.json" {
            return memory
                .0
                .lock()
                .unwrap()
                .head
                .as_ref()
                .map(|snapshot| snapshot.head.encode().unwrap());
        }
        memory.0.lock().unwrap().objects.get(key).cloned()
    }

    pub fn put(&self, key: &str, body: &[u8], modified: Option<u64>) -> RemoteObject {
        let object = RemoteObject {
            key: key.into(),
            byte_len: body.len() as u64,
            token: format!("token:{key}"),
            modified_epoch_secs: modified,
        };
        let mut state = self.state.lock().unwrap();
        state.extra.insert(key.into(), object.clone());
        state.bodies.insert(key.into(), body.to_vec());
        object
    }

    pub fn put_object(&self, object: RemoteObject) {
        self.state
            .lock()
            .unwrap()
            .extra
            .insert(object.key.clone(), object);
    }

    pub fn hide(&self, key: &str) {
        self.state.lock().unwrap().hidden.insert(key.into());
    }

    pub fn set_uploads(&self, uploads: Vec<MultipartUpload>) {
        self.state.lock().unwrap().uploads = uploads;
    }

    pub fn fail_list(&self, error: StoreError) {
        self.state.lock().unwrap().list_error = Some(error);
    }

    pub fn fail_uploads(&self, error: StoreError) {
        self.state.lock().unwrap().uploads_error = Some(error);
    }

    pub fn fail_versions(&self, error: StoreError) {
        self.state.lock().unwrap().versions_error = Some(error);
    }

    pub fn fail_head(&self, key: &str, error: StoreError) {
        self.state
            .lock()
            .unwrap()
            .head_errors
            .insert(key.into(), error);
    }

    pub fn fail_read(&self, key: &str, error: StoreError) {
        self.state
            .lock()
            .unwrap()
            .read_errors
            .insert(key.into(), error);
    }

    pub fn fail_delete(&self, error: StoreError) {
        self.state.lock().unwrap().delete_errors.push_back(error);
    }

    pub fn deleted(&self) -> Vec<(String, String)> {
        self.state.lock().unwrap().deleted.clone()
    }

    pub fn object(&self, key: &str) -> Option<RemoteObject> {
        let state = self.state.lock().unwrap();
        state
            .extra
            .get(key)
            .cloned()
            .or_else(|| Self::memory_object(self.memory, key))
    }
}

impl MaintenanceStore for FakeMaintenance<'_> {
    fn list_objects(&self, _prefix: &str) -> StoreResult<Vec<RemoteObject>> {
        let state = self.state.lock().unwrap();
        if let Some(error) = state.list_error {
            return Err(error);
        }
        let mut objects = BTreeMap::new();
        let keys: Vec<String> = self
            .memory
            .0
            .lock()
            .unwrap()
            .objects
            .keys()
            .cloned()
            .collect();
        for key in keys {
            if !state.hidden.contains(&key) {
                objects.insert(
                    key.clone(),
                    Self::memory_object(self.memory, &key).expect("memory object"),
                );
            }
        }
        if let Some(head) = Self::head_object(self.memory) {
            if !state.hidden.contains("head.json") {
                objects.insert("head.json".into(), head);
            }
        }
        for (key, object) in &state.extra {
            if !state.hidden.contains(key) {
                objects.insert(key.clone(), object.clone());
            }
        }
        Ok(objects.into_values().collect())
    }

    fn head_object(&self, key: &str) -> StoreResult<RemoteObject> {
        let state = self.state.lock().unwrap();
        if let Some(error) = state.head_errors.get(key) {
            return Err(*error);
        }
        state
            .extra
            .get(key)
            .cloned()
            .filter(|_| !state.hidden.contains(key))
            .or_else(|| {
                (!state.hidden.contains(key))
                    .then(|| Self::memory_object(self.memory, key))
                    .flatten()
            })
            .ok_or(StoreError::Missing)
    }

    fn read_object(&self, key: &str, limit: usize) -> StoreResult<Vec<u8>> {
        let state = self.state.lock().unwrap();
        if let Some(error) = state.read_errors.get(key) {
            return Err(*error);
        }
        let body = state
            .bodies
            .get(key)
            .cloned()
            .or_else(|| Self::memory_body(self.memory, key))
            .filter(|_| !state.hidden.contains(key))
            .ok_or(StoreError::Missing)?;
        drop(state);
        if body.len() > limit {
            return Err(StoreError::Invalid);
        }
        Ok(body)
    }

    fn list_multipart_uploads(&self, _prefix: &str) -> StoreResult<Vec<MultipartUpload>> {
        let state = self.state.lock().unwrap();
        if let Some(error) = state.uploads_error {
            return Err(error);
        }
        Ok(state.uploads.clone())
    }

    fn list_versions(&self, _prefix: &str) -> StoreResult<VersionListing> {
        let state = self.state.lock().unwrap();
        if let Some(error) = state.versions_error {
            return Err(error);
        }
        Ok(state.versions.clone())
    }

    fn delete_object(&self, key: &str, token: &str) -> StoreResult<()> {
        let mut state = self.state.lock().unwrap();
        if let Some(error) = state.delete_errors.pop_front() {
            return Err(error);
        }
        let object = state
            .extra
            .get(key)
            .cloned()
            .or_else(|| Self::memory_object(self.memory, key))
            .ok_or(StoreError::Missing)?;
        if object.token != token {
            return Err(StoreError::Changed);
        }
        state.hidden.insert(key.into());
        state.deleted.push((key.into(), token.into()));
        drop(state);
        Ok(())
    }
}

pub fn next(catalog: &Catalog) -> Head {
    let mut head = catalog.snapshot().head.next().unwrap();
    head.mode = Mode::Normal;
    head.initial_publish.complete = true;
    let writer_id = head.initial_publish.writer_id;
    let batch_id = head
        .receipts
        .first()
        .map_or(1, |receipt| receipt.batch_id + 1);
    head.receipts = vec![Receipt {
        writer_id,
        batch_id,
        result_version: head.version,
        intent_hash: Digest::of(&batch_id.to_le_bytes()),
        result: Outcome::Applied,
    }];
    head
}

pub fn publish(store: &super::memory::MemoryStore, records: Vec<Record>) -> Catalog {
    let mut catalog = Catalog::load(store).unwrap();
    let plan = catalog
        .prepare(store, next(&catalog), records.into_iter().map(Change::from))
        .unwrap();
    plan.publish(&mut catalog, store).unwrap();
    catalog
}

pub fn fresh_store() -> (super::memory::MemoryStore, Catalog) {
    let store = super::memory::MemoryStore::default();
    let root = Head::initial(Uuid::from_u128(1), Uuid::from_u128(2));
    store.publish(Condition::Create, &root).unwrap();
    let catalog = publish(&store, Vec::new());
    (store, catalog)
}

pub fn blob_key(space: Uuid, bytes: &[u8]) -> String {
    echo_core::domain::object_store::blob_key(space, Digest::of(bytes))
}

pub fn version_listing(history: bool) -> VersionListing {
    let mut versions = vec![ObjectVersion {
        key: "head.json".into(),
        version_id: "v1".into(),
        is_latest: true,
        delete_marker: false,
        byte_len: 10,
        modified_epoch_secs: Some(100),
    }];
    if history {
        versions.push(ObjectVersion {
            key: "head.json".into(),
            version_id: "v0".into(),
            is_latest: false,
            delete_marker: true,
            byte_len: 7,
            modified_epoch_secs: Some(90),
        });
    }
    VersionListing {
        state: if history {
            VersioningState::Enabled
        } else {
            VersioningState::Disabled
        },
        versions,
    }
}
