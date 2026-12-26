use crate::harness::server::{Action, ListingFault, BASE_EPOCH};
use crate::harness::{Harness, NOW};
use echo_core::application::object_store::maintenance::{
    CleanupOptions, CleanupSelection, MaintenanceError, PreflightFailure, SpaceAmount, StoreFailure,
};
use echo_core::domain::object_store::{claim_key, Digest, ProtocolError, Resource};
use std::collections::BTreeSet;
use uuid::Uuid;

struct Fixture {
    h: Harness,
    old: Resource,
    new: Resource,
    old_probe: String,
    page_key: String,
    page_bytes: Vec<u8>,
    options: CleanupOptions,
}

fn fixture() -> Fixture {
    let mut h = Harness::new();
    let (old, new, _) = h.orphan_fixture();
    let old_probe = "probe/old".to_owned();
    h.server.seed_at(&old_probe, b"orphan-probe", BASE_EPOCH);
    let kind = h.head.indexes.last().unwrap().kind;
    let page_key = h
        .catalog
        .index(kind)
        .unwrap()
        .ranges
        .last()
        .unwrap()
        .page
        .key
        .clone();
    let page_bytes = h.server.get(&page_key).unwrap();
    let options = CleanupOptions::new(NOW).with_batch_size(1);
    Fixture {
        h,
        old,
        new,
        old_probe,
        page_key,
        page_bytes,
        options,
    }
}

fn assert_preflight_failure(
    h: &Harness,
    options: &CleanupOptions,
    old: &Resource,
) -> PreflightFailure {
    let preview = h.preview(options).unwrap();
    assert!(!preview.complete);
    let failure = preview.failure.clone().expect("preflight failure");
    assert!(preview.candidates.is_empty());
    assert_eq!(preview.reclaimable, SpaceAmount::default());
    assert_eq!(preview.physical.total_physical_bytes, None);
    let before = h.snapshot();
    let error = h
        .confirm(options, &preview, &CleanupSelection::AllReclaimable)
        .unwrap_err();
    assert!(matches!(
        error,
        MaintenanceError::Preflight {
            lock_released: true,
            ..
        }
    ));
    assert!(h.server.delete_requests().is_empty());
    assert!(h.server.get(&old.key()).is_some());
    assert_eq!(h.snapshot().token, before.token);
    failure
}

#[test]
fn corrupt_last_metadata_page_fails_preflight_with_zero_deletes_and_repairs_cleanly() {
    let fixture = fixture();
    fixture
        .h
        .server
        .replace(&fixture.page_key, b"corrupt-last-page");
    let failure = assert_preflight_failure(&fixture.h, &fixture.options, &fixture.old);
    assert!(matches!(
        failure,
        PreflightFailure::Store {
            operation: "catalog",
            error: StoreFailure::Invalid
        }
    ));

    fixture
        .h
        .server
        .replace(&fixture.page_key, &fixture.page_bytes);
    let preview = fixture.h.preview(&fixture.options).unwrap();
    assert!(
        preview.complete,
        "unexpected failure: {:?}",
        preview.failure
    );
    let expected = preview.candidates.len();
    assert!(expected > 0);
    let report = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap();
    assert_eq!(report.issued.len(), expected);
    assert!(report.issued.iter().all(|issued| {
        issued.result == echo_core::application::object_store::maintenance::DeleteResult::Deleted
    }));
    assert!(report.released);
    assert_eq!(fixture.h.server.delete_requests().len(), expected);
    assert!(fixture.h.server.get(&fixture.old.key()).is_none());
    assert!(fixture.h.server.get(&fixture.old_probe).is_none());
}

#[test]
fn omitted_page_missing_page_and_head_404_fail_preflight_with_zero_deletes() {
    let fixture = fixture();
    fixture.h.server.omit_listing_key(Some(&fixture.page_key));
    let failure = assert_preflight_failure(&fixture.h, &fixture.options, &fixture.old);
    assert_eq!(
        failure,
        PreflightFailure::MissingObject {
            key: fixture.page_key.clone()
        }
    );
    fixture.h.server.omit_listing_key(None);

    fixture.h.server.remove(&fixture.page_key);
    let failure = assert_preflight_failure(&fixture.h, &fixture.options, &fixture.old);
    assert_eq!(
        failure,
        PreflightFailure::Protocol(ProtocolError::Reference)
    );
    fixture
        .h
        .server
        .replace(&fixture.page_key, &fixture.page_bytes);

    fixture.h.server.omit_listing_key(Some("head.json"));
    let failure = assert_preflight_failure(&fixture.h, &fixture.options, &fixture.old);
    assert_eq!(
        failure,
        PreflightFailure::MissingObject {
            key: "head.json".into()
        }
    );
    fixture.h.server.omit_listing_key(None);
}

#[test]
fn missing_referenced_resource_head_fails_preflight_with_zero_deletes() {
    let fixture = fixture();
    let target = fixture.new.key();
    let expected = target.clone();
    fixture.h.server.intercept(move |request| {
        if request.method == "HEAD" && request.key == target {
            Action::Status(404)
        } else {
            Action::Pass
        }
    });
    let failure = assert_preflight_failure(&fixture.h, &fixture.options, &fixture.old);
    assert_eq!(failure, PreflightFailure::MissingObject { key: expected });
}

