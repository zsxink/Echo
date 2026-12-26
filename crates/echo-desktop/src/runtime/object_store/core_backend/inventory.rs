//! Remote inventory preview and confirmed cleanup over maintenance credentials.

use super::super::backend::{ObjectStoreSyncContext, ObjectStoreSyncError};
use super::errors::{map_join_error, map_maintenance_error};
use super::initial::mode_string;
use super::support::{completed, conflict_action, insert_capped, require_maintenance};
use super::{CoreBackend, StoredInventory};
use crate::ipc::object_store_sync::{
    ObjectStoreActionOutcomeDto, ObjectStoreActionOutcomeKind, ObjectStoreClaimsUsageDto,
    ObjectStoreCleanupCandidateDto, ObjectStoreCleanupReportDto, ObjectStoreCleanupRequest,
    ObjectStoreCleanupSelectionDto, ObjectStoreFailureDto, ObjectStoreFailureKindDto,
    ObjectStoreInventoryDto, ObjectStoreInventoryRootDto, ObjectStoreIssuedDeleteDto,
    ObjectStoreLocalUsageDto, ObjectStoreMultipartUsageDto, ObjectStoreOrphanDto,
    ObjectStorePhysicalUsageDto, ObjectStoreRemoteInventoryDto, ObjectStoreSpaceAmountDto,
    ObjectStoreSpaceCostsDto, ObjectStoreUnknownObjectDto, ObjectStoreVersionUsageDto,
};
use echo_core::application::object_store::join::active_scope as read_active_scope;
use echo_core::application::object_store::maintenance::{
    Cleanup, CleanupOptions, CleanupSelection, DeleteResult, PreflightFailure, SpacePreview,
    StopReason, StoreFailure,
};
use echo_core::domain::object_store::journal::Scope;
use echo_core::domain::object_store::MaintenancePurpose;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

impl CoreBackend {
    pub(super) fn inventory(
        &self,
        context: &ObjectStoreSyncContext<'_>,
    ) -> Result<ObjectStoreInventoryDto, ObjectStoreSyncError> {
        let root = context.root;
        let replay = self.replay(root)?;
        let local = self.local_library(root)?;
        let active = read_active_scope(&replay).map_err(map_join_error)?;
        let scope = active.unwrap_or(Scope {
            local,
            shared: Uuid::nil(),
            generation: 0,
            writer: Uuid::nil(),
        });
        let round = self.round_context(root, local, scope);
        let session = self.connect_maintenance_read(context, &round)?;
        let maintenance = require_maintenance(&session)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        let options = CleanupOptions::new(now);
        let cleanup = Cleanup {
            version: session.version.as_ref(),
            store: maintenance,
            options: &options,
        };
        let preview = cleanup.preview().map_err(map_maintenance_error)?;
        let preview_id = Uuid::new_v4().to_string();
        let dto = inventory_dto(&preview_id, &preview);
        insert_capped(
            &mut self.lock().inventories,
            preview_id,
            StoredInventory {
                root,
                epoch: self.runtime.inner.current_epoch(),
                preview,
                options,
            },
        );
        Ok(dto)
    }

