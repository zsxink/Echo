//! Normal cleanup: full locked-root inventory, protected/unknown categories,
//! explicit confirmed deletion, root rotation and post-cleanup recovery.

use super::client::TcpStore;
use super::fixture::*;
use super::maintenance_common::*;
use super::metrics::*;
use super::scenarios::*;
use super::wire::WireConfig;
use super::Measured;
use echo_core::application::object_store::incremental::Incremental;
use echo_core::application::object_store::maintenance::{
    Cleanup, CleanupOptions, CleanupSelection, DeleteResult, LocalUsage, Orphan, OrphanKind,
    ProtectionInput, ProtectionReason, SpaceAmount, SpaceCategory, SpacePreview, StopReason,
    VersioningState,
};
use echo_core::application::object_store::Catalog;
use echo_core::application::ports::object_store::download::{
    DownloadFiles, DownloadIntent, Prefix,
};
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::VersionStore;
use echo_core::domain::library::durability::DurableResource;
use echo_core::domain::object_store::claims::{abandon_claim, complete_claim, new_claim};
use echo_core::domain::object_store::{blob_key, claim_key, Digest, Document, PageRef};
use serde_json::json;
use std::collections::BTreeSet;
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

struct Checkpoint {
    operation: Uuid,
    relative_path: String,
    bytes: u64,
    restored_offset: u64,
    restored_digest_matches: bool,
    present_after_cleanup: bool,
}

fn create_checkpoint(device: &Device, audio: &[u8], space: Uuid) -> Result<Checkpoint, String> {
    let journal = device.active_journal()?;
    let operation = Uuid::new_v4();
    let destination_path = "media/checkpoint-orphan.flac".to_owned();
    let intent = DownloadIntent {
        root: device.root,
        scope: journal.scope,
        operation,
        batch_digest: "sustained-maintenance-checkpoint".into(),
        expected: Vec::new(),
        mime: "audio/flac".into(),
        resource_space: space,
        destination: DurableResource {
            relative_path: destination_path,
            content_hash: Digest::of(audio).to_string(),
            byte_length: u64::try_from(audio.len()).map_err(|error| error.to_string())?,
        },
        previous: None,
    };
    let take = audio.len().clamp(1, 64);
    let partial = &audio[..take];
    let mut slot = device
        .files
        .stage(&intent)
        .map_err(|error| format!("stage download checkpoint: {error}"))?;
    let mut prefix: Prefix = slot
        .restore()
        .map_err(|error| format!("restore new checkpoint: {error}"))?
        .ok_or_else(|| "new download slot did not restore".to_owned())?;
    slot.write_all(partial)
        .map_err(|error| format!("write download checkpoint: {error}"))?;
    prefix.hasher.update(partial);
    prefix.offset = u64::try_from(partial.len()).map_err(|error| error.to_string())?;
    prefix.token = "checkpoint-token".into();
    slot.persist(&prefix)
        .map_err(|error| format!("persist download checkpoint: {error}"))?;
    drop(slot);

    let mut verify = device
        .files
        .stage(&intent)
        .map_err(|error| format!("stage checkpoint verify: {error}"))?;
    let restored = verify
        .restore()
        .map_err(|error| format!("restore checkpoint: {error}"))?
        .ok_or_else(|| "checkpoint restore returned None".to_owned())?;
    let expected_digest = Digest::of(partial).to_string();
    let restored_digest_matches = restored.hasher.finalize().to_hex().as_str() == expected_digest;
    drop(verify);
    let relative_path = format!("echo/tmp/{operation}/object.part");
    let present = device.files.list_relative()?.contains(&relative_path);
    if !present {
        return Err("download checkpoint staging file was not retained".into());
    }
    Ok(Checkpoint {
        operation,
        relative_path,
        bytes: u64::try_from(partial.len()).map_err(|error| error.to_string())?,
        restored_offset: restored.offset,
        restored_digest_matches,
        present_after_cleanup: false,
    })
}

fn claim_bytes(
    library_id: Uuid,
    space: Uuid,
    digest: Digest,
    byte_len: u64,
    writer_id: Uuid,
    ttl_seconds: u32,
) -> Result<Vec<u8>, String> {
    let claim = new_claim(
        library_id,
        space,
        digest,
        byte_len,
        writer_id,
        Uuid::new_v4(),
        ttl_seconds,
    )
    .map_err(|error| format!("new claim: {error}"))?;
    claim
        .encode()
        .map_err(|error| format!("encode claim: {error}"))
}

