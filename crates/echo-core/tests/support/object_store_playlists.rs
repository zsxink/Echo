//! OS-04 T16/T17. Use real portable commits, directory reopens and fresh SQL projections.
#[path = "object_store_incremental.rs"]
mod fixture;
use super::{
    memory, ControlPlanePort, DeviceIdProvider, Digest, LocalKey, Publisher, Record, Uuid,
    VersionStore, A, B,
};
use echo_core::application::object_store::{
    identity::{Choice, Evidence},
    incremental::{Error, Incremental},
    Catalog, ObjectKey,
};
use echo_core::application::ports::PlaylistRepository;
use echo_core::domain::ids::{PlaylistId, Revision};
use echo_core::domain::library::{
    durability::ChangeOrigin, HybridLogicalClock, PortableRecord, RecordKind, TombstoneRecord,
};
use echo_core::domain::media::cover_asset_key;
use echo_core::domain::object_store::ResourceKind;
use fixture::{member, resource, song, Fixture};

const LOCAL: Uuid = Uuid::from_u128(3);
const SONG: Uuid = Uuid::from_u128(4);
const LIST: Uuid = Uuid::from_u128(5);
const OTHER: Uuid = Uuid::from_u128(6);
const FIRST: Uuid = Uuid::from_u128(7);
const EXTRA: Uuid = Uuid::from_u128(8);
const SECOND: Uuid = Uuid::from_u128(9);
const DUPLICATE: Uuid = Uuid::from_u128(10);

fn pass(f: &Fixture) -> Incremental {
    Incremental::open(&f.journal(), &f.store).unwrap()
}

fn publisher(f: &Fixture) -> Publisher<'_> {
    Publisher {
        installation: f.journal().installation,
        store: &f.store,
        writer_id: A,
    }
}

fn members(f: &Fixture, playlist: Uuid) -> Vec<(Uuid, Uuid, u64)> {
    f.db.members(PlaylistId::from_uuid(playlist))
        .unwrap()
        .iter()
        .map(|m| (m.id().as_uuid(), m.song().as_uuid(), m.position()))
        .collect()
}

fn addition(member_id: Uuid, playlist_id: Uuid, song_id: Uuid, writer_id: Uuid) -> Record {
    Record::Member {
        member_id,
        playlist_id,
        song_id,
        writer_id,
        append_key: 1,
        added_at: Some(u64::try_from(member_id.as_u128()).unwrap() * 10),
    }
}

fn covered(f: &mut Fixture, id: Uuid, name: &str, hash: Digest) {
    let mut image = resource(
        f.remote.snapshot().head.resource_space_id,
        hash,
        ResourceKind::Image,
    );
    if let Record::Resource { resource } = &mut image {
        resource.mime = "image/png".into();
    }
    let playlist = Record::Playlist {
        playlist_id: id,
        name: name.into(),
        cover: Some(hash),
        created_at: Some(1),
    };
    f.publish(vec![image.into(), playlist.into()]);
}

fn assert_list(f: &Fixture, list: Uuid, name: &str, hash: Digest, item: Uuid) {
    let id = PlaylistId::from_uuid(list);
    assert_eq!(f.db.name(id).unwrap().as_deref(), Some(name));
    assert_eq!(
        f.db.cover_key(id).unwrap(),
        Some(cover_asset_key(&hash.to_string()))
    );
    assert_eq!(members(f, list), [(item, LOCAL, 1)]);
}

#[test]
fn name_collision_keeps_each_cover_and_members_until_checked_rename() {
    for spelling in ["CAFÉ", "Cafe\u{301}"] {
        let mut f = Fixture::new();
        f.initial();
        let left = Digest::of(b"left!");
        let right = Digest::of(b"right");
        covered(&mut f, LIST, "Café", left);
        f.apply(&mut pass(&f));
        covered(&mut f, OTHER, spelling, right);
        f.publish(vec![addition(EXTRA, OTHER, SONG, B).into()]);
        let mut p = pass(&f);
        f.apply(&mut p);
        assert!(!p.finish(&f.journal(), &f.store, true).unwrap());
        assert_list(&f, LIST, "Café", left, FIRST);
        assert_eq!(f.db.list(f.root).unwrap().len(), 1);
        f.reopen();
        let mut p = pass(&f);
        let conflict = &p.state().playlists[&OTHER];
        assert_eq!(conflict.waiting.as_ref().unwrap().display_name, spelling);
        assert_eq!(conflict.deferred[&EXTRA].song_uuid, LOCAL);
        assert_list(&f, LIST, "Café", left, FIRST);
        for invalid in ["   ", &"a".repeat(41), " ＣａｆÉ "] {
            assert!(p
                .resolve_playlist_name(&f.journal(), &f.store, OTHER, invalid)
                .is_err());
        }
        f.publish(vec![Record::Playlist {
            playlist_id: LIST,
            name: "Summer".into(),
            created_at: Some(1),
            cover: Some(left),
        }
        .into()]);
        assert!(matches!(
            p.resolve_playlist_name(&f.journal(), &f.store, OTHER, "Summer"),
            Err(Error::Store(super::StoreError::Changed))
        ));
        let mut p = pass(&f);
        f.apply(&mut p);
        assert!(p
            .resolve_playlist_name(&f.journal(), &f.store, OTHER, "summer")
            .is_err());
        p.resolve_playlist_name(&f.journal(), &f.store, OTHER, "Autumn")
            .unwrap();
        assert_eq!(p.state().writer.pending().len(), 1);
        let op = p.state().writer.pending()[0].operation_id;
        let mut p = p.publish(&f.journal(), &publisher(&f), &[op]).unwrap();
        assert!(p.finish(&f.journal(), &f.store, true).unwrap());
        f.reopen();
        assert!(!pass(&f).has_pending());
        assert_eq!(f.db.list(f.root).unwrap().len(), 2);
        assert_list(&f, LIST, "Summer", left, FIRST);
        assert_list(&f, OTHER, "Autumn", right, EXTRA);
    }
}