    pub(super) fn inventory_cleanup(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        request: ObjectStoreCleanupRequest,
    ) -> Result<ObjectStoreCleanupReportDto, ObjectStoreSyncError> {
        let Some(stored) = self.lock().inventories.remove(&request.preview_id) else {
            return Err(ObjectStoreSyncError::Stale);
        };
        let root = context.root;
        if stored.root != root || stored.epoch != self.runtime.inner.current_epoch() {
            return Err(ObjectStoreSyncError::Stale);
        }
        if !request.confirm {
            insert_capped(&mut self.lock().inventories, request.preview_id, stored);
            return Err(ObjectStoreSyncError::Invalid { field: "confirm" });
        }
        let selection = match request.selection {
            ObjectStoreCleanupSelectionDto::AllReclaimable => CleanupSelection::AllReclaimable,
            ObjectStoreCleanupSelectionDto::Keys { keys } => {
                CleanupSelection::Keys(keys.into_iter().collect())
            }
        };
        let (scope, _replay) = self.binding(root)?;
        let round = self.round_context(root, scope.local, scope);
        let session = self.connect_maintenance_write(context, &round)?;
        let maintenance = require_maintenance(&session)?;
        let cleanup = Cleanup {
            version: session.version.as_ref(),
            store: maintenance,
            options: &stored.options,
        };
        let report = cleanup
            .confirm(&stored.preview, &selection)
            .map_err(map_maintenance_error)?;
        let permission_lost = report.stop == StopReason::Denied;
        let (outcome, message_key) =
            if report.stop == StopReason::Completed && !report.recovery_required {
                (
                    completed("objectStoreSync.inventory.cleaned"),
                    "objectStoreSync.inventory.cleaned",
                )
            } else if permission_lost {
                (
                    ObjectStoreActionOutcomeDto::new(
                        ObjectStoreActionOutcomeKind::PermissionLost,
                        "objectStoreSync.permissionLost",
                        false,
                    ),
                    "objectStoreSync.permissionLost",
                )
            } else {
                (
                    conflict_action("objectStoreSync.conflict"),
                    "objectStoreSync.conflict",
                )
            };
        Ok(ObjectStoreCleanupReportDto {
            outcome,
            task_id: Some(report.task_id.to_string()),
            issued: report
                .issued
                .iter()
                .map(|issued| ObjectStoreIssuedDeleteDto {
                    key: issued.key.clone(),
                    result: delete_result_string(issued.result).to_owned(),
                })
                .collect(),
            pending: report.pending.iter().map(|item| item.key.clone()).collect(),
            remaining: report
                .remaining
                .iter()
                .map(|item| item.key.clone())
                .collect(),
            stop: (report.stop != StopReason::Completed)
                .then(|| stop_reason_string(report.stop).to_owned()),
            released: report.released,
            recovery_required: report.recovery_required,
            root_changed: report.root_changed,
            generation_changed: report.generation_changed,
            message_key: message_key.into(),
        })
    }
}

const fn space_amount(
    value: echo_core::application::object_store::maintenance::SpaceAmount,
) -> ObjectStoreSpaceAmountDto {
    ObjectStoreSpaceAmountDto {
        objects: value.objects,
        bytes: value.bytes,
    }
}

const fn local_usage_dto(
    value: echo_core::application::object_store::maintenance::LocalUsage,
) -> ObjectStoreLocalUsageDto {
    ObjectStoreLocalUsageDto {
        effective: space_amount(value.effective),
        protected: space_amount(value.protected),
        reclaimable: space_amount(value.reclaimable),
        unknown: space_amount(value.unknown),
        trash: space_amount(value.trash),
        pending_conflicts: value.pending_conflicts,
        complete: value.complete,
    }
}

const fn orphan_kind_string(
    kind: echo_core::application::object_store::maintenance::OrphanKind,
) -> &'static str {
    use echo_core::application::object_store::maintenance::OrphanKind;
    match kind {
        OrphanKind::HistoricalPage => "historical_page",
        OrphanKind::OldOriginal => "old_original",
        OrphanKind::Claim => "claim",
        OrphanKind::Probe => "probe",
    }
}

const fn space_category_string(
    category: echo_core::application::object_store::maintenance::SpaceCategory,
) -> &'static str {
    use echo_core::application::object_store::maintenance::SpaceCategory;
    match category {
        SpaceCategory::Effective => "effective",
        SpaceCategory::Protected => "protected",
        SpaceCategory::Reclaimable => "reclaimable",
        SpaceCategory::Unknown => "unknown",
    }
}

