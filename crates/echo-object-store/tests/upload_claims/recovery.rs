//! Recovery and invalidation: lost claim replies, T11 crashes, completion
//! evidence, late writes and maintenance/space switches.
use super::harness::*;
use echo_core::application::object_store::claims::{
    ClaimError, ClaimOutcome, ReuseSource, TransferState, UploadClaims,
};
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::{
    Condition, StoreError, StoreResult, VersionStore as _,
};
use echo_core::domain::object_store::claims::TransferKey;
use echo_core::domain::object_store::{ClaimState, MaintenancePurpose, Resource};
use echo_object_store::{FileTransfer, UploadPolicy};
use std::cell::Cell;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[test]
fn lost_create_response_is_confirmed_before_uploading_body() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"lost-create";
    let (file, item) = original(fixture.space, bytes);
    let mut claim_puts = 0;
    fixture.server.intercept(move |request| {
        if request.method == "PUT" && request.key.starts_with("claims/") {
            claim_puts += 1;
            if claim_puts == 1 {
                return server::Action::LoseResponse;
            }
        }
        server::Action::Pass
    });
    let mut state = TransferState::default();
    let mut control = Control::default();
    let claims = fixture.claims(&clock, fixture.writer_id);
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
    assert!(matches!(outcome, ClaimOutcome::Uploaded { .. }));
    assert_complete(&fixture, &item, fixture.writer_id);
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].headers["if-none-match"], "*");
    assert!(puts[1].headers.contains_key("if-match"));
    let first_put = log
        .iter()
        .position(|r| r.method == "PUT" && r.key.starts_with("claims/"))
        .unwrap();
    let confirm = log
        .iter()
        .enumerate()
        .find(|(index, r)| *index > first_put && r.method == "GET" && r.key.starts_with("claims/"))
        .map(|(index, _)| index)
        .unwrap();
    let blob_put = log
        .iter()
        .position(|r| r.method == "PUT" && r.key == blob_key_of(&item))
        .unwrap();
    assert!(first_put < confirm && confirm < blob_put);
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT"
                && r.key.starts_with("claims/")
                && r.headers.get("if-none-match").is_some_and(|v| v == "*"))
            .count(),
        1
    );
}

#[test]
fn uncommitted_create_failure_sends_no_body_and_retries_same_attempt() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"uncommitted-create";
    let (file, item) = original(fixture.space, bytes);
    fixture.server.intercept(|request| {
        if request.method == "PUT" && request.key.starts_with("claims/") {
            server::Action::Status(500)
        } else {
            server::Action::Pass
        }
    });
    let recording = RecordingClaims::new(&fixture.writer);
    let claims = UploadClaims::new(
        &fixture.writer,
        &recording,
        &clock,
        fixture.library_id,
        fixture.writer_id,
    );
    let mut state = TransferState::default();
    let mut control = Control::default();
    let first = {
        let mut transfer = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control,
        );
        claims.run(&mut state, &item, &mut |_| false, &mut transfer)
    };
    assert_eq!(first, Err(ClaimError::Unconfirmed));
    assert!(fixture.server.get(&claim_key_of(&item)).is_none());
    assert!(fixture.server.get(&blob_key_of(&item)).is_none());
    assert!(blob_puts(&fixture.server.requests()).is_empty());
    assert!(blob_gets(&fixture.server.requests()).is_empty());
    assert_eq!(recording.created.lock().unwrap().len(), 1);
    let first_attempt = recording.created.lock().unwrap()[0].attempt_id;

    fixture.server.intercept(|_| server::Action::Pass);
    fixture.server.reset_log();
    let second = {
        let mut transfer = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control,
        );
        claims.run(&mut state, &item, &mut |_| false, &mut transfer)
    };
    assert!(matches!(second, Ok(ClaimOutcome::Uploaded { .. })));
    let created = recording.created.lock().unwrap();
    assert_eq!(created.len(), 2);
    assert_eq!(created[1].attempt_id, first_attempt);
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    assert_complete(&fixture, &item, fixture.writer_id);
    assert_eq!(blob_puts(&fixture.server.requests()).len(), 1);
}

