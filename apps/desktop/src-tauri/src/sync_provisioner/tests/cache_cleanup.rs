//! Detached-binding cache cleanup: the durable retry marker must outlive the
//! binding identity, and a successful removal must clear it.

use super::super::peer_sync::finish_peer_transfer;
#[allow(clippy::wildcard_imports)]
use super::tests::*;
use crate::sync_runtime::SyncCyclePort;

/// A failed or cancelled peer cycle must keep the resumable transfer partition
/// (checkpoint, `.part` and verified `.blob`); only a fully successful merge
/// may drop it.
#[test]
fn failed_cycle_keeps_resumable_cache_and_success_clears_it() {
    let directory = tempfile::tempdir().unwrap();
    let store =
        FileResourceStore::new(directory.path().canonicalize().unwrap().join("resources")).unwrap();
    let binding = SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    };
    let owner = DeviceId::new();
    let bytes = b"resumable peer media";
    let manifest = SharedResourceManifest::new(
        SharedResourceKind::Audio,
        ResourceDigest::from_bytes(*blake3::hash(bytes).as_bytes()),
        bytes.len() as u64,
        "audio/flac".to_owned(),
        "media/resumable.flac",
    )
    .unwrap();
    store
        .import_reader(
            owner,
            &PrepareResource {
                binding,
                resource: ResourceRefDto::from(&manifest),
            },
            &mut std::io::Cursor::new(bytes),
        )
        .unwrap();
    let request = ResourceRefDto::from(&manifest);
    assert!(store.verify_complete(binding, &request).is_ok());

    assert_eq!(
        finish_peer_transfer(Err(SyncRuntimeError::Busy), &store, binding),
        Err(SyncRuntimeError::Busy)
    );
    assert!(
        store.verify_complete(binding, &request).is_ok(),
        "a cancelled cycle must keep the verified blob and checkpoint for resume"
    );

    finish_peer_transfer(Ok(()), &store, binding).unwrap();
    assert!(
        store.verify_complete(binding, &request).is_err(),
        "a successful cycle clears the binding transfer partition"
    );
}

/// The host's pre-cancelled branch used to clear the partition before any
/// transfer ran. A peer's confirmed chunks must survive that ordinary stop so
/// the next upload resumes instead of starting over.
#[test]
fn host_pre_cancel_keeps_confirmed_transfer_cache() {
    use echo_core::infrastructure::filesystem::{
        Blake3ContentHasher, RootConstrainedFileSystem, RootRegistry,
    };

    let directory = tempfile::tempdir().unwrap();
    let runtime = echo_desktop::runtime::app::assemble(
        &directory.path().join("host.sqlite"),
        &directory.path().join("covers"),
    )
    .unwrap();
    let database = runtime.database.clone();
    let root_path = directory.path().join("library");
    std::fs::create_dir_all(root_path.join("media")).unwrap();
    prepared_empty_library(&root_path);
    let root = derive_root_id(&root_path.canonicalize().unwrap());
    runtime.registry.register(root, &root_path);
    LibraryRepository::upsert(
        database.as_ref(),
        &LibraryRoot::new(root, root_path, true, true),
    )
    .unwrap();
    let binding = SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    };
    database.bind_sync_library(binding, true, root).unwrap();
    let registry = RootRegistry::new();
    registry.register(root, directory.path().join("library"));
    let publication = RemoteResourcePublishDeps {
        fs: Arc::new(RootConstrainedFileSystem::new(registry.clone())),
        hasher: Arc::new(Blake3ContentHasher::new(registry)),
        journal: database.clone(),
    };
    let provisioner = NativeSyncProvisioner::new(
        database.clone(),
        directory.path().join("private"),
        publication,
        runtime.deps,
        ScanSupervisor::new(),
    );
    let resources = provisioner.local_resource_store(binding).unwrap();
    let bytes = b"peer uploaded chunk";
    let manifest = SharedResourceManifest::new(
        SharedResourceKind::Audio,
        ResourceDigest::from_bytes(*blake3::hash(bytes).as_bytes()),
        bytes.len() as u64,
        "audio/flac".to_owned(),
        "media/upload.flac",
    )
    .unwrap();
    let owner = DeviceId::from_uuid(database.current_device_id().as_uuid());
    resources
        .import_reader(
            owner,
            &PrepareResource {
                binding,
                resource: ResourceRefDto::from(&manifest),
            },
            &mut std::io::Cursor::new(bytes),
        )
        .unwrap();
    let request = ResourceRefDto::from(&manifest);
    assert!(resources.verify_complete(binding, &request).is_ok());

    assert_eq!(
        provisioner.sync_now_cancellable(SyncRole::Host, Arc::new(AtomicBool::new(true))),
        Err(SyncRuntimeError::Busy)
    );
    assert!(
        resources.verify_complete(binding, &request).is_ok(),
        "a pre-cancelled host cycle must keep the peer's confirmed chunks"
    );
}

#[tokio::test]
async fn leave_records_and_completes_the_binding_cache_cleanup_marker() {
    let fixture = LanMergeFixture::new().await;
    let resources = fixture
        .provisioner
        .local_resource_store(fixture.peer.binding)
        .expect("peer resource partition");
    // A published resource gives the partition real bytes to reclaim.
    let owner = DeviceId::from_uuid(fixture.replica.current_device_id().as_uuid());
    let bytes = b"peer cached media";
    let resource = SharedResourceManifest::new(
        SharedResourceKind::Audio,
        ResourceDigest::from_bytes(*blake3::hash(bytes).as_bytes()),
        bytes.len() as u64,
        "audio/flac".to_owned(),
        "media/peer.flac",
    )
    .unwrap();
    resources
        .import_reader(
            owner,
            &PrepareResource {
                binding: fixture.peer.binding,
                resource: ResourceRefDto::from(&resource),
            },
            &mut std::io::Cursor::new(bytes),
        )
        .unwrap();

    // Encoding the peer identity is what `leave_sync` validates before detach;
    // here the marker/cleanup behaviour is the unit under test.
    fixture
        .host
        .record_sync_cache_cleanup(fixture.peer.binding)
        .unwrap();
    assert_eq!(
        fixture.host.pending_sync_cache_cleanups().unwrap(),
        vec![fixture.peer.binding]
    );

    resources.clear_binding(fixture.peer.binding).unwrap();
    fixture
        .host
        .complete_sync_cache_cleanup(fixture.peer.binding)
        .unwrap();
    assert!(fixture
        .host
        .pending_sync_cache_cleanups()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn a_failed_cleanup_keeps_the_marker_and_stays_retryable_across_reopen() {
    let fixture = LanMergeFixture::new().await;
    let path = fixture.host.path().to_path_buf();
    let binding = fixture.peer.binding;
    fixture.host.record_sync_cache_cleanup(binding).unwrap();
    // Simulate a removal that could not run: the marker survives, with an
    // attempt count, and a reopened database still sees it.
    assert_eq!(fixture.host.retry_sync_cache_cleanup(binding).unwrap(), 1);
    // A second connection stands in for the next process: the fixture's
    // TempDir must stay alive or the database file itself would be deleted.
    let reopened = SqliteDatabase::open(&path).unwrap();
    assert_eq!(
        reopened.pending_sync_cache_cleanups().unwrap(),
        vec![binding]
    );
    reopened.complete_sync_cache_cleanup(binding).unwrap();
    assert!(reopened.pending_sync_cache_cleanups().unwrap().is_empty());
}
