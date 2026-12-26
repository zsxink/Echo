//! Locked repair execution, result reconciliation, resume and abandonment.
//! The flow only uses `VersionStore`, `ContentStore` and `LocalOriginalSource`;
//! it never holds a delete-capable port and never lists the bucket.
use super::check::{check_remote, check_source};
use super::reconcile::{reconcile_normal_root, reconcile_publish};
use super::support::{
    exit_from_snapshot, is_task, lock_from, map_maintenance, outcome, outcome_from_action, paused,
    pending, release, stopped,
};
use super::{
    summary_from_exit, Repair, RepairError, RepairOutcome, RepairPause, RepairSession,
    RepairSource, RepairStatus,
};
use crate::application::object_store::maintenance::lock::{
    acquire_lock, LockCheck, MaintenanceLock,
};
use crate::application::object_store::maintenance::{root_summary, MaintenanceError};
use crate::application::object_store::plan::Change;
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::{Snapshot, StoreError};
use crate::domain::object_store::repair::{
    decide, resource_reference, ReferenceState, RemoteObjectState, RepairAction, RepairPending,
    RepairStop, SourceState,
};
use crate::domain::object_store::{MaintenancePurpose, Mode, ObjectKey, Record, Resource};

enum Precheck {
    Outcome(Box<RepairOutcome>),
    Ready(Resource),
}

#[allow(clippy::too_many_lines)] // One cohesive retry and lock-acquisition loop.
pub(super) fn run(
    repair: &Repair<'_>,
    session: &RepairSession,
    source: Option<&RepairSource>,
) -> Result<RepairOutcome, RepairError> {
    let mut active = session.clone();
    let mut attempts = 0u8;
    loop {
        attempts += 1;
        if attempts > 6 {
            return Err(RepairError::StaleRoot);
        }
        let current = repair.version.head(None)?.ok_or(RepairError::MissingRoot)?;
        let failure = active.failure.clone();
        if current.head.library_id != failure.library_id
            || current.head.generation != failure.generation
        {
            return Err(RepairError::GenerationChanged);
        }
        if current.head.mode == Mode::Maintenance {
            if is_task(&current.head, active.task_id) {
                let lock = lock_from(&current, &active);
                return continue_locked(repair, &lock, &active, source);
            }
            return Ok(stopped(
                RepairStop::MaintenanceActive,
                &failure,
                root_summary(&current),
                None,
                active.previous_key,
                None,
            ));
        }
        if current.head.mode != Mode::Normal {
            return Err(RepairError::NotNormal);
        }
        if current.head.version < failure.root_version {
            return Ok(pending(
                RepairPending::VersionUnknown,
                &failure,
                root_summary(&current),
                None,
                active.previous_key,
                None,
            ));
        }
        let resource = match precheck(repair, &current, &active, source)? {
            Precheck::Outcome(outcome) => return Ok(*outcome),
            Precheck::Ready(resource) => resource,
        };
        if resource.resource_space_id == active.resource_space_id {
            return Ok(paused(
                RepairPause::CreateUncertain,
                &failure,
                root_summary(&current),
                Some(resource),
                active.previous_key.clone(),
                Some(active),
            ));
        }
        if resource.key() != active.previous_key {
            active = RepairSession::new(
                active.task_id,
                &failure,
                active.resource_space_id,
                resource.key(),
            )?;
        }
        let candidate = current
            .head
            .enter_maintenance(active.task_id, MaintenancePurpose::Repair)?;
        match acquire_lock(
            repair.version,
            &current,
            active.task_id,
            MaintenancePurpose::Repair,
        ) {
            Ok(lock) => return continue_locked(repair, &lock, &active, source),
            Err(MaintenanceError::StaleRoot | MaintenanceError::RecoveryRequired) => {}
            Err(MaintenanceError::GenerationChanged) => return Err(RepairError::GenerationChanged),
            Err(MaintenanceError::Store(StoreError::Unknown)) => {
                let latest = repair.version.head(None)?.ok_or(RepairError::MissingRoot)?;
                if latest.head == candidate {
                    let lock = lock_from(&latest, &active);
                    return continue_locked(repair, &lock, &active, source);
                }
                if latest.head.library_id != failure.library_id
                    || latest.head.generation != failure.generation
                {
                    return Err(RepairError::GenerationChanged);
                }
                if latest.head.mode == Mode::Maintenance && !is_task(&latest.head, active.task_id) {
                    return Ok(stopped(
                        RepairStop::MaintenanceActive,
                        &failure,
                        root_summary(&latest),
                        None,
                        active.previous_key,
                        None,
                    ));
                }
            }
            Err(MaintenanceError::Store(error)) => return Err(RepairError::Store(error)),
            Err(error) => return Err(map_maintenance(error)),
        }
    }
}

