//! Lifecycle: denial and resume, cancellation, reclaim permissions and
//! version changes, maintenance/space rechecks and published-index priority.
use super::harness::*;
use echo_core::application::object_store::claims::{
    ClaimError, ClaimOutcome, ReclaimOutcome, ReclaimReason, ReuseSource, TransferState,
};
use echo_core::application::ports::object_store::claims::{ClaimGuard, UploadedOriginal};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::{ClaimState, Resource};
use echo_object_store::UploadPolicy;
use std::cell::Cell;
use uuid::Uuid;

fn upload(fixture: &Fixture, writer_id: Uuid, bytes: &[u8]) -> (Resource, ClaimOutcome) {
    let (file, item) = original(fixture.space, bytes);
    let clock = TestClock::new(WALL_SKEW_A);
    let mut state = TransferState::default();
    let mut control = Control::default();
    let claims = fixture.claims(&clock, writer_id);
    let outcome = {
        let mut transfer = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control,
        );
        claims
            .run(&mut state, &item, &mut |_| false, &mut transfer)
            .unwrap()
    };
    (item, outcome)
}

#[test]
fn denied_upload_preserves_claim_and_resumes_without_duplicate_create_or_delete() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"permission-denied";
    let (file, item) = original(fixture.space, bytes);
    let mut attempts = 0;
    fixture.server.intercept(move |request| {
        if request.method == "PUT" && request.key.starts_with("blobs/") {
            attempts += 1;
            if attempts == 1 {
                return server::Action::Status(403);
            }
        }
        server::Action::Pass
    });
    let mut state = TransferState::default();
    let mut control = Control::default();
    let claims = fixture.claims(&clock, fixture.writer_id);
    let first = {
        let mut transfer = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control,
        );
        claims.run(&mut state, &item, &mut |_| false, &mut transfer)
    };
    assert_eq!(first, Err(ClaimError::Store(StoreError::Denied)));
    let held = assert_claim_state(&fixture, &item, &ClaimState::Held { ttl_seconds: 90 });
    let attempt = held.attempt_id;
    let token = fixture.server.etag(&claim_key_of(&item)).unwrap();
    assert_eq!(held.sequence, 1);
    assert!(fixture.server.get(&blob_key_of(&item)).is_none());
    let log = fixture.server.requests();
    assert_eq!(put_claims(&log).len(), 1);
    assert_eq!(put_claims(&log)[0].headers["if-none-match"], "*");
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item))
            .count(),
        1
    );
    assert!(delete_claims(&log).is_empty());

    fixture.server.intercept(|_| server::Action::Pass);
    fixture.server.reset_log();
    let second = {
        let mut transfer = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control,
        );
        claims
            .run(&mut state, &item, &mut |_| false, &mut transfer)
            .unwrap()
    };
    assert!(matches!(second, ClaimOutcome::Uploaded { .. }));
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let completed = assert_complete(&fixture, &item, fixture.writer_id);
    assert_eq!(completed.sequence, 2);
    assert_eq!(completed.attempt_id, attempt);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].headers["if-match"], token);
    assert!(!puts[0].headers.contains_key("if-none-match"));
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item))
            .count(),
        1
    );
    assert!(delete_claims(&log).is_empty());
    assert_eq!(clock.wall_calls(), 0);
}

