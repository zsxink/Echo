//! Redacted presentation mapping from runtime status to typed IPC DTOs.
//!
//! This module never formats credentials, signed URLs or absolute paths. It
//! maps only lifecycle counts, endpoint metadata and static localization keys.

use super::config::ObjectStoreConfig;
use super::error::FailureKind;
use super::status::{ObjectStorePhase, ObjectStoreStatus, RoundOutcome};
use super::vault::ObjectStoreVault;
use crate::ipc::object_store_sync::{
    ObjectStoreCapabilitiesDto, ObjectStoreCompleteDto, ObjectStoreConfigSummaryDto,
    ObjectStoreConflictDto, ObjectStoreConflictKindDto, ObjectStoreFailureDto,
    ObjectStoreFailureKindDto, ObjectStorePendingDto, ObjectStorePhaseDto, ObjectStoreSavedDto,
    ObjectStoreSyncState, ObjectStoreSyncStatusDto, ObjectStoreTransferringDto,
    ObjectStoreWaitReasonDto, ObjectStoreWaitingDto,
};

/// Non-secret endpoint summary plus whether each opaque credential exists.
#[must_use]
pub fn config_summary(
    config: &ObjectStoreConfig,
    vault: &ObjectStoreVault,
) -> ObjectStoreConfigSummaryDto {
    let has_sync_credential = vault.has_secret(&config.sync_credential).unwrap_or(false);
    let has_maintenance_credential = config
        .maintenance_credential
        .as_ref()
        .is_some_and(|handle| vault.has_secret(handle).unwrap_or(false));
    ObjectStoreConfigSummaryDto {
        origin: config.endpoint.origin.clone(),
        region: config.endpoint.region.clone(),
        bucket: config.endpoint.bucket.clone(),
        prefix: config.endpoint.prefix.clone(),
        addressing: match config.endpoint.addressing {
            super::config::ObjectStoreAddressing::Path => {
                crate::ipc::object_store_sync::ObjectStoreAddressingDto::Path
            }
            super::config::ObjectStoreAddressing::VirtualHosted => {
                crate::ipc::object_store_sync::ObjectStoreAddressingDto::VirtualHosted
            }
        },
        has_sync_credential,
        has_maintenance_credential,
    }
}

/// Map one redacted runtime status into the UI contract.
#[must_use]
#[allow(clippy::too_many_lines)] // One exhaustive status projection; splitting would hide field relationships.
pub fn map_status(
    status: &ObjectStoreStatus,
    config: Option<ObjectStoreConfigSummaryDto>,
    capabilities: ObjectStoreCapabilitiesDto,
) -> ObjectStoreSyncStatusDto {
    let pending_operations = status.pending_operations;
    let pending_candidates = status.pending_candidates;
    let pending_incoming = status.pending_incoming;
    let waiting_uploads = pending_candidates;
    let maintenance = matches!(
        status.last_round.as_ref().map(|round| &round.outcome),
        Some(RoundOutcome::Maintenance)
    );
    let waiting = map_waiting(status, waiting_uploads, maintenance);
    let conflict = map_conflict(status, maintenance);
    let complete = ObjectStoreCompleteDto {
        version: status.complete_version,
        observed_version: status.observed_version,
        offline_complete: status.offline_complete,
    };
    let sync_state = map_sync_state(status, waiting_uploads, &waiting, &conflict, &complete);
    ObjectStoreSyncStatusDto {
        configured: status.configured,
        enabled: status.enabled,
        paused: status.paused,
        phase: map_phase(status.phase),
        sync_state,
        active_round: status.active_round,
        saved: ObjectStoreSavedDto {
            plays: status.saved_plays,
            operations: pending_operations.saturating_add(pending_candidates),
        },
        transferring: ObjectStoreTransferringDto {
            active: status.active_round.is_some() || status.phase == ObjectStorePhase::Running,
            round_id: status.active_round,
            pending_operations,
            pending_candidates,
            pending_incoming,
        },
        pending: ObjectStorePendingDto {
            operations: pending_operations,
            candidates: pending_candidates,
            incoming: pending_incoming,
            frozen_batch: status.frozen_batch,
            confirmed_batch: status.confirmed_batch,
            waiting_uploads,
            conflicts: usize::from(conflict.active),
        },
        complete,
        waiting,
        conflict,
        config,
        last_failure: status
            .last_failure
            .as_ref()
            .map(|failure| ObjectStoreFailureDto {
                kind: map_failure_kind(failure.kind),
                message_key: failure_message_key(failure.kind).to_owned(),
            }),
        credential_required: status.credential_required,
        capabilities,
    }
}

