//! Repair inspection/confirmation and inventory/cleanup coverage.

use super::context;
use super::runtime_support;
use super::support::BackendHarness;
use echo_core::application::ports::object_store::VersionStore;
use echo_desktop::runtime::object_store::{
    ObjectStoreBackendCommand, ObjectStoreBackendResponse, ObjectStoreSyncBackend,
    ObjectStoreSyncError, ObjectStoreVault,
};

#[test]
fn repair_inspect_is_read_only_and_confirm_repairs_without_cleanup_credential() {
    use echo_desktop::ipc::object_store_sync::{
        ObjectStoreRepairConfirmRequest, ObjectStoreRepairTargetDto,
    };

    let harness = BackendHarness::new();
    harness.write_local_audio();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = context(&harness.fixture, &vault);
    let old_head = harness.fixture.store.head(None).unwrap().unwrap().head;
    harness.remove_resource_blob();
    let publications_before = harness.fixture.store.publications();

    let inspection = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::RepairInspect(ObjectStoreRepairTargetDto::Song {
                song_id: runtime_support::SONG.to_string(),
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::RepairInspect(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(harness.fixture.store.publications(), publications_before);
    assert_eq!(inspection.reference_state, "referenced");
    assert_eq!(inspection.remote_state, "missing");
    assert_eq!(inspection.local_state, "available");
    assert!(inspection.trusted);
    assert!(inspection.can_repair);
    assert_eq!(inspection.action, "create_and_publish");
    assert!(!inspection.permission_lost);
    assert!(!inspection.unavailable);

    assert!(matches!(
        harness.backend.execute(
            &ctx,
            ObjectStoreBackendCommand::RepairConfirm(ObjectStoreRepairConfirmRequest {
                inspection_id: inspection.inspection_id.clone(),
                confirm: false,
            }),
        ),
        Err(ObjectStoreSyncError::Invalid { field: "confirm" })
    ));
    let outcome = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::RepairConfirm(ObjectStoreRepairConfirmRequest {
                inspection_id: inspection.inspection_id,
                confirm: true,
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::RepairConfirm(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        outcome.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
    );
    assert_eq!(outcome.status, "repaired");
    assert_eq!(outcome.created, Some(true));
    assert!(!outcome.permission_lost);
    assert!(!outcome.unavailable);
    assert!(outcome.root_version.unwrap() > old_head.version);
    assert_eq!(outcome.digest, inspection.failure.unwrap().digest);
    assert_eq!(
        harness.transport.last_scope(),
        Some(echo_desktop::runtime::object_store::CredentialScope::Sync)
    );

    let catalog =
        echo_core::application::object_store::Catalog::load(harness.fixture.store.as_ref())
            .unwrap();
    let resource = catalog
        .get(echo_core::domain::object_store::ObjectKey::resource(
            echo_core::domain::object_store::Digest::of(b"fixture-audio"),
        ))
        .and_then(|record| match record {
            echo_core::domain::object_store::Record::Resource { resource } => Some(resource),
            _ => None,
        })
        .expect("repaired resource is indexed");
    assert!(harness.fixture.store.object(&resource.key()).is_some());
    assert_ne!(resource.resource_space_id, old_head.resource_space_id);
}

#[test]
fn repair_inspect_reports_missing_source_and_refuses_confirm_when_not_repairable() {
    use echo_desktop::ipc::object_store_sync::{
        ObjectStoreRepairConfirmRequest, ObjectStoreRepairTargetDto,
    };

    let harness = BackendHarness::new();
    harness.write_local_audio();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = context(&harness.fixture, &vault);
    harness.remove_resource_blob();
    let song_path = harness.local_song_path(harness.fixture.root);
    std::fs::remove_file(harness.fixture.library_path.join(song_path)).unwrap();
    let inspection = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::RepairInspect(ObjectStoreRepairTargetDto::Song {
                song_id: runtime_support::SONG.to_string(),
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::RepairInspect(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(inspection.local_state, "missing");
    assert!(!inspection.trusted);
    assert!(!inspection.can_repair);
    assert_ne!(inspection.action, "create_and_publish");
    let outcome = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::RepairConfirm(ObjectStoreRepairConfirmRequest {
                inspection_id: inspection.inspection_id,
                confirm: true,
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::RepairConfirm(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_ne!(
        outcome.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
    );
}

#[test]
fn inventory_lists_orphan_and_cleanup_requires_confirmation_and_deletes_it() {
    use echo_core::domain::object_store::{blob_key, Digest};
    use echo_desktop::ipc::object_store_sync::{
        ObjectStoreCleanupRequest, ObjectStoreCleanupSelectionDto,
    };

    let harness = BackendHarness::new();
    harness.write_local_audio();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = context(&harness.fixture, &vault);
    let head = harness.fixture.store.head(None).unwrap().unwrap().head;
    let orphan_digest = Digest::of(b"orphan-old-audio");
    let orphan_key = blob_key(head.resource_space_id, orphan_digest);
    harness
        .fixture
        .store
        .put_object(&orphan_key, b"orphan-old-audio", 1_000_000);

    let inventory = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::Inventory)
        .unwrap()
    {
        ObjectStoreBackendResponse::Inventory(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        harness.transport.last_scope(),
        Some(echo_desktop::runtime::object_store::CredentialScope::Maintenance)
    );
    assert!(inventory.complete);
    assert!(inventory.failure.is_none());
    assert!(inventory.cleanup_available);
    assert_eq!(inventory.unsupported_reason, None);
    assert_eq!(inventory.root.mode, "normal");
    assert!(inventory
        .remote
        .candidates
        .iter()
        .any(|candidate| candidate.key == orphan_key));

    assert!(matches!(
        harness.backend.execute(
            &ctx,
            ObjectStoreBackendCommand::InventoryCleanup(ObjectStoreCleanupRequest {
                preview_id: inventory.preview_id.clone(),
                selection: ObjectStoreCleanupSelectionDto::AllReclaimable,
                confirm: false,
            }),
        ),
        Err(ObjectStoreSyncError::Invalid { field: "confirm" })
    ));
    let report = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::InventoryCleanup(ObjectStoreCleanupRequest {
                preview_id: inventory.preview_id,
                selection: ObjectStoreCleanupSelectionDto::AllReclaimable,
                confirm: true,
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::InventoryCleanup(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        report.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::Completed
    );
    assert_eq!(report.stop, None);
    assert!(report.released);
    assert!(!report.recovery_required);
    assert!(report
        .issued
        .iter()
        .any(|issued| issued.key == orphan_key && issued.result == "deleted"));
    assert_eq!(harness.fixture.store.delete_count(), 1);
    assert!(harness.fixture.store.object(&orphan_key).is_none());
}

#[test]
fn inventory_cleanup_reports_permission_lost_when_delete_is_denied() {
    use echo_core::domain::object_store::{blob_key, Digest};
    use echo_desktop::ipc::object_store_sync::{
        ObjectStoreCleanupRequest, ObjectStoreCleanupSelectionDto,
    };

    let harness = BackendHarness::new();
    harness.write_local_audio();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = context(&harness.fixture, &vault);
    let head = harness.fixture.store.head(None).unwrap().unwrap().head;
    let orphan_key = blob_key(head.resource_space_id, Digest::of(b"orphan-denied"));
    harness
        .fixture
        .store
        .put_object(&orphan_key, b"orphan-denied", 1_000_000);
    let inventory = match harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::Inventory)
        .unwrap()
    {
        ObjectStoreBackendResponse::Inventory(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert!(inventory
        .remote
        .candidates
        .iter()
        .any(|candidate| candidate.key == orphan_key));
    harness.fixture.store.set_deny_deletes(true);
    let report = match harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::InventoryCleanup(ObjectStoreCleanupRequest {
                preview_id: inventory.preview_id,
                selection: ObjectStoreCleanupSelectionDto::AllReclaimable,
                confirm: true,
            }),
        )
        .unwrap()
    {
        ObjectStoreBackendResponse::InventoryCleanup(dto) => dto,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(
        report.outcome.kind,
        echo_desktop::ipc::object_store_sync::ObjectStoreActionOutcomeKind::PermissionLost
    );
    assert_eq!(report.stop.as_deref(), Some("denied"));
    assert!(report.recovery_required);
    assert_eq!(report.issued.len(), 1);
    assert_eq!(report.issued[0].result, "denied");
    assert!(harness.fixture.store.object(&orphan_key).is_some());
}