fn complete_claim_bytes(
    library_id: Uuid,
    space: Uuid,
    digest: Digest,
    byte_len: u64,
    writer_id: Uuid,
) -> Result<Vec<u8>, String> {
    let held = new_claim(
        library_id,
        space,
        digest,
        byte_len,
        writer_id,
        Uuid::new_v4(),
        3600,
    )
    .map_err(|error| format!("new complete claim: {error}"))?;
    let complete = complete_claim(&held, "\"complete-etag\"".into())
        .map_err(|error| format!("complete claim: {error}"))?;
    complete
        .encode()
        .map_err(|error| format!("encode complete claim: {error}"))
}

fn abandoned_claim_bytes(
    library_id: Uuid,
    space: Uuid,
    digest: Digest,
    byte_len: u64,
    writer_id: Uuid,
) -> Result<Vec<u8>, String> {
    let held = new_claim(
        library_id,
        space,
        digest,
        byte_len,
        writer_id,
        Uuid::new_v4(),
        3600,
    )
    .map_err(|error| format!("new abandoned claim: {error}"))?;
    let abandoned = abandon_claim(&held).map_err(|error| format!("abandon claim: {error}"))?;
    abandoned
        .encode()
        .map_err(|error| format!("encode abandoned claim: {error}"))
}

fn orphan<'a>(preview: &'a SpacePreview, key: &str) -> Option<&'a Orphan> {
    preview.orphans.iter().find(|item| item.key == key)
}