fn map_sync_state(
    status: &ObjectStoreStatus,
    waiting_uploads: usize,
    waiting: &ObjectStoreWaitingDto,
    conflict: &ObjectStoreConflictDto,
    complete: &ObjectStoreCompleteDto,
) -> ObjectStoreSyncState {
    match status.phase {
        ObjectStorePhase::Unconfigured => ObjectStoreSyncState::Unconfigured,
        ObjectStorePhase::Disabled => ObjectStoreSyncState::Disabled,
        ObjectStorePhase::Paused => ObjectStoreSyncState::Paused,
        ObjectStorePhase::Unbound => ObjectStoreSyncState::Unbound,
        ObjectStorePhase::AuthorizationRequired => ObjectStoreSyncState::AuthorizationRequired,
        ObjectStorePhase::Conflict => ObjectStoreSyncState::Conflict,
        ObjectStorePhase::Error => {
            if matches!(
                status.last_failure.as_ref().map(|failure| failure.kind),
                Some(FailureKind::Network)
            ) {
                ObjectStoreSyncState::Offline
            } else {
                ObjectStoreSyncState::Error
            }
        }
        ObjectStorePhase::Running => ObjectStoreSyncState::Transferring,
        ObjectStorePhase::Pending => {
            if waiting_uploads > 0 {
                ObjectStoreSyncState::Waiting
            } else {
                ObjectStoreSyncState::Pending
            }
        }
        ObjectStorePhase::ShuttingDown => ObjectStoreSyncState::Idle,
        ObjectStorePhase::Idle => {
            if complete.offline_complete {
                ObjectStoreSyncState::Complete
            } else if conflict.active {
                ObjectStoreSyncState::Conflict
            } else if waiting.reason.is_some() && waiting_uploads > 0 {
                ObjectStoreSyncState::Waiting
            } else if complete.version.is_some()
                && complete.observed_version == complete.version
                && status.pending_operations == 0
                && status.pending_candidates == 0
                && status.pending_incoming == 0
                && !status.frozen_batch
            {
                ObjectStoreSyncState::Complete
            } else if status.saved_plays > 0
                || status.pending_operations > 0
                || status.pending_candidates > 0
                || status.pending_incoming > 0
            {
                ObjectStoreSyncState::Saved
            } else {
                ObjectStoreSyncState::Idle
            }
        }
    }
}

fn map_waiting(
    status: &ObjectStoreStatus,
    waiting_uploads: usize,
    maintenance: bool,
) -> ObjectStoreWaitingDto {
    let reason =
        if status.credential_required || status.phase == ObjectStorePhase::AuthorizationRequired {
            Some(ObjectStoreWaitReasonDto::AuthorizationRequired)
        } else if status.phase == ObjectStorePhase::Conflict {
            Some(if maintenance {
                ObjectStoreWaitReasonDto::Maintenance
            } else {
                ObjectStoreWaitReasonDto::Conflict
            })
        } else if let Some(failure) = &status.last_failure {
            match failure.kind {
                FailureKind::Network => Some(ObjectStoreWaitReasonDto::NetworkOffline),
                FailureKind::PermissionDenied => Some(ObjectStoreWaitReasonDto::PermissionLost),
                FailureKind::Local if waiting_uploads > 0 => {
                    Some(ObjectStoreWaitReasonDto::LocalUnavailable)
                }
                _ => None,
            }
        } else if waiting_uploads > 0 {
            Some(ObjectStoreWaitReasonDto::UploadClaimWaiting)
        } else {
            None
        };
    let eligible = waiting_uploads > 0
        && status.configured
        && status.enabled
        && !status.paused
        && !status.credential_required
        && !matches!(
            status.phase,
            ObjectStorePhase::Conflict | ObjectStorePhase::AuthorizationRequired
        );
    let can_retry = status.configured
        && status.enabled
        && !status.paused
        && status.phase != ObjectStorePhase::ShuttingDown;
    ObjectStoreWaitingDto {
        waiting_uploads,
        eligible,
        reason,
        timeout_takeover_available: eligible,
        can_retry,
        message_key: waiting_message_key(reason, waiting_uploads).to_owned(),
    }
}

