//! Real Core-backed desktop backend test harness: reuses the runtime fixture's
//! real composition root/SQLite/vault and adds transfer ports to the stand-in.

use crate::runtime_support::{RuntimeFixture, RuntimeStore};
use echo_core::application::object_store::incremental::Incremental;
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::object_store::{join, Catalog};
use echo_core::application::ports::object_store::download::DownloadFiles;
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::{LocalOriginalSource, StoreResult};
use echo_core::application::ports::DeviceIdProvider;
use echo_core::domain::ids::{Revision, SongId};
use echo_core::domain::library::durability::{
    ChangeOrigin, DurableStateChange, LibraryBatch, StateKind,
};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryRelativePath, PortableRecord, PortableRecordEnvelope, RecordKind,
    SongRecord, TombstoneRecord,
};
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::{Digest, Record};
use echo_core::domain::sync::{DeleteIntentAction, LocalDeleteIntent, ObjectKey as SyncKey};
use echo_core::error::Error as CoreError;
use echo_core::LibraryRootId;
use echo_desktop::runtime::object_store::{
    CoreBackend, CredentialScope, ObjectStoreConfig, ObjectStoreCredential,
    ObjectStoreRoundContext, ObjectStoreRuntimeError, ObjectStoreSession, ObjectStoreTransport,
};
use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub struct TestOriginals {
    roots: Mutex<HashMap<LibraryRootId, PathBuf>>,
}

impl TestOriginals {
    pub fn new() -> Self {
        Self {
            roots: Mutex::new(HashMap::new()),
        }
    }

    pub fn add(&self, root: LibraryRootId, path: PathBuf) {
        self.roots.lock().unwrap().insert(root, path);
    }
}

impl LocalOriginalSource for TestOriginals {
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
    ) -> Result<Option<Box<dyn Read + Send>>, CoreError> {
        let base = self.roots.lock().unwrap().get(&root).cloned();
        let Some(base) = base else {
            return Ok(None);
        };
        match File::open(base.join(path.as_str())) {
            Ok(file) => Ok(Some(Box::new(file))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(_) => Err(CoreError::unavailable(
                "local original",
                "original is unavailable",
            )),
        }
    }
}

pub struct BackendTransport {
    pub store: Arc<RuntimeStore>,
    pub originals: Arc<TestOriginals>,
    pub download: Arc<dyn DownloadFiles>,
    last_scope: Mutex<Option<CredentialScope>>,
    fail_next: AtomicBool,
}

impl BackendTransport {
    pub fn new(
        store: Arc<RuntimeStore>,
        originals: Arc<TestOriginals>,
        download: Arc<dyn DownloadFiles>,
    ) -> Self {
        Self {
            store,
            originals,
            download,
            last_scope: Mutex::new(None),
            fail_next: AtomicBool::new(false),
        }
    }

    pub fn fail_next_connect(&self) {
        self.fail_next.store(true, Ordering::SeqCst);
    }

    pub fn last_scope(&self) -> Option<CredentialScope> {
        *self.last_scope.lock().unwrap()
    }

    fn connect_scope(
        &self,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
        maintenance: bool,
    ) -> StoreResult<ObjectStoreSession> {
        context.check()?;
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Err(echo_core::application::ports::object_store::StoreError::Unavailable);
        }
        let allowed = if maintenance {
            credential.scope() == CredentialScope::Maintenance && credential.permits_cleanup()
        } else {
            credential.scope() == CredentialScope::Sync && !credential.permits_cleanup()
        };
        if !allowed {
            return Err(echo_core::application::ports::object_store::StoreError::Denied);
        }
        *self.last_scope.lock().unwrap() = Some(credential.scope());
        Ok(ObjectStoreSession {
            version: self.store.clone(),
            content: Some(self.store.clone()),
            originals: Some(self.originals.clone()),
            download: Some(self.download.clone()),
            maintenance: maintenance.then(|| self.store.clone() as Arc<dyn MaintenanceStore>),
            claims: None,
            upload: None,
        })
    }

    fn connect_checked(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
        maintenance: bool,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        let _ = config;
        self.connect_scope(credential, context, maintenance)
            .map_err(ObjectStoreRuntimeError::Store)
    }
}

