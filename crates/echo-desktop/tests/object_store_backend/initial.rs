//! Initial first-publication scope coverage.

use super::runtime_support;
use super::support::BackendHarness;
use echo_core::application::ports::object_store::VersionStore;
use echo_core::application::ports::LibraryRepository;
use echo_desktop::runtime::object_store::{
    ObjectStoreBackendCommand, ObjectStoreBackendResponse, ObjectStoreSyncBackend,
    ObjectStoreSyncContext, ObjectStoreSyncError, ObjectStoreVault,
};
use uuid::Uuid;

#[test]
fn initial_scope_bootstraps_empty_remote_and_confirms_scope() {
    use echo_desktop::ipc::object_store_sync::ObjectStoreRecoveryModeDto;

    let harness = BackendHarness::new();
    let root = harness.fixture.add_second_root();
    harness.fixture.store.clear_head();
    let library_path = harness
        .fixture
        .database
        .by_id(root)
        .unwrap()
        .unwrap()
        .absolute_path()
        .to_path_buf();
    let first_song = Uuid::from_u128(0x9999_9999_9999_4999_8999_9999_9999_9999);
    harness.add_local_song(
        root,
        &library_path,
        first_song,
        "media/first.flac",
        b"first-audio-bytes",
        "First song",
    );
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = ObjectStoreSyncContext {
        root,
        config: &harness.fixture.config,
        vault: &vault,
    };
    let scope = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::InitialScope)
        .unwrap()
    {
        ObjectStoreBackendResponse::InitialScope(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        scope.original_recovery.mode,
        ObjectStoreRecoveryModeDto::OriginalOwner
    );
    assert!(scope.original_recovery.can_take_over);
    assert_eq!(scope.status.mode, "initial");
    assert_eq!(scope.status.pending_songs, 1);
    let preview_id = scope.preview_id.expect("initial scope preview exists");
    assert!(!scope.stale);

    let confirmed = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::InitialScopeConfirm {
                preview_id: preview_id.clone(),
                scope_version: scope.scope_version,
            },
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::InitialScopeConfirm(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        confirmed.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
    );
    assert_eq!(confirmed.scope_version, scope.scope_version);
    assert_eq!(confirmed.status.pending_songs, 1);
    assert!(!confirmed.complete);
    assert!(matches!(
        harness.backend.execute(
            &ctx,
            ObjectStoreBackendCommand::InitialScopeConfirm {
                preview_id,
                scope_version: scope.scope_version,
            },
        ),
        Err(ObjectStoreSyncError::Stale)
    ));
    let head = harness.fixture.store.head(None).unwrap().unwrap().head;
    assert_eq!(
        head.mode,
        echo_core::domain::object_store::Mode::Initializing
    );
    assert!(!head.initial_publish.complete);
}

#[test]
fn initial_scope_reports_other_device_owner_without_preview() {
    use echo_core::domain::object_store::{Head, Mode};
    use echo_desktop::ipc::object_store_sync::ObjectStoreRecoveryModeDto;

    let harness = BackendHarness::new();
    let root = harness.fixture.add_second_root();
    let mut head = Head::initial(runtime_support::SHARED, runtime_support::REMOTE_WRITER);
    head.mode = Mode::Initializing;
    harness.fixture.store.seed(&head);
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = ObjectStoreSyncContext {
        root,
        config: &harness.fixture.config,
        vault: &vault,
    };
    let scope = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::InitialScope)
        .unwrap()
    {
        ObjectStoreBackendResponse::InitialScope(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        scope.original_recovery.mode,
        ObjectStoreRecoveryModeDto::OtherDevice
    );
    assert!(!scope.original_recovery.can_take_over);
    assert!(!scope.original_recovery.original_device_available);
    assert!(scope.preview_id.is_none());
    assert!(scope.changes.is_empty());
}

#[test]
fn initial_scope_confirm_reports_stale_when_scope_version_or_evidence_changes() {
    let harness = BackendHarness::new();
    let root = harness.fixture.add_second_root();
    harness.fixture.store.clear_head();
    let library_path = harness
        .fixture
        .database
        .by_id(root)
        .unwrap()
        .unwrap()
        .absolute_path()
        .to_path_buf();
    let first_song = Uuid::from_u128(0x9999_9999_9999_4999_8999_9999_9999_9999);
    harness.add_local_song(
        root,
        &library_path,
        first_song,
        "media/first.flac",
        b"first-audio-bytes",
        "First song",
    );
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = ObjectStoreSyncContext {
        root,
        config: &harness.fixture.config,
        vault: &vault,
    };
    let scope = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::InitialScope)
        .unwrap()
    {
        ObjectStoreBackendResponse::InitialScope(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    let preview_id = scope.preview_id.expect("preview exists");
    let stale_version = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::InitialScopeConfirm {
                preview_id: preview_id.clone(),
                scope_version: scope.scope_version + 1,
            },
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::InitialScopeConfirm(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        stale_version.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Stale
    );
    assert!(matches!(
        harness.backend.execute(
            &ctx,
            ObjectStoreBackendCommand::InitialScopeConfirm {
                preview_id,
                scope_version: scope.scope_version,
            },
        ),
        Err(ObjectStoreSyncError::Stale)
    ));

    let second = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::InitialScope)
        .unwrap()
    {
        ObjectStoreBackendResponse::InitialScope(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    let second_id = second.preview_id.expect("second preview exists");
    let second_song = Uuid::from_u128(0x9999_9999_9999_4999_8999_9999_9999_9998);
    harness.add_local_song(
        root,
        &library_path,
        second_song,
        "media/second.flac",
        b"second-audio-bytes",
        "Second song",
    );
    let stale_evidence = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::InitialScopeConfirm {
                preview_id: second_id,
                scope_version: second.scope_version,
            },
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::InitialScopeConfirm(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        stale_evidence.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Stale
    );
    assert!(!stale_evidence.complete);
}