const fn waiting_message_key(
    reason: Option<ObjectStoreWaitReasonDto>,
    waiting_uploads: usize,
) -> &'static str {
    match reason {
        Some(ObjectStoreWaitReasonDto::AuthorizationRequired) => {
            "objectStoreSync.waiting.authorizationRequired"
        }
        Some(ObjectStoreWaitReasonDto::Maintenance) => "objectStoreSync.waiting.maintenance",
        Some(ObjectStoreWaitReasonDto::Conflict) => "objectStoreSync.waiting.conflict",
        Some(ObjectStoreWaitReasonDto::NetworkOffline) => "objectStoreSync.waiting.offline",
        Some(ObjectStoreWaitReasonDto::PermissionLost) => "objectStoreSync.waiting.permissionLost",
        Some(ObjectStoreWaitReasonDto::DiskFull) => "objectStoreSync.waiting.diskFull",
        Some(ObjectStoreWaitReasonDto::UploadClaimWaiting) => "objectStoreSync.waiting.uploadClaim",
        Some(ObjectStoreWaitReasonDto::LocalUnavailable) => {
            "objectStoreSync.waiting.localUnavailable"
        }
        Some(ObjectStoreWaitReasonDto::RemoteBusy) => "objectStoreSync.waiting.remoteBusy",
        None if waiting_uploads > 0 => "objectStoreSync.waiting.uploadClaim",
        None => "objectStoreSync.waiting.none",
    }
}

fn map_conflict(status: &ObjectStoreStatus, maintenance: bool) -> ObjectStoreConflictDto {
    let kind = if status.phase == ObjectStorePhase::Conflict {
        Some(if maintenance {
            ObjectStoreConflictKindDto::Maintenance
        } else {
            ObjectStoreConflictKindDto::Conflict
        })
    } else if status.credential_required || status.phase == ObjectStorePhase::AuthorizationRequired
    {
        Some(ObjectStoreConflictKindDto::AuthorizationRequired)
    } else if matches!(
        status.last_failure.as_ref().map(|failure| failure.kind),
        Some(FailureKind::PermissionDenied)
    ) {
        Some(ObjectStoreConflictKindDto::PermissionLost)
    } else {
        None
    };
    let active = kind.is_some();
    ObjectStoreConflictDto {
        active,
        kind,
        can_retry: active
            && status.configured
            && status.enabled
            && !status.paused
            && status.phase != ObjectStorePhase::ShuttingDown,
        message_key: match kind {
            Some(ObjectStoreConflictKindDto::Conflict) => "objectStoreSync.conflict.conflict",
            Some(ObjectStoreConflictKindDto::Maintenance) => "objectStoreSync.conflict.maintenance",
            Some(ObjectStoreConflictKindDto::AuthorizationRequired) => {
                "objectStoreSync.conflict.authorizationRequired"
            }
            Some(ObjectStoreConflictKindDto::PermissionLost) => {
                "objectStoreSync.conflict.permissionLost"
            }
            None => "objectStoreSync.conflict.none",
        }
        .to_owned(),
    }
}

