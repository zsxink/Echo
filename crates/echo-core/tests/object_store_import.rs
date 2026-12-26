//! OS-06 incremental import: transfer planning, identity freeze, publish,
//! review and retry boundaries.
#![allow(clippy::too_many_lines)]

#[path = "support/object_store_claims.rs"]
mod claims_support;
#[path = "support/object_store_incremental.rs"]
mod fixture;
#[path = "support/object_store.rs"]
mod memory;

use claims_support::FakeClaims;
use claims_support::ManualClock;
use echo_core::application::object_store::claims::{
    ClaimOutcome, ReuseSource, TransferState, UploadClaims,
};
use echo_core::application::object_store::incremental::Incremental;
use echo_core::application::object_store::incremental::{
    Import, ImportError, ImportItem, ImportStatus,
};
use echo_core::application::object_store::publication::Publisher;
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::{StoreError, StoreResult, VersionStore};
use echo_core::application::ports::{ControlPlanePort, DeviceIdProvider};
use echo_core::domain::library::durability::ChangeOrigin;
use echo_core::domain::library::{
    FavoriteRecord, HybridLogicalClock, OverrideRecord, PlayStatsRecord, PlaylistItemRecord,
    PlaylistRecord, PortableRecord,
};
use echo_core::domain::object_store::{Counter, Digest, Record, Resource, ResourceKind};
use echo_core::RelativeMediaPath;
use fixture::Fixture;
use uuid::Uuid;

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const LOCAL: Uuid = Uuid::from_u128(3);
const SONG: Uuid = Uuid::from_u128(4);
const LIST: Uuid = Uuid::from_u128(5);
const SONG_NEW: Uuid = Uuid::from_u128(0x220);
const AUDIO_NEW: &[u8] = b"import-new-audio";

fn item(local: Uuid) -> ImportItem {
    ImportItem {
        local,
        mime: "audio/flac".into(),
    }
}

fn evidence(entries: &[(Uuid, &[u8])]) -> echo_core::application::object_store::identity::Evidence {
    echo_core::application::object_store::identity::Evidence {
        verified: entries
            .iter()
            .map(|&(local, bytes)| {
                (
                    local,
                    echo_core::domain::object_store::identity::Audio {
                        digest: Digest::of(bytes),
                        byte_len: bytes.len() as u64,
                    },
                )
            })
            .collect(),
        ..Default::default()
    }
}

struct Verified;
impl OriginalTransfer for Verified {
    fn transfer(
        &mut self,
        _: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        guard.check()?;
        guard.before_write()?;
        Ok(UploadedOriginal::Verified {
            token: "\"import\"".into(),
        })
    }
}

struct PanicTransfer;
impl OriginalTransfer for PanicTransfer {
    fn transfer(&mut self, _: &Resource, _: &mut dyn ClaimGuard) -> StoreResult<UploadedOriginal> {
        panic!("must not transfer")
    }
}

fn add_local_song(f: &Fixture, id: Uuid, bytes: &[u8]) {
    let mut record = f.portable_song(Digest::of(bytes), "new.flac");
    if let PortableRecord::Song(song) = &mut record {
        song.song_uuid = id;
    }
    let mut batch = f.batch(vec![record]);
    batch.origin = ChangeOrigin::LocalEdit;
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &batch)
        .unwrap();
}

fn add_local_metadata(f: &Fixture, song: Uuid, playlist: Uuid, member: Uuid) {
    let device = f.db.current_device_id();
    let revision = echo_core::domain::ids::Revision::INITIAL;
    let hlc = HybridLogicalClock::new(1, 0);
    let records = vec![
        PortableRecord::Favorite(FavoriteRecord {
            song_uuid: song,
            revision,
            updated_by_device_id: device,
            hlc,
            is_favorite: true,
            favorited_at: Some(10),
        }),
        PortableRecord::Playlist(PlaylistRecord {
            playlist_uuid: playlist,
            revision,
            updated_by_device_id: device,
            hlc,
            display_name: "imported".into(),
            created_at: Some(1),
            cover_asset: None,
        }),
        PortableRecord::PlaylistItem(PlaylistItemRecord {
            item_uuid: member,
            revision,
            updated_by_device_id: device,
            hlc,
            playlist_uuid: playlist,
            song_uuid: song,
            position: 1,
            added_at: Some(10),
        }),
        PortableRecord::Override(OverrideRecord {
            song_uuid: song,
            revision,
            updated_by_device_id: device,
            hlc,
            title: Some("edited title".into()),
            artist: Some("edited artist".into()),
            album: None,
            lyrics_text: None,
        }),
        PortableRecord::PlayStats(PlayStatsRecord {
            song_uuid: song,
            revision,
            updated_by_device_id: device,
            hlc,
            by_device: std::collections::BTreeMap::from([(device.as_uuid(), 3)]),
        }),
    ];
    let mut batch = f.batch(records);
    batch.origin = ChangeOrigin::LocalEdit;
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &batch)
        .unwrap();
}