fn precheck(
    repair: &Repair<'_>,
    snapshot: &Snapshot,
    session: &RepairSession,
    source: Option<&RepairSource>,
) -> Result<Precheck, RepairError> {
    let failure = &session.failure;
    let root = root_summary(snapshot);
    let catalog = Catalog::read(repair.version, snapshot.clone())?;
    let records: Vec<&Record> = catalog.records().collect();
    let Some(Record::Resource { resource }) = catalog.get(ObjectKey::resource(failure.digest))
    else {
        return Ok(Precheck::Outcome(Box::new(stopped(
            RepairStop::NotIndexed,
            failure,
            root,
            None,
            session.previous_key.clone(),
            None,
        ))));
    };
    let resource = resource.clone();
    let previous_key = resource.key();
    if !failure.matches_resource(&resource) {
        return Err(RepairError::invalid(
            "repair failure contradicts the published resource length",
        ));
    }
    let reference = resource_reference(failure.digest, &records);
    if reference != ReferenceState::Referenced {
        return Ok(Precheck::Outcome(Box::new(stopped(
            RepairStop::ReferenceRevoked,
            failure,
            root,
            Some(resource),
            session.previous_key.clone(),
            None,
        ))));
    }
    let remote = check_remote(repair.content, &resource)?;
    if resource.resource_space_id == session.resource_space_id {
        return if remote == RemoteObjectState::Present {
            Ok(Precheck::Outcome(Box::new(outcome(
                RepairStatus::ReusedExisting,
                failure,
                root,
                Some(resource),
                previous_key,
                None,
                None,
            ))))
        } else {
            Ok(Precheck::Outcome(Box::new(paused(
                RepairPause::CreateUncertain,
                failure,
                root,
                Some(resource),
                session.previous_key.clone(),
                Some(session.clone()),
            ))))
        };
    }
    let source_state = check_source(
        repair.originals,
        repair.root,
        source.map(|value| &value.path),
        &resource,
    );
    match decide(reference, remote, source_state) {
        RepairAction::Repair => Ok(Precheck::Ready(resource)),
        action => Ok(Precheck::Outcome(Box::new(outcome_from_action(
            action,
            failure,
            root,
            Some(resource),
            session.previous_key.clone(),
        )))),
    }
}

