//! Shared status, capability, outcome and enum DTOs for object-store sync.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreAddressingDto {
    Path,
    VirtualHosted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStorePhaseDto {
    Unconfigured,
    Disabled,
    Paused,
    Unbound,
    Idle,
    Running,
    Pending,
    Conflict,
    AuthorizationRequired,
    Error,
    ShuttingDown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreSyncState {
    Unconfigured,
    Disabled,
    Paused,
    Unbound,
    Idle,
    Saved,
    Transferring,
    Pending,
    Waiting,
    Conflict,
    AuthorizationRequired,
    Complete,
    Offline,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreFailureKindDto {
    Network,
    PermissionDenied,
    Conflict,
    Incompatible,
    AuthorizationRequired,
    Invalid,
    Vault,
    Local,
    Cancelled,
    Protocol,
    Repair,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreWaitReasonDto {
    NetworkOffline,
    RemoteBusy,
    UploadClaimWaiting,
    PermissionLost,
    DiskFull,
    Conflict,
    Maintenance,
    AuthorizationRequired,
    LocalUnavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreConflictKindDto {
    Conflict,
    Maintenance,
    AuthorizationRequired,
    PermissionLost,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreActionOutcomeKind {
    Completed,
    Pending,
    Stale,
    Conflict,
    PermissionLost,
    DiskFull,
    Offline,
    Unsupported,
    Invalid,
    Cancelled,
    Waiting,
    AuthorizationRequired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreProvenanceDto {
    LocalLibrary,
    UnverifiedBackup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreStaleReasonDto {
    Local,
    Remote,
    Evidence,
    Capacity,
    Plan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreMappingStatusDto {
    Unique,
    Ambiguous,
    Untrusted,
    AwaitingCompletion,
    MissingEvidence,
    Review,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStorePathResolutionDto {
    RenameLocal,
    Blocked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectStoreRecoveryModeDto {
    OriginalOwner,
    OtherDevice,
    NotInitializing,
    Unavailable,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreAmountDto {
    pub items: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreSavedDto {
    pub plays: u64,
    pub operations: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreTransferringDto {
    pub active: bool,
    pub round_id: Option<u64>,
    pub pending_operations: usize,
    pub pending_candidates: usize,
    pub pending_incoming: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStorePendingDto {
    pub operations: usize,
    pub candidates: usize,
    pub incoming: usize,
    pub frozen_batch: bool,
    pub confirmed_batch: Option<u64>,
    pub waiting_uploads: usize,
    pub conflicts: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreCompleteDto {
    pub version: Option<u64>,
    pub observed_version: Option<u64>,
    pub offline_complete: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreWaitingDto {
    pub waiting_uploads: usize,
    pub eligible: bool,
    pub reason: Option<ObjectStoreWaitReasonDto>,
    pub timeout_takeover_available: bool,
    pub can_retry: bool,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreConflictDto {
    pub active: bool,
    pub kind: Option<ObjectStoreConflictKindDto>,
    pub can_retry: bool,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreFailureDto {
    pub kind: ObjectStoreFailureKindDto,
    pub message_key: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreConfigSummaryDto {
    pub origin: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub addressing: ObjectStoreAddressingDto,
    pub has_sync_credential: bool,
    pub has_maintenance_credential: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Independent status/capability flags, not combinable modes.
pub struct ObjectStoreCapabilitiesDto {
    pub transport: bool,
    pub preview: bool,
    pub initial_scope: bool,
    pub identity: bool,
    pub playlist_conflicts: bool,
    pub deletion_reviews: bool,
    pub prior_writers: bool,
    pub repair: bool,
    pub inventory: bool,
    pub cleanup: bool,
    pub unsupported_reason: Option<String>,
}

impl ObjectStoreCapabilitiesDto {
    #[must_use]
    pub fn unsupported(reason: impl Into<String>) -> Self {
        Self {
            transport: false,
            preview: false,
            initial_scope: false,
            identity: false,
            playlist_conflicts: false,
            deletion_reviews: false,
            prior_writers: false,
            repair: false,
            inventory: false,
            cleanup: false,
            unsupported_reason: Some(reason.into()),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Independent status/capability flags, not combinable modes.
pub struct ObjectStoreSyncStatusDto {
    pub configured: bool,
    pub enabled: bool,
    pub paused: bool,
    pub phase: ObjectStorePhaseDto,
    pub sync_state: ObjectStoreSyncState,
    pub active_round: Option<u64>,
    pub saved: ObjectStoreSavedDto,
    pub transferring: ObjectStoreTransferringDto,
    pub pending: ObjectStorePendingDto,
    pub complete: ObjectStoreCompleteDto,
    pub waiting: ObjectStoreWaitingDto,
    pub conflict: ObjectStoreConflictDto,
    pub config: Option<ObjectStoreConfigSummaryDto>,
    pub last_failure: Option<ObjectStoreFailureDto>,
    pub credential_required: bool,
    pub capabilities: ObjectStoreCapabilitiesDto,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectStoreActionOutcomeDto {
    pub kind: ObjectStoreActionOutcomeKind,
    pub message_key: String,
    pub retryable: bool,
}

impl ObjectStoreActionOutcomeDto {
    #[must_use]
    pub fn new(
        kind: ObjectStoreActionOutcomeKind,
        message_key: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self {
            kind,
            message_key: message_key.into(),
            retryable,
        }
    }
}
