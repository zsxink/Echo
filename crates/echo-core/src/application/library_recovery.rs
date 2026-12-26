//! Explicit recovery of an existing directory operation, never a new user edit.

use crate::application::ports::{ControlPlanePort, LibraryProjectionPort, ProjectionReplayMode};
use crate::domain::ids::{LibraryRootId, OperationId};
use crate::domain::library::durability::CommitStatus;
use crate::error::Error;

pub struct RetryLibraryOperation<'a> {
    control: &'a dyn ControlPlanePort,
    projection: &'a dyn LibraryProjectionPort,
}

impl<'a> RetryLibraryOperation<'a> {
    #[must_use]
    pub const fn new(
        control: &'a dyn ControlPlanePort,
        projection: &'a dyn LibraryProjectionPort,
    ) -> Self {
        Self {
            control,
            projection,
        }
    }

    /// Recover the committed operation's library and catch the projection up in order.
    ///
    /// # Errors
    /// Rejects an unknown operation, missing adapter or failed recovery/projection.
    pub fn execute(&self, root: LibraryRootId, operation: OperationId) -> Result<(), Error> {
        let durable = self.control.durability().ok_or_else(|| {
            Error::unavailable("library recovery", "directory adapter is not configured")
        })?;
        let status = durable.operation_status(root, operation.as_uuid())?;
        if status.is_none_or(|saved| saved.status == CommitStatus::NotSaved) {
            return Err(Error::conflict(
                "no saved operation exists in the selected library",
            ));
        }
        let replay = durable
            .recover(root)
            .map_err(|error| Error::saved_pending_recovery(operation, error))?;
        self.projection
            .project_library_commits(root, &replay)
            .map_err(|error| Error::saved_pending_projection(operation, error))
    }

    /// Explicit live-session retry, after its owner has verified credentials and
    /// an independent checkpoint. Ordinary recovery deliberately stays offline.
    /// # Errors
    /// Reports directory failures, stale sessions or failed atomic projection.
    pub fn catch_up_sync(
        &self,
        context: crate::domain::library::durability::SyncRecoveryContext,
        sync: &dyn crate::application::ports::LibrarySyncRecoveryPort,
    ) -> Result<crate::domain::library::durability::LibraryProjectionStatus, Error> {
        self.catch_up(context.root)?;
        sync.retry_library_sync_state(context)
    }

    /// Catch up the existing saved prefix without creating a user mutation.
    /// Also works when a saved operation lives in a compacted coverage image.
    /// This is the strict entry used by startup and explicit recovery.
    /// # Errors
    /// Reports unreadable directory evidence or a failed local projection.
    pub fn catch_up(&self, root: LibraryRootId) -> Result<(), Error> {
        let durable = self.control.durability().ok_or_else(|| {
            Error::unavailable("library recovery", "directory adapter is not configured")
        })?;
        self.projection
            .project_library_commits(root, &durable.recover(root)?)
    }

