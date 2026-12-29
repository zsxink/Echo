//! Domain report model for one automatic library maintenance cycle.

use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::domain::object_store::cleanup::TimestampRepairResult;
use crate::domain::object_store::diagnostics::OrphanDetectionReport;

/// Structured report capturing the results of one automatic maintenance cycle.
///
/// New report sections are optional so reports written by earlier builds remain readable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaintenanceReport {
    /// When this maintenance cycle started.
    pub timestamp: SystemTime,

    /// Results from checkpoint cleanup, if performed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint_cleanup: Option<CleanupResult>,

    /// Results from tombstone cleanup, if performed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tombstone_cleanup: Option<CleanupResult>,

    /// Results from pending diagnostics, if performed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_diagnostics: Option<PendingDiagnosticsResult>,

    /// Results from records optimization, if performed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub records_optimization: Option<CleanupResult>,

    /// Results from playlist-item timestamp repairs, if performed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playlist_timestamp_repairs: Option<TimestampRepairResult>,

    /// Results from orphan-record diagnostics, if performed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orphan_diagnostics: Option<OrphanDetectionReport>,

    /// Total space saved across all cleanup operations (bytes).
    pub total_space_saved: u64,

    /// Total time spent in maintenance (milliseconds).
    pub duration_ms: u64,
}

impl MaintenanceReport {
    /// Create a new report with the current timestamp.
    #[must_use]
    pub fn new() -> Self {
        Self {
            timestamp: SystemTime::now(),
            checkpoint_cleanup: None,
            tombstone_cleanup: None,
            pending_diagnostics: None,
            records_optimization: None,
            playlist_timestamp_repairs: None,
            orphan_diagnostics: None,
            total_space_saved: 0,
            duration_ms: 0,
        }
    }

    /// Create a report indicating maintenance was skipped.
    #[must_use]
    pub fn skipped() -> Self {
        Self::new()
    }

    /// Add checkpoint cleanup results.
    #[must_use]
    pub fn with_checkpoint_cleanup(mut self, result: CleanupResult) -> Self {
        self.total_space_saved += result.space_saved;
        self.checkpoint_cleanup = Some(result);
        self
    }

    /// Add tombstone cleanup results.
    #[must_use]
    pub fn with_tombstone_cleanup(mut self, result: CleanupResult) -> Self {
        self.total_space_saved += result.space_saved;
        self.tombstone_cleanup = Some(result);
        self
    }

    /// Add pending diagnostics results.
    #[must_use]
    pub fn with_pending_diagnostics(mut self, result: PendingDiagnosticsResult) -> Self {
        self.pending_diagnostics = Some(result);
        self
    }

    /// Add records optimization results.
    #[must_use]
    pub fn with_records_optimization(mut self, result: CleanupResult) -> Self {
        self.total_space_saved += result.space_saved;
        self.records_optimization = Some(result);
        self
    }

    /// Add playlist-item timestamp repair results.
    #[must_use]
    pub fn with_playlist_timestamp_repairs(mut self, result: TimestampRepairResult) -> Self {
        self.playlist_timestamp_repairs = Some(result);
        self
    }

    /// Add orphan-record diagnostics.
    #[must_use]
    pub fn with_orphan_diagnostics(mut self, result: OrphanDetectionReport) -> Self {
        self.orphan_diagnostics = Some(result);
        self
    }

    /// Set the total duration of this maintenance cycle.
    #[must_use]
    pub const fn with_duration(mut self, duration_ms: u64) -> Self {
        self.duration_ms = duration_ms;
        self
    }
}

impl Default for MaintenanceReport {
    fn default() -> Self {
        Self::new()
    }
}

/// Results from a cleanup operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupResult {
    /// Type of operation performed.
    pub operation: String,

    /// Number of items deleted.
    pub deleted_count: usize,

    /// Space saved in bytes.
    pub space_saved: u64,

    /// Errors encountered during cleanup, if any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<CleanupError>,
}

impl CleanupResult {
    /// Create an empty result for when no cleanup was needed.
    #[must_use]
    pub fn empty(operation: impl Into<String>) -> Self {
        Self {
            operation: operation.into(),
            deleted_count: 0,
            space_saved: 0,
            errors: Vec::new(),
        }
    }

    /// Check whether any errors occurred during cleanup.
    #[must_use]
    pub const fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }
}

/// An error that occurred during a cleanup operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupError {
    /// Identifier of the item that failed to clean.
    pub item: String,

    /// Error message.
    pub error: String,
}

/// Pending mutation diagnostics retained in the maintenance report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingDiagnosticsResult {
    /// Total number of pending mutations found.
    pub total_pending: usize,

    /// Number of pending mutations that exceeded the timeout threshold.
    pub timeout_count: usize,

    /// Recommendations for addressing stuck pending items.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recommendations: Vec<String>,
}