#[test]
fn cancellation_abandons_conditionally_and_next_device_replaces_abandoned() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"cancel-abandon";
    let (file, item) = original(fixture.space, bytes);
    let attempt = Uuid::new_v4();
    let held = claim_for(&fixture, &item, fixture.writer_id, attempt, 90);
    let token = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let mut state = TransferState::default();
    let key = echo_core::domain::object_store::claims::TransferKey::new(
        fixture.library_id,
        item.resource_space_id,
        item.digest,
    );
    state.resume_attempt(key, attempt);
    let mut control = Control::stopped(StoreError::Cancelled);
    let claims = fixture.claims(&clock, fixture.writer_id);
    let outcome = {
        let mut transfer = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control,
        );
        claims.run(&mut state, &item, &mut |_| false, &mut transfer)
    };
    assert_eq!(outcome, Err(ClaimError::Store(StoreError::Cancelled)));
    let abandoned = assert_claim_state(&fixture, &item, &ClaimState::Abandoned {});
    assert_eq!(abandoned.sequence, 2);
    let abandoned_token = fixture.server.etag(&claim_key_of(&item)).unwrap();
    assert_ne!(abandoned_token, token);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].headers["if-match"], token);
    assert!(blob_puts(&log).is_empty());
    assert!(delete_claims(&log).is_empty());

    fixture.server.reset_log();
    let writer_b = Uuid::new_v4();
    let mut state_b = TransferState::default();
    let mut control_b = Control::default();
    let claims_b = fixture.claims(&clock, writer_b);
    let second = {
        let mut transfer_b = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control_b,
        );
        claims_b
            .run(&mut state_b, &item, &mut |_| false, &mut transfer_b)
            .unwrap()
    };
    assert!(matches!(second, ClaimOutcome::Uploaded { .. }));
    let completed = assert_complete(&fixture, &item, writer_b);
    assert_eq!(completed.sequence, 4);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].headers["if-match"], abandoned_token);
    assert!(!puts[0].headers.contains_key("if-none-match"));
    assert_ne!(puts[1].headers["if-match"], abandoned_token);
    assert!(!log.iter().any(|r| r.method == "PUT"
        && r.key.starts_with("claims/")
        && r.headers.get("if-none-match").is_some_and(|v| v == "*")));
    assert!(delete_claims(&log).is_empty());
}

#[test]
fn reclaim_requires_published_directory_and_delete_capability() {
    let fixture = Fixture::shared_with_claim_delete();
    assert!(fixture.capabilities.writer_may_delete_claims);
    let clock = TestClock::new(WALL_SKEW_A);
    let (item, _) = upload(&fixture, fixture.writer_id, b"reclaim-gates");
    let token = fixture.server.etag(&claim_key_of(&item)).unwrap();
    fixture.server.reset_log();
    let claims = fixture.claims(&clock, fixture.writer_id);
    assert_eq!(
        claims.reclaim(&item, false, true).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::NotPublished)
    );
    assert!(fixture.server.requests().is_empty());
    fixture.server.reset_log();
    assert_eq!(
        claims.reclaim(&item, true, false).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::Permission)
    );
    let log = fixture.server.requests();
    assert!(delete_claims(&log).is_empty());
    assert_eq!(fixture.server.etag(&claim_key_of(&item)).unwrap(), token);
    assert_complete(&fixture, &item, fixture.writer_id);
}

#[test]
fn reclaim_removes_own_completed_claim_with_verified_conditional_delete() {
    let fixture = Fixture::shared_with_claim_delete();
    let clock = TestClock::new(WALL_SKEW_A);
    let (item, _) = upload(&fixture, fixture.writer_id, b"reclaim-own");
    let token = fixture.server.etag(&claim_key_of(&item)).unwrap();
    fixture.server.reset_log();
    let claims = fixture.claims(&clock, fixture.writer_id);
    assert_eq!(
        claims.reclaim(&item, true, true).unwrap(),
        ReclaimOutcome::Removed
    );
    let log = fixture.server.requests();
    let deletes = delete_claims(&log);
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0].headers["if-match"], token);
    assert!(fixture.server.get(&claim_key_of(&item)).is_none());
    fixture.server.reset_log();
    assert_eq!(
        claims.reclaim(&item, true, true).unwrap(),
        ReclaimOutcome::Absent
    );
    assert!(delete_claims(&fixture.server.requests()).is_empty());
}

#[test]
fn reclaim_denied_does_not_retry_and_retains_record() {
    let fixture = Fixture::shared_with_claim_delete();
    let clock = TestClock::new(WALL_SKEW_A);
    let (item, _) = upload(&fixture, fixture.writer_id, b"reclaim-denied");
    let token = fixture.server.etag(&claim_key_of(&item)).unwrap();
    fixture.server.allow_writer_claim_deletes(false);
    fixture.server.reset_log();
    let claims = fixture.claims(&clock, fixture.writer_id);
    assert_eq!(
        claims.reclaim(&item, true, true).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::Permission)
    );
    let log = fixture.server.requests();
    assert_eq!(delete_claims(&log).len(), 1);
    assert_eq!(fixture.server.etag(&claim_key_of(&item)).unwrap(), token);
    assert_complete(&fixture, &item, fixture.writer_id);
}

