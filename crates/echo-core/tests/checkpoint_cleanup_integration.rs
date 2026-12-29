//! Integration tests for checkpoint cleanup.
//!
//! Tests the full maintenance workflow from scanning to cleanup execution.

use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use echo_core::application::maintenance::MaintenanceService;
use echo_core::domain::library::maintenance_config::MaintenanceConfig;
use echo_core::infrastructure::filesystem::MaintenanceLogger;

/// Create a test checkpoint with the given ID and data.
fn create_test_checkpoint(chunks_dir: &Path, id: &str, data: &str) {
    let filename = format!("checkpoint-{id}-chunk-01.bin");
    fs::write(chunks_dir.join(filename), data).unwrap();
}

#[test]
fn integration_full_checkpoint_cleanup_workflow() {
    let temp_dir = std::env::temp_dir().join("echo-integration-checkpoint");
    let _ = fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    let log_dir = temp_dir.join("logs");
    fs::create_dir_all(&chunks_dir).unwrap();

    // Create 10 checkpoints with different timestamps
    for i in 1..=10 {
        create_test_checkpoint(&chunks_dir, &format!("cp{i:02}"), &format!("data{i}"));
        thread::sleep(Duration::from_millis(50));
    }

    // Configure to retain only 5
    let config = MaintenanceConfig {
        checkpoint_retention_count: 5,
        ..MaintenanceConfig::default()
    };

    // Create logger
    let logger = MaintenanceLogger::new(&log_dir).unwrap();

    // Run maintenance
    let service = MaintenanceService::new(&temp_dir, &config, Some(&logger));
    let report = service.run_maintenance().unwrap();

    // Verify cleanup happened
    assert!(report.checkpoint_cleanup.is_some());
    let cleanup = report.checkpoint_cleanup.as_ref().unwrap();
    assert_eq!(cleanup.deleted_count, 5);
    assert!(cleanup.errors.is_empty());

    // Verify total space saved
    assert!(report.total_space_saved > 0);
    assert_eq!(report.total_space_saved, cleanup.space_saved);

    // Verify oldest 5 were deleted
    for i in 1..=5 {
        let path = chunks_dir.join(format!("checkpoint-cp{i:02}-chunk-01.bin"));
        assert!(!path.exists(), "Old checkpoint {i} should be deleted");
    }

    // Verify newest 5 were retained
    for i in 6..=10 {
        let path = chunks_dir.join(format!("checkpoint-cp{i:02}-chunk-01.bin"));
        assert!(path.exists(), "New checkpoint {i} should be retained");
    }

    // Verify log was written
    let log_entries: Vec<_> = fs::read_dir(&log_dir)
        .unwrap()
        .filter_map(std::result::Result::ok)
        .collect();
    assert_eq!(log_entries.len(), 1);

    // Verify log can be read back
    let latest_report = logger.latest_report().unwrap();
    assert!(latest_report.is_some());
    let latest = latest_report.unwrap();
    assert_eq!(latest.checkpoint_cleanup.as_ref().unwrap().deleted_count, 5);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn integration_checkpoint_cleanup_preserves_functionality() {
    let temp_dir = std::env::temp_dir().join("echo-integration-preserve");
    let _ = fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    fs::create_dir_all(&chunks_dir).unwrap();

    // Create checkpoints
    for i in 1..=5 {
        create_test_checkpoint(
            &chunks_dir,
            &format!("cp{i}"),
            &format!("important-data-{i}"),
        );
        thread::sleep(Duration::from_millis(50));
    }

    let config = MaintenanceConfig {
        checkpoint_retention_count: 3,
        ..MaintenanceConfig::default()
    };

    // Run maintenance multiple times
    for _ in 0..3 {
        let service = MaintenanceService::new(&temp_dir, &config, None);
        let _ = service.run_maintenance().unwrap();
        thread::sleep(Duration::from_millis(100));
    }

    // Should still have 3 checkpoints
    let entries: Vec<_> = fs::read_dir(&chunks_dir)
        .unwrap()
        .filter_map(std::result::Result::ok)
        .collect();
    assert_eq!(entries.len(), 3);

    // Newest 3 should be intact
    for i in 3..=5 {
        let path = chunks_dir.join(format!("checkpoint-cp{i}-chunk-01.bin"));
        assert!(path.exists());
        let content = fs::read_to_string(&path).unwrap();
        assert_eq!(content, format!("important-data-{i}"));
    }

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn integration_checkpoint_cleanup_handles_concurrent_creation() {
    let temp_dir = std::env::temp_dir().join("echo-integration-concurrent");
    let _ = fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    fs::create_dir_all(&chunks_dir).unwrap();

    // Create initial checkpoints
    for i in 1..=8 {
        create_test_checkpoint(&chunks_dir, &format!("cp{i}"), "data");
        thread::sleep(Duration::from_millis(50));
    }

    let config = MaintenanceConfig {
        checkpoint_retention_count: 5,
        ..MaintenanceConfig::default()
    };

    // Run maintenance
    let service = MaintenanceService::new(&temp_dir, &config, None);
    let _ = service.run_maintenance().unwrap();

    // Should have 5 checkpoints now
    let count_after_first = fs::read_dir(&chunks_dir)
        .unwrap()
        .filter_map(std::result::Result::ok)
        .count();
    assert_eq!(count_after_first, 5);

    // Create new checkpoints (simulating new data)
    for i in 9..=12 {
        create_test_checkpoint(&chunks_dir, &format!("cp{i}"), "new-data");
        thread::sleep(Duration::from_millis(50));
    }

    // Run maintenance again
    let _ = service.run_maintenance().unwrap();

    // Should still have 5 checkpoints (newest ones)
    let count_after_second = fs::read_dir(&chunks_dir)
        .unwrap()
        .filter_map(std::result::Result::ok)
        .count();
    assert_eq!(count_after_second, 5);

    // Verify newest checkpoints are present
    for i in 8..=12 {
        let path = chunks_dir.join(format!("checkpoint-cp{i}-chunk-01.bin"));
        assert!(path.exists(), "Checkpoint cp{i} should exist");
    }

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn integration_maintenance_with_incomplete_checkpoints() {
    let temp_dir = std::env::temp_dir().join("echo-integration-incomplete");
    let _ = fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    fs::create_dir_all(&chunks_dir).unwrap();

    // Create 5 complete checkpoints
    for i in 1..=5 {
        create_test_checkpoint(&chunks_dir, &format!("complete{i}"), "data");
        thread::sleep(Duration::from_millis(50));
    }

    // Create 2 incomplete checkpoints (empty files)
    fs::write(chunks_dir.join("checkpoint-incomplete1-chunk-01.bin"), "").unwrap();
    fs::write(chunks_dir.join("checkpoint-incomplete2-chunk-01.bin"), "").unwrap();

    let config = MaintenanceConfig {
        checkpoint_retention_count: 3,
        ..MaintenanceConfig::default()
    };

    let service = MaintenanceService::new(&temp_dir, &config, None);
    let report = service.run_maintenance().unwrap();

    let cleanup = report.checkpoint_cleanup.as_ref().unwrap();
    assert_eq!(cleanup.deleted_count, 2);

    let remaining: Vec<_> = fs::read_dir(&chunks_dir)
        .unwrap()
        .filter_map(std::result::Result::ok)
        .collect();
    assert_eq!(remaining.len(), 5);
    assert_eq!(
        remaining
            .iter()
            .filter(|entry| entry.metadata().unwrap().len() > 0)
            .count(),
        3
    );
    assert!(chunks_dir
        .join("checkpoint-incomplete1-chunk-01.bin")
        .exists());
    assert!(chunks_dir
        .join("checkpoint-incomplete2-chunk-01.bin")
        .exists());

    let _ = fs::remove_dir_all(&temp_dir);
}