const fn protection_reason_string(
    reason: echo_core::application::object_store::maintenance::ProtectionReason,
) -> &'static str {
    use echo_core::application::object_store::maintenance::ProtectionReason;
    match reason {
        ProtectionReason::GracePeriod => "grace_period",
        ProtectionReason::UnknownAge => "unknown_age",
        ProtectionReason::Claim => "claim",
        ProtectionReason::ActiveUpload => "active_upload",
        ProtectionReason::PendingOrConflict => "pending_or_conflict",
    }
}

const fn versioning_state_string(
    state: echo_core::application::object_store::maintenance::VersioningState,
) -> &'static str {
    use echo_core::application::object_store::maintenance::VersioningState;
    match state {
        VersioningState::Unknown => "unknown",
        VersioningState::Disabled => "disabled",
        VersioningState::Enabled => "enabled",
        VersioningState::Suspended => "suspended",
    }
}

fn store_failure_dto(failure: StoreFailure) -> ObjectStoreFailureDto {
    let (kind, message_key) = match failure {
        StoreFailure::Denied => (
            ObjectStoreFailureKindDto::PermissionDenied,
            "objectStoreSync.failure.permissionDenied",
        ),
        StoreFailure::Unavailable => (
            ObjectStoreFailureKindDto::Network,
            "objectStoreSync.failure.network",
        ),
        StoreFailure::Missing | StoreFailure::Changed => (
            ObjectStoreFailureKindDto::Conflict,
            "objectStoreSync.failure.conflict",
        ),
        StoreFailure::Unknown => (
            ObjectStoreFailureKindDto::Protocol,
            "objectStoreSync.failure.protocol",
        ),
        StoreFailure::Incompatible => (
            ObjectStoreFailureKindDto::Incompatible,
            "objectStoreSync.failure.incompatible",
        ),
        StoreFailure::Cancelled => (
            ObjectStoreFailureKindDto::Cancelled,
            "objectStoreSync.failure.cancelled",
        ),
        StoreFailure::Invalid => (
            ObjectStoreFailureKindDto::Invalid,
            "objectStoreSync.failure.invalid",
        ),
    };
    ObjectStoreFailureDto {
        kind,
        message_key: message_key.into(),
    }
}

fn preflight_failure_dto(failure: &PreflightFailure) -> ObjectStoreFailureDto {
    match failure {
        PreflightFailure::ProtectionIncomplete => ObjectStoreFailureDto {
            kind: ObjectStoreFailureKindDto::Conflict,
            message_key: "objectStoreSync.failure.conflict".into(),
        },
        PreflightFailure::MissingObject { .. }
        | PreflightFailure::LengthMismatch { .. }
        | PreflightFailure::InvalidObject { .. }
        | PreflightFailure::EnumerationIncomplete { .. }
        | PreflightFailure::Protocol(_) => ObjectStoreFailureDto {
            kind: ObjectStoreFailureKindDto::Protocol,
            message_key: "objectStoreSync.failure.protocol".into(),
        },
        PreflightFailure::Store { error, .. } => store_failure_dto(*error),
    }
}

const fn delete_result_string(result: DeleteResult) -> &'static str {
    match result {
        DeleteResult::Deleted => "deleted",
        DeleteResult::Denied => "denied",
        DeleteResult::Changed => "changed",
        DeleteResult::Missing => "missing",
        DeleteResult::Unsupported => "unsupported",
        DeleteResult::Unknown => "unknown",
    }
}

const fn stop_reason_string(stop: StopReason) -> &'static str {
    match stop {
        StopReason::Completed => "completed",
        StopReason::RootChanged => "root_changed",
        StopReason::GenerationChanged => "generation_changed",
        StopReason::ProtectionChanged => "protection_changed",
        StopReason::Denied => "denied",
        StopReason::Changed => "changed",
        StopReason::Missing => "missing",
        StopReason::Unsupported => "unsupported",
        StopReason::Unknown => "unknown",
        StopReason::ExitFailed => "exit_failed",
    }
}

