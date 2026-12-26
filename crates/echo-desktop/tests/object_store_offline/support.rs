//! Real desktop assembly plus shared-catalog identity binding for offline tests.
#![allow(dead_code)]
use super::store::{audio_of, init_store, publish_shared, SharedWorld, TestStore, B, G1, G2};
use echo_core::application::object_store::identity::{Choice, Evidence};
use echo_core::application::object_store::presentation::{
    AppliedPresentation, PresentationApplier,
};
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::object_store::Catalog;
use echo_core::application::ports::{ControlPlanePort, LibraryRepository, SongRepository};
use echo_core::application::root_switch::Blockers;
use echo_core::application::scan::{ScanDeps, ScanSupervisor};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::{LibraryRootId, SongId};
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch};
use echo_core::domain::library::{LibraryId, LibraryManifest};
use echo_core::domain::object_store::identity::IdentityMap;
use echo_core::domain::object_store::journal::Recovery;
use echo_core::domain::object_store::writer::Installation;
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_desktop::ipc::dto::ImportResultDto;
use echo_desktop::platform::dialogs::TestDialogs;
use echo_desktop::platform::trash::DesktopTrash;
use echo_desktop::runtime::app::{assemble, RoutedRuntime};
use echo_desktop::runtime::player::PlayerController;
use echo_desktop::runtime::services::AppServices;
use echo_desktop::runtime::StartupSupervisor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const INSTALLATION_SECRET: Uuid = Uuid::from_u128(0x98765432_1111_4000_8000_000000000001);

pub struct OfflineLibrary {
    pub app: AppServices,
    pub deps: Arc<ScanDeps>,
    pub database: Arc<SqliteDatabase>,
    pub control: Arc<dyn ControlPlanePort>,
    pub root: LibraryRootId,
    pub directory: tempfile::TempDir,
}

