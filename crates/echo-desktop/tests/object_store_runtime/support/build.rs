//! Composition-root and runtime assembly helpers for the runtime fixture.

use super::store::RuntimeTransport;
use echo_core::application::object_store::batching::BatchWindow;
use echo_core::application::ports::LibraryRepository;
use echo_core::domain::entities::LibraryRoot;
use echo_core::infrastructure::filesystem::RootRegistry;
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_core::LibraryRootId;
use echo_desktop::platform::sync_security::MemorySecretStore;
use echo_desktop::runtime::app::assemble;
use echo_desktop::runtime::object_store::{
    ObjectStoreRuntime, ObjectStoreRuntimeDeps, ObjectStoreRuntimeOptions, ObjectStoreStatus,
    ObjectStoreVault,
};
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(super) fn build_runtime(
    deps: &Arc<echo_core::application::scan::ScanDeps>,
    database: &Arc<SqliteDatabase>,
    vault_store: &Arc<MemorySecretStore>,
    transport: Arc<RuntimeTransport>,
    threshold: u32,
    budget: Duration,
    observers: Arc<Mutex<Vec<ObjectStoreStatus>>>,
) -> ObjectStoreRuntime {
    let observer_slot = observers;
    let observer: echo_desktop::runtime::object_store::StatusObserver =
        Arc::new(move |status| observer_slot.lock().unwrap().push(status));
    let options = ObjectStoreRuntimeOptions {
        batch_window: BatchWindow::new(
            NonZeroU32::new(threshold).unwrap(),
            Duration::from_millis(500),
        ),
        background_budget: budget,
        exit_budget: budget,
        status_observer: Some(observer),
        initial_batch_size: 64,
    };
    ObjectStoreRuntime::new(
        ObjectStoreRuntimeDeps {
            control: deps.control.clone(),
            projection: database.clone(),
            libraries: database.clone(),
            devices: deps.device_id.clone(),
            vault: ObjectStoreVault::new(vault_store.clone()),
            transport,
            scan: deps.clone(),
        },
        options,
    )
}

pub(super) fn copy_tree(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).unwrap();
    for entry in std::fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let destination = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &destination);
        } else {
            std::fs::copy(entry.path(), destination).unwrap();
        }
    }
}

pub(super) fn assemble_root(
    db_path: &Path,
    covers: &Path,
    root: LibraryRootId,
    library_path: &Path,
) -> (
    Arc<echo_core::application::scan::ScanDeps>,
    Arc<SqliteDatabase>,
    RootRegistry,
    Arc<dyn echo_core::application::ports::object_store::download::DownloadFiles>,
) {
    let runtime = assemble(db_path, covers).unwrap();
    runtime.registry.register(root, library_path);
    LibraryRepository::upsert(
        runtime.database.as_ref(),
        &LibraryRoot::new(root, library_path.to_path_buf(), true, true),
    )
    .unwrap();
    (
        runtime.deps,
        runtime.database,
        runtime.registry,
        runtime.download,
    )
}
