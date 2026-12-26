//! Device deletion and rejoin after shared plays, with a real complete claim
//! and orphan original left behind to verify claims, orphans, receipts and
//! final content survive without duplicate counts or duplicate resources.

use super::client::{GuardedTransfer, TcpStore};
use super::fixture::*;
use super::metrics::*;
use super::scenarios::*;
use super::wire::WireConfig;
use super::Measured;
use echo_core::application::object_store::batching::{BatchEvent, Dispatch};
use echo_core::application::object_store::claims::{
    ClaimOutcome, ClaimPolicy, TransferState, UploadClaims,
};
use echo_core::application::object_store::incremental::Incremental;
use echo_core::application::object_store::join::{Join, JoinOptions};
use echo_core::application::object_store::maintenance::{Cleanup, CleanupOptions};
use echo_core::application::ports::object_store::claims::{ClaimStore, OriginalTransfer};
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::VersionStore;
use echo_core::domain::library::{DeviceId, LibraryRelativePath};
use echo_core::domain::object_store::{
    blob_key, claim_key, ClaimState, Digest, Resource, ResourceKind,
};
use echo_core::infrastructure::core::WallClock;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

struct PlayOutcome {
    trace: RetryTrace,
}

fn play_batch(
    device: &Device,
    store: &TcpStore,
    local_song: Uuid,
    plays: u64,
) -> Result<PlayOutcome, String> {
    let journal = device.active_journal()?;
    let device_id = DeviceId::from_uuid(device.writer_id);
    let mut pass =
        Incremental::open(&journal, store).map_err(|error| format!("rejoin open: {error}"))?;
    let mut window = batch_window(false);
    let mut trace = RetryTrace::default();
    for play in 1..=plays {
        let saved = device
            .control
            .record_playback(local_song, Uuid::new_v4(), 3_000_000 + play, device_id)
            .map_err(|error| format!("rejoin playback {play}: {error}"))?;
        if !saved {
            return Err(format!("rejoin playback {play} was not saved"));
        }
        match window.on_event(
            BatchEvent::SavedPlays(1),
            std::time::Duration::from_millis(play),
        ) {
            Dispatch::Flush => {
                pass = flush_pass(
                    pass,
                    &journal,
                    store,
                    device.installation,
                    device.writer_id,
                    device_id,
                    &mut trace,
                )?;
            }
            Dispatch::Idle => (),
            Dispatch::Schedule(_) => return Err("unexpected timer schedule".into()),
        }
    }
    let sync = window.on_event(BatchEvent::Sync, std::time::Duration::from_millis(1_001));
    if sync != Dispatch::Flush {
        return Err("rejoin sync did not flush".into());
    }
    let _ = flush_pass(
        pass,
        &journal,
        store,
        device.installation,
        device.writer_id,
        device_id,
        &mut trace,
    )?;
    Ok(PlayOutcome { trace })
}

fn local_play_count(device: &Device, local_song: Uuid) -> u64 {
    u64::try_from(device.control.playback_event_count(local_song)).unwrap_or(u64::MAX)
}

fn join_device(
    device: &Device,
    store: &TcpStore,
    songs: &[SongSpec],
    audio_bytes: usize,
) -> Result<(MappingSummary, Vec<ExpectedMapping>), String> {
    let seed: Vec<_> = songs
        .iter()
        .enumerate()
        .map(|(index, _)| {
            (
                device_local(device, index),
                format!("media/b2-{index}.flac"),
                audio_for(index, audio_bytes),
            )
        })
        .collect();
    let seeded = seed_local(device, &seed)?;
    let join = Join {
        control: &device.control,
        projection: &device.projection,
        libraries: &device.libraries,
        files: device.files.as_ref(),
        version: store,
        content: store,
        originals: device.files.as_ref(),
        root: device.root,
        installation: device.installation,
        writer_id: device.writer_id,
        device: DeviceId::from_uuid(device.writer_id),
    };
    let options = JoinOptions::default();
    let preview = join
        .preview(&seeded.evidence, &options)
        .map_err(|error| format!("rejoin join preview: {error}"))?;
    let outcome = join
        .confirm(&preview, &seeded.evidence, &options)
        .map_err(|error| format!("rejoin join confirm: {error}"))?;
    if !outcome.complete {
        return Err("rejoin join did not complete".into());
    }
    let expected: Vec<ExpectedMapping> = songs
        .iter()
        .enumerate()
        .map(|(index, song)| ExpectedMapping {
            local: device_local(device, index),
            shared: song.shared,
            digest: song.digest,
            byte_len: song.byte_len,
        })
        .collect();
    let mappings = verify_mappings(device, &expected)?;
    Ok((mappings, expected))
}