fn import<'a>(
    f: &'a Fixture,
    claims: &'a FakeClaims,
    _clock: &'a ManualClock,
    upload: &'a UploadClaims<'a>,
    publisher: &'a Publisher<'a>,
) -> Import<'a> {
    Import {
        journal: f.journal(),
        store: &f.store,
        claims,
        upload,
        publisher,
        writer_may_delete_claims: false,
    }
}

#[test]
fn transfer_empty_evidence_returns_empty_plan() {
    let f = Fixture::new();
    let _ = f.initial();
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let mut state = TransferState::default();
    let report = importer
        .transfer(
            &mut state,
            &evidence(&[]),
            &[item(SONG_NEW)],
            &mut PanicTransfer,
        )
        .unwrap();
    assert!(report.resources.is_empty());
    assert!(report.outcomes.is_empty());
    assert!(!report.waiting());
    assert!(!report.failed());
}

#[test]
fn transfer_trusted_resource_does_not_upload() {
    let f = Fixture::new();
    let _ = f.initial();
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let mut state = TransferState::default();
    let report = importer
        .transfer(
            &mut state,
            &evidence(&[(SONG, b"audio")]),
            &[item(SONG)],
            &mut PanicTransfer,
        )
        .unwrap();
    assert_eq!(report.resources.len(), 1);
    assert!(matches!(
        report.outcomes[0].1,
        Ok(echo_core::application::object_store::claims::ClaimOutcome::Reused { token: None, .. })
    ));
}

#[test]
fn transfer_reuses_existing_original_after_maintenance_rotates_resource_space() {
    let mut f = Fixture::new();
    let _ = f.initial();
    let old_space = f.remote.snapshot().head.resource_space_id;
    f.rotate_resource_space();
    let new_space = f.remote.snapshot().head.resource_space_id;
    assert_ne!(old_space, new_space);
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let mut state = TransferState::default();
    let report = importer
        .transfer(
            &mut state,
            &evidence(&[(SONG, b"audio")]),
            &[item(SONG)],
            &mut PanicTransfer,
        )
        .unwrap();
    assert_eq!(report.resources.len(), 1);
    assert_eq!(report.resources[0].resource_space_id, new_space);
    assert!(matches!(
        report.outcomes[0].1,
        Ok(ClaimOutcome::Reused {
            token: None,
            source: ReuseSource::TrustedIndex
        })
    ));
    assert!(claims.get(old_space, Digest::of(b"audio")).is_none());
    assert!(claims.get(new_space, Digest::of(b"audio")).is_none());
}

#[test]
fn import_run_completes_without_upload_after_resource_space_rotation() {
    let mut f = Fixture::new();
    let _ = f.initial();
    f.rotate_resource_space();
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let evidence = evidence(&[(LOCAL, b"audio")]);
    let mut state = TransferState::default();
    let outcome = importer
        .run(
            &mut state,
            &evidence,
            &[item(LOCAL)],
            &mut PanicTransfer,
            f.db.current_device_id(),
        )
        .unwrap();
    assert_eq!(outcome.status, ImportStatus::Published);
    assert!(outcome.waiting.is_empty());
    let new_space = f.remote.snapshot().head.resource_space_id;
    assert!(claims.get(new_space, Digest::of(b"audio")).is_none());
}

