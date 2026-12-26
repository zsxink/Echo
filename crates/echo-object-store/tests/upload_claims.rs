//! Upload claim coordination scenarios run through the real signed S3 adapter
//! against a local HTTPS peer with deterministic wire faults.
#[path = "upload_claims/contention.rs"]
mod contention;
#[path = "upload_claims/core_flow.rs"]
mod core_flow;
#[path = "upload_claims/harness.rs"]
mod harness;
#[path = "upload_claims/lifecycle.rs"]
mod lifecycle;
#[path = "upload_claims/recovery.rs"]
mod recovery;
#[path = "upload_claims/renewal.rs"]
mod renewal;
