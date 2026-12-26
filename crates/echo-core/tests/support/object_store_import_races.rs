//! Concurrent publication at each stage of a new-song import.
use super::*;
use echo_core::application::object_store::{Catalog, ObjectKey};
use echo_core::domain::object_store::{Kind, Outcome};

const PEER: Uuid = Uuid::from_u128(0x340);
const PLAYLIST: Uuid = Uuid::from_u128(0x341);
const MEMBER: Uuid = Uuid::from_u128(0x342);

fn competing_import(f: &mut Fixture) {
    let space = f.remote.snapshot().head.resource_space_id;
    f.publish(vec![
        Record::Resource {
            resource: Resource {
                digest: Digest::of(AUDIO_NEW),
                byte_len: AUDIO_NEW.len() as u64,
                resource_space_id: space,
                kind: ResourceKind::Audio,
                mime: "audio/flac".into(),
                songs: vec![PEER],
            },
        }
        .into(),
        Record::Song {
            song_id: PEER,
            audio: Digest::of(AUDIO_NEW),
            path: RelativeMediaPath::new("peer.flac").unwrap(),
            added_at: 1,
            title: None,
            artist: None,
            album: None,
            lyrics: None,
            cover: None,
        }
        .into(),
    ]);
}

fn with_import<T>(f: &Fixture, claims: &FakeClaims, call: impl FnOnce(&Import<'_>) -> T) -> T {
    let clock = ManualClock::new();
    let upload = UploadClaims::new(&f.store, claims, &clock, f.scope.shared, f.scope.writer);
    let publisher = Publisher {
        store: &f.store,
        writer_id: f.scope.writer,
        installation: f.journal().installation,
    };
    call(&import(f, claims, &clock, &upload, &publisher))
}

#[test]
fn peer_publishing_the_only_match_before_or_after_freeze_rebinds_every_dependency() {
    for freeze in [false, true] {
        let mut f = Fixture::new();
        f.initial();
        add_local_song(&f, SONG_NEW, AUDIO_NEW);
        add_local_metadata(&f, SONG_NEW, PLAYLIST, MEMBER);
        let claims = FakeClaims::new();
        let proof = evidence(&[(SONG_NEW, AUDIO_NEW)]);
        let items = [item(SONG_NEW)];
        if freeze {
            with_import(&f, &claims, |importer| {
                importer
                    .transfer(&mut TransferState::default(), &proof, &items, &mut Verified)
                    .unwrap();
                let (claim, _) = claims
                    .get(
                        f.remote.snapshot().head.resource_space_id,
                        Digest::of(AUDIO_NEW),
                    )
                    .unwrap();
                claims.set_original(
                    Digest::of(AUDIO_NEW),
                    AUDIO_NEW.len() as u64,
                    claim.completion_etag().unwrap(),
                );
                assert_eq!(
                    importer
                        .freeze(&proof, &items, f.db.current_device_id())
                        .unwrap()
                        .status,
                    ImportStatus::Frozen
                );
            });
        }
        competing_import(&mut f);
        f.reopen();
        let initial_creates = claims.counts().1;
        with_import(&f, &claims, |importer| {
            if !freeze {
                let report = importer
                    .transfer(
                        &mut TransferState::default(),
                        &proof,
                        &items,
                        &mut PanicTransfer,
                    )
                    .unwrap();
                assert!(!report.failed());
            }
            let outcome = importer
                .publish(&proof, &items, f.db.current_device_id())
                .unwrap();
            assert_eq!(outcome.status, ImportStatus::Published);
            assert_eq!(outcome.mappings[&SONG_NEW], PEER);
        });
        assert_eq!(claims.counts().1, initial_creates);
        let catalog = Catalog::load(&f.store).unwrap();
        assert!(catalog.get(ObjectKey::uuid(Kind::Song, SONG_NEW)).is_none());
        assert!(matches!(
            catalog.get(ObjectKey::uuid(Kind::Favorite, PEER)),
            Some(Record::Favorite { liked: true, .. })
        ));
        assert!(
            matches!(catalog.get(ObjectKey::uuid(Kind::Overlay,PEER)),Some(Record::Overlay{title:Some(name),..}) if name=="edited title")
        );
        assert!(
            matches!(catalog.get(ObjectKey::uuid(Kind::Member,MEMBER)),Some(Record::Member{song_id,..}) if *song_id==PEER)
        );
        let state = f.journal().recover().unwrap().unwrap();
        assert!(state.writer.frozen().is_none());
        assert!(state.writer.pending().is_empty());
        let receipt = state.writer.last().unwrap();
        assert_eq!(receipt.result, Outcome::Applied);
        if freeze {
            assert!(receipt.batch_id > 1);
        }
    }
}

#[test]
fn a_claim_without_matching_completion_proof_cannot_publish_originals() {
    let f = Fixture::new();
    f.initial();
    add_local_song(&f, SONG_NEW, AUDIO_NEW);
    let claims = FakeClaims::new();
    let proof = evidence(&[(SONG_NEW, AUDIO_NEW)]);
    let items = [item(SONG_NEW)];
    let space = f.remote.snapshot().head.resource_space_id;
    with_import(&f, &claims, |importer| {
        importer
            .transfer(&mut TransferState::default(), &proof, &items, &mut Verified)
            .unwrap();
        let (claim, _) = claims.get(space, Digest::of(AUDIO_NEW)).unwrap();
        let old = f.store.head(None).unwrap().unwrap();
        for token in [None, Some("wrong")] {
            if let Some(token) = token {
                claims.set_original(Digest::of(AUDIO_NEW), AUDIO_NEW.len() as u64, token);
            }
            let outcome = importer
                .publish(&proof, &items, f.db.current_device_id())
                .unwrap();
            assert_eq!(outcome.status, ImportStatus::Waiting);
            assert!(f.store.head(Some(&old.token)).unwrap().is_none());
        }
        claims.set_original(
            Digest::of(AUDIO_NEW),
            AUDIO_NEW.len() as u64,
            claim.completion_etag().unwrap(),
        );
        let outcome = importer
            .publish(&proof, &items, f.db.current_device_id())
            .unwrap();
        assert_eq!(outcome.status, ImportStatus::Published);
    });
}

#[test]
fn incoming_tombstone_removes_only_its_local_reference() {
    let mut f = Fixture::new();
    f.initial();
    let new_list = Uuid::from_u128(0x345);
    f.publish(vec![Record::Tombstone {
        target: Kind::Playlist,
        object_id: new_list,
        deleted_version: 101,
        writer_id: B,
    }
    .into()]);
    with_import(&f, &FakeClaims::new(), |importer| {
        let outcome = importer
            .publish(&evidence(&[]), &[], f.db.current_device_id())
            .unwrap();
        assert_eq!(outcome.status, ImportStatus::Published);
    });
    let replay = f.control.durability().unwrap().recover(f.root).unwrap();
    assert!(replay
        .commits
        .iter()
        .flat_map(|c| &c.batch.records)
        .any(|r| matches!(r.record(),PortableRecord::Tombstone(t) if t.object_uuid==new_list)));
}

#[test]
fn remote_profile_waits_for_verified_assets_then_restores_local_references() {
    let mut f = Fixture::new();
    let space = f.remote.snapshot().head.resource_space_id;
    let cover = b"album-image";
    let text = b"remote lyrics";
    let original = |bytes: &[u8], kind, mime: &str| Record::Resource {
        resource: Resource {
            resource_space_id: space,
            digest: Digest::of(bytes),
            byte_len: bytes.len() as u64,
            kind,
            mime: mime.to_owned(),
            songs: Vec::new(),
        },
    };
    f.publish(vec![
        original(cover, ResourceKind::Image, "image/png").into(),
        original(text, ResourceKind::Lyrics, "text/plain").into(),
        Record::Playlist {
            playlist_id: LIST,
            name: "renamed".into(),
            created_at: Some(15),
            cover: Some(Digest::of(cover)),
        }
        .into(),
        Record::Overlay {
            song_id: SONG,
            title: Some("Title".into()),
            artist: None,
            album: None,
            lyrics: Some(Digest::of(text)),
            cover: None,
        }
        .into(),
        Record::Favorite {
            song_id: SONG,
            liked: true,
        }
        .into(),
        Record::Statistics {
            song_id: SONG,
            counters: vec![
                Counter {
                    writer_id: A,
                    count: 2,
                },
                Counter {
                    writer_id: B,
                    count: 5,
                },
            ],
        }
        .into(),
    ]);
    let proof = evidence(&[(LOCAL, b"audio")]);
    let apply = |f: &Fixture| {
        with_import(f, &FakeClaims::new(), |importer| {
            importer.publish(&proof, &[], f.db.current_device_id())
        })
    };
    assert!(matches!(
        apply(&f),
        Err(ImportError::Incremental(
            echo_core::application::object_store::incremental::Error::Pending
        ))
    ));
    let pass = Incremental::open(&f.journal(), &f.store).unwrap();
    assert!(
        pass.incoming().unwrap().is_some(),
        "missing sidecars must not mark their page applied"
    );
    let durable = f.control.durability().unwrap();
    for bytes in [cover.as_slice(), text.as_slice()] {
        durable.write_asset(f.root, bytes).unwrap();
    }
    f.reopen();
    assert_eq!(apply(&f).unwrap().status, ImportStatus::Published);
    let pass = Incremental::open(&f.journal(), &f.store).unwrap();
    assert!(pass.incoming().unwrap().is_none());
    let replay = f.control.durability().unwrap().recover(f.root).unwrap();
    let records: Vec<_> = replay
        .commits
        .iter()
        .flat_map(|commit| &commit.batch.records)
        .map(echo_core::domain::library::PortableRecordEnvelope::record)
        .collect();
    assert!(records.iter().any(|r| matches!(r, PortableRecord::Playlist(p) if p.display_name == "renamed" && p.cover_asset.as_ref().unwrap().content_hash == Digest::of(cover).to_string())));
    assert!(records.iter().any(|r| matches!(r, PortableRecord::PlaylistItem(p) if p.playlist_uuid == LIST && p.song_uuid == LOCAL)));
    assert!(records.iter().any(
        |r| matches!(r, PortableRecord::Favorite(v) if v.song_uuid == LOCAL && v.is_favorite)
    ));
    assert!(records.iter().any(|r| matches!(r, PortableRecord::PlayStats(v) if v.song_uuid == LOCAL && v.by_device.values().sum::<u64>() == 7)));
    assert!(records.iter().any(|r| matches!(r, PortableRecord::Override(v) if v.song_uuid == LOCAL && v.lyrics_text.as_deref() == Some("remote lyrics"))));
}

#[test]
fn repeated_freeze_preserves_the_original_request_across_a_retry_and_restart() {
    let mut f = Fixture::new();
    f.initial();
    add_local_song(&f, SONG_NEW, AUDIO_NEW);
    let claims = FakeClaims::new();
    let proof = evidence(&[(SONG_NEW, AUDIO_NEW)]);
    let items = [item(SONG_NEW)];
    let initial = f.store.head(None).unwrap().unwrap();
    with_import(&f, &claims, |flow| {
        let device = f.db.current_device_id();
        let mut missing = proof.clone();
        missing.uncertain.insert(SONG_NEW);
        missing.verified.clear();
        assert_eq!(
            flow.freeze(&missing, &items, device).unwrap().status,
            ImportStatus::Review
        );
        assert!(flow
            .run(
                &mut TransferState::default(),
                &proof,
                &items,
                &mut |_: &Resource, _: &mut dyn ClaimGuard| Err(StoreError::Cancelled),
                device
            )
            .is_err());
        assert_eq!(
            flow.freeze(&proof, &items, device).unwrap().status,
            ImportStatus::Waiting
        );
        let outcome = flow
            .run(
                &mut TransferState::default(),
                &proof,
                &items,
                &mut Verified,
                device,
            )
            .unwrap();
        assert_eq!(outcome.status, ImportStatus::Waiting);
        let (claim, _) = claims
            .get(initial.head.resource_space_id, Digest::of(AUDIO_NEW))
            .unwrap();
        claims.set_original(
            Digest::of(AUDIO_NEW),
            AUDIO_NEW.len() as u64,
            claim.completion_etag().unwrap(),
        );
        assert_eq!(
            flow.freeze(&proof, &items, device).unwrap().status,
            ImportStatus::Frozen
        );
    });
    let state = f.journal().recover().unwrap().unwrap();
    assert!(state.writer.frozen().is_some());
    f.reopen();
    with_import(&f, &claims, |flow| {
        assert_eq!(
            flow.freeze(&proof, &items, f.db.current_device_id())
                .unwrap()
                .status,
            ImportStatus::Frozen
        );
        assert_eq!(
            f.journal().recover().unwrap().unwrap().writer.frozen(),
            state.writer.frozen()
        );
        assert!(f.store.head(Some(&initial.token)).unwrap().is_none());
        assert_eq!(
            flow.publish(&proof, &items, f.db.current_device_id())
                .unwrap()
                .status,
            ImportStatus::Published
        );
    });
    assert_eq!(
        f.store.head(None).unwrap().unwrap().head.version,
        initial.head.version + 1
    );
}
