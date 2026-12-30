//! End-to-end paired pending mutation cleanup and crash convergence.
#![cfg(feature = "testkit")]
#![allow(
    clippy::assigning_clones,
    clippy::redundant_clone,
    clippy::similar_names
)]

mod maintenance_support;

use echo_core::application::maintenance::MaintenanceService;
use echo_core::application::ports::{LibraryDurabilityPort, LibraryProjectionPort};
use echo_core::domain::library::durability::{
    fold_replay_states, ChangeOrigin, LibraryBatch, MutationStatus,
};
use echo_core::domain::library::maintenance_config::MaintenanceConfig;
use echo_core::domain::object_store::cleanup::SyncStateVerifier;
use echo_core::error::Error;
use echo_core::infrastructure::filesystem::RootControlPlane;
use maintenance_support as support;
use maintenance_support::{snapshot_files, Fixture};
use uuid::Uuid;

fn cleanup_config() -> MaintenanceConfig {
    MaintenanceConfig {
        auto_cleanup_timeout_pending: true,
        pending_auto_cleanup_days: 60,
        optimize_records_quality: false,
        ..MaintenanceConfig::default()
    }
}

fn setup_pair(
    fixture: &Fixture,
    index: u128,
    status: MutationStatus,
) -> Vec<echo_core::domain::library::durability::DurableStateChange> {
    let states = support::pending_states(index, 1, status);
    let mut batch = LibraryBatch::new(
        Uuid::from_u128(0x9100 + index),
        fixture.library,
        ChangeOrigin::Recovery,
        vec![],
    );
    batch.state = states.clone();
    fixture.commit_and_project(&batch);
    states
}

#[test]
fn maintenance_default_pending_diagnosis_leaves_files_and_index_unchanged() {
    let fixture = Fixture::new();
    let states = setup_pair(&fixture, 1, MutationStatus::Confirmed);
    let pending_path = support::state_relative(states[0].kind, states[0].id);
    let disposition_path = support::state_relative(states[1].kind, states[1].id);
    let records_before = snapshot_files(fixture.dir.path(), "echo/records");
    let state_before = snapshot_files(fixture.dir.path(), "echo/state");
    let index_before = support::checkpoint_index(&fixture);
    let report = fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::unknown(),
            None,
        )
        .unwrap();
    let diagnostics = report.pending_diagnostics.as_ref().unwrap();
    assert_eq!(diagnostics.total_pending, 1);
    assert_eq!(diagnostics.timeout_count, 1);
    assert!(report.pending_cleanup.is_none());
    assert!(fixture.path(&pending_path).is_file());
    assert!(fixture.path(&disposition_path).is_file());
    assert_eq!(
        snapshot_files(fixture.dir.path(), "echo/records"),
        records_before
    );
    assert_eq!(
        snapshot_files(fixture.dir.path(), "echo/state"),
        state_before
    );
    assert_eq!(support::checkpoint_index(&fixture), index_before);
}

fn run_pair_removal_case(status: MutationStatus) {
    let fixture = Fixture::new();
    let states = setup_pair(&fixture, 1, status);
    assert_ne!(states[0].id, states[1].id);
    let pending_path = support::state_relative(states[0].kind, states[0].id);
    let disposition_path = support::state_relative(states[1].kind, states[1].id);
    let pending_size = std::fs::metadata(fixture.path(&pending_path))
        .unwrap()
        .len();
    let disposition_size = std::fs::metadata(fixture.path(&disposition_path))
        .unwrap()
        .len();
    let report = fixture
        .run_maintenance(&cleanup_config(), SyncStateVerifier::unknown(), None)
        .unwrap();
    let cleanup = report.pending_cleanup.as_ref().unwrap();
    assert_eq!(cleanup.operation, "pending_timeout_cleanup");
    assert_eq!(cleanup.deleted_count, 2);
    assert_eq!(cleanup.space_saved, pending_size + disposition_size);
    assert!(cleanup.errors.is_empty());
    assert!(!fixture.path(&pending_path).exists());
    assert!(!fixture.path(&disposition_path).exists());
    let index = support::checkpoint_index(&fixture);
    assert!(!index.contains_key(&pending_path));
    assert!(!index.contains_key(&disposition_path));
    let replay = fixture.replay();
    assert_eq!(replay.commits.len(), 2);
    let removal_commit = &replay.commits[1];
    assert_eq!(removal_commit.batch.state_removals.len(), 2);
    let folded = fold_replay_states(&replay, None).unwrap();
    for state in &states[..2] {
        assert!(!folded.contains_key(&state.storage_key().unwrap()));
    }
    let rows =
        LibraryProjectionPort::read_recovery_records(&fixture.database, fixture.root).unwrap();
    for state in &states[..2] {
        assert!(!rows
            .state
            .iter()
            .any(|retained| retained.storage_key().unwrap() == state.storage_key().unwrap()));
    }
}

