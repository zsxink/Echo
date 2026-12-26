//! Bucket versioning enabled: historical versions are counted separately,
//! normal cleanup deletes only the confirmed unreferenced probe, history is
//! retained, and total physical usage stays explicitly unknown.

use super::client::TcpStore;
use super::fixture::*;
use super::maintenance_common::*;
use super::metrics::*;
use super::scenarios::*;
use super::wire::{WireConfig, WireSeedVersion};
use super::Measured;
use echo_core::application::object_store::maintenance::{
    Cleanup, CleanupOptions, CleanupSelection, DeleteResult, SpaceAmount, StopReason,
    VersioningState,
};
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::VersionStore;
use echo_core::domain::object_store::{blob_key, Mode};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

const HISTORY_KEY: &str =
    "pages/11111111-1111-1111-1111-111111111111/22222222-2222-2222-2222-222222222222";

#[allow(clippy::too_many_lines)] // One complete versioning-enabled scenario and its assertions.
pub fn run(admin: &Arc<TcpStore>, tag_base: u128, audio_bytes: usize) -> Result<Subcase, String> {
    admin
        .clear()
        .map_err(|error| format!("clear versioning maintenance: {error:?}"))?;
    let fixture = build_fixture(admin, tag_base, audio_bytes)?;
    let head_snapshot = admin
        .head(None)
        .map_err(|error| format!("versioning maintenance head: {error:?}"))?
        .ok_or_else(|| "versioning maintenance requires a root".to_owned())?;
    let space = head_snapshot.head.resource_space_id;
    let old_version = head_snapshot.head.version;
    let old_publish_id = head_snapshot.head.publish_id;
    let now = wall_unix_seconds();
    let old_epoch = now.saturating_sub(10_000);
    admin
        .configure(&WireConfig {
            versioning: Some(true),
            object_epoch_secs: Some(old_epoch),
            ..WireConfig::default()
        })
        .map_err(|error| format!("configure versioning maintenance: {error:?}"))?;
    let old_probe = "probe/versioned-old".to_owned();
    let old_probe_bytes = b"versioned-old-probe".to_vec();
    admin
        .seed_object(&old_probe, &old_probe_bytes, Some(old_epoch))
        .map_err(|error| format!("seed versioned probe: {error:?}"))?;
    admin
        .seed_version(&WireSeedVersion {
            key: HISTORY_KEY.into(),
            version_id: "v1".into(),
            is_latest: false,
            delete_marker: false,
            byte_len: 300,
            modified_epoch_secs: Some(old_epoch),
        })
        .map_err(|error| format!("seed historical version v1: {error:?}"))?;
    admin
        .seed_version(&WireSeedVersion {
            key: HISTORY_KEY.into(),
            version_id: "v2".into(),
            is_latest: false,
            delete_marker: true,
            byte_len: 0,
            modified_epoch_secs: Some(old_epoch),
        })
        .map_err(|error| format!("seed historical version v2: {error:?}"))?;
    admin
        .reset()
        .map_err(|error| format!("reset versioning maintenance: {error:?}"))?;
    fixture.reset_measured_stats();
    let rusage_before = rusage()?;
    let server_before = admin
        .server_stats()
        .map_err(|error| format!("server before: {error:?}"))?;
    let started = Instant::now();

    let options = CleanupOptions::new(now).with_grace(60).with_batch_size(16);
    let preview_before = Cleanup {
        version: admin.as_ref(),
        store: admin.as_ref(),
        options: &options,
    }
    .preview()
    .map_err(|error| format!("versioning preview before: {error}"))?;
    let selection = CleanupSelection::Keys(BTreeSet::from([old_probe.clone()]));
    let report = Cleanup {
        version: admin.as_ref(),
        store: admin.as_ref(),
        options: &options,
    }
    .confirm(&preview_before, &selection)
    .map_err(|error| format!("versioning confirm: {error}"))?;
    let preview_after = Cleanup {
        version: admin.as_ref(),
        store: admin.as_ref(),
        options: &options,
    }
    .preview()
    .map_err(|error| format!("versioning preview after: {error}"))?;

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
        .map_err(|error| format!("reset versioning verification: {error:?}"))?;
    let head_after = head_info(admin)?;
    let final_snapshot = admin
        .head(None)
        .map_err(|error| format!("versioning final head: {error:?}"))?
        .ok_or_else(|| "versioning final root missing".to_owned())?;
    let listing = admin
        .list_versions("")
        .map_err(|error| format!("list versions after: {error:?}"))?;
    let history_objects = listing
        .versions
        .iter()
        .filter(|version| !version.is_latest || version.delete_marker)
        .count();
    let history_bytes: u64 = listing
        .versions
        .iter()
        .filter(|version| !version.is_latest || version.delete_marker)
        .map(|version| version.byte_len)
        .sum();
    let v1_present = listing.versions.iter().any(|version| {
        version.key == HISTORY_KEY
            && version.version_id == "v1"
            && !version.is_latest
            && !version.delete_marker
            && version.byte_len == 300
    });
    let delete_marker_present = listing.versions.iter().any(|version| {
        version.key == HISTORY_KEY && version.version_id == "v2" && version.delete_marker
    });
    let keys_after: BTreeSet<String> = admin
        .list_objects("")
        .map_err(|error| format!("versioning list objects after: {error:?}"))?
        .into_iter()
        .map(|object| object.key)
        .collect();
    let verification = verify_catalog_content(admin, SONG_COUNT, SONG_COUNT)?;
    let visible_before = preview_before.effective.bytes
        + preview_before.protected.bytes
        + preview_before.reclaimable.bytes
        + preview_before.unknown.bytes;
    let before_history = preview_before.costs.bucket_versions.history;
    let after_history = preview_after.costs.bucket_versions.history;
    let old_probe_len = u64::try_from(old_probe_bytes.len()).unwrap_or(0);
    let mut checks = Checks::new();
    checks.eq_bool(
        "maintenance.versioning.preview_complete",
        true,
        preview_before.complete,
    );
    checks.eq_bool(
        "maintenance.versioning.preview_after_complete",
        true,
        preview_after.complete,
    );
    checks.eq_bool(
        "maintenance.versioning.before_enabled",
        true,
        preview_before.physical.versioning == VersioningState::Enabled
            && preview_before.costs.bucket_versions.state == VersioningState::Enabled,
    );
    checks.eq_bool(
        "maintenance.versioning.before_history",
        true,
        before_history
            == Some(SpaceAmount {
                objects: 2,
                bytes: 300,
            }),
    );
    checks.eq_bool(
        "maintenance.versioning.before_entries_present",
        true,
        preview_before.costs.bucket_versions.entries.is_some(),
    );
    checks.eq_bool(
        "maintenance.versioning.before_physical_history",
        true,
        preview_before.physical.historical_version_bytes == Some(300),
    );
    checks.eq_bool(
        "maintenance.versioning.before_physical_total_unknown",
        true,
        preview_before.physical.total_physical_bytes.is_none(),
    );
    checks.eq_bool(
        "maintenance.versioning.before_incomplete_multipart",
        true,
        preview_before.physical.incomplete_multipart_bytes == Some(0),
    );
    checks.eq_u64(
        "maintenance.versioning.visible_logical_bytes",
        visible_before,
        preview_before.physical.visible_logical_bytes.unwrap_or(0),
    );
    checks.eq_bool(
        "maintenance.versioning.probe_candidate",
        true,
        preview_before
            .candidates
            .iter()
            .any(|candidate| candidate.key == old_probe),
    );
    checks.eq_bool(
        "maintenance.versioning.report_completed",
        true,
        report.stop == StopReason::Completed && report.released,
    );
    checks.eq_usize(
        "maintenance.versioning.issued_count",
        1,
        report.issued.len(),
    );
    checks.eq_bool(
        "maintenance.versioning.issued_probe_deleted",
        true,
        report.issued.len() == 1
            && report.issued[0].key == old_probe
            && report.issued[0].result == DeleteResult::Deleted,
    );
    checks.eq_bool(
        "maintenance.versioning.report_clean",
        true,
        report.pending.is_empty()
            && report.remaining.is_empty()
            && !report.recovery_required
            && !report.root_changed
            && !report.generation_changed,
    );
    checks.eq_u64(
        "maintenance.versioning.server_object_deletes",
        1,
        measured.server_stats.object_deletes,
    );
    checks.eq_u64(
        "maintenance.versioning.server_delete_bytes",
        old_probe_len,
        measured.server_stats.object_delete_bytes,
    );
    checks.ge_u64(
        "maintenance.versioning.version_lists",
        3,
        measured.server_stats.version_lists,
    );
    checks.ge_u64(
        "maintenance.versioning.root_writes_ok",
        2,
        measured.server_stats.root_writes_ok,
    );
    checks.eq_u64(
        "maintenance.versioning.root_writes_changed",
        0,
        measured.server_stats.root_writes_changed,
    );
    checks.eq_bool(
        "maintenance.versioning.exit_present",
        true,
        report.exit.is_some(),
    );
    let exit = report
        .exit
        .as_ref()
        .ok_or_else(|| "versioning maintenance exit missing".to_owned())?;
    checks.eq_u64(
        "maintenance.versioning.exit_version",
        old_version.saturating_add(2),
        exit.version,
    );
    checks.eq_bool(
        "maintenance.versioning.exit_space_rotated",
        true,
        exit.resource_space_id != space && exit.previous_resource_space_id == space,
    );
    checks.eq_bool(
        "maintenance.versioning.exit_publish_rotated",
        true,
        exit.publish_id != old_publish_id,
    );
    checks.eq_bool(
        "maintenance.versioning.final_head_normal",
        true,
        final_snapshot.head.mode == Mode::Normal
            && final_snapshot.head.maintenance.is_none()
            && final_snapshot.head.resource_space_id == exit.resource_space_id
            && final_snapshot.head.publish_id == exit.publish_id
            && final_snapshot.head.version == exit.version,
    );
    checks.eq_bool(
        "maintenance.versioning.after_enabled",
        true,
        preview_after.physical.versioning == VersioningState::Enabled
            && preview_after.costs.bucket_versions.state == VersioningState::Enabled,
    );
    checks.eq_bool(
        "maintenance.versioning.after_history_unchanged",
        true,
        after_history
            == Some(SpaceAmount {
                objects: 2,
                bytes: 300,
            }),
    );
    checks.eq_bool(
        "maintenance.versioning.after_physical_history",
        true,
        preview_after.physical.historical_version_bytes == Some(300),
    );
    checks.eq_bool(
        "maintenance.versioning.after_physical_total_unknown",
        true,
        preview_after.physical.total_physical_bytes.is_none(),
    );
    checks.eq_bool(
        "maintenance.versioning.after_incomplete_multipart",
        true,
        preview_after.physical.incomplete_multipart_bytes == Some(0),
    );
    checks.eq_bool(
        "maintenance.versioning.history_listing",
        true,
        listing.state == VersioningState::Enabled
            && history_objects == 2
            && history_bytes == 300
            && v1_present
            && delete_marker_present,
    );
    checks.eq_bool(
        "maintenance.versioning.probe_deleted",
        true,
        !keys_after.contains(&old_probe),
    );
    for song in &fixture.songs {
        checks.eq_bool(
            &format!("maintenance.versioning.valid_original_{}", song.shared),
            true,
            keys_after.contains(&blob_key(space, song.digest)),
        );
    }
    check_catalog(
        &mut checks,
        "maintenance.versioning",
        &verification,
        SONG_COUNT,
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
        "preview_before": inventory(&preview_before),
        "preview_after": inventory(&preview_after),
        "history_after": {
            "state": format!("{:?}", listing.state),
            "history_objects": history_objects,
            "history_bytes": history_bytes,
            "v1_present": v1_present,
            "delete_marker_present": delete_marker_present,
        },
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
        "object_counts": object_counts,
        "measured": measured,
    });
    Ok(Subcase {
        details,
        measured,
        checks,
    })
}
