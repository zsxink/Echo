//! One isolated desktop client: real assembly, real SQLite, real S3 transport.
//!
//! The switchable transport wraps the production [`S3Transport`]; it only
//! simulates network loss and one lost publication response. Every transfer
//! still goes through the real adapter.

use super::env::RustfsEnv;
use echo_core::application::detail::SongLyrics;
use echo_core::application::object_store::batching::BatchWindow;
use echo_core::application::object_store::identity::Evidence;
use echo_core::application::object_store::join::{active_scope, LocalManifest};
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::overlay::SaveSongOverlay;
use echo_core::application::ports::{
    LibraryRepository, PlaybackEditPort, PlaybackRecordRequest, SongOverrideValues, SongRepository,
};
use echo_core::application::root_switch::Blockers;
use echo_core::application::scan::{ScanDeps, ScanSupervisor};
use echo_core::domain::catalog::SongSort;
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::{LibraryRootId, PlaybackSessionId, PlaylistId, SongId};
use echo_core::domain::library::durability::LibraryReplay;
use echo_core::domain::library::{LibraryId, LibraryManifest};
use echo_core::domain::object_store::identity::{Audio, IdentityMap};
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::Digest;
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_desktop::ipc::dto::{ImportResultDto, PlaylistView, SongDetailView, SongView};
use echo_desktop::ipc::object_store_sync::{
    ObjectStoreInitialScopeConfirmDto, ObjectStoreInitialScopeDto, ObjectStoreMergeConfirmDto,
    ObjectStoreMergePreviewDto, ObjectStorePreviewRequest,
};
use echo_desktop::platform::dialogs::TestDialogs;
use echo_desktop::platform::sync_security::MemorySecretStore;
use echo_desktop::platform::trash::DesktopTrash;
use echo_desktop::runtime::app::{assemble, RoutedRuntime};
use echo_desktop::runtime::object_store::{
    CoreBackend, ObjectStoreRuntime, ObjectStoreRuntimeDeps, ObjectStoreRuntimeOptions,
    ObjectStoreSyncService, ObjectStoreVault, RoundOutcome, RoundSummary, S3Transport, WaitOutcome,
};
use echo_desktop::runtime::player::PlayerController;
use echo_desktop::runtime::services::AppServices;
use echo_desktop::runtime::StartupSupervisor;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use uuid::Uuid;

pub use super::switch::{SwitchTransport, FAULT_DONE};

const ROUND_TIMEOUT: Duration = Duration::from_secs(180);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30);

/// Complete independent desktop client: its own directory, SQLite file,
/// secret store, runtime and sync service.
pub struct TestClient {
    pub label: &'static str,
    pub temp: TempDir,
    pub library_path: PathBuf,
    pub root: LibraryRootId,
    pub deps: Arc<ScanDeps>,
    pub database: Arc<SqliteDatabase>,
    pub app: AppServices,
    pub vault_store: Arc<MemorySecretStore>,
    pub vault: ObjectStoreVault,
    pub transport: Arc<SwitchTransport>,
    pub runtime: ObjectStoreRuntime,
    pub service: ObjectStoreSyncService,
    initial_batch_size: usize,
}

