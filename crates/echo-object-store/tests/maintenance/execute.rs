use crate::harness::server::{Action, BASE_EPOCH};
use crate::harness::{Harness, NOW};
use echo_core::application::object_store::maintenance::{
    recover_latest, CleanupOptions, CleanupSelection, DeleteResult, MaintenanceError, StopReason,
};
use echo_core::application::object_store::Catalog;
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::StoreError;
use echo_core::domain::object_store::{
    Document, MaintenancePurpose, Mode, ProtocolError, Resource,
};
use std::collections::BTreeSet;
use uuid::Uuid;

struct Fixture {
    h: Harness,
    old: Resource,
    probes: Vec<String>,
    options: CleanupOptions,
}

fn fixture(probes: &[&str]) -> Fixture {
    let mut h = Harness::new();
    let (old, _new, _) = h.orphan_fixture();
    let mut keys = Vec::new();
    for probe in probes {
        h.server.seed_at(probe, b"orphan-probe", BASE_EPOCH);
        keys.push((*probe).to_owned());
    }
    let options = CleanupOptions::new(NOW).with_batch_size(1);
    Fixture {
        h,
        old,
        probes: keys,
        options,
    }
}

fn all_maintenance_deletes(h: &Harness) -> bool {
    h.server.delete_requests().iter().all(|request| {
        request
            .headers
            .get("authorization")
            .is_some_and(|value| value.contains("Credential=maintenance/"))
    })
}

#[test]
fn confirmed_subset_deletes_only_selected_and_exits_with_fresh_space() {
    let fixture = fixture(&["probe/01", "probe/02"]);
    let preview = fixture.h.preview(&fixture.options).unwrap();
    assert!(preview.complete);
    let selected: BTreeSet<String> = [fixture.old.key(), fixture.probes[0].clone()]
        .into_iter()
        .collect();
    let unselected: Vec<String> = preview
        .candidates
        .iter()
        .filter(|candidate| !selected.contains(&candidate.key))
        .map(|candidate| candidate.key.clone())
        .collect();
    assert!(unselected.iter().any(|key| key == &fixture.probes[1]));
    assert!(unselected.len() > 1);
    let old_head = fixture.h.head.clone();
    let report = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::Keys(selected.clone()),
        )
        .unwrap();
    assert_eq!(report.stop, StopReason::Completed);
    assert!(report.released);
    assert!(!report.recovery_required);
    assert!(!report.root_changed);
    assert!(!report.generation_changed);
    assert!(report.remaining.is_empty());
    assert!(report.pending.is_empty());
    let issued: BTreeSet<String> = report
        .issued
        .iter()
        .map(|issued| issued.key.clone())
        .collect();
    assert_eq!(issued, selected);
    assert!(report
        .issued
        .iter()
        .all(|issued| issued.result == DeleteResult::Deleted));
    assert_eq!(fixture.h.server.delete_requests().len(), selected.len());
    assert!(all_maintenance_deletes(&fixture.h));
    for key in &selected {
        assert!(
            fixture.h.server.get(key).is_none(),
            "selected {key} remains"
        );
    }
    for key in &unselected {
        assert!(
            fixture.h.server.get(key).is_some(),
            "unselected {key} was deleted"
        );
    }
    let exit = report.exit.expect("maintenance exit");
    assert_eq!(exit.task_id, report.task_id);
    assert_eq!(exit.purpose, MaintenancePurpose::Cleanup);
    assert_eq!(exit.previous_resource_space_id, old_head.resource_space_id);
    assert_ne!(exit.resource_space_id, old_head.resource_space_id);
    assert_ne!(exit.publish_id, old_head.publish_id);
    assert_eq!(exit.version, old_head.version + 2);
    let current = fixture.h.snapshot();
    assert_eq!(current.head.mode, Mode::Normal);
    assert!(current.head.maintenance.is_none());
    assert_eq!(current.head.resource_space_id, exit.resource_space_id);
    assert_eq!(current.token, exit.token);
}

