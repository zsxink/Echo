//! Maintenance preview, preflight, cleanup execution and recovery tests run
//! through the real signed S3 adapter against a local HTTPS peer.
#[path = "maintenance/execute.rs"]
mod execute;
#[path = "support/maintenance_harness.rs"]
mod harness;
#[path = "maintenance/preflight.rs"]
mod preflight;
#[path = "maintenance/preview.rs"]
mod preview;
#[path = "maintenance/recovery.rs"]
mod recovery;
#[path = "maintenance/repair.rs"]
mod repair;
#[path = "maintenance/repair_faults.rs"]
mod repair_faults;
#[path = "maintenance/repair_recovery.rs"]
mod repair_recovery;
