//! Application-visible maintenance DTOs. Preview data is read-only; cleanup
//! report records every issued delete and every unprocessed candidate.
use super::{
    CleanupCandidate, LocalUsage, MaintenanceError, Orphan, PhysicalUsage, PreflightFailure,
    ProtectionInput, SpaceAmount, SpaceCosts, UnknownObject,
};
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::Snapshot;
use crate::domain::object_store::{Maintenance, MaintenancePurpose, Mode, ObjectKey};
use std::collections::BTreeSet;
use uuid::Uuid;

/// Options for preview and explicit cleanup. `now_epoch_secs` is supplied by
/// the caller; no background clock or TTL steals a maintenance lock.
#[derive(Clone, Debug)]
pub struct CleanupOptions {
    pub protection: ProtectionInput,
    pub grace_seconds: u64,
    pub now_epoch_secs: u64,
    pub batch_size: usize,
    pub local: Option<LocalUsage>,
}

impl CleanupOptions {
    #[must_use]
    pub const fn new(now_epoch_secs: u64) -> Self {
        Self {
            protection: ProtectionInput::complete(),
            grace_seconds: 0,
            now_epoch_secs,
            batch_size: 16,
            local: None,
        }
    }

    #[must_use]
    pub const fn with_grace(mut self, grace_seconds: u64) -> Self {
        self.grace_seconds = grace_seconds;
        self
    }

    #[must_use]
    pub const fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size;
        self
    }

    #[must_use]
    pub fn with_protection(mut self, protection: ProtectionInput) -> Self {
        self.protection = protection;
        self
    }

    #[must_use]
    pub const fn with_local(mut self, local: LocalUsage) -> Self {
        self.local = Some(local);
        self
    }
}

/// The exact root identity bound by a preview and maintenance lock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RootSummary {
    pub library_id: Uuid,
    pub generation: u64,
    pub version: u64,
    pub publish_id: Uuid,
    pub resource_space_id: Uuid,
    pub mode: Mode,
    pub maintenance: Option<Maintenance>,
    pub token: String,
}

/// User-confirmed scope. `AllReclaimable` means the candidates from the
/// confirmed preview, not any newly discovered objects.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CleanupSelection {
    AllReclaimable,
    Keys(BTreeSet<String>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpacePreview {
    pub root: RootSummary,
    pub local: Option<LocalUsage>,
    pub effective: SpaceAmount,
    pub protected: SpaceAmount,
    pub reclaimable: SpaceAmount,
    pub unknown: SpaceAmount,
    pub orphans: Vec<Orphan>,
    pub candidates: Vec<CleanupCandidate>,
    pub unknown_keys: Vec<UnknownObject>,
    pub costs: SpaceCosts,
    pub physical: PhysicalUsage,
    pub complete: bool,
    pub failure: Option<PreflightFailure>,
    pub limitations: Vec<String>,
}

impl SpacePreview {
    /// Logical bytes the confirmed cleanup could release. Physical release is
    /// reported separately and stays unknown when not measurable.
    #[must_use]
    pub const fn logical_release(&self) -> SpaceAmount {
        self.reclaimable
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaintenanceExit {
    pub task_id: Uuid,
    pub purpose: MaintenancePurpose,
    pub previous_resource_space_id: Uuid,
    pub resource_space_id: Uuid,
    pub publish_id: Uuid,
    pub version: u64,
    pub token: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeleteResult {
    Deleted,
    Denied,
    Changed,
    Missing,
    Unsupported,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IssuedDelete {
    pub key: String,
    pub token: String,
    pub result: DeleteResult,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StopReason {
    Completed,
    RootChanged,
    GenerationChanged,
    ProtectionChanged,
    Denied,
    Changed,
    Missing,
    Unsupported,
    Unknown,
    ExitFailed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // Explicit outcome flags beside the stop reason.
pub struct CleanupReport {
    pub task_id: Uuid,
    /// Every DELETE request that was sent, including failures.
    pub issued: Vec<IssuedDelete>,
    /// Issued requests whose result is unknown and needs verification.
    pub pending: Vec<IssuedDelete>,
    /// Confirmed candidates that were never sent to the server.
    pub remaining: Vec<CleanupCandidate>,
    pub stop: StopReason,
    pub released: bool,
    pub recovery_required: bool,
    pub root_changed: bool,
    pub generation_changed: bool,
    pub exit: Option<MaintenanceExit>,
}

/// Result of a full catalog reload after a root or generation change.
pub struct Rechecked {
    pub snapshot: Snapshot,
    pub catalog: Catalog,
    pub generation_changed: bool,
    pub previous_terminated: BTreeSet<ObjectKey>,
    pub resurrected: Vec<ObjectKey>,
}

impl Rechecked {
    /// Previously finalized identities reappearing as live records require
    /// explicit review; they must not be treated as newly added objects.
    #[must_use]
    pub const fn requires_review(&self) -> bool {
        !self.resurrected.is_empty()
    }

    #[must_use]
    pub const fn head(&self) -> &crate::domain::object_store::Head {
        &self.snapshot.head
    }
}

pub fn ensure_snapshot_matches(
    expected: &RootSummary,
    current: &Snapshot,
) -> Result<(), MaintenanceError> {
    if current.head.library_id != expected.library_id
        || current.head.generation != expected.generation
    {
        return Err(MaintenanceError::GenerationChanged);
    }
    if current.token != expected.token
        || current.head.version != expected.version
        || current.head.publish_id != expected.publish_id
        || current.head.resource_space_id != expected.resource_space_id
        || current.head.mode != expected.mode
        || current.head.maintenance != expected.maintenance
    {
        return Err(MaintenanceError::StaleRoot);
    }
    Ok(())
}