fn second_song(f: &mut Fixture) {
    let audio = Digest::of(b"other");
    let mut track = song(audio, "other.flac", None);
    if let Record::Song { song_id, .. } = &mut track {
        *song_id = SECOND;
    }
    let mut blob = resource(
        f.remote.snapshot().head.resource_space_id,
        audio,
        ResourceKind::Audio,
    );
    if let Record::Resource { resource } = &mut blob {
        resource.songs = vec![SECOND];
    }
    f.publish(vec![track.into(), blob.into()]);
    let evidence = Evidence::default();
    let preview = f
        .journal()
        .preview_identities(&f.remote, &evidence)
        .unwrap();
    let PortableRecord::Song(mut local) = f.portable_song(audio, "other.flac") else {
        unreachable!()
    };
    local.song_uuid = SECOND;
    f.journal()
        .confirm_identities(
            &f.store,
            &preview,
            &evidence,
            &[Choice::Restore {
                local: SECOND,
                shared: SECOND,
            }],
            f.batch(vec![PortableRecord::Song(local)]),
        )
        .unwrap();
    f.apply(&mut pass(f));
}

fn remove(f: &Fixture, id: Uuid) -> LocalKey {
    let key = LocalKey {
        kind: RecordKind::PlaylistItem,
        id,
    };
    let mut batch = f.batch(vec![PortableRecord::Tombstone(TombstoneRecord {
        object_uuid: id,
        deleted_kind: key.kind,
        revision: Revision::from_u64(2),
        updated_by_device_id: f.db.current_device_id(),
        hlc: HybridLogicalClock::new(2, 0),
    })]);
    batch.origin = ChangeOrigin::LocalEdit;
    let durable = f.control.durability().unwrap();
    let saved = durable.commit(f.root, &batch).unwrap();
    assert_eq!(
        durable.commit(f.root, &batch).unwrap().library_commit_seq,
        saved.library_commit_seq
    );
    let receipt = durable
        .read_operation(f.root, batch.operation_id)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.batch.records.len(), 2);
    key
}

#[test]
fn tied_appends_survive_rebuild_and_observed_remove_rejects_old_pages() {
    let mut f = Fixture::new();
    f.initial();
    second_song(&mut f);
    let second = addition(EXTRA, LIST, SECOND, A);
    let simultaneous = addition(DUPLICATE, LIST, SONG, A);
    f.publish(vec![second.clone().into()]);
    f.apply(&mut pass(&f));
    assert_eq!(members(&f, LIST), [(EXTRA, SECOND, 1), (FIRST, LOCAL, 2)]);
    f.publish(vec![simultaneous.clone().into()]);
    let writes = f.io().2;
    let mut p = pass(&f);
    f.apply(&mut p);
    let order = [(EXTRA, SECOND, 1), (DUPLICATE, LOCAL, 2)];
    assert_eq!(members(&f, LIST), order);
    let sql = rusqlite::Connection::open(f.dir.path().join("db")).unwrap();
    let times: Vec<u64> = sql
        .prepare("SELECT added_at FROM playlist_songs ORDER BY position")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(times, [80, 100]);
    assert_eq!(
        p.state().playlists[&LIST]
            .hidden
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        [FIRST]
    );
    assert!(p.finish(&f.journal(), &f.store, true).unwrap());
    assert_eq!(f.io().2, writes);
    f.reopen();
    let p = pass(&f);
    assert_eq!(members(&f, LIST), order);
    assert!(!p.has_pending());
    assert_eq!(
        p.confirmed(ObjectKey::of(&simultaneous)),
        Some(&simultaneous)
    );
    let old = f.store.head(None).unwrap();
    let stale = f
        .control
        .durability()
        .unwrap()
        .recover(f.root)
        .unwrap()
        .commits
        .iter()
        .flat_map(|c| c.batch.records.iter().cloned())
        .find(|r| matches!(r.record(), PortableRecord::PlaylistItem(m) if m.item_uuid == FIRST))
        .unwrap();
    let key = remove(&f, DUPLICATE);
    f.reopen();
    let p = pass(&f);
    let review = p.review_deletion(&f.journal(), key).unwrap();
    assert_eq!(review.observed.len(), 2);
    assert!(review.observed.contains(&member(1)) && review.observed.contains(&simultaneous));
    assert_eq!(members(&f, LIST), [(EXTRA, SECOND, 1)]);
    let p = p
        .publish_deletion(&f.journal(), &publisher(&f), key, None)
        .unwrap();
    assert!(!p.has_pending());
    let tree = Catalog::load(&f.store).unwrap();
    for r in [member(1), simultaneous] {
        assert!(tree.get(ObjectKey::of(&r)).is_none());
    }
    assert_eq!(tree.get(ObjectKey::of(&second)), Some(&second));
    let current = f.store.head(None).unwrap();
    f.store.0.lock().unwrap().head = old;
    assert!(Incremental::open(&f.journal(), &f.store).is_err());
    f.store.0.lock().unwrap().head = current;
    f.remote = tree;
    f.publish(vec![fixture::list("later").into()]);
    let mut p = pass(&f);
    assert!(matches!(
        p.apply_next(&f.journal(), |group, map| {
            let mut batch = f.receive(group, map)?.unwrap();
            batch.records.push(stale);
            Ok(Some(batch))
        }),
        Err(Error::Pending)
    ));
    assert_eq!(p.remaining(), 1);
    f.apply(&mut p);
    f.reopen();
    assert!(!pass(&f).has_pending());
    assert_eq!(members(&f, LIST), [(EXTRA, SECOND, 1)]);
}

