//! Contention: simultaneous takeover/create, failed takeover waiting, local
//! observation reset and stale cancellation.
use super::harness::*;
use echo_core::application::object_store::claims::{
    ClaimError, ClaimOutcome, ClaimPolicy, TransferState, UploadClaims,
};
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, ClaimStore, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::claims::{renew_claim, successor_attempt, TransferKey};
use echo_core::domain::object_store::{ClaimState, Resource};
use echo_object_store::{FileTransfer, S3Client};
use std::cell::Cell;
use std::path::Path;
use std::sync::{Arc, Barrier};
use uuid::Uuid;

#[allow(clippy::too_many_arguments)]
fn run_device(
    client: &S3Client,
    clock: &TestClock,
    state: &mut TransferState,
    item: &Resource,
    library_id: Uuid,
    writer_id: Uuid,
    path: &Path,
    claim_policy: ClaimPolicy,
    barrier: Arc<Barrier>,
    op: BarrierOp,
) -> (Uuid, ClaimOutcome, usize) {
    let store = BarrierClaims::new(client, barrier, op);
    let claims =
        UploadClaims::new(client, &store, clock, library_id, writer_id).with_policy(claim_policy);
    let mut control = Control::default();
    let calls = Cell::new(0);
    let mut transfer =
        |item: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
            calls.set(calls.get() + 1);
            FileTransfer::new(client, path, &mut control).transfer(item, guard)
        };
    let outcome = claims
        .run(state, item, &mut |_| false, &mut transfer)
        .unwrap();
    (writer_id, outcome, calls.get())
}

#[test]
#[allow(clippy::too_many_lines)] // One simultaneous takeover race with request-level assertions.
fn simultaneous_takeover_allows_at_most_one_winner() {
    let fixture = Fixture::shared();
    let bytes = b"takeover-race";
    let item = resource(fixture.space, bytes);
    let file = write_file(bytes);
    let holder = Uuid::new_v4();
    let held = claim_for(&fixture, &item, holder, Uuid::new_v4(), 10);
    let old_token = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let claim_policy = policy(10, 3, 2, 1);
    let clock_a = TestClock::new(WALL_SKEW_A);
    let clock_b = TestClock::new(WALL_SKEW_B);
    let writer_a = Uuid::new_v4();
    let writer_b = Uuid::new_v4();
    let mut state_a = TransferState::default();
    let mut state_b = TransferState::default();
    for (clock, writer, state) in [
        (&clock_a, writer_a, &mut state_a),
        (&clock_b, writer_b, &mut state_b),
    ] {
        let claims = fixture.claims_with_policy(clock, writer, claim_policy);
        let mut no_transfer =
            |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                panic!("waiting device must not transfer")
            };
        let waiting = claims
            .run(state, &item, &mut |_| false, &mut no_transfer)
            .unwrap();
        assert!(matches!(waiting, ClaimOutcome::Waiting { .. }));
    }
    clock_a.advance_secs(13);
    clock_b.advance_secs(13);
    fixture.server.reset_log();
    let barrier = Arc::new(Barrier::new(2));
    let library_id = fixture.library_id;
    let client = &fixture.writer;
    let path = file.path();
    let results = std::thread::scope(|scope| {
        let item_a = item.clone();
        let item_b = item.clone();
        let clock_a = clock_a.clone();
        let clock_b = clock_b.clone();
        let barrier_a = barrier.clone();
        let barrier_b = barrier.clone();
        let first = scope.spawn(move || {
            run_device(
                client,
                &clock_a,
                &mut state_a,
                &item_a,
                library_id,
                writer_a,
                path,
                claim_policy,
                barrier_a,
                BarrierOp::Replace,
            )
        });
        let second = scope.spawn(move || {
            run_device(
                client,
                &clock_b,
                &mut state_b,
                &item_b,
                library_id,
                writer_b,
                path,
                claim_policy,
                barrier_b,
                BarrierOp::Replace,
            )
        });
        [first.join().unwrap(), second.join().unwrap()]
    });
    let uploaded: Vec<_> = results
        .iter()
        .filter(|(_, outcome, _)| matches!(outcome, ClaimOutcome::Uploaded { .. }))
        .collect();
    let waiting: Vec<_> = results
        .iter()
        .filter(|(_, outcome, _)| matches!(outcome, ClaimOutcome::Waiting { .. }))
        .collect();
    assert_eq!(uploaded.len(), 1);
    assert_eq!(waiting.len(), 1);
    let winner = uploaded[0].0;
    assert_eq!(uploaded[0].2, 1);
    assert_eq!(waiting[0].2, 0);
    assert_eq!(results.iter().map(|(_, _, calls)| calls).sum::<usize>(), 1);
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let claim = assert_complete(&fixture, &item, winner);
    assert_eq!(claim.sequence, 3);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 3);
    assert_eq!(
        puts.iter()
            .filter(|r| r.headers.get("if-match").is_some_and(|v| v == &old_token))
            .count(),
        2
    );
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item) && r.query.is_empty())
            .count(),
        1
    );
    assert!(delete_claims(&log).is_empty());
    assert_eq!(clock_a.wall_calls(), 0);
    assert_eq!(clock_b.wall_calls(), 0);
}

