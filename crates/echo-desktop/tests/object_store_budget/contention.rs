//! Normal upload contention and stale-holder takeover scenarios.

use super::client::{GuardedTransfer, TcpStore};
use super::metrics::*;
use super::scenarios::*;
use echo_core::application::object_store::claims::{
    ClaimError, ClaimPolicy, TransferState, UploadClaims,
};
use echo_core::application::object_store::identity::Evidence;
use echo_core::application::object_store::incremental::{
    Error as IncrementalError, Import, ImportError, ImportItem, ImportOutcome, ImportStatus,
    TransferReport,
};
use echo_core::application::object_store::publication::Publisher;
use echo_core::application::ports::object_store::claims::OriginalTransfer;
use echo_core::application::ports::object_store::StoreError;
use echo_core::domain::library::{DeviceId, LibraryRelativePath};
use echo_core::domain::object_store::Digest;
use echo_core::infrastructure::core::WallClock;
use std::collections::BTreeMap;
use std::sync::{Arc, Barrier};
use std::time::Instant;
use uuid::Uuid;

struct Pair {
    a: Device,
    b: Device,
    a_id: Uuid,
    b_id: Uuid,
    a_path: String,
    b_path: String,
    evidence_a: Evidence,
    evidence_b: Evidence,
    fixture_a: FixtureMetrics,
    fixture_b: FixtureMetrics,
    items_a: Vec<ImportItem>,
    items_b: Vec<ImportItem>,
    digest: Digest,
}

fn prepare_pair(
    store: &TcpStore,
    shared: Uuid,
    remote_writer: Uuid,
    tags: (u128, u128, u128, u128),
    audio_bytes: usize,
) -> Result<Pair, String> {
    let head = shared_head(shared, remote_writer);
    publish_shared_head(store, &head)?;
    let a = Device::bind_shared(tags.0, tags.1, &head)?;
    let b = Device::bind_shared(tags.2, tags.3, &head)?;
    let a_id = Uuid::from_u128(0x3A01);
    let b_id = Uuid::from_u128(0x3B01);
    let a_path = "media/a.flac".to_owned();
    let b_path = "media/b.flac".to_owned();
    let bytes = audio_for(0, audio_bytes);
    let digest = Digest::of(&bytes);
    let seeded_a = seed_local(&a, &[(a_id, a_path.clone(), bytes.clone())])?;
    let seeded_b = seed_local(&b, &[(b_id, b_path.clone(), bytes)])?;
    let items_a = vec![ImportItem {
        local: a_id,
        mime: "audio/flac".into(),
    }];
    let items_b = vec![ImportItem {
        local: b_id,
        mime: "audio/flac".into(),
    }];
    Ok(Pair {
        a,
        b,
        a_id,
        b_id,
        a_path,
        b_path,
        evidence_a: seeded_a.evidence,
        evidence_b: seeded_b.evidence,
        fixture_a: seeded_a.fixture,
        fixture_b: seeded_b.fixture,
        items_a,
        items_b,
        digest,
    })
}

fn relative(path: &str) -> Result<LibraryRelativePath, String> {
    LibraryRelativePath::new(path).map_err(|error| format!("invalid fixture path {path}: {error}"))
}

#[allow(clippy::too_many_arguments)] // Complete import wiring for one benchmark call.
fn run_import(
    device: &Device,
    store: &Arc<TcpStore>,
    clock: &WallClock,
    policy: ClaimPolicy,
    state: &mut TransferState,
    evidence: &Evidence,
    items: &[ImportItem],
    transfer: &mut dyn OriginalTransfer,
) -> Result<ImportOutcome, ImportError> {
    let journal = device
        .journal()
        .map_err(|message| ImportError::Core(echo_core::error::Error::conflict(message)))?;
    let upload = UploadClaims::new(
        store.as_ref(),
        store.as_ref(),
        clock,
        journal.scope.shared,
        device.writer_id,
    )
    .with_policy(policy);
    let publisher = Publisher {
        store: store.as_ref(),
        writer_id: device.writer_id,
        installation: device.installation,
    };
    let import = Import {
        journal,
        store: store.as_ref(),
        claims: store.as_ref(),
        upload: &upload,
        publisher: &publisher,
        writer_may_delete_claims: true,
    };
    import.run(
        state,
        evidence,
        items,
        transfer,
        DeviceId::from_uuid(device.writer_id),
    )
}