#[test]
fn interrupted_cleanup_keeps_write_protection_until_explicit_recovery() {
    let fixture = fixture(&["probe/01", "probe/02"]);
    let preview = fixture.h.preview(&fixture.options).unwrap();
    let old_head = fixture.h.head.clone();
    fixture
        .h
        .server
        .intercept(|request| match request.method.as_str() {
            "DELETE" => Action::LoseResponse,
            _ => Action::Pass,
        });
    let report = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap();
    assert_eq!(report.stop, StopReason::Unknown);
    assert!(report.recovery_required);
    assert!(!report.released);
    assert!(report.exit.is_none());
    assert_eq!(report.pending.len(), 1);
    assert_eq!(report.issued.len(), 1);
    assert_eq!(report.issued[0].result, DeleteResult::Unknown);
    assert_eq!(
        fixture.h.server.delete_requests().len(),
        1,
        "unknown delete must not be retried"
    );
    assert_eq!(
        report.remaining.len(),
        preview.candidates.len().saturating_sub(1)
    );

    let maintenance = fixture.h.snapshot();
    assert_eq!(maintenance.head.mode, Mode::Maintenance);
    let task = maintenance.head.maintenance.unwrap();
    assert_eq!(task.task_id, report.task_id);
    assert_eq!(task.purpose, MaintenancePurpose::Cleanup);
    assert_eq!(
        maintenance.head.resource_space_id,
        old_head.resource_space_id
    );
    assert_eq!(maintenance.head.version, old_head.version + 1);

    let catalog = Catalog::load(&fixture.h.writer).unwrap();
    let next = catalog.snapshot().head.next().unwrap();
    assert!(matches!(
        catalog.prepare(&fixture.h.writer, next, []),
        Err(StoreError::Protocol(ProtocolError::Transition))
    ));

    let error = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap_err();
    assert!(matches!(error, MaintenanceError::RecoveryRequired));
    assert_eq!(fixture.h.server.delete_requests().len(), 1);

    let exit = recover_latest(&fixture.h.writer).unwrap();
    assert_eq!(exit.task_id, report.task_id);
    assert_ne!(exit.resource_space_id, old_head.resource_space_id);
    assert_ne!(exit.publish_id, old_head.publish_id);
    assert_eq!(exit.version, maintenance.head.version + 1);
    let current = fixture.h.snapshot();
    assert_eq!(current.head.mode, Mode::Normal);
    assert!(current.head.maintenance.is_none());
    assert!(matches!(
        recover_latest(&fixture.h.writer),
        Err(MaintenanceError::Invalid { .. })
    ));
}

#[test]
fn mid_execution_permission_loss_stops_without_retry_and_keeps_remaining() {
    let fixture = fixture(&["probe/01", "probe/02"]);
    let preview = fixture.h.preview(&fixture.options).unwrap();
    let mut deletes = 0;
    fixture.h.server.intercept(move |request| {
        if request.method == "DELETE" {
            deletes += 1;
            if deletes == 2 {
                return Action::Status(403);
            }
        }
        Action::Pass
    });
    let report = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap();
    assert_eq!(report.stop, StopReason::Denied);
    assert!(report.recovery_required);
    assert!(!report.released);
    assert!(report.exit.is_none());
    assert_eq!(report.issued.len(), 2);
    assert_eq!(report.issued[0].result, DeleteResult::Deleted);
    assert_eq!(report.issued[1].result, DeleteResult::Denied);
    assert!(report.pending.is_empty());
    assert_eq!(report.remaining.len(), preview.candidates.len() - 2);
    assert_eq!(fixture.h.server.delete_requests().len(), 2);
    assert!(all_maintenance_deletes(&fixture.h));
    assert!(fixture.h.server.get(&report.issued[0].key).is_none());
    assert!(fixture.h.server.get(&report.issued[1].key).is_some());
    for candidate in &report.remaining {
        assert!(
            fixture.h.server.get(&candidate.key).is_some(),
            "remaining candidate {} was deleted",
            candidate.key
        );
    }
    assert_eq!(
        fixture.h.snapshot().head.mode,
        Mode::Maintenance,
        "permission loss must leave maintenance active for explicit recovery"
    );
    let exit = recover_latest(&fixture.h.writer).unwrap();
    assert_ne!(exit.resource_space_id, preview.root.resource_space_id);
}

