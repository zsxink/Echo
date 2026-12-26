//! Task 6.3 sustained workload: fixed five-song fixture, two independent
//! writers with 1,000 real local plays per side for same-song, same-page and
//! cross-shard layouts; per-play versus batched publication; repeated
//! disconnect/reconnect; delete and rejoin; and explicit maintenance/inventory
//! including unsupported claim conditional delete and bucket versioning.

#[path = "sustained/disconnect.rs"]
mod disconnect;
#[path = "sustained/fixture.rs"]
mod fixture;
#[path = "sustained/layouts.rs"]
mod layouts;
#[path = "sustained/maintenance.rs"]
mod maintenance;
#[path = "sustained/rejoin.rs"]
mod rejoin;

use super::client::TcpStore;
use super::metrics::*;
use super::scenarios::*;
use super::{client, metrics, scenarios, wire};
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use fixture::{add_rusage, catalog_facts, fixture_scale, head_info, BATCH_THRESHOLD, SONG_COUNT};
use serde::Serialize;
use std::sync::Arc;
use std::time::Instant;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Measured {
    pub client_stats: Stats,
    pub server_stats: Stats,
    pub client_rusage: Rusage,
    pub server_window_rusage: Rusage,
    pub server_process_rusage: Rusage,
    pub file_stats: FileStats,
    pub control_stats: ControlStats,
}

impl Measured {
    pub fn add(&mut self, other: &Self) {
        self.client_stats = add_stats(&self.client_stats, &other.client_stats);
        self.server_stats = add_stats(&self.server_stats, &other.server_stats);
        self.client_rusage = add_rusage(&self.client_rusage, &other.client_rusage);
        self.server_window_rusage =
            add_rusage(&self.server_window_rusage, &other.server_window_rusage);
        self.server_process_rusage = other.server_process_rusage;
        self.file_stats = add_file_stats(&self.file_stats, &other.file_stats);
        self.control_stats = add_control_stats(&self.control_stats, &other.control_stats);
    }
}

fn fixture_metrics(audio_bytes: usize) -> FixtureMetrics {
    let total = u64::try_from(SONG_COUNT * audio_bytes).unwrap_or(u64::MAX);
    FixtureMetrics {
        songs: SONG_COUNT,
        audio_bytes_each: audio_bytes,
        audio_bytes_total: total,
        files_written: u64::try_from(SONG_COUNT).unwrap_or(u64::MAX),
        file_bytes_written: total,
        files_read_back: u64::try_from(SONG_COUNT).unwrap_or(u64::MAX),
        hash_bytes: total,
        evidence_wall_ms: 0,
        local_manifest_batches: 1,
    }
}