#[allow(clippy::too_many_arguments)] // Complete import wiring for one benchmark call.
fn transfer_import(
    device: &Device,
    store: &Arc<TcpStore>,
    clock: &WallClock,
    policy: ClaimPolicy,
    state: &mut TransferState,
    evidence: &Evidence,
    items: &[ImportItem],
    transfer: &mut dyn OriginalTransfer,
) -> Result<TransferReport, ImportError> {
    let journal = device
        .journal()
        .map_err(|message| ImportError::Core(echo_core::error::Error::conflict(message)))?;
    let upload = UploadClaims::new(
        store.as_ref(),
        store.as_ref(),
        clock,
        journal.scope.shared,
        device.writer_id,
    )
    .with_policy(policy);
    let publisher = Publisher {
        store: store.as_ref(),
        writer_id: device.writer_id,
        installation: device.installation,
    };
    let import = Import {
        journal,
        store: store.as_ref(),
        claims: store.as_ref(),
        upload: &upload,
        publisher: &publisher,
        writer_may_delete_claims: true,
    };
    import.transfer(state, evidence, items, transfer)
}

const fn retryable(error: &ImportError) -> bool {
    matches!(
        error,
        ImportError::Incremental(IncrementalError::Pending)
            | ImportError::Store(StoreError::Changed | StoreError::Unknown)
            | ImportError::Claim(
                ClaimError::Lost
                    | ClaimError::Unconfirmed
                    | ClaimError::Store(StoreError::Changed | StoreError::Unknown)
            )
    )
}

fn outcome_done(result: &Result<ImportOutcome, ImportError>, local: Uuid) -> bool {
    matches!(
        result,
        Ok(outcome) if outcome.status == ImportStatus::Published
            && outcome.mappings.contains_key(&local)
    )
}

fn outcome_json(result: &Result<ImportOutcome, ImportError>) -> serde_json::Value {
    match result {
        Ok(outcome) => {
            let mappings: BTreeMap<String, String> = outcome
                .mappings
                .iter()
                .map(|(local, shared)| (local.to_string(), shared.to_string()))
                .collect();
            serde_json::json!({
                "status": format!("{:?}", outcome.status),
                "mappings": mappings,
                "batches": outcome.batches,
                "waiting": outcome.waiting.len(),
                "review": outcome.review.len(),
                "reclaim": outcome.reclaim.len(),
            })
        }
        Err(error) => serde_json::json!({"error": error.to_string()}),
    }
}

fn final_outcome(
    result: &Result<ImportOutcome, ImportError>,
    label: &str,
) -> Result<ImportOutcome, String> {
    match result {
        Ok(outcome) => Ok(outcome.clone()),
        Err(error) => Err(format!("{label} import failed: {error}")),
    }
}

