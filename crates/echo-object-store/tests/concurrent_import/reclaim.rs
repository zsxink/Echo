use crate::common::*;
use crate::fixture::{self, Device};
use crate::harness::{self, Fixture, TestClock, WALL_SKEW_A};
use echo_core::application::object_store::claims::{ReclaimOutcome, ReclaimReason, TransferState};
use echo_core::application::object_store::incremental::ImportStatus;
use echo_core::domain::object_store::{Digest, Document};
use uuid::Uuid;

const SONG: Uuid = Uuid::from_u128(0x601);
const AUDIO: &[u8] = b"reclaim-original";

fn run(
    fixture: &Fixture,
) -> (
    Device,
    echo_core::application::object_store::incremental::ImportOutcome,
) {
    let device = Device::new(&fixture.head, Uuid::new_v4());
    let file = device.add_song(SONG, "reclaim.flac", AUDIO);
    let evidence = fixture::evidence(&[(SONG, AUDIO)]);
    let items = vec![fixture::item(SONG)];
    let clock = TestClock::new(WALL_SKEW_A);
    let mut state = TransferState::default();
    let mut files = Files::new(&fixture.writer, paths(&[(AUDIO, file)]));
    let outcome = run_import(
        fixture, &device, &clock, &evidence, &items, &mut state, &mut files,
    )
    .unwrap();
    assert_eq!(outcome.status, ImportStatus::Published);
    assert_eq!(outcome.mappings.get(&SONG), Some(&SONG));
    assert_single_audio(fixture, AUDIO, SONG);
    (device, outcome)
}

#[test]
fn reclaim_conditionally_deletes_completed_claim_when_endpoint_allows() {
    let fixture = Fixture::shared_with_claim_delete();
    let (_device, outcome) = run(&fixture);
    assert_eq!(
        outcome.reclaim,
        vec![(Digest::of(AUDIO), ReclaimOutcome::Removed)]
    );
    let resource = harness::resource(fixture.space, AUDIO);
    let claim_key = harness::claim_key_of(&resource);
    assert_eq!(fixture.server.get(&claim_key), None);
    let log = fixture.server.requests();
    let deletes = harness::delete_claims(&log);
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0].key, claim_key);
    let token = deletes[0]
        .headers
        .get("if-match")
        .expect("conditional delete");
    assert!(token.starts_with('"') && token.ends_with('"'));
    assert_eq!(harness::blob_puts(&log).len(), 1);
    assert_eq!(claim_creates(&log).len(), 1);
    assert_eq!(claim_updates(&log).len(), 1);
    assert_eq!(
        fixture
            .server
            .get(&harness::blob_key_of(&resource))
            .unwrap(),
        AUDIO
    );
    assert_eq!(fixture::blob_keys(&fixture).len(), 1);
    assert!(fixture::claim_keys(&fixture).is_empty());
}

#[test]
fn reclaim_retains_completed_claim_without_endpoint_permission() {
    let fixture = Fixture::shared();
    let (device, outcome) = run(&fixture);
    assert_eq!(
        outcome.reclaim,
        vec![(
            Digest::of(AUDIO),
            ReclaimOutcome::Retained(ReclaimReason::Permission)
        )]
    );
    let resource = harness::resource(fixture.space, AUDIO);
    let log = fixture.server.requests();
    assert!(harness::delete_claims(&log).is_empty());
    assert_eq!(fixture::claim_keys(&fixture).len(), 1);
    let completed = harness::assert_complete(&fixture, &resource, device.writer_id);
    assert_eq!(completed.sequence, 2);
    let raw = fixture
        .server
        .get(&harness::claim_key_of(&resource))
        .unwrap();
    assert!(echo_core::domain::object_store::Claim::decode(&raw).is_ok());
    assert_eq!(fixture::blob_keys(&fixture).len(), 1);
}

#[test]
fn reclaim_retains_completed_claim_when_delete_is_denied() {
    let fixture = Fixture::shared_with_claim_delete();
    fixture.server.intercept(|request| {
        if request.method == "DELETE" && request.key.starts_with("claims/") {
            harness::server::Action::Status(403)
        } else {
            harness::server::Action::Pass
        }
    });
    let (device, outcome) = run(&fixture);
    assert_eq!(
        outcome.reclaim,
        vec![(
            Digest::of(AUDIO),
            ReclaimOutcome::Retained(ReclaimReason::Permission)
        )]
    );
    let resource = harness::resource(fixture.space, AUDIO);
    let log = fixture.server.requests();
    let deletes = harness::delete_claims(&log);
    assert_eq!(deletes.len(), 1);
    assert_eq!(deletes[0].key, harness::claim_key_of(&resource));
    assert_eq!(fixture::claim_keys(&fixture).len(), 1);
    let completed = harness::assert_complete(&fixture, &resource, device.writer_id);
    assert_eq!(completed.sequence, 2);
    assert_eq!(fixture::blob_keys(&fixture).len(), 1);
}
