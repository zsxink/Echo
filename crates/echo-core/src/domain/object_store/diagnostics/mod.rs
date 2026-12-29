//! Diagnostics for local library records.

pub mod health_check;
pub mod orphan_detector;

pub use health_check::{
    FormatIssue, HealthChecker, HealthReport, StorageAnalysisReport, StorageAnalyzer, StorageUsage,
};
pub use orphan_detector::{OrphanDetectionReport, OrphanDetector, OrphanedRecord};
