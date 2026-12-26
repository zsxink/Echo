//! OS-08 confirmed cleanup: lock, fresh preflight, conditional deletes,
//! recovery and generation recheck.
#![allow(clippy::too_many_lines)]

#[path = "support/object_store.rs"]
mod memory;
#[path = "support/object_store_maintenance.rs"]
mod support;

use echo_core::application::object_store::maintenance::{
    Cleanup, CleanupOptions, CleanupSelection, DeleteResult, StopReason,
};
use echo_core::application::ports::object_store::{Snapshot, StoreError, VersionStore};
use echo_core::domain::object_store::{Digest, MaintenancePurpose, Mode};
use std::collections::BTreeSet;
use support::{fresh_store, publish, FakeMaintenance};
use uuid::Uuid;

fn orphan(store: &memory::MemoryStore, fake: &FakeMaintenance<'_>) -> String {
    let space = store
        .0
        .lock()
        .unwrap()
        .head
        .as_ref()
        .unwrap()
        .head
        .resource_space_id;
    fake.put(
        &support::blob_key(space, b"cleanup-orphan"),
        b"aaaa",
        Some(100),
    )
    .key
}

#[test]
fn cleanup_deletes_all_confirmed_candidates_and_exits_maintenance() {
    let (store, _catalog) = fresh_store();
    let fake = FakeMaintenance::new(&store);
    let key = orphan(&store, &fake);
    let options = CleanupOptions::new(1_000).with_batch_size(2);
    let cleanup = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    };
    let preview = cleanup.preview().unwrap();
    assert_eq!(preview.candidates.len(), 1);
    let report = cleanup
        .confirm(&preview, &CleanupSelection::AllReclaimable)
        .unwrap();
    assert_eq!(report.stop, StopReason::Completed);
    assert!(report.released);
    assert!(report.exit.is_some());
    assert!(report.pending.is_empty());
    assert_eq!(report.issued.len(), 1);
    assert_eq!(report.issued[0].result, DeleteResult::Deleted);
    assert_eq!(report.issued[0].key, key);
    let deleted = fake.deleted();
    assert_eq!(deleted.len(), 1);
    assert_eq!(deleted[0].0, key);
    let head = store.0.lock().unwrap().head.as_ref().unwrap().head.clone();
    assert_eq!(head.mode, Mode::Normal);
    assert!(head.maintenance.is_none());
    assert!(head.version > preview.root.version);
}

#[test]
fn invalid_batch_and_stale_selection_are_refused_before_any_delete() {
    let (store, _catalog) = fresh_store();
    let fake = FakeMaintenance::new(&store);
    let _ = orphan(&store, &fake);
    let options = CleanupOptions::new(1_000);
    let cleanup = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    };
    let preview = cleanup.preview().unwrap();
    let zero = CleanupOptions::new(1_000).with_batch_size(0);
    let invalid = Cleanup {
        version: &store,
        store: &fake,
        options: &zero,
    };
    assert!(matches!(
        invalid.confirm(&preview, &CleanupSelection::AllReclaimable),
        Err(echo_core::application::object_store::maintenance::MaintenanceError::Invalid { .. })
    ));
    assert!(matches!(
        cleanup.confirm(
            &preview,
            &CleanupSelection::Keys(BTreeSet::from(["absent".into()]))
        ),
        Err(echo_core::application::object_store::maintenance::MaintenanceError::StaleSelection)
    ));
    assert!(fake.deleted().is_empty());
}

#[test]
fn incomplete_preview_is_not_executable() {
    let (store, _catalog) = fresh_store();
    let fake = FakeMaintenance::new(&store);
    let _ = orphan(&store, &fake);
    let options = CleanupOptions::new(1_000).with_protection(
        echo_core::domain::object_store::maintenance::ProtectionInput::incomplete(),
    );
    let cleanup = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    };
    let preview = cleanup.preview().unwrap();
    assert!(!preview.complete);
    assert!(matches!(
        cleanup.confirm(&preview, &CleanupSelection::AllReclaimable),
        Err(echo_core::application::object_store::maintenance::MaintenanceError::Preflight { .. })
    ));
    assert!(fake.deleted().is_empty());
}

#[test]
fn changed_root_after_preview_is_stale() {
    let (store, catalog) = fresh_store();
    let fake = FakeMaintenance::new(&store);
    let _ = orphan(&store, &fake);
    let options = CleanupOptions::new(1_000);
    let cleanup = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    };
    let preview = cleanup.preview().unwrap();
    let next = support::next(&catalog);
    let token = catalog.snapshot().token.clone();
    store
        .publish(
            echo_core::application::ports::object_store::Condition::Match(&token),
            &next,
        )
        .unwrap();
    assert!(matches!(
        cleanup.confirm(&preview, &CleanupSelection::AllReclaimable),
        Err(echo_core::application::object_store::maintenance::MaintenanceError::StaleRoot)
    ));
    assert!(fake.deleted().is_empty());
}