    /// Advance the existing saved prefix from the current projection watermark
    /// for a sync cycle. Unlike [`Self::catch_up`] this is not a verification
    /// boundary: it does not audit already-materialized bytes.
    /// # Errors
    /// Reports unreadable directory evidence or a failed local projection.
    pub fn catch_up_incremental(&self, root: LibraryRootId) -> Result<(), Error> {
        let durable = self.control.durability().ok_or_else(|| {
            Error::unavailable("library recovery", "directory adapter is not configured")
        })?;
        self.projection.project_library_commits(
            root,
            &durable.replay_projection(root, ProjectionReplayMode::Materialize)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::{
        LibraryDurabilityPort, LibraryProjectionPort, LibraryProjectionVerifiedPort,
        ProjectionReplayMode,
    };
    use crate::application::testing::small_fakes::MemoryControlPlane;
    use crate::domain::library::durability::{ChangeOrigin, LibraryBatch, LibraryReplay};
    use crate::domain::library::LibraryId;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Projection {
        received: Mutex<Vec<std::sync::Arc<LibraryReplay>>>,
        fail: bool,
    }

    impl LibraryProjectionPort for Projection {
        fn projection_status(
            &self,
            _: LibraryRootId,
        ) -> Result<crate::domain::library::durability::LibraryProjectionStatus, Error> {
            Ok(crate::domain::library::durability::LibraryProjectionStatus::default())
        }
        fn read_recovery_records(
            &self,
            _: LibraryRootId,
        ) -> Result<crate::domain::library::durability::LibraryRecoveryRecords, Error> {
            Ok(crate::domain::library::durability::LibraryRecoveryRecords::default())
        }
        fn project_library_commits(
            &self,
            _: LibraryRootId,
            replay: &std::sync::Arc<LibraryReplay>,
        ) -> Result<(), Error> {
            self.received
                .lock()
                .unwrap()
                .push(std::sync::Arc::clone(replay));
            if self.fail {
                Err(Error::conflict("scripted projection failure"))
            } else {
                Ok(())
            }
        }
    }

    impl LibraryProjectionVerifiedPort for Projection {
        fn project_verified_library_suffix(
            &self,
            root: LibraryRootId,
            replay: &std::sync::Arc<LibraryReplay>,
        ) -> Result<(), Error> {
            self.project_library_commits(root, replay)
        }
    }

    #[test]
    fn sync_cycle_catch_up_is_incremental_while_explicit_recovery_stays_strict() {
        let root = LibraryRootId::new();
        let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
        let control = MemoryControlPlane::new();
        control
            .commit(
                root,
                &LibraryBatch::new(
                    uuid::Uuid::new_v4(),
                    library,
                    ChangeOrigin::LocalEdit,
                    vec![],
                ),
            )
            .unwrap();
        let projection = Projection::default();
        let retry = RetryLibraryOperation::new(&control, &projection);

        retry.catch_up_incremental(root).unwrap();
        assert_eq!(
            control.replay_modes(),
            vec![ProjectionReplayMode::Materialize]
        );
        assert_eq!(
            control.recover_calls(),
            0,
            "the sync cycle must not strict-recover"
        );

        retry.catch_up(root).unwrap();
        assert_eq!(
            control.recover_calls(),
            1,
            "explicit recovery remains the strict boundary"
        );
    }

    #[test]
    fn library_durability_retry_unknown_operation_never_projects() {
        let control = MemoryControlPlane::new();
        let projection = Projection::default();
        assert!(RetryLibraryOperation::new(&control, &projection)
            .execute(LibraryRootId::new(), OperationId::new())
            .is_err());
        assert!(projection.received.lock().unwrap().is_empty());
    }

    #[test]
    fn library_durability_retry_catches_up_all_saved_operations_without_new_commits() {
        let root = LibraryRootId::new();
        let library = LibraryId::from_uuid(uuid::Uuid::new_v4());
        let operation = OperationId::new();
        let control = MemoryControlPlane::new();
        for id in [uuid::Uuid::new_v4(), operation.as_uuid()] {
            control
                .commit(
                    root,
                    &LibraryBatch::new(id, library, ChangeOrigin::LocalEdit, vec![]),
                )
                .unwrap();
        }
        let projection = Projection::default();
        let retry = RetryLibraryOperation::new(&control, &projection);
        retry.execute(root, operation).unwrap();
        retry.execute(root, operation).unwrap();
        let received = projection.received.lock().unwrap();
        assert_eq!(received.len(), 2);
        assert_eq!(received[0], received[1]);
        assert_eq!(received[0].commits.len(), 2);
        assert_eq!(received[0].commits[0].library_commit_seq, 1);
        assert_eq!(
            received[0].commits[1].batch.operation_id,
            operation.as_uuid()
        );
        assert_eq!(control.recover(root).unwrap(), received[0]);
    }

    #[test]
    fn library_durability_retry_projection_failure_keeps_original_identity() {
        let root = LibraryRootId::new();
        let operation = OperationId::new();
        let control = MemoryControlPlane::new();
        control
            .commit(
                root,
                &LibraryBatch::new(
                    operation.as_uuid(),
                    LibraryId::from_uuid(uuid::Uuid::new_v4()),
                    ChangeOrigin::LocalEdit,
                    vec![],
                ),
            )
            .unwrap();
        let projection = Projection {
            fail: true,
            ..Projection::default()
        };
        let error = RetryLibraryOperation::new(&control, &projection)
            .execute(root, operation)
            .unwrap_err();
        assert!(
            matches!(error, Error::LibrarySavedPending { operation: saved, stage: crate::error::LibraryPersistenceStage::Projection, .. } if saved == operation)
        );
        assert_eq!(control.recover(root).unwrap().commits.len(), 1);
    }
}
