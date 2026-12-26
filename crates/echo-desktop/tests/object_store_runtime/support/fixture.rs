//! Deterministic desktop runtime fixture: real composition root, SQLite,
//! durable directory and secure-store double.

use super::build::{assemble_root, build_runtime, copy_tree};
use super::store::{RuntimeStore, RuntimeTransport};
use echo_core::application::object_store::incremental::Incremental;
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::object_store::{Catalog, Change};
use echo_core::application::ports::object_store::VersionStore;
use echo_core::application::ports::{
    DeviceIdProvider, LibraryRepository, PlaybackEditPort, PlaybackRecordRequest, SongRepository,
};
use echo_core::domain::entities::{LibraryRoot, Song};
use echo_core::domain::ids::{PlaybackSessionId, Revision, SongId};
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{
    HybridLogicalClock, LibraryId, LibraryManifest, LibraryRelativePath, PortableRecord,
    PortableRecordEnvelope, SongRecord,
};
use echo_core::domain::object_store::identity::{Audio, Basis, Mapping, Status};
use echo_core::domain::object_store::journal::{Body, Fact, Recovery};
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::{
    Digest, Head, Mode, Outcome, Receipt, Record, Resource, ResourceKind,
};
use echo_core::infrastructure::filesystem::RootRegistry;
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_core::{LibraryRootId, RelativeMediaPath};
use echo_desktop::platform::sync_security::{MemorySecretStore, SecretHandle};
use echo_desktop::runtime::object_store::{
    CredentialScope, ObjectStoreAddressing, ObjectStoreConfig, ObjectStoreCredential,
    ObjectStoreEndpoint, ObjectStoreEvent, ObjectStoreRuntime, ObjectStoreStatus, ObjectStoreVault,
    RoundSummary, WaitOutcome,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use uuid::Uuid;

pub const WRITER: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
pub const REMOTE_WRITER: Uuid = Uuid::from_u128(0x4444_4444_4444_4444_8444_4444_4444_4444);
pub const SHARED: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);
pub const SONG: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3333);
pub const SYNC_ACCESS: &str = "echo-sync-access-key-test";
pub const SYNC_SECRET: &str = "echo-sync-secret-key-material-do-not-leak";
pub const MAINT_ACCESS: &str = "echo-maintenance-access-key-test";
pub const MAINT_SECRET: &str = "echo-maintenance-secret-key-material-do-not-leak";

pub struct RuntimeFixture {
    pub dir: TempDir,
    pub library_path: PathBuf,
    pub root: LibraryRootId,
    pub local: LibraryId,
    pub config: ObjectStoreConfig,
    pub vault_store: Arc<MemorySecretStore>,
    pub store: Arc<RuntimeStore>,
    pub transport: Arc<RuntimeTransport>,
    pub runtime: ObjectStoreRuntime,
    pub deps: Arc<echo_core::application::scan::ScanDeps>,
    pub database: Arc<SqliteDatabase>,
    pub registry: RootRegistry,
    pub download: Arc<dyn echo_core::application::ports::object_store::download::DownloadFiles>,
    pub observers: Arc<Mutex<Vec<ObjectStoreStatus>>>,
    pub threshold: u32,
    pub budget: Duration,
}

impl RuntimeFixture {
    pub fn new() -> Self {
        Self::build(true, true)
    }

    pub fn new_disabled() -> Self {
        Self::build(false, true)
    }

    pub fn new_unconfigured() -> Self {
        Self::build(false, false)
    }

