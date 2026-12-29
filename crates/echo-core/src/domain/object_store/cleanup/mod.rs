//! Cleanup operations for automatic maintenance.
//!
//! Provides tools for managing the lifecycle of object store data:
//! - Checkpoint cleanup
//! - Tombstone removal
//! - Pending mutation diagnostics and optional cleanup
//! - Records optimization

pub mod checkpoints;
pub mod pending;
pub mod records;
pub mod tombstones;

pub use checkpoints::{CheckpointCleanupPlan, CheckpointManager, CheckpointScanResult, ChunkFile};
pub use pending::{
    PendingCause, PendingCleaner, PendingCleanupPlan, PendingDiagnosticReport, PendingDiagnostics,
    PendingItem,
};
pub use records::{
    PlaylistItemTimestampRepair, RecordsOptimizationPlan, RecordsOptimizer, RedundantFavorite,
    TimestampRepairPlan, TimestampRepairResult,
};
pub use tombstones::{SyncStateVerifier, TombstoneCleaner, TombstoneCleanupPlan};