const fn map_phase(phase: ObjectStorePhase) -> ObjectStorePhaseDto {
    match phase {
        ObjectStorePhase::Unconfigured => ObjectStorePhaseDto::Unconfigured,
        ObjectStorePhase::Disabled => ObjectStorePhaseDto::Disabled,
        ObjectStorePhase::Paused => ObjectStorePhaseDto::Paused,
        ObjectStorePhase::Unbound => ObjectStorePhaseDto::Unbound,
        ObjectStorePhase::Idle => ObjectStorePhaseDto::Idle,
        ObjectStorePhase::Running => ObjectStorePhaseDto::Running,
        ObjectStorePhase::Pending => ObjectStorePhaseDto::Pending,
        ObjectStorePhase::Conflict => ObjectStorePhaseDto::Conflict,
        ObjectStorePhase::AuthorizationRequired => ObjectStorePhaseDto::AuthorizationRequired,
        ObjectStorePhase::Error => ObjectStorePhaseDto::Error,
        ObjectStorePhase::ShuttingDown => ObjectStorePhaseDto::ShuttingDown,
    }
}

const fn map_failure_kind(kind: FailureKind) -> ObjectStoreFailureKindDto {
    match kind {
        FailureKind::Network => ObjectStoreFailureKindDto::Network,
        FailureKind::PermissionDenied => ObjectStoreFailureKindDto::PermissionDenied,
        FailureKind::Conflict => ObjectStoreFailureKindDto::Conflict,
        FailureKind::Incompatible => ObjectStoreFailureKindDto::Incompatible,
        FailureKind::AuthorizationRequired => ObjectStoreFailureKindDto::AuthorizationRequired,
        FailureKind::Invalid => ObjectStoreFailureKindDto::Invalid,
        FailureKind::Vault => ObjectStoreFailureKindDto::Vault,
        FailureKind::Local => ObjectStoreFailureKindDto::Local,
        FailureKind::Cancelled => ObjectStoreFailureKindDto::Cancelled,
        FailureKind::Protocol => ObjectStoreFailureKindDto::Protocol,
        FailureKind::Repair => ObjectStoreFailureKindDto::Repair,
    }
}

const fn failure_message_key(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::Network => "objectStoreSync.failure.network",
        FailureKind::PermissionDenied => "objectStoreSync.failure.permissionDenied",
        FailureKind::Conflict => "objectStoreSync.failure.conflict",
        FailureKind::Incompatible => "objectStoreSync.failure.incompatible",
        FailureKind::AuthorizationRequired => "objectStoreSync.failure.authorizationRequired",
        FailureKind::Invalid => "objectStoreSync.failure.invalid",
        FailureKind::Vault => "objectStoreSync.failure.vault",
        FailureKind::Local => "objectStoreSync.failure.local",
        FailureKind::Cancelled => "objectStoreSync.failure.cancelled",
        FailureKind::Protocol => "objectStoreSync.failure.protocol",
        FailureKind::Repair => "objectStoreSync.failure.repair",
    }
}

#[cfg(test)]
mod tests {
    use super::super::backend::UNSUPPORTED_REASON;
    use super::super::config::{
        CredentialScope, ObjectStoreAddressing, ObjectStoreConfig, ObjectStoreCredential,
        ObjectStoreEndpoint,
    };
    use super::super::error::{FailureKind, ObjectStoreFailure};
    use super::super::status::{ObjectStorePhase, RoundOutcome, RoundSummary, RoundTrigger};
    use super::super::vault::ObjectStoreVault;
    use super::*;
    use crate::platform::sync_security::{MemorySecretStore, SecretHandle};
    use std::sync::Arc;

    fn configured_status(phase: ObjectStorePhase) -> ObjectStoreStatus {
        ObjectStoreStatus {
            phase,
            configured: true,
            enabled: true,
            ..ObjectStoreStatus::default()
        }
    }

    fn summary(outcome: RoundOutcome) -> RoundSummary {
        RoundSummary {
            id: 1,
            trigger: RoundTrigger::Manual,
            outcome,
            pending_operations: 0,
            pending_candidates: 0,
            pending_incoming: 0,
            frozen_batch: false,
            confirmed_batch: None,
            observed_version: None,
            complete_version: None,
            offline_complete: false,
        }
    }

    fn capabilities() -> ObjectStoreCapabilitiesDto {
        ObjectStoreCapabilitiesDto::unsupported(UNSUPPORTED_REASON)
    }

