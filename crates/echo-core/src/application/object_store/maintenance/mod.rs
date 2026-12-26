//! Explicit space inventory, exclusive maintenance cleanup, interrupted-task
//! recovery and generation recheck. Network access goes through the small
//! `MaintenanceStore` port; domain rules live in `domain::object_store::maintenance`.
mod cleanup;
mod inventory;
mod lock;
mod repair;
mod types;

pub use crate::domain::object_store::maintenance::{
    ClaimUsage, CleanupCandidate, LocalUsage, MultipartUsage, Orphan, OrphanKind, PhysicalUsage,
    PreflightFailure, ProtectionInput, ProtectionReason, SpaceAmount, SpaceCategory, SpaceCosts,
    StoreFailure, UnknownObject, VersionUsage, VersioningState,
};
pub use cleanup::{recheck_after_generation, recover_interrupted, recover_latest, Cleanup};
pub use lock::{acquire_lock, LockCheck, MaintenanceLock};
pub use repair::{
    ReferenceState, RemoteObjectState, Repair, RepairAction, RepairError, RepairFailure,
    RepairInspection, RepairOutcome, RepairPause, RepairPending, RepairReason, RepairSession,
    RepairSource, RepairStatus, RepairStop, SourceState,
};
pub use types::{
    CleanupOptions, CleanupReport, CleanupSelection, DeleteResult, IssuedDelete, MaintenanceExit,
    Rechecked, RootSummary, SpacePreview, StopReason,
};

use crate::application::object_store::Catalog;
use crate::application::ports::object_store::{Snapshot, StoreError};
use crate::domain::object_store::maintenance::PreflightFailure as DomainPreflightFailure;
use crate::domain::object_store::{Mode, ProtocolError};
use std::collections::BTreeSet;

#[derive(Debug, thiserror::Error)]
pub enum MaintenanceError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error("cleanup preflight failed: {failure}")]
    Preflight {
        failure: PreflightFailure,
        lock_released: bool,
    },
    #[error("an interrupted maintenance task requires explicit recovery")]
    RecoveryRequired,
    #[error("the root changed after the confirmed preview")]
    StaleRoot,
    #[error("generation changed; recheck the catalog before continuing")]
    GenerationChanged,
    #[error("the confirmed selection is no longer reclaimable")]
    StaleSelection,
    #[error("no published root exists")]
    MissingRoot,
    #[error("invalid maintenance request: {message}")]
    Invalid { message: String },
}

impl MaintenanceError {
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
        }
    }
}

pub(crate) const fn store_failure(error: StoreError) -> StoreFailure {
    match error {
        StoreError::Missing => StoreFailure::Missing,
        StoreError::Changed => StoreFailure::Changed,
        StoreError::Denied => StoreFailure::Denied,
        StoreError::Unknown => StoreFailure::Unknown,
        StoreError::Unavailable => StoreFailure::Unavailable,
        StoreError::Incompatible => StoreFailure::Incompatible,
        StoreError::Cancelled => StoreFailure::Cancelled,
        StoreError::Invalid | StoreError::Protocol(_) => StoreFailure::Invalid,
    }
}

pub(crate) const fn preflight_store(
    operation: &'static str,
    error: StoreError,
) -> PreflightFailure {
    DomainPreflightFailure::Store {
        operation,
        error: store_failure(error),
    }
}

pub(crate) fn root_summary(snapshot: &Snapshot) -> RootSummary {
    RootSummary {
        library_id: snapshot.head.library_id,
        generation: snapshot.head.generation,
        version: snapshot.head.version,
        publish_id: snapshot.head.publish_id,
        resource_space_id: snapshot.head.resource_space_id,
        mode: snapshot.head.mode,
        maintenance: snapshot.head.maintenance,
        token: snapshot.token.clone(),
    }
}

/// Domain rules for catalog recheck after a generation change.
pub(crate) fn recheck_catalog(
    previous: &Catalog,
    snapshot: Snapshot,
    catalog: Catalog,
) -> Rechecked {
    let generation_changed = previous.snapshot().head.library_id != snapshot.head.library_id
        || previous.snapshot().head.generation != snapshot.head.generation;
    let previous_terminated =
        crate::domain::object_store::maintenance::tombstoned_keys(previous.records());
    let resurrected = crate::domain::object_store::maintenance::resurrected_identities(
        &previous_terminated,
        catalog.records(),
    );
    Rechecked {
        snapshot,
        catalog,
        generation_changed,
        previous_terminated,
        resurrected,
    }
}

/// Fail closed when a caller tries to clean while maintenance is active.
pub(crate) fn require_normal(
    head: &crate::domain::object_store::Head,
) -> Result<(), MaintenanceError> {
    if head.mode == Mode::Maintenance {
        return Err(MaintenanceError::RecoveryRequired);
    }
    if head.mode != Mode::Normal {
        return Err(MaintenanceError::invalid(
            "cleanup requires a completed normal root",
        ));
    }
    Ok(())
}

pub(crate) fn checked_keys(
    selection: &CleanupSelection,
    preview: &SpacePreview,
) -> BTreeSet<String> {
    match selection {
        CleanupSelection::AllReclaimable => preview
            .candidates
            .iter()
            .map(|candidate| candidate.key.clone())
            .collect(),
        CleanupSelection::Keys(keys) => keys.clone(),
    }
}
