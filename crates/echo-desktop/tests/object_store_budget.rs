//! Task 6.2 object-store budget benchmark entry point.
//!
//! The Node driver (`scripts/verify/object-store-budget.mjs`) starts one
//! process per role. `ECHO_BUDGET_ROLE=server` runs the loopback counting
//! stand-in; `ECHO_BUDGET_ROLE=client` runs one scenario against it and writes
//! a JSON report. Every scenario is `#[ignore]` so ordinary test runs skip it.

// The benchmark samples process CPU time, context switches, peak RSS and block
// I/O through `getrusage(2)`, which has no Windows counterpart; `libc` is a
// `cfg(unix)` dev-dependency for exactly that reason. Windows has no way to
// run this benchmark meaningfully, so the whole target is unix-only rather
// than shipping a stub that reports zeros.
#![cfg(unix)]
#![allow(clippy::missing_panics_doc)]

#[path = "object_store_budget/client.rs"]
mod client;
#[path = "object_store_budget/contention.rs"]
mod contention;
#[path = "object_store_budget/control.rs"]
mod control;
#[path = "object_store_budget/files.rs"]
mod files;
#[path = "object_store_budget/idle.rs"]
mod idle;
#[path = "object_store_budget/initial.rs"]
mod initial;
#[path = "object_store_budget/maintenance_store.rs"]
mod maintenance_store;
#[path = "object_store_budget/metrics.rs"]
mod metrics;
#[path = "object_store_budget/overlap.rs"]
mod overlap;
#[path = "object_store_budget/scenarios.rs"]
mod scenarios;
#[path = "object_store_budget/server.rs"]
mod server;
#[path = "object_store_budget/server_maintenance.rs"]
mod server_maintenance;
#[path = "object_store_budget/sustained.rs"]
mod sustained;
#[path = "object_store_budget/wire.rs"]
mod wire;

#[test]
#[ignore = "budget benchmark entry point; run through scripts/verify/object-store-budget.mjs"]
fn budget_entry() {
    let role = std::env::var("ECHO_BUDGET_ROLE").unwrap_or_default();
    let result = match role.as_str() {
        "server" => server::run_server(),
        "client" => run_client(),
        other => Err(format!("unknown ECHO_BUDGET_ROLE: {other}")),
    };
    if let Err(error) = result {
        panic!("object-store budget benchmark failed: {error}");
    }
}

fn run_client() -> Result<(), String> {
    let scenario = std::env::var("ECHO_BUDGET_SCENARIO").unwrap_or_else(|_| "initial".to_owned());
    let store = scenarios::connect_store()?;
    let result = match scenario.as_str() {
        "initial" => initial::run(&store),
        "overlap_forward" => overlap::run(&store, "forward"),
        "overlap_reverse" => overlap::run(&store, "reverse"),
        "contention" => contention::run_contention(&store),
        "takeover" => contention::run_takeover(&store),
        "idle" => idle::run(&store),
        "sustained" => sustained::run(&store),
        other => Err(format!("unknown ECHO_BUDGET_SCENARIO: {other}")),
    };
    store.shutdown();
    result
}