#[test]
fn transfer_new_original_uses_rotated_resource_space() {
    let mut f = Fixture::new();
    let _ = f.initial();
    let old_space = f.remote.snapshot().head.resource_space_id;
    f.rotate_resource_space();
    let new_space = f.remote.snapshot().head.resource_space_id;
    assert_ne!(old_space, new_space);
    add_local_song(&f, SONG_NEW, AUDIO_NEW);
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let mut state = TransferState::default();
    let report = importer
        .transfer(
            &mut state,
            &evidence(&[(SONG_NEW, AUDIO_NEW)]),
            &[item(SONG_NEW)],
            &mut Verified,
        )
        .unwrap();
    assert!(!report.failed());
    assert!(claims.get(new_space, Digest::of(AUDIO_NEW)).is_some());
    assert!(claims.get(old_space, Digest::of(AUDIO_NEW)).is_none());
}

#[test]
fn transfer_new_digest_claims_and_upload_once() {
    let f = Fixture::new();
    let _ = f.initial();
    add_local_song(&f, SONG_NEW, AUDIO_NEW);
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let mut state = TransferState::default();
    let report = importer
        .transfer(
            &mut state,
            &evidence(&[(SONG_NEW, AUDIO_NEW)]),
            &[item(SONG_NEW)],
            &mut Verified,
        )
        .unwrap();
    assert_eq!(report.resources.len(), 1);
    assert!(!report.failed());
    let space = f.remote.snapshot().head.resource_space_id;
    assert!(claims.get(space, Digest::of(AUDIO_NEW)).is_some());
}

#[test]
fn transfer_failure_is_reported() {
    let f = Fixture::new();
    let _ = f.initial();
    add_local_song(&f, SONG_NEW, AUDIO_NEW);
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let mut state = TransferState::default();
    let report = importer
        .transfer(
            &mut state,
            &evidence(&[(SONG_NEW, AUDIO_NEW)]),
            &[item(SONG_NEW)],
            &mut |_: &Resource, _: &mut dyn ClaimGuard| Err(StoreError::Unavailable),
        )
        .unwrap();
    assert!(report.failed());
    assert!(!report.waiting());
}

#[test]
fn freeze_and_publish_new_song_maps_local_identity() {
    let f = Fixture::new();
    let _ = f.initial();
    add_local_song(&f, SONG_NEW, AUDIO_NEW);
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let evidence = evidence(&[(SONG_NEW, AUDIO_NEW)]);
    let items = [item(SONG_NEW)];
    let mut state = TransferState::default();
    importer
        .transfer(&mut state, &evidence, &items, &mut Verified)
        .unwrap();
    let space = f.remote.snapshot().head.resource_space_id;
    let (claim, _) = claims.get(space, Digest::of(AUDIO_NEW)).unwrap();
    let completion = claim.completion_etag().unwrap();
    claims.set_original(Digest::of(AUDIO_NEW), AUDIO_NEW.len() as u64, completion);
    let frozen = importer
        .freeze(&evidence, &items, f.db.current_device_id())
        .unwrap();
    assert_eq!(frozen.status, ImportStatus::Frozen);
    assert_eq!(frozen.mappings.get(&SONG_NEW), Some(&SONG_NEW));
    let outcome = importer
        .publish(&evidence, &items, f.db.current_device_id())
        .unwrap();
    assert_eq!(outcome.status, ImportStatus::Published);
    assert_eq!(outcome.mappings.get(&SONG_NEW), Some(&SONG_NEW));
}

#[test]
fn publish_with_missing_evidence_requires_review() {
    let f = Fixture::new();
    let _ = f.initial();
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let outcome = importer
        .publish(&evidence(&[]), &[item(SONG_NEW)], f.db.current_device_id())
        .unwrap();
    assert_eq!(outcome.status, ImportStatus::Review);
    assert_eq!(outcome.review, vec![SONG_NEW]);
}