    #[test]
    fn maps_pending_counts_waiting_uploads_and_complete_buckets() {
        let mut status = configured_status(ObjectStorePhase::Idle);
        status.saved_plays = 2;
        status.pending_operations = 1;
        status.pending_candidates = 2;
        status.pending_incoming = 3;
        status.frozen_batch = true;
        status.confirmed_batch = Some(7);
        status.complete_version = Some(5);
        status.observed_version = Some(5);

        let dto = map_status(&status, None, capabilities());
        assert_eq!(dto.saved.plays, 2);
        assert_eq!(dto.saved.operations, 3);
        assert_eq!(dto.pending.operations, 1);
        assert_eq!(dto.pending.candidates, 2);
        assert_eq!(dto.pending.incoming, 3);
        assert_eq!(dto.pending.waiting_uploads, 2);
        assert!(dto.pending.frozen_batch);
        assert_eq!(dto.pending.confirmed_batch, Some(7));
        assert_eq!(dto.transferring.round_id, None);
        assert!(!dto.transferring.active);
        assert_eq!(dto.waiting.waiting_uploads, 2);
        assert_eq!(
            dto.waiting.reason,
            Some(ObjectStoreWaitReasonDto::UploadClaimWaiting)
        );
        assert!(dto.waiting.eligible);
        assert!(dto.waiting.timeout_takeover_available);
        assert!(dto.waiting.can_retry);
        assert_eq!(dto.sync_state, ObjectStoreSyncState::Waiting);
        assert_eq!(dto.complete.version, Some(5));
        assert_eq!(dto.complete.observed_version, Some(5));
        assert!(!dto.complete.offline_complete);

        let mut complete = configured_status(ObjectStorePhase::Idle);
        complete.complete_version = Some(9);
        complete.observed_version = Some(9);
        complete.offline_complete = true;
        let complete_dto = map_status(&complete, None, capabilities());
        assert_eq!(complete_dto.sync_state, ObjectStoreSyncState::Complete);
        assert!(complete_dto.complete.offline_complete);
        assert_eq!(complete_dto.waiting.reason, None);
        assert_eq!(complete_dto.conflict.kind, None);

        let mut saved = configured_status(ObjectStorePhase::Idle);
        saved.saved_plays = 1;
        saved.pending_operations = 1;
        saved.complete_version = Some(9);
        saved.observed_version = Some(9);
        let saved_dto = map_status(&saved, None, capabilities());
        assert_eq!(saved_dto.sync_state, ObjectStoreSyncState::Saved);
    }

