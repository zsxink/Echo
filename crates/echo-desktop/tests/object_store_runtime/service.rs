#![allow(clippy::wildcard_imports)]
use super::support::*;
use echo_desktop::ipc::object_store_sync::{
    ObjectStoreAddressingDto, ObjectStoreCleanupRequest, ObjectStoreCleanupSelectionDto,
    ObjectStoreConfigureRequest, ObjectStorePreviewRequest, ObjectStoreRepairConfirmRequest,
    ObjectStoreRepairReasonDto, ObjectStoreRepairTargetDto,
};
use echo_desktop::runtime::object_store::{
    ipc_error, ObjectStoreSyncError, ObjectStoreSyncService, UnsupportedBackend, UNSUPPORTED_REASON,
};
use std::sync::Arc;

fn configure_request(origin: &str) -> ObjectStoreConfigureRequest {
    ObjectStoreConfigureRequest {
        origin: origin.to_owned(),
        region: "us-test-1".into(),
        bucket: "echo-test".into(),
        prefix: "libraries".into(),
        addressing: ObjectStoreAddressingDto::Path,
        sync_access_key_id: "new-sync-access-key".into(),
        sync_secret_access_key: "new-sync-secret-material".into(),
        maintenance_access_key_id: None,
        maintenance_secret_access_key: None,
        enable: Some(false),
    }
}

fn service(f: &RuntimeFixture) -> ObjectStoreSyncService {
    let libraries: Arc<dyn echo_core::application::ports::LibraryRepository> = f.database.clone();
    ObjectStoreSyncService::new(f.runtime.clone(), libraries, Arc::new(UnsupportedBackend))
}

#[test]
fn status_is_redacted_and_unbound_advanced_commands_are_explicitly_unsupported() {
    let f = RuntimeFixture::new();
    let service = service(&f);

    let status = service.status();
    assert!(status.configured);
    assert!(status.enabled);
    assert_eq!(
        status.phase,
        echo_desktop::ipc::object_store_sync::ObjectStorePhaseDto::Idle
    );
    assert!(!status.capabilities.transport);
    assert!(!status.capabilities.preview);
    assert!(!status.capabilities.initial_scope);
    assert!(!status.capabilities.identity);
    assert!(!status.capabilities.playlist_conflicts);
    assert!(!status.capabilities.deletion_reviews);
    assert!(!status.capabilities.prior_writers);
    assert!(!status.capabilities.repair);
    assert!(!status.capabilities.inventory);
    assert!(!status.capabilities.cleanup);
    assert_eq!(
        status.capabilities.unsupported_reason.as_deref(),
        Some(UNSUPPORTED_REASON)
    );
    let config = status.config.as_ref().expect("configured summary");
    assert_eq!(config.origin, "https://objects.example.test");
    assert_eq!(config.bucket, "echo-test");
    assert!(config.has_sync_credential);
    assert!(config.has_maintenance_credential);
    let json = serde_json::to_string(&status).expect("serialize status");
    let debug = format!("{status:?}");
    for secret in [SYNC_SECRET, SYNC_ACCESS, MAINT_SECRET, MAINT_ACCESS] {
        assert!(!json.contains(secret), "status JSON leaked {secret}");
        assert!(!debug.contains(secret), "status debug leaked {secret}");
    }

    let error = service
        .preview(ObjectStorePreviewRequest::default())
        .expect_err("preview is unsupported without a bound backend");
    assert!(matches!(error, ObjectStoreSyncError::Unsupported));
    let dto = ipc_error(error);
    assert_eq!(dto.code, "unsupported");
    assert_eq!(dto.message_key, "objectStoreSync.unsupported");
    assert!(!dto.retryable);
    assert!(!serde_json::to_string(&dto)
        .expect("serialize")
        .contains(SYNC_SECRET));

    let error = service
        .inventory_cleanup(ObjectStoreCleanupRequest {
            preview_id: "preview-1".into(),
            selection: ObjectStoreCleanupSelectionDto::AllReclaimable,
            confirm: true,
        })
        .expect_err("cleanup is unsupported without a bound backend");
    assert!(matches!(error, ObjectStoreSyncError::Unsupported));

    let error = service
        .repair_confirm(ObjectStoreRepairConfirmRequest {
            inspection_id: "inspect-1".into(),
            confirm: true,
        })
        .expect_err("repair is unsupported without a bound backend");
    assert!(matches!(error, ObjectStoreSyncError::Unsupported));
}

#[test]
fn unbind_preserves_unbound_status_and_config_without_echoing_credentials() {
    let f = RuntimeFixture::new();
    let service = service(&f);

    let unbound = service.unbind().expect("unbind");
    assert_eq!(
        unbound.phase,
        echo_desktop::ipc::object_store_sync::ObjectStorePhaseDto::Unbound
    );
    assert!(unbound.configured);
    assert!(!unbound.enabled);
    let refreshed = service.status();
    assert_eq!(
        refreshed.phase,
        echo_desktop::ipc::object_store_sync::ObjectStorePhaseDto::Unbound
    );
    assert!(refreshed.configured);
    assert!(!refreshed.enabled);
    assert!(refreshed.config.is_some());
    let json = serde_json::to_string(&refreshed).expect("serialize");
    for secret in [SYNC_SECRET, SYNC_ACCESS, MAINT_SECRET, MAINT_ACCESS] {
        assert!(!json.contains(secret), "unbound status leaked {secret}");
    }
}

