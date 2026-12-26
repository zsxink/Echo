//! Shared outcome builders, lock helpers and error conversion for repair.
use super::{Repair, RepairError, RepairOutcome, RepairPause, RepairSession, RepairStatus};
use crate::application::object_store::maintenance::lock::{
    publish_exit_with_space, MaintenanceLock,
};
use crate::application::object_store::maintenance::{
    MaintenanceError, MaintenanceExit, RootSummary,
};
use crate::application::ports::object_store::Snapshot;
use crate::domain::object_store::repair::{RepairAction, RepairFailure, RepairPending, RepairStop};
use crate::domain::object_store::{Head, Maintenance, MaintenancePurpose, Mode, Resource};
use uuid::Uuid;

pub(super) fn release(
    repair: &Repair<'_>,
    lock: &MaintenanceLock,
    reserved_space: Uuid,
) -> Result<MaintenanceExit, RepairError> {
    let space = fresh_exit_space(&lock.head, reserved_space);
    publish_exit_with_space(
        repair.version,
        &lock.head,
        &lock.token,
        lock.task_id,
        lock.purpose,
        space,
    )
    .map_err(map_maintenance)
}

pub(super) fn fresh_exit_space(head: &Head, avoid: Uuid) -> Uuid {
    let mut space = Head::fresh_resource_space_id(head.resource_space_id);
    while space == head.resource_space_id || space == avoid {
        space = Head::fresh_resource_space_id(head.resource_space_id);
    }
    space
}

pub(super) fn is_task(head: &Head, task_id: Uuid) -> bool {
    head.mode == Mode::Maintenance
        && head.maintenance
            == Some(Maintenance {
                task_id,
                purpose: MaintenancePurpose::Repair,
            })
}

pub(super) fn lock_from(snapshot: &Snapshot, session: &RepairSession) -> MaintenanceLock {
    MaintenanceLock {
        task_id: session.task_id,
        purpose: MaintenancePurpose::Repair,
        head: snapshot.head.clone(),
        token: snapshot.token.clone(),
    }
}

pub(super) fn exit_from_snapshot(lock: &MaintenanceLock, snapshot: &Snapshot) -> MaintenanceExit {
    MaintenanceExit {
        task_id: lock.task_id,
        purpose: lock.purpose,
        previous_resource_space_id: lock.head.resource_space_id,
        resource_space_id: snapshot.head.resource_space_id,
        publish_id: snapshot.head.publish_id,
        version: snapshot.head.version,
        token: snapshot.token.clone(),
    }
}

pub(super) fn map_maintenance(error: MaintenanceError) -> RepairError {
    match error {
        MaintenanceError::Store(error) => RepairError::Store(error),
        MaintenanceError::Protocol(error) => RepairError::Protocol(error),
        MaintenanceError::RecoveryRequired => RepairError::MaintenanceActive,
        MaintenanceError::GenerationChanged => RepairError::GenerationChanged,
        MaintenanceError::StaleRoot => RepairError::StaleRoot,
        MaintenanceError::MissingRoot => RepairError::MissingRoot,
        MaintenanceError::Invalid { message } => RepairError::Invalid { message },
        MaintenanceError::Preflight { .. } | MaintenanceError::StaleSelection => {
            RepairError::invalid("unexpected cleanup maintenance error")
        }
    }
}

pub(super) fn outcome_from_action(
    action: RepairAction,
    failure: &RepairFailure,
    root: RootSummary,
    resource: Option<Resource>,
    previous_key: String,
) -> RepairOutcome {
    let status = match action {
        RepairAction::ReuseExisting => RepairStatus::ReusedExisting,
        RepairAction::Repair => RepairStatus::Pending(RepairPending::NoTrustedSource),
        RepairAction::Pending(pending) => RepairStatus::Pending(pending),
        RepairAction::Stop(stop) => RepairStatus::Stopped(stop),
    };
    outcome(status, failure, root, resource, previous_key, None, None)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn outcome(
    status: RepairStatus,
    failure: &RepairFailure,
    root: RootSummary,
    resource: Option<Resource>,
    previous_key: String,
    exit: Option<MaintenanceExit>,
    session: Option<RepairSession>,
) -> RepairOutcome {
    RepairOutcome {
        status,
        failure: failure.clone(),
        root,
        resource,
        previous_key,
        exit,
        session,
    }
}

pub(super) fn pending(
    pending: RepairPending,
    failure: &RepairFailure,
    root: RootSummary,
    resource: Option<Resource>,
    previous_key: String,
    exit: Option<MaintenanceExit>,
) -> RepairOutcome {
    outcome(
        RepairStatus::Pending(pending),
        failure,
        root,
        resource,
        previous_key,
        exit,
        None,
    )
}

pub(super) fn stopped(
    stop: RepairStop,
    failure: &RepairFailure,
    root: RootSummary,
    resource: Option<Resource>,
    previous_key: String,
    exit: Option<MaintenanceExit>,
) -> RepairOutcome {
    outcome(
        RepairStatus::Stopped(stop),
        failure,
        root,
        resource,
        previous_key,
        exit,
        None,
    )
}

pub(super) fn paused(
    pause: RepairPause,
    failure: &RepairFailure,
    root: RootSummary,
    resource: Option<Resource>,
    previous_key: String,
    session: Option<RepairSession>,
) -> RepairOutcome {
    outcome(
        RepairStatus::Paused(pause),
        failure,
        root,
        resource,
        previous_key,
        None,
        session,
    )
}
