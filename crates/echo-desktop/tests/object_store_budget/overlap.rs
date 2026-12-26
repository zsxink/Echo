//! 10,000-song full-overlap join with different local UUIDs and paths.

use super::client::TcpStore;
use super::metrics::*;
use super::scenarios::*;
use echo_core::application::object_store::join::{Initial, Join, JoinOptions};
use echo_core::domain::library::DeviceId;
use echo_core::domain::object_store::Digest;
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

#[allow(clippy::too_many_lines)] // One complete bidirectional overlap scenario.
pub fn run(store: &Arc<TcpStore>, direction: &str) -> Result<(), String> {
    let store = Arc::clone(store);
    let songs = env_usize("ECHO_BUDGET_OVERLAP_SONGS", 10_000);
    let audio_bytes = env_usize("ECHO_BUDGET_AUDIO_BYTES", 2048);
    let batch_size = env_usize("ECHO_BUDGET_OVERLAP_BATCH_SIZE", songs.max(1));
    let run = run_index();
    let started_unix = wall_unix_seconds();
    let (publisher_tag, publisher_writer, joiner_tag, joiner_writer) = if direction == "forward" {
        (0x2000u128, 0x2001u128, 0x2100u128, 0x2101u128)
    } else {
        (0x2200u128, 0x2201u128, 0x2300u128, 0x2301u128)
    };
    let publisher = Device::new(publisher_tag, publisher_writer)?;
    let joiner = Device::new(joiner_tag, joiner_writer)?;
    let pub_songs: Vec<_> = (0..songs)
        .map(|index| {
            (
                Uuid::from_u128(0x2_0000 + index as u128),
                format!("media/pub-{index:05}.flac"),
                audio_for(index, audio_bytes),
            )
        })
        .collect();
    let join_songs: Vec<_> = (0..songs)
        .map(|index| {
            (
                Uuid::from_u128(0x3_0000 + index as u128),
                format!("media/join-{index:05}.flac"),
                audio_for(index, audio_bytes),
            )
        })
        .collect();
    let publisher_ids: BTreeSet<Uuid> = pub_songs.iter().map(|(id, _, _)| *id).collect();
    let expected_pairs: Vec<ExpectedMapping> = join_songs
        .iter()
        .zip(pub_songs.iter())
        .map(|((local, _, bytes), (shared, _, _))| ExpectedMapping {
            local: *local,
            shared: *shared,
            digest: Digest::of(bytes),
            byte_len: bytes.len() as u64,
        })
        .collect();
    let expected_digests: BTreeSet<Digest> =
        expected_pairs.iter().map(|item| item.digest).collect();
    let pub_seeded = seed_local(&publisher, &pub_songs)?;
    let join_seeded = seed_local(&joiner, &join_songs)?;
    let total_audio = join_seeded.fixture.audio_bytes_total;
    drop(pub_songs);
    drop(join_songs);
    let local_files_before = joiner
        .files
        .list_relative()
        .map_err(|error| format!("list joiner files before: {error}"))?;

    // Publisher setup: exclusive first publication of the same content under
    // different UUIDs/paths. Setup metrics are reported separately.
    let setup_started = Instant::now();
    let setup_started_status = initial(&publisher, &store, batch_size)
        .start(&pub_seeded.evidence)
        .map_err(|error| format!("publisher initial start: {error}"))?;
    let mut setup_batches = 0usize;
    let mut setup_songs = 0usize;
    loop {
        let outcome = initial(&publisher, &store, batch_size)
            .publish_batch(&pub_seeded.evidence)
            .map_err(|error| format!("publisher initial batch: {error}"))?;
        if !outcome.published {
            break;
        }
        setup_batches = setup_batches.saturating_add(1);
        setup_songs = setup_songs.saturating_add(outcome.songs);
        if setup_batches > songs.saturating_add(4) {
            return Err("publisher initial publish did not converge".into());
        }
    }
    let setup_finished = initial(&publisher, &store, batch_size)
        .finish(&pub_seeded.evidence)
        .map_err(|error| format!("publisher initial finish: {error}"))?;
    let setup_wall_ms = elapsed_ms(setup_started);
    let setup_client = store.stats();
    let setup_server = capture_server(&store)?;
    let setup_files = publisher.files.stats();
    let setup_control = publisher.control.stats();

    // Join scenario window starts here.
    store
        .reset()
        .map_err(|error| format!("reset store: {error:?}"))?;
    joiner.files.reset_stats();
    joiner.control.reset_stats();
    let rusage_before = rusage()?;
    let scenario_started = Instant::now();

    let join = Join {
        control: &joiner.control,
        projection: &joiner.projection,
        libraries: &joiner.libraries,
        files: joiner.files.as_ref(),
        version: store.as_ref(),
        content: store.as_ref(),
        originals: joiner.files.as_ref(),
        root: joiner.root,
        installation: joiner.installation,
        writer_id: joiner.writer_id,
        device: DeviceId::from_uuid(joiner.writer_id),
    };
    let options = JoinOptions::default();
    let preview = join
        .preview(&join_seeded.evidence, &options)
        .map_err(|error| format!("join preview: {error}"))?;
    let outcome = join
        .confirm(&preview, &join_seeded.evidence, &options)
        .map_err(|error| format!("join confirm: {error}"))?;

    let client_stats = store.stats();
    let server = capture_server(&store)?;
    let file_stats = joiner.files.stats();
    let control_stats = joiner.control.stats();
    let rusage_after = rusage()?;
    let wall_ms = elapsed_ms(scenario_started);

    store
        .reset()
        .map_err(|error| format!("reset for verification: {error:?}"))?;
    let catalog = load_catalog_data(&store)?;
    let mut catalog_errors = Vec::new();
    let catalog_ids: BTreeSet<Uuid> = catalog.songs.keys().copied().collect();
    let catalog_digests: BTreeSet<Digest> = catalog.songs.values().copied().collect();
    if catalog_ids != publisher_ids {
        catalog_errors.push(format!(
            "catalog song ids differ: expected {}, actual {}",
            publisher_ids.len(),
            catalog_ids.len()
        ));
    }
    if catalog_digests != expected_digests {
        catalog_errors.push(format!(
            "catalog digests differ: expected {}, actual {}",
            expected_digests.len(),
            catalog_digests.len()
        ));
    }
    let mut resource_ok = 0usize;
    for row in &catalog.resources {
        if row.songs.len() == 1
            && catalog.songs.get(&row.songs[0]) == Some(&row.digest)
            && row.byte_len == audio_bytes as u64
        {
            resource_ok = resource_ok.saturating_add(1);
        }
    }
    let mappings = verify_mappings(&joiner, &expected_pairs)?;
    let local_files_after = joiner
        .files
        .list_relative()
        .map_err(|error| format!("list joiner files after: {error}"))?;
    let local_files_unchanged = local_files_before == local_files_after;
    let publisher_local_songs = publisher.local_song_count();
    let joiner_local_songs = joiner.local_song_count();

    let mut checks = Checks::new();
    checks.eq_usize("preview.reuse_items", songs, preview.reuse.items);
    checks.eq_u64("preview.reuse_bytes", total_audio, preview.reuse.bytes);
    checks.eq_usize("preview.upload_items", 0, preview.upload.items);
    checks.eq_u64("preview.upload_bytes", 0, preview.upload.bytes);
    checks.eq_usize("preview.download_items", 0, preview.download.items);
    checks.eq_u64("preview.download_bytes", 0, preview.download.bytes);
    checks.eq_usize("preview.links", songs, preview.links.len());
    checks.eq_usize("preview.conflicts", 0, preview.conflicts.len());
    checks.eq_usize("preview.pending", 0, preview.pending.len());
    checks.eq_bool("preview.initial_complete", true, preview.initial_complete);
    checks.eq_bool(
        "preview.awaiting_initial_completion",
        false,
        preview.awaiting_initial_completion,
    );
    checks.eq_bool("preview.fits", true, preview.fits);
    checks.eq_bool(
        "preview.has_blocking_conflict",
        false,
        preview.has_blocking_conflict(),
    );

    checks.eq_usize("outcome.reused_items", songs, outcome.reused.items);
    checks.eq_u64("outcome.reused_bytes", total_audio, outcome.reused.bytes);
    checks.eq_usize("outcome.uploaded_items", 0, outcome.uploaded.items);
    checks.eq_u64("outcome.uploaded_bytes", 0, outcome.uploaded.bytes);
    checks.eq_usize("outcome.downloaded_items", 0, outcome.downloaded.items);
    checks.eq_u64("outcome.downloaded_bytes", 0, outcome.downloaded.bytes);
    checks.eq_usize("outcome.links", songs, outcome.links);
    checks.eq_usize("outcome.mapped", songs, outcome.mapped);
    checks.eq_bool("outcome.complete", true, outcome.complete);
    checks.eq_usize("outcome.missing", 0, outcome.missing.len());
    checks.eq_usize("outcome.pending", 0, outcome.pending.len());

    // Zero audio upload/download and zero audio re-hashing.
    checks.eq_u64(
        "audio.server.content_requests",
        0,
        server.stats.content_requests(),
    );
    checks.eq_u64(
        "audio.client.content_requests",
        0,
        client_stats.content_requests(),
    );
    checks.eq_u64("audio.server.opens", 0, server.stats.content_opens);
    checks.eq_u64("audio.server.creates", 0, server.stats.content_creates);
    checks.eq_u64(
        "audio.server.open_bytes",
        0,
        server.stats.content_open_bytes,
    );
    checks.eq_u64(
        "audio.server.upload_bytes",
        0,
        server.stats.content_upload_bytes,
    );
    checks.eq_u64(
        "audio.server.content_open_hashed",
        0,
        server.stats.content_open_hashed_bytes,
    );
    checks.eq_u64(
        "audio.server.content_create_hashed",
        0,
        server.stats.content_create_hashed_bytes,
    );
    checks.eq_u64(
        "audio.server.original_heads",
        0,
        server.stats.original_heads,
    );
    checks.eq_u64("audio.client.opens", 0, client_stats.content_opens);
    checks.eq_u64("audio.client.creates", 0, client_stats.content_creates);
    checks.eq_u64(
        "audio.client.open_bytes",
        0,
        client_stats.content_open_bytes,
    );
    checks.eq_u64(
        "audio.client.upload_bytes",
        0,
        client_stats.content_upload_bytes,
    );
    checks.eq_u64(
        "audio.client.open_hashed",
        0,
        client_stats.content_open_hashed_bytes,
    );
    checks.eq_u64(
        "audio.client.create_hashed",
        0,
        client_stats.content_create_hashed_bytes,
    );
    checks.eq_u64(
        "audio.client.original_heads",
        0,
        client_stats.original_heads,
    );
    checks.eq_u64(
        "audio.client.upload_buffer_peak",
        0,
        client_stats.upload_buffer_peak_bytes,
    );
    checks.eq_u64(
        "audio.client.original_read_bytes",
        0,
        file_stats.original_read_bytes,
    );
    checks.eq_u64("audio.client.original_opens", 0, file_stats.original_opens);
    checks.eq_u64(
        "audio.client.download_stage_bytes",
        0,
        file_stats.download_stage_bytes,
    );
    checks.eq_u64(
        "audio.client.download_stage_peak",
        0,
        file_stats.download_stage_peak_bytes,
    );
    checks.eq_u64(
        "audio.client.download_publish_count",
        0,
        file_stats.download_publish_count,
    );
    checks.eq_u64(
        "audio.client.download_verify_hashed",
        0,
        file_stats.download_verify_hashed_bytes,
    );
    checks.eq_u64(
        "audio.client.download_restore_hashed",
        0,
        file_stats.download_restore_hashed_bytes,
    );

    // Zero claims and zero per-song HEAD / content probes.
    checks.eq_u64("claims.server.requests", 0, server.stats.claim_requests());
    checks.eq_u64("claims.client.requests", 0, client_stats.claim_requests());
    checks.eq_u64("claims.server.reads", 0, server.stats.claim_reads);
    checks.eq_u64("claims.server.creates", 0, server.stats.claim_creates);
    checks.eq_u64("claims.server.replaces", 0, server.stats.claim_replaces);
    checks.eq_u64("claims.server.deletes", 0, server.stats.claim_deletes);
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
    checks.le_u64("head.not_per_song", songs as u64, server.stats.head_gets);
    checks.eq_u64(
        "head.client_equals_server",
        server.stats.head_gets,
        client_stats.head_gets,
    );
    checks.eq_u64(
        "head.conditional_client_equals_server",
        server.stats.conditional_head_gets,
        client_stats.conditional_head_gets,
    );

    // Metadata-only reads and no writes.
    checks.eq_u64("pages.server.puts", 0, server.stats.page_puts);
    checks.eq_u64("pages.client.puts", 0, client_stats.page_puts);
    checks.eq_u64(
        "pages.server.gets",
        server.stats.page_gets,
        client_stats.page_gets,
    );
    checks.ge_u64("pages.gets_positive", 1, server.stats.page_gets);
    checks.eq_u64(
        "pages.server.get_bytes",
        server.stats.page_get_bytes,
        client_stats.page_get_bytes,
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
    checks.eq_u64("root.writes", 0, server.stats.root_writes);
    checks.eq_u64("root.writes_ok", 0, server.stats.root_writes_ok);
    checks.eq_u64("root.writes_changed", 0, server.stats.root_writes_changed);
    checks.eq_u64(
        "server.disk_write_bytes",
        0,
        server.stats.server_disk_write_bytes,
    );
    checks.eq_u64(
        "server.disk_read_bytes",
        server.stats.page_get_bytes,
        server.stats.server_disk_read_bytes,
    );
    checks.eq_u64(
        "server.staging_writes",
        0,
        server.stats.server_staging_writes,
    );
    checks.eq_u64("server.staging_bytes", 0, server.stats.server_staging_bytes);
    checks.eq_u64(
        "server.staging_peak",
        0,
        server.stats.server_staging_peak_bytes,
    );
    client_and_server_total_checks(&mut checks, &client_stats, &server.stats);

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
        "catalog.single_song_resources",
        songs,
        catalog.summary.resources_single_song,
    );
    checks.eq_u64(
        "catalog.audio_bytes",
        total_audio,
        catalog.summary.audio_resource_bytes,
    );
    checks.eq_usize("catalog.resource_ok", songs, resource_ok);
    checks.eq_bool("catalog.song_ids_match", true, catalog_ids == publisher_ids);
    checks.eq_bool(
        "catalog.digests_match",
        true,
        catalog_digests == expected_digests,
    );
    checks.eq_usize("local.publisher_songs", songs, publisher_local_songs);
    checks.eq_usize("local.joiner_songs", songs, joiner_local_songs);
    checks.eq_usize("mapping.expected", songs, mappings.expected);
    checks.eq_usize("mapping.matched_local", songs, mappings.matched_local);
    checks.eq_usize("mapping.matched_shared", songs, mappings.matched_shared);
    checks.eq_usize("mapping.confirmed", songs, mappings.confirmed);
    checks.eq_usize("mapping.audio_match", songs, mappings.audio_match);
    checks.eq_usize("mapping.unique_audio_basis", songs, mappings.unique_audio);
    checks.eq_usize("mapping.mismatches", 0, mappings.mismatches.len());
    checks.eq_bool("local.files_unchanged", true, local_files_unchanged);
    checks.eq_u64(
        "server.contents",
        songs as u64,
        server.object_counts.contents,
    );
    checks.eq_u64("server.claims", 0, server.object_counts.claims);
    let checks = checks.finish()?;

    let self_check = ensure_self_check(&store)?;
    let report = ScenarioReport {
        scenario: format!("overlap_{direction}"),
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
        fixture: join_seeded.fixture,
        catalog: catalog.summary,
        checks,
        details: serde_json::json!({
            "direction": direction,
            "publisher": {"local": publisher.local.as_uuid(), "writer_id": publisher.writer_id},
            "joiner": {"local": joiner.local.as_uuid(), "writer_id": joiner.writer_id},
            "preview": {
                "reuse": {"items": preview.reuse.items, "bytes": preview.reuse.bytes},
                "upload": {"items": preview.upload.items, "bytes": preview.upload.bytes},
                "download": {"items": preview.download.items, "bytes": preview.download.bytes},
                "links": preview.links.len(),
                "conflicts": preview.conflicts.len(),
                "pending": preview.pending.len(),
                "initial_complete": preview.initial_complete,
                "awaiting_initial_completion": preview.awaiting_initial_completion,
                "remote_version": preview.remote_version,
                "required_bytes": preview.required_bytes,
            },
            "outcome": {
                "reused": {"items": outcome.reused.items, "bytes": outcome.reused.bytes},
                "uploaded": {"items": outcome.uploaded.items, "bytes": outcome.uploaded.bytes},
                "downloaded": {"items": outcome.downloaded.items, "bytes": outcome.downloaded.bytes},
                "links": outcome.links,
                "mapped": outcome.mapped,
                "missing": outcome.missing.len(),
                "pending": outcome.pending.len(),
                "complete": outcome.complete,
                "remote_version": outcome.remote_version,
            },
            "mappings": mappings,
            "catalog_errors": catalog_errors,
            "local_files": {"before": local_files_before.len(), "after": local_files_after.len()},
            "publisher_setup": {
                "wall_ms": setup_wall_ms,
                "fixture": pub_seeded.fixture,
                "started_pending": setup_started_status.pending_songs,
                "batches": setup_batches,
                "published_songs": setup_songs,
                "complete": setup_finished.complete,
                "remote_version": setup_finished.remote_version,
                "mode": format!("{:?}", setup_finished.mode),
                "client_stats": setup_client,
                "server_stats": setup_server.stats,
                "file_stats": setup_files,
                "control_stats": setup_control,
            },
            "server_backend": SERVER_BACKEND,
            "wakeups": "unavailable (getrusage reports context switches only)",
        }),
        counter_self_check: self_check,
        server_backend: SERVER_BACKEND.into(),
        notes: vec![
            "audio bytes, audio hashing and per-song HEAD requests are zero; metadata pages are still read and hashed by Core".into(),
            "local directory uses the compact in-memory control plane; SQLite/local directory disk I/O is not modelled".into(),
            "server is a loopback counting stand-in; not RustFS, no TLS/auth/bucket versioning".into(),
            "max_rss_bytes is the process high-water mark, not an isolated window peak".into(),
            "wakeups are not directly measurable; voluntary/involuntary context switches are recorded instead".into(),
        ],
    };
    write_report(&report)
}