#[allow(clippy::too_many_lines)] // One complete normal maintenance fixture and assertion set.
pub fn run(admin: &Arc<TcpStore>, tag_base: u128, audio_bytes: usize) -> Result<Subcase, String> {
    admin
        .clear()
        .map_err(|error| format!("clear normal maintenance: {error:?}"))?;
    let fixture = build_fixture(admin, tag_base, audio_bytes)?;
    let head_snapshot = admin
        .head(None)
        .map_err(|error| format!("normal maintenance head: {error:?}"))?
        .ok_or_else(|| "normal maintenance requires a root".to_owned())?;
    let library_id = head_snapshot.head.library_id;
    let space = head_snapshot.head.resource_space_id;
    let old_version = head_snapshot.head.version;
    let old_publish_id = head_snapshot.head.publish_id;
    let now = wall_unix_seconds();
    let old_epoch = now.saturating_sub(10_000);
    admin
        .configure(&WireConfig {
            object_epoch_secs: Some(old_epoch),
            ..WireConfig::default()
        })
        .map_err(|error| format!("configure normal maintenance: {error:?}"))?;

    let unknown_bytes = b"unknown-bytes".to_vec();
    let unknown_key = "notes/keep.txt".to_owned();
    admin
        .seed_object(&unknown_key, &unknown_bytes, Some(old_epoch))
        .map_err(|error| format!("seed unknown object: {error:?}"))?;
    let old_probe = "probe/old".to_owned();
    admin
        .seed_object(&old_probe, b"old-probe", Some(old_epoch))
        .map_err(|error| format!("seed old probe: {error:?}"))?;
    let recent_probe = "probe/recent".to_owned();
    admin
        .seed_object(&recent_probe, b"recent-probe", Some(now))
        .map_err(|error| format!("seed recent probe: {error:?}"))?;
    let protected_probe = "probe/protected".to_owned();
    admin
        .seed_object(&protected_probe, b"protected-probe", Some(old_epoch))
        .map_err(|error| format!("seed protected probe: {error:?}"))?;
    let active_bytes = b"active-upload-orphan".to_vec();
    let active_digest = Digest::of(&active_bytes);
    let active_blob = blob_key(space, active_digest);
    admin
        .seed_object(&active_blob, &active_bytes, Some(old_epoch))
        .map_err(|error| format!("seed active upload blob: {error:?}"))?;
    admin
        .seed_upload(&active_blob, "upload-active", Some(old_epoch))
        .map_err(|error| format!("seed active multipart: {error:?}"))?;
    let old_original_bytes = b"old-audio-orphan".to_vec();
    let old_original_digest = Digest::of(&old_original_bytes);
    let old_original = blob_key(space, old_original_digest);
    admin
        .seed_object(&old_original, &old_original_bytes, Some(old_epoch))
        .map_err(|error| format!("seed old original: {error:?}"))?;

    let writer_id = fixture.a.writer_id;
    let held_digest = Digest::of(b"held-claim");
    let held_key = claim_key(space, held_digest);
    let held_bytes = claim_bytes(library_id, space, held_digest, 11, writer_id, 3600)?;
    admin
        .seed_object(&held_key, &held_bytes, Some(now.saturating_sub(100)))
        .map_err(|error| format!("seed held claim: {error:?}"))?;
    let expired_digest = Digest::of(b"expired-held-claim");
    let expired_key = claim_key(space, expired_digest);
    let expired_bytes = claim_bytes(library_id, space, expired_digest, 12, writer_id, 3600)?;
    admin
        .seed_object(&expired_key, &expired_bytes, Some(old_epoch))
        .map_err(|error| format!("seed expired held claim: {error:?}"))?;
    let complete_digest = Digest::of(b"complete-claim");
    let complete_key = claim_key(space, complete_digest);
    let complete_bytes = complete_claim_bytes(library_id, space, complete_digest, 13, writer_id)?;
    admin
        .seed_object(&complete_key, &complete_bytes, Some(old_epoch))
        .map_err(|error| format!("seed complete claim: {error:?}"))?;
    let abandoned_digest = Digest::of(b"abandoned-claim");
    let abandoned_key = claim_key(space, abandoned_digest);
    let abandoned_bytes =
        abandoned_claim_bytes(library_id, space, abandoned_digest, 14, writer_id)?;
    admin
        .seed_object(&abandoned_key, &abandoned_bytes, Some(old_epoch))
        .map_err(|error| format!("seed abandoned claim: {error:?}"))?;

    let catalog = Catalog::load(admin.as_ref())
        .map_err(|error| format!("normal maintenance catalog: {error}"))?;
    let page_key = catalog
        .snapshot()
        .head
        .indexes
        .iter()
        .map(|index| index.page.key.clone())
        .next()
        .ok_or_else(|| "fixture head has no referenced page".to_owned())?;
    let page_bytes = admin
        .read_object(&page_key, 64 * 1024 * 1024)
        .map_err(|error| format!("read referenced page: {error:?}"))?;
    let historical_page = PageRef::new(Uuid::new_v4(), Uuid::new_v4(), &page_bytes);
    admin
        .seed_object(&historical_page.key, &page_bytes, Some(old_epoch))
        .map_err(|error| format!("seed historical page: {error:?}"))?;

    admin
        .reset()
        .map_err(|error| format!("reset normal maintenance: {error:?}"))?;
    fixture.reset_measured_stats();
    let rusage_before = rusage()?;
    let server_before = admin
        .server_stats()
        .map_err(|error| format!("server before: {error:?}"))?;
    let started = Instant::now();

    let mut checkpoint = create_checkpoint(&fixture.a, &fixture.audio(0), space)?;
    let local_usage = LocalUsage {
        effective: SpaceAmount {
            objects: SONG_COUNT,
            bytes: u64::try_from(SONG_COUNT * audio_bytes).unwrap_or(u64::MAX),
        },
        protected: SpaceAmount {
            objects: 1,
            bytes: checkpoint.bytes,
        },
        ..LocalUsage::default()
    };
    let options = CleanupOptions::new(now)
        .with_grace(3600)
        .with_batch_size(4)
        .with_protection(ProtectionInput::complete().protect(protected_probe.clone()))
        .with_local(local_usage);
    let preview_before = Cleanup {
        version: admin.as_ref(),
        store: admin.as_ref(),
        options: &options,
    }
    .preview()
    .map_err(|error| format!("normal preview before: {error}"))?;
    let report = Cleanup {
        version: admin.as_ref(),
        store: admin.as_ref(),
        options: &options,
    }
    .confirm(&preview_before, &CleanupSelection::AllReclaimable)
    .map_err(|error| format!("normal confirm: {error}"))?;
    let preview_after = Cleanup {
        version: admin.as_ref(),
        store: admin.as_ref(),
        options: &options,
    }
    .preview()
    .map_err(|error| format!("normal preview after: {error}"))?;

    let client_stats = admin.stats();
    let server_after = admin
        .server_stats()
        .map_err(|error| format!("server after: {error:?}"))?;
    let server_stats = stats_delta(&server_before.stats, &server_after.stats);
    let client_rusage = Rusage::between(rusage_before, rusage()?);
    let server_rusage = Rusage::between(server_before.process_rusage, server_after.process_rusage);
    let file_stats = add_file_stats(&fixture.a.files.stats(), &fixture.b.files.stats());
    let control_stats = add_control_stats(&fixture.a.control.stats(), &fixture.b.control.stats());
    let wall_ms = elapsed_ms(started);
    let object_counts = server_after.object_counts.clone();
    let measured = Measured {
        client_stats,
        server_stats,
        client_rusage,
        server_window_rusage: server_rusage,
        server_process_rusage: server_after.process_rusage,
        file_stats,
        control_stats,
    };

    admin
        .reset()
        .map_err(|error| format!("reset normal verification: {error:?}"))?;
    let head_after = head_info(admin)?;
    let final_snapshot = admin
        .head(None)
        .map_err(|error| format!("normal final head: {error:?}"))?
        .ok_or_else(|| "normal final root missing".to_owned())?;
    let verification = verify_catalog_content(admin, SONG_COUNT, SONG_COUNT)?;
    let keys_after: BTreeSet<String> = admin
        .list_objects("")
        .map_err(|error| format!("list objects after cleanup: {error:?}"))?
        .into_iter()
        .map(|object| object.key)
        .collect();
    let relative_files = fixture.a.files.list_relative()?;
    checkpoint.present_after_cleanup = relative_files.contains(&checkpoint.relative_path);
    let journal_a = fixture.a.active_journal()?;
    let journal_b = fixture.b.active_journal()?;
    let open_a = Incremental::open(&journal_a, admin.as_ref())
        .map_err(|error| format!("normal open A: {error}"))?;
    let open_b = Incremental::open(&journal_b, admin.as_ref())
        .map_err(|error| format!("normal open B: {error}"))?;
    let final_pending = open_a.has_pending() || open_b.has_pending();
    let final_frozen =
        open_a.state().writer.frozen().is_some() || open_b.state().writer.frozen().is_some();

    let candidate_keys: BTreeSet<String> = preview_before
        .candidates
        .iter()
        .map(|candidate| candidate.key.clone())
        .collect();
    let issued_keys: BTreeSet<String> = report
        .issued
        .iter()
        .map(|issued| issued.key.clone())
        .collect();
    let issued_bytes: u64 = preview_before
        .candidates
        .iter()
        .map(|candidate| candidate.byte_len)
        .sum();
    let claim_byte_total = u64::try_from(
        held_bytes.len() + expired_bytes.len() + complete_bytes.len() + abandoned_bytes.len(),
    )
    .unwrap_or(u64::MAX);
    let visible_before = preview_before.effective.bytes
        + preview_before.protected.bytes
        + preview_before.reclaimable.bytes
        + preview_before.unknown.bytes;
    let protected_keys = [
        active_blob.as_str(),
        held_key.as_str(),
        recent_probe.as_str(),
        protected_probe.as_str(),
    ];
    let reclaimable_keys = [
        old_original.as_str(),
        old_probe.as_str(),
        historical_page.key.as_str(),
        expired_key.as_str(),
        complete_key.as_str(),
        abandoned_key.as_str(),
    ];
    let mut checks = Checks::new();
    checks.eq_bool(
        "maintenance.normal.preview_complete",
        true,
        preview_before.complete,
    );
    checks.eq_bool(
        "maintenance.normal.preview_after_complete",
        true,
        preview_after.complete,
    );
    checks.eq_bool(
        "maintenance.normal.versioning_disabled",
        true,
        preview_before.physical.versioning == VersioningState::Disabled,
    );
    checks.eq_u64(
        "maintenance.normal.visible_logical_bytes",
        visible_before,
        preview_before.physical.visible_logical_bytes.unwrap_or(0),
    );
    checks.eq_u64(
        "maintenance.normal.historical_version_bytes",
        0,
        preview_before
            .physical
            .historical_version_bytes
            .unwrap_or(u64::MAX),
    );
    checks.eq_bool(
        "maintenance.normal.incomplete_multipart_bytes_unknown",
        true,
        preview_before.physical.incomplete_multipart_bytes.is_none(),
    );
    checks.eq_bool(
        "maintenance.normal.total_physical_unknown_with_multipart",
        true,
        preview_before.physical.total_physical_bytes.is_none(),
    );
    checks.eq_usize(
        "maintenance.normal.claims_held",
        2,
        preview_before.costs.claims.held,
    );
    checks.eq_usize(
        "maintenance.normal.claims_complete",
        1,
        preview_before.costs.claims.complete,
    );
    checks.eq_usize(
        "maintenance.normal.claims_abandoned",
        1,
        preview_before.costs.claims.abandoned,
    );
    checks.eq_u64(
        "maintenance.normal.claims_bytes",
        claim_byte_total,
        preview_before.costs.claims.bytes,
    );
    checks.eq_bool(
        "maintenance.normal.multipart_uploads",
        true,
        preview_before.costs.incomplete_multipart.uploads == Some(1),
    );
    checks.eq_bool(
        "maintenance.normal.multipart_bytes_unknown",
        true,
        preview_before.costs.incomplete_multipart.bytes.is_none(),
    );
    checks.eq_bool(
        "maintenance.normal.multipart_limitation",
        true,
        preview_before
            .limitations
            .iter()
            .any(|note| note.contains("multipart")),
    );
    checks.eq_usize(
        "maintenance.normal.historical_pages",
        1,
        preview_before.costs.historical_pages.objects,
    );
    checks.eq_u64(
        "maintenance.normal.unknown_bytes",
        u64::try_from(unknown_bytes.len()).unwrap_or(0),
        preview_before.unknown.bytes,
    );
    checks.eq_usize(
        "maintenance.normal.unknown_keys",
        1,
        preview_before.unknown_keys.len(),
    );
    checks.eq_bool(
        "maintenance.normal.unknown_not_candidate",
        true,
        !candidate_keys.contains(&unknown_key),
    );
    for key in protected_keys {
        checks.eq_bool(
            &format!("maintenance.normal.protected_{}", key.replace('/', "_")),
            true,
            orphan(&preview_before, key).is_some_and(|item| {
                item.category == SpaceCategory::Protected && !candidate_keys.contains(key)
            }),
        );
    }
    checks.eq_bool(
        "maintenance.normal.active_upload_protected",
        true,
        orphan(&preview_before, &active_blob)
            .is_some_and(|item| item.protection == Some(ProtectionReason::ActiveUpload)),
    );
    checks.eq_bool(
        "maintenance.normal.grace_protected",
        true,
        orphan(&preview_before, &recent_probe)
            .is_some_and(|item| item.protection == Some(ProtectionReason::GracePeriod)),
    );
    checks.eq_bool(
        "maintenance.normal.explicit_protection",
        true,
        orphan(&preview_before, &protected_probe)
            .is_some_and(|item| item.protection == Some(ProtectionReason::PendingOrConflict)),
    );
    checks.eq_bool(
        "maintenance.normal.held_claim_protected",
        true,
        orphan(&preview_before, &held_key)
            .is_some_and(|item| item.protection == Some(ProtectionReason::Claim)),
    );
    for key in reclaimable_keys {
        checks.eq_bool(
            &format!("maintenance.normal.candidate_{}", key.replace('/', "_")),
            true,
            candidate_keys.contains(key)
                && orphan(&preview_before, key)
                    .is_some_and(|item| item.category == SpaceCategory::Reclaimable),
        );
    }
    checks.eq_bool(
        "maintenance.normal.historical_page_kind",
        true,
        orphan(&preview_before, &historical_page.key)
            .is_some_and(|item| item.kind == OrphanKind::HistoricalPage),
    );
    checks.eq_bool(
        "maintenance.normal.old_original_kind",
        true,
        orphan(&preview_before, &old_original)
            .is_some_and(|item| item.kind == OrphanKind::OldOriginal),
    );
    checks.eq_bool(
        "maintenance.normal.local_inventory",
        true,
        preview_before
            .local
            .is_some_and(|local| local.protected.bytes == checkpoint.bytes && local.complete),
    );
    checks.eq_bool(
        "maintenance.normal.report_completed",
        true,
        report.stop == StopReason::Completed,
    );
    checks.eq_bool("maintenance.normal.report_released", true, report.released);
    checks.eq_bool(
        "maintenance.normal.report_pending_empty",
        true,
        report.pending.is_empty(),
    );
    checks.eq_bool(
        "maintenance.normal.report_remaining_empty",
        true,
        report.remaining.is_empty(),
    );
    checks.eq_bool(
        "maintenance.normal.report_no_recovery",
        true,
        !report.recovery_required && !report.root_changed && !report.generation_changed,
    );
    checks.eq_usize(
        "maintenance.normal.report_issued_count",
        preview_before.candidates.len(),
        report.issued.len(),
    );
    checks.eq_bool(
        "maintenance.normal.report_issued_all_deleted",
        true,
        report
            .issued
            .iter()
            .all(|issued| issued.result == DeleteResult::Deleted),
    );
    checks.eq_bool(
        "maintenance.normal.report_issued_matches_candidates",
        true,
        issued_keys == candidate_keys,
    );
    checks.eq_u64(
        "maintenance.normal.server_object_deletes",
        u64::try_from(report.issued.len()).unwrap_or(0),
        measured.server_stats.object_deletes,
    );
    checks.eq_u64(
        "maintenance.normal.server_object_delete_bytes",
        issued_bytes,
        measured.server_stats.object_delete_bytes,
    );
    checks.ge_u64(
        "maintenance.normal.root_writes_ok",
        2,
        measured.server_stats.root_writes_ok,
    );
    checks.eq_u64(
        "maintenance.normal.root_writes_changed",
        0,
        measured.server_stats.root_writes_changed,
    );
    checks.eq_bool(
        "maintenance.normal.exit_present",
        true,
        report.exit.is_some(),
    );
    let exit = report
        .exit
        .as_ref()
        .ok_or_else(|| "normal maintenance exit missing".to_owned())?;
    checks.eq_u64(
        "maintenance.normal.exit_version",
        old_version.saturating_add(2),
        exit.version,
    );
    checks.eq_bool(
        "maintenance.normal.exit_space_rotated",
        true,
        exit.resource_space_id != space && exit.previous_resource_space_id == space,
    );
    checks.eq_bool(
        "maintenance.normal.exit_publish_rotated",
        true,
        exit.publish_id != old_publish_id,
    );
    checks.eq_bool(
        "maintenance.normal.final_head_normal",
        true,
        final_snapshot.head.mode == echo_core::domain::object_store::Mode::Normal
            && final_snapshot.head.maintenance.is_none()
            && final_snapshot.head.resource_space_id == exit.resource_space_id
            && final_snapshot.head.publish_id == exit.publish_id
            && final_snapshot.head.version == exit.version,
    );
    checks.eq_bool(
        "maintenance.normal.issued_absent",
        true,
        report
            .issued
            .iter()
            .all(|issued| !keys_after.contains(&issued.key)),
    );
    for key in protected_keys {
        checks.eq_bool(
            &format!("maintenance.normal.retained_{}", key.replace('/', "_")),
            true,
            keys_after.contains(key),
        );
    }
    checks.eq_bool(
        "maintenance.normal.unknown_retained",
        true,
        keys_after.contains(&unknown_key),
    );
    for key in [
        expired_key.as_str(),
        complete_key.as_str(),
        abandoned_key.as_str(),
        old_original.as_str(),
        old_probe.as_str(),
        historical_page.key.as_str(),
    ] {
        checks.eq_bool(
            &format!("maintenance.normal.deleted_{}", key.replace('/', "_")),
            true,
            !keys_after.contains(key),
        );
    }
    for song in &fixture.songs {
        let key = blob_key(space, song.digest);
        checks.eq_bool(
            &format!("maintenance.normal.valid_original_{}", song.shared),
            true,
            keys_after.contains(&key),
        );
    }
    check_catalog(&mut checks, "maintenance.normal", &verification, SONG_COUNT);
    checks.eq_bool(
        "maintenance.normal.checkpoint_present_after_cleanup",
        true,
        checkpoint.present_after_cleanup,
    );
    checks.eq_u64(
        "maintenance.normal.checkpoint_restored_offset",
        checkpoint.bytes,
        checkpoint.restored_offset,
    );
    checks.eq_bool(
        "maintenance.normal.checkpoint_restored_digest",
        true,
        checkpoint.restored_digest_matches,
    );
    checks.eq_bool("maintenance.normal.final_pending", false, final_pending);
    checks.eq_bool("maintenance.normal.final_frozen", false, final_frozen);
    checks.eq_bool(
        "maintenance.normal.preview_after_candidates_empty",
        true,
        preview_after.candidates.is_empty(),
    );
    checks.eq_usize(
        "maintenance.normal.preview_after_claims_held",
        1,
        preview_after.costs.claims.held,
    );
    checks.eq_usize(
        "maintenance.normal.preview_after_claims_complete",
        0,
        preview_after.costs.claims.complete,
    );
    checks.eq_usize(
        "maintenance.normal.preview_after_claims_abandoned",
        0,
        preview_after.costs.claims.abandoned,
    );
    checks.eq_u64(
        "maintenance.normal.preview_after_unknown_bytes",
        u64::try_from(unknown_bytes.len()).unwrap_or(0),
        preview_after.unknown.bytes,
    );
    checks.eq_bool(
        "maintenance.normal.preview_after_multipart",
        true,
        preview_after.costs.incomplete_multipart.uploads == Some(1)
            && preview_after.costs.incomplete_multipart.bytes.is_none(),
    );
    checks.eq_bool(
        "maintenance.normal.preview_after_physical_unknown",
        true,
        preview_after.physical.versioning == VersioningState::Disabled
            && preview_after.physical.historical_version_bytes == Some(0)
            && preview_after.physical.incomplete_multipart_bytes.is_none()
            && preview_after.physical.total_physical_bytes.is_none(),
    );
    checks.eq_usize(
        "maintenance.normal.preview_after_historical_pages",
        0,
        preview_after.costs.historical_pages.objects,
    );
    checks.eq_bool(
        "maintenance.normal.preview_after_active_protected",
        true,
        orphan(&preview_after, &active_blob)
            .is_some_and(|item| item.protection == Some(ProtectionReason::ActiveUpload)),
    );
    checks.eq_bool(
        "maintenance.normal.preview_after_held_protected",
        true,
        orphan(&preview_after, &held_key)
            .is_some_and(|item| item.protection == Some(ProtectionReason::Claim)),
    );
    let checks = checks.finish()?;
    let details = json!({
        "wall_ms": wall_ms,
        "fixture": fixture_scale(audio_bytes),
        "head_before": {
            "version": old_version,
            "publish_id": old_publish_id,
            "resource_space_id": space,
        },
        "head_after": head_after,
        "checkpoint": {
            "operation": checkpoint.operation.to_string(),
            "relative_path": checkpoint.relative_path,
            "bytes": checkpoint.bytes,
            "restored_offset": checkpoint.restored_offset,
            "restored_digest_matches": checkpoint.restored_digest_matches,
            "present_after_cleanup": checkpoint.present_after_cleanup,
        },
        "local_usage": {
            "effective_objects": SONG_COUNT,
            "effective_bytes": SONG_COUNT * audio_bytes,
            "protected_checkpoint_bytes": checkpoint.bytes,
        },
        "preview_before": inventory(&preview_before),
        "preview_after": inventory(&preview_after),
        "report": {
            "task_id": report.task_id.to_string(),
            "stop": format!("{:?}", report.stop),
            "released": report.released,
            "recovery_required": report.recovery_required,
            "root_changed": report.root_changed,
            "generation_changed": report.generation_changed,
            "issued": report.issued.iter().map(|issued| json!({
                "key": issued.key,
                "result": format!("{:?}", issued.result),
            })).collect::<Vec<_>>(),
            "pending": report.pending.len(),
            "remaining": report.remaining.len(),
            "exit": report.exit.as_ref().map(|exit| json!({
                "task_id": exit.task_id.to_string(),
                "purpose": format!("{:?}", exit.purpose),
                "previous_resource_space_id": exit.previous_resource_space_id,
                "resource_space_id": exit.resource_space_id,
                "publish_id": exit.publish_id,
                "version": exit.version,
            })),
        },
        "catalog": verification.facts.summary,
        "catalog_readable": verification.readable,
        "catalog_total_bytes": verification.total_bytes,
        "final_pending": final_pending,
        "final_frozen": final_frozen,
        "object_counts": object_counts,
        "measured": measured,
    });
    Ok(Subcase {
        details,
        measured,
        checks,
    })
}
