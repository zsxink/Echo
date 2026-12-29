//! Integration tests for sharded checkpoint orphan cleanup.
//!
//! Uses the real `materialized-checkpoint.json` and `coverage-checkpoint.json`
//! metadata shape to verify active shards are preserved while expired orphaned
//! chunks are removed by the full maintenance cycle.

use std::fs;
use std::path::Path;

use echo_core::application::maintenance::MaintenanceService;
use echo_core::domain::library::maintenance_config::MaintenanceConfig;
use echo_core::infrastructure::filesystem::MaintenanceLogger;
use serde_json::{Map, Value};

fn shard_map(shards: &[(&str, &str)]) -> Map<String, Value> {
    shards
        .iter()
        .map(|(id, hash)| ((*id).to_string(), Value::String((*hash).to_string())))
        .collect()
}

fn write_materialized_checkpoint(state_dir: &Path, shards: &[(&str, &str)]) {
    let metadata = serde_json::json!({
        "version": 2,
        "seq": 100,
        "head": "test-head",
        "files": {},
        "files_snapshot": { "shards": shard_map(shards) }
    });
    fs::write(
        state_dir.join("materialized-checkpoint.json"),
        serde_json::to_vec(&metadata).unwrap(),
    )
    .unwrap();
}

fn write_coverage_checkpoint(
    state_dir: &Path,
    record_shards: &[(&str, &str)],
    state_shards: &[(&str, &str)],
    resource_shards: &[(&str, &str)],
) {
    let metadata = serde_json::json!({
        "version": 2,
        "image": {},
        "digest": "test-digest",
        "record_snapshot": { "shards": shard_map(record_shards) },
        "state_snapshot": { "shards": shard_map(state_shards) },
        "resource_snapshot": { "shards": shard_map(resource_shards) }
    });
    fs::write(
        state_dir.join("coverage-checkpoint.json"),
        serde_json::to_vec(&metadata).unwrap(),
    )
    .unwrap();
}

fn create_chunk(chunks_dir: &Path, hash: &str, contents: &str) {
    fs::write(chunks_dir.join(format!("{hash}.json")), contents).unwrap();
}

fn set_age_hours(path: &Path, hours: u64) {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .cast_signed()
        - hours.cast_signed() * 3600;
    filetime::set_file_mtime(path, filetime::FileTime::from_unix_time(timestamp, 0)).unwrap();
}

#[test]
fn checkpoint_orphan_cleanup_removes_only_unreferenced_old_chunks() {
    let directory = tempfile::tempdir().unwrap();
    let storage_root = directory.path();
    let state_dir = storage_root.join("state");
    let chunks_dir = state_dir.join("checkpoint-chunks");
    fs::create_dir_all(&chunks_dir).unwrap();

    write_materialized_checkpoint(
        &state_dir,
        &[("00", "active-materialized"), ("01", "shared-active")],
    );
    write_coverage_checkpoint(
        &state_dir,
        &[("00", "active-record")],
        &[("00", "shared-active")],
        &[("00", "active-resource")],
    );

    for hash in [
        "active-materialized",
        "shared-active",
        "active-record",
        "active-resource",
    ] {
        create_chunk(&chunks_dir, hash, r#"{"active":true}"#);
    }

    create_chunk(&chunks_dir, "orphan-old-1", "old-data-1");
    create_chunk(&chunks_dir, "orphan-old-2", "old-data-2");
    create_chunk(&chunks_dir, "orphan-recent", "recent-data");
    fs::write(chunks_dir.join("notes.txt"), "not a chunk").unwrap();

    for hash in ["orphan-old-1", "orphan-old-2"] {
        set_age_hours(&chunks_dir.join(format!("{hash}.json")), 48);
    }
    set_age_hours(&chunks_dir.join("notes.txt"), 48);

    let config = MaintenanceConfig {
        checkpoint_orphan_min_age_hours: 24,
        ..MaintenanceConfig::default()
    };
    let logger = MaintenanceLogger::new(storage_root.join("logs")).unwrap();
    let service = MaintenanceService::new(storage_root, &config, Some(&logger));
    let report = service.run_maintenance().unwrap();

    let cleanup = report.checkpoint_cleanup.as_ref().unwrap();
    assert_eq!(cleanup.operation, "checkpoint_orphan_cleanup");
    assert_eq!(cleanup.deleted_count, 2);
    assert!(cleanup.space_saved > 0);
    assert!(cleanup.errors.is_empty());
    assert_eq!(report.total_space_saved, cleanup.space_saved);

    for hash in [
        "active-materialized",
        "shared-active",
        "active-record",
        "active-resource",
    ] {
        assert!(chunks_dir.join(format!("{hash}.json")).exists());
    }
    assert!(!chunks_dir.join("orphan-old-1.json").exists());
    assert!(!chunks_dir.join("orphan-old-2.json").exists());
    assert!(chunks_dir.join("orphan-recent.json").exists());
    assert!(chunks_dir.join("notes.txt").exists());

    let persisted = logger.latest_report().unwrap().unwrap();
    assert_eq!(
        persisted.checkpoint_cleanup.as_ref().unwrap().deleted_count,
        2
    );
}

#[test]
fn checkpoint_orphan_cleanup_respects_min_age_config() {
    let directory = tempfile::tempdir().unwrap();
    let storage_root = directory.path();
    let state_dir = storage_root.join("state");
    let chunks_dir = state_dir.join("checkpoint-chunks");
    fs::create_dir_all(&chunks_dir).unwrap();
    write_materialized_checkpoint(&state_dir, &[]);

    let orphan = chunks_dir.join("orphan-12h.json");
    create_chunk(&chunks_dir, "orphan-12h", "old-enough-for-one-hour");
    set_age_hours(&orphan, 12);

    let strict_config = MaintenanceConfig {
        checkpoint_orphan_min_age_hours: 24,
        ..MaintenanceConfig::default()
    };
    let report = MaintenanceService::new(storage_root, &strict_config, None)
        .run_maintenance()
        .unwrap();
    assert_eq!(report.checkpoint_cleanup.as_ref().unwrap().deleted_count, 0);
    assert!(orphan.exists());

    let relaxed_config = MaintenanceConfig {
        checkpoint_orphan_min_age_hours: 1,
        ..MaintenanceConfig::default()
    };
    let report = MaintenanceService::new(storage_root, &relaxed_config, None)
        .run_maintenance()
        .unwrap();
    assert_eq!(report.checkpoint_cleanup.as_ref().unwrap().deleted_count, 1);
    assert!(!orphan.exists());
}

#[test]
fn checkpoint_orphan_cleanup_handles_missing_state() {
    let directory = tempfile::tempdir().unwrap();
    let config = MaintenanceConfig::default();
    let report = MaintenanceService::new(directory.path(), &config, None)
        .run_maintenance()
        .unwrap();

    let cleanup = report.checkpoint_cleanup.as_ref().unwrap();
    assert_eq!(cleanup.deleted_count, 0);
    assert!(cleanup.errors.is_empty());
}
