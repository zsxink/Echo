//! Lifecycle-bound scheduler for automatic local-library maintenance.

use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use echo_core::application::local_activity::ActivityKind;
use echo_core::application::maintenance::MaintenanceService;
use echo_core::application::ports::LocalSyncQueuePort;
use echo_core::application::scan::ScanDeps;
use echo_core::domain::ids::LibraryRootId;
use echo_core::domain::library::MaintenanceReport;
use echo_core::domain::object_store::cleanup::SyncStateVerifier;
use echo_core::domain::sync::{DeviceId, DeviceSyncProgress};
use echo_core::error::Error;
use echo_core::infrastructure::filesystem::{MaintenanceLogger, RootRegistry};
use echo_core::infrastructure::sqlite::SqliteDatabase;

use super::object_store::ObjectStoreVault;
use super::StartupSupervisor;

/// Automatic maintenance runs once at startup and then at this interval.
pub const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Run one maintenance pass against the currently active root and its manifest.
///
/// Root and configuration resolution happen for every pass, so a library switch
/// never leaves a stale root or configuration bound to the worker.
///
/// # Errors
/// Propagates activity admission, repository, manifest, configuration and
/// maintenance report initialization failures.
pub fn run_active_root_maintenance(
    deps: &ScanDeps,
    database: &SqliteDatabase,
    object_store: &ObjectStoreVault,
    registry: &RootRegistry,
) -> Result<Option<MaintenanceReport>, Error> {
    run_with_sync_state(deps, registry, |root| {
        sync_state_verifier(database, object_store, root)
    })
}

#[cfg(test)]
fn run_active_root_maintenance_with_verifier(
    deps: &ScanDeps,
    registry: &RootRegistry,
    sync_state: SyncStateVerifier,
) -> Result<Option<MaintenanceReport>, Error> {
    run_with_sync_state(deps, registry, |_| Ok(sync_state))
}

fn run_with_sync_state(
    deps: &ScanDeps,
    registry: &RootRegistry,
    evidence: impl FnOnce(LibraryRootId) -> Result<SyncStateVerifier, Error>,
) -> Result<Option<MaintenanceReport>, Error> {
    let _activity = deps.activity.enter(ActivityKind::Maintenance)?;
    let Some(root) = deps.roots.active_root()? else {
        return Ok(None);
    };
    let Some(manifest) = deps.control.read_manifest(root.id())? else {
        return Ok(None);
    };
    let config = manifest.maintenance_config;
    config.validate()?;
    if !config.auto_maintenance_enabled {
        return Ok(Some(MaintenanceReport::skipped()));
    }
    let sync_state = evidence(root.id())?;

    let storage_root = registry.path_of(root.id())?.join("echo");
    let logger = MaintenanceLogger::new(storage_root.join("state/cleanup-reports"))?;
    let report =
        MaintenanceService::with_sync_state(&storage_root, &config, Some(&logger), sync_state)
            .run_maintenance()?;
    Ok(Some(report))
}

fn sync_state_verifier(
    database: &SqliteDatabase,
    object_store: &ObjectStoreVault,
    root: LibraryRootId,
) -> Result<SyncStateVerifier, Error> {
    if object_store
        .load_config(root)
        .map_err(|error| Error::unavailable("object-store sync state", error.to_string()))?
        .is_some()
    {
        return Ok(SyncStateVerifier::unknown());
    }
    let Some(configuration) = database.current_sync_configuration()? else {
        return Ok(SyncStateVerifier::standalone());
    };
    if configuration.local_root != root {
        return Ok(SyncStateVerifier::unknown());
    }
    if configuration.host {
        let devices = database.host_applied_sync_progress(configuration.binding)?;
        return Ok(SyncStateVerifier::synchronized(
            configuration.binding,
            devices,
        ));
    }

    let host = DeviceId::from_uuid(configuration.binding.authority_id.as_uuid());
    let checkpoint = database.replica_checkpoint(host)?;
    Ok(SyncStateVerifier::synchronized(
        configuration.binding,
        vec![DeviceSyncProgress {
            device: host,
            checkpoint,
        }],
    ))
}

