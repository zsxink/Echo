//! Restore the complete user-data graph from shared records, including replay.
use super::*;
use echo_core::application::object_store::incremental::Incoming;
use echo_core::domain::library::durability::LibraryBatch;
use echo_core::domain::object_store::Counter;

fn restore(f: &Fixture, records: Vec<Record>) -> Option<LibraryBatch> {
    let incoming = Incoming {
        kind: records[0].kind(),
        records,
        originals: std::collections::BTreeSet::new(),
    };
    pass(f)
        .restore_batch(&f.journal(), &incoming, f.db.current_device_id())
        .unwrap()
}

fn profile() -> Vec<Record> {
    vec![
        song(Digest::of(b"audio"), "song.flac", None),
        fixture::list("before"),
        member(1),
        Record::Favorite {
            song_id: SONG,
            liked: true,
        },
        Record::Overlay {
            song_id: SONG,
            title: Some("custom".into()),
            artist: None,
            album: None,
            lyrics: None,
            cover: None,
        },
        Record::Statistics {
            song_id: SONG,
            counters: vec![
                Counter {
                    writer_id: A,
                    count: 3,
                },
                Counter {
                    writer_id: B,
                    count: 5,
                },
            ],
        },
    ]
}

#[test]
fn restored_profile_uses_local_identity_and_survives_repeated_translation_and_deletion() {
    let mut f = Fixture::new();
    let batch = restore(&f, profile()).unwrap();
    assert_eq!(batch.records.len(), 6);
    assert_eq!(batch.origin, ChangeOrigin::Remote);
    assert!(
        matches!(batch.records[2].record(), PortableRecord::PlaylistItem(m) if m.song_uuid == LOCAL && m.playlist_uuid == LIST)
    );
    assert!(
        matches!(batch.records[3].record(), PortableRecord::Favorite(v) if v.is_favorite && v.song_uuid==LOCAL)
    );
    assert!(
        matches!(batch.records[4].record(), PortableRecord::Override(v) if v.title.as_deref()==Some("custom") && v.song_uuid==LOCAL)
    );
    assert!(
        matches!(batch.records[5].record(), PortableRecord::PlayStats(v) if v.by_device.values().sum::<u64>() == 8 && v.song_uuid == LOCAL)
    );
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &batch)
        .unwrap();
    f.reopen();
    assert_eq!(restore(&f, profile()).unwrap().records, batch.records);
    let kinds = [
        (Kind::Member, Uuid::from_u128(7), RecordKind::PlaylistItem),
        (Kind::Playlist, LIST, RecordKind::Playlist),
        (Kind::Favorite, SONG, RecordKind::Favorite),
        (Kind::Overlay, SONG, RecordKind::Override),
        (Kind::Statistics, SONG, RecordKind::PlayStats),
        (Kind::Song, SONG, RecordKind::Song),
    ];
    let removed = restore(
        &f,
        kinds
            .iter()
            .map(|&(target, object_id, _)| Record::Tombstone {
                target,
                object_id,
                writer_id: B,
                deleted_version: 101,
            })
            .collect(),
    )
    .unwrap();
    for (row, (_, id, kind)) in removed.records.iter().zip(kinds) {
        let expected = if id == SONG { LOCAL } else { id };
        assert!(
            matches!(row.record(), PortableRecord::Tombstone(t) if t.deleted_kind == kind && t.object_uuid == expected)
        );
    }
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &removed)
        .unwrap();
    f.reopen();
    let resurrected = restore(&f, profile()).unwrap();
    assert!(
        matches!(resurrected.records[0].record(), PortableRecord::Song(s) if s.revision.as_u64()==Revision::INITIAL.as_u64()+1)
    );
    assert_eq!(resurrected.records.len(), batch.records.len());
    for (old, new) in batch.records.iter().zip(&resurrected.records) {
        assert_eq!(LocalKey::of(old.record()), LocalKey::of(new.record()));
    }
    assert!(
        matches!(resurrected.records[5].record(),PortableRecord::PlayStats(s) if s.by_device[&f.db.current_device_id().as_uuid()] == 8)
    );
}

#[test]
fn missing_playlist_cover_holds_the_batch_until_the_index_is_present() {
    let mut f = Fixture::new();
    let digest = Digest::of(b"cover");
    let mut playlist = fixture::list("new");
    if let Record::Playlist { cover, .. } = &mut playlist {
        *cover = Some(digest);
    }
    assert!(restore(&f, vec![playlist.clone()]).is_none());
    let mut image = resource(
        f.remote.snapshot().head.resource_space_id,
        digest,
        ResourceKind::Image,
    );
    if let Record::Resource { resource } = &mut image {
        resource.mime = "image/png".into();
    }
    f.publish(vec![playlist.clone().into(), image.into()]);
    let batch = restore(&f, vec![playlist]).unwrap();
    let PortableRecord::Playlist(list) = batch.records[0].record() else {
        unreachable!()
    };
    let asset = list.cover_asset.as_ref().unwrap();
    assert_eq!(asset.content_hash, digest.to_string());
    assert_eq!(asset.mime, "image/png");
}

#[test]
fn restoration_rejects_counter_overflow_and_stale_delete_approval() {
    let mut f = Fixture::new();
    f.initial();
    let incoming = Incoming {
        kind: Kind::Statistics,
        records: vec![Record::Statistics {
            song_id: SONG,
            counters: vec![
                Counter {
                    writer_id: A,
                    count: u64::MAX,
                },
                Counter {
                    writer_id: B,
                    count: 1,
                },
            ],
        }],
        originals: std::collections::BTreeSet::new(),
    };
    assert!(pass(&f)
        .restore_batch(&f.journal(), &incoming, f.db.current_device_id())
        .is_err());
    finalize(&f, begin(&f));
    let sync = pass(&f);
    let review = sync.review_deletion(&f.journal(), TRACK).unwrap();
    assert_eq!(review.key(), TRACK);
    assert_eq!(review.source(), sync.state().candidates[&TRACK]);
    f.publish(vec![member(2).into()]);
    assert!(sync
        .publish_deletion(&f.journal(), &publisher(&f), TRACK, Some(&review))
        .is_err());
    assert!(pass(&f)
        .keep_remote(&f.journal(), &publisher(&f), &review, |_, _| panic!(
            "stale decision applied"
        ))
        .is_err());
}