#[test]
fn lost_completion_response_is_read_back_without_second_completion_write() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"lost-completion";
    let (file, item) = original(fixture.space, bytes);
    let mut claim_puts = 0;
    fixture.server.intercept(move |request| {
        if request.method == "PUT" && request.key.starts_with("claims/") {
            claim_puts += 1;
            if claim_puts == 2 {
                return server::Action::LoseResponse;
            }
        }
        server::Action::Pass
    });
    let mut state = TransferState::default();
    let mut control = Control::default();
    let claims = fixture.claims(&clock, fixture.writer_id);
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
    let ClaimOutcome::Uploaded {
        completion,
        claim_token,
        ..
    } = &outcome
    else {
        panic!("expected upload, got {outcome:?}");
    };
    assert_eq!(completion.sequence, 2);
    assert_eq!(
        claim_token,
        &fixture.server.etag(&claim_key_of(&item)).unwrap()
    );
    assert_complete(&fixture, &item, fixture.writer_id);
    let log = fixture.server.requests();
    let claim_puts: Vec<usize> = log
        .iter()
        .enumerate()
        .filter(|(_, r)| r.method == "PUT" && r.key.starts_with("claims/"))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(claim_puts.len(), 2);
    assert_eq!(blob_puts(&log).len(), 1);
    assert!(log.iter().enumerate().any(|(index, r)| {
        index > claim_puts[1] && r.method == "GET" && r.key == claim_key_of(&item)
    }));
}

#[test]
fn crash_after_final_object_is_recovered_by_verifying_bytes_without_reupload() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"crash-after-object";
    let (file, item) = original(fixture.space, bytes);
    let mut claim_puts = 0;
    fixture.server.intercept(move |request| {
        if request.method == "PUT" && request.key.starts_with("claims/") {
            claim_puts += 1;
            if claim_puts == 2 {
                return server::Action::Status(500);
            }
        }
        server::Action::Pass
    });
    let mut state_a = TransferState::default();
    let mut control_a = Control::default();
    let first = {
        let claims_a = fixture.claims(&clock, fixture.writer_id);
        let mut transfer = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control_a,
        );
        claims_a.run(&mut state_a, &item, &mut |_| false, &mut transfer)
    };
    assert_eq!(first, Err(ClaimError::Unconfirmed));
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    assert_eq!(blob_puts(&fixture.server.requests()).len(), 1);
    assert_claim_state(&fixture, &item, &ClaimState::Held { ttl_seconds: 90 });

    fixture.server.intercept(|_| server::Action::Pass);
    let recovery = Uuid::new_v4();
    let clock_b = TestClock::new(WALL_SKEW_B);
    let mut state_b = TransferState::default();
    {
        let claims_b = fixture.claims(&clock_b, recovery);
        let mut no_transfer =
            |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                panic!("waiting device must not transfer")
            };
        let waiting = claims_b
            .run(&mut state_b, &item, &mut |_| false, &mut no_transfer)
            .unwrap();
        assert!(matches!(waiting, ClaimOutcome::Waiting { .. }));
    }
    clock_b.advance_secs(101);
    let mut control_b = Control::default();
    let second = {
        let claims_b = fixture.claims(&clock_b, recovery);
        let mut transfer = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control_b,
        );
        claims_b.run(&mut state_b, &item, &mut |_| false, &mut transfer)
    };
    assert!(matches!(second, Ok(ClaimOutcome::Uploaded { .. })));
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let log = fixture.server.requests();
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item) && r.query.is_empty())
            .count(),
        1
    );
    assert!(blob_gets(&log).len() >= 2);
    let claim = assert_complete(&fixture, &item, recovery);
    assert_eq!(claim.sequence, 3);
    assert_eq!(clock.wall_calls(), 0);
    assert_eq!(clock_b.wall_calls(), 0);
}