#[test]
fn listing_permission_and_multipart_permission_errors_fail_with_zero_deletes() {
    let fixture = fixture();
    fixture.h.server.intercept(|request| {
        if request.method == "GET"
            && request.key.is_empty()
            && request
                .query
                .get("list-type")
                .is_some_and(|kind| kind == "2")
        {
            Action::Status(403)
        } else {
            Action::Pass
        }
    });
    let failure = assert_preflight_failure(&fixture.h, &fixture.options, &fixture.old);
    assert_eq!(
        failure,
        PreflightFailure::Store {
            operation: "list_objects",
            error: StoreFailure::Denied
        }
    );

    fixture.h.server.intercept(|request| {
        if request.method == "GET"
            && request.key.is_empty()
            && request.query.contains_key("uploads")
        {
            Action::Status(403)
        } else {
            Action::Pass
        }
    });
    let failure = assert_preflight_failure(&fixture.h, &fixture.options, &fixture.old);
    assert_eq!(
        failure,
        PreflightFailure::Store {
            operation: "list_multipart_uploads",
            error: StoreFailure::Denied
        }
    );
}

#[test]
fn every_listing_pagination_fault_fails_preflight_with_zero_deletes() {
    let fixture = fixture();
    fixture.h.server.set_page_size(2);
    for fault in [
        ListingFault::LastPageMalformed,
        ListingFault::LastPageWrongCount,
        ListingFault::MissingNextToken,
        ListingFault::DuplicateCursor,
        ListingFault::UnexpectedEndMarker,
    ] {
        fixture.h.server.set_listing_fault(fault.clone());
        let failure = assert_preflight_failure(&fixture.h, &fixture.options, &fixture.old);
        assert_eq!(
            failure,
            PreflightFailure::Store {
                operation: "list_objects",
                error: StoreFailure::Invalid
            },
            "fault {fault:?}"
        );
        fixture.h.server.set_listing_fault(ListingFault::None);
    }
    fixture.h.server.set_page_size(1000);
    let preview = fixture.h.preview(&fixture.options).unwrap();
    assert!(preview.complete);
}

#[test]
fn malformed_orphan_page_and_claim_fail_preflight_with_zero_deletes() {
    let fixture = fixture();
    let bad_page = format!("pages/{}/{}", Uuid::new_v4(), Uuid::new_v4());
    fixture
        .h
        .server
        .seed_at(&bad_page, b"not-a-valid-page", BASE_EPOCH);
    let failure = assert_preflight_failure(&fixture.h, &fixture.options, &fixture.old);
    assert!(matches!(
        failure,
        PreflightFailure::InvalidObject { key, .. } if key == bad_page
    ));
    fixture.h.server.remove(&bad_page);

    let bad_claim = claim_key(fixture.h.space(), Digest::of(b"bad-claim"));
    fixture
        .h
        .server
        .seed_at(&bad_claim, b"not-a-claim", BASE_EPOCH);
    let failure = assert_preflight_failure(&fixture.h, &fixture.options, &fixture.old);
    assert!(matches!(
        failure,
        PreflightFailure::InvalidObject { key, .. } if key == bad_claim
    ));
}

#[test]
fn fresh_preflight_failure_under_lock_releases_lock_with_zero_deletes() {
    let fixture = fixture();
    let preview = fixture.h.preview(&fixture.options).unwrap();
    assert!(preview.complete);
    let before = fixture.h.snapshot();
    fixture
        .h
        .server
        .replace(&fixture.page_key, b"corrupt-after-preview");
    let error = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap_err();
    assert!(matches!(
        error,
        MaintenanceError::Preflight {
            lock_released: true,
            ..
        }
    ));
    assert!(fixture.h.server.delete_requests().is_empty());
    assert!(fixture.h.server.get(&fixture.old.key()).is_some());
    let after = fixture.h.snapshot();
    assert_ne!(after.token, before.token);
    assert_eq!(after.head.version, before.head.version + 2);
    assert_eq!(
        after.head.mode,
        echo_core::domain::object_store::Mode::Normal
    );
    assert_ne!(after.head.resource_space_id, before.head.resource_space_id);
}

#[test]
fn stale_preview_after_old_endpoint_reconnect_is_rejected_with_zero_deletes() {
    let mut fixture = fixture();
    let preview = fixture.h.preview(&fixture.options).unwrap();
    assert!(preview.complete);
    fixture.h.publish([]);
    assert_ne!(fixture.h.snapshot().token, preview.root.token);
    let error = fixture
        .h
        .confirm(
            &fixture.options,
            &preview,
            &CleanupSelection::AllReclaimable,
        )
        .unwrap_err();
    assert!(matches!(error, MaintenanceError::StaleRoot));
    assert!(fixture.h.server.delete_requests().is_empty());
    assert!(fixture.h.server.get(&fixture.old.key()).is_some());
}

#[test]
fn selected_keys_must_come_from_the_confirmed_preview() {
    let fixture = fixture();
    let preview = fixture.h.preview(&fixture.options).unwrap();
    let selection = CleanupSelection::Keys(BTreeSet::from(["probe/not-in-preview".to_owned()]));
    let error = fixture
        .h
        .confirm(&fixture.options, &preview, &selection)
        .unwrap_err();
    assert!(matches!(error, MaintenanceError::StaleSelection));
    assert!(fixture.h.server.delete_requests().is_empty());
    assert!(fixture.h.server.get(&fixture.old.key()).is_some());
}
