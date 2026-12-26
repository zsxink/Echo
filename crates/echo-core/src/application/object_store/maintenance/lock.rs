//! Exclusive maintenance lock acquisition, verification and exit publication.
//! The lock is only a conditional root replacement; no local clock or TTL can
//! steal an interrupted task.
use super::{MaintenanceError, MaintenanceExit};
use crate::application::ports::object_store::{Condition, Snapshot, StoreError, VersionStore};
use crate::domain::object_store::{Head, MaintenancePurpose, Mode};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaintenanceLock {
    pub task_id: Uuid,
    pub purpose: MaintenancePurpose,
    pub head: Head,
    pub token: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LockCheck {
    GenerationChanged,
    RootChanged,
}

impl MaintenanceLock {
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            head: self.head.clone(),
            token: self.token.clone(),
        }
    }

    /// Verify every field locked by the exclusive task: binding, generation,
    /// version, publication ID, resource space, mode, task ID and `ETag`.
    ///
    /// # Errors
    /// Distinguishes a generation change from ordinary root/ETag contention.
    pub fn verify(&self, current: &Snapshot) -> Result<(), LockCheck> {
        if current.head.library_id != self.head.library_id
            || current.head.generation != self.head.generation
        {
            return Err(LockCheck::GenerationChanged);
        }
        if current.token != self.token || current.head != self.head {
            return Err(LockCheck::RootChanged);
        }
        Ok(())
    }
}

/// Conditionally enter maintenance from an observed normal root. A root that
/// is already in maintenance is never taken over without explicit recovery.
///
/// # Errors
/// Returns `RecoveryRequired` for an active task, `StaleRoot` for contention
/// and propagates transport failures. An ambiguous response is reconciled by
/// re-reading the root before proceeding.
pub fn acquire_lock(
    version: &dyn VersionStore,
    expected: &Snapshot,
    task_id: Uuid,
    purpose: MaintenancePurpose,
) -> Result<MaintenanceLock, MaintenanceError> {
    if expected.head.mode == Mode::Maintenance {
        return Err(MaintenanceError::RecoveryRequired);
    }
    if expected.head.mode != Mode::Normal {
        return Err(MaintenanceError::invalid(
            "maintenance requires a completed normal root",
        ));
    }
    let candidate = expected.head.enter_maintenance(task_id, purpose)?;
    match version.publish(Condition::Match(&expected.token), &candidate) {
        Ok(token) => Ok(MaintenanceLock {
            task_id,
            purpose,
            head: candidate,
            token,
        }),
        Err(StoreError::Changed) => {
            let current = version.head(None)?;
            match current {
                Some(current)
                    if current.head.library_id != expected.head.library_id
                        || current.head.generation != expected.head.generation =>
                {
                    Err(MaintenanceError::GenerationChanged)
                }
                _ => Err(MaintenanceError::StaleRoot),
            }
        }
        Err(StoreError::Unknown) => reconcile_lock(version, expected, task_id, purpose, &candidate),
        Err(error) => Err(MaintenanceError::Store(error)),
    }
}

fn reconcile_lock(
    version: &dyn VersionStore,
    expected: &Snapshot,
    task_id: Uuid,
    purpose: MaintenancePurpose,
    candidate: &Head,
) -> Result<MaintenanceLock, MaintenanceError> {
    let current = version.head(None)?.ok_or(MaintenanceError::MissingRoot)?;
    if current.head == *candidate {
        return Ok(MaintenanceLock {
            task_id,
            purpose,
            head: candidate.clone(),
            token: current.token,
        });
    }
    if current.head.library_id != expected.head.library_id
        || current.head.generation != expected.head.generation
    {
        return Err(MaintenanceError::GenerationChanged);
    }
    Err(MaintenanceError::StaleRoot)
}

/// Publish the normal successor with a fresh resource space and publication
/// ID. On an ambiguous response the root is re-read and accepted only when the
/// exact successor is already present.
///
/// # Errors
/// Rejects invalid successors, stale conditions and unknown outcomes.
pub fn publish_exit(
    version: &dyn VersionStore,
    locked: &Head,
    token: &str,
    task_id: Uuid,
    purpose: MaintenancePurpose,
) -> Result<MaintenanceExit, MaintenanceError> {
    publish_exit_with_space(
        version,
        locked,
        token,
        task_id,
        purpose,
        Head::fresh_resource_space_id(locked.resource_space_id),
    )
}

/// Publish the normal successor using a caller-selected fresh resource space.
/// Repair uses this to publish the space it populated; abandonment uses it to
/// leave an unpublished repair space behind.
///
/// # Errors
/// Rejects a reused space, invalid successors, stale conditions and unknown
/// outcomes.
pub fn publish_exit_with_space(
    version: &dyn VersionStore,
    locked: &Head,
    token: &str,
    task_id: Uuid,
    purpose: MaintenancePurpose,
    resource_space_id: Uuid,
) -> Result<MaintenanceExit, MaintenanceError> {
    let previous_resource_space_id = locked.resource_space_id;
    let candidate = locked.exit_maintenance_with_space(resource_space_id)?;
    let published = match version.publish(Condition::Match(token), &candidate) {
        Ok(token) => token,
        Err(StoreError::Unknown) => {
            let current = version.head(None)?.ok_or(MaintenanceError::MissingRoot)?;
            if current.head != candidate {
                return Err(MaintenanceError::Store(StoreError::Unknown));
            }
            current.token
        }
        Err(StoreError::Changed) => {
            let current = version.head(None)?;
            return match current {
                Some(current)
                    if current.head.library_id != locked.library_id
                        || current.head.generation != locked.generation =>
                {
                    Err(MaintenanceError::GenerationChanged)
                }
                _ => Err(MaintenanceError::StaleRoot),
            };
        }
        Err(error) => return Err(MaintenanceError::Store(error)),
    };
    Ok(MaintenanceExit {
        task_id,
        purpose,
        previous_resource_space_id,
        resource_space_id: candidate.resource_space_id,
        publish_id: candidate.publish_id,
        version: candidate.version,
        token: published,
    })
}