const fn device_local(device: &Device, index: usize) -> Uuid {
    Uuid::from_u128(0x7_0000 + device.writer_id.as_u128() % 0x1000 + (index as u128) * 0x100)
}

pub struct RejoinOutcome {
    pub details: serde_json::Value,
    pub measured: Measured,
    pub checks: Vec<Check>,
}

#[allow(clippy::too_many_lines)] // One complete delete/rejoin scenario with assertions.
pub fn run_rejoin(
    admin: &Arc<TcpStore>,
    tag_base: u128,
    audio_bytes: usize,
) -> Result<RejoinOutcome, String> {
    admin
        .clear()
        .map_err(|error| format!("clear rejoin: {error:?}"))?;
    let Fixture {
        a,
        b,
        songs,
        audio_bytes: _,
        metrics: fixture_metrics,
        mappings: fixture_mappings,
    } = build_fixture(admin, tag_base, audio_bytes)?;
    let head_snapshot = admin
        .head(None)
        .map_err(|error| format!("rejoin head: {error:?}"))?
        .ok_or_else(|| "rejoin requires a root".to_owned())?;
    let library_id = head_snapshot.head.library_id;
    let space = head_snapshot.head.resource_space_id;
    let head_before = head_info(admin)?;
    let store_a = admin.fork()?;
    let store_b = admin.fork()?;
    let old_epoch = wall_unix_seconds().saturating_sub(10_000);
    admin
        .configure(&WireConfig {
            object_epoch_secs: Some(old_epoch),
            ..WireConfig::default()
        })
        .map_err(|error| format!("rejoin configure: {error:?}"))?;
    admin
        .reset()
        .map_err(|error| format!("reset rejoin: {error:?}"))?;
    a.files.reset_stats();
    a.control.reset_stats();
    b.files.reset_stats();
    b.control.reset_stats();
    let rusage_before = rusage()?;
    let server_before = admin
        .server_stats()
        .map_err(|error| format!("server before: {error:?}"))?;
    let started = Instant::now();

    let a_local = a_local_song(&songs, 0);
    let b_local = songs[0].local_b;
    let play_a = play_batch(&a, &store_a, a_local, 100)?;
    let play_b = play_batch(&b, &store_b, b_local, 50)?;
    let b_local_count = local_play_count(&b, b_local);
    let b_file_stats = b.files.stats();
    let b_control_stats = b.control.stats();
    let b_writer = b.writer_id.to_string();
    drop(b);

    let orphan_bytes = audio_for(99, audio_bytes.max(64));
    let orphan_digest = Digest::of(&orphan_bytes);
    let orphan_path = "media/orphan.flac".to_owned();
    a.files
        .write_file(&orphan_path, &orphan_bytes)
        .map_err(|error| format!("write orphan original: {error}"))?;
    let orphan_resource = Resource {
        digest: orphan_digest,
        byte_len: u64::try_from(orphan_bytes.len()).map_err(|error| error.to_string())?,
        resource_space_id: space,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![Uuid::new_v4()],
    };
    let clock = WallClock::new();
    let upload = UploadClaims::new(
        admin.as_ref(),
        admin.as_ref(),
        &clock,
        library_id,
        a.writer_id,
    )
    .with_policy(ClaimPolicy::default());
    let mut transfer_state = TransferState::default();
    let relative =
        LibraryRelativePath::new(&orphan_path).map_err(|error| format!("orphan path: {error}"))?;
    let mut transfer =
        GuardedTransfer::new(Arc::clone(admin), Arc::clone(&a.files), a.root, relative);
    let claim_outcome = upload
        .run(
            &mut transfer_state,
            &orphan_resource,
            &mut |_| false,
            &mut transfer as &mut dyn OriginalTransfer,
        )
        .map_err(|error| format!("orphan claim upload: {error}"))?;
    let claim_token = match &claim_outcome {
        ClaimOutcome::Uploaded {
            token,
            completion,
            claim_token,
        } => {
            if !matches!(completion.state, ClaimState::Complete { .. }) {
                return Err("orphan claim did not complete".into());
            }
            let _ = token;
            claim_token.clone()
        }
        other => return Err(format!("unexpected orphan claim outcome: {other:?}")),
    };

    let b2 = Device::new(tag_base + 0x800, tag_base + 0x802)?;
    let store_b2 = admin.fork()?;
    let (b2_mappings, _) = join_device(&b2, &store_b2, &songs, audio_bytes)?;
    let rejoined_local = device_local(&b2, 0);
    let play_b2 = play_batch(&b2, &store_b2, rejoined_local, 5)?;
    let rejoined_local_count = local_play_count(&b2, rejoined_local);
    let rejoined_file_stats = b2.files.stats();
    let rejoined_control_stats = b2.control.stats();
    let mut settle_trace = RetryTrace::default();
    settle_pair(
        &a,
        &b2,
        &store_a,
        &store_b2,
        admin.as_ref(),
        &mut settle_trace,
    )?;

    let client_stats = add_stats(
        &add_stats(
            &add_stats(&store_a.stats(), &store_b.stats()),
            &store_b2.stats(),
        ),
        &admin.stats(),
    );
    let server_after = admin
        .server_stats()
        .map_err(|error| format!("server after: {error:?}"))?;
    let server_stats = stats_delta(&server_before.stats, &server_after.stats);
    let client_rusage = Rusage::between(rusage_before, rusage()?);
    let server_rusage = Rusage::between(server_before.process_rusage, server_after.process_rusage);
    let file_stats = add_file_stats(
        &add_file_stats(&a.files.stats(), &b_file_stats),
        &rejoined_file_stats,
    );
    let control_stats = add_control_stats(
        &add_control_stats(&a.control.stats(), &b_control_stats),
        &rejoined_control_stats,
    );
    let wall_ms = elapsed_ms(started);
    let object_counts = server_after.object_counts.clone();

    admin
        .reset()
        .map_err(|error| format!("reset verification: {error:?}"))?;
    let head_after = head_info(admin)?;
    let facts = catalog_facts(admin)?;
    let b2_writer = b2.writer_id.to_string();
    let a_writer = a.writer_id.to_string();
    let mut expected = BTreeMap::new();
    let mut counters = BTreeMap::new();
    counters.insert(a_writer.clone(), 100);
    counters.insert(b_writer.clone(), 50);
    counters.insert(b2_writer.clone(), 5);
    expected.insert(songs[0].shared.to_string(), counters);
    let stats_consistent = facts.stats_counters == expected;
    let group_total: u64 = facts
        .stats_counters
        .values()
        .flat_map(BTreeMap::values)
        .sum();
    let mut expected_resources: Vec<(String, u64, String)> = songs
        .iter()
        .map(|song| {
            (
                song.digest.to_string(),
                song.byte_len,
                song.shared.to_string(),
            )
        })
        .collect();
    expected_resources.sort_by(|left, right| left.0.cmp(&right.0));
    let mut actual_resources: Vec<(String, u64, String)> = facts
        .resource_rows
        .iter()
        .map(|row| {
            (
                row.digest.clone(),
                row.byte_len,
                row.songs.first().cloned().unwrap_or_default(),
            )
        })
        .collect();
    actual_resources.sort_by(|left, right| left.0.cmp(&right.0));
    let catalog_consistent = facts.summary.songs == SONG_COUNT
        && facts.summary.audio_resources == SONG_COUNT
        && facts.summary.unique_audio_digests == SONG_COUNT
        && facts.summary.resources_single_song == SONG_COUNT
        && facts.summary.resource_songs_max == 1
        && facts.resource_rows.iter().all(|row| row.songs.len() == 1)
        && actual_resources == expected_resources
        && facts.song_ids == {
            let mut ids: Vec<String> = songs.iter().map(|song| song.shared.to_string()).collect();
            ids.sort();
            ids
        };
    let claim_key_value = claim_key(space, orphan_digest);
    let blob_key_value = blob_key(space, orphan_digest);
    let observed_claim = admin
        .read_claim(space, orphan_digest)
        .map_err(|error| format!("read orphan claim: {error:?}"))?;
    let claim_complete = observed_claim
        .as_ref()
        .is_some_and(|observed| matches!(observed.claim.state, ClaimState::Complete { .. }));
    let orphan_blob = admin
        .read_object(&blob_key_value, 16 * 1024 * 1024)
        .map_err(|error| format!("read orphan blob: {error:?}"))?;
    let orphan_blob_readable = orphan_blob == orphan_bytes;
    let cleanup_options = CleanupOptions::new(wall_unix_seconds())
        .with_grace(60)
        .with_batch_size(16);
    let preview = Cleanup {
        version: admin.as_ref(),
        store: admin.as_ref(),
        options: &cleanup_options,
    }
    .preview()
    .map_err(|error| format!("rejoin cleanup preview: {error}"))?;
    let candidate_keys: Vec<String> = preview
        .candidates
        .iter()
        .map(|candidate| candidate.key.clone())
        .collect();
    let claim_in_candidates = candidate_keys.iter().any(|key| key == &claim_key_value);
    let blob_in_candidates = candidate_keys.iter().any(|key| key == &blob_key_value);
    let mut final_content_verified = true;
    for song in &songs {
        let bytes = admin
            .read_object(&blob_key(space, song.digest), 16 * 1024 * 1024)
            .map_err(|error| format!("read final content: {error:?}"))?;
        if Digest::of(&bytes) != song.digest
            || u64::try_from(bytes.len()).ok() != Some(song.byte_len)
        {
            final_content_verified = false;
        }
    }
    let a_local_count = local_play_count(&a, a_local);
    let open_a_final = Incremental::open(&a.active_journal()?, admin.as_ref())
        .map_err(|error| format!("verify open A: {error}"))?;
    let open_b2_final = Incremental::open(&b2.active_journal()?, admin.as_ref())
        .map_err(|error| format!("verify open B2: {error}"))?;
    let final_pending = open_a_final.has_pending() || open_b2_final.has_pending();
    let final_frozen = open_a_final.state().writer.frozen().is_some()
        || open_b2_final.state().writer.frozen().is_some();
    let final_remaining = open_a_final.remaining() + open_b2_final.remaining();
    let mut trace = RetryTrace::default();
    trace.add(&play_a.trace);
    trace.add(&play_b.trace);
    trace.add(&play_b2.trace);
    trace.add(&settle_trace);

    let measured = Measured {
        client_stats,
        server_stats,
        client_rusage,
        server_window_rusage: server_rusage,
        server_process_rusage: server_after.process_rusage,
        file_stats,
        control_stats,
    };
    let mut checks = Checks::new();
    checks.eq_u64("rejoin.group_total_plays", 155, group_total);
    checks.eq_bool("rejoin.stats_consistent", true, stats_consistent);
    checks.eq_bool("rejoin.catalog_consistent", true, catalog_consistent);
    checks.eq_bool("rejoin.claim_complete", true, claim_complete);
    checks.eq_bool("rejoin.orphan_blob_readable", true, orphan_blob_readable);
    checks.eq_bool(
        "rejoin.claim_in_cleanup_candidates",
        true,
        claim_in_candidates,
    );
    checks.eq_bool(
        "rejoin.blob_in_cleanup_candidates",
        true,
        blob_in_candidates,
    );
    checks.eq_bool(
        "rejoin.final_content_verified",
        true,
        final_content_verified,
    );
    checks.eq_bool("rejoin.final_pending", false, final_pending);
    checks.eq_bool("rejoin.final_frozen", false, final_frozen);
    checks.eq_usize("rejoin.final_remaining", 0, final_remaining);
    checks.eq_u64("rejoin.local_count_a", 100, a_local_count);
    checks.eq_u64("rejoin.local_count_b_before_delete", 50, b_local_count);
    checks.eq_u64("rejoin.local_count_b2", 5, rejoined_local_count);
    checks.eq_usize("rejoin.receipts_after", 3, head_after.receipts.len());
    checks.eq_bool(
        "rejoin.receipt_a_present",
        true,
        head_after.receipts.contains_key(&a_writer),
    );
    checks.eq_bool(
        "rejoin.receipt_b_preserved",
        true,
        head_after.receipts.contains_key(&b_writer),
    );
    checks.eq_bool(
        "rejoin.receipt_b2_present",
        true,
        head_after.receipts.contains_key(&b2_writer),
    );
    checks.eq_usize("rejoin.mappings_expected", SONG_COUNT, b2_mappings.expected);
    checks.eq_usize(
        "rejoin.mappings_matched_local",
        SONG_COUNT,
        b2_mappings.matched_local,
    );
    checks.eq_usize(
        "rejoin.mappings_matched_shared",
        SONG_COUNT,
        b2_mappings.matched_shared,
    );
    checks.eq_usize(
        "rejoin.mappings_confirmed",
        SONG_COUNT,
        b2_mappings.confirmed,
    );
    checks.eq_usize(
        "rejoin.mappings_audio_match",
        SONG_COUNT,
        b2_mappings.audio_match,
    );
    checks.eq_usize(
        "rejoin.mappings_mismatches",
        0,
        b2_mappings.mismatches.len(),
    );
    checks.eq_bool("rejoin.cleanup_preview_complete", true, preview.complete);
    checks.eq_usize(
        "rejoin.cleanup_claims_complete",
        1,
        preview.costs.claims.complete,
    );
    checks.eq_usize(
        "rejoin.cleanup_old_originals",
        1,
        preview.costs.old_originals.objects,
    );
    checks.eq_u64(
        "rejoin.cleanup_old_original_bytes",
        orphan_resource.byte_len,
        preview.costs.old_originals.bytes,
    );
    checks.eq_u64("rejoin.cleanup_unknown_bytes", 0, preview.unknown.bytes);
    let checks = checks.finish()?;
    let details = serde_json::json!({
        "fixture": fixture_scale(audio_bytes),
        "fixture_metrics": fixture_metrics,
        "fixture_mappings": fixture_mappings,
        "wall_ms": wall_ms,
        "deleted_device": {
            "writer_id": b_writer,
            "plays": 50,
            "local_count": b_local_count,
        },
        "rejoined_device": {
            "writer_id": b2_writer,
            "plays": 5,
            "local_count": rejoined_local_count,
            "mappings": b2_mappings,
        },
        "plays": {
            "a": 100,
            "b_deleted": 50,
            "b2_rejoined": 5,
            "total": group_total,
        },
        "per_writer_counts": facts.stats_counters,
        "local_counts": {
            "a": a_local_count,
            "b2": rejoined_local_count,
        },
        "receipts_before": &head_before.receipts,
        "receipts_after": &head_after.receipts,
        "head_before": head_before,
        "head_after": head_after,
        "claim": {
            "key": claim_key_value,
            "blob_key": blob_key_value,
            "digest": orphan_digest.to_string(),
            "byte_len": orphan_resource.byte_len,
            "claim_token": claim_token,
            "complete": claim_complete,
            "blob_readable": orphan_blob_readable,
            "in_cleanup_candidates": claim_in_candidates,
            "blob_in_cleanup_candidates": blob_in_candidates,
        },
        "cleanup_preview": {
            "complete": preview.complete,
            "claims_complete": preview.costs.claims.complete,
            "claims_held": preview.costs.claims.held,
            "claims_abandoned": preview.costs.claims.abandoned,
            "old_originals_objects": preview.costs.old_originals.objects,
            "old_originals_bytes": preview.costs.old_originals.bytes,
            "candidate_count": preview.candidates.len(),
            "claim_in_candidates": claim_in_candidates,
            "blob_in_candidates": blob_in_candidates,
            "unknown_bytes": preview.unknown.bytes,
        },
        "catalog_consistent": catalog_consistent,
        "final_content_verified": final_content_verified,
        "resource_rows": facts.resource_rows,
        "stats_consistent": stats_consistent,
        "final_pending": final_pending,
        "final_frozen": final_frozen,
        "final_remaining": final_remaining,
        "retries": trace.events,
        "retry_requests": trace.retry_requests,
        "retry_read_bytes": trace.retry_read_bytes,
        "retry_write_bytes": trace.retry_write_bytes,
        "root_writes_ok": measured.server_stats.root_writes_ok,
        "root_writes_changed": measured.server_stats.root_writes_changed,
        "total_requests": measured.server_stats.total_requests,
        "content_creates": measured.server_stats.content_creates,
        "content_upload_bytes": measured.server_stats.content_upload_bytes,
        "object_counts": object_counts,
    });
    Ok(RejoinOutcome {
        details,
        measured,
        checks,
    })
}

const fn a_local_song(songs: &[SongSpec], index: usize) -> Uuid {
    songs[index].local_a
}
