//! Integration tests for optional pending mutation cleanup.
//!
//! Verifies the default diagnostics-only behavior and the full cleanup cycle
//! when automatic pending cleanup is explicitly enabled.

use std::fs;
use std::path::Path;

use echo_core::application::maintenance::MaintenanceService;
use echo_core::domain::library::maintenance_config::MaintenanceConfig;
use echo_core::infrastructure::filesystem::MaintenanceLogger;

fn write_pending(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn set_age_days(path: &Path, days: u64) {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .cast_signed()
        - days.cast_signed() * 86_400;
    filetime::set_file_mtime(path, filetime::FileTime::from_unix_time(timestamp, 0)).unwrap();
}

#[test]
fn pending_cleanup_is_disabled_by_default() {
    let directory = tempfile::tempdir().unwrap();
    let storage_root = directory.path();
    let old_pending = storage_root.join("state/pending/old.json");
    write_pending(&old_pending, r#"{"mutation":"old"}"#);
    set_age_days(&old_pending, 120);

    let config = MaintenanceConfig::default();
    let logger = MaintenanceLogger::new(storage_root.join("logs")).unwrap();
    let report = MaintenanceService::new(storage_root, &config, Some(&logger))
        .run_maintenance()
        .unwrap();

    let diagnostics = report.pending_diagnostics.as_ref().unwrap();
    assert_eq!(diagnostics.total_pending, 1);
    assert_eq!(diagnostics.timeout_count, 1);
    assert!(report.pending_cleanup.is_none());
    assert!(old_pending.exists());

    let persisted = logger.latest_report().unwrap().unwrap();
    assert!(persisted.pending_cleanup.is_none());
}

#[test]
fn pending_cleanup_removes_expired_files_and_empty_directories() {
    let directory = tempfile::tempdir().unwrap();
    let storage_root = directory.path();
    let pending_dir = storage_root.join("state/pending");
    let old_root = pending_dir.join("old.json");
    let old_nested = pending_dir.join("expired/old.bin");
    let recent_root = pending_dir.join("recent.json");
    let recent_keep = pending_dir.join("keep/recent.bin");
    let unrelated = pending_dir.join("old.txt");

    write_pending(&old_root, "old-payload");
    write_pending(&old_nested, "old-bin");
    write_pending(&recent_root, r#"{"mutation":"recent"}"#);
    write_pending(&recent_keep, r#"{"mutation":"keep"}"#);
    write_pending(&unrelated, "unrelated");
    set_age_days(&old_root, 61);
    set_age_days(&old_nested, 61);
    set_age_days(&unrelated, 61);
    set_age_days(&recent_root, 1);
    set_age_days(&recent_keep, 1);

    let config = MaintenanceConfig {
        auto_cleanup_timeout_pending: true,
        pending_auto_cleanup_days: 60,
        ..MaintenanceConfig::default()
    };
    let logger = MaintenanceLogger::new(storage_root.join("logs")).unwrap();
    let report = MaintenanceService::new(storage_root, &config, Some(&logger))
        .run_maintenance()
        .unwrap();

    let diagnostics = report.pending_diagnostics.as_ref().unwrap();
    assert_eq!(diagnostics.total_pending, 4);
    assert_eq!(diagnostics.timeout_count, 2);

    let cleanup = report.pending_cleanup.as_ref().unwrap();
    assert_eq!(cleanup.operation, "pending_timeout_cleanup");
    assert_eq!(cleanup.deleted_count, 2);
    assert_eq!(
        cleanup.space_saved,
        "old-payload".len() as u64 + "old-bin".len() as u64
    );
    assert!(cleanup.errors.is_empty());
    assert_eq!(report.total_space_saved, cleanup.space_saved);

    assert!(!old_root.exists());
    assert!(!old_nested.exists());
    assert!(!pending_dir.join("expired").exists());
    assert!(recent_root.exists());
    assert!(recent_keep.exists());
    assert!(pending_dir.join("keep").exists());
    assert!(unrelated.exists());

    let persisted = logger.latest_report().unwrap().unwrap();
    assert_eq!(persisted.pending_cleanup.as_ref().unwrap().deleted_count, 2);
}

#[test]
fn pending_cleanup_validation_rejects_short_threshold_when_enabled() {
    let config = MaintenanceConfig {
        auto_cleanup_timeout_pending: true,
        pending_auto_cleanup_days: 59,
        ..MaintenanceConfig::default()
    };
    assert!(config.validate().is_err());

    let disabled = MaintenanceConfig {
        auto_cleanup_timeout_pending: false,
        pending_auto_cleanup_days: 0,
        ..MaintenanceConfig::default()
    };
    assert!(disabled.validate().is_ok());
}
