//! Task 4.7: replaceable private transfer checkpoints, memory-only progress and
//! backoff, recovery from crashes/damage, cleanup, and stable business receipts.
#[path = "upload_claims/harness.rs"]
mod harness;

#[path = "transfer_checkpoints/common.rs"]
mod common;
#[path = "transfer_checkpoints/download.rs"]
mod download;
#[path = "transfer_checkpoints/receipts.rs"]
mod receipts;
#[path = "transfer_checkpoints/upload.rs"]
mod upload;
