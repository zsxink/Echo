//! Renewal during long transfers: latest claim `ETag`, new sequence and lost
//! renewal response adoption.
use super::harness::*;
use echo_core::application::object_store::claims::{ClaimOutcome, TransferState, UploadClaims};
use echo_core::domain::object_store::claims::TransferKey;
use echo_core::domain::object_store::ClaimState;
use echo_object_store::UploadPolicy;
use std::time::Duration;
use uuid::Uuid;

#[test]
fn multipart_transfer_renews_between_parts_with_latest_etag_and_new_sequence() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = vec![3_u8; PART + 1024];
    let item = resource(fixture.space, &bytes);
    let file = write_file(&bytes);
    let attempt = Uuid::new_v4();
    let held = claim_for(&fixture, &item, fixture.writer_id, attempt, 30);
    let token0 = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let recording = RecordingClaims::new(&fixture.writer);
    let claim_policy = policy(30, 2, 2, 1);
    let claims = UploadClaims::new(
        &fixture.writer,
        &recording,
        &clock,
        fixture.library_id,
        fixture.writer_id,
    )
    .with_policy(claim_policy);
    let mut state = TransferState::default();
    let key = TransferKey::new(fixture.library_id, item.resource_space_id, item.digest);
    state.resume_attempt(key, attempt);
    let mut control = Control::tick_on_part(&clock, Duration::from_secs(2));
    let outcome = {
        let mut transfer = transfer_with(&fixture.writer, file.path(), MULTI, &mut control);
        claims
            .run(&mut state, &item, &mut |_| false, &mut transfer)
            .unwrap()
    };
    assert!(matches!(outcome, ClaimOutcome::Uploaded { .. }));
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let claim = assert_complete(&fixture, &item, fixture.writer_id);
    assert_eq!(claim.sequence, 3);
    let replaced = recording.replaced.lock().unwrap();
    assert_eq!(replaced.len(), 2);
    assert_eq!(replaced[0].0, token0);
    assert_eq!(replaced[0].1.sequence, 2);
    assert_eq!(replaced[0].1.state, ClaimState::Held { ttl_seconds: 30 });
    assert_ne!(replaced[1].0, token0);
    assert_eq!(replaced[1].1.sequence, 3);
    assert!(matches!(replaced[1].1.state, ClaimState::Complete { .. }));
    drop(replaced);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].headers["if-match"], token0);
    assert_ne!(puts[1].headers["if-match"], token0);
    let part1 = log
        .iter()
        .position(|r| r.method == "PUT" && r.query.get("partNumber").is_some_and(|n| n == "1"))
        .unwrap();
    let renewal = log
        .iter()
        .position(|r| r.method == "PUT" && r.key.starts_with("claims/"))
        .unwrap();
    let part2 = log
        .iter()
        .position(|r| r.method == "PUT" && r.query.get("partNumber").is_some_and(|n| n == "2"))
        .unwrap();
    let completion = log
        .iter()
        .enumerate()
        .filter(|(_, r)| r.method == "PUT" && r.key.starts_with("claims/"))
        .map(|(index, _)| index)
        .nth(1)
        .unwrap();
    assert!(part1 < renewal && renewal < part2 && part2 < completion);
    assert!(!log.iter().any(|r| r.method == "PUT"
        && r.key.starts_with("claims/")
        && r.headers.get("if-none-match").is_some_and(|v| v == "*")));
    assert!(delete_claims(&log).is_empty());
    assert!(control.saved.is_none());
    assert_eq!(clock.wall_calls(), 0);
}

#[test]
fn lost_renewal_response_is_adopted_from_readback() {
    let fixture = Fixture::shared();
    let clock = TestClock::new(WALL_SKEW_A);
    let bytes = b"lost-renewal";
    let (file, item) = original(fixture.space, bytes);
    let attempt = Uuid::new_v4();
    let held = claim_for(&fixture, &item, fixture.writer_id, attempt, 30);
    let token0 = fixture.seed_claim(&held);
    fixture.server.reset_log();
    let mut attempts = 0;
    fixture.server.intercept(move |request| {
        if request.method == "PUT" && request.key.starts_with("claims/") {
            attempts += 1;
            if attempts == 1 {
                return server::Action::LoseResponse;
            }
        }
        server::Action::Pass
    });
    let recording = RecordingClaims::new(&fixture.writer);
    let claim_policy = policy(30, 2, 2, 1);
    let claims = UploadClaims::new(
        &fixture.writer,
        &recording,
        &clock,
        fixture.library_id,
        fixture.writer_id,
    )
    .with_policy(claim_policy);
    let mut state = TransferState::default();
    let key = TransferKey::new(fixture.library_id, item.resource_space_id, item.digest);
    state.resume_attempt(key, attempt);
    let mut control = Control::ticking(&clock, Duration::from_secs(2));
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
    assert_eq!(fixture.server.get(&blob_key_of(&item)).unwrap(), bytes);
    let claim = assert_complete(&fixture, &item, fixture.writer_id);
    assert_eq!(claim.sequence, 3);
    let replaced = recording.replaced.lock().unwrap();
    assert_eq!(replaced.len(), 2);
    assert_eq!(replaced[0].0, token0);
    assert_eq!(replaced[0].1.sequence, 2);
    assert_ne!(replaced[1].0, token0);
    assert_eq!(replaced[1].1.sequence, 3);
    let log = fixture.server.requests();
    let puts = put_claims(&log);
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].headers["if-match"], token0);
    assert_ne!(puts[1].headers["if-match"], token0);
    let renewal = log
        .iter()
        .position(|r| r.method == "PUT" && r.key.starts_with("claims/"))
        .unwrap();
    let blob_put = log
        .iter()
        .position(|r| r.method == "PUT" && r.key == blob_key_of(&item))
        .unwrap();
    let completion = log
        .iter()
        .enumerate()
        .filter(|(_, r)| r.method == "PUT" && r.key.starts_with("claims/"))
        .map(|(index, _)| index)
        .nth(1)
        .unwrap();
    assert!(renewal < blob_put && blob_put < completion);
    assert!(log.iter().enumerate().any(|(index, r)| {
        renewal < index && index < blob_put && r.method == "GET" && r.key == claim_key_of(&item)
    }));
    assert!(delete_claims(&log).is_empty());
    assert_eq!(clock.wall_calls(), 0);
}