#[allow(clippy::too_many_lines)] // One sustained workload report with all subcases.
pub fn run(admin: &Arc<TcpStore>) -> Result<(), String> {
    let started_unix = wall_unix_seconds();
    let started = Instant::now();
    let run = run_index();
    let audio_bytes = env_usize("ECHO_BUDGET_AUDIO_BYTES", 2048);
    let tag_base = 0x1000_0000_0000_0000u128;
    let layouts_outcome = layouts::run_layouts(admin, tag_base, audio_bytes)?;
    let disconnect_outcome = disconnect::run_disconnect(admin, tag_base + 0x10_0000, audio_bytes)?;
    let rejoin_outcome = rejoin::run_rejoin(admin, tag_base + 0x20_0000, audio_bytes)?;
    let maintenance_outcome =
        maintenance::run_maintenance(admin, tag_base + 0x30_0000, audio_bytes)?;

    let mut measured = Measured::default();
    for item in &layouts_outcome.measured {
        measured.add(item);
    }
    measured.add(&disconnect_outcome.measured);
    measured.add(&rejoin_outcome.measured);
    measured.add(&maintenance_outcome.measured);
    let mut checks = Vec::new();
    checks.extend(layouts_outcome.checks.iter().cloned());
    checks.extend(disconnect_outcome.checks.iter().cloned());
    checks.extend(rejoin_outcome.checks.iter().cloned());
    checks.extend(maintenance_outcome.checks.iter().cloned());

    let final_facts = catalog_facts(admin)?;
    let final_keys: Vec<String> = admin
        .list_objects("")
        .map_err(|error| format!("final object listing: {error:?}"))?
        .into_iter()
        .map(|object| object.key)
        .collect();
    let final_head = head_info(admin)?;
    let final_server = admin
        .server_stats()
        .map_err(|error| format!("final server stats: {error:?}"))?;
    let client_process_rusage = rusage()?;
    let mut top = Checks::new();
    client_and_server_total_checks(&mut top, &measured.client_stats, &measured.server_stats);
    top.eq_usize("sustained.layout_combos", 6, layouts_outcome.combos.len());
    top.eq_usize("sustained.fixture_songs", 5, SONG_COUNT);
    top.eq_usize(
        "sustained.final_catalog_songs",
        SONG_COUNT,
        final_facts.summary.songs,
    );
    top.eq_usize(
        "sustained.final_catalog_resources",
        SONG_COUNT,
        final_facts.summary.audio_resources,
    );
    top.eq_usize(
        "sustained.final_catalog_unique_audio",
        SONG_COUNT,
        final_facts.summary.unique_audio_digests,
    );
    top.eq_bool(
        "sustained.final_head_normal",
        true,
        final_head.mode == "Normal" && final_head.initial_complete,
    );
    top.eq_bool(
        "sustained.final_no_orphan_keys",
        true,
        final_keys.iter().all(|key| {
            !key.starts_with("probe/") && !key.starts_with("notes/") && !key.starts_with("claims/")
        }),
    );
    top.eq_bool(
        "sustained.measured_requests_nonzero",
        true,
        measured.server_stats.total_requests > 0,
    );
    checks.extend(top.finish()?);

    let self_check = ensure_self_check(admin)?;
    let wall_ms = elapsed_ms(started);
    let details = serde_json::json!({
        "fixture": fixture_scale(audio_bytes),
        "layouts": {
            "combos": layouts_outcome.combos,
            "per_device_split": layouts_outcome.per_device_split,
        },
        "disconnect": disconnect_outcome.details,
        "rejoin": rejoin_outcome.details,
        "maintenance": maintenance_outcome.details,
        "aggregate": {
            "measured": measured.clone(),
            "client_requests": measured.client_stats.total_requests,
            "server_requests": measured.server_stats.total_requests,
            "subcase_count": layouts_outcome.measured.len() + 5,
        },
        "final": {
            "head": final_head,
            "catalog": &final_facts.summary,
            "object_keys": final_keys,
            "object_counts": &final_server.object_counts,
        },
    });
    let report = ScenarioReport {
        scenario: "sustained".into(),
        run_index: run,
        started_unix,
        wall_ms,
        songs: SONG_COUNT,
        audio_bytes_each: audio_bytes,
        batch_size: usize::try_from(BATCH_THRESHOLD).unwrap_or(32),
        client_stats: measured.client_stats,
        server_stats: measured.server_stats,
        server_window_rusage: measured.server_window_rusage,
        server_process_rusage: final_server.process_rusage,
        client_rusage: measured.client_rusage,
        client_process_rusage,
        file_stats: measured.file_stats,
        control_stats: measured.control_stats,
        object_counts: final_server.object_counts,
        fixture: fixture_metrics(audio_bytes),
        catalog: final_facts.summary,
        checks,
        details,
        counter_self_check: self_check,
        server_backend: SERVER_BACKEND.into(),
        notes: vec![
            "sustained uses a fixed five-song fixture (same song, same-page different songs, cross-shard); --songs is reported as requested_songs_option and does not generate that many songs".into(),
            "the server is a loopback counting stand-in (memory head/claims, temp-file objects/pages); not RustFS, no TLS/auth/remote network cost; real RustFS performance collection remains pending".into(),
            "batch mode uses the default event-driven 32-play/500ms BatchWindow (SavedPlays/Sync only, no timer polling); per-play uses a 1-play/0ms window and explicit flush".into(),
            "wakeups are not directly measurable with getrusage(2); context switches are reported instead".into(),
            "download checkpoint is a local staging file; remote cleanup does not delete local files, and its restore offset/digest are verified before and after maintenance".into(),
            "per-device split statistics: not worth further evaluating for v1; evidence is recorded in details.layouts.per_device_split; v1 stats model is unchanged".into(),
            "temporary fixture directories drop with each scope; the final object set contains only the five valid resources, pages and head (no probe/notes/claims residue)".into(),
        ],
    };
    write_report(&report)
}