#[test]
fn failed_insert_after_releasing_positions_rolls_back_rows_and_watermark() {
    let mut f = Fixture::new();
    f.initial();
    second_song(&mut f);
    f.publish(vec![addition(EXTRA, LIST, SECOND, A).into()]);
    let mut p = pass(&f);
    let sql = rusqlite::Connection::open(f.dir.path().join("db")).unwrap();
    let applied = || {
        sql.query_row(
            "SELECT commit_seq FROM library_projection_watermarks",
            [],
            |r| r.get::<_, u64>(0),
        )
        .unwrap()
    };
    let before = applied();
    // The prior position is released first. Abort only when the second
    // member is about to occupy its final slot.
    sql.execute_batch(
        "CREATE TRIGGER fail_after_parking BEFORE INSERT ON playlist_songs
        WHEN NEW.position=1 AND EXISTS(SELECT 1 FROM playlist_songs WHERE position<>1)
        BEGIN SELECT RAISE(ABORT,'fault after releasing slot'); END;",
    )
    .unwrap();
    assert!(matches!(
        p.apply_next(&f.journal(), |g, m| f.receive(g, m)),
        Err(Error::Local(super::Error::LibrarySavedPending { .. }))
    ));
    assert_eq!(applied(), before);
    assert_eq!(members(&f, LIST), [(FIRST, LOCAL, 1)]);
    sql.execute_batch("DROP TRIGGER fail_after_parking")
        .unwrap();
    let p = pass(&f);
    assert_eq!(p.remaining(), 0);
    assert_eq!(applied(), before + 1);
    assert_eq!(members(&f, LIST), [(EXTRA, SECOND, 1), (FIRST, LOCAL, 2)]);
}

#[test]
fn interactive_removal_does_not_cover_a_later_unseen_addition() {
    use echo_core::application::playlist::durable::DurableLibraryEdits;
    use echo_core::domain::ids::SongId;
    let mut f = Fixture::new();
    f.initial();
    f.publish(vec![member(2).into()]);
    f.apply(&mut pass(&f));
    assert_eq!(members(&f, LIST), [(FIRST, LOCAL, 1)]);
    f.db.configure_library_control(std::sync::Arc::new(f.control.clone()));
    let edits = DurableLibraryEdits {
        control: &f.control,
        songs: &f.db,
        playlists: &f.db,
        unit: &f.db,
        device: f.db.current_device_id(),
    };
    edits
        .remove_playlist_song(
            f.root,
            PlaylistId::from_uuid(LIST),
            SongId::from_uuid(LOCAL),
        )
        .unwrap();
    f.db.flush_library_projection(f.root, std::time::Duration::from_secs(30))
        .unwrap();
    assert!(members(&f, LIST).is_empty());

    f.publish(vec![member(3).into()]);
    let mut p = pass(&f);
    f.apply(&mut p);
    let key = LocalKey {
        kind: RecordKind::PlaylistItem,
        id: FIRST,
    };
    let review = p.review_deletion(&f.journal(), key).unwrap();
    assert!(!review.changed());
    assert_eq!(review.observed.len(), 2);
    let p = p
        .publish_deletion(&f.journal(), &publisher(&f), key, None)
        .unwrap();
    assert!(!p.has_pending());
    assert_eq!(p.catalog().get(ObjectKey::of(&member(3))), Some(&member(3)));
    f.reopen();
    assert!(!pass(&f).has_pending());
    let Record::Member { member_id, .. } = member(3) else {
        unreachable!()
    };
    assert_eq!(members(&f, LIST), [(member_id, LOCAL, 3)]);
}