impl TestClient {
    pub fn new(
        label: &'static str,
        env: &RustfsEnv,
        online: bool,
        initial_batch_size: usize,
    ) -> Self {
        let temp = tempfile::tempdir().expect("create client temp directory");
        let library_path = temp.path().join("library");
        std::fs::create_dir_all(&library_path).expect("create client library directory");
        let routed = assemble(
            &temp.path().join("echo.sqlite"),
            &temp.path().join("covers"),
        )
        .expect("assemble the desktop runtime");
        let root = LibraryRootId::new();
        routed.registry.register(root, &library_path);
        LibraryRepository::upsert(
            routed.database.as_ref(),
            &LibraryRoot::new(root, library_path.clone(), true, true),
        )
        .expect("register the library root");
        routed
            .deps
            .control
            .write_manifest(
                root,
                &LibraryManifest::new(LibraryId::from_uuid(Uuid::new_v4()), label),
            )
            .expect("write the library manifest");
        routed
            .deps
            .fs
            .establish_write_capability(root)
            .expect("establish the write capability");
        Self::build(
            label,
            temp,
            library_path,
            root,
            Arc::new(MemorySecretStore::default()),
            routed,
            env,
            online,
            initial_batch_size,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        label: &'static str,
        temp: TempDir,
        library_path: PathBuf,
        root: LibraryRootId,
        vault_store: Arc<MemorySecretStore>,
        routed: RoutedRuntime,
        env: &RustfsEnv,
        online: bool,
        initial_batch_size: usize,
    ) -> Self {
        let RoutedRuntime {
            registry,
            deps,
            database,
            download,
            maintenance_cleanup: _,
        } = routed;
        let s3 = S3Transport::new(registry.clone(), download.clone());
        let s3 = match env.ca_pem() {
            Some(pem) => s3.with_ca_pem(pem.to_vec()),
            None => s3,
        };
        let transport = Arc::new(SwitchTransport::new(s3, online));
        let startup = Arc::new(StartupSupervisor::new());
        let supervisor = ScanSupervisor::new();
        startup
            .run_recovery(&deps, &supervisor, &DesktopTrash::default())
            .expect("startup recovery");
        startup.on_ready();
        let app = AppServices::with_runtime(
            deps.clone(),
            supervisor,
            startup,
            Arc::new(TestDialogs::cancelling()),
            registry,
            database.clone(),
            Blockers::new(),
        );
        let vault = ObjectStoreVault::new(vault_store.clone());
        let runtime = ObjectStoreRuntime::new(
            ObjectStoreRuntimeDeps {
                control: deps.control.clone(),
                projection: database.clone(),
                libraries: database.clone(),
                devices: deps.device_id.clone(),
                vault: vault.clone(),
                transport: transport.clone(),
                scan: deps.clone(),
            },
            ObjectStoreRuntimeOptions {
                batch_window: BatchWindow::default(),
                background_budget: Duration::from_secs(30),
                exit_budget: Duration::from_secs(30),
                status_observer: None,
                initial_batch_size,
            },
        );
        let backend = CoreBackend::new(runtime.clone(), deps.clone(), transport.clone());
        let service =
            ObjectStoreSyncService::new(runtime.clone(), database.clone(), Arc::new(backend));
        Self {
            label,
            temp,
            library_path,
            root,
            deps,
            database,
            app,
            vault_store,
            vault,
            transport,
            runtime,
            service,
            initial_batch_size,
        }
    }

    /// Close the runtime and re-assemble a fresh process over the same
    /// directory and SQLite file, keeping the installation secret vault.
    pub fn reopen(self, env: &RustfsEnv, online: bool) -> Self {
        let Self {
            label,
            temp,
            library_path,
            root,
            deps,
            database,
            app,
            vault_store,
            vault,
            transport,
            runtime,
            service,
            initial_batch_size,
        } = self;
        let _ = runtime.wait(Duration::from_secs(60));
        let _ = runtime.shutdown(SHUTDOWN_TIMEOUT);
        drop((service, app, deps, database, vault, transport, runtime));
        let routed = assemble(
            &temp.path().join("echo.sqlite"),
            &temp.path().join("covers"),
        )
        .expect("re-assemble the desktop runtime");
        let active = routed
            .database
            .active_root()
            .expect("read the persisted active root")
            .expect("the active root persists across restart");
        assert_eq!(
            active.id(),
            root,
            "{label}: active library root must persist across restart"
        );
        routed
            .deps
            .fs
            .establish_write_capability(root)
            .expect("re-establish the write capability");
        Self::build(
            label,
            temp,
            library_path,
            root,
            vault_store,
            routed,
            env,
            online,
            initial_batch_size,
        )
    }

    /// Shut down the runtime and return the retained client directory.
    pub fn shutdown_archive(self) -> TempDir {
        let Self {
            temp,
            deps,
            database,
            app,
            vault_store,
            vault,
            transport,
            runtime,
            service,
            ..
        } = self;
        let _ = runtime.wait(Duration::from_secs(60));
        let _ = runtime.shutdown(SHUTDOWN_TIMEOUT);
        drop((
            service,
            app,
            deps,
            database,
            vault,
            vault_store,
            transport,
            runtime,
        ));
        temp
    }

    pub fn shutdown(self) {
        drop(self.shutdown_archive());
    }

    pub fn configure(&self, env: &RustfsEnv, prefix: &str, enable: bool) {
        let _ = self
            .service
            .configure(env.configure_request(prefix, enable))
            .unwrap_or_else(|_| panic!("{}: configure failed", self.label));
    }

    pub fn preview(&self) -> ObjectStoreMergePreviewDto {
        self.service
            .preview(ObjectStorePreviewRequest::default())
            .unwrap_or_else(|_| panic!("{}: merge preview failed", self.label))
    }

    pub fn preview_confirm(&self, preview_id: &str) -> ObjectStoreMergeConfirmDto {
        let outcome = self
            .service
            .preview_confirm(preview_id.to_owned())
            .unwrap_or_else(|_| panic!("{}: merge confirm failed", self.label));
        self.flush();
        outcome
    }

    pub fn initial_scope(&self) -> ObjectStoreInitialScopeDto {
        self.service
            .initial_scope()
            .unwrap_or_else(|_| panic!("{}: initial scope failed", self.label))
    }

    pub fn initial_scope_confirm(
        &self,
        preview_id: &str,
        scope_version: u64,
    ) -> ObjectStoreInitialScopeConfirmDto {
        let outcome = self
            .service
            .initial_scope_confirm(preview_id.to_owned(), scope_version)
            .unwrap_or_else(|_| panic!("{}: initial scope confirm failed", self.label));
        self.flush();
        outcome
    }

    pub fn enable_and_wait(&self) -> RoundSummary {
        let _ = self
            .service
            .enable()
            .unwrap_or_else(|_| panic!("{}: enable failed", self.label));
        self.wait_round()
    }

    pub fn sync_now(&self) {
        let _ = self
            .service
            .sync_now()
            .unwrap_or_else(|_| panic!("{}: manual sync failed", self.label));
    }

    pub fn sync_round(&self) -> RoundSummary {
        self.sync_now();
        self.wait_round()
    }

    pub fn wait_round(&self) -> RoundSummary {
        match self.runtime.wait(ROUND_TIMEOUT) {
            WaitOutcome::Completed(summary) => {
                self.flush();
                summary
            }
            WaitOutcome::TimedOut => panic!("{}: sync round timed out", self.label),
            WaitOutcome::Idle => panic!("{}: no sync round was active", self.label),
        }
    }

    /// Run manual rounds until the client reports a converged synced state.
    pub fn wait_for_synced(&self, max_rounds: usize) -> RoundSummary {
        let mut last = self.sync_round();
        for _ in 1..max_rounds {
            if is_converged(&last) {
                return last;
            }
            last = self.sync_round();
        }
        assert!(
            is_converged(&last),
            "{}: sync did not converge: outcome={} pending_operations={} pending_candidates={} \
             pending_incoming={} frozen_batch={}",
            self.label,
            outcome_label(&last.outcome),
            last.pending_operations,
            last.pending_candidates,
            last.pending_incoming,
            last.frozen_batch,
        );
        last
    }

    pub fn song_record(&self, song: SongId) -> echo_core::domain::library::SongRecord {
        let manifest = self.local_manifest();
        manifest
            .songs
            .get(&song.as_uuid())
            .unwrap_or_else(|| panic!("{}: local song record missing", self.label))
            .record
            .clone()
    }

    pub fn import_audio(&self, extension: &str, display_name: &str) -> SongId {
        let source = fixture_path(&format!("tone-short.{extension}"));
        let input = self
            .temp
            .path()
            .join(format!("import-{}.{extension}", Uuid::new_v4()));
        std::fs::copy(&source, &input)
            .unwrap_or_else(|_| panic!("{}: copy audio fixture", self.label));
        let outcome = self
            .app
            .import_single_path(&input, display_name)
            .unwrap_or_else(|_| panic!("{}: import failed", self.label));
        let song = match outcome {
            ImportResultDto::Imported { song_id, .. } => song_id
                .parse()
                .unwrap_or_else(|_| panic!("{}: imported song id is not a UUID", self.label)),
            other => panic!(
                "{}: fixture import did not succeed: {}",
                self.label,
                import_outcome_label(&other),
            ),
        };
        self.flush();
        song
    }

    pub fn create_playlist(&self, name: &str) -> PlaylistId {
        let id = self
            .app
            .create_playlist(self.root, name)
            .unwrap_or_else(|_| panic!("{}: create playlist failed", self.label));
        let playlist = id
            .parse()
            .unwrap_or_else(|_| panic!("{}: playlist id is not a UUID", self.label));
        self.flush();
        playlist
    }

    pub fn rename_playlist(&self, playlist: PlaylistId, name: &str) {
        self.app
            .rename_playlist(playlist, name)
            .unwrap_or_else(|_| panic!("{}: rename playlist failed", self.label));
        self.flush();
    }

    pub fn add_to_playlists(&self, song: SongId, targets: &[PlaylistId]) {
        self.app
            .add_to_playlists(song, targets)
            .unwrap_or_else(|_| panic!("{}: add to playlist failed", self.label));
        self.flush();
    }

    pub fn remove_playlist_song(&self, playlist: PlaylistId, song: SongId) {
        self.app
            .remove_playlist_song(playlist, song)
            .unwrap_or_else(|_| panic!("{}: remove playlist member failed", self.label));
        self.flush();
    }

    pub fn set_playlist_cover(&self, playlist: PlaylistId, bytes: &[u8], mime: &str) {
        self.app
            .set_playlist_cover(playlist, Some(bytes), Some(mime))
            .unwrap_or_else(|_| panic!("{}: set playlist cover failed", self.label));
        self.flush();
    }

    pub fn set_favorite(&self, song: SongId, favorite: bool) {
        self.app
            .set_favorite(song, favorite)
            .unwrap_or_else(|_| panic!("{}: set favorite failed", self.label));
        self.flush();
    }

    pub fn save_overlay(
        &self,
        song: SongId,
        title: Option<&str>,
        artist: Option<&str>,
        album: Option<&str>,
        lyrics_text: Option<&str>,
    ) {
        let values = SongOverrideValues {
            title: title.map(ToOwned::to_owned),
            artist: artist.map(ToOwned::to_owned),
            album: album.map(ToOwned::to_owned),
            lyrics_text: lyrics_text.map(ToOwned::to_owned),
        };
        SaveSongOverlay {
            control: self.deps.control.as_ref(),
            songs: self.deps.songs.as_ref(),
            unit: self.deps.uow.as_ref(),
            parser: self.deps.lyrics_parser.as_ref(),
            device: self.deps.device_id.current_device_id(),
        }
        .execute(self.root, song, &values)
        .unwrap_or_else(|_| panic!("{}: save song overlay failed", self.label));
        self.flush();
    }

    pub fn record_play(&self, song: SongId) {
        let request = PlaybackRecordRequest {
            session: PlaybackSessionId::new(),
            song,
            qualified_at: 5_000,
        };
        let saved = self
            .database
            .record_library_playbacks(
                self.deps.control.as_ref(),
                self.root,
                self.deps.device_id.current_device_id(),
                &[request],
            )
            .unwrap_or_else(|_| panic!("{}: record playback failed", self.label));
        assert_eq!(
            saved,
            vec![true],
            "{}: qualified playback must be accepted",
            self.label
        );
        self.flush();
    }

    pub fn flush(&self) {
        self.database
            .flush_library_projection(self.root, Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("{}: flush projection failed", self.label));
    }

    /// Full local scan, exactly as the desktop scan command does. Downloaded
    /// rows become available and indexed from the real local files.
    pub fn scan(&self) {
        self.app
            .start_scan(self.root)
            .unwrap_or_else(|_| panic!("{}: full scan failed", self.label));
        self.flush();
    }

    pub fn all_songs(&self) -> Vec<SongView> {
        self.app
            .all_songs(SongSort::default(), None, 200)
            .unwrap_or_else(|_| panic!("{}: list all songs failed", self.label))
            .items
    }

    pub fn search(&self, query: &str) -> Vec<SongView> {
        self.app
            .search(query, false, None, SongSort::default(), None, 200)
            .unwrap_or_else(|_| panic!("{}: search songs failed", self.label))
            .items
    }

    pub fn favorites(&self) -> Vec<SongView> {
        self.app
            .favorites(SongSort::default(), None, 200)
            .unwrap_or_else(|_| panic!("{}: list favorites failed", self.label))
            .items
    }

    pub fn playlists(&self) -> Vec<PlaylistView> {
        self.app
            .playlists()
            .unwrap_or_else(|_| panic!("{}: list playlists failed", self.label))
    }

    pub fn playlist_members(&self, playlist: PlaylistId) -> Vec<SongView> {
        self.app
            .playlist_members(playlist)
            .unwrap_or_else(|_| panic!("{}: playlist members failed", self.label))
    }

    pub fn song_detail(&self, song: SongId) -> SongDetailView {
        self.app
            .song_detail(song)
            .unwrap_or_else(|_| panic!("{}: song detail failed", self.label))
    }

    pub fn get_lyrics(&self, song: SongId) -> SongLyrics {
        self.app
            .get_lyrics(song)
            .unwrap_or_else(|_| panic!("{}: song lyrics failed", self.label))
    }

    pub fn cover_keys(&self, songs: &[SongId]) -> BTreeMap<String, String> {
        self.app
            .cover_keys(songs)
            .unwrap_or_else(|_| panic!("{}: cover keys failed", self.label))
    }

    pub fn audio_path(&self, song: SongId) -> PathBuf {
        PlayerController::resolver(&self.deps)(song)
            .unwrap_or_else(|_| panic!("{}: resolve audio path failed", self.label))
    }

    pub fn audio_bytes(&self, song: SongId) -> Vec<u8> {
        std::fs::read(self.audio_path(song))
            .unwrap_or_else(|_| panic!("{}: read local audio failed", self.label))
    }

    pub fn relative_path(&self, song: SongId) -> String {
        SongRepository::by_id(self.database.as_ref(), song)
            .unwrap_or_else(|_| panic!("{}: song lookup failed", self.label))
            .unwrap_or_else(|| panic!("{}: song row missing", self.label))
            .path()
            .normalized()
            .to_owned()
    }

    pub fn replay(&self) -> LibraryReplay {
        self.deps
            .control
            .durability()
            .unwrap_or_else(|| panic!("{}: durability port missing", self.label))
            .recover(self.root)
            .unwrap_or_else(|_| panic!("{}: recover library replay failed", self.label))
    }

    pub fn evidence(&self) -> Evidence {
        let manifest = LocalManifest::read(&self.replay(), &Evidence::default())
            .unwrap_or_else(|_| panic!("{}: local manifest failed", self.label));
        let mut evidence = Evidence::default();
        for (&song_id, song) in &manifest.songs {
            let path = self.library_path.join(song.record.media_path.as_str());
            let Ok(bytes) = std::fs::read(&path) else {
                evidence.uncertain.insert(song_id);
                continue;
            };
            let digest = Digest::of(&bytes);
            if digest == song.digest {
                let byte_len = u64::try_from(bytes.len()).expect("file size fits in u64");
                evidence
                    .verified
                    .insert(song_id, Audio { digest, byte_len });
            } else {
                evidence.uncertain.insert(song_id);
            }
        }
        evidence
    }

    pub fn local_manifest(&self) -> LocalManifest {
        LocalManifest::read(&self.replay(), &self.evidence())
            .unwrap_or_else(|_| panic!("{}: local manifest failed", self.label))
    }

    pub fn library_id(&self) -> LibraryId {
        self.deps
            .control
            .read_manifest(self.root)
            .unwrap_or_else(|_| panic!("{}: read library manifest failed", self.label))
            .unwrap_or_else(|| panic!("{}: library manifest missing", self.label))
            .library_id
    }

    pub fn installation(&self) -> Installation {
        let local = self.library_id();
        let secret = self
            .vault
            .load_installation_secret(self.root, local)
            .unwrap_or_else(|_| panic!("{}: load installation secret failed", self.label))
            .unwrap_or_else(|| panic!("{}: installation secret missing", self.label));
        Installation::load(self.root, local, secret)
            .unwrap_or_else(|_| panic!("{}: invalid installation identity", self.label))
    }

    pub fn identity_map(&self) -> IdentityMap {
        let replay = self.replay();
        let scope = active_scope(&replay)
            .unwrap_or_else(|_| panic!("{}: active scope failed", self.label))
            .unwrap_or_else(|| panic!("{}: no active object-store binding", self.label));
        Journal {
            control: self.deps.control.as_ref(),
            projection: self.database.as_ref(),
            root: self.root,
            scope,
            installation: self.installation(),
        }
        .identities()
        .unwrap_or_else(|_| panic!("{}: identity map failed", self.label))
    }

    /// This client's object-store writer id from the active binding scope.
    pub fn writer_id(&self) -> Uuid {
        let replay = self.replay();
        active_scope(&replay)
            .unwrap_or_else(|_| panic!("{}: active scope failed", self.label))
            .unwrap_or_else(|| panic!("{}: no active object-store binding", self.label))
            .writer
    }

    pub fn scope_shared_library(&self) -> Uuid {
        let replay = self.replay();
        active_scope(&replay)
            .unwrap_or_else(|_| panic!("{}: active scope failed", self.label))
            .unwrap_or_else(|| panic!("{}: no active object-store binding", self.label))
            .shared
    }
}

pub const fn is_converged(summary: &RoundSummary) -> bool {
    matches!(summary.outcome, RoundOutcome::Synced { .. })
        && summary.pending_operations == 0
        && summary.pending_candidates == 0
        && summary.pending_incoming == 0
        && !summary.frozen_batch
}

pub fn outcome_label(outcome: &RoundOutcome) -> String {
    match outcome {
        RoundOutcome::Synced { version } => format!("synced@{version}"),
        RoundOutcome::Pending => "pending".into(),
        RoundOutcome::Conflict => "conflict".into(),
        RoundOutcome::AuthorizationRequired => "authorization_required".into(),
        RoundOutcome::Maintenance => "maintenance".into(),
        RoundOutcome::Cancelled => "cancelled".into(),
        RoundOutcome::Stale => "stale".into(),
        RoundOutcome::Unbound => "unbound".into(),
        RoundOutcome::Unconfigured => "unconfigured".into(),
        RoundOutcome::Disabled => "disabled".into(),
        RoundOutcome::Paused => "paused".into(),
        RoundOutcome::Failed(failure) => {
            format!("failed:{:?}({})", failure.kind, failure.message)
        }
    }
}

pub fn failure_kind(
    summary: &RoundSummary,
) -> Option<echo_desktop::runtime::object_store::FailureKind> {
    summary.outcome.failure().map(|failure| failure.kind)
}

fn fixtures_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio")
}

pub fn fixture_path(name: &str) -> PathBuf {
    fixtures_root().join(name)
}

pub fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture_path(name))
        .unwrap_or_else(|_| panic!("read fixture {name} from fixtures/audio"))
}

fn import_outcome_label(outcome: &ImportResultDto) -> String {
    match outcome {
        ImportResultDto::SavedPending { .. } => "saved_pending".into(),
        ImportResultDto::Duplicate { .. } => "duplicate".into(),
        ImportResultDto::Skipped => "skipped".into(),
        ImportResultDto::LibraryUnavailable => "library_unavailable".into(),
        ImportResultDto::Failed { code, .. } => format!("failed({code})"),
        ImportResultDto::Imported { .. } => "imported".into(),
    }
}