#[test]
fn unsupported_conditional_delete_and_ordinary_credentials_do_not_retry_or_widen() {
    let fixture = fixture(&["probe/01"]);
    let preview = fixture.h.preview(&fixture.options).unwrap();
    let candidate = preview.candidates[0].clone();
    assert_eq!(
        fixture
            .h
            .writer
            .delete_object(&candidate.key, &candidate.token),
        Err(StoreError::Denied)
    );
    assert!(fixture.h.server.delete_requests().is_empty());

    fixture
        .h
        .server
        .intercept(|request| match request.method.as_str() {
            "DELETE" => Action::Status(501),
            _ => Action::Pass,
        });
    let report = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap();
    assert_eq!(report.stop, StopReason::Unsupported);
    assert!(report.recovery_required);
    assert!(!report.released);
    assert_eq!(report.issued.len(), 1);
    assert_eq!(report.issued[0].result, DeleteResult::Unsupported);
    assert_eq!(fixture.h.server.delete_requests().len(), 1);
    assert!(all_maintenance_deletes(&fixture.h));
    assert!(fixture.h.server.get(&candidate.key).is_some());
    assert_eq!(report.remaining.len(), preview.candidates.len() - 1);
    recover_latest(&fixture.h.writer).unwrap();
}

#[test]
fn racing_candidate_write_between_batches_stops_before_delete() {
    let fixture = fixture(&["probe/01", "probe/02"]);
    let preview = fixture.h.preview(&fixture.options).unwrap();
    assert!(preview.candidates.len() >= 2);
    let first = preview.candidates[0].key.clone();
    let second = preview.candidates[1].key.clone();
    let raced = second.clone();
    let mut deletes = 0;
    fixture.h.server.intercept(move |request| {
        if request.method == "DELETE" {
            deletes += 1;
            if deletes == 1 {
                return Action::RaceKey(raced.clone(), b"racing-write".to_vec());
            }
        }
        Action::Pass
    });
    let report = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap();
    assert_eq!(report.stop, StopReason::ProtectionChanged);
    assert!(report.recovery_required);
    assert!(!report.released);
    assert_eq!(report.issued.len(), 1);
    assert_eq!(report.issued[0].key, first);
    assert_eq!(fixture.h.server.delete_requests().len(), 1);
    assert!(fixture.h.server.get(&first).is_none());
    assert_eq!(
        fixture.h.server.get(&second).as_deref(),
        Some(&b"racing-write"[..])
    );
    assert!(report
        .remaining
        .iter()
        .any(|candidate| candidate.key == second));
    assert_eq!(report.remaining.len(), preview.candidates.len() - 1);
    recover_latest(&fixture.h.writer).unwrap();
}

#[test]
fn root_change_between_batches_stops_without_further_deletes() {
    let fixture = fixture(&["probe/01", "probe/02"]);
    let preview = fixture.h.preview(&fixture.options).unwrap();
    assert!(preview.candidates.len() >= 2);
    let second = preview.candidates[1].key.clone();
    let mut changed = fixture.h.head.clone();
    changed.version += 1;
    changed.publish_id = Uuid::new_v4();
    changed.resource_space_id = Uuid::new_v4();
    let changed_bytes = changed.encode().unwrap();
    let mut deletes = 0;
    fixture.h.server.intercept(move |request| {
        if request.method == "DELETE" {
            deletes += 1;
            if deletes == 1 {
                return Action::RaceKey("head.json".into(), changed_bytes.clone());
            }
        }
        Action::Pass
    });
    let report = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap();
    assert_eq!(report.stop, StopReason::RootChanged);
    assert!(report.root_changed);
    assert!(!report.generation_changed);
    assert!(!report.recovery_required);
    assert!(!report.released);
    assert!(report.exit.is_none());
    assert_eq!(report.issued.len(), 1);
    assert_eq!(fixture.h.server.delete_requests().len(), 1);
    assert!(fixture.h.server.get(&second).is_some());
    assert_eq!(report.remaining.len(), preview.candidates.len() - 1);
}

