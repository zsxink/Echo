//! Cleanup operations for automatic maintenance.
//!
//! Provides tools for managing the lifecycle of object store data:
//! - Checkpoint cleanup
//! - Tombstone removal
//! - Pending mutation diagnostics
//! - Records optimization

pub mod checkpoints;
pub mod pending;
pub mod records;
pub mod tombstones;

pub use checkpoints::{
    CheckpointCleanupPlan, CheckpointManager, ChunkFile, CheckpointScanResult,
};
pub use pending::{PendingCause, PendingDiagnosticReport, PendingDiagnostics, PendingItem, PendingCleaner, PendingCleanupPlan};
pub use records::{
    PlaylistItemTimestampRepair, RecordsOptimizationPlan, RecordsOptimizer, RedundantFavorite,
    TimestampRepairPlan, TimestampRepairResult,
};
pub use tombstones::{SyncStateVerifier, TombstoneCleaner, TombstoneCleanupPlan};
