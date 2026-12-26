use crate::common::*;
use crate::fixture::{self, Device};
use crate::harness::{
    self, BarrierClaims, BarrierOp, Fixture, TestClock, WALL_SKEW_A, WALL_SKEW_B,
};
use echo_core::application::object_store::claims::{ClaimOutcome, TransferState, UploadClaims};
use echo_core::application::object_store::identity::Evidence;
use echo_core::application::object_store::incremental::{
    Import, ImportError, ImportItem, TransferReport,
};
use echo_core::application::object_store::publication::Publisher;
use echo_core::domain::object_store::{ClaimState, Digest, Document};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Barrier};
use uuid::Uuid;

const SONG_A_X: Uuid = Uuid::from_u128(0x201);
const SONG_A_Y: Uuid = Uuid::from_u128(0x202);
const SONG_B_X: Uuid = Uuid::from_u128(0x203);
const SONG_B_Y: Uuid = Uuid::from_u128(0x204);
const AUDIO_X: &[u8] = b"reverse-x-original";
const AUDIO_Y: &[u8] = b"reverse-y-original";

fn run_transfer(
    fixture: &Fixture,
    device: &Device,
    clock: &TestClock,
    barrier: Arc<Barrier>,
    evidence: &Evidence,
    items: &[ImportItem],
    paths: BTreeMap<Digest, PathBuf>,
) -> (Result<TransferReport, ImportError>, usize) {
    let client = fixture.writer.clone();
    let claims = BarrierClaims::new(&client, barrier, BarrierOp::Create);
    let upload = UploadClaims::new(
        &client,
        &claims,
        clock,
        fixture.library_id,
        device.writer_id,
    );
    let publisher = Publisher {
        store: &client,
        writer_id: device.writer_id,
        installation: device.installation,
    };
    let import = Import {
        journal: device.journal(),
        store: &client,
        claims: &claims,
        upload: &upload,
        publisher: &publisher,
        writer_may_delete_claims: fixture.capabilities.writer_may_delete_claims,
    };
    let mut state = TransferState::default();
    let mut files = Files::new(&client, paths);
    let result = import.transfer(&mut state, evidence, items, &mut files);
    let calls = files.calls;
    (result, calls)
}

