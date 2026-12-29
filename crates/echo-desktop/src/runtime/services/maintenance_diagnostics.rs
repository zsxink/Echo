//! Read-only maintenance diagnostics scoped to the active logical library.

use echo_core::domain::ids::LibraryRootId;
use echo_core::domain::object_store::diagnostics::{HealthChecker, StorageAnalyzer};
use echo_core::error::Error;

use crate::ipc::maintenance_diagnostics::{
    MaintenanceDiagnosticsDto, MaintenanceHealthReportDto, MaintenanceStorageAnalysisReportDto,
};

impl super::AppServices {
    /// Inspect record health and managed storage for one still-active logical library.
    ///
    /// The active root is checked before and after disk traversal so a root
    /// switch cannot return a report attributed to another library.
    ///
    /// # Errors
    ///
    /// Returns a conflict when the selected root changes during traversal, or an
    /// I/O error when a complete report cannot be produced.
    pub fn maintenance_diagnostics(
        &self,
        expected_root: LibraryRootId,
    ) -> Result<MaintenanceDiagnosticsDto, Error> {
        self.require_active_root(expected_root)?;
        let storage_root = self.registry.path_of(expected_root)?.join("echo");
        let health = HealthChecker::new(&storage_root).check()?;
        let storage = StorageAnalyzer::new(&storage_root).analyze()?;
        self.require_active_root(expected_root)?;
        Ok(MaintenanceDiagnosticsDto {
            library_root: expected_root.to_string(),
            health: MaintenanceHealthReportDto::from(&health),
            storage: MaintenanceStorageAnalysisReportDto::from(&storage),
        })
    }
}