#[test]
fn maintenance_root_requires_explicit_recovery() {
    let (store, catalog) = fresh_store();
    let current = catalog.snapshot().clone();
    let task = Uuid::from_u128(0x777);
    let locked = current
        .head
        .enter_maintenance(task, MaintenancePurpose::Cleanup)
        .unwrap();
    store
        .publish(
            echo_core::application::ports::object_store::Condition::Match(&current.token),
            &locked,
        )
        .unwrap();
    let fake = FakeMaintenance::new(&store);
    let options = CleanupOptions::new(1_000);
    let cleanup = Cleanup {
        version: &store,
        store: &fake,
        options: &options,
    };
    let preview = cleanup.preview().unwrap();
    assert!(matches!(
        cleanup.confirm(&preview, &CleanupSelection::AllReclaimable),
        Err(echo_core::application::object_store::maintenance::MaintenanceError::RecoveryRequired)
    ));
}

#[test]
fn each_delete_error_is_reported_and_remaining_is_retained() {
    let cases = [
        (StoreError::Denied, DeleteResult::Denied, StopReason::Denied),
        (
            StoreError::Changed,
            DeleteResult::Changed,
            StopReason::Changed,
        ),
        (
            StoreError::Missing,
            DeleteResult::Missing,
            StopReason::Missing,
        ),
        (
            StoreError::Incompatible,
            DeleteResult::Unsupported,
            StopReason::Unsupported,
        ),
        (
            StoreError::Unknown,
            DeleteResult::Unknown,
            StopReason::Unknown,
        ),
    ];
    for (error, result, stop) in cases {
        let (store, _catalog) = fresh_store();
        let fake = FakeMaintenance::new(&store);
        let key = orphan(&store, &fake);
        let options = CleanupOptions::new(1_000);
        let cleanup = Cleanup {
            version: &store,
            store: &fake,
            options: &options,
        };
        let preview = cleanup.preview().unwrap();
        fake.fail_delete(error);
        let report = cleanup
            .confirm(&preview, &CleanupSelection::AllReclaimable)
            .unwrap();
        assert_eq!(report.stop, stop, "error {error:?}");
        assert_eq!(report.issued.len(), 1);
        assert_eq!(report.issued[0].result, result);
        assert_eq!(report.remaining.len(), 0);
        assert!(report.recovery_required);
        assert!(report.exit.is_none());
        if result == DeleteResult::Unknown {
            assert_eq!(report.pending.len(), 1);
            assert_eq!(report.pending[0].key, key);
        }
    }
}

#[test]
fn recovery_helpers_accept_only_a_maintenance_root() {
    let (store, catalog) = fresh_store();
    let current = catalog.snapshot().clone();
    let task = Uuid::from_u128(0x778);
    let locked = current
        .head
        .enter_maintenance(task, MaintenancePurpose::Cleanup)
        .unwrap();
    let token = store
        .publish(
            echo_core::application::ports::object_store::Condition::Match(&current.token),
            &locked,
        )
        .unwrap();
    let observed = Snapshot {
        head: locked,
        token,
    };
    let exit =
        echo_core::application::object_store::maintenance::recover_interrupted(&store, &observed)
            .unwrap();
    assert_eq!(exit.task_id, task);
    assert_eq!(exit.purpose, MaintenancePurpose::Cleanup);
    let normal = store.head(None).unwrap().unwrap();
    assert!(matches!(
        echo_core::application::object_store::maintenance::recover_interrupted(&store, &normal),
        Err(echo_core::application::object_store::maintenance::MaintenanceError::Invalid { .. })
    ));
    assert!(matches!(
        echo_core::application::object_store::maintenance::recover_latest(&store),
        Err(echo_core::application::object_store::maintenance::MaintenanceError::Invalid { .. })
    ));
}

#[test]
fn recheck_after_generation_reloads_catalog_and_reports_tombstones() {
    let (store, catalog) = fresh_store();
    let record = echo_core::domain::object_store::Record::Playlist {
        playlist_id: Uuid::from_u128(5),
        name: "old".into(),
        created_at: None,
        cover: None,
    };
    let _ = publish(&store, vec![record]);
    let previous = echo_core::application::object_store::Catalog::load(&store).unwrap();
    let rechecked = echo_core::application::object_store::maintenance::recheck_after_generation(
        &store, &previous,
    )
    .unwrap();
    assert!(!rechecked.generation_changed);
    assert!(!rechecked.requires_review());
    assert_eq!(rechecked.head().generation, 1);
    let _ = (catalog, Digest::of(b"unused"));
}

#[path = "support/object_store_cleanup_faults.rs"]
mod faults;

#[path = "support/object_store_cleanup_contention.rs"]
mod contention;