#[test]
fn reclaim_version_change_and_unsupported_delete_retain_record() {
    let fixture = Fixture::shared_with_claim_delete();
    let clock = TestClock::new(WALL_SKEW_A);
    let (item, _) = upload(&fixture, fixture.writer_id, b"reclaim-changed");
    let old_token = fixture.server.etag(&claim_key_of(&item)).unwrap();
    let key = claim_key_of(&item);
    let bytes = fixture.server.get(&key).unwrap();
    let hook_key = key.clone();
    fixture.server.intercept(move |request| {
        if request.method == "DELETE" && request.key == hook_key {
            server::Action::ReplaceKey(hook_key.clone(), bytes.clone())
        } else {
            server::Action::Pass
        }
    });
    fixture.server.reset_log();
    let claims = fixture.claims(&clock, fixture.writer_id);
    assert_eq!(
        claims.reclaim(&item, true, true).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::Changed)
    );
    let log = fixture.server.requests();
    assert_eq!(delete_claims(&log).len(), 1);
    let new_token = fixture.server.etag(&key).unwrap();
    assert_ne!(new_token, old_token);
    assert_complete(&fixture, &item, fixture.writer_id);

    fixture.server.intercept(|request| {
        if request.method == "DELETE" && request.key.starts_with("claims/") {
            server::Action::Status(405)
        } else {
            server::Action::Pass
        }
    });
    fixture.server.reset_log();
    assert_eq!(
        claims.reclaim(&item, true, true).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::Unsupported)
    );
    assert_eq!(delete_claims(&fixture.server.requests()).len(), 1);
    assert_complete(&fixture, &item, fixture.writer_id);
}

#[test]
fn reclaim_never_deletes_other_writer_held_or_absent_claims() {
    let fixture = Fixture::shared_with_claim_delete();
    let clock = TestClock::new(WALL_SKEW_A);
    let claims = fixture.claims(&clock, fixture.writer_id);
    let other = resource(fixture.space, b"other-writer");
    let completed = completed_claim(
        &fixture,
        &other,
        Uuid::new_v4(),
        Uuid::new_v4(),
        "\"other\"",
    );
    let other_token = fixture.seed_claim(&completed);
    fixture.server.reset_log();
    assert_eq!(
        claims.reclaim(&other, true, true).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::NotOwned)
    );
    assert!(delete_claims(&fixture.server.requests()).is_empty());
    assert_eq!(
        fixture.server.etag(&claim_key_of(&other)).unwrap(),
        other_token
    );
    assert_claim_state(&fixture, &other, &completed.state);

    let held_item = resource(fixture.space, b"held-item");
    let held = claim_for(&fixture, &held_item, fixture.writer_id, Uuid::new_v4(), 30);
    fixture.seed_claim(&held);
    fixture.server.reset_log();
    assert_eq!(
        claims.reclaim(&held_item, true, true).unwrap(),
        ReclaimOutcome::Retained(ReclaimReason::NotComplete)
    );
    assert!(delete_claims(&fixture.server.requests()).is_empty());
    assert_claim_state(&fixture, &held_item, &ClaimState::Held { ttl_seconds: 30 });

    let absent = resource(fixture.space, b"absent-item");
    fixture.server.reset_log();
    assert_eq!(
        claims.reclaim(&absent, true, true).unwrap(),
        ReclaimOutcome::Absent
    );
    assert!(delete_claims(&fixture.server.requests()).is_empty());
    assert!(fixture.server.get(&claim_key_of(&absent)).is_none());
}

