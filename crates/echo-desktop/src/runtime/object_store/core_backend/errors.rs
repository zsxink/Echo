//! Core/runtime/store error translation at the desktop backend boundary.

use super::super::backend::ObjectStoreSyncError;
use super::super::error::ObjectStoreRuntimeError;
use echo_core::application::object_store::incremental::Error as IncrementalError;
use echo_core::application::object_store::join::JoinError;
use echo_core::application::object_store::maintenance::{MaintenanceError, RepairError};
use echo_core::application::object_store::publication::PublishError;
use echo_core::application::object_store::receive;
use echo_core::application::ports::object_store::StoreError;
use echo_core::domain::object_store::ProtocolError;
use echo_core::error::Error as CoreError;

pub(super) const fn backend_unavailable() -> ObjectStoreSyncError {
    ObjectStoreSyncError::Backend {
        code: "unavailable",
        message_key: "objectStoreSync.runtimeUnavailable",
        retryable: true,
    }
}

pub(super) const fn unbound_error() -> ObjectStoreSyncError {
    ObjectStoreSyncError::Runtime(ObjectStoreRuntimeError::Unbound)
}

const fn protocol_error() -> ObjectStoreSyncError {
    ObjectStoreSyncError::Backend {
        code: "unavailable",
        message_key: "objectStoreSync.runtimeUnavailable",
        retryable: false,
    }
}

pub(super) fn map_runtime_error(error: ObjectStoreRuntimeError) -> ObjectStoreSyncError {
    match error {
        ObjectStoreRuntimeError::Credential(_) => ObjectStoreSyncError::AuthorizationRequired,
        ObjectStoreRuntimeError::AuthorizationRequired | ObjectStoreRuntimeError::Unbound => {
            ObjectStoreSyncError::AuthorizationRequired
        }
        ObjectStoreRuntimeError::Config(_) => ObjectStoreSyncError::Invalid { field: "config" },
        ObjectStoreRuntimeError::Vault(_) => ObjectStoreSyncError::Backend {
            code: "storage",
            message_key: "objectStoreSync.runtimeUnavailable",
            retryable: true,
        },
        ObjectStoreRuntimeError::Transport(_) => ObjectStoreSyncError::Offline,
        ObjectStoreRuntimeError::Library(_) => ObjectStoreSyncError::Backend {
            code: "unavailable",
            message_key: "objectStoreSync.runtimeUnavailable",
            retryable: true,
        },
        ObjectStoreRuntimeError::Cancelled => {
            ObjectStoreSyncError::Runtime(ObjectStoreRuntimeError::Cancelled)
        }
        ObjectStoreRuntimeError::Store(error) => map_store_error(error),
        ObjectStoreRuntimeError::Core(error) => map_core_error(error),
    }
}

pub(super) const fn map_store_error(error: StoreError) -> ObjectStoreSyncError {
    match error {
        StoreError::Missing => ObjectStoreSyncError::NotFound,
        StoreError::Changed => ObjectStoreSyncError::Conflict,
        StoreError::Denied => ObjectStoreSyncError::PermissionLost,
        StoreError::Unavailable | StoreError::Unknown => ObjectStoreSyncError::Offline,
        StoreError::Incompatible => ObjectStoreSyncError::Unsupported,
        StoreError::Cancelled => ObjectStoreSyncError::Runtime(ObjectStoreRuntimeError::Cancelled),
        StoreError::Invalid => ObjectStoreSyncError::Invalid {
            field: "objectStore",
        },
        StoreError::Protocol(_) => protocol_error(),
    }
}

pub(super) const fn map_protocol_error(_error: ProtocolError) -> ObjectStoreSyncError {
    protocol_error()
}

#[allow(clippy::needless_pass_by_value)] // Error conversion consumes the caller's error at the boundary.
pub(super) fn map_core_error(error: CoreError) -> ObjectStoreSyncError {
    match error.code() {
        "permission" => ObjectStoreSyncError::PermissionLost,
        "conflict"
        | "snapshot_required"
        | "invariant_violation"
        | "unsupported_media"
        | "corrupt_media" => ObjectStoreSyncError::Conflict,
        "cancelled" => ObjectStoreSyncError::Runtime(ObjectStoreRuntimeError::Cancelled),
        "validation" => ObjectStoreSyncError::Backend {
            code: "validation",
            message_key: "error.validation",
            retryable: false,
        },
        _ => backend_unavailable(),
    }
}

fn map_receive_error(error: receive::Error) -> ObjectStoreSyncError {
    match error {
        receive::Error::Local(error) => map_core_error(error),
        receive::Error::Store(error) => map_store_error(error),
        receive::Error::Full => ObjectStoreSyncError::DiskFull,
    }
}

