//! Recover a stable saved operation without repeating its original create/edit.

use crate::ipc::library_recovery::LibraryRecoveryStatusDto;
use echo_core::application::library_recovery::RetryLibraryOperation;
use echo_core::application::local_activity::ActivityKind;
use echo_core::domain::ids::{LibraryRootId, OperationId};
use echo_core::error::Error;

use super::AppServices;

impl AppServices {
    /// Retry only the existing operation in the expected active library.
    ///
    /// # Errors
    /// Rejects a stale root, active scan, unknown operation or failed replay.
    pub fn retry_library_operation(
        &self,
        root: LibraryRootId,
        operation: OperationId,
    ) -> Result<(), Error> {
        let _activity = self.deps.activity.enter(ActivityKind::Recovery)?;
        self.require_recovery_root(root)?;
        if self.supervisor.is_scanning(root) {
            return Err(Error::conflict("library scan is running"));
        }
        let history = self.deps.history.as_ref().ok_or_else(|| {
            Error::unavailable("library recovery", "projection adapter is not configured")
        })?;
        RetryLibraryOperation::new(self.deps.control.as_ref(), history.as_ref())
            .execute(root, operation)
    }

    /// Read directory coverage and unresolved local projection evidence.
    /// # Errors
    /// Rejects a stale root or unreadable recovery evidence.
    pub fn library_recovery_status(
        &self,
        root: LibraryRootId,
    ) -> Result<LibraryRecoveryStatusDto, Error> {
        let _activity = self.deps.activity.enter(ActivityKind::Recovery)?;
        let active_root = self.require_recovery_root(root)?;
        let history = self.deps.history.as_ref().ok_or_else(|| {
            Error::unavailable("library recovery", "projection adapter is not configured")
        })?;
        let durable = self.deps.control.durability().ok_or_else(|| {
            Error::unavailable("library recovery", "directory adapter is not configured")
        })?;
        // Status is a read-only diagnostic: read the durable marker head
        // without strict recovery, byte audits or materialization writes.
        let head = durable.persisted_head_sequence(root)?.unwrap_or(0);
        LibraryRecoveryStatusDto::from_projection(
            root.to_string(),
            !active_root.write_capable(),
            head,
            history.projection_status(root)?,
            history.strict_audit_outcome(root),
        )
    }

    /// Refresh the existing saved prefix, including a compacted coverage image.
    /// # Errors
    /// Rejects a stale root, active scan or unavailable evidence/projection.
    pub fn retry_library_projection(&self, root: LibraryRootId) -> Result<(), Error> {
        let _activity = self.deps.activity.enter(ActivityKind::Recovery)?;
        self.require_recovery_root(root)?;
        if self.supervisor.is_scanning(root) {
            return Err(Error::conflict("library scan is running"));
        }
        let history = self.deps.history.as_ref().ok_or_else(|| {
            Error::unavailable("library recovery", "projection adapter is not configured")
        })?;
        RetryLibraryOperation::new(self.deps.control.as_ref(), history.as_ref()).catch_up(root)
    }

    /// Reject a root that is no longer the selected library.
    ///
    /// Read-only diagnostics about one library must never report another
    /// library's state after a root switch, so they run through this same
    /// guard as the recovery commands.
    ///
    /// # Errors
    /// Rejects a stale root.
    pub fn require_active_root(
        &self,
        root: LibraryRootId,
    ) -> Result<echo_core::domain::entities::LibraryRoot, Error> {
        self.deps
            .roots
            .active_root()?
            .filter(|active| active.id() == root)
            .ok_or_else(|| Error::conflict("selected library changed"))
    }

    fn require_recovery_root(
        &self,
        root: LibraryRootId,
    ) -> Result<echo_core::domain::entities::LibraryRoot, Error> {
        self.require_active_root(root)
    }
}