#[test]
fn crash_after_completion_record_reuses_matching_object_without_transfer() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"crash-after-completion";
    let (file, item) = original(fixture.space, bytes);
    let mut state_a = TransferState::default();
    let mut control_a = Control::default();
    {
        let claims_a = fixture.claims(&clock, fixture.writer_id);
        let mut transfer = transfer_with(
            &fixture.writer,
            file.path(),
            UploadPolicy::default(),
            &mut control_a,
        );
        claims_a
            .run(&mut state_a, &item, &mut |_| false, &mut transfer)
            .unwrap();
    }
    let etag = fixture.server.etag(&blob_key_of(&item)).unwrap();
    let claim_token = fixture.server.etag(&claim_key_of(&item)).unwrap();
    fixture.server.reset_log();
    let recovery = Uuid::new_v4();
    let clock_b = TestClock::new(WALL_SKEW_B);
    let mut state_b = TransferState::default();
    let calls = Cell::new(0);
    let mut transfer = |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
        calls.set(calls.get() + 1);
        Ok(UploadedOriginal::Verified {
            token: "\"unused\"".into(),
        })
    };
    let outcome = fixture
        .claims(&clock_b, recovery)
        .run(&mut state_b, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert_eq!(
        outcome,
        ClaimOutcome::Reused {
            token: Some(etag),
            source: ReuseSource::CompletionRecord
        }
    );
    assert_eq!(calls.get(), 0);
    let log = fixture.server.requests();
    assert!(log
        .iter()
        .all(|r| r.method != "PUT" && r.method != "DELETE"));
    assert!(log
        .iter()
        .any(|r| r.method == "HEAD" && r.key == blob_key_of(&item)));
    assert!(log
        .iter()
        .any(|r| r.method == "GET" && r.key == claim_key_of(&item)));
    assert_eq!(
        fixture.server.etag(&claim_key_of(&item)).unwrap(),
        claim_token
    );
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
}

#[test]
fn mismatched_completion_etag_verifies_actual_content_and_updates_record() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"mismatched-completion";
    let item = resource(fixture.space, bytes);
    fixture.server.seed(&blob_key_of(&item), bytes);
    let old_etag = fixture.server.etag(&blob_key_of(&item)).unwrap();
    let holder = Uuid::new_v4();
    let prior = completed_claim(&fixture, &item, holder, Uuid::new_v4(), &old_etag);
    let prior_token = fixture.seed_claim(&prior);
    fixture.server.seed(&blob_key_of(&item), bytes);
    let actual_etag = fixture.server.etag(&blob_key_of(&item)).unwrap();
    assert_ne!(old_etag, actual_etag);
    fixture.server.reset_log();
    let file = write_file(bytes);
    let mut state = TransferState::default();
    let mut control = Control::default();
    let claims = fixture.claims(&clock, fixture.writer_id);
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
    let ClaimOutcome::Uploaded { token, .. } = &outcome else {
        panic!("expected upload, got {outcome:?}");
    };
    assert_eq!(token, &actual_etag);
    let log = fixture.server.requests();
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item))
            .count(),
        0
    );
    assert_eq!(blob_gets(&log).len(), 1);
    assert!(log
        .iter()
        .any(|r| r.method == "HEAD" && r.key == blob_key_of(&item)));
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].headers["if-match"], prior_token);
    assert!(puts[1].headers.contains_key("if-match"));
    let claim = assert_complete(&fixture, &item, fixture.writer_id);
    assert_eq!(claim.sequence, 4);
    assert_eq!(claim.completion_etag(), Some(actual_etag.as_str()));
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
}

#[test]
fn mismatched_completion_with_wrong_object_fails_without_overwriting() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let item = resource(fixture.space, b"expected-original");
    fixture
        .server
        .seed(&blob_key_of(&item), b"expected-original");
    let old_etag = fixture.server.etag(&blob_key_of(&item)).unwrap();
    let prior = completed_claim(
        &fixture,
        &item,
        fixture.writer_id,
        Uuid::new_v4(),
        &old_etag,
    );
    fixture.seed_claim(&prior);
    fixture.server.seed(&blob_key_of(&item), b"wrong-object");
    fixture.server.reset_log();
    let file = write_file(b"expected-original");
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
    assert_eq!(result, Err(ClaimError::Store(StoreError::Invalid)));
    let log = fixture.server.requests();
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item))
            .count(),
        0
    );
    assert_eq!(
        fixture.server.get(&blob_key_of(&item)).unwrap(),
        b"wrong-object"
    );
    assert!(!matches!(
        assert_claim_state(&fixture, &item, &ClaimState::Held { ttl_seconds: 90 }).state,
        ClaimState::Complete { .. }
    ));
}