#[test]
fn published_index_wins_over_leftover_claim_without_claim_requests() {
    let fixture = Fixture::shared_with_claim_delete();
    let clock = TestClock::new(WALL_SKEW_A);
    let (item, _) = upload(&fixture, fixture.writer_id, b"published-first");
    let claim_token = fixture.server.etag(&claim_key_of(&item)).unwrap();
    fixture.server.reset_log();
    let mut state = TransferState::default();
    let calls = Cell::new(0);
    let mut transfer = |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
        calls.set(calls.get() + 1);
        Ok(UploadedOriginal::Verified {
            token: "\"unused\"".into(),
        })
    };
    let outcome = fixture
        .claims(&clock, fixture.writer_id)
        .run(&mut state, &item, &mut |_| true, &mut transfer)
        .unwrap();
    assert_eq!(
        outcome,
        ClaimOutcome::Reused {
            token: None,
            source: ReuseSource::TrustedIndex
        }
    );
    assert_eq!(calls.get(), 0);
    assert!(fixture.server.requests().is_empty());
    assert_eq!(
        fixture.server.etag(&claim_key_of(&item)).unwrap(),
        claim_token
    );
    assert_complete(&fixture, &item, fixture.writer_id);
}

#[test]
fn maintenance_root_refuses_claims_without_claim_access() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"maintenance-root";
    let (file, item) = original(fixture.space, bytes);
    let mut fixture = fixture;
    fixture.enter_maintenance();
    fixture.server.reset_log();
    let mut state = TransferState::default();
    let mut control = Control::default();
    let claims = fixture.claims(&clock, fixture.writer_id);
    let result = {
        let mut transfer = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control,
        );
        claims.run(&mut state, &item, &mut |_| false, &mut transfer)
    };
    assert_eq!(result, Err(ClaimError::Maintenance));
    let log = fixture.server.requests();
    assert_no_claim_requests(&log);
    assert!(blob_puts(&log).is_empty());
    assert!(delete_claims(&log).is_empty());
}

#[test]
fn space_switch_before_resume_rechecks_current_space_and_keeps_old_claim() {
    let fixture = Fixture::shared();
    let mut fixture = fixture;
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"recheck-space";
    let old_item = resource(fixture.space, bytes);
    let old_held = claim_for(&fixture, &old_item, fixture.writer_id, Uuid::new_v4(), 90);
    let old_token = fixture.seed_claim(&old_held);
    fixture.enter_maintenance();
    fixture.exit_maintenance();
    let new_space = fixture.space;
    assert_ne!(new_space, old_item.resource_space_id);
    fixture.server.reset_log();
    let old_file = write_file(bytes);
    let mut state = TransferState::default();
    let mut control = Control::default();
    let claims = fixture.claims(&clock, fixture.writer_id);
    let result = {
        let mut transfer = transfer_with(
            &fixture.writer,
            old_file.path(),
            UploadPolicy::default(),
            &mut control,
        );
        claims.run(&mut state, &old_item, &mut |_| false, &mut transfer)
    };
    assert_eq!(result, Err(ClaimError::SpaceChanged));
    let log = fixture.server.requests();
    assert_no_claim_requests(&log);
    assert!(blob_puts(&log).is_empty());
    assert_eq!(
        fixture.server.etag(&claim_key_of(&old_item)).unwrap(),
        old_token
    );
    assert_claim_state(&fixture, &old_item, &ClaimState::Held { ttl_seconds: 90 });

    let (new_file, new_item) = original(new_space, bytes);
    let mut new_state = TransferState::default();
    let mut new_control = Control::default();
    let new_claims = fixture.claims(&clock, fixture.writer_id);
    let replanned = {
        let mut transfer = transfer_with(
            &fixture.writer,
            new_file.path(),
            UploadPolicy::default(),
            &mut new_control,
        );
        new_claims
            .run(&mut new_state, &new_item, &mut |_| false, &mut transfer)
            .unwrap()
    };
    assert!(matches!(replanned, ClaimOutcome::Uploaded { .. }));
    assert_eq!(fixture.server.get(&blob_key_of(&new_item)).unwrap(), bytes);
    assert!(fixture.server.get(&blob_key_of(&old_item)).is_none());
    assert_complete(&fixture, &new_item, fixture.writer_id);
    assert_eq!(
        fixture.server.etag(&claim_key_of(&old_item)).unwrap(),
        old_token
    );
    assert_claim_state(&fixture, &old_item, &ClaimState::Held { ttl_seconds: 90 });
}
