//! Typed, redacted status and round summaries exposed to the desktop layer.

use super::error::ObjectStoreFailure;
use std::sync::Arc;

pub type RoundId = u64;
pub type StatusObserver = Arc<dyn Fn(ObjectStoreStatus) + Send + Sync>;

/// Coarse lifecycle phase shown to the UI. It never contains credential data.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ObjectStorePhase {
    #[default]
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

/// One event that may trigger at most one single-flight round.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectStoreEvent {
    Enabled,
    ForegroundResumed,
    NetworkRestored,
    BusinessUpdate,
    ManualSync,
    OtherSyncTask,
    SavedPlays(u32),
    SavedEdit,
    Background,
    Exit,
}

impl ObjectStoreEvent {
    #[must_use]
    pub const fn trigger(self) -> Option<RoundTrigger> {
        match self {
            Self::Enabled => Some(RoundTrigger::Enabled),
            Self::ForegroundResumed => Some(RoundTrigger::Foreground),
            Self::NetworkRestored => Some(RoundTrigger::Network),
            Self::BusinessUpdate | Self::SavedEdit => Some(RoundTrigger::BusinessUpdate),
            Self::ManualSync => Some(RoundTrigger::Manual),
            Self::OtherSyncTask => Some(RoundTrigger::OtherTask),
            Self::SavedPlays(_) => Some(RoundTrigger::SavedPlays),
            Self::Background => Some(RoundTrigger::Background),
            Self::Exit => Some(RoundTrigger::Exit),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoundTrigger {
    Enabled,
    Foreground,
    Network,
    BusinessUpdate,
    Manual,
    OtherTask,
    SavedPlays,
    Background,
    Exit,
    Resume,
    RetryCredentials,
}

/// Result of one tracked round. `Failed`/`Conflict`/etc. are redacted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoundOutcome {
    Synced { version: u64 },
    Pending,
    Conflict,
    AuthorizationRequired,
    Maintenance,
    Cancelled,
    Stale,
    Unbound,
    Unconfigured,
    Disabled,
    Paused,
    Failed(ObjectStoreFailure),
}

impl RoundOutcome {
    #[must_use]
    pub const fn failure(&self) -> Option<&ObjectStoreFailure> {
        match self {
            Self::Failed(failure) => Some(failure),
            _ => None,
        }
    }
}

/// Batched round progress. Counts are per round/batch, never per transfer part.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoundSummary {
    pub id: RoundId,
    pub trigger: RoundTrigger,
    pub outcome: RoundOutcome,
    pub pending_operations: usize,
    pub pending_candidates: usize,
    pub pending_incoming: usize,
    pub frozen_batch: bool,
    pub confirmed_batch: Option<u64>,
    pub observed_version: Option<u64>,
    pub complete_version: Option<u64>,
    pub offline_complete: bool,
}

/// Redacted snapshot for UI/status observers.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // Orthogonal redacted lifecycle flags, not combinable modes.
pub struct ObjectStoreStatus {
    pub phase: ObjectStorePhase,
    pub configured: bool,
    pub enabled: bool,
    pub paused: bool,
    pub saved_plays: u64,
    pub pending_operations: usize,
    pub pending_candidates: usize,
    pub pending_incoming: usize,
    pub frozen_batch: bool,
    pub confirmed_batch: Option<u64>,
    pub observed_version: Option<u64>,
    pub complete_version: Option<u64>,
    pub offline_complete: bool,
    pub active_round: Option<RoundId>,
    pub last_round: Option<RoundSummary>,
    pub last_failure: Option<ObjectStoreFailure>,
    pub credential_required: bool,
}

impl Default for ObjectStoreStatus {
    fn default() -> Self {
        Self {
            phase: ObjectStorePhase::Unconfigured,
            configured: false,
            enabled: false,
            paused: false,
            saved_plays: 0,
            pending_operations: 0,
            pending_candidates: 0,
            pending_incoming: 0,
            frozen_batch: false,
            confirmed_batch: None,
            observed_version: None,
            complete_version: None,
            offline_complete: false,
            active_round: None,
            last_round: None,
            last_failure: None,
            credential_required: false,
        }
    }
}

impl ObjectStoreStatus {
    pub(crate) fn apply_summary(&mut self, summary: &RoundSummary) {
        self.pending_operations = summary.pending_operations;
        self.pending_candidates = summary.pending_candidates;
        self.pending_incoming = summary.pending_incoming;
        self.frozen_batch = summary.frozen_batch;
        self.confirmed_batch = summary.confirmed_batch;
        self.observed_version = summary.observed_version;
        self.complete_version = summary.complete_version;
        self.offline_complete = summary.offline_complete;
        self.last_failure = summary.outcome.failure().cloned();
        self.credential_required = matches!(summary.outcome, RoundOutcome::AuthorizationRequired);
        self.phase = match &summary.outcome {
            RoundOutcome::Synced { .. } | RoundOutcome::Cancelled | RoundOutcome::Stale => {
                ObjectStorePhase::Idle
            }
            RoundOutcome::Pending => ObjectStorePhase::Pending,
            RoundOutcome::Conflict | RoundOutcome::Maintenance => ObjectStorePhase::Conflict,
            RoundOutcome::AuthorizationRequired => ObjectStorePhase::AuthorizationRequired,
            RoundOutcome::Unbound => ObjectStorePhase::Unbound,
            RoundOutcome::Unconfigured => ObjectStorePhase::Unconfigured,
            RoundOutcome::Disabled => ObjectStorePhase::Disabled,
            RoundOutcome::Paused => ObjectStorePhase::Paused,
            RoundOutcome::Failed(_) => ObjectStorePhase::Error,
        };
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IgnoreReason {
    Unconfigured,
    Disabled,
    Paused,
    Unbound,
    ShuttingDown,
    NoPendingWork,
    BelowThreshold,
    CredentialRequired,
    NoActiveLibrary,
    AlreadyPaused,
    NotRunning,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EventOutcome {
    Started(RoundId),
    Coalesced(RoundId),
    Ignored(IgnoreReason),
    Failed(ObjectStoreFailure),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WaitOutcome {
    Idle,
    Completed(RoundSummary),
    TimedOut,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FlushOutcome {
    Completed(RoundSummary),
    TimedOut,
    Skipped(IgnoreReason),
    Failed(ObjectStoreFailure),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopOutcome {
    Stopped,
    TimedOut,
    Idle,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnbindOutcome {
    pub stopped: bool,
    pub suspended: bool,
}
