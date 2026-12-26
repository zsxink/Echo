//! Repair failure and status string mapping shared by inspection/confirmation.

use crate::ipc::object_store_sync::{ObjectStoreRepairFailureDto, ObjectStoreRepairReasonDto};
use echo_core::application::object_store::join::LocalOriginalState;
use echo_core::application::object_store::maintenance::{
    ReferenceState, RemoteObjectState, RepairAction, RepairFailure, RepairPause, RepairPending,
    RepairReason, RepairStatus, RepairStop, SourceState,
};

pub(super) fn repair_failure_dto(failure: &RepairFailure) -> ObjectStoreRepairFailureDto {
    ObjectStoreRepairFailureDto {
        library_id: failure.library_id.to_string(),
        generation: failure.generation,
        root_version: failure.root_version,
        digest: failure.digest.to_string(),
        byte_len: failure.byte_len,
        physical_key: failure.physical_key.clone(),
        reason: match failure.reason {
            RepairReason::Missing => ObjectStoreRepairReasonDto::Missing,
            RepairReason::Corrupt => ObjectStoreRepairReasonDto::Corrupt,
        },
    }
}

pub(super) const fn reference_state_string(state: ReferenceState) -> &'static str {
    match state {
        ReferenceState::Referenced => "referenced",
        ReferenceState::Revoked => "revoked",
        ReferenceState::NotIndexed => "not_indexed",
    }
}

pub(super) const fn remote_state_string(state: RemoteObjectState) -> &'static str {
    match state {
        RemoteObjectState::Present => "present",
        RemoteObjectState::Missing => "missing",
        RemoteObjectState::Corrupt => "corrupt",
        RemoteObjectState::Denied => "denied",
        RemoteObjectState::Unavailable => "unavailable",
        RemoteObjectState::Unknown => "unknown",
    }
}

pub(super) const fn source_state_string(state: SourceState) -> &'static str {
    match state {
        SourceState::Present => "available",
        SourceState::Missing => "missing",
        SourceState::Mismatch => "mismatch",
        SourceState::Unavailable => "unavailable",
    }
}

pub(super) const fn join_local_state_string(state: LocalOriginalState) -> &'static str {
    match state {
        LocalOriginalState::Present => "available",
        LocalOriginalState::Missing => "missing",
        LocalOriginalState::Corrupt => "corrupt",
        LocalOriginalState::Uncertain => "uncertain",
    }
}

pub(super) const fn repair_action_string(action: RepairAction) -> &'static str {
    match action {
        RepairAction::ReuseExisting => "reuse_existing",
        RepairAction::Repair => "create_and_publish",
        RepairAction::Pending(RepairPending::NoTrustedSource) => "pending_no_trusted_source",
        RepairAction::Pending(RepairPending::SourceMismatch) => "pending_source_mismatch",
        RepairAction::Pending(RepairPending::SourceUnavailable) => "pending_source_unavailable",
        RepairAction::Pending(RepairPending::RemoteUnavailable) => "pending_remote_unavailable",
        RepairAction::Pending(RepairPending::RemoteUnknown) => "pending_remote_unknown",
        RepairAction::Pending(RepairPending::PermissionDenied) => "pending_permission_denied",
        RepairAction::Pending(RepairPending::VersionUnknown) => "pending_version_unknown",
        RepairAction::Stop(RepairStop::ReferenceRevoked) => "stop_reference_revoked",
        RepairAction::Stop(RepairStop::NotIndexed) => "stop_not_indexed",
        RepairAction::Stop(RepairStop::MaintenanceActive) => "stop_maintenance_active",
        RepairAction::Stop(RepairStop::GenerationChanged) => "stop_generation_changed",
    }
}

pub(super) const fn repair_status_string(status: RepairStatus) -> &'static str {
    match status {
        RepairStatus::ReusedExisting => "reused_existing",
        RepairStatus::Repaired { .. } => "repaired",
        RepairStatus::Pending(RepairPending::NoTrustedSource) => "pending_no_trusted_source",
        RepairStatus::Pending(RepairPending::SourceMismatch) => "pending_source_mismatch",
        RepairStatus::Pending(RepairPending::SourceUnavailable) => "pending_source_unavailable",
        RepairStatus::Pending(RepairPending::RemoteUnavailable) => "pending_remote_unavailable",
        RepairStatus::Pending(RepairPending::RemoteUnknown) => "pending_remote_unknown",
        RepairStatus::Pending(RepairPending::PermissionDenied) => "pending_permission_denied",
        RepairStatus::Pending(RepairPending::VersionUnknown) => "pending_version_unknown",
        RepairStatus::Stopped(RepairStop::ReferenceRevoked) => "stopped_reference_revoked",
        RepairStatus::Stopped(RepairStop::NotIndexed) => "stopped_not_indexed",
        RepairStatus::Stopped(RepairStop::MaintenanceActive) => "stopped_maintenance_active",
        RepairStatus::Stopped(RepairStop::GenerationChanged) => "stopped_generation_changed",
        RepairStatus::Paused(RepairPause::PermissionDenied) => "paused_permission_denied",
        RepairStatus::Paused(RepairPause::LostMaintenance) => "paused_lost_maintenance",
        RepairStatus::Paused(RepairPause::RootChanged) => "paused_root_changed",
        RepairStatus::Paused(RepairPause::Unconfirmed) => "paused_unconfirmed",
        RepairStatus::Paused(RepairPause::CreateUncertain) => "paused_create_uncertain",
        RepairStatus::Paused(RepairPause::RemoteUnavailable) => "paused_remote_unavailable",
        RepairStatus::Paused(RepairPause::SourceChanged) => "paused_source_changed",
    }
}
