use crate::common::*;
use crate::fixture::{self, Device};
use crate::harness::{self, Fixture, TestClock, WALL_SKEW_A, WALL_SKEW_B};
use echo_core::application::object_store::claims::{
    ClaimOutcome, ReclaimOutcome, ReclaimReason, ReuseSource, TransferState,
};
use echo_core::application::object_store::incremental::ImportStatus;
use echo_core::domain::library::PortableRecord;
use echo_core::domain::object_store::{Digest, Record, Resource, ResourceKind};
use echo_core::RelativeMediaPath;
use uuid::Uuid;

const SONG_A: Uuid = Uuid::from_u128(0x401);
const SONG_B: Uuid = Uuid::from_u128(0x402);
const PLAYLIST_A: Uuid = Uuid::from_u128(0x411);
const PLAYLIST_B: Uuid = Uuid::from_u128(0x412);
const MEMBER_A: Uuid = Uuid::from_u128(0x421);
const MEMBER_B: Uuid = Uuid::from_u128(0x422);
const AUDIO: &[u8] = b"other-publisher-original";

fn local_member(device: &Device, member: Uuid, playlist: Uuid, song: Uuid) -> bool {
    fixture::local_records(device).iter().any(|record| {
        matches!(
            record,
            PortableRecord::PlaylistItem(item)
                if item.item_uuid == member
                    && item.playlist_uuid == playlist
                    && item.song_uuid == song
        )
    })
}

#[test]
fn other_device_publishes_first_then_this_device_reuses_index_and_keeps_local_edits() {
    let fixture = Fixture::shared();
    let device_a = Device::new(&fixture.head, Uuid::new_v4());
    let paths_a = paths(&[(AUDIO, device_a.add_song(SONG_A, "same.flac", AUDIO))]);
    let device_b = Device::new(&fixture.head, Uuid::new_v4());
    device_b.add_song(SONG_B, "same.flac", AUDIO);
    device_b.add_playlist(PLAYLIST_B, "B list");
    device_b.add_member(MEMBER_B, PLAYLIST_B, SONG_B, 1);
    let evidence_a = fixture::evidence(&[(SONG_A, AUDIO)]);
    let evidence_b = fixture::evidence(&[(SONG_B, AUDIO)]);
    let items_a = vec![fixture::item(SONG_A)];
    let items_b = vec![fixture::item(SONG_B)];
    let clock_a = TestClock::new(WALL_SKEW_A);
    let clock_b = TestClock::new(WALL_SKEW_B);
    let mut state_a = TransferState::default();
    let mut files_a = Files::new(&fixture.writer, paths_a);
    let published_a = run_import(
        &fixture,
        &device_a,
        &clock_a,
        &evidence_a,
        &items_a,
        &mut state_a,
        &mut files_a,
    )
    .unwrap();
    assert_eq!(published_a.status, ImportStatus::Published);
    assert_single_audio(&fixture, AUDIO, SONG_A);
    let head_after_a = fixture::catalog_head(&fixture);
    assert_eq!(harness::blob_puts(&fixture.server.requests()).len(), 1);

    fixture.server.reset_log();
    let mut state_b = TransferState::default();
    let mut files_b = Files::new(
        &fixture.writer,
        paths(&[(AUDIO, device_b.media_path("same.flac"))]),
    );
    let published_b = run_import(
        &fixture,
        &device_b,
        &clock_b,
        &evidence_b,
        &items_b,
        &mut state_b,
        &mut files_b,
    )
    .unwrap();
    assert_eq!(published_b.status, ImportStatus::Published);
    assert_eq!(published_b.mappings.get(&SONG_B), Some(&SONG_A));
    assert!(published_b.review.is_empty());
    assert!(published_b.waiting.is_empty());
    assert_eq!(published_b.batches, 1);
    assert_eq!(
        published_b.reclaim,
        vec![(
            Digest::of(AUDIO),
            ReclaimOutcome::Retained(ReclaimReason::NotOwned)
        )]
    );
    let log_b = fixture.server.requests();
    assert_eq!(blob_requests(&log_b), 0);
    assert!(harness::put_claims(&log_b).is_empty());
    assert!(harness::delete_claims(&log_b).is_empty());
    assert_eq!(claim_gets(&log_b).len(), 1);
    assert_eq!(files_b.calls, 0);

    assert_single_audio(&fixture, AUDIO, SONG_A);
    assert_eq!(fixture::catalog_playlists(&fixture), vec![PLAYLIST_B]);
    assert_eq!(
        fixture::catalog_members(&fixture),
        vec![(MEMBER_B, PLAYLIST_B, SONG_A, 1)]
    );
    assert!(fixture::catalog_head(&fixture).version > head_after_a.version);
    let local = fixture::local_records(&device_b);
    assert!(local.iter().any(|record| matches!(
        record,
        PortableRecord::Song(song) if song.song_uuid == SONG_B
    )));
    assert!(local.iter().any(|record| matches!(
        record,
        PortableRecord::Playlist(playlist) if playlist.playlist_uuid == PLAYLIST_B
    )));
    assert!(local_member(&device_b, MEMBER_B, PLAYLIST_B, SONG_B));
}

