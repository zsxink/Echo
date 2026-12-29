//! Application port for persisting automatic library maintenance reports.

use crate::domain::library::MaintenanceReport;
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
