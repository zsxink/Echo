//! Core flow: exclusive first publication, trusted reuse, shared upload,
//! local task merging, plan ordering and waiting/takeover timing.
use super::harness::*;
use echo_core::application::object_store::claims::{
    ClaimError, ClaimOutcome, ReuseSource, TaskBegin, TransferPlan, TransferState,
};
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::StoreResult;
use echo_core::domain::object_store::claims::TransferKey;
use echo_core::domain::object_store::{blob_key, claim_key, ClaimState, Digest, Resource};
use echo_object_store::{FileTransfer, UploadPolicy};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::time::Duration;
use uuid::Uuid;

#[test]
fn exclusive_initial_never_accesses_claims() {
    let fixture = Fixture::initial();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"exclusive-first";
    let (file, item) = original(fixture.space, bytes);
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
    let etag = fixture.server.etag(&blob_key_of(&item)).unwrap();
    assert_eq!(outcome, ClaimOutcome::Exclusive { token: etag });
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let log = fixture.server.requests();
    assert_no_claim_requests(&log);
    let puts = blob_puts(&log);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].headers["if-none-match"], "*");
    assert_eq!(clock.wall_calls(), 0);
}

#[test]
fn exclusive_initial_requires_the_initial_writer() {
    let fixture = Fixture::initial();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"not-owner";
    let (file, item) = original(fixture.space, bytes);
    let mut state = TransferState::default();
    let mut control = Control::default();
    let claims = fixture.claims(&clock, Uuid::new_v4());
    let calls = Cell::new(0);
    let mut transfer = |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
        calls.set(calls.get() + 1);
        Ok(UploadedOriginal::Verified {
            token: "\"unused\"".into(),
        })
    };
    let result = claims.run(&mut state, &item, &mut |_| false, &mut transfer);
    assert_eq!(result, Err(ClaimError::NotInitialOwner));
    assert_eq!(calls.get(), 0);
    assert_no_claim_requests(&fixture.server.requests());
    assert!(fixture.server.get(&blob_key_of(&item)).is_none());
    let _ = (file, &mut control);
}

#[test]
fn trusted_index_hit_reuses_without_any_network_request() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let item = resource(fixture.space, b"cached-original");
    let mut state = TransferState::default();
    let claims = fixture.claims(&clock, fixture.writer_id);
    let calls = Cell::new(0);
    let mut transfer = |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
        calls.set(calls.get() + 1);
        Ok(UploadedOriginal::Verified {
            token: "\"unused\"".into(),
        })
    };
    let outcome = claims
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
}

#[test]
fn shared_upload_creates_conditional_claim_and_writes_completion_record() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"shared-original";
    let (file, item) = original(fixture.space, bytes);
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
    let etag = fixture.server.etag(&blob_key_of(&item)).unwrap();
    let ClaimOutcome::Uploaded {
        token,
        completion,
        claim_token,
    } = &outcome
    else {
        panic!("expected upload, got {outcome:?}");
    };
    assert_eq!(token, &etag);
    assert_eq!(completion.sequence, 2);
    assert_eq!(completion.completion_etag(), Some(etag.as_str()));
    assert_eq!(
        claim_token,
        &fixture.server.etag(&claim_key_of(&item)).unwrap()
    );
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let claim = assert_complete(&fixture, &item, fixture.writer_id);
    assert_eq!(claim.sequence, 2);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].headers["if-none-match"], "*");
    assert!(!puts[0].headers.contains_key("if-match"));
    assert!(puts[1].headers.contains_key("if-match"));
    assert_eq!(blob_puts(&log).len(), 1);
    assert_eq!(blob_puts(&log)[0].headers["if-none-match"], "*");
    assert!(delete_claims(&log).is_empty());
    assert!(log.iter().any(|r| r.method == "GET"
        && r.key == "head.json"
        && r.headers.contains_key("if-none-match")));
    assert_eq!(clock.wall_calls(), 0);
}