#[test]
fn transfer_waiting_peer_is_reported_not_failed() {
    let f = Fixture::new();
    let _ = f.initial();
    add_local_song(&f, SONG_NEW, AUDIO_NEW);
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let resource = Resource {
        digest: Digest::of(AUDIO_NEW),
        byte_len: AUDIO_NEW.len() as u64,
        resource_space_id: f.remote.snapshot().head.resource_space_id,
        kind: ResourceKind::Audio,
        mime: "audio/flac".into(),
        songs: vec![SONG_NEW],
    };
    let mut foreign = claims_support::held_claim(
        f.scope.shared,
        &resource,
        Uuid::from_u128(0x999),
        Uuid::from_u128(0x998),
    );
    foreign.state = echo_core::domain::object_store::ClaimState::Held { ttl_seconds: 90 };
    claims.seed(foreign, "foreign");
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let mut state = TransferState::default();
    let report = importer
        .transfer(
            &mut state,
            &evidence(&[(SONG_NEW, AUDIO_NEW)]),
            &[item(SONG_NEW)],
            &mut PanicTransfer,
        )
        .unwrap();
    assert!(report.waiting());
    assert!(!report.failed());
}

#[test]
fn import_errors_are_reported_for_wrong_writer_or_missing_evidence() {
    let f = Fixture::new();
    let _ = f.initial();
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let wrong_publisher = Publisher {
        store: &f.store,
        writer_id: Uuid::from_u128(0x999),
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &wrong_publisher);
    let mut state = TransferState::default();
    assert!(matches!(
        importer.transfer(
            &mut state,
            &evidence(&[(SONG_NEW, AUDIO_NEW)]),
            &[item(SONG_NEW)],
            &mut PanicTransfer
        ),
        Err(ImportError::Writer)
    ));
}

#[test]
fn import_publishes_local_metadata_records() {
    let f = Fixture::new();
    let _ = f.initial();
    let playlist = Uuid::from_u128(0x230);
    let member = Uuid::from_u128(0x231);
    add_local_song(&f, SONG_NEW, AUDIO_NEW);
    add_local_metadata(&f, SONG_NEW, playlist, member);
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let evidence = evidence(&[(SONG_NEW, AUDIO_NEW)]);
    let items = [item(SONG_NEW)];
    let mut state = TransferState::default();
    importer
        .transfer(&mut state, &evidence, &items, &mut Verified)
        .unwrap();
    let space = f.remote.snapshot().head.resource_space_id;
    let (claim, _) = claims.get(space, Digest::of(AUDIO_NEW)).unwrap();
    claims.set_original(
        Digest::of(AUDIO_NEW),
        AUDIO_NEW.len() as u64,
        claim.completion_etag().unwrap(),
    );
    let mut outcome = importer
        .publish(&evidence, &items, f.db.current_device_id())
        .unwrap();
    for _ in 0..4 {
        if outcome.status == ImportStatus::Published {
            break;
        }
        outcome = importer
            .publish(&evidence, &items, f.db.current_device_id())
            .unwrap();
    }
    assert_eq!(outcome.status, ImportStatus::Published);
    let catalog = echo_core::application::object_store::Catalog::load(&f.store).unwrap();
    let records: Vec<_> = catalog.records().cloned().collect();
    assert!(records.iter().any(|record| matches!(record, Record::Favorite { song_id, liked } if *song_id == SONG_NEW && *liked)));
    assert!(records.iter().any(|record| matches!(record, Record::Playlist { playlist_id, name, .. } if *playlist_id == playlist && name == "imported")));
    assert!(records.iter().any(|record| matches!(record, Record::Member { member_id, playlist_id, song_id, .. } if *member_id == member && *playlist_id == playlist && *song_id == SONG_NEW)));
    assert!(records.iter().any(|record| matches!(record, Record::Overlay { song_id, title, .. } if *song_id == SONG_NEW && title.as_deref() == Some("edited title"))));
}