/// Owns the single automatic-maintenance thread for one desktop runtime.
pub struct MaintenanceWorker {
    stop: mpsc::Sender<()>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl MaintenanceWorker {
    /// Start an immediate pass and hourly scheduling for the owned runtime.
    ///
    /// # Errors
    ///
    /// Returns an unavailable error when the worker thread cannot be created.
    pub fn start(
        deps: Arc<ScanDeps>,
        database: Arc<SqliteDatabase>,
        object_store: ObjectStoreVault,
        registry: RootRegistry,
        startup: Arc<StartupSupervisor>,
    ) -> Result<Self, Error> {
        Self::start_with_interval(
            deps,
            database,
            object_store,
            registry,
            startup,
            MAINTENANCE_INTERVAL,
        )
    }

    /// Stop scheduling and join the worker.
    pub fn stop(&self) {
        let _ = self.stop.send(());
        let handle = self
            .join
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    fn start_with_interval(
        deps: Arc<ScanDeps>,
        database: Arc<SqliteDatabase>,
        object_store: ObjectStoreVault,
        registry: RootRegistry,
        startup: Arc<StartupSupervisor>,
        interval: Duration,
    ) -> Result<Self, Error> {
        let (stop, receive_stop) = mpsc::channel();
        let join = thread::Builder::new()
            .name("echo-library-maintenance".to_owned())
            .spawn(move || {
                run_pass(&deps, &database, &object_store, &registry, &startup);
                loop {
                    match receive_stop.recv_timeout(interval) {
                        Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            run_pass(&deps, &database, &object_store, &registry, &startup);
                        }
                    }
                }
            })
            .map_err(|error| Error::unavailable("library maintenance", error.to_string()))?;
        Ok(Self {
            stop,
            join: Mutex::new(Some(join)),
        })
    }
}

impl Drop for MaintenanceWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_pass(
    deps: &ScanDeps,
    database: &SqliteDatabase,
    object_store: &ObjectStoreVault,
    registry: &RootRegistry,
    startup: &StartupSupervisor,
) {
    if deps.activity.is_closed() || !startup.writes_allowed() {
        tracing::debug!(
            target: "echo::maintenance",
            phase = "skipped",
            "automatic maintenance is not currently writable"
        );
        return;
    }
    match run_active_root_maintenance(deps, database, object_store, registry) {
        Ok(Some(report)) => {
            let pending_timeouts = report
                .pending_diagnostics
                .as_ref()
                .map_or(0, |result| result.timeout_count);
            let orphan_count = report
                .orphan_diagnostics
                .as_ref()
                .map_or(0, |result| result.orphans.len());
            if report.total_space_saved > 0 || pending_timeouts > 0 || orphan_count > 0 {
                tracing::info!(
                    target: "echo::maintenance",
                    space_saved = report.total_space_saved,
                    pending_timeouts,
                    orphan_count,
                    duration_ms = report.duration_ms,
                    "automatic maintenance pass completed"
                );
            }
        }
        Ok(None) => {}
        Err(error) if deps.activity.is_closed() => {
            tracing::debug!(
                target: "echo::maintenance",
                phase = "admission_closed",
                error = %error,
                "automatic maintenance stopped during shutdown"
            );
        }
        Err(error) => {
            tracing::warn!(
                target: "echo::maintenance",
                error = %error,
                "automatic maintenance pass failed"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use echo_core::application::ports::{ControlPlanePort, LibraryRepository};
    use echo_core::application::testing::scan_fixture::ScanFixture;
    use echo_core::domain::entities::LibraryRoot;
    use echo_core::domain::library::maintenance_config::MaintenanceConfig;
    use echo_core::domain::library::{LibraryId, LibraryManifest};
    use serde_json::json;
    use uuid::Uuid;

    fn bind_active_root(fixture: &ScanFixture) -> PathBuf {
        let path = fixture.fs.root_path(fixture.root).unwrap();
        LibraryRepository::upsert(
            &fixture.database,
            &LibraryRoot::new(fixture.root, path.clone(), true, true),
        )
        .unwrap();
        path
    }

    fn write_config(fixture: &ScanFixture, maintenance_config: MaintenanceConfig) {
        let mut manifest = LibraryManifest::new(LibraryId::from_uuid(Uuid::from_u128(1)), "test");
        manifest.maintenance_config = maintenance_config;
        fixture
            .control
            .write_manifest(fixture.root, &manifest)
            .unwrap();
    }

    fn write_redundant_favorite(root: &Path) -> PathBuf {
        let song_id = Uuid::from_u128(2);
        let directory = root.join("echo/records/favorites/ab");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("{song_id}.json"));
        std::fs::write(
            &path,
            serde_json::to_vec(&json!({
                "type": "favorite",
                "song_uuid": song_id,
                "revision": 0,
                "updated_by_device_id": Uuid::from_u128(100),
                "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
                "is_favorite": false,
                "favorited_at": null
            }))
            .unwrap(),
        )
        .unwrap();
        path
    }

    #[test]
    fn pass_without_an_active_root_is_a_noop() {
        let fixture = ScanFixture::new();
        assert!(run_active_root_maintenance_with_verifier(
            &fixture.deps,
            &RootRegistry::new(),
            SyncStateVerifier::standalone()
        )
        .unwrap()
        .is_none());
    }

    #[test]
    fn active_root_uses_manifest_configuration_and_persists_report() {
        let fixture = ScanFixture::new();
        let root = bind_active_root(&fixture);
        let registry = RootRegistry::new();
        registry.register(fixture.root, &root);
        write_config(&fixture, MaintenanceConfig::default());
        let favorite = write_redundant_favorite(&root);

        let report = run_active_root_maintenance_with_verifier(
            &fixture.deps,
            &registry,
            SyncStateVerifier::standalone(),
        )
        .unwrap()
        .unwrap();

        assert_eq!(
            report.records_optimization.as_ref().unwrap().deleted_count,
            1
        );
        assert!(!favorite.exists());
        assert_eq!(
            std::fs::read_dir(root.join("echo/state/cleanup-reports"))
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn disabled_automatic_maintenance_preserves_records_and_creates_no_report() {
        let fixture = ScanFixture::new();
        let root = bind_active_root(&fixture);
        let registry = RootRegistry::new();
        registry.register(fixture.root, &root);
        let config = MaintenanceConfig {
            auto_maintenance_enabled: false,
            ..MaintenanceConfig::default()
        };
        write_config(&fixture, config);
        let favorite = write_redundant_favorite(&root);

        let report = run_active_root_maintenance_with_verifier(
            &fixture.deps,
            &registry,
            SyncStateVerifier::standalone(),
        )
        .unwrap()
        .unwrap();

        assert!(report.records_optimization.is_none());
        assert!(favorite.exists());
        assert!(!root.join("echo/state/cleanup-reports").exists());
    }

    #[test]
    fn invalid_manifest_configuration_refuses_cleanup() {
        let fixture = ScanFixture::new();
        let root = bind_active_root(&fixture);
        let registry = RootRegistry::new();
        registry.register(fixture.root, &root);
        let config = MaintenanceConfig {
            checkpoint_retention_count: 2,
            ..MaintenanceConfig::default()
        };
        write_config(&fixture, config);
        let favorite = write_redundant_favorite(&root);

        assert!(run_active_root_maintenance_with_verifier(
            &fixture.deps,
            &registry,
            SyncStateVerifier::standalone()
        )
        .is_err());
        assert!(favorite.exists());
    }
}