#[test]
#[allow(clippy::too_many_lines)] // One simultaneous reverse-order race with request-level assertions.
fn reverse_batches_release_each_original_before_the_next_digest() {
    let fixture = Fixture::shared();
    let device_a = Device::new(&fixture.head, Uuid::new_v4());
    let device_b = Device::new(&fixture.head, Uuid::new_v4());
    let paths_a = paths(&[
        (AUDIO_X, device_a.add_song(SONG_A_X, "x.flac", AUDIO_X)),
        (AUDIO_Y, device_a.add_song(SONG_A_Y, "y.flac", AUDIO_Y)),
    ]);
    let paths_b = paths(&[
        (AUDIO_X, device_b.add_song(SONG_B_X, "x.flac", AUDIO_X)),
        (AUDIO_Y, device_b.add_song(SONG_B_Y, "y.flac", AUDIO_Y)),
    ]);
    let evidence_a = fixture::evidence(&[(SONG_A_X, AUDIO_X), (SONG_A_Y, AUDIO_Y)]);
    let evidence_b = fixture::evidence(&[(SONG_B_X, AUDIO_X), (SONG_B_Y, AUDIO_Y)]);
    let items_a = vec![fixture::item(SONG_A_X), fixture::item(SONG_A_Y)];
    let items_b = vec![fixture::item(SONG_B_Y), fixture::item(SONG_B_X)];
    let barrier = Arc::new(Barrier::new(2));
    let ((result_a, calls_a), (result_b, calls_b)) = std::thread::scope(|scope| {
        let fixture_ref = &fixture;
        let barrier_b = barrier.clone();
        let clock_b = TestClock::new(WALL_SKEW_B);
        let device_b_ref = &device_b;
        let evidence_b_ref = &evidence_b;
        let items_b_ref = &items_b;
        let second = scope.spawn(move || {
            run_transfer(
                fixture_ref,
                device_b_ref,
                &clock_b,
                barrier_b,
                evidence_b_ref,
                items_b_ref,
                paths_b,
            )
        });
        let clock_a = TestClock::new(WALL_SKEW_A);
        let first = run_transfer(
            &fixture,
            &device_a,
            &clock_a,
            barrier,
            &evidence_a,
            &items_a,
            paths_a,
        );
        (first, second.join().unwrap())
    });
    let report_a = result_a.unwrap();
    let report_b = result_b.unwrap();
    assert_eq!(report_a.outcomes.len(), 2);
    assert_eq!(report_b.outcomes.len(), 2);
    let outcomes: Vec<_> = report_a
        .outcomes
        .iter()
        .chain(report_b.outcomes.iter())
        .collect();
    assert_eq!(
        outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, Ok(ClaimOutcome::Uploaded { .. })))
            .count(),
        2
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, Ok(ClaimOutcome::Waiting { .. })))
            .count(),
        2
    );
    assert_eq!(calls_a + calls_b, 2);
    let log = fixture.server.requests();
    assert_eq!(harness::blob_puts(&log).len(), 2);
    for (bytes, digest) in [
        (AUDIO_X, Digest::of(AUDIO_X)),
        (AUDIO_Y, Digest::of(AUDIO_Y)),
    ] {
        let resource = harness::resource(fixture.space, bytes);
        assert_eq!(
            fixture
                .server
                .get(&harness::blob_key_of(&resource))
                .unwrap(),
            bytes
        );
        assert_eq!(
            harness::blob_puts(&log)
                .iter()
                .filter(|request| request.key == harness::blob_key_of(&resource))
                .count(),
            1
        );
        let raw = fixture
            .server
            .get(&harness::claim_key_of(&resource))
            .unwrap_or_else(|| panic!("missing completion record for {digest:?}"));
        let claim = echo_core::domain::object_store::Claim::decode(&raw).unwrap();
        assert!(matches!(claim.state, ClaimState::Complete { .. }));
        harness::assert_complete(&fixture, &resource, claim.writer_id);
    }
    assert!(fixture::catalog_songs(&fixture).is_empty());

    let published_a = publish_import(
        &fixture,
        &device_a,
        &TestClock::new(WALL_SKEW_A),
        &evidence_a,
        &items_a,
    )
    .unwrap();
    assert_eq!(
        published_a.status,
        echo_core::application::object_store::incremental::ImportStatus::Published
    );
    assert_eq!(published_a.mappings.get(&SONG_A_X), Some(&SONG_A_X));
    assert_eq!(published_a.mappings.get(&SONG_A_Y), Some(&SONG_A_Y));

    let published_b = publish_import(
        &fixture,
        &device_b,
        &TestClock::new(WALL_SKEW_B),
        &evidence_b,
        &items_b,
    )
    .unwrap();
    assert_eq!(
        published_b.status,
        echo_core::application::object_store::incremental::ImportStatus::Published
    );
    assert_eq!(published_b.mappings.get(&SONG_B_X), Some(&SONG_A_X));
    assert_eq!(published_b.mappings.get(&SONG_B_Y), Some(&SONG_A_Y));
    let mut shared_songs = vec![SONG_A_X, SONG_A_Y];
    shared_songs.sort_unstable();
    assert_eq!(fixture::catalog_songs(&fixture), shared_songs);
    assert_eq!(fixture::catalog_resources(&fixture).len(), 2);
    assert_eq!(fixture::blob_keys(&fixture).len(), 2);
    let log = fixture.server.requests();
    assert_eq!(harness::blob_puts(&log).len(), 2);
    assert_eq!(harness::blob_gets(&log).len(), 2);
}
