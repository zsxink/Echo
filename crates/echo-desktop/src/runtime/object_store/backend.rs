//! Object-store sync application boundary for desktop commands.
//!
//! Lifecycle/config commands are implemented by the runtime. Operations that
//! need a direct transport/session (merge preview, initial scope, identity,
//! playlist conflicts, deletion review, prior writers, targeted repair and
//! space inventory) go through this boundary. Until a production binding is
//! wired, [`UnsupportedBackend`] returns an explicit `unsupported` error and
//! reports `capabilities` false instead of fabricating success.

use super::config::ObjectStoreConfig;
use super::error::ObjectStoreRuntimeError;
use super::vault::ObjectStoreVault;
use crate::ipc::object_store_sync::{
    ObjectStoreActionOutcomeDto, ObjectStoreCapabilitiesDto, ObjectStoreCleanupReportDto,
    ObjectStoreCleanupRequest, ObjectStoreDeletionResolveDto, ObjectStoreDeletionResolveRequest,
    ObjectStoreDeletionReviewsDto, ObjectStoreIdentityConflictsDto, ObjectStoreIdentityResolveDto,
    ObjectStoreIdentityResolveRequest, ObjectStoreInitialScopeConfirmDto,
    ObjectStoreInitialScopeDto, ObjectStoreInventoryDto, ObjectStoreMergeConfirmDto,
    ObjectStoreMergePreviewDto, ObjectStorePlaylistConflictsDto, ObjectStorePlaylistRenameRequest,
    ObjectStorePlaylistResolveDto, ObjectStorePreviewRequest, ObjectStorePriorWriterResolveDto,
    ObjectStorePriorWriterResolveRequest, ObjectStorePriorWritersDto,
    ObjectStoreRepairConfirmRequest, ObjectStoreRepairInspectionDto, ObjectStoreRepairOutcomeDto,
    ObjectStoreRepairTargetDto,
};
use crate::ipc::IpcErrorDto;
use echo_core::LibraryRootId;

/// Static reason surfaced in `capabilities.unsupportedReason`.
pub const UNSUPPORTED_REASON: &str = "objectStoreSync.unsupported.coreBindingUnavailable";

/// Operation-scoped native context. Credentials stay in the vault and are only
/// loaded by a backend that actually owns the corresponding authorization.
pub struct ObjectStoreSyncContext<'a> {
    pub root: LibraryRootId,
    pub config: &'a ObjectStoreConfig,
    pub vault: &'a ObjectStoreVault,
}

/// One advanced operation requested by a typed command.
#[derive(Clone, Debug)]
pub enum ObjectStoreBackendCommand {
    Preview(ObjectStorePreviewRequest),
    PreviewConfirm(String),
    PreviewCancel(String),
    InitialScope,
    InitialScopeConfirm {
        preview_id: String,
        scope_version: u64,
    },
    IdentityConflicts,
    IdentityResolve(ObjectStoreIdentityResolveRequest),
    PlaylistConflicts,
    PlaylistRename(ObjectStorePlaylistRenameRequest),
    DeletionReviews,
    DeletionResolve(ObjectStoreDeletionResolveRequest),
    PriorWriters,
    PriorWriterResolve(ObjectStorePriorWriterResolveRequest),
    RepairInspect(ObjectStoreRepairTargetDto),
    RepairConfirm(ObjectStoreRepairConfirmRequest),
    Inventory,
    InventoryCleanup(ObjectStoreCleanupRequest),
}

