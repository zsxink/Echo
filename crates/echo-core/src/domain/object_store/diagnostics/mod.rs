//! Read-only diagnostics for local library records.

pub mod orphan_detector;

pub use orphan_detector::{detect_orphans, OrphanDetectionReport, OrphanedRecord};
