//! Resume and explicit abandonment of an exclusive repair task.
use super::check::check_remote;
use super::execute::continue_locked;
use super::support::{
    fresh_exit_space, is_task, lock_from, map_maintenance, outcome, paused, pending, release,
    stopped,
};
use super::{
    summary_from_exit, Repair, RepairError, RepairOutcome, RepairPause, RepairSession,
    RepairSource, RepairStatus,
};
use crate::application::object_store::maintenance::lock::publish_exit_with_space;
use crate::application::object_store::maintenance::{root_summary, MaintenanceExit};
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::{Snapshot, StoreError};
use crate::domain::object_store::maintenance::{parse_key, ProtocolKey};
use crate::domain::object_store::repair::{
    resource_reference, ReferenceState, RemoteObjectState, RepairPending, RepairStop,
};
use crate::domain::object_store::{MaintenancePurpose, Mode, ObjectKey, Record, Resource};
use uuid::Uuid;

#[allow(clippy::too_many_lines)] // One cohesive resume decision over root modes.
pub(super) fn resume(
    repair: &Repair<'_>,
    session: &RepairSession,
    source: Option<&RepairSource>,
) -> Result<RepairOutcome, RepairError> {
    let latest = repair.version.head(None)?.ok_or(RepairError::MissingRoot)?;
    let failure = &session.failure;
    if latest.head.library_id != failure.library_id || latest.head.generation != failure.generation
    {
        return Err(RepairError::GenerationChanged);
    }
    if latest.head.version < failure.root_version {
        return Ok(pending(
            RepairPending::VersionUnknown,
            failure,
            root_summary(&latest),
            None,
            session.previous_key.clone(),
            None,
        ));
    }
    if latest.head.mode == Mode::Maintenance {
        if !is_task(&latest.head, session.task_id) {
            return Ok(paused(
                RepairPause::LostMaintenance,
                failure,
                root_summary(&latest),
                None,
                session.previous_key.clone(),
                Some(session.clone()),
            ));
        }
        if let Some((resource, reference)) = reserved_resource(repair, &latest, session)? {
            if reference != ReferenceState::Referenced {
                let lock = lock_from(&latest, session);
                let exit = release(repair, &lock, session.resource_space_id)?;
                return Ok(stopped(
                    RepairStop::ReferenceRevoked,
                    failure,
                    summary_from_exit(&exit, failure),
                    Some(resource),
                    session.previous_key.clone(),
                    Some(exit),
                ));
            }
            if check_remote(repair.content, &resource)? != RemoteObjectState::Present {
                return Ok(paused(
                    RepairPause::CreateUncertain,
                    failure,
                    root_summary(&latest),
                    Some(resource),
                    session.previous_key.clone(),
                    Some(session.clone()),
                ));
            }
            let exit = publish_exit_with_space(
                repair.version,
                &latest.head,
                &latest.token,
                session.task_id,
                MaintenancePurpose::Repair,
                session.resource_space_id,
            )
            .map_err(map_maintenance)?;
            return Ok(outcome(
                RepairStatus::Repaired { created: false },
                failure,
                summary_from_exit(&exit, failure),
                Some(resource),
                session.previous_key.clone(),
                Some(exit),
                None,
            ));
        }
        let lock = lock_from(&latest, session);
        return continue_locked(repair, &lock, session, source);
    }
    if latest.head.mode != Mode::Normal {
        return Err(RepairError::NotNormal);
    }
    let catalog = match Catalog::read(repair.version, latest.clone()) {
        Ok(catalog) => catalog,
        Err(StoreError::Protocol(error)) => return Err(RepairError::Protocol(error)),
        Err(_) => {
            return Ok(paused(
                RepairPause::Unconfirmed,
                failure,
                root_summary(&latest),
                None,
                session.previous_key.clone(),
                Some(session.clone()),
            ));
        }
    };
    let records: Vec<&Record> = catalog.records().collect();
    let Some(Record::Resource { resource }) = catalog.get(ObjectKey::resource(failure.digest))
    else {
        return Ok(stopped(
            RepairStop::ReferenceRevoked,
            failure,
            root_summary(&latest),
            None,
            session.previous_key.clone(),
            None,
        ));
    };
    let resource = resource.clone();
    if resource_reference(failure.digest, &records) != ReferenceState::Referenced {
        return Ok(stopped(
            RepairStop::ReferenceRevoked,
            failure,
            root_summary(&latest),
            Some(resource),
            session.previous_key.clone(),
            None,
        ));
    }
    if resource.resource_space_id == session.resource_space_id {
        if !failure.matches_resource(&resource) || resource.key() != session.target_key {
            return Err(RepairError::invalid(
                "published repair resource is inconsistent",
            ));
        }
        return match check_remote(repair.content, &resource)? {
            RemoteObjectState::Present => {
                let exit = effective_exit(&latest, session);
                Ok(outcome(
                    RepairStatus::Repaired { created: false },
                    failure,
                    root_summary(&latest),
                    Some(resource),
                    session.previous_key.clone(),
                    Some(exit),
                    None,
                ))
            }
            _ => Ok(paused(
                RepairPause::CreateUncertain,
                failure,
                root_summary(&latest),
                Some(resource),
                session.previous_key.clone(),
                Some(session.clone()),
            )),
        };
    }
    match check_remote(repair.content, &resource)? {
        RemoteObjectState::Present => Ok(outcome(
            RepairStatus::ReusedExisting,
            failure,
            root_summary(&latest),
            Some(resource),
            session.previous_key.clone(),
            None,
            None,
        )),
        _ => Ok(paused(
            RepairPause::LostMaintenance,
            failure,
            root_summary(&latest),
            Some(resource),
            session.previous_key.clone(),
            Some(session.clone()),
        )),
    }
}

