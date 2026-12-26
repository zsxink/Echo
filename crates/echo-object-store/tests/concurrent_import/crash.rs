use crate::common::*;
use crate::fixture::{self, Device};
use crate::harness::{self, Fixture, TestClock, WALL_SKEW_A};
use echo_core::application::object_store::claims::{ClaimOutcome, ReuseSource, TransferState};
use echo_core::application::object_store::incremental::ImportStatus;
use echo_core::domain::object_store::claims::TransferKey;
use echo_core::domain::object_store::{Claim, ClaimState, Digest, Document};
use uuid::Uuid;

const SONG: Uuid = Uuid::from_u128(0x301);
const AUDIO: &[u8] = b"crash-recovery-original";

fn setup() -> (
    Fixture,
    Device,
    std::path::PathBuf,
    echo_core::application::object_store::identity::Evidence,
    Vec<echo_core::application::object_store::incremental::ImportItem>,
) {
    let fixture = Fixture::shared();
    let device = Device::new(&fixture.head, Uuid::new_v4());
    let file = device.add_song(SONG, "crash.flac", AUDIO);
    let evidence = fixture::evidence(&[(SONG, AUDIO)]);
    let items = vec![fixture::item(SONG)];
    (fixture, device, file, evidence, items)
}

#[test]
fn crash_after_final_key_keeps_attempt_and_resumes_without_resending_body() {
    let (fixture, device, file, evidence, items) = setup();
    let mut fail_completion = true;
    fixture.server.intercept(move |request| {
        if fail_completion
            && request.method == "PUT"
            && request.key.starts_with("claims/")
            && request.headers.contains_key("if-match")
        {
            fail_completion = false;
            harness::server::Action::Status(500)
        } else {
            harness::server::Action::Pass
        }
    });
    let clock = TestClock::new(WALL_SKEW_A);
    let mut state = TransferState::default();
    let mut files = Files::new(&fixture.writer, paths(&[(AUDIO, file)]));
    let result = run_import(
        &fixture, &device, &clock, &evidence, &items, &mut state, &mut files,
    );
    assert!(result.is_err());
    let resource = harness::resource(fixture.space, AUDIO);
    let raw = fixture
        .server
        .get(&harness::claim_key_of(&resource))
        .expect("held claim remains");
    let held = Claim::decode(&raw).unwrap();
    assert!(matches!(held.state, ClaimState::Held { .. }));
    let attempt_id = held.attempt_id;
    let log = fixture.server.requests();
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
    assert!(fixture::catalog_songs(&fixture).is_empty());
    assert!(fixture::local_records(&device)
        .iter()
        .any(|record| matches!(
            record,
            echo_core::domain::library::PortableRecord::Song(song) if song.song_uuid == SONG
        )));

    let device = device.restart();
    let clock = TestClock::new(WALL_SKEW_A);
    let mut state = TransferState::default();
    state.resume_attempt(
        TransferKey::new(fixture.library_id, fixture.space, Digest::of(AUDIO)),
        attempt_id,
    );
    let mut files = Files::new(
        &fixture.writer,
        paths(&[(AUDIO, device.media_path("crash.flac"))]),
    );
    let outcome = run_import(
        &fixture, &device, &clock, &evidence, &items, &mut state, &mut files,
    )
    .unwrap();
    assert_eq!(outcome.status, ImportStatus::Published);
    assert_eq!(outcome.mappings.get(&SONG), Some(&SONG));
    assert_eq!(outcome.batches, 1);
    assert_single_audio(&fixture, AUDIO, SONG);
    let completed = harness::assert_complete(&fixture, &resource, device.writer_id);
    assert_eq!(completed.sequence, 2);
    assert_eq!(completed.attempt_id, attempt_id);
    let log = fixture.server.requests();
    assert_eq!(harness::blob_puts(&log).len(), 1);
    assert_eq!(harness::blob_gets(&log).len(), 2);
    assert_eq!(blob_heads(&log).len(), 2);
    assert_eq!(claim_creates(&log).len(), 1);
    assert_eq!(claim_updates(&log).len(), 2);
    assert!(harness::delete_claims(&log).is_empty());
    assert_eq!(fixture::blob_keys(&fixture).len(), 1);
}

#[test]
fn crash_after_completion_record_reuses_record_and_publishes_after_restart() {
    let (fixture, device, file, evidence, items) = setup();
    let clock = TestClock::new(WALL_SKEW_A);
    let mut state = TransferState::default();
    let mut files = Files::new(&fixture.writer, paths(&[(AUDIO, file)]));
    let report = transfer_import(
        &fixture, &device, &clock, &evidence, &items, &mut state, &mut files,
    )
    .unwrap();
    assert_eq!(report.outcomes.len(), 1);
    assert!(matches!(
        report.outcomes[0].1,
        Ok(ClaimOutcome::Uploaded { .. })
    ));
    let resource = harness::resource(fixture.space, AUDIO);
    let completed = harness::assert_complete(&fixture, &resource, device.writer_id);
    assert_eq!(completed.sequence, 2);
    let log = fixture.server.requests();
    assert_eq!(harness::blob_puts(&log).len(), 1);
    assert_eq!(harness::blob_gets(&log).len(), 1);
    assert_eq!(claim_creates(&log).len(), 1);
    assert_eq!(claim_updates(&log).len(), 1);
    assert!(fixture::catalog_songs(&fixture).is_empty());

    let device = device.restart();
    let clock = TestClock::new(WALL_SKEW_A);
    let mut state = TransferState::default();
    let mut files = Files::new(
        &fixture.writer,
        paths(&[(AUDIO, device.media_path("crash.flac"))]),
    );
    let report = transfer_import(
        &fixture, &device, &clock, &evidence, &items, &mut state, &mut files,
    )
    .unwrap();
    assert_eq!(report.outcomes.len(), 1);
    match &report.outcomes[0].1 {
        Ok(ClaimOutcome::Reused {
            token: Some(_),
            source: ReuseSource::CompletionRecord,
        }) => {}
        other => panic!("expected completion record reuse, got {other:?}"),
    }
    let outcome = publish_import(&fixture, &device, &clock, &evidence, &items).unwrap();
    assert_eq!(outcome.status, ImportStatus::Published);
    assert_eq!(outcome.mappings.get(&SONG), Some(&SONG));
    assert_eq!(outcome.batches, 1);
    assert_single_audio(&fixture, AUDIO, SONG);
    let completed_again = harness::assert_complete(&fixture, &resource, device.writer_id);
    assert_eq!(completed_again, completed);
    let log = fixture.server.requests();
    assert_eq!(harness::blob_puts(&log).len(), 1);
    assert_eq!(harness::blob_gets(&log).len(), 1);
    assert_eq!(blob_heads(&log).len(), 3);
    assert_eq!(claim_creates(&log).len(), 1);
    assert_eq!(claim_updates(&log).len(), 1);
    assert!(harness::delete_claims(&log).is_empty());
    assert_eq!(fixture::blob_keys(&fixture).len(), 1);
}