    #[allow(clippy::too_many_lines)] // One complete real composition-root fixture setup.
    fn build(enabled: bool, configured: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let library_path = dir.path().join("library");
        std::fs::create_dir(&library_path).unwrap();
        let root = LibraryRootId::new();
        let local = LibraryId::from_uuid(Uuid::new_v4());
        let (deps, database, registry, download) = assemble_root(
            &dir.path().join("echo.sqlite"),
            &dir.path().join("covers"),
            root,
            &library_path,
        );
        deps.control
            .write_manifest(root, &LibraryManifest::new(local, "runtime-fixture"))
            .unwrap();
        deps.fs.establish_write_capability(root).unwrap();

        let store = Arc::new(RuntimeStore::default());
        let mut initial_head = Head::initial(SHARED, REMOTE_WRITER);
        initial_head.version = 99;
        initial_head.mode = Mode::Normal;
        initial_head.initial_publish.complete = true;
        store.seed(&initial_head);
        let audio_bytes = b"fixture-audio";
        let audio_digest = Digest::of(audio_bytes);
        let mut remote = Catalog::load(store.as_ref()).unwrap();
        let mut next = remote.snapshot().head.next().unwrap();
        next.mode = Mode::Normal;
        next.initial_publish.complete = true;
        next.receipts = vec![Receipt {
            writer_id: REMOTE_WRITER,
            batch_id: 1,
            intent_hash: Digest::of(&next.version.to_le_bytes()),
            result: Outcome::Applied,
            result_version: next.version,
        }];
        let changes = vec![
            Change::from(Record::Resource {
                resource: Resource {
                    digest: audio_digest,
                    byte_len: u64::try_from(audio_bytes.len()).unwrap(),
                    resource_space_id: next.resource_space_id,
                    kind: ResourceKind::Audio,
                    mime: "audio/flac".into(),
                    songs: vec![SONG],
                },
            }),
            Change::from(Record::Song {
                song_id: SONG,
                audio: audio_digest,
                path: RelativeMediaPath::new("media/song.flac").unwrap(),
                added_at: 1,
                title: Some("Runtime song".into()),
                artist: Some("Runtime artist".into()),
                album: None,
                lyrics: None,
                cover: None,
            }),
        ];
        let plan = remote.prepare(store.as_ref(), next, changes).unwrap();
        plan.publish(&mut remote, store.as_ref()).unwrap();
        let head = store.head(None).unwrap().unwrap().head;

        let vault_store = Arc::new(MemorySecretStore::default());
        let vault = ObjectStoreVault::new(vault_store.clone());
        if configured {
            let secret = vault.ensure_installation_secret(root, local).unwrap();
            let installation = Installation::load(root, local, secret).unwrap();
            let state = Recovery::new(local, installation.start(WRITER, &head).unwrap());
            let journal = Journal {
                control: deps.control.as_ref(),
                projection: database.as_ref(),
                root,
                scope: state.scope,
                installation,
            };
            let mapping = Mapping {
                local: SONG,
                shared: SONG,
                audio: Audio {
                    digest: Digest::of(audio_bytes),
                    byte_len: u64::try_from(audio_bytes.len()).unwrap(),
                },
                basis: Basis::UniqueAudio,
                status: Status::Confirmed,
                version: head.version,
                publish_id: head.publish_id,
            };
            let binding = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Recovery, vec![]);
            journal.commit(None, &state, binding).unwrap();
            let mut identity =
                LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Recovery, vec![]);
            identity
                .state
                .push(Fact::change(state.scope, Body::Identity { mapping }).unwrap());
            journal.commit(Some(&state), &state, identity).unwrap();
            let device = database.current_device_id();
            let mut pass = Incremental::open(&journal, store.as_ref()).unwrap();
            while pass
                .apply_next(&journal, |incoming, map| {
                    let mut records = Vec::new();
                    for record in incoming.local_records(map)? {
                        if let Record::Song {
                            song_id,
                            audio,
                            path,
                            title,
                            artist,
                            album,
                            ..
                        } = record
                        {
                            records.push(PortableRecord::Song(SongRecord {
                                song_uuid: song_id,
                                revision: Revision::INITIAL,
                                updated_by_device_id: device,
                                hlc: HybridLogicalClock::new(1, 0),
                                media_path: LibraryRelativePath::new(&format!(
                                    "media/{}",
                                    path.normalized()
                                ))
                                .unwrap(),
                                content_hash: audio.to_string(),
                                added_at: 1,
                                title,
                                artist,
                                album,
                            }));
                        }
                    }
                    Ok(Some(LibraryBatch::new(
                        Uuid::new_v4(),
                        local,
                        ChangeOrigin::Remote,
                        records
                            .into_iter()
                            .map(|record| PortableRecordEnvelope::new(record, None).unwrap())
                            .collect(),
                    )))
                })
                .unwrap()
            {}
            assert!(pass.finish(&journal, store.as_ref(), true).unwrap());
            SongRepository::upsert(
                database.as_ref(),
                &Song::new(
                    SongId::from_uuid(SONG),
                    root,
                    RelativeMediaPath::new("song.flac").unwrap(),
                    Revision::INITIAL,
                ),
            )
            .unwrap();
        }
        store.reset_counters();

        let endpoint = ObjectStoreEndpoint::new(
            "https://objects.example.test",
            "us-test-1",
            "echo-test",
            "libraries",
            ObjectStoreAddressing::Path,
        );
        let sync_handle = SecretHandle::new("sync-cred").unwrap();
        let maintenance_handle = SecretHandle::new("maintenance-cred").unwrap();
        let mut config = ObjectStoreConfig::new(
            endpoint,
            sync_handle.clone(),
            Some(maintenance_handle.clone()),
        );
        config.enabled = enabled;
        if configured {
            vault
                .save_credential(
                    &sync_handle,
                    &ObjectStoreCredential::new(SYNC_ACCESS, SYNC_SECRET, CredentialScope::Sync)
                        .unwrap(),
                )
                .unwrap();
            vault
                .save_credential(
                    &maintenance_handle,
                    &ObjectStoreCredential::new(
                        MAINT_ACCESS,
                        MAINT_SECRET,
                        CredentialScope::Maintenance,
                    )
                    .unwrap(),
                )
                .unwrap();
            vault.save_config(root, &config).unwrap();
        }
        let transport = Arc::new(RuntimeTransport::new(store.clone()));
        let observers = Arc::new(Mutex::new(Vec::new()));
        let observer_slot = observers.clone();
        let threshold = 4;
        let budget = Duration::from_millis(120);
        let runtime = build_runtime(
            &deps,
            &database,
            &vault_store,
            transport.clone(),
            threshold,
            budget,
            observer_slot,
        );
        Self {
            dir,
            library_path,
            root,
            local,
            config,
            vault_store,
            store,
            transport,
            runtime,
            deps,
            database,
            registry,
            download,
            observers,
            threshold,
            budget,
        }
    }

    pub fn save_plays(&self, count: usize) {
        for _ in 0..count {
            let request = PlaybackRecordRequest {
                session: PlaybackSessionId::new(),
                song: SongId::from_uuid(SONG),
                qualified_at: 5_000,
            };
            let saved = self
                .database
                .record_library_playbacks(
                    self.deps.control.as_ref(),
                    self.root,
                    self.database.current_device_id(),
                    &[request],
                )
                .unwrap();
            assert_eq!(saved, vec![true]);
        }
    }

    pub fn saved_play_event(
        &self,
        count: u32,
    ) -> echo_desktop::runtime::object_store::EventOutcome {
        self.runtime.notify(ObjectStoreEvent::SavedPlays(count))
    }

    pub fn sync_and_wait(&self, event: ObjectStoreEvent) -> RoundSummary {
        let outcome = self.runtime.notify(event);
        assert!(
            matches!(
                outcome,
                echo_desktop::runtime::object_store::EventOutcome::Started(_)
                    | echo_desktop::runtime::object_store::EventOutcome::Coalesced(_)
            ),
            "event did not start a round: {outcome:?}"
        );
        match self.runtime.wait(Duration::from_secs(5)) {
            WaitOutcome::Completed(summary) => summary,
            other => panic!("round did not complete: {other:?}"),
        }
    }

    /// Restart only the runtime over the existing SQLite database and local
    /// directory, keeping the device identity and secure vault.
    pub fn reopen_runtime(self) -> Self {
        let Self {
            dir,
            library_path,
            root,
            local,
            config,
            vault_store,
            store,
            deps,
            database,
            registry,
            download,
            observers,
            threshold,
            budget,
            ..
        } = self;
        let transport = Arc::new(RuntimeTransport::new(store.clone()));
        let runtime = build_runtime(
            &deps,
            &database,
            &vault_store,
            transport.clone(),
            threshold,
            budget,
            observers.clone(),
        );
        Self {
            dir,
            library_path,
            root,
            local,
            config,
            vault_store,
            store,
            transport,
            runtime,
            deps,
            database,
            registry,
            download,
            observers,
            threshold,
            budget,
        }
    }

    /// Build a fresh runtime and SQLite database over the same library
    /// directory, remote stand-in and secure vault. This models a full reopen.
    pub fn reopen_with_fresh_sqlite(self) -> Self {
        let Self {
            dir,
            library_path,
            root,
            local,
            config,
            vault_store,
            store,
            observers,
            threshold,
            budget,
            ..
        } = self;
        let db_path = dir.path().join(format!("reopen-{}.sqlite", Uuid::new_v4()));
        let (deps, database, registry, download) = assemble_root(
            &db_path,
            &dir.path().join("reopen-covers"),
            root,
            &library_path,
        );
        deps.fs.establish_write_capability(root).unwrap();
        SongRepository::upsert(
            database.as_ref(),
            &Song::new(
                SongId::from_uuid(SONG),
                root,
                RelativeMediaPath::new("song.flac").unwrap(),
                Revision::INITIAL,
            ),
        )
        .unwrap();
        let transport = Arc::new(RuntimeTransport::new(store.clone()));
        let runtime = build_runtime(
            &deps,
            &database,
            &vault_store,
            transport.clone(),
            threshold,
            budget,
            observers.clone(),
        );
        Self {
            dir,
            library_path,
            root,
            local,
            config,
            vault_store,
            store,
            transport,
            runtime,
            deps,
            database,
            registry,
            download,
            observers,
            threshold,
            budget,
        }
    }

    /// Copy the library directory to a new local root, modelling a clone on
    /// another device. The secure store holds no installation identity for the
    /// new root, so the copied writer evidence cannot be taken over.
    pub fn add_cloned_root(&self) -> LibraryRootId {
        let path = self.dir.path().join("cloned-library");
        copy_tree(&self.library_path, &path);
        let root = LibraryRootId::new();
        self.registry.register(root, &path);
        LibraryRepository::upsert(
            self.database.as_ref(),
            &LibraryRoot::new(root, path, true, true),
        )
        .unwrap();
        root
    }

    pub fn add_second_root(&self) -> LibraryRootId {
        let path = self.dir.path().join("second-library");
        std::fs::create_dir_all(&path).unwrap();
        let root = LibraryRootId::new();
        self.registry.register(root, &path);
        self.deps
            .control
            .write_manifest(
                root,
                &LibraryManifest::new(LibraryId::from_uuid(Uuid::new_v4()), "second"),
            )
            .unwrap();
        LibraryRepository::upsert(
            self.database.as_ref(),
            &LibraryRoot::new(root, path, true, true),
        )
        .unwrap();
        root
    }
}