impl ObjectStoreTransport for BackendTransport {
    fn connect(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect_checked(config, credential, context, false)
    }

    fn connect_read_only(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect_checked(config, credential, context, false)
    }

    fn connect_repair(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect_checked(config, credential, context, false)
    }

    fn connect_repair_read_only(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect_checked(config, credential, context, false)
    }

    fn connect_maintenance_read_only(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect_checked(config, credential, context, true)
    }

    fn connect_maintenance(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect_checked(config, credential, context, true)
    }
}

pub struct BackendHarness {
    pub fixture: RuntimeFixture,
    pub transport: Arc<BackendTransport>,
    pub backend: CoreBackend,
}

impl BackendHarness {
    pub fn new() -> Self {
        let fixture = RuntimeFixture::new();
        let originals = Arc::new(TestOriginals::new());
        originals.add(fixture.root, fixture.library_path.clone());
        let transport = Arc::new(BackendTransport::new(
            fixture.store.clone(),
            originals,
            fixture.download.clone(),
        ));
        let backend = CoreBackend::new(
            fixture.runtime.clone(),
            fixture.deps.clone(),
            transport.clone(),
        );
        let harness = Self {
            fixture,
            transport,
            backend,
        };
        harness.seed_audio_objects();
        harness
    }

    fn seed_audio_objects(&self) {
        let bytes = b"fixture-audio";
        let digest = echo_core::domain::object_store::Digest::of(bytes);
        let catalog =
            echo_core::application::object_store::Catalog::load(self.fixture.store.as_ref())
                .unwrap();
        for record in catalog.records() {
            if let echo_core::domain::object_store::Record::Resource { resource } = record {
                if resource.digest == digest {
                    self.fixture
                        .store
                        .put_object(&resource.key(), bytes, 1_000_000);
                }
            }
        }
    }