#[test]
fn space_switch_during_transfer_abandons_old_claim_and_replans() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"space-switch";
    let (file, item) = original(fixture.space, bytes);
    let old_space = fixture.space;
    let maintenance = fixture
        .head
        .enter_maintenance(Uuid::new_v4(), MaintenancePurpose::Cleanup)
        .unwrap();
    let new_head = maintenance.exit_maintenance().unwrap();
    let new_space = new_head.resource_space_id;
    assert_ne!(old_space, new_space);
    let root_token = fixture.root_token.clone();
    let attempt = Uuid::new_v4();
    let held = claim_for(&fixture, &item, fixture.writer_id, attempt, 90);
    let claim_token = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let mut state = TransferState::default();
    let key = TransferKey::new(fixture.library_id, item.resource_space_id, item.digest);
    state.resume_attempt(key, attempt);
    let writer = fixture.writer.clone();
    let mut control = Control::default();
    let claims = fixture.claims(&clock, fixture.writer_id);
    let outcome = {
        let mut transfer =
            move |res: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                let m_token = writer
                    .publish(Condition::Match(&root_token), &maintenance)
                    .unwrap();
                writer
                    .publish(Condition::Match(&m_token), &new_head)
                    .unwrap();
                let mut local = Control::default();
                FileTransfer::new(&writer, file.path(), &mut local).transfer(res, guard)
            };
        claims.run(&mut state, &item, &mut |_| false, &mut transfer)
    };
    assert_eq!(outcome, Err(ClaimError::SpaceChanged));
    let abandoned = assert_claim_state(&fixture, &item, &ClaimState::Abandoned {});
    assert_eq!(abandoned.sequence, 2);
    assert!(fixture.server.get(&blob_key_of(&item)).is_none());
    let log = fixture.server.requests();
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item))
            .count(),
        0
    );
    assert_eq!(put_claims(&log).len(), 1);
    assert_eq!(put_claims(&log)[0].headers["if-match"], claim_token);
    assert!(delete_claims(&log).is_empty());
    let _ = &mut control;

    let (new_file, new_item) = original(new_space, bytes);
    let mut state_new = TransferState::default();
    let mut control_new = Control::default();
    let claims_new = fixture.claims(&clock, fixture.writer_id);
    let replanned = {
        let mut transfer = transfer_with(
            &fixture.writer,
            new_file.path(),
            UploadPolicy::default(),
            &mut control_new,
        );
        claims_new
            .run(&mut state_new, &new_item, &mut |_| false, &mut transfer)
            .unwrap()
    };
    assert!(matches!(replanned, ClaimOutcome::Uploaded { .. }));
    assert_eq!(fixture.server.get(&blob_key_of(&new_item)).unwrap(), bytes);
    assert!(fixture.server.get(&blob_key_of(&item)).is_none());
    let new_claim = assert_complete(&fixture, &new_item, fixture.writer_id);
    assert_ne!(new_claim.attempt_id, attempt);
    assert_eq!(
        assert_claim_state(&fixture, &item, &ClaimState::Abandoned {}).sequence,
        2
    );
}

