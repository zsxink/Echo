//! Merge preview and confirmation coverage against the real Core backend.

use super::context;
use super::support::BackendHarness;
use echo_desktop::ipc::object_store_sync::ObjectStorePreviewRequest;
use echo_desktop::runtime::object_store::{
    ObjectStoreBackendCommand, ObjectStoreBackendResponse, ObjectStoreSyncBackend,
    ObjectStoreSyncError, ObjectStoreVault,
};

#[test]
fn preview_cancel_and_stale_confirm_use_real_core_backend() {
    let harness = BackendHarness::new();
    harness.write_local_audio();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = context(&harness.fixture, &vault);

    let caps = harness.backend.capabilities();
    assert!(caps.transport && caps.preview && caps.initial_scope && caps.identity);
    assert!(caps.playlist_conflicts && caps.deletion_reviews && caps.prior_writers);
    assert!(caps.repair && caps.inventory && caps.cleanup);
    assert_eq!(caps.unsupported_reason, None);

    let preview = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::Preview(ObjectStorePreviewRequest::default()),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::Preview(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert!(!preview.preview_id.is_empty());
    assert!(preview.initial_complete);
    assert_eq!(
        preview.remote_version,
        harness.fixture.store.head_version().unwrap()
    );

    let cancelled = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::PreviewCancel(preview.preview_id.clone()),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::PreviewCancel(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        cancelled.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Cancelled
    );
    assert!(matches!(
        harness.backend.execute(
            &ctx,
            ObjectStoreBackendCommand::PreviewConfirm(preview.preview_id),
        ),
        Err(ObjectStoreSyncError::Stale)
    ));
    assert_eq!(
        harness.transport.last_scope(),
        Some(echo_desktop::runtime::object_store::CredentialScope::Sync)
    );
}

#[test]
fn preview_confirm_runs_real_join_and_reports_stale_after_evidence_changes() {
    let harness = BackendHarness::new();
    harness.write_local_audio();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = context(&harness.fixture, &vault);

    let preview = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::Preview(ObjectStorePreviewRequest::default()),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::Preview(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    let confirmed = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::PreviewConfirm(preview.preview_id),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::PreviewConfirm(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        confirmed.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
    );
    assert!(confirmed.version.is_some());

    // A fresh preview becomes stale if verified local evidence changes before
    // confirmation. No remote publication happens on the stale path.
    let preview = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::Preview(ObjectStorePreviewRequest::default()),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::Preview(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    let replay = harness
        .fixture
        .deps
        .control
        .durability()
        .unwrap()
        .recover(harness.fixture.root)
        .unwrap();
    let manifest = echo_core::application::object_store::join::LocalManifest::read(
        &replay,
        &echo_core::application::object_store::identity::Evidence::default(),
    )
    .unwrap();
    let song_path = manifest
        .songs
        .values()
        .next()
        .map(|song| song.record.media_path.as_str().to_owned())
        .unwrap();
    let path = harness.fixture.library_path.join(&song_path);
    std::fs::write(&path, b"different-bytes").unwrap();
    let before = harness.fixture.store.publications();
    let stale = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::PreviewConfirm(preview.preview_id),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::PreviewConfirm(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        stale.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Stale
    );
    assert_eq!(stale.version, None);
    assert_eq!(harness.fixture.store.publications(), before);
}