fn inventory_dto(preview_id: &str, preview: &SpacePreview) -> ObjectStoreInventoryDto {
    let root = ObjectStoreInventoryRootDto {
        library_id: preview.root.library_id.to_string(),
        generation: preview.root.generation,
        version: preview.root.version,
        publish_id: preview.root.publish_id.to_string(),
        resource_space_id: preview.root.resource_space_id.to_string(),
        mode: mode_string(preview.root.mode).to_owned(),
        maintenance_task_id: preview.root.maintenance.map(|m| m.task_id.to_string()),
        maintenance_purpose: preview.root.maintenance.map(|m| {
            match m.purpose {
                MaintenancePurpose::Repair => "repair",
                MaintenancePurpose::Cleanup => "cleanup",
            }
            .to_owned()
        }),
    };
    let remote = ObjectStoreRemoteInventoryDto {
        effective: space_amount(preview.effective),
        protected: space_amount(preview.protected),
        reclaimable: space_amount(preview.reclaimable),
        unknown: space_amount(preview.unknown),
        orphans: preview
            .orphans
            .iter()
            .map(|orphan| ObjectStoreOrphanDto {
                key: orphan.key.clone(),
                kind: orphan_kind_string(orphan.kind).into(),
                bytes: orphan.bytes,
                category: space_category_string(orphan.category).into(),
                protection: orphan
                    .protection
                    .map(|reason| protection_reason_string(reason).into()),
            })
            .collect(),
        candidates: preview
            .candidates
            .iter()
            .map(|candidate| ObjectStoreCleanupCandidateDto {
                key: candidate.key.clone(),
                kind: orphan_kind_string(candidate.kind).into(),
                byte_len: candidate.byte_len,
                modified_epoch_secs: candidate.modified_epoch_secs,
            })
            .collect(),
        unknown_keys: preview
            .unknown_keys
            .iter()
            .map(|unknown| ObjectStoreUnknownObjectDto {
                key: unknown.key.clone(),
                bytes: unknown.bytes,
            })
            .collect(),
        costs: ObjectStoreSpaceCostsDto {
            incomplete_multipart: ObjectStoreMultipartUsageDto {
                uploads: preview.costs.incomplete_multipart.uploads,
                bytes: preview.costs.incomplete_multipart.bytes,
            },
            claims: ObjectStoreClaimsUsageDto {
                held: preview.costs.claims.held,
                complete: preview.costs.claims.complete,
                abandoned: preview.costs.claims.abandoned,
                bytes: preview.costs.claims.bytes,
            },
            historical_pages: space_amount(preview.costs.historical_pages),
            old_originals: space_amount(preview.costs.old_originals),
            probes: space_amount(preview.costs.probes),
            bucket_versions: ObjectStoreVersionUsageDto {
                state: versioning_state_string(preview.costs.bucket_versions.state).into(),
                entries: preview.costs.bucket_versions.entries.map(space_amount),
                history: preview.costs.bucket_versions.history.map(space_amount),
            },
        },
        physical: ObjectStorePhysicalUsageDto {
            visible_logical_bytes: preview.physical.visible_logical_bytes,
            historical_version_bytes: preview.physical.historical_version_bytes,
            incomplete_multipart_bytes: preview.physical.incomplete_multipart_bytes,
            total_physical_bytes: preview.physical.total_physical_bytes,
            versioning: versioning_state_string(preview.physical.versioning).into(),
        },
    };
    let cleanup_available = preview.complete;
    ObjectStoreInventoryDto {
        preview_id: preview_id.to_owned(),
        complete: preview.complete,
        failure: preview.failure.as_ref().map(preflight_failure_dto),
        root,
        local: preview.local.map(local_usage_dto),
        remote,
        limitations: preview.limitations.clone(),
        cleanup_available,
        unsupported_reason: (!cleanup_available)
            .then(|| "objectStoreSync.inventory.incomplete".to_owned()),
        message_key: if cleanup_available {
            "objectStoreSync.inventory.ready"
        } else {
            "objectStoreSync.inventory.incomplete"
        }
        .into(),
    }
}