#[allow(clippy::too_many_lines)] // One cohesive locked state machine.
pub(super) fn continue_locked(
    repair: &Repair<'_>,
    lock: &MaintenanceLock,
    session: &RepairSession,
    source: Option<&RepairSource>,
) -> Result<RepairOutcome, RepairError> {
    let latest = repair.version.head(None)?.ok_or(RepairError::MissingRoot)?;
    if let Err(check) = lock.verify(&latest) {
        return match check {
            LockCheck::GenerationChanged => Err(RepairError::GenerationChanged),
            LockCheck::RootChanged => reconcile_normal_root(repair, lock, session, &latest, false),
        };
    }
    let mut catalog = Catalog::read(repair.version, lock.snapshot())?;
    let records: Vec<&Record> = catalog.records().collect();
    let Some(Record::Resource { resource }) =
        catalog.get(ObjectKey::resource(session.failure.digest))
    else {
        let exit = release(repair, lock, session.resource_space_id)?;
        return Ok(stopped(
            RepairStop::NotIndexed,
            &session.failure,
            summary_from_exit(&exit, &session.failure),
            None,
            session.previous_key.clone(),
            Some(exit),
        ));
    };
    let resource = resource.clone();
    let previous_key = resource.key();
    if !session.failure.matches_resource(&resource) {
        let _ = release(repair, lock, session.resource_space_id);
        return Err(RepairError::invalid(
            "repair failure contradicts the locked resource length",
        ));
    }
    let reference = resource_reference(session.failure.digest, &records);
    if reference != ReferenceState::Referenced {
        let exit = release(repair, lock, session.resource_space_id)?;
        return Ok(stopped(
            RepairStop::ReferenceRevoked,
            &session.failure,
            summary_from_exit(&exit, &session.failure),
            Some(resource),
            session.previous_key.clone(),
            Some(exit),
        ));
    }
    let remote = check_remote(repair.content, &resource)?;
    match remote {
        RemoteObjectState::Present => {
            let exit = release(repair, lock, session.resource_space_id)?;
            return Ok(outcome(
                RepairStatus::ReusedExisting,
                &session.failure,
                summary_from_exit(&exit, &session.failure),
                Some(resource),
                previous_key,
                Some(exit),
                None,
            ));
        }
        RemoteObjectState::Denied | RemoteObjectState::Unavailable | RemoteObjectState::Unknown => {
            let pending_reason = match remote {
                RemoteObjectState::Denied => RepairPending::PermissionDenied,
                RemoteObjectState::Unknown => RepairPending::RemoteUnknown,
                _ => RepairPending::RemoteUnavailable,
            };
            let exit = release(repair, lock, session.resource_space_id)?;
            return Ok(pending(
                pending_reason,
                &session.failure,
                summary_from_exit(&exit, &session.failure),
                Some(resource),
                previous_key,
                Some(exit),
            ));
        }
        RemoteObjectState::Missing | RemoteObjectState::Corrupt => {}
    }
    let source_state = check_source(
        repair.originals,
        repair.root,
        source.map(|value| &value.path),
        &resource,
    );
    if source_state != SourceState::Present {
        let pending_reason = match source_state {
            SourceState::Missing => RepairPending::NoTrustedSource,
            SourceState::Mismatch => RepairPending::SourceMismatch,
            SourceState::Unavailable | SourceState::Present => RepairPending::SourceUnavailable,
        };
        let exit = release(repair, lock, session.resource_space_id)?;
        return Ok(pending(
            pending_reason,
            &session.failure,
            summary_from_exit(&exit, &session.failure),
            Some(resource),
            previous_key,
            Some(exit),
        ));
    }
    let target = Resource {
        resource_space_id: session.resource_space_id,
        ..resource.clone()
    };
    if target.key() != session.target_key || target.key() == previous_key {
        let _ = release(repair, lock, session.resource_space_id);
        return Err(RepairError::invalid("reserved repair key is not fresh"));
    }
    let mut created = false;
    match check_remote(repair.content, &target)? {
        RemoteObjectState::Present => {}
        RemoteObjectState::Missing => {
            let Some(path) = source.map(|value| &value.path) else {
                let exit = release(repair, lock, session.resource_space_id)?;
                return Ok(pending(
                    RepairPending::NoTrustedSource,
                    &session.failure,
                    summary_from_exit(&exit, &session.failure),
                    Some(resource),
                    previous_key,
                    Some(exit),
                ));
            };
            let Some(mut reader) = repair.originals.open(repair.root, path).ok().flatten() else {
                let exit = release(repair, lock, session.resource_space_id)?;
                return Ok(pending(
                    RepairPending::SourceUnavailable,
                    &session.failure,
                    summary_from_exit(&exit, &session.failure),
                    Some(resource),
                    previous_key,
                    Some(exit),
                ));
            };
            match repair.content.create(&target, reader.as_mut()) {
                Ok(_) => {
                    created = true;
                    match check_remote(repair.content, &target)? {
                        RemoteObjectState::Present => {}
                        _ => {
                            return Ok(paused(
                                RepairPause::CreateUncertain,
                                &session.failure,
                                root_summary(&lock.snapshot()),
                                Some(resource),
                                previous_key,
                                Some(session.clone()),
                            ));
                        }
                    }
                }
                Err(StoreError::Denied) => {
                    return Ok(paused(
                        RepairPause::PermissionDenied,
                        &session.failure,
                        root_summary(&lock.snapshot()),
                        Some(resource),
                        previous_key,
                        Some(session.clone()),
                    ));
                }
                Err(StoreError::Invalid) => {
                    let exit = release(repair, lock, session.resource_space_id)?;
                    return Ok(pending(
                        RepairPending::SourceMismatch,
                        &session.failure,
                        summary_from_exit(&exit, &session.failure),
                        Some(resource),
                        previous_key,
                        Some(exit),
                    ));
                }
                Err(
                    StoreError::Changed
                    | StoreError::Unknown
                    | StoreError::Unavailable
                    | StoreError::Cancelled,
                ) => match check_remote(repair.content, &target)? {
                    RemoteObjectState::Present => {}
                    _ => {
                        return Ok(paused(
                            RepairPause::CreateUncertain,
                            &session.failure,
                            root_summary(&lock.snapshot()),
                            Some(resource),
                            previous_key,
                            Some(session.clone()),
                        ));
                    }
                },
                Err(error) => return Err(RepairError::Store(error)),
            }
        }
        RemoteObjectState::Denied => {
            return Ok(paused(
                RepairPause::PermissionDenied,
                &session.failure,
                root_summary(&lock.snapshot()),
                Some(resource),
                previous_key,
                Some(session.clone()),
            ));
        }
        RemoteObjectState::Corrupt
        | RemoteObjectState::Unavailable
        | RemoteObjectState::Unknown => {
            return Ok(paused(
                RepairPause::CreateUncertain,
                &session.failure,
                root_summary(&lock.snapshot()),
                Some(resource),
                previous_key,
                Some(session.clone()),
            ));
        }
    }
    let next = lock
        .head
        .exit_maintenance_with_space(session.resource_space_id)?;
    let repaired = Resource {
        resource_space_id: session.resource_space_id,
        ..resource
    };
    let prepared = catalog.prepare(
        repair.version,
        next,
        [Change::Put(Box::new(Record::Resource {
            resource: repaired.clone(),
        }))],
    )?;
    let candidate = prepared.candidate().clone();
    match prepared.publish(&mut catalog, repair.version) {
        Ok(()) => {
            let snapshot = catalog.snapshot().clone();
            let exit = exit_from_snapshot(lock, &snapshot);
            Ok(outcome(
                RepairStatus::Repaired { created },
                &session.failure,
                root_summary(&snapshot),
                Some(repaired),
                previous_key,
                Some(exit),
                None,
            ))
        }
        Err(error) => {
            reconcile_publish(repair, lock, session, &candidate, &repaired, created, error)
        }
    }
}
