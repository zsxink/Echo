//! Unsupported claim conditional delete: the server denies both the normal
//! reclaim path and cleanup's conditional delete. The claim must be retained,
//! cleanup must stop without deleting other objects, and explicit recovery
//! must rotate the resource space.

use super::client::{GuardedTransfer, TcpStore};
use super::fixture::*;
use super::maintenance_common::*;
use super::metrics::*;
use super::scenarios::*;
use super::wire::WireConfig;
use super::Measured;
use echo_core::application::object_store::claims::{
    ClaimOutcome, ClaimPolicy, ReclaimOutcome, ReclaimReason, TransferState, UploadClaims,
};
use echo_core::application::object_store::maintenance::{
    recover_latest, Cleanup, CleanupOptions, CleanupSelection, DeleteResult, StopReason,
};
use echo_core::application::ports::object_store::claims::ClaimStore;
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::VersionStore;
use echo_core::domain::library::LibraryRelativePath;
use echo_core::domain::object_store::{
    blob_key, claim_key, ClaimState, Digest, Mode, Resource, ResourceKind,
};
use echo_core::infrastructure::core::WallClock;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

#[allow(clippy::too_many_lines)] // One complete unsupported-delete scenario and its assertions.
pub fn run(admin: &Arc<TcpStore>, tag_base: u128, audio_bytes: usize) -> Result<Subcase, String> {
    admin
        .clear()
        .map_err(|error| format!("clear deny maintenance: {error:?}"))?;
    let fixture = build_fixture(admin, tag_base, audio_bytes)?;
    let head_snapshot = admin
        .head(None)
        .map_err(|error| format!("deny maintenance head: {error:?}"))?
        .ok_or_else(|| "deny maintenance requires a root".to_owned())?;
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
        .map_err(|error| format!("configure deny maintenance: {error:?}"))?;
    admin
        .reset()
        .map_err(|error| format!("reset deny maintenance: {error:?}"))?;
    fixture.reset_measured_stats();
    let rusage_before = rusage()?;
    let server_before = admin
        .server_stats()
        .map_err(|error| format!("server before: {error:?}"))?;
    let started = Instant::now();

    let orphan_bytes = audio_for(77, audio_bytes.max(64));
    let orphan_digest = Digest::of(&orphan_bytes);
    let orphan_path = "media/deny-orphan.flac".to_owned();
    fixture
        .a
        .files
        .write_file(&orphan_path, &orphan_bytes)
        .map_err(|error| format!("write deny orphan: {error}"))?;
    let resource = Resource {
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
        fixture.a.writer_id,
    )
    .with_policy(ClaimPolicy::default());
    let mut transfer_state = TransferState::default();
    let relative = LibraryRelativePath::new(&orphan_path)
        .map_err(|error| format!("deny orphan path: {error}"))?;
    let mut transfer = GuardedTransfer::new(
        Arc::clone(admin),
        Arc::clone(&fixture.a.files),
        fixture.a.root,
        relative,
    );
    let claim_outcome = upload
        .run(
            &mut transfer_state,
            &resource,
            &mut |_: &Resource| false,
            &mut transfer
                as &mut dyn echo_core::application::ports::object_store::claims::OriginalTransfer,
        )
        .map_err(|error| format!("deny orphan upload: {error}"))?;
    let uploaded = match &claim_outcome {
        ClaimOutcome::Uploaded {
            token,
            completion,
            claim_token,
        } => {
            let complete = matches!(completion.state, ClaimState::Complete { .. });
            let _ = (token, claim_token);
            complete
        }
        other => return Err(format!("deny orphan upload outcome: {other:?}")),
    };
    let claim_key_value = claim_key(space, orphan_digest);
    let blob_key_value = blob_key(space, orphan_digest);

    admin
        .configure(&WireConfig {
            deny_claim_delete: Some(true),
            ..WireConfig::default()
        })
        .map_err(|error| format!("deny configure: {error:?}"))?;
    let reclaim_outcome = upload
        .reclaim(&resource, true, true)
        .map_err(|error| format!("deny reclaim: {error}"))?;
    let reclaim_label = format!("{reclaim_outcome:?}");
    let reclaim_retained = matches!(
        reclaim_outcome,
        ReclaimOutcome::Retained(ReclaimReason::Permission)
    );

    let options = CleanupOptions::new(now).with_grace(60).with_batch_size(16);
    let preview_before = Cleanup {
        version: admin.as_ref(),
        store: admin.as_ref(),
        options: &options,
    }
    .preview()
    .map_err(|error| format!("deny preview: {error}"))?;
    let candidate_keys: BTreeSet<String> = preview_before
        .candidates
        .iter()
        .map(|candidate| candidate.key.clone())
        .collect();
    let claim_candidate = candidate_keys.contains(&claim_key_value);
    let blob_candidate = candidate_keys.contains(&blob_key_value);
    let selection = CleanupSelection::Keys(BTreeSet::from([claim_key_value.clone()]));
    let report = Cleanup {
        version: admin.as_ref(),
        store: admin.as_ref(),
        options: &options,
    }
    .confirm(&preview_before, &selection)
    .map_err(|error| format!("deny confirm: {error}"))?;
    let maintenance_snapshot = admin
        .head(None)
        .map_err(|error| format!("deny maintenance head: {error:?}"))?
        .ok_or_else(|| "deny maintenance root missing".to_owned())?;
    let maintenance_root = maintenance_snapshot.head.mode == Mode::Maintenance
        && maintenance_snapshot
            .head
            .maintenance
            .is_some_and(|maintenance| maintenance.task_id == report.task_id);
    let recovery =
        recover_latest(admin.as_ref()).map_err(|error| format!("deny recover_latest: {error}"))?;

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
        .map_err(|error| format!("reset deny verification: {error:?}"))?;
    let head_after = head_info(admin)?;
    let final_snapshot = admin
        .head(None)
        .map_err(|error| format!("deny final head: {error:?}"))?
        .ok_or_else(|| "deny final root missing".to_owned())?;
    let observed_claim = admin
        .read_claim(space, orphan_digest)
        .map_err(|error| format!("read retained claim: {error:?}"))?;
    let claim_complete = observed_claim
        .as_ref()
        .is_some_and(|observed| matches!(observed.claim.state, ClaimState::Complete { .. }));
    let blob_after = admin
        .read_object(&blob_key_value, 16 * 1024 * 1024)
        .map_err(|error| format!("read retained blob: {error:?}"))?;
    let blob_readable = blob_after == orphan_bytes;
    let keys_after: BTreeSet<String> = admin
        .list_objects("")
        .map_err(|error| format!("deny list after: {error:?}"))?
        .into_iter()
        .map(|object| object.key)
        .collect();
    let claim_key_retained = keys_after.contains(&claim_key_value);
    let blob_key_retained = keys_after.contains(&blob_key_value);
    let verification = verify_catalog_content(admin, SONG_COUNT, SONG_COUNT)?;
    let preview_after = Cleanup {
        version: admin.as_ref(),
        store: admin.as_ref(),
        options: &options,
    }
    .preview()
    .map_err(|error| format!("deny preview after recovery: {error}"))?;
    let after_candidate_keys: BTreeSet<String> = preview_after
        .candidates
        .iter()
        .map(|candidate| candidate.key.clone())
        .collect();

    let mut checks = Checks::new();
    checks.eq_bool("maintenance.deny.upload_complete", true, uploaded);
    checks.eq_bool("maintenance.deny.reclaim_retained", true, reclaim_retained);
    checks.eq_bool(
        "maintenance.deny.preview_complete",
        true,
        preview_before.complete,
    );
    checks.eq_usize(
        "maintenance.deny.preview_claims_complete",
        1,
        preview_before.costs.claims.complete,
    );
    checks.eq_bool("maintenance.deny.claim_candidate", true, claim_candidate);
    checks.eq_bool("maintenance.deny.blob_candidate", true, blob_candidate);
    checks.eq_bool(
        "maintenance.deny.report_denied",
        true,
        report.stop == StopReason::Denied,
    );
    checks.eq_bool(
        "maintenance.deny.report_recovery_required",
        true,
        report.recovery_required,
    );
    checks.eq_bool(
        "maintenance.deny.report_not_released",
        true,
        !report.released,
    );
    checks.eq_bool(
        "maintenance.deny.report_no_exit",
        true,
        report.exit.is_none(),
    );
    checks.eq_bool(
        "maintenance.deny.report_pending_empty",
        true,
        report.pending.is_empty(),
    );
    checks.eq_bool(
        "maintenance.deny.report_remaining_empty",
        true,
        report.remaining.is_empty(),
    );
    checks.eq_usize("maintenance.deny.report_issued", 1, report.issued.len());
    checks.eq_bool(
        "maintenance.deny.issued_claim_denied",
        true,
        report.issued.len() == 1
            && report.issued[0].key == claim_key_value
            && report.issued[0].result == DeleteResult::Denied,
    );
    checks.eq_u64(
        "maintenance.deny.server_claim_deletes",
        1,
        measured.server_stats.claim_deletes,
    );
    checks.eq_u64(
        "maintenance.deny.server_object_deletes",
        1,
        measured.server_stats.object_deletes,
    );
    checks.eq_u64(
        "maintenance.deny.server_delete_bytes",
        0,
        measured.server_stats.object_delete_bytes,
    );
    checks.eq_bool("maintenance.deny.maintenance_root", true, maintenance_root);
    checks.eq_bool(
        "maintenance.deny.recovery_version",
        true,
        recovery.version == old_version.saturating_add(2)
            && recovery.previous_resource_space_id == space
            && recovery.resource_space_id != space,
    );
    checks.eq_bool(
        "maintenance.deny.recovery_publish_rotated",
        true,
        recovery.publish_id != old_publish_id,
    );
    checks.eq_bool(
        "maintenance.deny.final_head_normal",
        true,
        final_snapshot.head.mode == Mode::Normal
            && final_snapshot.head.maintenance.is_none()
            && final_snapshot.head.resource_space_id == recovery.resource_space_id
            && final_snapshot.head.publish_id == recovery.publish_id
            && final_snapshot.head.version == recovery.version,
    );
    checks.eq_bool(
        "maintenance.deny.claim_complete_after",
        true,
        claim_complete,
    );
    checks.eq_bool(
        "maintenance.deny.claim_key_retained",
        true,
        claim_key_retained,
    );
    checks.eq_bool("maintenance.deny.blob_readable_after", true, blob_readable);
    checks.eq_bool(
        "maintenance.deny.blob_key_retained",
        true,
        blob_key_retained,
    );
    checks.eq_bool(
        "maintenance.deny.no_wrong_delete",
        true,
        blob_readable && claim_complete,
    );
    check_catalog(&mut checks, "maintenance.deny", &verification, SONG_COUNT);
    checks.eq_bool(
        "maintenance.deny.preview_after_complete",
        true,
        preview_after.complete,
    );
    checks.eq_usize(
        "maintenance.deny.preview_after_claims_complete",
        1,
        preview_after.costs.claims.complete,
    );
    checks.eq_bool(
        "maintenance.deny.preview_after_claim_candidate",
        true,
        after_candidate_keys.contains(&claim_key_value),
    );
    checks.eq_bool(
        "maintenance.deny.preview_after_blob_candidate",
        true,
        after_candidate_keys.contains(&blob_key_value),
    );
    let checks = checks.finish()?;
    let details = json!({
        "wall_ms": wall_ms,
        "fixture": fixture_scale(audio_bytes),
        "reclaim_outcome": reclaim_label,
        "upload_outcome": "uploaded_complete",
        "claim": {
            "key": claim_key_value,
            "blob_key": blob_key_value,
            "digest": orphan_digest.to_string(),
            "byte_len": resource.byte_len,
            "complete_after": claim_complete,
            "claim_key_retained": claim_key_retained,
            "blob_readable": blob_readable,
            "blob_key_retained": blob_key_retained,
        },
        "preview_before": inventory(&preview_before),
        "preview_after": inventory(&preview_after),
        "report": {
            "task_id": report.task_id.to_string(),
            "stop": format!("{:?}", report.stop),
            "released": report.released,
            "recovery_required": report.recovery_required,
            "issued": report.issued.iter().map(|issued| json!({
                "key": issued.key,
                "result": format!("{:?}", issued.result),
            })).collect::<Vec<_>>(),
            "pending": report.pending.len(),
            "remaining": report.remaining.len(),
            "exit": report.exit.is_some(),
        },
        "maintenance_root": maintenance_root,
        "recovery": {
            "task_id": recovery.task_id.to_string(),
            "purpose": format!("{:?}", recovery.purpose),
            "previous_resource_space_id": recovery.previous_resource_space_id,
            "resource_space_id": recovery.resource_space_id,
            "publish_id": recovery.publish_id,
            "version": recovery.version,
        },
        "head_before": {
            "version": old_version,
            "publish_id": old_publish_id,
            "resource_space_id": space,
        },
        "head_after": head_after,
        "catalog": verification.facts.summary,
        "catalog_readable": verification.readable,
        "object_counts": object_counts,
        "measured": measured,
    });
    Ok(Subcase {
        details,
        measured,
        checks,
    })
}
