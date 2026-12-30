//! Domain report model for one automatic library maintenance cycle.

use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::domain::object_store::diagnostics::OrphanDetectionReport;

/// Structured report capturing the results of one automatic maintenance cycle.
///
/// New report sections are optional so reports written by earlier builds remain readable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaintenanceReport {
    /// When this maintenance cycle started.
    pub timestamp: SystemTime,

    /// Results from checkpoint orphan cleanup, if performed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_cleanup: Option<CleanupResult>,

    /// Results from tombstone retirement, if performed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tombstone_cleanup: Option<CleanupResult>,

    /// Results from pending diagnostics, if performed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_diagnostics: Option<PendingDiagnosticsResult>,

    /// Results from pending timeout cleanup, if performed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_cleanup: Option<CleanupResult>,

    /// Read-only records quality audit counts, if performed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records_quality: Option<RecordsQualityReport>,

    /// Results from orphan-record diagnostics, if performed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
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
            pending_cleanup: None,
            records_quality: None,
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

    /// Add pending timeout cleanup results.
    #[must_use]
    pub fn with_pending_cleanup(mut self, result: CleanupResult) -> Self {
        self.total_space_saved += result.space_saved;
        self.pending_cleanup = Some(result);
        self
    }

    /// Add read-only records quality counts.
    #[must_use]
    pub const fn with_records_quality(mut self, report: RecordsQualityReport) -> Self {
        self.records_quality = Some(report);
        self
    }

    /// Add orphan-record diagnostics.
    #[must_use]
    pub fn with_orphan_diagnostics(mut self, result: OrphanDetectionReport) -> Self {
        self.orphan_diagnostics = Some(result);
        self
    }

    /// Set the total duration of this maintenance cycle and recompute saved space.
    #[must_use]
    pub fn with_duration(mut self, duration_ms: u64) -> Self {
        self.duration_ms = duration_ms;
        self.total_space_saved = [
            self.checkpoint_cleanup.as_ref(),
            self.tombstone_cleanup.as_ref(),
            self.pending_cleanup.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|result| result.space_saved)
        .sum();
        self
    }
}

impl Default for MaintenanceReport {
    fn default() -> Self {
        Self::new()
    }
}

/// Read-only counts of record quality observations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordsQualityReport {
    /// Total favorite records inspected.
    pub total_favorites: usize,
    /// Favorites carrying an explicit `is_favorite == false` state.
    pub unfavorited_favorites: usize,
    /// Total playlist-item records inspected.
    pub total_playlist_items: usize,
    /// Playlist items whose `added_at` is absent or zero.
    pub missing_added_at: usize,
}

/// Result of collecting unreferenced checkpoint chunks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotOrphanCollection {
    /// Number of unreferenced chunks deleted.
    pub deleted_count: usize,
    /// Bytes freed by the deleted chunks.
    pub space_saved: u64,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn cleanup(operation: &str, space_saved: u64) -> CleanupResult {
        CleanupResult {
            operation: operation.to_string(),
            deleted_count: 1,
            space_saved,
            errors: Vec::new(),
        }
    }

    #[test]
    fn new_report_omits_pending_cleanup_when_serialized() {
        let report = MaintenanceReport::new();
        let json = serde_json::to_value(&report).unwrap();
        assert!(json.get("pending_cleanup").is_none());
        assert!(json.get("records_quality").is_none());

        let deserialized: MaintenanceReport = serde_json::from_value(json).unwrap();
        assert!(deserialized.pending_cleanup.is_none());
    }

    #[test]
    fn with_pending_cleanup_updates_total_space_saved() {
        let report = MaintenanceReport::new()
            .with_checkpoint_cleanup(cleanup("checkpoint", 100))
            .with_pending_cleanup(cleanup("pending", 250));

        assert_eq!(report.total_space_saved, 350);
        let pending = report.pending_cleanup.as_ref().unwrap();
        assert_eq!(pending.operation, "pending");
        assert_eq!(pending.space_saved, 250);
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(json["pending_cleanup"]["space_saved"], 250);
    }

    #[test]
    fn with_duration_recomputes_total_space_saved() {
        let report = MaintenanceReport::new()
            .with_checkpoint_cleanup(cleanup("checkpoint", 100))
            .with_tombstone_cleanup(cleanup("tombstone", 50))
            .with_pending_cleanup(cleanup("pending", 250))
            .with_duration(42);

        assert_eq!(report.total_space_saved, 400);
        assert_eq!(report.duration_ms, 42);
    }

    #[test]
    fn legacy_report_without_pending_cleanup_deserializes() {
        let json = serde_json::json!({
            "timestamp": SystemTime::UNIX_EPOCH,
            "total_space_saved": 100,
            "duration_ms": 5,
            "records_optimization": {"operation": "records", "deleted_count": 1, "space_saved": 10},
            "playlist_timestamp_repairs": {"updated_count": 1}
        });
        let report: MaintenanceReport = serde_json::from_value(json).unwrap();
        assert!(report.pending_cleanup.is_none());
        assert!(report.records_quality.is_none());
        assert_eq!(report.total_space_saved, 100);
    }
}