    pub fn write_local_audio(&self) {
        let replay = self
            .fixture
            .deps
            .control
            .durability()
            .unwrap()
            .recover(self.fixture.root)
            .unwrap();
        let manifest = echo_core::application::object_store::join::LocalManifest::read(
            &replay,
            &echo_core::application::object_store::identity::Evidence::default(),
        )
        .unwrap();
        for song in manifest.songs.values() {
            let path = self
                .fixture
                .library_path
                .join(song.record.media_path.as_str());
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, b"fixture-audio").unwrap();
        }
    }

    pub fn publish_remote(
        &self,
        changes: impl IntoIterator<Item = echo_core::application::object_store::Change>,
    ) -> u64 {
        let mut catalog = Catalog::load(self.fixture.store.as_ref()).unwrap();
        let mut next = catalog.snapshot().head.next().unwrap();
        let writer_id = crate::runtime_support::REMOTE_WRITER;
        let batch_id = catalog
            .snapshot()
            .head
            .receipts
            .iter()
            .find(|receipt| receipt.writer_id == writer_id)
            .map_or(1, |receipt| receipt.batch_id + 1);
        next.receipts
            .retain(|receipt| receipt.writer_id != writer_id);
        next.receipts
            .push(echo_core::domain::object_store::Receipt {
                writer_id,
                batch_id,
                intent_hash: Digest::of(format!("backend-test-{writer_id}-{batch_id}").as_bytes()),
                result: echo_core::domain::object_store::Outcome::Applied,
                result_version: next.version,
            });
        let plan = catalog
            .prepare(self.fixture.store.as_ref(), next, changes)
            .unwrap();
        plan.publish(&mut catalog, self.fixture.store.as_ref())
            .unwrap();
        catalog.snapshot().head.version
    }

    pub fn commit_local(&self, root: LibraryRootId, records: Vec<PortableRecord>) -> Uuid {
        let local = self
            .fixture
            .deps
            .control
            .read_manifest(root)
            .unwrap()
            .unwrap()
            .library_id;
        let envelopes = records
            .into_iter()
            .map(|record| PortableRecordEnvelope::new(record, None).unwrap())
            .collect();
        let batch = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::LocalEdit, envelopes);
        self.fixture
            .deps
            .control
            .durability()
            .unwrap()
            .commit(root, &batch)
            .unwrap();
        batch.operation_id
    }

    pub fn add_local_song(
        &self,
        root: LibraryRootId,
        library_path: &std::path::Path,
        song_id: Uuid,
        media_path: &str,
        bytes: &[u8],
        title: &str,
    ) {
        let local = self
            .fixture
            .deps
            .control
            .read_manifest(root)
            .unwrap()
            .unwrap()
            .library_id;
        let digest = Digest::of(bytes);
        let path = library_path.join(media_path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
        let record = PortableRecord::Song(SongRecord {
            song_uuid: song_id,
            revision: Revision::INITIAL,
            updated_by_device_id: self.fixture.database.current_device_id(),
            hlc: HybridLogicalClock::new(1, 0),
            media_path: LibraryRelativePath::new(media_path).unwrap(),
            content_hash: digest.to_string(),
            added_at: 1,
            title: Some(title.into()),
            artist: None,
            album: None,
        });
        let batch = LibraryBatch::new(
            Uuid::new_v4(),
            local,
            ChangeOrigin::LocalEdit,
            vec![PortableRecordEnvelope::new(record, None).unwrap()],
        );
        self.fixture
            .deps
            .control
            .durability()
            .unwrap()
            .commit(root, &batch)
            .unwrap();
    }

    pub fn active_root(&self) -> LibraryRootId {
        use echo_core::application::ports::LibraryRepository;
        self.fixture.database.active_root().unwrap().unwrap().id()
    }

    pub fn remove_resource_blob(&self) {
        let catalog = Catalog::load(self.fixture.store.as_ref()).unwrap();
        for record in catalog.records() {
            if let Record::Resource { resource } = record {
                self.fixture.store.remove_object(&resource.key());
            }
        }
    }

    pub fn local_song_path(&self, root: LibraryRootId) -> String {
        let replay = self
            .fixture
            .deps
            .control
            .durability()
            .unwrap()
            .recover(root)
            .unwrap();
        let manifest = echo_core::application::object_store::join::LocalManifest::read(
            &replay,
            &echo_core::application::object_store::identity::Evidence::default(),
        )
        .unwrap();
        manifest
            .songs
            .values()
            .next()
            .map(|song| song.record.media_path.as_str().to_owned())
            .unwrap()
    }

    pub fn commit_song_deletion(&self, root: LibraryRootId, song_id: Uuid) {
        let local = self
            .fixture
            .deps
            .control
            .read_manifest(root)
            .unwrap()
            .unwrap()
            .library_id;
        let intent =
            LocalDeleteIntent::begin(SyncKey::Song(SongId::from_uuid(song_id)), 100).unwrap();
        let open_batch = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::LocalEdit, vec![]);
        let mut open_batch = open_batch;
        open_batch.state.push(DurableStateChange::new(
            StateKind::DeleteIntent,
            intent.intent_id.as_uuid(),
            serde_json::to_value(&intent).unwrap(),
        ));
        let durable = self.fixture.deps.control.durability().unwrap();
        durable.commit(root, &open_batch).unwrap();
        let mut finalized = intent;
        finalized
            .resolve(
                DeleteIntentAction::DeadlineReached,
                finalized.undo_deadline_ms,
            )
            .unwrap();
        let tombstone = TombstoneRecord {
            object_uuid: song_id,
            deleted_kind: RecordKind::Song,
            revision: Revision::from_u64(2),
            updated_by_device_id: self.fixture.database.current_device_id(),
            hlc: HybridLogicalClock::new(2, 0),
        };
        let mut batch = LibraryBatch::new(
            Uuid::new_v4(),
            local,
            ChangeOrigin::LocalEdit,
            vec![PortableRecordEnvelope::new(PortableRecord::Tombstone(tombstone), None).unwrap()],
        );
        batch.state.push(DurableStateChange::new(
            StateKind::DeleteIntent,
            finalized.intent_id.as_uuid(),
            serde_json::to_value(&finalized).unwrap(),
        ));
        durable.commit(root, &batch).unwrap();
    }

    pub fn confirm_join_clone(&self, root: LibraryRootId) {
        let replay = self
            .fixture
            .deps
            .control
            .durability()
            .unwrap()
            .recover(root)
            .unwrap();
        let old_scope = join::active_scope(&replay).unwrap().unwrap();
        let local = self
            .fixture
            .deps
            .control
            .read_manifest(root)
            .unwrap()
            .unwrap()
            .library_id;
        let vault = echo_desktop::runtime::object_store::ObjectStoreVault::new(
            self.fixture.vault_store.clone(),
        );
        let secret = vault.ensure_installation_secret(root, local).unwrap();
        let installation = Installation::load(root, local, secret).unwrap();
        let journal = Journal {
            control: self.fixture.deps.control.as_ref(),
            projection: self.fixture.database.as_ref(),
            root,
            scope: old_scope,
            installation,
        };
        let _joined = journal.confirm_join(self.fixture.store.as_ref()).unwrap();
        self.apply_remote_incremental(root);
    }

    pub fn admit_local_edits(&self, root: LibraryRootId) {
        let replay = self
            .fixture
            .deps
            .control
            .durability()
            .unwrap()
            .recover(root)
            .unwrap();
        let scope = join::active_scope(&replay).unwrap().unwrap();
        let vault = echo_desktop::runtime::object_store::ObjectStoreVault::new(
            self.fixture.vault_store.clone(),
        );
        let secret = vault
            .load_installation_secret(root, scope.local)
            .unwrap()
            .unwrap();
        let installation = Installation::load(root, scope.local, secret).unwrap();
        let journal = Journal {
            control: self.fixture.deps.control.as_ref(),
            projection: self.fixture.database.as_ref(),
            root,
            scope,
            installation,
        };
        let mut pass = Incremental::open(&journal, self.fixture.store.as_ref()).unwrap();
        let admitted = pass
            .admit_edits(&journal, self.fixture.database.current_device_id())
            .unwrap();
        assert!(admitted > 0, "expected a local edit to admit");
    }

    pub fn apply_remote_incremental(&self, root: LibraryRootId) {
        let replay = self
            .fixture
            .deps
            .control
            .durability()
            .unwrap()
            .recover(root)
            .unwrap();
        let scope = join::active_scope(&replay).unwrap().unwrap();
        let vault = echo_desktop::runtime::object_store::ObjectStoreVault::new(
            self.fixture.vault_store.clone(),
        );
        let secret = vault
            .load_installation_secret(root, scope.local)
            .unwrap()
            .unwrap();
        let installation = Installation::load(root, scope.local, secret).unwrap();
        let journal = Journal {
            control: self.fixture.deps.control.as_ref(),
            projection: self.fixture.database.as_ref(),
            root,
            scope,
            installation,
        };
        let store = self.fixture.store.as_ref();
        let device = self.fixture.database.current_device_id();
        let mut pass = Incremental::open(&journal, store).unwrap();
        loop {
            if pass.remaining() == 0 {
                break;
            }
            let state = pass.state().clone();
            let catalog = Catalog::load(store).unwrap();
            let applied = pass
                .apply_next(&journal, |incoming, identities| {
                    Incremental::restore_batch_with(
                        &journal, incoming, device, identities, &state, &catalog,
                    )
                    .map_err(|_| CoreError::conflict("restore translation failed"))
                })
                .unwrap();
            if !applied {
                break;
            }
        }
        let _ = pass.finish(&journal, store, true).unwrap();
    }
}
