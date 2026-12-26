//! Capability reporting and credential/path redaction coverage.

use super::context;
use super::runtime_support;
use super::support::BackendHarness;
use echo_desktop::ipc::object_store_sync::ObjectStorePreviewRequest;
use echo_desktop::runtime::object_store::{
    ObjectStoreBackendCommand, ObjectStoreBackendResponse, ObjectStoreSyncBackend,
    ObjectStoreSyncError, ObjectStoreVault,
};
use uuid::Uuid;

#[test]
fn capabilities_reflect_configured_credentials_and_active_library() {
    use echo_desktop::runtime::object_store::{capabilities_for_root, ObjectStoreVault};

    {
        let harness = BackendHarness::new();
        let full = harness.backend.capabilities();
        assert!(full.transport && full.preview && full.initial_scope && full.identity);
        assert!(full.playlist_conflicts && full.deletion_reviews && full.prior_writers);
        assert!(full.repair && full.inventory && full.cleanup);
        assert_eq!(full.unsupported_reason, None);
    }
    {
        let harness = BackendHarness::new();
        let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
        let config = vault.load_config(harness.fixture.root).unwrap().unwrap();
        vault
            .delete_secret(config.maintenance_credential.as_ref().unwrap())
            .unwrap();
        let sync_only = harness.backend.capabilities();
        assert!(sync_only.transport && sync_only.preview && sync_only.initial_scope);
        assert!(sync_only.identity && sync_only.playlist_conflicts);
        assert!(sync_only.deletion_reviews && sync_only.prior_writers && sync_only.repair);
        assert!(!sync_only.inventory && !sync_only.cleanup);
        assert_eq!(
            sync_only.unsupported_reason.as_deref(),
            Some("objectStoreSync.unsupported")
        );
    }
    {
        let harness = BackendHarness::new();
        let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
        let config = vault.load_config(harness.fixture.root).unwrap().unwrap();
        vault.delete_secret(&config.sync_credential).unwrap();
        let maintenance_only = harness.backend.capabilities();
        assert!(maintenance_only.transport);
        assert!(!maintenance_only.preview && !maintenance_only.initial_scope);
        assert!(!maintenance_only.identity && !maintenance_only.playlist_conflicts);
        assert!(!maintenance_only.deletion_reviews && !maintenance_only.prior_writers);
        assert!(!maintenance_only.repair);
        assert!(maintenance_only.inventory && maintenance_only.cleanup);
        assert_eq!(
            maintenance_only.unsupported_reason.as_deref(),
            Some("objectStoreSync.authorizationRequired")
        );
    }
    {
        let harness = BackendHarness::new();
        let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
        let config = vault.load_config(harness.fixture.root).unwrap().unwrap();
        vault.delete_secret(&config.sync_credential).unwrap();
        if let Some(handle) = config.maintenance_credential.as_ref() {
            vault.delete_secret(handle).unwrap();
        }
        let no_credentials = harness.backend.capabilities();
        assert!(!no_credentials.transport && !no_credentials.preview);
        assert!(!no_credentials.inventory && !no_credentials.cleanup);
        assert_eq!(
            no_credentials.unsupported_reason.as_deref(),
            Some("objectStoreSync.authorizationRequired")
        );
    }

    let unconfigured = runtime_support::RuntimeFixture::new_unconfigured();
    let unconfigured_vault = ObjectStoreVault::new(unconfigured.vault_store.clone());
    let caps = capabilities_for_root(Some(unconfigured.root), &unconfigured_vault);
    assert!(!caps.transport && !caps.preview);
    assert_eq!(
        caps.unsupported_reason.as_deref(),
        Some("objectStoreSync.notConfigured")
    );
    let no_root = capabilities_for_root(None, &unconfigured_vault);
    assert!(!no_root.transport);
    assert_eq!(
        no_root.unsupported_reason.as_deref(),
        Some("objectStoreSync.noActiveLibrary")
    );
}

#[test]
fn backend_errors_and_responses_never_echo_credentials_or_local_paths() {
    use echo_desktop::ipc::object_store_sync::{
        ObjectStoreCleanupRequest, ObjectStoreCleanupSelectionDto, ObjectStoreRepairTargetDto,
    };

    let harness = BackendHarness::new();
    harness.write_local_audio();
    let vault = ObjectStoreVault::new(harness.fixture.vault_store.clone());
    let ctx = context(&harness.fixture, &vault);
    let forbidden = [
        runtime_support::SYNC_ACCESS,
        runtime_support::SYNC_SECRET,
        runtime_support::MAINT_ACCESS,
        runtime_support::MAINT_SECRET,
        harness.fixture.library_path.to_str().unwrap(),
    ];
    let check = |label: &str, text: &str| {
        for needle in forbidden {
            assert!(!text.contains(needle), "{label} leaked {needle}: {text}");
        }
    };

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
    check("preview debug", &format!("{preview:?}"));
    check("preview json", &serde_json::to_string(&preview).unwrap());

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
    check("repair debug", &format!("{inspection:?}"));
    check("repair json", &serde_json::to_string(&inspection).unwrap());

    harness.transport.fail_next_connect();
    let offline = harness
        .backend
        .execute(&ctx, ObjectStoreBackendCommand::Inventory)
        .unwrap_err();
    assert!(matches!(offline, ObjectStoreSyncError::Offline));
    check("offline display", &offline.to_string());
    check("offline debug", &format!("{offline:?}"));

    let invalid = harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::InventoryCleanup(ObjectStoreCleanupRequest {
                preview_id: "not-a-preview".into(),
                selection: ObjectStoreCleanupSelectionDto::AllReclaimable,
                confirm: true,
            }),
        )
        .unwrap_err();
    assert!(matches!(invalid, ObjectStoreSyncError::Stale));
    check("stale display", &invalid.to_string());
    check("stale debug", &format!("{invalid:?}"));

    let invalid_name = harness
        .backend
        .execute(
            &ctx,
            ObjectStoreBackendCommand::PlaylistRename(
                echo_desktop::ipc::object_store_sync::ObjectStorePlaylistRenameRequest {
                    playlist_id: Uuid::nil().to_string(),
                    name: String::new(),
                },
            ),
        )
        .unwrap_err();
    assert!(matches!(
        invalid_name,
        ObjectStoreSyncError::Invalid { field: "name" }
    ));
    check("invalid display", &invalid_name.to_string());
    check("invalid debug", &format!("{invalid_name:?}"));
}
