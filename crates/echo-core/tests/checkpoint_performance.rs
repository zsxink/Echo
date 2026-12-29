//! Performance tests for checkpoint cleanup.
//!
//! Tests cleanup performance with large numbers of checkpoints.

use std::fs;
use std::path::Path;
use std::time::Instant;

use echo_core::application::maintenance::MaintenanceService;
use echo_core::domain::library::maintenance_config::MaintenanceConfig;
use echo_core::domain::object_store::cleanup::CheckpointManager;

fn create_checkpoint(chunks_dir: &Path, id: usize) {
    let filename = format!("checkpoint-cp{id:04}-chunk-01.bin");
    fs::write(chunks_dir.join(filename), format!("test-data-{id}")).unwrap();
}

#[test]
#[ignore = "filesystem performance benchmark; run explicitly"]
fn perf_scan_1000_checkpoints() {
    let temp_dir = std::env::temp_dir().join("echo-perf-scan-1000");
    let _ = fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    fs::create_dir_all(&chunks_dir).unwrap();

    // Create 1000 checkpoints
    println!("Creating 1000 checkpoints...");
    for i in 0..1000 {
        create_checkpoint(&chunks_dir, i);
    }

    let manager = CheckpointManager::new(&temp_dir);

    // Measure scan performance
    let start = Instant::now();
    let checkpoints = manager.scan_checkpoints().unwrap();
    let scan_duration = start.elapsed();

    assert_eq!(checkpoints.len(), 1000);
    println!("Scanned 1000 checkpoints in {scan_duration:?}");
    println!("Average: {:?} per checkpoint", scan_duration / 1000);

    // Should be reasonably fast (under 1 second)
    assert!(
        scan_duration.as_millis() < 1000,
        "Scan took too long: {scan_duration:?}"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
#[ignore = "filesystem performance benchmark; run explicitly"]
fn perf_cleanup_plan_generation() {
    let temp_dir = std::env::temp_dir().join("echo-perf-plan");
    let _ = fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    fs::create_dir_all(&chunks_dir).unwrap();

    // Create 500 checkpoints
    println!("Creating 500 checkpoints...");
    for i in 0..500 {
        create_checkpoint(&chunks_dir, i);
    }

    let manager = CheckpointManager::new(&temp_dir);

    // Measure plan generation
    let start = Instant::now();
    let plan = manager.plan_cleanup(100).unwrap();
    let plan_duration = start.elapsed();

    assert_eq!(plan.total_checkpoints, 500);
    assert_eq!(plan.retain_count(), 100);
    assert_eq!(plan.delete_count(), 400);

    println!("Generated cleanup plan in {plan_duration:?}");
    println!("Plan for {} checkpoints", plan.total_checkpoints);

    // Should be very fast (under 100ms)
    assert!(
        plan_duration.as_millis() < 100,
        "Plan generation took too long: {plan_duration:?}"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
#[ignore = "filesystem performance benchmark; run explicitly"]
fn perf_execute_cleanup_100_checkpoints() {
    let temp_dir = std::env::temp_dir().join("echo-perf-execute");
    let _ = fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    fs::create_dir_all(&chunks_dir).unwrap();

    // Create 100 checkpoints
    println!("Creating 100 checkpoints...");
    for i in 0..100 {
        create_checkpoint(&chunks_dir, i);
    }

    let manager = CheckpointManager::new(&temp_dir);
    let plan = manager.plan_cleanup(10).unwrap();

    assert_eq!(plan.delete_count(), 90);

    // Measure cleanup execution
    let start = Instant::now();
    let result = manager.execute_cleanup(&plan).unwrap();
    let exec_duration = start.elapsed();

    assert_eq!(result.deleted_count, 90);
    assert!(result.errors.is_empty());

    println!("Deleted 90 checkpoints in {exec_duration:?}");
    println!("Average: {:?} per checkpoint", exec_duration / 90);

    // Should be reasonably fast (under 500ms)
    assert!(
        exec_duration.as_millis() < 500,
        "Cleanup took too long: {exec_duration:?}"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
#[ignore = "filesystem performance benchmark; run explicitly"]
fn perf_full_maintenance_cycle() {
    let temp_dir = std::env::temp_dir().join("echo-perf-full-cycle");
    let _ = fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    fs::create_dir_all(&chunks_dir).unwrap();

    // Create 200 checkpoints
    println!("Creating 200 checkpoints...");
    for i in 0..200 {
        create_checkpoint(&chunks_dir, i);
    }

    let config = MaintenanceConfig {
        checkpoint_retention_count: 50,
        ..MaintenanceConfig::default()
    };

    let service = MaintenanceService::new(&temp_dir, &config, None);

    // Measure full maintenance cycle
    let start = Instant::now();
    let report = service.run_maintenance().unwrap();
    let total_duration = start.elapsed();

    let cleanup = report.checkpoint_cleanup.as_ref().unwrap();
    assert_eq!(cleanup.deleted_count, 150);

    println!("Full maintenance cycle in {total_duration:?}");
    println!("Deleted {} checkpoints", cleanup.deleted_count);
    println!("Saved {} bytes", cleanup.space_saved);

    // Should complete reasonably fast (under 1 second)
    assert!(
        total_duration.as_millis() < 1000,
        "Full cycle took too long: {total_duration:?}"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn perf_small_workload_baseline() {
    // This runs by default to ensure basic performance is acceptable
    let temp_dir = std::env::temp_dir().join("echo-perf-baseline");
    let _ = fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    fs::create_dir_all(&chunks_dir).unwrap();

    // Create 20 checkpoints (small, typical workload)
    for i in 0..20 {
        create_checkpoint(&chunks_dir, i);
    }

    let config = MaintenanceConfig {
        checkpoint_retention_count: 10,
        ..MaintenanceConfig::default()
    };

    let service = MaintenanceService::new(&temp_dir, &config, None);

    let start = Instant::now();
    let report = service.run_maintenance().unwrap();
    let duration = start.elapsed();

    assert!(report.checkpoint_cleanup.is_some());

    // Should be very fast for small workload (under 50ms)
    assert!(
        duration.as_millis() < 50,
        "Small workload took too long: {duration:?}"
    );

    let _ = fs::remove_dir_all(&temp_dir);
}