#[test]
fn resumed_local_attempt_reuses_valid_claim_without_creating_another() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"resume-attempt";
    let (file, item) = original(fixture.space, bytes);
    let attempt = Uuid::new_v4();
    let held = claim_for(&fixture, &item, fixture.writer_id, attempt, 90);
    let token = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let mut state = TransferState::default();
    let key = TransferKey::new(fixture.library_id, item.resource_space_id, item.digest);
    state.resume_attempt(key, attempt);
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
    let claim = assert_complete(&fixture, &item, fixture.writer_id);
    assert_eq!(claim.sequence, 2);
    assert_eq!(claim.attempt_id, attempt);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].headers["if-match"], token);
    assert!(!puts[0].headers.contains_key("if-none-match"));
    assert_eq!(blob_puts(&log).len(), 1);
    assert!(delete_claims(&log).is_empty());
}

#[test]
fn local_tasks_merge_and_cached_results_avoid_network() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"local-task";
    let (_file, item) = original(fixture.space, bytes);
    let key = TransferKey::new(fixture.library_id, item.resource_space_id, item.digest);
    let mut state = TransferState::default();
    assert!(matches!(state.begin(key), TaskBegin::Start(_)));
    let calls = Cell::new(0);
    let mut transfer = |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
        calls.set(calls.get() + 1);
        Ok(UploadedOriginal::Verified {
            token: "\"unused\"".into(),
        })
    };
    let waiting = fixture
        .claims(&clock, fixture.writer_id)
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert_eq!(
        waiting,
        ClaimOutcome::Waiting {
            retry_after: Some(Duration::from_secs(5))
        }
    );
    assert_eq!(calls.get(), 0);
    assert_no_claim_requests(&fixture.server.requests());

    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let (file, item) = original(fixture.space, bytes);
    let mut state = TransferState::default();
    let mut control = Control::default();
    let first = {
        let claims = fixture.claims(&clock, fixture.writer_id);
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
    fixture.server.reset_log();
    let calls = Cell::new(0);
    let mut transfer = |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
        calls.set(calls.get() + 1);
        Ok(UploadedOriginal::Verified {
            token: "\"unused\"".into(),
        })
    };
    let second = fixture
        .claims(&clock, fixture.writer_id)
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert_eq!(second, first);
    assert_eq!(calls.get(), 0);
    let log = fixture.server.requests();
    assert_no_claim_requests(&log);
    assert!(blob_puts(&log).is_empty());
}