#[test]
fn maintenance_during_transfer_abandons_old_claim_without_upload() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"maintenance-switch";
    let (file, item) = original(fixture.space, bytes);
    let maintenance = fixture
        .head
        .enter_maintenance(Uuid::new_v4(), MaintenancePurpose::Cleanup)
        .unwrap();
    let root_token = fixture.root_token.clone();
    let attempt = Uuid::new_v4();
    let held = claim_for(&fixture, &item, fixture.writer_id, attempt, 90);
    fixture.seed_claim(&held);
    fixture.server.reset_log();
    let mut state = TransferState::default();
    let key = TransferKey::new(fixture.library_id, item.resource_space_id, item.digest);
    state.resume_attempt(key, attempt);
    let writer = fixture.writer.clone();
    let claims = fixture.claims(&clock, fixture.writer_id);
    let outcome = {
        let mut transfer =
            move |res: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                writer
                    .publish(Condition::Match(&root_token), &maintenance)
                    .unwrap();
                let mut local = Control::default();
                FileTransfer::new(&writer, file.path(), &mut local).transfer(res, guard)
            };
        claims.run(&mut state, &item, &mut |_| false, &mut transfer)
    };
    assert_eq!(outcome, Err(ClaimError::Maintenance));
    assert_claim_state(&fixture, &item, &ClaimState::Abandoned {});
    assert!(fixture.server.get(&blob_key_of(&item)).is_none());
    let log = fixture.server.requests();
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item))
            .count(),
        0
    );
    assert!(delete_claims(&log).is_empty());
}

#[test]
fn expired_holder_late_multipart_part_is_rejected_and_only_own_upload_aborted() {
    let fixture = Fixture::shared();
    let bytes = vec![7_u8; PART + 1024];
    let item = resource(fixture.space, &bytes);
    let writer_a = fixture.writer_id;
    let attempt_a = Uuid::new_v4();
    let held_a = claim_for(&fixture, &item, writer_a, attempt_a, 10);
    fixture.seed_claim(&held_a);
    fixture.server.reset_log();
    let clock_a = TestClock::new(WALL_SKEW_A);
    let clock_b = TestClock::new(WALL_SKEW_B);
    let writer_b = Uuid::new_v4();
    let policy_b = policy(10, 3, 2, 1);
    let mut state_b = TransferState::default();
    {
        let claims_b = fixture.claims_with_policy(&clock_b, writer_b, policy_b);
        let mut no_transfer =
            |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                panic!("waiting device must not transfer")
            };
        let waiting = claims_b
            .run(&mut state_b, &item, &mut |_| false, &mut no_transfer)
            .unwrap();
        assert!(matches!(waiting, ClaimOutcome::Waiting { .. }));
    }
    clock_b.advance_secs(13);
    let b_file = write_file(&bytes);
    let b_item = item.clone();
    let b_writer = fixture.writer.clone();
    let b_clock = clock_b.clone();
    let library_id = fixture.library_id;
    let callback = move || {
        let claims_b = UploadClaims::new(&b_writer, &b_writer, &b_clock, library_id, writer_b)
            .with_policy(policy_b);
        let mut control_b = Control::default();
        let mut transfer_b =
            |res: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                FileTransfer::new(&b_writer, b_file.path(), &mut control_b).transfer(res, guard)
            };
        let outcome = claims_b
            .run(&mut state_b, &b_item, &mut |_| false, &mut transfer_b)
            .unwrap();
        assert!(matches!(outcome, ClaimOutcome::Uploaded { .. }));
    };
    let file_a = write_file(&bytes);
    let mut state_a = TransferState::default();
    let key = TransferKey::new(fixture.library_id, item.resource_space_id, item.digest);
    state_a.resume_attempt(key, attempt_a);
    let mut control_a = Control::on_part(callback);
    let claims_a = fixture.claims_with_policy(&clock_a, writer_a, policy(10, 3, 2, 1));
    let outcome_a = {
        let mut transfer_a = transfer_with(&fixture.writer, file_a.path(), MULTI, &mut control_a);
        claims_a.run(&mut state_a, &item, &mut |_| false, &mut transfer_a)
    };
    assert_eq!(outcome_a, Err(ClaimError::Lost));
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let log = fixture.server.requests();
    let parts: Vec<&str> = log
        .iter()
        .filter(|r| r.method == "PUT" && r.query.contains_key("partNumber"))
        .map(|r| r.query["partNumber"].as_str())
        .collect();
    assert_eq!(parts, ["1"]);
    assert!(!log
        .iter()
        .any(|r| r.method == "POST" && r.query.contains_key("uploadId")));
    assert!(log
        .iter()
        .any(|r| r.method == "DELETE" && r.query.contains_key("uploadId")));
    assert_eq!(fixture.server.active_uploads(), 0);
    let final_puts: Vec<_> = log
        .iter()
        .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item) && r.query.is_empty())
        .collect();
    assert_eq!(final_puts.len(), 1);
    assert_eq!(final_puts[0].headers["if-none-match"], "*");
    assert!(delete_claims(&log).is_empty());
    let claim = assert_complete(&fixture, &item, writer_b);
    assert_eq!(claim.sequence, 3);
}