#[test]
fn simultaneous_create_race_uploads_once() {
    let fixture = Fixture::shared();
    let bytes = b"create-race";
    let item = resource(fixture.space, bytes);
    let file = write_file(bytes);
    let claim_policy = policy(10, 3, 2, 1);
    let clock_a = TestClock::new(WALL_SKEW_A);
    let clock_b = TestClock::new(WALL_SKEW_B);
    let writer_a = Uuid::new_v4();
    let writer_b = Uuid::new_v4();
    let mut state_a = TransferState::default();
    let mut state_b = TransferState::default();
    let barrier = Arc::new(Barrier::new(2));
    let library_id = fixture.library_id;
    let client = &fixture.writer;
    let path = file.path();
    let results = std::thread::scope(|scope| {
        let item_a = item.clone();
        let item_b = item.clone();
        let clock_a = clock_a.clone();
        let clock_b = clock_b.clone();
        let barrier_a = barrier.clone();
        let barrier_b = barrier.clone();
        let first = scope.spawn(move || {
            run_device(
                client,
                &clock_a,
                &mut state_a,
                &item_a,
                library_id,
                writer_a,
                path,
                claim_policy,
                barrier_a,
                BarrierOp::Create,
            )
        });
        let second = scope.spawn(move || {
            run_device(
                client,
                &clock_b,
                &mut state_b,
                &item_b,
                library_id,
                writer_b,
                path,
                claim_policy,
                barrier_b,
                BarrierOp::Create,
            )
        });
        [first.join().unwrap(), second.join().unwrap()]
    });
    let uploaded: Vec<_> = results
        .iter()
        .filter(|(_, outcome, _)| matches!(outcome, ClaimOutcome::Uploaded { .. }))
        .collect();
    assert_eq!(uploaded.len(), 1);
    let winner = uploaded[0].0;
    for (id, outcome, calls) in &results {
        if *id != winner {
            assert_eq!(*calls, 0);
            assert!(matches!(
                outcome,
                ClaimOutcome::Waiting { .. } | ClaimOutcome::Reused { .. }
            ));
        }
    }
    assert_eq!(results.iter().map(|(_, _, calls)| calls).sum::<usize>(), 1);
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let claim = assert_complete(&fixture, &item, winner);
    assert_eq!(claim.sequence, 2);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(
        puts.iter()
            .filter(|r| r.headers.get("if-none-match").is_some_and(|v| v == "*"))
            .count(),
        2
    );
    assert_eq!(puts.len(), 3);
    assert_eq!(
        log.iter()
            .filter(|r| r.method == "PUT" && r.key == blob_key_of(&item) && r.query.is_empty())
            .count(),
        1
    );
    assert!(delete_claims(&log).is_empty());
    assert_eq!(clock_a.wall_calls(), 0);
    assert_eq!(clock_b.wall_calls(), 0);
}