#[test]
fn advanced_commands_validate_targets_and_require_explicit_confirmation() {
    let f = RuntimeFixture::new();
    let service = service(&f);

    let error = service
        .repair_inspect(ObjectStoreRepairTargetDto::Digest {
            digest: "not-a-digest".into(),
            byte_len: None,
            reason: None,
        })
        .expect_err("short digest must be rejected");
    assert!(matches!(
        error,
        ObjectStoreSyncError::Invalid { field: "digest" }
    ));

    let error = service
        .repair_inspect(ObjectStoreRepairTargetDto::Digest {
            digest: "a".repeat(64),
            byte_len: Some(0),
            reason: Some(ObjectStoreRepairReasonDto::Missing),
        })
        .expect_err("zero byte length must be rejected");
    assert!(matches!(
        error,
        ObjectStoreSyncError::Invalid { field: "byteLen" }
    ));

    let error = service
        .repair_confirm(ObjectStoreRepairConfirmRequest {
            inspection_id: "inspect-1".into(),
            confirm: false,
        })
        .expect_err("repair confirmation must be explicit");
    assert!(matches!(
        error,
        ObjectStoreSyncError::Invalid { field: "confirm" }
    ));

    let error = service
        .inventory_cleanup(ObjectStoreCleanupRequest {
            preview_id: "preview-1".into(),
            selection: ObjectStoreCleanupSelectionDto::AllReclaimable,
            confirm: false,
        })
        .expect_err("cleanup confirmation must be explicit");
    assert!(matches!(
        error,
        ObjectStoreSyncError::Invalid { field: "confirm" }
    ));

    let error = service
        .inventory_cleanup(ObjectStoreCleanupRequest {
            preview_id: "preview-1".into(),
            selection: ObjectStoreCleanupSelectionDto::Keys { keys: vec![] },
            confirm: true,
        })
        .expect_err("empty cleanup selection must be rejected");
    assert!(matches!(
        error,
        ObjectStoreSyncError::Invalid { field: "selection" }
    ));
}

#[test]
fn configure_validates_origin_and_credential_pairing_without_echoing_secrets() {
    let f = RuntimeFixture::new_unconfigured();
    let service = service(&f);

    let error = service
        .configure(configure_request("http://insecure.example.test"))
        .expect_err("HTTP origin must be rejected");
    assert!(matches!(
        error,
        ObjectStoreSyncError::Invalid { field: "origin" }
    ));
    let dto = ipc_error(error);
    assert_eq!(dto.field.as_deref(), Some("origin"));
    let json = serde_json::to_string(&dto).expect("serialize");
    assert!(!json.contains("new-sync-access-key"));
    assert!(!json.contains("new-sync-secret-material"));

    let mut mismatch = configure_request("https://objects.example.test");
    mismatch.maintenance_access_key_id = Some("maintenance-access".into());
    let error = service
        .configure(mismatch)
        .expect_err("maintenance pair must be complete");
    assert!(matches!(
        error,
        ObjectStoreSyncError::Invalid {
            field: "maintenanceCredential"
        }
    ));

    let mut same_access = configure_request("https://objects.example.test");
    same_access.maintenance_access_key_id = Some("new-sync-access-key".into());
    same_access.maintenance_secret_access_key = Some("new-maintenance-secret".into());
    let error = service
        .configure(same_access)
        .expect_err("maintenance access key must differ from sync");
    assert!(matches!(
        error,
        ObjectStoreSyncError::Invalid {
            field: "maintenanceCredential"
        }
    ));

    let mut valid = configure_request("https://objects.example.test");
    valid.maintenance_access_key_id = Some("new-maintenance-access-key".into());
    valid.maintenance_secret_access_key = Some("new-maintenance-secret".into());
    let status = service.configure(valid).expect("valid configuration");
    assert!(status.configured);
    assert!(!status.enabled);
    let summary = status.config.as_ref().expect("config summary");
    assert_eq!(summary.origin, "https://objects.example.test");
    assert_eq!(summary.region, "us-test-1");
    assert_eq!(summary.bucket, "echo-test");
    assert_eq!(summary.prefix, "libraries");
    assert!(summary.has_sync_credential);
    assert!(summary.has_maintenance_credential);
    let json = serde_json::to_string(&status).expect("serialize status");
    for secret in [
        "new-sync-access-key",
        "new-sync-secret-material",
        "new-maintenance-access-key",
        "new-maintenance-secret",
    ] {
        assert!(!json.contains(secret), "status JSON leaked {secret}");
    }

    let config = f
        .runtime
        .vault()
        .load_config(f.root)
        .expect("load config")
        .expect("configured");
    assert!(!config.enabled);
    let sync = f
        .runtime
        .vault()
        .load_credential(&config.sync_credential)
        .expect("load sync credential");
    assert_eq!(
        sync.scope(),
        echo_desktop::runtime::object_store::CredentialScope::Sync
    );
    assert_eq!(sync.access_key_id(), "new-sync-access-key");
    let maintenance = f
        .runtime
        .vault()
        .load_maintenance_credential(&config)
        .expect("load maintenance credential");
    assert_eq!(
        maintenance.scope(),
        echo_desktop::runtime::object_store::CredentialScope::Maintenance
    );
    assert_eq!(maintenance.access_key_id(), "new-maintenance-access-key");
    assert!(!format!("{sync:?}").contains("new-sync-secret-material"));
    assert!(!format!("{maintenance:?}").contains("new-maintenance-secret"));
}