#[test]
fn late_completion_after_winner_reuses_existing_bytes_is_rejected() {
    let fixture = Fixture::shared();
    let bytes = b"late-completion";
    let item = resource(fixture.space, bytes);
    let writer_a = fixture.writer_id;
    let attempt_a = Uuid::new_v4();
    let held_a = claim_for(&fixture, &item, writer_a, attempt_a, 10);
    let token_a = fixture.seed_claim(&held_a);
    fixture.server.reset_log();
    let clock_a = TestClock::new(WALL_SKEW_A);
    let clock_b = TestClock::new(WALL_SKEW_B);
    let writer_b = Uuid::new_v4();
    let policy_b = policy(10, 3, 2, 1);
    let mut state_b = TransferState::default();
    {
        let claims_b = fixture.claims_with_policy(&clock_b, writer_b, policy_b);
        let mut no_transfer =
            |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                panic!("waiting device must not transfer")
            };
        let waiting = claims_b
            .run(&mut state_b, &item, &mut |_| false, &mut no_transfer)
            .unwrap();
        assert!(matches!(waiting, ClaimOutcome::Waiting { .. }));
    }
    clock_b.advance_secs(13);
    let b_file = write_file(bytes);
    let b_item = item.clone();
    let b_writer = fixture.writer.clone();
    let b_clock = clock_b.clone();
    let library_id = fixture.library_id;
    let b_result = Arc::new(Mutex::new(None));
    let result_slot = b_result.clone();
    let hook = HookClaims::on_complete(&fixture.writer, move || {
        let claims_b = UploadClaims::new(&b_writer, &b_writer, &b_clock, library_id, writer_b)
            .with_policy(policy_b);
        let mut control_b = Control::default();
        let mut transfer_b =
            |res: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                FileTransfer::new(&b_writer, b_file.path(), &mut control_b).transfer(res, guard)
            };
        let outcome = claims_b
            .run(&mut state_b, &b_item, &mut |_| false, &mut transfer_b)
            .unwrap();
        *result_slot.lock().unwrap() = Some(outcome);
    });
    let claims_a = UploadClaims::new(
        &fixture.writer,
        &hook,
        &clock_a,
        fixture.library_id,
        writer_a,
    );
    let file_a = write_file(bytes);
    let mut state_a = TransferState::default();
    let key = TransferKey::new(fixture.library_id, item.resource_space_id, item.digest);
    state_a.resume_attempt(key, attempt_a);
    let mut control_a = Control::default();
    let outcome_a = {
        let mut transfer_a = transfer_with(
            &fixture.writer,
            file_a.path(),
            UploadPolicy::default(),
            &mut control_a,
        );
        claims_a.run(&mut state_a, &item, &mut |_| false, &mut transfer_a)
    };
    assert_eq!(outcome_a, Err(ClaimError::Lost));
    let b_outcome = b_result.lock().unwrap().clone().unwrap();
    let ClaimOutcome::Uploaded { token, .. } = b_outcome else {
        panic!("expected winner upload, got {b_outcome:?}");
    };
    let etag = fixture.server.etag(&blob_key_of(&item)).unwrap();
    assert_eq!(token, etag);
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let claim = assert_complete(&fixture, &item, writer_b);
    assert_eq!(claim.sequence, 3);
    let log = fixture.server.requests();
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item) && r.query.is_empty())
            .count(),
        1
    );
    assert!(!blob_gets(&log).is_empty());
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 3);
    assert_eq!(puts[0].headers["if-match"], token_a);
    assert_ne!(puts[1].headers["if-match"], token_a);
    assert_eq!(puts[2].headers["if-match"], token_a);
    assert!(delete_claims(&log).is_empty());
}
