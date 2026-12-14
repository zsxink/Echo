//! The sync cycle catches up incrementally; explicit recovery stays strict.
use super::*;
use echo_core::application::root_switch::Blockers;
use echo_core::domain::ids::Revision;
use echo_core::domain::library::durability::{ChangeOrigin, LibraryBatch, RecoverySessionRole};
use echo_core::domain::library::{
    DeviceId as LibraryDeviceId, HybridLogicalClock, PlaylistRecord, PortableRecord,
    PortableRecordEnvelope,
};
use echo_core::domain::sync::{AuthorityId, CommitSeq, Epoch, LibraryId, SyncBinding};
use echo_core::infrastructure::filesystem::{
    Blake3ContentHasher, RootConstrainedFileSystem, RootRegistry,
};
use echo_desktop::platform::dialogs::TestDialogs;
use echo_desktop::runtime::services::AppServices;
use echo_desktop::runtime::StartupSupervisor;

fn first_file_under(directory: &std::path::Path) -> Option<std::path::PathBuf> {
    for entry in std::fs::read_dir(directory).ok()? {
        let path = entry.ok()?.path();
        if path.is_dir() {
            if let Some(found) = first_file_under(&path) {
                return Some(found);
            }
        } else {
            return Some(path);
        }
    }
    None
}

#[test]
fn sync_cycle_catch_up_skips_strict_recovery_while_explicit_recovery_audits_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let runtime = echo_desktop::runtime::app::assemble(
        &directory.path().join("app.sqlite"),
        &directory.path().join("covers"),
    )
    .unwrap();
    let path = directory.path().join("library");
    std::fs::create_dir_all(path.join("media")).unwrap();
    prepared_empty_library(&path);
    let canonical = path.canonicalize().unwrap();
    let root = derive_root_id(&canonical);
    runtime.registry.register(root, &canonical);
    LibraryRepository::upsert(
        runtime.database.as_ref(),
        &LibraryRoot::new(root, canonical.clone(), true, true),
    )
    .unwrap();

    let control = runtime.deps.control.as_ref();
    let durability = control.durability().unwrap();
    let library = control.read_manifest(root).unwrap().unwrap().library_id;
    let batch = LibraryBatch::new(
        uuid::Uuid::new_v4(),
        library,
        ChangeOrigin::LocalEdit,
        vec![PortableRecordEnvelope::new(
            PortableRecord::Playlist(PlaylistRecord {
                playlist_uuid: uuid::Uuid::new_v4(),
                revision: Revision::INITIAL,
                updated_by_device_id: LibraryDeviceId::new(),
                hlc: HybridLogicalClock::default(),
                display_name: "同步周期".to_owned(),
                created_at: None,
                cover_asset: None,
            }),
            None,
        )
        .unwrap()],
    );
    durability.commit(root, &batch).unwrap();

    // Corrupt one already-materialized record. Only strict recovery audits it.
    let record = first_file_under(&path.join("echo/records")).expect("materialized record");
    std::fs::write(record, b"corrupted").unwrap();

    let registry = RootRegistry::new();
    registry.register(root, &canonical);
    let publication = RemoteResourcePublishDeps {
        fs: Arc::new(RootConstrainedFileSystem::new(registry.clone())),
        hasher: Arc::new(Blake3ContentHasher::new(registry)),
        journal: runtime.database.clone(),
    };
    let provisioner = NativeSyncProvisioner::new(
        runtime.database.clone(),
        directory.path().join("private"),
        publication,
        runtime.deps.clone(),
        ScanSupervisor::new(),
    );
    let checkpoint = CommitCheckpoint {
        binding: SyncBinding {
            library_id: LibraryId::new(),
            authority_id: AuthorityId::new(),
            epoch: Epoch::INITIAL,
        },
        sequence: CommitSeq::GENESIS,
        digest: [0; 32],
    };
    provisioner
        .recover_saved_sync_state(
            root,
            DeviceId::from_uuid(runtime.database.current_device_id().as_uuid()),
            RecoverySessionRole::Host,
            checkpoint,
        )
        .expect("the sync cycle catch-up must not audit materialized bytes");

    let services = AppServices::with_runtime(
        runtime.deps.clone(),
        ScanSupervisor::new(),
        Arc::new(StartupSupervisor::new()),
        Arc::new(TestDialogs::cancelling()),
        runtime.registry.clone(),
        runtime.database.clone(),
        Blockers::new(),
    );
    assert!(
        services.retry_library_projection(root).is_err(),
        "explicit recovery remains the strict byte-auditing boundary"
    );
}
