//! Publish reconciliation after conditional failures or lost responses.
use super::check::check_remote;
use super::support::{exit_from_snapshot, is_task, outcome, paused, stopped};
use super::{Repair, RepairError, RepairOutcome, RepairPause, RepairSession, RepairStatus};
use crate::application::object_store::maintenance::lock::MaintenanceLock;
use crate::application::object_store::maintenance::root_summary;
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::{Condition, Snapshot, StoreError};
use crate::domain::object_store::repair::{
    resource_reference, ReferenceState, RemoteObjectState, RepairStop,
};
use crate::domain::object_store::{
    Head, Maintenance, MaintenancePurpose, Mode, ObjectKey, Record, Resource,
};

pub(super) fn reconcile_publish(
    repair: &Repair<'_>,
    lock: &MaintenanceLock,
    session: &RepairSession,
    candidate: &Head,
    repaired: &Resource,
    created: bool,
    error: StoreError,
) -> Result<RepairOutcome, RepairError> {
    match error {
        StoreError::Denied => {
            return Ok(paused(
                RepairPause::PermissionDenied,
                &session.failure,
                root_summary(&lock.snapshot()),
                Some(repaired.clone()),
                session.previous_key.clone(),
                Some(session.clone()),
            ));
        }
        StoreError::Protocol(error) => return Err(RepairError::Protocol(error)),
        StoreError::Invalid | StoreError::Incompatible => return Err(RepairError::Store(error)),
        StoreError::Missing
        | StoreError::Changed
        | StoreError::Unknown
        | StoreError::Unavailable
        | StoreError::Cancelled => {}
    }
    let latest = match repair.version.head(None) {
        Ok(Some(snapshot)) => snapshot,
        Err(StoreError::Protocol(error)) => return Err(RepairError::Protocol(error)),
        Ok(None) | Err(_) => return Ok(unconfirmed(lock, session, Some(repaired.clone()))),
    };
    if latest.head.library_id != lock.head.library_id
        || latest.head.generation != lock.head.generation
    {
        return Err(RepairError::GenerationChanged);
    }
    if latest.head.mode == Mode::Maintenance {
        if latest.head.maintenance
            == Some(Maintenance {
                task_id: session.task_id,
                purpose: MaintenancePurpose::Repair,
            })
            && latest.head == lock.head
        {
            match repair
                .version
                .publish(Condition::Match(&latest.token), candidate)
            {
                Ok(token) => {
                    let mut snapshot = latest;
                    snapshot.head = candidate.clone();
                    snapshot.token = token;
                    let exit = exit_from_snapshot(lock, &snapshot);
                    return Ok(outcome(
                        RepairStatus::Repaired { created },
                        &session.failure,
                        root_summary(&snapshot),
                        Some(repaired.clone()),
                        session.previous_key.clone(),
                        Some(exit),
                        None,
                    ));
                }
                Err(StoreError::Denied) => {
                    return Ok(paused(
                        RepairPause::PermissionDenied,
                        &session.failure,
                        root_summary(&latest),
                        Some(repaired.clone()),
                        session.previous_key.clone(),
                        Some(session.clone()),
                    ));
                }
                Err(StoreError::Protocol(error)) => return Err(RepairError::Protocol(error)),
                Err(
                    StoreError::Changed
                    | StoreError::Unknown
                    | StoreError::Unavailable
                    | StoreError::Cancelled,
                ) => {
                    return finish_ambiguous(repair, lock, session, repaired, created);
                }
                Err(error) => return Err(RepairError::Store(error)),
            }
        }
        return Ok(paused(
            RepairPause::LostMaintenance,
            &session.failure,
            root_summary(&latest),
            Some(repaired.clone()),
            session.previous_key.clone(),
            Some(session.clone()),
        ));
    }
    if latest.head.mode == Mode::Normal {
        return reconcile_normal_root(repair, lock, session, &latest, created);
    }
    Ok(paused(
        RepairPause::LostMaintenance,
        &session.failure,
        root_summary(&latest),
        Some(repaired.clone()),
        session.previous_key.clone(),
        Some(session.clone()),
    ))
}