    #[test]
    fn maps_offline_conflict_maintenance_and_authorization_states() {
        let mut offline = configured_status(ObjectStorePhase::Error);
        offline.last_failure = Some(ObjectStoreFailure::new(FailureKind::Network, "raw"));
        let offline_dto = map_status(&offline, None, capabilities());
        assert_eq!(offline_dto.sync_state, ObjectStoreSyncState::Offline);
        assert_eq!(
            offline_dto.waiting.reason,
            Some(ObjectStoreWaitReasonDto::NetworkOffline)
        );
        assert_eq!(
            offline_dto.waiting.message_key,
            "objectStoreSync.waiting.offline"
        );
        let failure = offline_dto.last_failure.expect("failure present");
        assert_eq!(failure.kind, ObjectStoreFailureKindDto::Network);
        assert_eq!(failure.message_key, "objectStoreSync.failure.network");

        let mut maintenance = configured_status(ObjectStorePhase::Conflict);
        maintenance.last_round = Some(summary(RoundOutcome::Maintenance));
        let maintenance_dto = map_status(&maintenance, None, capabilities());
        assert_eq!(maintenance_dto.sync_state, ObjectStoreSyncState::Conflict);
        assert!(maintenance_dto.conflict.active);
        assert_eq!(
            maintenance_dto.conflict.kind,
            Some(ObjectStoreConflictKindDto::Maintenance)
        );
        assert_eq!(
            maintenance_dto.waiting.reason,
            Some(ObjectStoreWaitReasonDto::Maintenance)
        );
        assert!(maintenance_dto.conflict.can_retry);

        let mut conflict = configured_status(ObjectStorePhase::Conflict);
        conflict.last_round = Some(summary(RoundOutcome::Conflict));
        let conflict_dto = map_status(&conflict, None, capabilities());
        assert_eq!(
            conflict_dto.conflict.kind,
            Some(ObjectStoreConflictKindDto::Conflict)
        );
        assert_eq!(
            conflict_dto.waiting.reason,
            Some(ObjectStoreWaitReasonDto::Conflict)
        );

        let authorization = configured_status(ObjectStorePhase::AuthorizationRequired);
        let auth_dto = map_status(&authorization, None, capabilities());
        assert_eq!(
            auth_dto.sync_state,
            ObjectStoreSyncState::AuthorizationRequired
        );
        assert_eq!(
            auth_dto.conflict.kind,
            Some(ObjectStoreConflictKindDto::AuthorizationRequired)
        );
        assert_eq!(
            auth_dto.waiting.reason,
            Some(ObjectStoreWaitReasonDto::AuthorizationRequired)
        );
        assert!(!auth_dto.waiting.eligible);

        let mut permission = configured_status(ObjectStorePhase::Error);
        permission.last_failure = Some(ObjectStoreFailure::new(
            FailureKind::PermissionDenied,
            "raw",
        ));
        let permission_dto = map_status(&permission, None, capabilities());
        assert_eq!(
            permission_dto.conflict.kind,
            Some(ObjectStoreConflictKindDto::PermissionLost)
        );
        assert_eq!(
            permission_dto.waiting.reason,
            Some(ObjectStoreWaitReasonDto::PermissionLost)
        );
        assert_eq!(permission_dto.sync_state, ObjectStoreSyncState::Error);
    }

    #[test]
    fn config_summary_reports_presence_only_and_never_echoes_credentials() {
        let vault = ObjectStoreVault::new(Arc::new(MemorySecretStore::default()));
        let sync_handle = SecretHandle::new("sync-cred").expect("valid handle");
        let maintenance_handle = SecretHandle::new("maintenance-cred").expect("valid handle");
        let config = ObjectStoreConfig::new(
            ObjectStoreEndpoint::new(
                "https://objects.example.test",
                "us-test-1",
                "echo-test",
                "libraries",
                ObjectStoreAddressing::Path,
            ),
            sync_handle.clone(),
            Some(maintenance_handle.clone()),
        );
        let summary = config_summary(&config, &vault);
        assert!(!summary.has_sync_credential);
        assert!(!summary.has_maintenance_credential);
        assert_eq!(summary.origin, "https://objects.example.test");
        assert_eq!(summary.bucket, "echo-test");

        vault
            .save_credential(
                &sync_handle,
                &ObjectStoreCredential::new(
                    "sync-access-secret-value",
                    "sync-secret-material-value",
                    CredentialScope::Sync,
                )
                .expect("valid credential"),
            )
            .expect("save sync credential");
        let summary = config_summary(&config, &vault);
        assert!(summary.has_sync_credential);
        assert!(!summary.has_maintenance_credential);

        vault
            .save_credential(
                &maintenance_handle,
                &ObjectStoreCredential::new(
                    "maintenance-access-secret-value",
                    "maintenance-secret-material-value",
                    CredentialScope::Maintenance,
                )
                .expect("valid credential"),
            )
            .expect("save maintenance credential");
        let summary = config_summary(&config, &vault);
        assert!(summary.has_sync_credential);
        assert!(summary.has_maintenance_credential);
        let json = serde_json::to_string(&summary).expect("serialize");
        let debug = format!("{summary:?}");
        for secret in [
            "sync-access-secret-value",
            "sync-secret-material-value",
            "maintenance-access-secret-value",
            "maintenance-secret-material-value",
        ] {
            assert!(!json.contains(secret), "summary JSON leaked {secret}");
            assert!(!debug.contains(secret), "summary debug leaked {secret}");
        }
    }
}
