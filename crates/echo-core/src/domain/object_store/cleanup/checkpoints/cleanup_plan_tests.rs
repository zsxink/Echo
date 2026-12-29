use super::*;
use std::thread;
use std::time::Duration;

#[test]
fn cleanup_plan_validation_rejects_insufficient_retention() {
    let complete1 =
        Checkpoint::new("cp1", SystemTime::now(), vec![]).with_complete_status(true, 100);
    let complete2 =
        Checkpoint::new("cp2", SystemTime::now(), vec![]).with_complete_status(true, 100);
    let complete3 =
        Checkpoint::new("cp3", SystemTime::now(), vec![]).with_complete_status(true, 100);

    let plan = CheckpointCleanupPlan {
        total_checkpoints: 3,
        to_retain: vec![complete1],
        to_delete: vec![complete2, complete3],
        estimated_space_saved: 200,
    };

    assert!(!plan.validate(3));
    assert!(plan.validate(1));
}

#[test]
fn cleanup_plan_validation_rejects_incomplete_in_delete() {
    let complete =
        Checkpoint::new("complete", SystemTime::now(), vec![]).with_complete_status(true, 100);
    let incomplete =
        Checkpoint::new("incomplete", SystemTime::now(), vec![]).with_complete_status(false, 50);

    let plan = CheckpointCleanupPlan {
        total_checkpoints: 2,
        to_retain: vec![complete],
        to_delete: vec![incomplete],
        estimated_space_saved: 50,
    };

    assert!(!plan.validate(1));
}

#[test]
fn cleanup_plan_validation_checks_space_calculation() {
    let checkpoint =
        Checkpoint::new("test", SystemTime::now(), vec![]).with_complete_status(true, 100);

    let mut plan = CheckpointCleanupPlan {
        total_checkpoints: 1,
        to_retain: vec![],
        to_delete: vec![checkpoint],
        estimated_space_saved: 200,
    };

    assert!(!plan.validate(0));
    plan.estimated_space_saved = 100;
    assert!(plan.validate(0));
}

#[test]
fn checkpoint_manager_executes_cleanup() {
    let temp_dir = std::env::temp_dir().join("echo-test-execute-cleanup");
    let _ = std::fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    std::fs::create_dir_all(&chunks_dir).unwrap();

    for i in 1..=3 {
        std::fs::write(
            chunks_dir.join(format!("checkpoint-cp{i}-chunk-01.bin")),
            format!("data{i}"),
        )
        .unwrap();
        thread::sleep(Duration::from_millis(50));
    }

    let manager = CheckpointManager::new(&temp_dir);
    let plan = manager.plan_cleanup(1).unwrap();
    assert_eq!(plan.delete_count(), 2);

    let result = manager.execute_cleanup(&plan).unwrap();

    assert_eq!(result.deleted_count, 2);
    assert_eq!(result.operation, "checkpoint_cleanup");
    assert!(result.space_saved > 0);
    assert!(result.errors.is_empty());
    assert!(!chunks_dir.join("checkpoint-cp1-chunk-01.bin").exists());
    assert!(!chunks_dir.join("checkpoint-cp2-chunk-01.bin").exists());
    assert!(chunks_dir.join("checkpoint-cp3-chunk-01.bin").exists());

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn checkpoint_manager_handles_deletion_errors() {
    let temp_dir = std::env::temp_dir().join("echo-test-delete-errors");
    let _ = std::fs::remove_dir_all(&temp_dir);
    let chunks_dir = temp_dir.join("state/checkpoint-chunks");
    std::fs::create_dir_all(&chunks_dir).unwrap();

    let chunk1 = chunks_dir.join("checkpoint-cp1-chunk-01.bin");
    let chunk2 = chunks_dir.join("checkpoint-cp2-chunk-01.bin");
    std::fs::write(&chunk1, b"data1").unwrap();
    std::fs::write(&chunk2, b"data2").unwrap();
    thread::sleep(Duration::from_millis(50));

    let manager = CheckpointManager::new(&temp_dir);
    let plan = manager.plan_cleanup(0).unwrap();

    std::fs::remove_file(&chunk1).unwrap();
    let result = manager.execute_cleanup(&plan).unwrap();

    assert!(result.deleted_count >= 1);

    let _ = std::fs::remove_dir_all(&temp_dir);
}