#[test]
#[allow(clippy::too_many_lines)] // One two-device freeze/rebase race with request-level assertions.
fn both_devices_freeze_new_identity_then_second_rebinds_after_first_publishes() {
    let fixture = Fixture::shared();
    let device_a = Device::new(&fixture.head, Uuid::new_v4());
    let paths_a = paths(&[(AUDIO, device_a.add_song(SONG_A, "same.flac", AUDIO))]);
    device_a.add_playlist(PLAYLIST_A, "A list");
    device_a.add_member(MEMBER_A, PLAYLIST_A, SONG_A, 1);
    let device_b = Device::new(&fixture.head, Uuid::new_v4());
    device_b.add_song(SONG_B, "same.flac", AUDIO);
    device_b.add_playlist(PLAYLIST_B, "B list");
    device_b.add_member(MEMBER_B, PLAYLIST_B, SONG_B, 1);
    let evidence_a = fixture::evidence(&[(SONG_A, AUDIO)]);
    let evidence_b = fixture::evidence(&[(SONG_B, AUDIO)]);
    let items_a = vec![fixture::item(SONG_A)];
    let items_b = vec![fixture::item(SONG_B)];
    let clock_a = TestClock::new(WALL_SKEW_A);
    let clock_b = TestClock::new(WALL_SKEW_B);
    let mut state_a = TransferState::default();
    let mut files_a = Files::new(&fixture.writer, paths_a);
    let report_a = transfer_import(
        &fixture,
        &device_a,
        &clock_a,
        &evidence_a,
        &items_a,
        &mut state_a,
        &mut files_a,
    )
    .unwrap();
    assert!(matches!(
        report_a.outcomes[0].1,
        Ok(ClaimOutcome::Uploaded { .. })
    ));
    let mut state_b = TransferState::default();
    let mut files_b = Files::new(
        &fixture.writer,
        paths(&[(AUDIO, device_b.media_path("same.flac"))]),
    );
    let report_b = transfer_import(
        &fixture,
        &device_b,
        &clock_b,
        &evidence_b,
        &items_b,
        &mut state_b,
        &mut files_b,
    )
    .unwrap();
    assert!(matches!(
        report_b.outcomes[0].1,
        Ok(ClaimOutcome::Reused {
            source: ReuseSource::CompletionRecord,
            ..
        })
    ));
    assert_eq!(files_b.calls, 0);
    let head_before_freeze = fixture::catalog_head(&fixture);
    let frozen_a = freeze_import(&fixture, &device_a, &clock_a, &evidence_a, &items_a).unwrap();
    assert_eq!(frozen_a.status, ImportStatus::Frozen);
    assert_eq!(frozen_a.mappings.get(&SONG_A), Some(&SONG_A));
    let frozen_b = freeze_import(&fixture, &device_b, &clock_b, &evidence_b, &items_b).unwrap();
    assert_eq!(frozen_b.status, ImportStatus::Frozen);
    assert_eq!(frozen_b.mappings.get(&SONG_B), Some(&SONG_B));
    assert_eq!(fixture::catalog_head(&fixture), head_before_freeze);
    assert!(fixture::catalog_songs(&fixture).is_empty());
    assert!(fixture::catalog_resources(&fixture).is_empty());
    assert!(fixture::catalog_playlists(&fixture).is_empty());
    assert!(fixture::catalog_members(&fixture).is_empty());
    assert_eq!(fixture::blob_keys(&fixture).len(), 1);
    let log = fixture.server.requests();
    assert_eq!(harness::blob_puts(&log).len(), 1);
    assert_eq!(claim_creates(&log).len(), 1);

    let device_b = device_b.restart();
    let published_a = publish_import(&fixture, &device_a, &clock_a, &evidence_a, &items_a).unwrap();
    assert_eq!(published_a.status, ImportStatus::Published);
    assert_eq!(published_a.mappings.get(&SONG_A), Some(&SONG_A));
    assert_eq!(fixture::catalog_songs(&fixture), vec![SONG_A]);
    assert_eq!(fixture::catalog_playlists(&fixture), vec![PLAYLIST_A]);
    assert_eq!(
        fixture::catalog_members(&fixture),
        vec![(MEMBER_A, PLAYLIST_A, SONG_A, 1)]
    );

    let published_b = publish_import(&fixture, &device_b, &clock_b, &evidence_b, &items_b).unwrap();
    assert_eq!(published_b.status, ImportStatus::Published);
    assert_eq!(published_b.mappings.get(&SONG_B), Some(&SONG_A));
    assert!(published_b.review.is_empty());
    assert!(published_b.waiting.is_empty());
    assert_eq!(
        fixture::catalog_resources(&fixture),
        vec![(Digest::of(AUDIO), vec![SONG_A], AUDIO.len() as u64)]
    );
    assert_eq!(fixture::catalog_songs(&fixture), vec![SONG_A]);
    assert_eq!(
        fixture::catalog_playlists(&fixture),
        vec![PLAYLIST_A, PLAYLIST_B]
    );
    assert_eq!(
        fixture::catalog_members(&fixture),
        vec![
            (MEMBER_A, PLAYLIST_A, SONG_A, 1),
            (MEMBER_B, PLAYLIST_B, SONG_A, 1),
        ]
    );
    assert_eq!(fixture::blob_keys(&fixture).len(), 1);
    assert_eq!(
        fixture
            .server
            .get(&harness::blob_key_of(&harness::resource(
                fixture.space,
                AUDIO
            )))
            .unwrap(),
        AUDIO
    );
    let log = fixture.server.requests();
    assert_eq!(harness::blob_puts(&log).len(), 1);
    assert_eq!(claim_creates(&log).len(), 1);
    assert!(harness::delete_claims(&log).is_empty());
    let local = fixture::local_records(&device_b);
    assert!(local.iter().any(|record| matches!(
        record,
        PortableRecord::Song(song) if song.song_uuid == SONG_B
    )));
    assert!(local.iter().any(|record| matches!(
        record,
        PortableRecord::Playlist(playlist) if playlist.playlist_uuid == PLAYLIST_B
    )));
    assert!(local_member(&device_b, MEMBER_B, PLAYLIST_B, SONG_B));
}