fn finish_ambiguous(
    repair: &Repair<'_>,
    lock: &MaintenanceLock,
    session: &RepairSession,
    repaired: &Resource,
    created: bool,
) -> Result<RepairOutcome, RepairError> {
    let latest = match repair.version.head(None) {
        Ok(Some(snapshot)) => snapshot,
        Err(StoreError::Protocol(error)) => return Err(RepairError::Protocol(error)),
        Ok(None) | Err(_) => return Ok(unconfirmed(lock, session, Some(repaired.clone()))),
    };
    if latest.head.library_id != lock.head.library_id
        || latest.head.generation != lock.head.generation
    {
        return Err(RepairError::GenerationChanged);
    }
    if latest.head.mode == Mode::Normal {
        return reconcile_normal_root(repair, lock, session, &latest, created);
    }
    if latest.head.mode == Mode::Maintenance && is_task(&latest.head, session.task_id) {
        return Ok(unconfirmed(lock, session, Some(repaired.clone())));
    }
    Ok(paused(
        RepairPause::LostMaintenance,
        &session.failure,
        root_summary(&latest),
        Some(repaired.clone()),
        session.previous_key.clone(),
        Some(session.clone()),
    ))
}

pub(super) fn reconcile_normal_root(
    repair: &Repair<'_>,
    lock: &MaintenanceLock,
    session: &RepairSession,
    latest: &Snapshot,
    created: bool,
) -> Result<RepairOutcome, RepairError> {
    let catalog = match Catalog::read(repair.version, latest.clone()) {
        Ok(catalog) => catalog,
        Err(StoreError::Protocol(error)) => return Err(RepairError::Protocol(error)),
        Err(_) => return Ok(unconfirmed(lock, session, None)),
    };
    let records: Vec<&Record> = catalog.records().collect();
    let Some(Record::Resource { resource }) =
        catalog.get(ObjectKey::resource(session.failure.digest))
    else {
        return Ok(stopped(
            RepairStop::ReferenceRevoked,
            &session.failure,
            root_summary(latest),
            None,
            session.previous_key.clone(),
            None,
        ));
    };
    let resource = resource.clone();
    let reference = resource_reference(session.failure.digest, &records);
    if reference != ReferenceState::Referenced {
        return Ok(stopped(
            RepairStop::ReferenceRevoked,
            &session.failure,
            root_summary(latest),
            Some(resource),
            session.previous_key.clone(),
            None,
        ));
    }
    if resource.resource_space_id == session.resource_space_id {
        if !session.failure.matches_resource(&resource) || resource.key() != session.target_key {
            return Err(RepairError::invalid(
                "published repair resource is inconsistent",
            ));
        }
        return match check_remote(repair.content, &resource)? {
            RemoteObjectState::Present => {
                let exit = exit_from_snapshot(lock, latest);
                Ok(outcome(
                    RepairStatus::Repaired { created },
                    &session.failure,
                    root_summary(latest),
                    Some(resource),
                    session.previous_key.clone(),
                    Some(exit),
                    None,
                ))
            }
            _ => Ok(paused(
                RepairPause::CreateUncertain,
                &session.failure,
                root_summary(latest),
                Some(resource),
                session.previous_key.clone(),
                Some(session.clone()),
            )),
        };
    }
    match check_remote(repair.content, &resource)? {
        RemoteObjectState::Present => Ok(outcome(
            RepairStatus::ReusedExisting,
            &session.failure,
            root_summary(latest),
            Some(resource),
            session.previous_key.clone(),
            None,
            None,
        )),
        _ => Ok(paused(
            RepairPause::LostMaintenance,
            &session.failure,
            root_summary(latest),
            Some(resource),
            session.previous_key.clone(),
            Some(session.clone()),
        )),
    }
}

fn unconfirmed(
    lock: &MaintenanceLock,
    session: &RepairSession,
    resource: Option<Resource>,
) -> RepairOutcome {
    paused(
        RepairPause::Unconfirmed,
        &session.failure,
        root_summary(&lock.snapshot()),
        resource,
        session.previous_key.clone(),
        Some(session.clone()),
    )
}