pub(super) fn abandon(
    repair: &Repair<'_>,
    session: &RepairSession,
) -> Result<MaintenanceExit, RepairError> {
    let latest = repair.version.head(None)?.ok_or(RepairError::MissingRoot)?;
    if latest.head.library_id != session.failure.library_id
        || latest.head.generation != session.failure.generation
    {
        return Err(RepairError::GenerationChanged);
    }
    if latest.head.mode != Mode::Maintenance {
        return Err(RepairError::invalid("repair task is not active"));
    }
    if !is_task(&latest.head, session.task_id) {
        return Err(RepairError::MaintenanceActive);
    }
    let space = fresh_exit_space(&latest.head, session.resource_space_id);
    publish_exit_with_space(
        repair.version,
        &latest.head,
        &latest.token,
        session.task_id,
        MaintenancePurpose::Repair,
        space,
    )
    .map_err(map_maintenance)
}

pub(super) fn reserved_resource(
    repair: &Repair<'_>,
    snapshot: &Snapshot,
    session: &RepairSession,
) -> Result<Option<(Resource, ReferenceState)>, RepairError> {
    let catalog = Catalog::read(repair.version, snapshot.clone())?;
    let records: Vec<&Record> = catalog.records().collect();
    let reference = resource_reference(session.failure.digest, &records);
    Ok(catalog
        .get(ObjectKey::resource(session.failure.digest))
        .and_then(|record| match record {
            Record::Resource { resource }
                if resource.resource_space_id == session.resource_space_id =>
            {
                Some((resource.clone(), reference))
            }
            _ => None,
        }))
}

pub(super) fn effective_exit(snapshot: &Snapshot, session: &RepairSession) -> MaintenanceExit {
    let previous = match parse_key(&session.previous_key) {
        ProtocolKey::Blob { space, .. } => space,
        _ => Uuid::nil(),
    };
    MaintenanceExit {
        task_id: session.task_id,
        purpose: MaintenancePurpose::Repair,
        previous_resource_space_id: previous,
        resource_space_id: snapshot.head.resource_space_id,
        publish_id: snapshot.head.publish_id,
        version: snapshot.head.version,
        token: snapshot.token.clone(),
    }
}