#[test]
fn pending_terminal_pair_with_receipt_removes_both_files_and_both_index_entries() {
    run_pair_removal_case(MutationStatus::Confirmed);
}

#[test]
fn pending_pair_with_different_file_uuids_is_paired_by_state_key_and_removed_in_one_batch() {
    let fixture = Fixture::new();
    let states = support::pending_states(2, 1, MutationStatus::Rejected);
    assert_ne!(states[0].id, states[1].id);
    let mut batch = LibraryBatch::new(
        Uuid::from_u128(0x9200),
        fixture.library,
        ChangeOrigin::Recovery,
        vec![],
    );
    batch.state = states.clone();
    fixture.commit_and_project(&batch);
    let pending_path = support::state_relative(states[0].kind, states[0].id);
    let disposition_path = support::state_relative(states[1].kind, states[1].id);
    fixture
        .run_maintenance(&cleanup_config(), SyncStateVerifier::unknown(), None)
        .unwrap();
    assert!(!fixture.path(&pending_path).exists());
    assert!(!fixture.path(&disposition_path).exists());
    let replay = fixture.replay();
    assert_eq!(replay.commits.len(), 2);
    assert_eq!(replay.commits[1].batch.state_removals.len(), 2);
}

#[test]
fn pending_pair_removal_crash_before_marker_preserves_both_sides() {
    let fixture = Fixture::new();
    let states = setup_pair(&fixture, 3, MutationStatus::Confirmed);
    let pending_path = support::state_relative(states[0].kind, states[0].id);
    let disposition_path = support::state_relative(states[1].kind, states[1].id);
    let index_before = support::checkpoint_index(&fixture);
    let hooked = RootControlPlane::new(fixture.registry.clone()).with_commit_hook(|phase, _| {
        if phase == "prepared" {
            Err(Error::conflict("injected crash"))
        } else {
            Ok(())
        }
    });
    let error = MaintenanceService::with_sync_state(
        fixture.root,
        &cleanup_config(),
        &hooked,
        &hooked,
        &fixture.database,
        None,
        SyncStateVerifier::unknown(),
    )
    .run_maintenance()
    .unwrap_err();
    let _ = error;
    assert!(fixture.path(&pending_path).is_file());
    assert!(fixture.path(&disposition_path).is_file());
    assert_eq!(support::checkpoint_index(&fixture), index_before);
    LibraryDurabilityPort::recover(&fixture.fresh_plane(), fixture.root).unwrap();
    let replay = fixture.replay();
    let folded = fold_replay_states(&replay, None).unwrap();
    assert!(folded.contains_key(&states[0].storage_key().unwrap()));
    assert!(folded.contains_key(&states[1].storage_key().unwrap()));
}

#[test]
fn pending_pair_removal_crash_after_first_unlink_recovers_both_sides() {
    let fixture = Fixture::new();
    let states = setup_pair(&fixture, 4, MutationStatus::Confirmed);
    let pending_path = support::state_relative(states[0].kind, states[0].id);
    let disposition_path = support::state_relative(states[1].kind, states[1].id);
    let hooked =
        RootControlPlane::new(fixture.registry.clone()).with_commit_hook(|phase, index| {
            if phase == "remove" && index == 0 {
                Err(Error::conflict("injected crash"))
            } else {
                Ok(())
            }
        });
    let error = MaintenanceService::with_sync_state(
        fixture.root,
        &cleanup_config(),
        &hooked,
        &hooked,
        &fixture.database,
        None,
        SyncStateVerifier::unknown(),
    )
    .run_maintenance()
    .unwrap_err();
    assert_eq!(error.code(), "library_saved_pending_recovery");
    assert!(!fixture.path(&pending_path).exists());
    assert!(fixture.path(&disposition_path).exists());

    let fresh = fixture.fresh_plane();
    LibraryDurabilityPort::recover(&fresh, fixture.root).unwrap();
    assert!(!fixture.path(&pending_path).exists());
    assert!(!fixture.path(&disposition_path).exists());
    let index = support::checkpoint_index(&fixture);
    assert!(!index.contains_key(&pending_path));
    assert!(!index.contains_key(&disposition_path));
    let replay = fixture.replay();
    let folded = fold_replay_states(&replay, None).unwrap();
    for state in &states[..2] {
        assert!(!folded.contains_key(&state.storage_key().unwrap()));
    }
    let _ = fixture.continue_library();
    let rows =
        LibraryProjectionPort::read_recovery_records(&fixture.database, fixture.root).unwrap();
    for state in &states[..2] {
        assert!(!rows
            .state
            .iter()
            .any(|retained| retained.storage_key().unwrap() == state.storage_key().unwrap()));
    }
}