#[allow(clippy::too_many_lines)] // One complete contention scenario with retry and assertions.
pub fn run_contention(store: &Arc<TcpStore>) -> Result<(), String> {
    let store = Arc::clone(store);
    let audio_bytes = env_usize("ECHO_BUDGET_AUDIO_BYTES", 2048);
    let run = run_index();
    let started_unix = wall_unix_seconds();
    let shared = Uuid::from_u128(0x3000);
    let remote_writer = Uuid::from_u128(0x3001);
    let pair = prepare_pair(
        &store,
        shared,
        remote_writer,
        (0x3100, 0x3101, 0x3110, 0x3111),
        audio_bytes,
    )?;
    let store_b = connect_store()?;
    store
        .reset()
        .map_err(|error| format!("reset store A: {error:?}"))?;
    store_b
        .reset()
        .map_err(|error| format!("reset store B: {error:?}"))?;
    pair.a.files.reset_stats();
    pair.b.files.reset_stats();
    pair.a.control.reset_stats();
    pair.b.control.reset_stats();
    let rusage_before = rusage()?;
    let scenario_started = Instant::now();

    let clock_a = WallClock::new();
    let clock_b = WallClock::new();
    let mut state_a = TransferState::default();
    let mut state_b = TransferState::default();
    let path_a = relative(&pair.a_path)?;
    let path_b = relative(&pair.b_path)?;
    let barrier = Barrier::new(2);
    let (thread_a, thread_b) = std::thread::scope(|scope| {
        let store_a = store.clone();
        let store_b = store_b.clone();
        let device_a = &pair.a;
        let device_b = &pair.b;
        let evidence_a = &pair.evidence_a;
        let evidence_b = &pair.evidence_b;
        let items_a = &pair.items_a;
        let items_b = &pair.items_b;
        let clock_a = &clock_a;
        let clock_b = &clock_b;
        let state_a = &mut state_a;
        let state_b = &mut state_b;
        let barrier = &barrier;
        let path_a = &path_a;
        let path_b = &path_b;
        let handle_a = scope.spawn(move || {
            barrier.wait();
            let mut transfer = GuardedTransfer::new(
                store_a.clone(),
                device_a.files.clone(),
                device_a.root,
                path_a.clone(),
            );
            run_import(
                device_a,
                &store_a,
                clock_a,
                ClaimPolicy::default(),
                state_a,
                evidence_a,
                items_a,
                &mut transfer,
            )
        });
        let handle_b = scope.spawn(move || {
            barrier.wait();
            let mut transfer = GuardedTransfer::new(
                store_b.clone(),
                device_b.files.clone(),
                device_b.root,
                path_b.clone(),
            );
            run_import(
                device_b,
                &store_b,
                clock_b,
                ClaimPolicy::default(),
                state_b,
                evidence_b,
                items_b,
                &mut transfer,
            )
        });
        let result_a = handle_a
            .join()
            .map_err(|_| "contention worker A panicked".to_owned());
        let result_b = handle_b
            .join()
            .map_err(|_| "contention worker B panicked".to_owned());
        (result_a, result_b)
    });
    // Preserve the typed ImportError across the thread boundary so the retry
    // loop can distinguish Pending/Changed from a terminal conflict.
    let mut typed_a: Result<ImportOutcome, ImportError> =
        thread_a.map_err(|message| format!("contention A panicked: {message}"))?;
    let mut typed_b: Result<ImportOutcome, ImportError> =
        thread_b.map_err(|message| format!("contention B panicked: {message}"))?;
    let mut attempt_log = vec![serde_json::json!({
        "round": 0,
        "a": outcome_json(&typed_a),
        "b": outcome_json(&typed_b),
    })];
    let mut attempts_a = 1usize;
    let mut attempts_b = 1usize;
    for round in 1..=8usize {
        let done_a = outcome_done(&typed_a, pair.a_id);
        let done_b = outcome_done(&typed_b, pair.b_id);
        if done_a && done_b {
            break;
        }
        if !done_a {
            if let Err(error) = &typed_a {
                if !retryable(error) {
                    return Err(format!("contention A error: {error}"));
                }
            }
            let mut transfer = GuardedTransfer::new(
                store.clone(),
                pair.a.files.clone(),
                pair.a.root,
                path_a.clone(),
            );
            typed_a = run_import(
                &pair.a,
                &store,
                &clock_a,
                ClaimPolicy::default(),
                &mut state_a,
                &pair.evidence_a,
                &pair.items_a,
                &mut transfer,
            );
            attempts_a += 1;
        }
        if !done_b {
            if let Err(error) = &typed_b {
                if !retryable(error) {
                    return Err(format!("contention B error: {error}"));
                }
            }
            let mut transfer = GuardedTransfer::new(
                store_b.clone(),
                pair.b.files.clone(),
                pair.b.root,
                path_b.clone(),
            );
            typed_b = run_import(
                &pair.b,
                &store_b,
                &clock_b,
                ClaimPolicy::default(),
                &mut state_b,
                &pair.evidence_b,
                &pair.items_b,
                &mut transfer,
            );
            attempts_b += 1;
        }
        attempt_log.push(serde_json::json!({
            "round": round,
            "a": outcome_json(&typed_a),
            "b": outcome_json(&typed_b),
        }));
    }
    if !outcome_done(&typed_a, pair.a_id) || !outcome_done(&typed_b, pair.b_id) {
        return Err(format!(
            "contention did not converge: a={:?} b={:?}",
            typed_a.as_ref().map(|o| o.status),
            typed_b.as_ref().map(|o| o.status)
        ));
    }
    let outcome_a = final_outcome(&typed_a, "A")?;
    let outcome_b = final_outcome(&typed_b, "B")?;

    let client_stats = add_stats(&store.stats(), &store_b.stats());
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
        .ok_or_else(|| "contention catalog has no shared song".to_owned())?;
    let winner = if shared_song == pair.a_id {
        "a"
    } else if shared_song == pair.b_id {
        "b"
    } else {
        return Err("contention shared song is neither local identity".into());
    };
    let expected = [
        ExpectedMapping {
            local: pair.a_id,
            shared: shared_song,
            digest: pair.digest,
            byte_len: audio_bytes as u64,
        },
        ExpectedMapping {
            local: pair.b_id,
            shared: shared_song,
            digest: pair.digest,
            byte_len: audio_bytes as u64,
        },
    ];
    let mappings_a = verify_mappings(&pair.a, &expected[..1])?;
    let mappings_b = verify_mappings(&pair.b, &expected[1..])?;
    let resource_ok = catalog.resources.len() == 1
        && catalog.resources[0].digest == pair.digest
        && catalog.resources[0].byte_len == audio_bytes as u64
        && catalog.resources[0].songs == vec![shared_song];

    let mut checks = Checks::new();
    checks.check("winner.known", true, "a or b", winner);
    checks.eq_bool(
        "outcome.a.published",
        true,
        outcome_a.status == ImportStatus::Published,
    );
    checks.eq_bool(
        "outcome.b.published",
        true,
        outcome_b.status == ImportStatus::Published,
    );
    checks.eq_bool(
        "outcome.a.mapping",
        true,
        outcome_a.mappings.get(&pair.a_id) == Some(&shared_song),
    );
    checks.eq_bool(
        "outcome.b.mapping",
        true,
        outcome_b.mappings.get(&pair.b_id) == Some(&shared_song),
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
        "content.server.open_bytes",
        0,
        server.stats.content_open_bytes,
    );
    checks.eq_u64(
        "content.client.open_bytes",
        0,
        client_stats.content_open_bytes,
    );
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

    checks.ge_u64("claims.server.creates", 1, server.stats.claim_creates);
    checks.le_u64(
        "claims.server.creates_bounded",
        2,
        server.stats.claim_creates,
    );
    checks.ge_u64("claims.server.replaces", 1, server.stats.claim_replaces);
    checks.ge_u64("claims.server.reads", 1, server.stats.claim_reads);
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
    checks.eq_u64(
        "claims.server.bytes_read_equals_client",
        server.stats.claim_bytes_read,
        client_stats.claim_bytes_read,
    );
    checks.eq_u64(
        "claims.server.bytes_written_equals_client",
        server.stats.claim_bytes_written,
        client_stats.claim_bytes_written,
    );
    checks.ge_u64("root.writes_ok", 1, server.stats.root_writes_ok);
    checks.le_u64("root.writes_ok_bounded", 2, server.stats.root_writes_ok);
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
        scenario: "contention".into(),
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
            "winner": winner,
            "shared_song": shared_song,
            "a_local": pair.a_id,
            "b_local": pair.b_id,
            "attempts": {"a": attempts_a, "b": attempts_b},
            "attempt_log": attempt_log,
            "mappings": {"a": mappings_a, "b": mappings_b},
            "outcome": {"a": outcome_json(&Ok(outcome_a)), "b": outcome_json(&Ok(outcome_b))},
            "fixtures": {"a": pair.fixture_a, "b": pair.fixture_b},
            "server_backend": SERVER_BACKEND,
            "wakeups": "unavailable (getrusage reports context switches only)",
        }),
        counter_self_check: self_check,
        server_backend: SERVER_BACKEND.into(),
        notes: vec![
            "two devices raced real Import::run paths over separate loopback connections".into(),
            "claim creates can be 2 when both conditionally attempt creation; only one holder transfers bytes".into(),
            "local directory uses the compact in-memory control plane; SQLite/local directory disk I/O is not modelled".into(),
            "server is a loopback counting stand-in; not RustFS, no TLS/auth/bucket versioning".into(),
            "max_rss_bytes is the process high-water mark, not an isolated window peak".into(),
            "wakeups are not directly measurable; voluntary/involuntary context switches are recorded instead".into(),
        ],
    };
    write_report(&report)
}

#[path = "contention/takeover.rs"]
mod takeover;
pub use takeover::run_takeover;