/// Typed response paired with [`ObjectStoreBackendCommand`].
#[derive(Clone, Debug)]
#[allow(clippy::large_enum_variant)] // One variant per typed operation; DTOs are moved once across the boundary.
pub enum ObjectStoreBackendResponse {
    Preview(ObjectStoreMergePreviewDto),
    PreviewConfirm(ObjectStoreMergeConfirmDto),
    PreviewCancel(ObjectStoreActionOutcomeDto),
    InitialScope(ObjectStoreInitialScopeDto),
    InitialScopeConfirm(ObjectStoreInitialScopeConfirmDto),
    IdentityConflicts(ObjectStoreIdentityConflictsDto),
    IdentityResolve(ObjectStoreIdentityResolveDto),
    PlaylistConflicts(ObjectStorePlaylistConflictsDto),
    PlaylistRename(ObjectStorePlaylistResolveDto),
    DeletionReviews(ObjectStoreDeletionReviewsDto),
    DeletionResolve(ObjectStoreDeletionResolveDto),
    PriorWriters(ObjectStorePriorWritersDto),
    PriorWriterResolve(ObjectStorePriorWriterResolveDto),
    RepairInspect(ObjectStoreRepairInspectionDto),
    RepairConfirm(ObjectStoreRepairOutcomeDto),
    Inventory(ObjectStoreInventoryDto),
    InventoryCleanup(ObjectStoreCleanupReportDto),
}

/// Application backend for advanced object-store operations.
pub trait ObjectStoreSyncBackend: Send + Sync {
    /// Capabilities actually bound in this build/composition.
    fn capabilities(&self) -> ObjectStoreCapabilitiesDto {
        ObjectStoreCapabilitiesDto::unsupported(UNSUPPORTED_REASON)
    }

    /// Execute one advanced operation. Implementations must return typed,
    /// redacted DTOs and never echo credentials or signed URLs.
    ///
    /// # Errors
    /// Returns a classified, credential-free error.
    fn execute(
        &self,
        _context: &ObjectStoreSyncContext<'_>,
        _command: ObjectStoreBackendCommand,
    ) -> Result<ObjectStoreBackendResponse, ObjectStoreSyncError> {
        Err(ObjectStoreSyncError::Unsupported)
    }
}

/// Default production backend until transport/session bindings are composed.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnsupportedBackend;

impl ObjectStoreSyncBackend for UnsupportedBackend {}

