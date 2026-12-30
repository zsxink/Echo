//! Maintenance report sink and cleanup planning/execution port.

use crate::domain::ids::LibraryRootId;
use crate::domain::library::MaintenanceReport;
use crate::domain::library::SnapshotOrphanCollection;
use crate::domain::object_store::cleanup::RemovalInventory;
use crate::error::Error;

/// Persists structured maintenance reports.
pub trait MaintenanceReportSink: Send + Sync {
    /// Persist one report and return its adapter-specific destination.
    ///
    /// # Errors
    ///
    /// Returns an error when serialization or persistence fails.
    fn save_report(&self, report: &MaintenanceReport) -> Result<(), Error>;
}

/// Infrastructure capabilities required by automatic maintenance.
pub trait MaintenanceCleanupPort: Send + Sync {
    /// Collect unreferenced checkpoint chunks under the exclusive writer guard.
    ///
    /// # Errors
    /// Rejects locked libraries, strict audit failures and unsafe leaf evidence.
    fn collect_checkpoint_orphans(
        &self,
        root: LibraryRootId,
    ) -> Result<SnapshotOrphanCollection, Error>;

    /// Read the verified materialization index and typed tombstone candidates.
    ///
    /// # Errors
    /// Reports unreadable index or record evidence.
    fn removal_inventory(&self, root: LibraryRootId) -> Result<RemovalInventory, Error>;
}