pub(super) fn map_join_error(error: JoinError) -> ObjectStoreSyncError {
    match error {
        JoinError::Stale(_) => ObjectStoreSyncError::Stale,
        JoinError::InsufficientSpace { .. } => ObjectStoreSyncError::DiskFull,
        JoinError::NotInitialOwner => ObjectStoreSyncError::AuthorizationRequired,
        JoinError::SourceUnavailable(_) | JoinError::SourceChanged(_) => {
            ObjectStoreSyncError::Offline
        }
        JoinError::Store(error) => map_store_error(error),
        JoinError::Protocol(error) => map_protocol_error(error),
        JoinError::Receive(error) => map_receive_error(error),
        JoinError::Core(error) => map_core_error(error),
        JoinError::ReviewRequired
        | JoinError::InitialIncomplete
        | JoinError::UnconfirmedBatch
        | JoinError::Invalid(_) => ObjectStoreSyncError::Conflict,
    }
}

#[allow(clippy::needless_pass_by_value)] // Error conversion consumes the caller's error at the boundary.
fn map_publish_error(error: PublishError) -> ObjectStoreSyncError {
    match error {
        PublishError::Protocol(error) => map_protocol_error(error),
        PublishError::Store(error) => map_store_error(error),
        PublishError::Persist(_) => ObjectStoreSyncError::Backend {
            code: "storage",
            message_key: "objectStoreSync.runtimeUnavailable",
            retryable: true,
        },
        PublishError::Conflict(_) => ObjectStoreSyncError::Conflict,
    }
}

pub(super) fn map_incremental_error(error: IncrementalError) -> ObjectStoreSyncError {
    match error {
        IncrementalError::Local(error) => map_core_error(error),
        IncrementalError::Store(error) => map_store_error(error),
        IncrementalError::Protocol(error) => map_protocol_error(error),
        IncrementalError::Publish(error) => map_publish_error(error),
        IncrementalError::Review(_)
        | IncrementalError::Pending
        | IncrementalError::DeletionChanged(_) => ObjectStoreSyncError::Conflict,
        IncrementalError::ArtistRepair { .. } => ObjectStoreSyncError::Backend {
            code: "conflict",
            message_key: "objectStoreSync.repair",
            retryable: false,
        },
    }
}

#[allow(clippy::needless_pass_by_value)] // Error conversion consumes the caller's error at the boundary.
pub(super) fn map_maintenance_error(error: MaintenanceError) -> ObjectStoreSyncError {
    match error {
        MaintenanceError::Store(error) => map_store_error(error),
        MaintenanceError::Protocol(error) => map_protocol_error(error),
        MaintenanceError::Preflight { .. } => ObjectStoreSyncError::Backend {
            code: "conflict",
            message_key: "objectStoreSync.inventory.incomplete",
            retryable: false,
        },
        MaintenanceError::RecoveryRequired => ObjectStoreSyncError::Conflict,
        MaintenanceError::StaleRoot
        | MaintenanceError::GenerationChanged
        | MaintenanceError::StaleSelection => ObjectStoreSyncError::Stale,
        MaintenanceError::MissingRoot => ObjectStoreSyncError::NotFound,
        MaintenanceError::Invalid { .. } => ObjectStoreSyncError::Invalid { field: "cleanup" },
    }
}

#[allow(clippy::needless_pass_by_value)] // Error conversion consumes the caller's error at the boundary.
pub(super) fn map_repair_error(error: RepairError) -> ObjectStoreSyncError {
    match error {
        RepairError::Store(error) => map_store_error(error),
        RepairError::Protocol(error) => map_protocol_error(error),
        RepairError::Invalid { .. } => ObjectStoreSyncError::Invalid { field: "repair" },
        RepairError::NotNormal | RepairError::MaintenanceActive => ObjectStoreSyncError::Conflict,
        RepairError::GenerationChanged | RepairError::StaleRoot => ObjectStoreSyncError::Stale,
        RepairError::MissingRoot => ObjectStoreSyncError::NotFound,
    }
}

pub(super) fn incremental_error_to_local(error: IncrementalError) -> CoreError {
    match error {
        IncrementalError::Local(error) => error,
        IncrementalError::Store(error) => match error {
            StoreError::Missing => CoreError::conflict("object-store record is missing"),
            StoreError::Changed => CoreError::conflict("object-store root changed"),
            StoreError::Denied => CoreError::conflict("object-store access was denied"),
            StoreError::Unavailable | StoreError::Unknown => {
                CoreError::unavailable("object store", "restore deleted records")
            }
            StoreError::Cancelled => CoreError::Cancelled,
            StoreError::Incompatible | StoreError::Invalid | StoreError::Protocol(_) => {
                CoreError::conflict("object-store state is not restorable")
            }
        },
        IncrementalError::Protocol(_) => CoreError::conflict("object-store record is invalid"),
        IncrementalError::Publish(_) => CoreError::conflict("object-store publish failed"),
        IncrementalError::Review(_)
        | IncrementalError::DeletionChanged(_)
        | IncrementalError::Pending => CoreError::conflict("object-store review is required"),
        IncrementalError::ArtistRepair { .. } => {
            CoreError::conflict("object-store artist cover requires repair")
        }
    }
}
