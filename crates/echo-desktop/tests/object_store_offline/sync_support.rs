//! Offline/online transport double and runtime assembly for offline tests.
#![allow(dead_code)]
use super::store::{SharedWorld, TestStore};
use super::support::OfflineLibrary;
use echo_core::application::object_store::Catalog;
use echo_core::application::ports::object_store::{StoreError, VersionStore};
use echo_core::application::scan::ScanDeps;
use echo_core::domain::ids::SongId;
use echo_core::domain::object_store::identity::IdentityMap;
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_desktop::platform::sync_security::MemorySecretStore;
use echo_desktop::runtime::object_store::{
    CredentialScope, ObjectStoreAddressing, ObjectStoreConfig, ObjectStoreCredential,
    ObjectStoreEndpoint, ObjectStoreRoundContext, ObjectStoreRuntime, ObjectStoreRuntimeDeps,
    ObjectStoreRuntimeError, ObjectStoreRuntimeOptions, ObjectStoreSession, ObjectStoreTransport,
    ObjectStoreVault,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct GateState {
    entered: bool,
    released: bool,
}

/// Deterministic object-store transport: it counts connection attempts, can
/// fail as unavailable (disconnected storage), and can hold one connect open
/// to prove unrelated local work never waits for sync.
pub struct ProbeTransport {
    store: Option<Arc<dyn VersionStore>>,
    online: AtomicBool,
    block_next: AtomicBool,
    connects: AtomicUsize,
    gate: Mutex<GateState>,
    gate_cv: Condvar,
}

impl ProbeTransport {
    pub fn offline(store: Option<Arc<dyn VersionStore>>) -> Self {
        Self {
            store,
            online: AtomicBool::new(false),
            block_next: AtomicBool::new(false),
            connects: AtomicUsize::new(0),
            gate: Mutex::new(GateState::default()),
            gate_cv: Condvar::new(),
        }
    }

    pub fn online(store: Arc<dyn VersionStore>) -> Self {
        Self {
            store: Some(store),
            online: AtomicBool::new(true),
            block_next: AtomicBool::new(false),
            connects: AtomicUsize::new(0),
            gate: Mutex::new(GateState::default()),
            gate_cv: Condvar::new(),
        }
    }

    pub fn set_online(&self, online: bool) {
        self.online.store(online, Ordering::SeqCst);
    }

    pub fn connects(&self) -> usize {
        self.connects.load(Ordering::SeqCst)
    }

    pub fn block_next_connect(&self) {
        {
            let mut gate = self.gate.lock().unwrap();
            *gate = GateState::default();
        }
        self.block_next.store(true, Ordering::SeqCst);
    }

    pub fn wait_until_connect_blocked(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut gate = self.gate.lock().unwrap();
        while !gate.entered {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (next, _) = self.gate_cv.wait_timeout(gate, remaining).unwrap();
            gate = next;
        }
        drop(gate);
        true
    }

    pub fn release_connect(&self) {
        {
            let mut gate = self.gate.lock().unwrap();
            gate.released = true;
        }
        self.gate_cv.notify_all();
    }

    fn hold_connect(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut gate = self.gate.lock().unwrap();
        gate.entered = true;
        self.gate_cv.notify_all();
        while !gate.released {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            let (next, _) = self.gate_cv.wait_timeout(gate, remaining).unwrap();
            gate = next;
        }
        gate.entered = false;
        gate.released = false;
    }
}

impl ObjectStoreTransport for ProbeTransport {
    fn connect(
        &self,
        _config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        if credential.scope() != CredentialScope::Sync || credential.permits_cleanup() {
            return Err(ObjectStoreRuntimeError::Store(StoreError::Denied));
        }
        self.connects.fetch_add(1, Ordering::SeqCst);
        if self.block_next.swap(false, Ordering::SeqCst) {
            self.hold_connect();
        }
        if !self.online.load(Ordering::SeqCst) {
            return Err(ObjectStoreRuntimeError::Store(StoreError::Unavailable));
        }
        context.check().map_err(ObjectStoreRuntimeError::Store)?;
        let Some(store) = &self.store else {
            return Err(ObjectStoreRuntimeError::Store(StoreError::Unavailable));
        };
        Ok(ObjectStoreSession {
            version: store.clone(),
            content: None,
            originals: None,
            download: None,
            maintenance: None,
            claims: None,
            upload: None,
        })
    }
}

pub fn build_runtime_for_parts(
    deps: &Arc<ScanDeps>,
    database: &Arc<SqliteDatabase>,
    vault_store: Arc<MemorySecretStore>,
    transport: Arc<ProbeTransport>,
) -> ObjectStoreRuntime {
    ObjectStoreRuntime::new(
        ObjectStoreRuntimeDeps {
            control: deps.control.clone(),
            projection: database.clone(),
            libraries: database.clone(),
            devices: deps.device_id.clone(),
            vault: ObjectStoreVault::new(vault_store),
            transport,
            scan: deps.clone(),
        },
        ObjectStoreRuntimeOptions::default(),
    )
}

pub fn build_runtime(
    library: &OfflineLibrary,
    vault_store: Arc<MemorySecretStore>,
    transport: Arc<ProbeTransport>,
) -> ObjectStoreRuntime {
    build_runtime_for_parts(&library.deps, &library.database, vault_store, transport)
}

pub struct SyncSetup {
    pub vault_store: Arc<MemorySecretStore>,
    pub store: TestStore,
    pub catalog: Catalog,
    pub world: SharedWorld,
    pub map: IdentityMap,
    pub transport: Arc<ProbeTransport>,
    pub runtime: ObjectStoreRuntime,
}

/// Bind the imported song to a shared identity and install enabled vault
/// configuration for a deterministic disconnected transport.
pub fn configure_sync(library: &OfflineLibrary, song: SongId) -> SyncSetup {
    let vault_store = Arc::new(MemorySecretStore::default());
    let vault = ObjectStoreVault::new(vault_store.clone());
    let secret = vault
        .ensure_installation_secret(library.root, library.library_id())
        .unwrap();
    let (store, catalog, world, map) = library.shared_catalog_with_secret(song, secret);
    let sync_handle = ObjectStoreVault::sync_credential_handle(library.root).unwrap();
    let endpoint = ObjectStoreEndpoint::new(
        "https://objects.example.test",
        "us-test-1",
        "echo-test",
        "libraries",
        ObjectStoreAddressing::Path,
    );
    let config = ObjectStoreConfig::new(endpoint, sync_handle.clone(), None).with_enabled(true);
    let credential = ObjectStoreCredential::new(
        "echo-sync-access-key-test",
        "echo-sync-secret-key-material-do-not-leak",
        CredentialScope::Sync,
    )
    .unwrap();
    vault.save_credential(&sync_handle, &credential).unwrap();
    vault.save_config(library.root, &config).unwrap();
    let transport = Arc::new(ProbeTransport::offline(None));
    let runtime = build_runtime(library, vault_store.clone(), transport.clone());
    SyncSetup {
        vault_store,
        store,
        catalog,
        world,
        map,
        transport,
        runtime,
    }
}
