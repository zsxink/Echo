//! 50,000-song exclusive first publication scenario.

use super::client::TcpStore;
use super::metrics::*;
use super::scenarios::*;
use echo_core::application::object_store::join::Initial;
use echo_core::application::ports::object_store::claims::ClaimStore;
use echo_core::domain::object_store::{Digest, Mode};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

fn initial<'a>(device: &'a Device, store: &'a TcpStore, batch_size: usize) -> Initial<'a> {
    Initial {
        control: &device.control,
        projection: &device.projection,
        store,
        content: store,
        originals: device.files.as_ref(),
        root: device.root,
        installation: device.installation,
        writer_id: device.writer_id,
        batch_size,
    }
}

#[allow(clippy::too_many_lines)] // One complete budget scenario with assertions and report.
pub fn run(store: &Arc<TcpStore>) -> Result<(), String> {
    let store = Arc::clone(store);
    let songs = env_usize("ECHO_BUDGET_SONGS", 50_000);
    let audio_bytes = env_usize("ECHO_BUDGET_AUDIO_BYTES", 2048);
    let batch_size = env_usize("ECHO_BUDGET_BATCH_SIZE", 10_000);
    let inject = std::env::var("ECHO_BUDGET_INJECT").unwrap_or_else(|_| "none".into());
    let run = run_index();
    let started_unix = wall_unix_seconds();
    let device = Device::new(0x1000, 0x1001)?;
    let seed: Vec<_> = (0..songs)
        .map(|index| {
            (
                Uuid::from_u128(0x1_0000 + index as u128),
                format!("media/init-{index:05}.flac"),
                audio_for(index, audio_bytes),
            )
        })
        .collect();
    let expected_ids: BTreeSet<Uuid> = seed.iter().map(|(id, _, _)| *id).collect();
    let seeded = seed_local(&device, &seed)?;
    let expected_digests: BTreeSet<Digest> = seeded
        .evidence
        .verified
        .values()
        .map(|audio| audio.digest)
        .collect();
    drop(seed);
    let evidence = &seeded.evidence;

    store
        .reset()
        .map_err(|error| format!("reset store: {error:?}"))?;
    device.files.reset_stats();
    device.control.reset_stats();
    let rusage_before = rusage()?;
    let scenario_started = Instant::now();

    let started = initial(&device, &store, batch_size)
        .start(evidence)
        .map_err(|error| format!("initial start: {error}"))?;
    let scope = initial(&device, &store, batch_size)
        .scope_preview(evidence)
        .map_err(|error| format!("initial scope preview: {error}"))?;
    let mut batch_outcomes = Vec::new();
    let mut published_songs = 0usize;
    let mut published_records = 0usize;
    loop {
        let outcome = initial(&device, &store, batch_size)
            .publish_batch(evidence)
            .map_err(|error| format!("initial publish_batch: {error}"))?;
        if !outcome.published {
            break;
        }
        published_songs = published_songs.saturating_add(outcome.songs);
        published_records = published_records.saturating_add(outcome.records);
        batch_outcomes.push(serde_json::json!({
            "songs": outcome.songs,
            "records": outcome.records,
            "remote_version": outcome.status.remote_version,
            "published_songs": outcome.status.published_songs,
            "pending_songs": outcome.status.pending_songs,
        }));
        if batch_outcomes.len() > songs.saturating_add(4) {
            return Err("initial publish_batch did not converge".into());
        }
    }
    let finished = initial(&device, &store, batch_size)
        .finish(evidence)
        .map_err(|error| format!("initial finish: {error}"))?;
    if inject == "over-budget" {
        // Negative injection: one unexpected claim request violates the
        // exclusive-first-publication budget.
        let _ = store.read_claim(Uuid::new_v4(), Digest::of(b"budget-over-budget-injection"));
    }

    let client_stats = store.stats();
    let server = capture_server(&store)?;
    let file_stats = device.files.stats();
    let control_stats = device.control.stats();
    let rusage_after = rusage()?;
    let wall_ms = elapsed_ms(scenario_started);

    // Verification reads happen after capture so they never enter scenario
    // totals.
    store
        .reset()
        .map_err(|error| format!("reset for verification: {error:?}"))?;
    let catalog = load_catalog_data(&store)?;
    let mut catalog_errors = Vec::new();
    let mut resource_bytes_ok = 0usize;
    let mut resource_song_ok = 0usize;
    for row in &catalog.resources {
        if row.byte_len == audio_bytes as u64 {
            resource_bytes_ok = resource_bytes_ok.saturating_add(1);
        }
        if row.songs.len() == 1 {
            let shared = row.songs[0];
            if catalog.songs.get(&shared) == Some(&row.digest) && expected_ids.contains(&shared) {
                resource_song_ok = resource_song_ok.saturating_add(1);
            }
        }
    }
    let catalog_song_ids: BTreeSet<Uuid> = catalog.songs.keys().copied().collect();
    let catalog_digests: BTreeSet<Digest> = catalog.songs.values().copied().collect();
    if catalog_song_ids != expected_ids {
        catalog_errors.push(format!(
            "catalog song ids differ: expected {}, actual {}",
            expected_ids.len(),
            catalog_song_ids.len()
        ));
    }
    if catalog_digests != expected_digests {
        catalog_errors.push(format!(
            "catalog digests differ: expected {}, actual {}",
            expected_digests.len(),
            catalog_digests.len()
        ));
    }

    let expected_batches = if songs == 0 {
        0
    } else {
        songs.div_ceil(batch_size.max(1))
    };
    let expected_root_writes = u64::try_from(expected_batches + 2).unwrap_or(u64::MAX);
    let expected_root_version = expected_root_writes;
    let total_audio = seeded.fixture.audio_bytes_total;

    let mut checks = Checks::new();
    checks.eq_bool("initial.complete", true, finished.complete);
    checks.eq_bool("initial.mode_normal", true, finished.mode == Mode::Normal);
    checks.eq_usize("initial.published_songs", songs, finished.published_songs);
    checks.eq_usize("initial.pending_songs", 0, finished.pending_songs);
    checks.eq_usize("initial.paused_songs", 0, finished.paused_songs);
    checks.eq_usize("initial.pending_dependents", 0, finished.pending_dependents);
    checks.eq_u64(
        "initial.remote_version",
        expected_root_version,
        finished.remote_version,
    );
    checks.eq_usize(
        "initial.started.pending_songs",
        songs,
        started.pending_songs,
    );
    checks.eq_usize("initial.batches", expected_batches, batch_outcomes.len());
    checks.eq_usize("initial.batch_songs_sum", songs, published_songs);
    checks.check(
        "initial.batch_records",
        published_records >= songs,
        format!(">={songs}"),
        published_records.to_string(),
    );
    checks.eq_usize("initial.scope.changes", 0, scope.changes.len());
    checks.eq_usize("initial.scope.unreadable", 0, scope.unreadable.len());
    checks.eq_usize("initial.scope.deferred_new", 0, scope.deferred_new);
    checks.eq_usize("initial.scope.dependents", 0, scope.dependents.len());

    // Exclusive first publication never touches claims/.
    checks.eq_u64("claims.server.requests", 0, server.stats.claim_requests());
    checks.eq_u64("claims.client.requests", 0, client_stats.claim_requests());
    checks.eq_u64("claims.server.reads", 0, server.stats.claim_reads);
    checks.eq_u64("claims.server.creates", 0, server.stats.claim_creates);
    checks.eq_u64("claims.server.replaces", 0, server.stats.claim_replaces);
    checks.eq_u64("claims.server.deletes", 0, server.stats.claim_deletes);
    checks.eq_u64(
        "claims.server.original_heads",
        0,
        server.stats.original_heads,
    );
    checks.eq_u64("claims.server.bytes_read", 0, server.stats.claim_bytes_read);
    checks.eq_u64(
        "claims.server.bytes_written",
        0,
        server.stats.claim_bytes_written,
    );
    checks.eq_u64(
        "claims.server.hashed_bytes",
        0,
        server.stats.claim_hashed_bytes,
    );
    checks.eq_u64("claims.client.reads", 0, client_stats.claim_reads);
    checks.eq_u64("claims.client.creates", 0, client_stats.claim_creates);
    checks.eq_u64("claims.client.replaces", 0, client_stats.claim_replaces);
    checks.eq_u64("claims.client.deletes", 0, client_stats.claim_deletes);
    checks.eq_u64(
        "claims.client.original_heads",
        0,
        client_stats.original_heads,
    );

    // Upload path: one missing content probe and one create per song.
    checks.eq_u64(
        "upload.server.content_creates",
        songs as u64,
        server.stats.content_creates,
    );
    checks.eq_u64(
        "upload.server.content_opens",
        songs as u64,
        server.stats.content_opens,
    );
    checks.eq_u64(
        "upload.server.content_open_missing",
        songs as u64,
        server.stats.content_open_missing,
    );
    checks.eq_u64(
        "upload.server.content_open_bytes",
        0,
        server.stats.content_open_bytes,
    );
    checks.eq_u64(
        "upload.server.upload_bytes",
        total_audio,
        server.stats.content_upload_bytes,
    );
    checks.eq_u64(
        "upload.client.upload_bytes",
        total_audio,
        client_stats.content_upload_bytes,
    );
    checks.eq_u64(
        "upload.client.hashed_bytes",
        total_audio,
        client_stats.content_create_hashed_bytes,
    );
    checks.eq_u64(
        "upload.server.hashed_bytes",
        total_audio,
        server.stats.content_create_hashed_bytes,
    );
    checks.eq_u64(
        "upload.client.open_hashed_bytes",
        0,
        client_stats.content_open_hashed_bytes,
    );
    checks.eq_u64(
        "upload.client.original_read_bytes",
        total_audio,
        file_stats.original_read_bytes,
    );
    checks.ge_u64(
        "upload.client.original_opens",
        songs as u64,
        file_stats.original_opens,
    );
    checks.eq_u64(
        "upload.client.upload_buffer_peak",
        audio_bytes as u64,
        client_stats.upload_buffer_peak_bytes,
    );
    checks.eq_u64(
        "upload.server.disk_write_bytes",
        total_audio + server.stats.page_put_bytes,
        server.stats.server_disk_write_bytes,
    );
    checks.eq_u64(
        "upload.server.disk_read_bytes",
        server.stats.page_get_bytes,
        server.stats.server_disk_read_bytes,
    );

    // Pages, roots and staging.
    checks.ge_u64("pages.puts", 1, server.stats.page_puts);
    checks.ge_u64("pages.gets", 1, server.stats.page_gets);
    checks.eq_u64(
        "pages.server.put_bytes_equals_client",
        server.stats.page_put_bytes,
        client_stats.page_put_bytes,
    );
    checks.eq_u64(
        "pages.server.get_bytes_equals_client",
        server.stats.page_get_bytes,
        client_stats.page_get_bytes,
    );
    checks.eq_u64(
        "pages.client.put_hashed",
        client_stats.page_put_bytes,
        client_stats.page_put_hashed_bytes,
    );
    checks.eq_u64(
        "pages.server.put_hashed",
        server.stats.page_put_bytes,
        server.stats.page_put_hashed_bytes,
    );
    checks.eq_u64(
        "pages.client.get_hashed",
        client_stats.page_get_bytes,
        client_stats.page_get_hashed_bytes,
    );
    checks.eq_u64(
        "pages.server.get_hashed_bytes",
        0,
        server.stats.page_get_hashed_bytes,
    );
    checks.eq_u64(
        "root.writes_ok",
        expected_root_writes,
        server.stats.root_writes_ok,
    );
    checks.eq_u64("root.writes_changed", 0, server.stats.root_writes_changed);
    checks.eq_u64(
        "root.writes",
        expected_root_writes,
        server.stats.root_writes,
    );
    checks.eq_u64(
        "root.client_writes_ok",
        expected_root_writes,
        client_stats.root_writes_ok,
    );
    checks.eq_u64(
        "root.bytes_equals_client",
        server.stats.root_write_bytes,
        client_stats.root_write_bytes,
    );
    checks.eq_u64(
        "root.hashed_bytes",
        server.stats.root_write_bytes,
        server.stats.root_write_hashed_bytes,
    );
    checks.eq_u64(
        "server.staging_writes",
        server.stats.content_creates + server.stats.page_puts,
        server.stats.server_staging_writes,
    );
    checks.eq_u64(
        "server.staging_bytes",
        server.stats.server_disk_write_bytes,
        server.stats.server_staging_bytes,
    );
    checks.ge_u64(
        "server.staging_peak",
        1,
        server.stats.server_staging_peak_bytes,
    );
    checks.eq_u64(
        "server.head_version",
        expected_root_version,
        server.object_counts.head_version.unwrap_or(0),
    );
    checks.eq_u64(
        "server.contents",
        songs as u64,
        server.object_counts.contents,
    );
    checks.ge_u64("server.pages", 1, server.object_counts.pages);
    checks.eq_u64("server.claims", 0, server.object_counts.claims);
    checks.eq_bool(
        "server.head_present",
        true,
        server.object_counts.head_present,
    );
    checks.eq_bool(
        "server.initial_complete",
        true,
        server.object_counts.initial_complete.unwrap_or(false),
    );
    client_and_server_total_checks(&mut checks, &client_stats, &server.stats);
    checks.eq_u64(
        "client.requests_equal_server",
        server.stats.total_requests,
        client_stats.total_requests,
    );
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
    checks.eq_u64(
        "download.verify_hashed",
        0,
        file_stats.download_verify_hashed_bytes,
    );
    checks.eq_u64(
        "download.restore_hashed",
        0,
        file_stats.download_restore_hashed_bytes,
    );
    checks.eq_usize("catalog.songs", songs, catalog.summary.songs);
    checks.eq_usize(
        "catalog.audio_resources",
        songs,
        catalog.summary.audio_resources,
    );
    checks.eq_usize(
        "catalog.unique_digests",
        songs,
        catalog.summary.unique_audio_digests,
    );
    checks.eq_usize(
        "catalog.resources_single_song",
        songs,
        catalog.summary.resources_single_song,
    );
    checks.eq_u64(
        "catalog.audio_bytes",
        total_audio,
        catalog.summary.audio_resource_bytes,
    );
    checks.eq_usize("catalog.resource_bytes_ok", songs, resource_bytes_ok);
    checks.eq_usize("catalog.resource_song_ok", songs, resource_song_ok);
    checks.eq_bool(
        "catalog.song_ids_match",
        true,
        catalog_song_ids == expected_ids,
    );
    checks.eq_bool(
        "catalog.digests_match",
        true,
        catalog_digests == expected_digests,
    );
    checks.eq_usize("local.songs", songs, device.local_song_count());
    checks.eq_u64(
        "object.bytes_expected",
        total_audio + server.stats.page_put_bytes,
        server.object_counts.bytes,
    );
    let checks = checks.finish()?;

    let self_check = ensure_self_check(&store)?;
    let report = ScenarioReport {
        scenario: "initial".into(),
        run_index: run,
        started_unix,
        wall_ms,
        songs,
        audio_bytes_each: audio_bytes,
        batch_size,
        client_stats,
        server_stats: server.stats,
        server_window_rusage: server.window_rusage,
        server_process_rusage: server.process_rusage,
        client_rusage: Rusage::between(rusage_before, rusage_after),
        client_process_rusage: rusage_after,
        file_stats,
        control_stats,
        object_counts: server.object_counts,
        fixture: seeded.fixture,
        catalog: catalog.summary,
        checks,
        details: serde_json::json!({
            "started_status": {
                "pending_songs": started.pending_songs,
                "remote_version": started.remote_version,
            },
            "scope_preview": {
                "scope_version": scope.scope_version,
                "changes": scope.changes.len(),
                "dependents": scope.dependents.len(),
                "deferred_new": scope.deferred_new,
                "unreadable": scope.unreadable.len(),
            },
            "batches": batch_outcomes,
            "finished": {
                "scope_version": finished.scope_version,
                "covered_through": finished.covered_through,
                "published_songs": finished.published_songs,
                "pending_songs": finished.pending_songs,
                "paused_songs": finished.paused_songs,
                "deferred_new": finished.deferred_new,
                "pending_dependents": finished.pending_dependents,
                "complete": finished.complete,
                "remote_version": finished.remote_version,
                "mode": format!("{:?}", finished.mode),
                "confirmed_batches": finished.confirmed_batches,
            },
            "catalog_errors": catalog_errors,
            "resource_bytes_ok": resource_bytes_ok,
            "resource_song_ok": resource_song_ok,
            "server_backend": SERVER_BACKEND,
            "wakeups": "unavailable (getrusage reports context switches only)",
        }),
        counter_self_check: self_check,
        server_backend: SERVER_BACKEND.into(),
        notes: vec![
            "local directory uses the compact in-memory control plane; SQLite/local directory disk I/O is not modelled".into(),
            "server is a loopback counting stand-in; not RustFS, no TLS/auth/bucket versioning".into(),
            "max_rss_bytes is the process high-water mark, not an isolated window peak".into(),
            "wakeups are not directly measurable; voluntary/involuntary context switches are recorded instead".into(),
        ],
    };
    write_report(&report)
}