#[test]
fn generation_change_between_batches_stops_without_further_deletes() {
    let fixture = fixture(&["probe/01", "probe/02"]);
    let preview = fixture.h.preview(&fixture.options).unwrap();
    assert!(preview.candidates.len() >= 2);
    let second = preview.candidates[1].key.clone();
    let mut changed = fixture.h.head.clone();
    changed.generation += 1;
    changed.version += 1;
    changed.publish_id = Uuid::new_v4();
    changed.resource_space_id = Uuid::new_v4();
    let changed_bytes = changed.encode().unwrap();
    let mut deletes = 0;
    fixture.h.server.intercept(move |request| {
        if request.method == "DELETE" {
            deletes += 1;
            if deletes == 1 {
                return Action::RaceKey("head.json".into(), changed_bytes.clone());
            }
        }
        Action::Pass
    });
    let report = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap();
    assert_eq!(report.stop, StopReason::GenerationChanged);
    assert!(report.generation_changed);
    assert!(!report.root_changed);
    assert!(!report.recovery_required);
    assert!(!report.released);
    assert_eq!(report.issued.len(), 1);
    assert_eq!(fixture.h.server.delete_requests().len(), 1);
    assert!(fixture.h.server.get(&second).is_some());
    assert_eq!(report.remaining.len(), preview.candidates.len() - 1);
    assert!(matches!(
        recover_latest(&fixture.h.writer),
        Err(MaintenanceError::Invalid { .. })
    ));
}

#[test]
fn active_upload_started_during_execution_protects_candidate() {
    let fixture = fixture(&["probe/01", "probe/02"]);
    let preview = fixture.h.preview(&fixture.options).unwrap();
    assert!(preview.candidates.len() >= 2);
    let second = preview.candidates[1].key.clone();
    let upload_target = second.clone();
    let mut deletes = 0;
    fixture.h.server.intercept(move |request| {
        if request.method == "DELETE" {
            deletes += 1;
            if deletes == 1 {
                return Action::StartUpload(upload_target.clone(), "late-upload".into());
            }
        }
        Action::Pass
    });
    let report = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap();
    assert_eq!(report.stop, StopReason::ProtectionChanged);
    assert!(report.recovery_required);
    assert_eq!(report.issued.len(), 1);
    assert_eq!(fixture.h.server.delete_requests().len(), 1);
    assert!(fixture.h.server.get(&second).is_some());
    assert!(report
        .remaining
        .iter()
        .any(|candidate| candidate.key == second));
    recover_latest(&fixture.h.writer).unwrap();
}

#[test]
fn fresh_inventory_under_lock_rejects_new_protection_and_changed_tokens() {
    let first = fixture(&["probe/01", "probe/02"]);
    let preview = first.h.preview(&first.options).unwrap();
    first
        .h
        .server
        .seed_upload(&first.probes[0], "new-upload", BASE_EPOCH);
    let error = first
        .h
        .confirm(&first.options, &preview, &CleanupSelection::AllReclaimable)
        .unwrap_err();
    assert!(matches!(error, MaintenanceError::StaleSelection));
    assert!(first.h.server.delete_requests().is_empty());
    assert!(first.h.server.get(&first.probes[0]).is_some());
    let after = first.h.snapshot();
    assert_eq!(after.head.mode, Mode::Normal);
    assert_ne!(after.head.resource_space_id, preview.root.resource_space_id);

    let fresh_fixture = fixture(&["probe/03"]);
    let preview = fresh_fixture.h.preview(&fresh_fixture.options).unwrap();
    fresh_fixture
        .h
        .server
        .replace(&fresh_fixture.probes[0], b"changed-after-preview");
    let error = fresh_fixture
        .h
        .confirm(
            &fresh_fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap_err();
    assert!(matches!(error, MaintenanceError::StaleSelection));
    assert!(fresh_fixture.h.server.delete_requests().is_empty());
    assert_eq!(
        fresh_fixture
            .h
            .server
            .get(&fresh_fixture.probes[0])
            .as_deref(),
        Some(&b"changed-after-preview"[..])
    );
}
