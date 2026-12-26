//! Explicit maintenance/inventory family for the sustained workload: normal
//! locked-root cleanup, unsupported claim conditional delete, and bucket
//! versioning enabled.

#[path = "maintenance_deny.rs"]
mod deny;
#[path = "maintenance_common.rs"]
mod maintenance_common;
#[path = "maintenance_normal.rs"]
mod normal;
#[path = "maintenance_versioning.rs"]
mod versioning;

use super::client::TcpStore;
use super::scenarios::Check;
use super::Measured;
use super::{client, fixture, metrics, scenarios, wire};
use maintenance_common::Subcase;
use serde_json::json;
use std::sync::Arc;

pub struct MaintenanceOutcome {
    pub details: serde_json::Value,
    pub measured: Measured,
    pub checks: Vec<Check>,
}

pub fn run_maintenance(
    admin: &Arc<TcpStore>,
    tag_base: u128,
    audio_bytes: usize,
) -> Result<MaintenanceOutcome, String> {
    let normal = normal::run(admin, tag_base, audio_bytes)?;
    let deny = deny::run(admin, tag_base + 0x1_0000, audio_bytes)?;
    let versioning = versioning::run(admin, tag_base + 0x2_0000, audio_bytes)?;
    let subcases: [&Subcase; 3] = [&normal, &deny, &versioning];
    let mut measured = Measured::default();
    let mut checks = Vec::new();
    for subcase in subcases {
        measured.add(&subcase.measured);
        checks.extend(subcase.checks.iter().cloned());
    }
    Ok(MaintenanceOutcome {
        details: json!({
            "normal": normal.details,
            "deny_claim_delete": deny.details,
            "versioning": versioning.details,
        }),
        measured,
        checks,
    })
}