#[test]
fn plan_merges_same_digest_sorts_by_digest_and_runs_sequentially() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let raw = [
        b"batch-a".as_slice(),
        b"batch-b".as_slice(),
        b"batch-c".as_slice(),
    ];
    let mut resources: Vec<Resource> = raw
        .iter()
        .map(|bytes| resource(fixture.space, bytes))
        .collect();
    resources.push(resource(fixture.space, raw[0]));
    let plan = TransferPlan::new(fixture.library_id, fixture.space, resources).unwrap();
    assert_eq!(plan.len(), 3);
    let mut expected: Vec<Digest> = raw.iter().map(|bytes| Digest::of(bytes)).collect();
    expected.sort();
    let planned: Vec<Digest> = plan.iter().map(|task| task.resource.digest).collect();
    assert_eq!(planned, expected);
    let a = plan
        .iter()
        .find(|task| task.resource.digest == Digest::of(raw[0]))
        .unwrap();
    assert_eq!(a.references.len(), 2);

    let bytes_by_digest: BTreeMap<Digest, &[u8]> = raw
        .iter()
        .map(|bytes| (Digest::of(bytes), *bytes))
        .collect();
    let files: BTreeMap<Digest, tempfile::NamedTempFile> = bytes_by_digest
        .iter()
        .map(|(&digest, bytes)| (digest, write_file(bytes)))
        .collect();
    let mut controls: BTreeMap<Digest, Control> = expected
        .iter()
        .map(|&digest| (digest, Control::default()))
        .collect();
    let mut state = TransferState::default();
    let claims = fixture.claims(&clock, fixture.writer_id);
    let results = {
        let mut transfer =
            |item: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                let control = controls.get_mut(&item.digest).unwrap();
                let file = files.get(&item.digest).unwrap();
                FileTransfer::new(&fixture.writer, file.path(), control).transfer(item, guard)
            };
        claims.run_batch(&mut state, &plan, &mut |_| false, &mut transfer)
    };
    assert_eq!(results.len(), 3);
    let digests: Vec<Digest> = results.iter().map(|(digest, _)| *digest).collect();
    assert_eq!(digests, expected);
    for (_, result) in &results {
        assert!(matches!(result, Ok(ClaimOutcome::Uploaded { .. })));
    }
    let log = fixture.server.requests();
    assert_eq!(blob_puts(&log).len(), 3);
    let mut previous_complete = None;
    for task in plan.iter() {
        let ckey = claim_key(fixture.space, task.resource.digest);
        let bkey = blob_key(fixture.space, task.resource.digest);
        let claim_puts: Vec<usize> = log
            .iter()
            .enumerate()
            .filter(|(_, request)| request.method == "PUT" && request.key == ckey)
            .map(|(index, _)| index)
            .collect();
        assert_eq!(claim_puts.len(), 2);
        let blob_put = log
            .iter()
            .position(|request| request.method == "PUT" && request.key == bkey)
            .unwrap();
        assert!(claim_puts[0] < blob_put && blob_put < claim_puts[1]);
        if let Some(previous) = previous_complete {
            assert!(previous < claim_puts[0]);
        }
        previous_complete = Some(claim_puts[1]);
        assert_eq!(
            fixture.server.get(&bkey).unwrap(),
            bytes_by_digest[&task.resource.digest]
        );
        assert_complete(&fixture, &task.resource, fixture.writer_id);
    }
    assert!(delete_claims(&log).is_empty());
}

#[test]
fn waiting_task_does_not_consume_the_batch() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let raw = [b"waiting-first".as_slice(), b"waiting-second".as_slice()];
    let resources: Vec<Resource> = raw
        .iter()
        .map(|bytes| resource(fixture.space, bytes))
        .collect();
    let plan = TransferPlan::new(fixture.library_id, fixture.space, resources).unwrap();
    let first = plan.iter().next().unwrap().resource.clone();
    let holder = Uuid::new_v4();
    let held = claim_for(&fixture, &first, holder, Uuid::new_v4(), 30);
    fixture.seed_claim(&held);
    fixture.server.reset_log();
    let bytes_by_digest: BTreeMap<Digest, &[u8]> = raw
        .iter()
        .map(|bytes| (Digest::of(bytes), *bytes))
        .collect();
    let files: BTreeMap<Digest, tempfile::NamedTempFile> = bytes_by_digest
        .iter()
        .map(|(&digest, bytes)| (digest, write_file(bytes)))
        .collect();
    let mut controls: BTreeMap<Digest, Control> = bytes_by_digest
        .keys()
        .map(|&digest| (digest, Control::default()))
        .collect();
    let mut state = TransferState::default();
    let claims = fixture.claims(&clock, fixture.writer_id);
    let results = {
        let mut transfer =
            |item: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                let control = controls.get_mut(&item.digest).unwrap();
                let file = files.get(&item.digest).unwrap();
                FileTransfer::new(&fixture.writer, file.path(), control).transfer(item, guard)
            };
        claims.run_batch(&mut state, &plan, &mut |_| false, &mut transfer)
    };
    assert!(matches!(
        results[0].1,
        Ok(ClaimOutcome::Waiting {
            retry_after: Some(_)
        })
    ));
    assert!(matches!(results[1].1, Ok(ClaimOutcome::Uploaded { .. })));
    assert_eq!(results[0].0, first.digest);
    let kept = assert_claim_state(&fixture, &first, &ClaimState::Held { ttl_seconds: 30 });
    assert_eq!(kept.writer_id, holder);
    assert_eq!(kept.sequence, 1);
    assert!(fixture.server.get(&blob_key_of(&first)).is_none());
    let second = plan.iter().nth(1).unwrap().resource.clone();
    assert_eq!(
        fixture.server.get(&blob_key_of(&second)).unwrap(),
        bytes_by_digest[&second.digest]
    );
    assert_complete(&fixture, &second, fixture.writer_id);
    let log = fixture.server.requests();
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == claim_key_of(&first))
            .count(),
        0
    );
    assert_eq!(blob_puts(&log).len(), 1);
}