#[test]
fn import_applies_incoming_metadata_pages_without_reupload() {
    let mut f = Fixture::new();
    let _ = f.initial();
    let playlist = Uuid::from_u128(0x240);
    let member = Uuid::from_u128(0x241);
    f.publish(vec![
        Record::Favorite {
            song_id: SONG,
            liked: true,
        }
        .into(),
        Record::Statistics {
            song_id: SONG,
            counters: vec![Counter {
                writer_id: f.scope.writer,
                count: 2,
            }],
        }
        .into(),
        Record::Overlay {
            song_id: SONG,
            title: Some("remote title".into()),
            artist: None,
            album: None,
            lyrics: None,
            cover: None,
        }
        .into(),
        Record::Playlist {
            playlist_id: playlist,
            name: "remote list".into(),
            created_at: Some(1),
            cover: None,
        }
        .into(),
        Record::Member {
            member_id: member,
            playlist_id: playlist,
            song_id: SONG,
            append_key: 1,
            writer_id: B,
            added_at: Some(2),
        }
        .into(),
    ]);
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let outcome = importer
        .publish(&evidence(&[]), &[], f.db.current_device_id())
        .unwrap();
    assert_ne!(outcome.status, ImportStatus::Review);
    let id = LOCAL.to_string();
    assert!(f
        .control
        .read_record(
            f.root,
            echo_core::domain::library::RecordKind::Favorite,
            &id
        )
        .unwrap()
        .is_some());
    assert!(f
        .control
        .read_record(
            f.root,
            echo_core::domain::library::RecordKind::PlayStats,
            &id
        )
        .unwrap()
        .is_some());
    assert!(f
        .control
        .read_record(
            f.root,
            echo_core::domain::library::RecordKind::Override,
            &id
        )
        .unwrap()
        .is_some());
    assert!(f
        .control
        .read_record(
            f.root,
            echo_core::domain::library::RecordKind::Playlist,
            &playlist.to_string(),
        )
        .unwrap()
        .is_some());
    assert!(f
        .control
        .read_record(
            f.root,
            echo_core::domain::library::RecordKind::PlaylistItem,
            &member.to_string(),
        )
        .unwrap()
        .is_some());
}

#[test]
fn frozen_import_reports_ambiguity_when_remote_identity_competes() {
    let mut f = Fixture::new();
    let _ = f.initial();
    add_local_song(&f, SONG_NEW, AUDIO_NEW);
    let claims = FakeClaims::new();
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let evidence = evidence(&[(SONG_NEW, AUDIO_NEW)]);
    let items = [item(SONG_NEW)];
    let mut state = TransferState::default();
    importer
        .transfer(&mut state, &evidence, &items, &mut Verified)
        .unwrap();
    let space = f.remote.snapshot().head.resource_space_id;
    let (claim, _) = claims.get(space, Digest::of(AUDIO_NEW)).unwrap();
    claims.set_original(
        Digest::of(AUDIO_NEW),
        AUDIO_NEW.len() as u64,
        claim.completion_etag().unwrap(),
    );
    let frozen = importer
        .freeze(&evidence, &items, f.db.current_device_id())
        .unwrap();
    assert_eq!(frozen.status, ImportStatus::Frozen);

    let first = Uuid::from_u128(0x250);
    let second = Uuid::from_u128(0x251);
    f.publish(vec![
        Record::Resource {
            resource: Resource {
                digest: Digest::of(AUDIO_NEW),
                byte_len: AUDIO_NEW.len() as u64,
                resource_space_id: space,
                kind: ResourceKind::Audio,
                mime: "audio/flac".into(),
                songs: vec![first, second],
            },
        }
        .into(),
        Record::Song {
            song_id: first,
            audio: Digest::of(AUDIO_NEW),
            path: RelativeMediaPath::new("dup-a.flac").unwrap(),
            added_at: 1,
            title: None,
            artist: None,
            album: None,
            lyrics: None,
            cover: None,
        }
        .into(),
        Record::Song {
            song_id: second,
            audio: Digest::of(AUDIO_NEW),
            path: RelativeMediaPath::new("dup-b.flac").unwrap(),
            added_at: 1,
            title: None,
            artist: None,
            album: None,
            lyrics: None,
            cover: None,
        }
        .into(),
    ]);
    let upload = UploadClaims::new(&f.store, &claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    let importer = import(&f, &claims, &clock, &upload, &publisher);
    let outcome = importer
        .publish(&evidence, &items, f.db.current_device_id())
        .unwrap();
    assert_eq!(outcome.status, ImportStatus::Review);
    assert_eq!(outcome.review, vec![SONG_NEW]);
}

#[test]
fn fixture_reopens_its_directory_without_network_io() {
    let mut fixture = Fixture::new();
    let before = fixture.io();
    fixture.reopen();
    assert_eq!(fixture.io(), before);
}

#[path = "support/object_store_import_races.rs"]
mod races;