impl OfflineLibrary {
    pub fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root_path = directory.path().join("library");
        std::fs::create_dir(&root_path).unwrap();
        let runtime = assemble(
            &directory.path().join("echo.sqlite"),
            &directory.path().join("covers"),
        )
        .unwrap();
        let root = LibraryRootId::new();
        runtime.registry.register(root, &root_path);
        LibraryRepository::upsert(
            runtime.database.as_ref(),
            &LibraryRoot::new(root, root_path, true, true),
        )
        .unwrap();
        runtime
            .deps
            .control
            .write_manifest(
                root,
                &LibraryManifest::new(LibraryId::from_uuid(Uuid::new_v4()), "fixture"),
            )
            .unwrap();
        runtime.deps.fs.establish_write_capability(root).unwrap();
        Self::build(directory, runtime, root)
    }

    fn build(directory: tempfile::TempDir, runtime: RoutedRuntime, root: LibraryRootId) -> Self {
        let startup = Arc::new(StartupSupervisor::new());
        let supervisor = ScanSupervisor::new();
        startup
            .run_recovery(&runtime.deps, &supervisor, &DesktopTrash::default())
            .unwrap();
        startup.on_ready();
        let app = AppServices::with_runtime(
            runtime.deps.clone(),
            supervisor,
            startup,
            Arc::new(TestDialogs::cancelling()),
            runtime.registry,
            runtime.database.clone(),
            Blockers::new(),
        );
        let control = runtime.deps.control.clone();
        Self {
            app,
            deps: runtime.deps,
            database: runtime.database,
            control,
            root,
            directory,
        }
    }

    /// Close the app/database and assemble a fresh runtime over the same
    /// durable library directory and SQLite file. This models a client restart
    /// while the object store remains disconnected.
    pub fn reopen(self) -> Self {
        let Self {
            app,
            deps,
            database,
            control,
            root,
            directory,
        } = self;
        drop((app, deps, database, control));
        let runtime = assemble(
            &directory.path().join("echo.sqlite"),
            &directory.path().join("covers"),
        )
        .unwrap();
        let active = runtime
            .database
            .active_root()
            .unwrap()
            .expect("the active library root persists across restart");
        assert_eq!(active.id(), root);
        runtime.deps.fs.establish_write_capability(root).unwrap();
        Self::build(directory, runtime, root)
    }

    pub fn import_fixture(&self) -> SongId {
        self.import_fixture_kind("flac")
    }

    pub fn import_fixture_kind(&self, extension: &str) -> SongId {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../fixtures/audio/tone-short.{extension}"));
        let input = self
            .directory
            .path()
            .join(format!("import-{}.{extension}", Uuid::new_v4()));
        std::fs::copy(source, &input).unwrap();
        let outcome = self
            .app
            .import_single_path(&input, &format!("import.{extension}"))
            .unwrap();
        let ImportResultDto::Imported { song_id, .. } = outcome else {
            panic!("a valid miniature audio fixture should import: {outcome:?}");
        };
        song_id.parse().unwrap()
    }

    pub fn library_id(&self) -> LibraryId {
        self.control
            .read_manifest(self.root)
            .unwrap()
            .unwrap()
            .library_id
    }

    pub fn audio_path(&self, song: SongId) -> PathBuf {
        PlayerController::resolver(&self.deps)(song).unwrap()
    }

    pub fn audio_bytes(&self, song: SongId) -> Vec<u8> {
        std::fs::read(self.audio_path(song)).unwrap()
    }

    pub fn relative_path(&self, song: SongId) -> echo_core::RelativeMediaPath {
        SongRepository::by_id(self.database.as_ref(), song)
            .unwrap()
            .unwrap()
            .path()
            .clone()
    }

    pub fn flush(&self) {
        self.database
            .flush_library_projection(self.root, Duration::from_secs(5))
            .unwrap();
    }

    pub fn shared_catalog(&self, song: SongId) -> (TestStore, Catalog, SharedWorld, IdentityMap) {
        self.shared_catalog_with_secret(song, INSTALLATION_SECRET)
    }

    pub fn shared_catalog_with_secret(
        &self,
        song: SongId,
        secret: Uuid,
    ) -> (TestStore, Catalog, SharedWorld, IdentityMap) {
        let audio = audio_of(&self.audio_bytes(song));
        let (store, mut catalog) = init_store();
        let world = publish_shared(
            self.control.as_ref(),
            self.root,
            &store,
            &mut catalog,
            audio,
        );
        let manifest = self.control.read_manifest(self.root).unwrap().unwrap();
        let local = manifest.library_id;
        let installation = Installation::load(self.root, local, secret).unwrap();
        let head = catalog.snapshot().head.clone();
        let state = Recovery::new(local, installation.start(B, &head).unwrap());
        let journal = Journal {
            control: self.control.as_ref(),
            projection: self.database.as_ref(),
            root: self.root,
            scope: state.scope,
            installation,
        };
        let binding = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Remote, vec![]);
        journal.commit(None, &state, binding).unwrap();
        let mut evidence = Evidence::default();
        evidence.verified.insert(song.as_uuid(), audio);
        let preview = journal.preview_identities(&catalog, &evidence).unwrap();
        assert_eq!(preview.candidates(song.as_uuid()), [G1, G2]);
        let confirm = LibraryBatch::new(Uuid::new_v4(), local, ChangeOrigin::Remote, vec![]);
        journal
            .confirm_identities(
                &store,
                &preview,
                &evidence,
                &[Choice::Select {
                    local: song.as_uuid(),
                    shared: G2,
                }],
                confirm,
            )
            .unwrap();
        let map = journal.identities().unwrap();
        assert_eq!(map.by_local(song.as_uuid()).unwrap().shared, G2);
        (store, catalog, world, map)
    }

    pub fn apply_shared_presentation(
        &self,
        catalog: &Catalog,
        map: &IdentityMap,
        song: SongId,
    ) -> Result<AppliedPresentation, echo_core::error::Error> {
        PresentationApplier {
            control: self.control.as_ref(),
            songs: self.deps.songs.as_ref(),
            unit: self.deps.uow.as_ref(),
            parser: self.deps.lyrics_parser.as_ref(),
            cover_cache: self.deps.cover_cache.as_ref(),
            device: self.deps.device_id.as_ref(),
            root: self.root,
        }
        .apply(catalog, map, song)
    }
}
