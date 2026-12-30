//! Pure maintenance planners and read-only analyzers.
//!
//! Domain maintenance modules perform no filesystem IO: they receive values
//! and verified index snapshots and emit removal declarations or reports.

pub mod pending;
pub mod records;
pub mod tombstones;

pub use pending::{
    plan_pending_pair_removals, PendingCause, PendingDiagnosticReport, PendingDiagnostics,
    PendingItem, PendingPairRemoval,
};
pub use records::inspect_records_quality;
pub use tombstones::{
    plan_tombstone_removals, PlannedTombstoneRemoval, RemovalInventory, SyncStateVerifier,
    TombstoneCandidate, TombstoneRetentionPlan,
};