/// Classified error for service/command boundaries. No variant carries request
/// bytes, credentials, signed URLs or raw backend messages.
#[derive(Debug, thiserror::Error)]
pub enum ObjectStoreSyncError {
    #[error("object-store sync capability is unsupported")]
    Unsupported,
    #[error("invalid object-store sync request: {field}")]
    Invalid { field: &'static str },
    #[error("no active library")]
    NoActiveLibrary,
    #[error("object-store sync is not configured")]
    NotConfigured,
    #[error("object-store sync is disabled")]
    Disabled,
    #[error("object-store sync is paused")]
    Paused,
    #[error("authorization is required")]
    AuthorizationRequired,
    #[error("permission was lost")]
    PermissionLost,
    #[error("network is unavailable")]
    Offline,
    #[error("object-store state changed")]
    Conflict,
    #[error("not enough disk space")]
    DiskFull,
    #[error("preview is stale")]
    Stale,
    #[error("object is not available")]
    NotFound,
    #[error("backend error: {code}")]
    Backend {
        code: &'static str,
        message_key: &'static str,
        retryable: bool,
    },
    #[error("runtime error")]
    Runtime(#[from] ObjectStoreRuntimeError),
}

/// Map a service error to the stable IPC envelope. Raw runtime messages are
/// deliberately dropped; only classified static keys cross the boundary.
#[must_use]
pub fn ipc_error(error: ObjectStoreSyncError) -> IpcErrorDto {
    match error {
        ObjectStoreSyncError::Unsupported => IpcErrorDto::new(
            "unsupported",
            "objectStoreSync.unsupported",
            false,
            None,
            None,
        ),
        ObjectStoreSyncError::Invalid { field } => IpcErrorDto::new(
            "validation",
            "error.validation",
            false,
            None,
            Some(field.to_owned()),
        ),
        ObjectStoreSyncError::NoActiveLibrary => IpcErrorDto::new(
            "unavailable",
            "objectStoreSync.noActiveLibrary",
            false,
            None,
            None,
        ),
        ObjectStoreSyncError::NotConfigured => IpcErrorDto::new(
            "not_configured",
            "objectStoreSync.notConfigured",
            false,
            None,
            None,
        ),
        ObjectStoreSyncError::Disabled => {
            IpcErrorDto::new("disabled", "objectStoreSync.disabled", false, None, None)
        }
        ObjectStoreSyncError::Paused => {
            IpcErrorDto::new("paused", "objectStoreSync.paused", false, None, None)
        }
        ObjectStoreSyncError::AuthorizationRequired => IpcErrorDto::new(
            "permission",
            "objectStoreSync.authorizationRequired",
            false,
            None,
            None,
        ),
        ObjectStoreSyncError::PermissionLost => IpcErrorDto::new(
            "permission",
            "objectStoreSync.permissionLost",
            false,
            None,
            None,
        ),
        ObjectStoreSyncError::Offline => {
            IpcErrorDto::new("unavailable", "objectStoreSync.offline", true, None, None)
        }
        ObjectStoreSyncError::Conflict => {
            IpcErrorDto::new("conflict", "objectStoreSync.conflict", false, None, None)
        }
        ObjectStoreSyncError::DiskFull => {
            IpcErrorDto::new("storage", "objectStoreSync.diskFull", false, None, None)
        }
        ObjectStoreSyncError::Stale => IpcErrorDto::new(
            "conflict",
            "objectStoreSync.previewStale",
            false,
            None,
            None,
        ),
        ObjectStoreSyncError::NotFound => {
            IpcErrorDto::new("not_found", "objectStoreSync.notFound", false, None, None)
        }
        ObjectStoreSyncError::Backend {
            code,
            message_key,
            retryable,
        } => IpcErrorDto::new(code, message_key, retryable, None, None),
        ObjectStoreSyncError::Runtime(error) => runtime_ipc_error(&error),
    }
}

fn runtime_ipc_error(error: &ObjectStoreRuntimeError) -> IpcErrorDto {
    use super::error::FailureKind;
    let failure = error.failure();
    let (code, message_key, retryable) = match failure.kind {
        FailureKind::Network => ("unavailable", "objectStoreSync.offline", true),
        FailureKind::PermissionDenied => ("permission", "objectStoreSync.permissionLost", false),
        FailureKind::Conflict => ("conflict", "objectStoreSync.conflict", false),
        FailureKind::Incompatible => ("unsupported", "objectStoreSync.unsupported", false),
        FailureKind::AuthorizationRequired => {
            ("permission", "objectStoreSync.authorizationRequired", false)
        }
        FailureKind::Invalid => ("validation", "error.validation", false),
        FailureKind::Vault => ("storage", "error.storage", true),
        FailureKind::Local => ("storage", "objectStoreSync.runtimeUnavailable", true),
        FailureKind::Cancelled => ("cancelled", "error.cancelled", false),
        FailureKind::Protocol => ("unavailable", "objectStoreSync.runtimeUnavailable", true),
        FailureKind::Repair => ("conflict", "objectStoreSync.repair", false),
    };
    IpcErrorDto::new(code, message_key, retryable, None, None)
}

#[cfg(test)]
mod tests {
    use super::super::config::{ObjectStoreAddressing, ObjectStoreConfig, ObjectStoreEndpoint};
    use super::*;
    use crate::platform::sync_security::{MemorySecretStore, SecretHandle};
    use std::sync::Arc;

    #[test]
    fn unsupported_backend_reports_capabilities_false_and_explicit_error() {
        let config = ObjectStoreConfig::new(
            ObjectStoreEndpoint::new(
                "https://objects.example.test",
                "us-test-1",
                "echo-test",
                "libraries",
                ObjectStoreAddressing::Path,
            ),
            SecretHandle::new("sync-cred").expect("valid handle"),
            None,
        );
        let vault = ObjectStoreVault::new(Arc::new(MemorySecretStore::default()));
        let context = ObjectStoreSyncContext {
            root: LibraryRootId::new(),
            config: &config,
            vault: &vault,
        };

        let capabilities = UnsupportedBackend.capabilities();
        assert!(!capabilities.transport);
        assert!(!capabilities.preview);
        assert!(!capabilities.initial_scope);
        assert!(!capabilities.identity);
        assert!(!capabilities.playlist_conflicts);
        assert!(!capabilities.deletion_reviews);
        assert!(!capabilities.prior_writers);
        assert!(!capabilities.repair);
        assert!(!capabilities.inventory);
        assert!(!capabilities.cleanup);
        assert_eq!(
            capabilities.unsupported_reason.as_deref(),
            Some(UNSUPPORTED_REASON)
        );

        let error = UnsupportedBackend
            .execute(
                &context,
                ObjectStoreBackendCommand::Preview(ObjectStorePreviewRequest::default()),
            )
            .expect_err("unbound backend must not fabricate success");
        let dto = ipc_error(error);
        assert_eq!(dto.code, "unsupported");
        assert_eq!(dto.message_key, "objectStoreSync.unsupported");
        assert!(!dto.retryable);
        let json = serde_json::to_string(&dto).expect("serialize");
        assert!(!json.contains("objects.example.test"));
        assert!(!json.contains("sync-cred"));
    }

    #[test]
    fn ipc_error_maps_classified_errors_and_drops_raw_runtime_messages() {
        let cases = [
            (
                ObjectStoreSyncError::Invalid { field: "origin" },
                "validation",
                "error.validation",
                false,
            ),
            (
                ObjectStoreSyncError::NoActiveLibrary,
                "unavailable",
                "objectStoreSync.noActiveLibrary",
                false,
            ),
            (
                ObjectStoreSyncError::NotConfigured,
                "not_configured",
                "objectStoreSync.notConfigured",
                false,
            ),
            (
                ObjectStoreSyncError::Disabled,
                "disabled",
                "objectStoreSync.disabled",
                false,
            ),
            (
                ObjectStoreSyncError::Paused,
                "paused",
                "objectStoreSync.paused",
                false,
            ),
            (
                ObjectStoreSyncError::AuthorizationRequired,
                "permission",
                "objectStoreSync.authorizationRequired",
                false,
            ),
            (
                ObjectStoreSyncError::PermissionLost,
                "permission",
                "objectStoreSync.permissionLost",
                false,
            ),
            (
                ObjectStoreSyncError::Offline,
                "unavailable",
                "objectStoreSync.offline",
                true,
            ),
            (
                ObjectStoreSyncError::Conflict,
                "conflict",
                "objectStoreSync.conflict",
                false,
            ),
            (
                ObjectStoreSyncError::DiskFull,
                "storage",
                "objectStoreSync.diskFull",
                false,
            ),
            (
                ObjectStoreSyncError::Stale,
                "conflict",
                "objectStoreSync.previewStale",
                false,
            ),
            (
                ObjectStoreSyncError::NotFound,
                "not_found",
                "objectStoreSync.notFound",
                false,
            ),
        ];
        for (error, code, message_key, retryable) in cases {
            let dto = ipc_error(error);
            assert_eq!(dto.code, code);
            assert_eq!(dto.message_key, message_key);
            assert_eq!(dto.retryable, retryable);
        }

        let invalid = ipc_error(ObjectStoreSyncError::Invalid { field: "digest" });
        assert_eq!(invalid.field.as_deref(), Some("digest"));

        let raw = "raw transport failure with signed-url-secret-and-path-/tmp/private";
        let runtime = ipc_error(ObjectStoreSyncError::Runtime(
            ObjectStoreRuntimeError::Transport(raw.to_owned()),
        ));
        let json = serde_json::to_string(&runtime).expect("serialize");
        assert!(!json.contains("signed-url-secret"));
        assert!(!json.contains("/tmp/private"));
        assert_eq!(runtime.code, "storage");
        assert_eq!(runtime.message_key, "objectStoreSync.runtimeUnavailable");
        assert!(runtime.retryable);
    }
}