#[test]
fn failed_takeover_keeps_waiting_and_does_not_retry_immediately() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"failed-takeover";
    let (file, item) = original(fixture.space, bytes);
    let holder = Uuid::new_v4();
    let held = claim_for(&fixture, &item, holder, Uuid::new_v4(), 5);
    let old_token = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let mut attempts = 0;
    fixture.server.intercept(move |request| {
        if request.method == "PUT" && request.key.starts_with("claims/") {
            attempts += 1;
            if attempts == 1 {
                return server::Action::Status(412);
            }
        }
        server::Action::Pass
    });
    let device = Uuid::new_v4();
    let claim_policy = policy(5, 1, 2, 1);
    let mut state = TransferState::default();
    let claims = fixture.claims_with_policy(&clock, device, claim_policy);
    let mut control = Control::default();
    let mut transfer =
        |item: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
            FileTransfer::new(&fixture.writer, file.path(), &mut control).transfer(item, guard)
        };
    let first = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(first, ClaimOutcome::Waiting { .. }));
    clock.advance_secs(8);
    let failed = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert_eq!(
        failed,
        ClaimOutcome::Waiting {
            retry_after: Some(std::time::Duration::from_secs(1))
        }
    );
    assert_eq!(
        assert_claim_state(&fixture, &item, &ClaimState::Held { ttl_seconds: 5 }).writer_id,
        holder
    );
    assert!(fixture.server.get(&blob_key_of(&item)).is_none());
    let failure_log = fixture.server.requests();
    let after_failure = put_claims(&failure_log);
    assert_eq!(after_failure.len(), 1);
    assert_eq!(after_failure[0].headers["if-match"], old_token);
    let immediate = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(immediate, ClaimOutcome::Waiting { .. }));
    assert_eq!(put_claims(&fixture.server.requests()).len(), 1);
    clock.advance_secs(8);
    let recovered = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(recovered, ClaimOutcome::Uploaded { .. }));
    let claim = assert_complete(&fixture, &item, device);
    assert_eq!(claim.sequence, 3);
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    assert_eq!(put_claims(&fixture.server.requests()).len(), 3);
}

#[test]
fn token_change_resets_observation_window() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"token-change";
    let (file, item) = original(fixture.space, bytes);
    let holder = Uuid::new_v4();
    let holder_attempt = Uuid::new_v4();
    let held = claim_for(&fixture, &item, holder, holder_attempt, 5);
    let token1 = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let device = Uuid::new_v4();
    let claim_policy = policy(5, 1, 2, 1);
    let mut state = TransferState::default();
    let claims = fixture.claims_with_policy(&clock, device, claim_policy);
    let mut control = Control::default();
    let mut transfer =
        |item: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
            FileTransfer::new(&fixture.writer, file.path(), &mut control).transfer(item, guard)
        };
    let first = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(first, ClaimOutcome::Waiting { .. }));
    clock.advance_secs(8);
    let renewed = renew_claim(&held, 5).unwrap();
    let token2 = fixture
        .writer
        .replace_claim(item.resource_space_id, item.digest, &token1, &renewed)
        .unwrap();
    fixture.server.reset_log();
    let after_renewal = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(after_renewal, ClaimOutcome::Waiting { .. }));
    assert!(put_claims(&fixture.server.requests()).is_empty());
    clock.advance_secs(7);
    let exact = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(exact, ClaimOutcome::Waiting { .. }));
    assert!(put_claims(&fixture.server.requests()).is_empty());
    clock.advance_secs(1);
    let takeover = claims
        .run(&mut state, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(takeover, ClaimOutcome::Uploaded { .. }));
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].headers["if-match"], token2);
    assert_ne!(puts[1].headers["if-match"], token2);
    let claim = assert_complete(&fixture, &item, device);
    assert_eq!(claim.sequence, 4);
    assert_eq!(clock.wall_calls(), 0);
}

