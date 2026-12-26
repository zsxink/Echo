//! Exclusive by-library and by-digest repair. Inspection is read-only; the
//! confirmed path reuses the existing maintenance lock, creates only in a
//! reserved fresh resource space and atomically switches the resource record
//! with the lock's `ETag`. It never sends delete requests and does not depend
//! on cleanup preflight.
mod check;
mod execute;
mod reconcile;
mod resume;
mod support;

use crate::application::object_store::maintenance::{root_summary, RootSummary};
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::{
    ContentStore, LocalOriginalSource, StoreError, VersionStore,
};
use crate::domain::library::LibraryRelativePath;
use crate::domain::object_store::repair::{decide, resource_reference};
pub use crate::domain::object_store::repair::{
    ReferenceState, RemoteObjectState, RepairAction, RepairFailure, RepairPending, RepairReason,
    RepairSession, RepairStop, SourceState,
};
use crate::domain::object_store::{Head, Mode, ObjectKey, ProtocolError, Record, Resource};
use crate::LibraryRootId;
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepairSource {
    pub path: LibraryRelativePath,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepairInspection {
    pub failure: RepairFailure,
    pub root: RootSummary,
    pub resource: Option<Resource>,
    pub reference: ReferenceState,
    pub remote: RemoteObjectState,
    pub source: SourceState,
    pub action: RepairAction,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepairPause {
    PermissionDenied,
    LostMaintenance,
    RootChanged,
    Unconfirmed,
    CreateUncertain,
    RemoteUnavailable,
    SourceChanged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepairStatus {
    ReusedExisting,
    Repaired { created: bool },
    Pending(RepairPending),
    Stopped(RepairStop),
    Paused(RepairPause),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepairOutcome {
    pub status: RepairStatus,
    pub failure: RepairFailure,
    pub root: RootSummary,
    pub resource: Option<Resource>,
    pub previous_key: String,
    pub exit: Option<super::MaintenanceExit>,
    pub session: Option<RepairSession>,
}

impl RepairOutcome {
    fn from_inspection(inspection: &RepairInspection, session: Option<RepairSession>) -> Self {
        let status = match inspection.action {
            RepairAction::ReuseExisting => RepairStatus::ReusedExisting,
            RepairAction::Repair => RepairStatus::Pending(RepairPending::NoTrustedSource),
            RepairAction::Pending(pending) => RepairStatus::Pending(pending),
            RepairAction::Stop(stop) => RepairStatus::Stopped(stop),
        };
        Self {
            status,
            failure: inspection.failure.clone(),
            root: inspection.root.clone(),
            resource: inspection.resource.clone(),
            previous_key: inspection
                .resource
                .as_ref()
                .map_or_else(|| inspection.failure.physical_key.clone(), Resource::key),
            exit: None,
            session,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RepairError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error("invalid repair request: {message}")]
    Invalid { message: String },
    #[error("repair requires a completed normal root")]
    NotNormal,
    #[error("another maintenance task is active")]
    MaintenanceActive,
    #[error("generation changed; recheck the catalog before continuing")]
    GenerationChanged,
    #[error("the root changed; recheck the latest root")]
    StaleRoot,
    #[error("no published root exists")]
    MissingRoot,
}

impl RepairError {
    pub(super) fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
        }
    }
}

pub struct Repair<'a> {
    pub version: &'a dyn VersionStore,
    pub content: &'a dyn ContentStore,
    pub originals: &'a dyn LocalOriginalSource,
    pub root: LibraryRootId,
}

impl Repair<'_> {
    /// Read the latest root and resource record, then verify the actual object
    /// and local source for the single named digest. No write is issued.
    ///
    /// # Errors
    /// Rejects an invalid failure context, a missing or non-normal root and a
    /// damaged catalog. Expected anomaly decisions are returned in `action`.
    pub fn inspect(
        &self,
        failure: &RepairFailure,
        source: Option<&RepairSource>,
    ) -> Result<RepairInspection, RepairError> {
        failure.validate()?;
        let snapshot = self.version.head(None)?.ok_or(RepairError::MissingRoot)?;
        let root = root_summary(&snapshot);
        let empty = |action, reference, remote, source_state| RepairInspection {
            failure: failure.clone(),
            root: root.clone(),
            resource: None,
            reference,
            remote,
            source: source_state,
            action,
        };
        if snapshot.head.library_id != failure.library_id
            || snapshot.head.generation != failure.generation
        {
            return Ok(empty(
                RepairAction::Stop(RepairStop::GenerationChanged),
                ReferenceState::NotIndexed,
                RemoteObjectState::Unknown,
                SourceState::Unavailable,
            ));
        }
        if snapshot.head.version < failure.root_version {
            return Ok(empty(
                RepairAction::Pending(RepairPending::VersionUnknown),
                ReferenceState::NotIndexed,
                RemoteObjectState::Unknown,
                SourceState::Unavailable,
            ));
        }
        match snapshot.head.mode {
            Mode::Maintenance => {
                return Ok(empty(
                    RepairAction::Stop(RepairStop::MaintenanceActive),
                    ReferenceState::NotIndexed,
                    RemoteObjectState::Unknown,
                    SourceState::Unavailable,
                ));
            }
            Mode::Normal => {}
            Mode::Initializing => return Err(RepairError::NotNormal),
        }
        let catalog = Catalog::read(self.version, snapshot)?;
        let records: Vec<&Record> = catalog.records().collect();
        let Some(Record::Resource { resource }) = catalog.get(ObjectKey::resource(failure.digest))
        else {
            return Ok(empty(
                RepairAction::Stop(RepairStop::NotIndexed),
                ReferenceState::NotIndexed,
                RemoteObjectState::Unknown,
                SourceState::Unavailable,
            ));
        };
        let resource = resource.clone();
        if !failure.matches_resource(&resource) {
            return Err(RepairError::invalid(
                "repair failure contradicts the published resource length",
            ));
        }
        let reference = resource_reference(failure.digest, &records);
        if reference != ReferenceState::Referenced {
            return Ok(RepairInspection {
                failure: failure.clone(),
                root,
                resource: Some(resource),
                reference,
                remote: RemoteObjectState::Unknown,
                source: SourceState::Unavailable,
                action: RepairAction::Stop(RepairStop::ReferenceRevoked),
            });
        }
        let remote = check::check_remote(self.content, &resource)?;
        let source_state = check::check_source(
            self.originals,
            self.root,
            source.map(|value| &value.path),
            &resource,
        );
        let action = decide(reference, remote, source_state);
        Ok(RepairInspection {
            failure: failure.clone(),
            root,
            resource: Some(resource),
            reference,
            remote,
            source: source_state,
            action,
        })
    }

    /// Execute one user-confirmed repair. The latest root, reference, anomaly
    /// and source are rechecked before and under the exclusive repair lock.
    ///
    /// # Errors
    /// Refuses invalid contexts, lost generation/root conditions and transport
    /// failures. Recoverable states are returned as a [`RepairOutcome`].
    pub fn confirm(
        &self,
        inspection: &RepairInspection,
        source: Option<&RepairSource>,
    ) -> Result<RepairOutcome, RepairError> {
        inspection.failure.validate()?;
        if inspection.action != RepairAction::Repair {
            return Ok(RepairOutcome::from_inspection(inspection, None));
        }
        let fresh = self.inspect(&inspection.failure, source)?;
        if fresh.action != RepairAction::Repair {
            return Ok(RepairOutcome::from_inspection(&fresh, None));
        }
        let resource = fresh
            .resource
            .as_ref()
            .ok_or_else(|| RepairError::invalid("repair resource is absent"))?;
        let task_id = Uuid::new_v4();
        let space = reserve_space(&fresh.root, &fresh.failure, resource);
        let session = RepairSession::new(task_id, &fresh.failure, space, resource.key())?;
        execute::run(self, &session, source)
    }

    /// Continue an interrupted repair under its original task identity. The
    /// root must still hold the matching repair lock, or the repair must
    /// already be effective in the reserved resource space.
    ///
    /// # Errors
    /// Rejects invalid sessions, generation changes and transport failures.
    pub fn resume(
        &self,
        session: &RepairSession,
        source: Option<&RepairSource>,
    ) -> Result<RepairOutcome, RepairError> {
        session.validate()?;
        resume::resume(self, session, source)
    }

    /// Explicitly abandon an active repair lock using another fresh resource
    /// space. Objects created in the reserved space stay unpublished for
    /// explicit cleanup; nothing is deleted.
    ///
    /// # Errors
    /// Rejects a session that is not the active repair task.
    pub fn abandon(&self, session: &RepairSession) -> Result<super::MaintenanceExit, RepairError> {
        session.validate()?;
        resume::abandon(self, session)
    }
}

fn reserve_space(root: &RootSummary, failure: &RepairFailure, resource: &Resource) -> Uuid {
    let previous = resource.resource_space_id;
    let mut space = Head::fresh_resource_space_id(root.resource_space_id);
    while space == root.resource_space_id || space == previous || space == failure_space(failure) {
        space = Head::fresh_resource_space_id(root.resource_space_id);
    }
    space
}

fn failure_space(failure: &RepairFailure) -> Uuid {
    match crate::domain::object_store::maintenance::parse_key(&failure.physical_key) {
        crate::domain::object_store::maintenance::ProtocolKey::Blob { space, .. } => space,
        _ => Uuid::nil(),
    }
}

pub(super) fn summary_from_exit(
    exit: &super::MaintenanceExit,
    failure: &RepairFailure,
) -> RootSummary {
    RootSummary {
        library_id: failure.library_id,
        generation: failure.generation,
        version: exit.version,
        publish_id: exit.publish_id,
        resource_space_id: exit.resource_space_id,
        mode: Mode::Normal,
        maintenance: None,
        token: exit.token.clone(),
    }
}