#[test]
fn ambiguous_shared_songs_require_review_without_upload_or_duplicate() {
    let fixture = Fixture::shared();
    let digest = Digest::of(AUDIO);
    let shared_one = Uuid::from_u128(0x431);
    let shared_two = Uuid::from_u128(0x432);
    let resource = Resource {
        digest,
        byte_len: AUDIO.len() as u64,
        resource_space_id: fixture.space,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![shared_one, shared_two],
    };
    let song = |song_id: Uuid| Record::Song {
        song_id,
        audio: digest,
        path: RelativeMediaPath::new("same.flac").unwrap(),
        added_at: 1,
        title: None,
        artist: None,
        album: None,
        lyrics: None,
        cover: None,
    };
    fixture.server.seed(
        &harness::blob_key_of(&harness::resource(fixture.space, AUDIO)),
        AUDIO,
    );
    fixture::publish_remote(
        &fixture,
        fixture.writer_id,
        vec![
            song(shared_one).into(),
            song(shared_two).into(),
            Record::Resource { resource }.into(),
        ],
    );
    let head_before = fixture::catalog_head(&fixture);
    let device = Device::new(&head_before, Uuid::new_v4());
    device.add_song(SONG_B, "same.flac", AUDIO);
    let evidence = fixture::evidence(&[(SONG_B, AUDIO)]);
    let items = vec![fixture::item(SONG_B)];
    let clock = TestClock::new(WALL_SKEW_A);
    let mut state = TransferState::default();
    let mut files = Files::new(
        &fixture.writer,
        paths(&[(AUDIO, device.media_path("same.flac"))]),
    );
    let outcome = run_import(
        &fixture, &device, &clock, &evidence, &items, &mut state, &mut files,
    )
    .unwrap();
    assert_eq!(outcome.status, ImportStatus::Review);
    assert_eq!(outcome.review, vec![SONG_B]);
    assert!(outcome.mappings.is_empty());
    assert_eq!(outcome.batches, 0);
    assert_eq!(files.calls, 0);
    let log = fixture.server.requests();
    assert!(harness::blob_puts(&log).is_empty());
    assert!(harness::blob_gets(&log).is_empty());
    assert!(harness::put_claims(&log).is_empty());
    assert_eq!(fixture::catalog_head(&fixture), head_before);
    assert_eq!(
        fixture::catalog_songs(&fixture),
        vec![shared_one, shared_two]
    );
    assert_eq!(
        fixture::catalog_resources(&fixture),
        vec![(digest, vec![shared_one, shared_two], AUDIO.len() as u64)]
    );
    assert_eq!(fixture::blob_keys(&fixture).len(), 1);
}