#[test]
fn takeover_waits_strictly_beyond_ttl_plus_margin_then_replaces_conditionally() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"takeover-original";
    let (file, item) = original(fixture.space, bytes);
    let holder = Uuid::new_v4();
    let held = claim_for(&fixture, &item, holder, Uuid::new_v4(), 5);
    let old_token = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let device = Uuid::new_v4();
    let mut state = TransferState::default();
    let claims = fixture.claims_with_policy(&clock, device, policy(5, 1, 2, 1));
    let mut control = Control::default();
    let calls = Cell::new(0);
    let mut transfer =
        |item: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
            calls.set(calls.get() + 1);
            FileTransfer::new(&fixture.writer, file.path(), &mut control).transfer(item, guard)
        };
    let first = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert_eq!(
        first,
        ClaimOutcome::Waiting {
            retry_after: Some(Duration::from_secs(8))
        }
    );
    clock.advance_secs(7);
    let second = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(second, ClaimOutcome::Waiting { .. }));
    assert_eq!(calls.get(), 0);
    assert!(put_claims(&fixture.server.requests()).is_empty());
    clock.advance_secs(1);
    let third = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(third, ClaimOutcome::Uploaded { .. }));
    assert_eq!(calls.get(), 1);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].headers["if-match"], old_token);
    assert!(!puts[0].headers.contains_key("if-none-match"));
    let renewed = &puts[1].headers["if-match"];
    assert_ne!(renewed, &old_token);
    assert_eq!(blob_puts(&log).len(), 1);
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let claim = assert_complete(&fixture, &item, device);
    assert_eq!(claim.sequence, 3);
    assert_eq!(clock.wall_calls(), 0);
}

#[test]
fn holder_rechecks_trusted_content_and_releases_claim_conditionally() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let item = resource(fixture.space, b"trusted-after-claim");
    let attempt = Uuid::new_v4();
    let held = claim_for(&fixture, &item, fixture.writer_id, attempt, 90);
    let token = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let mut state = TransferState::default();
    let key = TransferKey::new(fixture.library_id, item.resource_space_id, item.digest);
    state.resume_attempt(key, attempt);
    let claims = fixture.claims(&clock, fixture.writer_id);
    let mut trusted_calls = 0;
    let mut trusted = |_: &Resource| {
        trusted_calls += 1;
        trusted_calls > 1
    };
    let transfer_calls = Cell::new(0);
    let mut transfer = |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
        transfer_calls.set(transfer_calls.get() + 1);
        Ok(UploadedOriginal::Verified {
            token: "\"unused\"".into(),
        })
    };
    let outcome = claims
        .run(&mut state, &item, &mut trusted, &mut transfer)
        .unwrap();
    assert_eq!(
        outcome,
        ClaimOutcome::Reused {
            token: None,
            source: ReuseSource::TrustedIndex
        }
    );
    assert_eq!(transfer_calls.get(), 0);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].headers["if-match"], token);
    assert!(blob_puts(&log).is_empty());
    assert!(delete_claims(&log).is_empty());
    let claim = assert_claim_state(&fixture, &item, &ClaimState::Abandoned {});
    assert_eq!(claim.sequence, 2);
}