#[test]
fn process_restart_resets_observation_window() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_B);
    let bytes = b"restart-window";
    let (file, item) = original(fixture.space, bytes);
    let held = claim_for(&fixture, &item, Uuid::new_v4(), Uuid::new_v4(), 5);
    fixture.seed_claim(&held);
    fixture.server.reset_log();
    let device = Uuid::new_v4();
    let claim_policy = policy(5, 1, 2, 1);
    let mut first_state = TransferState::default();
    let mut control = Control::default();
    {
        let claims = fixture.claims_with_policy(&clock, device, claim_policy);
        let mut transfer =
            |item: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
                FileTransfer::new(&fixture.writer, file.path(), &mut control).transfer(item, guard)
            };
        let waiting = claims
            .run(&mut first_state, &item, &mut |_| false, &mut transfer)
            .unwrap();
        assert!(matches!(waiting, ClaimOutcome::Waiting { .. }));
    }
    clock.advance_secs(8);
    fixture.server.reset_log();
    let mut restarted = TransferState::default();
    let claims = fixture.claims_with_policy(&clock, device, claim_policy);
    let mut transfer =
        |item: &Resource, guard: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
            FileTransfer::new(&fixture.writer, file.path(), &mut control).transfer(item, guard)
        };
    let waiting = claims
        .run(&mut restarted, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(waiting, ClaimOutcome::Waiting { .. }));
    assert!(put_claims(&fixture.server.requests()).is_empty());
    clock.advance_secs(8);
    let takeover = claims
        .run(&mut restarted, &item, &mut |_| false, &mut transfer)
        .unwrap();
    assert!(matches!(takeover, ClaimOutcome::Uploaded { .. }));
    let claim = assert_complete(&fixture, &item, device);
    assert_eq!(claim.sequence, 3);
    assert_eq!(clock.wall_calls(), 0);
}

#[test]
fn stale_cancel_never_clears_another_writers_takeover() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"stale-cancel";
    let item = resource(fixture.space, bytes);
    let writer_a = fixture.writer_id;
    let attempt_a = Uuid::new_v4();
    let held = claim_for(&fixture, &item, writer_a, attempt_a, 30);
    let token_a = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let writer_b = Uuid::new_v4();
    let attempt_b = Uuid::new_v4();
    let b_claim = successor_attempt(&held, writer_b, attempt_b, 30).unwrap();
    let writer = fixture.writer.clone();
    let space = item.resource_space_id;
    let digest = item.digest;
    let expected = token_a.clone();
    let mut state = TransferState::default();
    let key = TransferKey::new(fixture.library_id, space, digest);
    state.resume_attempt(key, attempt_a);
    let claims = fixture.claims(&clock, writer_a);
    let mut transfer =
        move |_: &Resource, _: &mut dyn ClaimGuard| -> StoreResult<UploadedOriginal> {
            writer
                .replace_claim(space, digest, &expected, &b_claim)
                .unwrap();
            Err(StoreError::Cancelled)
        };
    let outcome = claims.run(&mut state, &item, &mut |_| false, &mut transfer);
    assert_eq!(outcome, Err(ClaimError::Store(StoreError::Cancelled)));
    let final_claim = assert_claim_state(&fixture, &item, &ClaimState::Held { ttl_seconds: 30 });
    assert_eq!(final_claim.writer_id, writer_b);
    assert_eq!(final_claim.attempt_id, attempt_b);
    assert_eq!(final_claim.sequence, 2);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 2);
    assert!(puts.iter().all(|r| r.headers["if-match"] == token_a));
    assert!(delete_claims(&log).is_empty());
}
