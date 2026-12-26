//! Stale-holder claim takeover scenario.

use super::super::client::{GuardedTransfer, TcpStore};
use super::super::metrics::*;
use super::super::scenarios::*;
use super::{outcome_json, prepare_pair, relative, run_import, transfer_import};
use echo_core::application::object_store::claims::{ClaimPolicy, TransferState};
use echo_core::application::object_store::incremental::ImportStatus;
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::Resource;
use echo_core::infrastructure::core::WallClock;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

struct FailingTransfer {
    calls: usize,
}

impl OriginalTransfer for FailingTransfer {
    fn transfer(
        &mut self,
        _resource: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        self.calls = self.calls.saturating_add(1);
        guard.before_write()?;
        Err(StoreError::Unavailable)
    }
}

#[allow(clippy::too_many_lines)] // One complete takeover scenario with real TTL wait.
pub fn run_takeover(store: &Arc<TcpStore>) -> Result<(), String> {
    let store = Arc::clone(store);
    let audio_bytes = env_usize("ECHO_BUDGET_AUDIO_BYTES", 2048);
    let run = run_index();
    let started_unix = wall_unix_seconds();
    let shared = Uuid::from_u128(0x3200);
    let remote_writer = Uuid::from_u128(0x3201);
    let pair = prepare_pair(
        &store,
        shared,
        remote_writer,
        (0x3300, 0x3301, 0x3310, 0x3311),
        audio_bytes,
    )?;
    store
        .reset()
        .map_err(|error| format!("reset store: {error:?}"))?;
    pair.a.files.reset_stats();
    pair.b.files.reset_stats();
    pair.a.control.reset_stats();
    pair.b.control.reset_stats();
    let rusage_before = rusage()?;
    let scenario_started = Instant::now();
    let policy = ClaimPolicy {
        ttl_seconds: 1,
        renew_interval: Duration::from_millis(500),
        takeover_margin: Duration::from_millis(100),
        wait_backoff: Duration::from_millis(50),
    };
    let clock_a = WallClock::new();
    let clock_b = WallClock::new();
    let mut state_a = TransferState::default();
    let mut state_b = TransferState::default();
    let path_a = relative(&pair.a_path)?;
    let path_b = relative(&pair.b_path)?;

    // A acquires the claim, passes the guard's write precondition, then fails
    // before uploading bytes and stops renewing.
    let mut failing = FailingTransfer { calls: 0 };
    let a_first = transfer_import(
        &pair.a,
        &store,
        &clock_a,
        policy,
        &mut state_a,
        &pair.evidence_a,
        &pair.items_a,
        &mut failing,
    );
    let a_first_error = match &a_first {
        Ok(report) if report.failed() => report
            .outcomes
            .iter()
            .find_map(|(_, result)| result.as_ref().err().map(ToString::to_string))
            .unwrap_or_else(|| "transfer failed".to_owned()),
        Ok(_) => {
            return Err("takeover: failing holder unexpectedly succeeded".into());
        }
        Err(error) => error.to_string(),
    };

    // B observes the fresh held claim and waits.
    let mut transfer_b = GuardedTransfer::new(
        store.clone(),
        pair.b.files.clone(),
        pair.b.root,
        path_b.clone(),
    );
    let b_first_report = transfer_import(
        &pair.b,
        &store,
        &clock_b,
        policy,
        &mut state_b,
        &pair.evidence_b,
        &pair.items_b,
        &mut transfer_b,
    )
    .map_err(|error| format!("takeover B first run: {error}"))?;
    let b_first_waiting = b_first_report.waiting() && !b_first_report.failed();
    let required_wait = Duration::from_millis(1100);
    let elapsed = idle_sleep(required_wait);
    let takeover_wait_ms = duration_ms(elapsed.max(required_wait));

    // B reuses the same TransferState so the observation window reaches the
    // TTL plus takeover margin, then conditionally replaces the claim.
    let mut transfer_b =
        GuardedTransfer::new(store.clone(), pair.b.files.clone(), pair.b.root, path_b);
    let b_second = run_import(
        &pair.b,
        &store,
        &clock_b,
        policy,
        &mut state_b,
        &pair.evidence_b,
        &pair.items_b,
        &mut transfer_b,
    )
    .map_err(|error| format!("takeover B second run: {error}"))?;
    let b_second_waiting = b_second.status == ImportStatus::Waiting;
    let b_second_outcome = b_second;

    // A recovers after B published and maps its local song to B's shared ID.
    let mut transfer_a =
        GuardedTransfer::new(store.clone(), pair.a.files.clone(), pair.a.root, path_a);
    let a_second = run_import(
        &pair.a,
        &store,
        &clock_a,
        policy,
        &mut state_a,
        &pair.evidence_a,
        &pair.items_a,
        &mut transfer_a,
    )
    .map_err(|error| format!("takeover A second run: {error}"))?;

    let client_stats = store.stats();
    let server = capture_server(&store)?;
    let file_stats = add_file_stats(&pair.a.files.stats(), &pair.b.files.stats());
    let control_stats = add_control_stats(&pair.a.control.stats(), &pair.b.control.stats());
    let rusage_after = rusage()?;
    let wall_ms = elapsed_ms(scenario_started);

    store
        .reset()
        .map_err(|error| format!("reset for verification: {error:?}"))?;
    let catalog = load_catalog_data(&store)?;
    let shared_song = catalog
        .songs
        .keys()
        .next()
        .copied()
        .ok_or_else(|| "takeover catalog has no shared song".to_owned())?;
    if shared_song != pair.b_id {
        return Err(format!(
            "takeover expected B ({}) to own shared id, got {shared_song}",
            pair.b_id
        ));
    }
    let expected_a = ExpectedMapping {
        local: pair.a_id,
        shared: shared_song,
        digest: pair.digest,
        byte_len: audio_bytes as u64,
    };
    let expected_b = ExpectedMapping {
        local: pair.b_id,
        shared: shared_song,
        digest: pair.digest,
        byte_len: audio_bytes as u64,
    };
    let mappings_a = verify_mappings(&pair.a, &[expected_a])?;
    let mappings_b = verify_mappings(&pair.b, &[expected_b])?;
    let resource_ok = catalog.resources.len() == 1
        && catalog.resources[0].digest == pair.digest
        && catalog.resources[0].byte_len == audio_bytes as u64
        && catalog.resources[0].songs == vec![shared_song];

    let mut checks = Checks::new();
    checks.check("holder.first_failed", true, "error", a_first_error.clone());
    checks.eq_bool("takeover.first_waited", true, b_first_waiting);
    checks.eq_bool(
        "takeover.second_published",
        true,
        b_second_outcome.status == ImportStatus::Published,
    );
    checks.eq_bool("takeover.second_not_waiting", false, b_second_waiting);
    checks.eq_bool(
        "takeover.second_mapping",
        true,
        b_second_outcome.mappings.get(&pair.b_id) == Some(&pair.b_id),
    );
    checks.eq_bool(
        "holder.recovered_published",
        true,
        a_second.status == ImportStatus::Published,
    );
    checks.eq_bool(
        "holder.recovered_mapping",
        true,
        a_second.mappings.get(&pair.a_id) == Some(&pair.b_id),
    );
    checks.ge_u64("takeover.wait_ms", 1100, takeover_wait_ms);
    checks.eq_u64("claims.server.creates", 1, server.stats.claim_creates);
    checks.ge_u64("claims.server.replaces", 2, server.stats.claim_replaces);
    checks.ge_u64("claims.server.reads", 2, server.stats.claim_reads);
    checks.le_u64(
        "claims.server.deletes_bounded",
        1,
        server.stats.claim_deletes,
    );
    checks.ge_u64(
        "claims.server.bytes_written",
        1,
        server.stats.claim_bytes_written,
    );
    checks.ge_u64("claims.server.bytes_read", 1, server.stats.claim_bytes_read);
    checks.ge_u64(
        "claims.server.hashed_bytes",
        1,
        server.stats.claim_hashed_bytes,
    );
    checks.eq_u64(
        "claims.client.requests_equals_server",
        server.stats.claim_requests(),
        client_stats.claim_requests(),
    );
    checks.eq_u64("content.server.creates", 1, server.stats.content_creates);
    checks.eq_u64("content.client.creates", 1, client_stats.content_creates);
    checks.eq_u64(
        "content.server.upload_bytes",
        audio_bytes as u64,
        server.stats.content_upload_bytes,
    );
    checks.eq_u64(
        "content.client.upload_bytes",
        audio_bytes as u64,
        client_stats.content_upload_bytes,
    );
    checks.eq_u64(
        "content.server.hashed_bytes",
        audio_bytes as u64,
        server.stats.content_create_hashed_bytes,
    );
    checks.eq_u64(
        "content.client.hashed_bytes",
        audio_bytes as u64,
        client_stats.content_create_hashed_bytes,
    );
    checks.eq_u64("content.server.opens", 0, server.stats.content_opens);
    checks.eq_u64("content.client.opens", 0, client_stats.content_opens);
    checks.eq_u64(
        "content.server.create_changed",
        0,
        server.stats.content_create_changed,
    );
    checks.eq_u64(
        "original.read_bytes",
        audio_bytes as u64,
        file_stats.original_read_bytes,
    );
    checks.eq_u64("original.opens", 1, file_stats.original_opens);
    checks.eq_u64(
        "download.stage_peak",
        0,
        file_stats.download_stage_peak_bytes,
    );
    checks.eq_u64(
        "download.publish_count",
        0,
        file_stats.download_publish_count,
    );
    checks.eq_u64("root.writes_ok", 1, server.stats.root_writes_ok);
    checks.eq_u64("root.writes_changed", 0, server.stats.root_writes_changed);
    checks.eq_u64("server.contents", 1, server.object_counts.contents);
    checks.le_u64("server.claims", 1, server.object_counts.claims);
    client_and_server_total_checks(&mut checks, &client_stats, &server.stats);
    checks.eq_usize("catalog.songs", 1, catalog.summary.songs);
    checks.eq_usize(
        "catalog.audio_resources",
        1,
        catalog.summary.audio_resources,
    );
    checks.eq_usize(
        "catalog.unique_digests",
        1,
        catalog.summary.unique_audio_digests,
    );
    checks.eq_bool("catalog.resource_ok", true, resource_ok);
    checks.eq_usize("local.a_songs", 1, pair.a.local_song_count());
    checks.eq_usize("local.b_songs", 1, pair.b.local_song_count());
    for (label, summary) in [("a", &mappings_a), ("b", &mappings_b)] {
        checks.eq_usize(
            &format!("mapping.{label}.matched_local"),
            1,
            summary.matched_local,
        );
        checks.eq_usize(
            &format!("mapping.{label}.matched_shared"),
            1,
            summary.matched_shared,
        );
        checks.eq_usize(&format!("mapping.{label}.confirmed"), 1, summary.confirmed);
        checks.eq_usize(
            &format!("mapping.{label}.audio_match"),
            1,
            summary.audio_match,
        );
        checks.eq_usize(
            &format!("mapping.{label}.mismatches"),
            0,
            summary.mismatches.len(),
        );
    }
    let checks = checks.finish()?;

    let self_check = ensure_self_check(&store)?;
    let report = ScenarioReport {
        scenario: "takeover".into(),
        run_index: run,
        started_unix,
        wall_ms,
        songs: 1,
        audio_bytes_each: audio_bytes,
        batch_size: 1,
        client_stats,
        server_stats: server.stats,
        server_window_rusage: server.window_rusage,
        server_process_rusage: server.process_rusage,
        client_rusage: Rusage::between(rusage_before, rusage_after),
        client_process_rusage: rusage_after,
        file_stats,
        control_stats,
        object_counts: server.object_counts,
        fixture: combine_fixture(&pair.fixture_a, &pair.fixture_b),
        catalog: catalog.summary,
        checks,
        details: serde_json::json!({
            "shared_song": shared_song,
            "a_local": pair.a_id,
            "b_local": pair.b_id,
            "holder_error": a_first_error,
            "failing_transfer_calls": failing.calls,
            "first_waiting": {
                "outcomes": b_first_report.outcomes.len(),
                "waiting": b_first_report.waiting(),
                "failed": b_first_report.failed(),
            },
            "second": outcome_json(&Ok(b_second_outcome)),
            "holder_recovery": outcome_json(&Ok(a_second)),
            "takeover_wait_ms": takeover_wait_ms,
            "policy": {
                "ttl_seconds": policy.ttl_seconds,
                "renew_ms": duration_ms(policy.renew_interval),
                "margin_ms": duration_ms(policy.takeover_margin),
                "backoff_ms": duration_ms(policy.wait_backoff),
            },
            "mappings": {"a": mappings_a, "b": mappings_b},
            "fixtures": {"a": pair.fixture_a, "b": pair.fixture_b},
            "server_backend": SERVER_BACKEND,
            "wakeups": "unavailable (getrusage reports context switches only)",
        }),
        counter_self_check: self_check,
        server_backend: SERVER_BACKEND.into(),
        notes: vec![
            "holder acquires a real claim, fails after the write guard and stops renewing; waiter reuses one TransferState across the real TTL+margin wait and conditionally replaces the claim".into(),
            "local directory uses the compact in-memory control plane; SQLite/local directory disk I/O is not modelled".into(),
            "server is a loopback counting stand-in; not RustFS, no TLS/auth/bucket versioning".into(),
            "max_rss_bytes is the process high-water mark, not an isolated window peak".into(),
            "wakeups are not directly measurable; voluntary/involuntary context switches are recorded instead".into(),
        ],
    };
    write_report(&report)
}
