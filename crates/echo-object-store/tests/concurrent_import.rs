//! Task 4.6 / T11: original completion, identity recheck before publication
//! and the exact frozen batch are ordered through the real local directory and
//! signed loopback S3 server.
#[path = "support/concurrent_fixture.rs"]
mod fixture;
#[path = "upload_claims/harness.rs"]
mod harness;

#[path = "concurrent_import/common.rs"]
mod common;
#[path = "concurrent_import/crash.rs"]
mod crash;
#[path = "concurrent_import/races.rs"]
mod races;
#[path = "concurrent_import/reclaim.rs"]
mod reclaim;
#[path = "concurrent_import/reverse.rs"]
mod reverse;

use echo_core::application::object_store::claims::TransferState;
use echo_core::application::object_store::incremental::ImportStatus;
use fixture::*;
use harness::{Fixture, TestClock, WALL_SKEW_A, WALL_SKEW_B};
use uuid::Uuid;

const SONG_A: Uuid = Uuid::from_u128(0x101);
const SONG_B: Uuid = Uuid::from_u128(0x102);
const AUDIO_X: &[u8] = b"same-original-x";

#[test]
#[allow(clippy::too_many_lines)] // One end-to-end two-device import with request-level assertions.
fn two_devices_import_same_song_upload_once_and_share_identity() {
    let fixture = Fixture::shared();
    let device_a = Device::new(&fixture.head, Uuid::new_v4());
    let device_b = Device::new(&fixture.head, Uuid::new_v4());
    let file_a = device_a.add_song(SONG_A, "x.flac", AUDIO_X);
    let file_b = device_b.add_song(SONG_B, "x.flac", AUDIO_X);
    let evidence_a = evidence(&[(SONG_A, AUDIO_X)]);
    let evidence_b = evidence(&[(SONG_B, AUDIO_X)]);
    let clock_a = TestClock::new(WALL_SKEW_A);
    let clock_b = TestClock::new(WALL_SKEW_B);
    let upload_a = fixture.claims(&clock_a, device_a.writer_id);
    let upload_b = fixture.claims(&clock_b, device_b.writer_id);
    let publisher_a = device_a.publisher(&fixture.writer);
    let publisher_b = device_b.publisher(&fixture.writer);
    let import_a = import(
        &device_a,
        &fixture,
        &fixture.writer,
        &upload_a,
        &publisher_a,
    );
    let import_b = import(
        &device_b,
        &fixture,
        &fixture.writer,
        &upload_b,
        &publisher_b,
    );
    let mut state_a = TransferState::default();
    let mut state_b = TransferState::default();
    let mut control_a = harness::Control::default();
    let mut control_b = harness::Control::default();
    let outcome_a = {
        let mut transfer = harness::transfer_with(
            &fixture.writer,
            &file_a,
            echo_object_store::UploadPolicy::default(),
            &mut control_a,
        );
        import_a
            .run(
                &mut state_a,
                &evidence_a,
                &[item(SONG_A)],
                &mut transfer,
                device_a.device_id(),
            )
            .unwrap()
    };
    assert_eq!(outcome_a.status, ImportStatus::Published);
    assert_eq!(outcome_a.mappings.get(&SONG_A), Some(&SONG_A));
    assert_eq!(outcome_a.batches, 1);
    let log_after_a = fixture.server.requests();
    assert_eq!(harness::blob_puts(&log_after_a).len(), 1);
    assert_eq!(
        harness::blob_puts(&log_after_a)[0].headers["if-none-match"],
        "*"
    );
    let completed = harness::assert_complete(
        &fixture,
        &harness::resource(fixture.space, AUDIO_X),
        device_a.writer_id,
    );
    assert_eq!(completed.sequence, 2);
    assert!(harness::delete_claims(&log_after_a).is_empty());
    assert_eq!(
        outcome_a.reclaim,
        vec![(
            echo_core::domain::object_store::Digest::of(AUDIO_X),
            echo_core::application::object_store::claims::ReclaimOutcome::Retained(
                echo_core::application::object_store::claims::ReclaimReason::Permission
            )
        )]
    );

    fixture.server.reset_log();
    let outcome_b = {
        let mut transfer = harness::transfer_with(
            &fixture.writer,
            &file_b,
            echo_object_store::UploadPolicy::default(),
            &mut control_b,
        );
        import_b
            .run(
                &mut state_b,
                &evidence_b,
                &[item(SONG_B)],
                &mut transfer,
                device_b.device_id(),
            )
            .unwrap()
    };
    assert_eq!(outcome_b.status, ImportStatus::Published);
    assert_eq!(outcome_b.mappings.get(&SONG_B), Some(&SONG_A));
    assert_eq!(outcome_b.batches, 0);
    let log_after_b = fixture.server.requests();
    assert!(harness::blob_puts(&log_after_b).is_empty());
    assert!(harness::blob_gets(&log_after_b).is_empty());
    assert!(harness::put_claims(&log_after_b).is_empty());
    assert_eq!(
        catalog_resources(&fixture),
        vec![(
            echo_core::domain::object_store::Digest::of(AUDIO_X),
            vec![SONG_A],
            AUDIO_X.len() as u64
        )]
    );
    assert_eq!(catalog_songs(&fixture), vec![SONG_A]);
    assert_eq!(
        fixture
            .server
            .get(&harness::blob_key_of(&harness::resource(
                fixture.space,
                AUDIO_X
            )))
            .unwrap(),
        AUDIO_X
    );
    assert_eq!(blob_keys(&fixture).len(), 1);
}
