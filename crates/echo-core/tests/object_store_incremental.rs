//! OS-09. Observe, apply, publish and finish are independent durable steps.
#[path = "support/object_store_incremental.rs"]
mod fixture;
#[path = "support/object_store.rs"]
mod memory;
use echo_core::application::object_store::{
    incremental::Incremental, publication::Publisher, Change, ObjectKey,
};
use echo_core::application::ports::{object_store::VersionStore, ControlPlanePort};
use echo_core::domain::library::{durability::ChangeOrigin, PortableRecord};
use echo_core::domain::object_store::{journal::LocalKey, Digest, Kind, Record, ResourceKind};
use fixture::{list, member, resource, song, Fixture};
use std::collections::BTreeSet;
use uuid::Uuid;
const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const LOCAL: Uuid = Uuid::from_u128(3);
const SONG: Uuid = Uuid::from_u128(4);
const LIST: Uuid = Uuid::from_u128(5);

#[test]
fn jumps_v100_to_v105_after_old_member_pages_are_collected() {
    let mut f = Fixture::new();
    let old = f.initial();
    let before = old.state().ranges.clone();
    drop(old);
    for i in 2..=6 {
        f.publish(vec![member(i).into()]);
    }
    f.reopen();
    let (heads, pages, writes) = f.io();
    let mut pass = Incremental::open(&f.journal(), &f.store).unwrap();
    assert_eq!(f.io(), (heads + 1, pages + 2, writes));
    assert_eq!(pass.state().frontier.observed, 105);
    assert_eq!(pass.state().frontier.complete, Some(100));
    assert_eq!(pass.remaining(), 1);
    let updated = pass.incoming().unwrap().unwrap().records;
    assert_eq!(updated.len(), 5);
    assert!((2..=6).all(|i| updated.contains(&member(i))));
    assert!(!pass.finish(&f.journal(), &f.store, true).unwrap());
    assert!(f.apply(&mut pass).is_empty());
    for (key, applied) in before {
        if key.0 != Kind::Member {
            assert_eq!(pass.state().ranges[&key], applied);
        }
    }
    assert!(pass.finish(&f.journal(), &f.store, true).unwrap());
    assert_eq!(pass.state().frontier.complete, Some(105));
    assert!(pass.state().candidates.is_empty());
    let replay = f.control.durability().unwrap().recover(f.root).unwrap();
    let applied = replay
        .commits
        .iter()
        .rev()
        .find(|c| !c.batch.records.is_empty())
        .unwrap();
    assert_eq!(applied.batch.origin, ChangeOrigin::Remote);
    assert_eq!(applied.batch.records.len(), 5);
    // The original five confirmations and range receipts remain bounded.
    // One additional per-list fact keeps all five non-winning additions.
    let views = applied
        .batch
        .state
        .iter()
        .filter(|s| s.payload.try_value().expect("payload")["body"]["fact"] == "playlist_view")
        .count();
    assert_eq!(views, 1);
    assert_eq!(pass.state().playlists[&LIST].hidden.len(), 5);
    assert!(applied.batch.state.len() - views <= 7);
    assert!(applied.batch.records.iter().all(|e|matches!(e.record(),PortableRecord::PlaylistItem(r) if r.song_uuid==LOCAL && r.position>1)));
}

#[test]
fn unchanged_head_still_sends_a_local_rename_then_reuses_the_warm_tree() {
    let f = Fixture::new();
    let pass = f.initial();
    let mut edit = f.batch(vec![f.playlist("offline")]);
    edit.origin = ChangeOrigin::LocalEdit;
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &edit)
        .unwrap();
    let (heads, pages, writes) = f.io();
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert_eq!(f.io(), (heads + 1, pages, writes));
    assert!(pass.has_pending());
    let key = LocalKey::of(edit.records[0].record());
    pass.admit(&f.journal(), key, |value, _| match value {
        PortableRecord::Playlist(p) => Ok(list(&p.display_name)),
        _ => panic!("playlist expected"),
    })
    .unwrap();
    let op = &pass.state().writer.pending()[0];
    assert_eq!(op.base, Some(list("before")));
    let id = op.operation_id;
    let publisher = Publisher {
        installation: f.journal().installation,
        store: &f.store,
        writer_id: A,
    };
    let mut pass = pass.publish(&f.journal(), &publisher, &[id]).unwrap();
    assert!(!pass.has_pending());
    assert_eq!(
        pass.catalog().get(ObjectKey::uuid(Kind::Playlist, LIST)),
        Some(&list("offline"))
    );
    assert_eq!(f.io().1, pages);
    assert_eq!(f.io().2, writes + 2);
    assert!(pass.finish(&f.journal(), &f.store, true).unwrap());
    let durable = f.control.durability().unwrap();
    let directory = durable.persisted_head_sequence(f.root).unwrap();
    let (heads, pages, writes) = f.io();
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert!(pass.finish(&f.journal(), &f.store, true).unwrap());
    assert_eq!(f.io(), (heads + 1, pages, writes));
    assert_eq!(durable.persisted_head_sequence(f.root).unwrap(), directory);
}

#[test]
fn interrupted_apply_skips_the_accepted_page_even_after_losing_sqlite() {
    let mut f = Fixture::new();
    let pass = f.initial();
    f.publish(vec![list("other").into(), member(2).into()]);
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert_eq!(pass.remaining(), 2);
    assert!(pass
        .apply_next(&f.journal(), |_, _| Ok(Some(f.batch(vec![]))))
        .is_err());
    assert_eq!(pass.remaining(), 2);
    assert!(pass
        .apply_next(&f.journal(), |g, m| f.receive(g, m))
        .unwrap());
    assert!(!pass.apply_next(&f.journal(), |_, _| Ok(None)).unwrap());
    assert_eq!(pass.state().frontier.complete, Some(100));
    drop(pass);
    f.reopen();
    let (heads, pages, writes) = f.io();
    let mut pass = Incremental::open(&f.journal(), &f.store).unwrap();
    assert_eq!(f.io(), (heads + 1, pages + 2, writes));
    assert_eq!(pass.incoming().unwrap().unwrap().kind, Kind::Member);
    assert!(f.apply(&mut pass).is_empty());
    assert!(!pass.finish(&f.journal(), &f.store, false).unwrap());
    assert!(pass.finish(&f.journal(), &f.store, true).unwrap());
    assert_eq!(pass.state().frontier.complete, Some(101));
}

#[test]
fn lyrics_only_rename_and_external_tags_require_only_the_new_originals() {
    let mut f = Fixture::new();
    let pass = f.initial();
    let space = pass.catalog().snapshot().head.resource_space_id;
    let audio = Digest::of(b"audio");
    let lyrics = Digest::of(b"words");
    f.publish(vec![
        resource(space, lyrics, ResourceKind::Lyrics).into(),
        song(audio, "song.flac", Some(lyrics)).into(),
    ]);
    let (_, start, _) = f.io();
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert_eq!(f.io().1 - start, 4);
    assert_eq!(f.apply(&mut pass), BTreeSet::from([lyrics]));
    let renamed = song(audio, "renamed.flac", Some(lyrics));
    f.publish(vec![renamed.into()]);
    let (_, start, _) = f.io();
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert_eq!(f.io().1 - start, 2);
    assert!(f.apply(&mut pass).is_empty());
    let changed = Digest::of(b"new tags");
    let mut tagged = song(changed, "renamed.flac", Some(lyrics));
    if let Record::Song { title, .. } = &mut tagged {
        *title = Some("tagged".into());
    }
    f.publish(vec![
        Change::Remove(ObjectKey::resource(audio)),
        resource(space, changed, ResourceKind::Audio).into(),
        tagged.clone().into(),
    ]);
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert_eq!(f.apply(&mut pass), BTreeSet::from([changed]));
    assert_eq!(
        pass.catalog().get(ObjectKey::uuid(Kind::Song, SONG)),
        Some(&tagged)
    );
    assert_eq!(pass.identities().by_local(LOCAL).unwrap().shared, SONG);
    assert!(pass.finish(&f.journal(), &f.store, true).unwrap());
    f.reopen();
    let (heads, pages, writes) = f.io();
    let restored = Incremental::open(&f.journal(), &f.store).unwrap();
    assert_eq!(f.io(), (heads + 1, pages, writes));
    assert!(!restored.has_pending());
}

#[test]
fn new_lyrics_merge_with_a_local_rename_before_the_outgoing_page_is_staged() {
    let mut f = Fixture::new();
    let pass = f.initial();
    let space = pass.catalog().snapshot().head.resource_space_id;
    let audio = Digest::of(b"audio");
    let lyrics = Digest::of(b"words");
    let renamed = f.portable_song(audio, "local.flac");
    let key = LocalKey::of(&renamed);
    let mut edit = f.batch(vec![renamed]);
    edit.origin = ChangeOrigin::Scan;
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &edit)
        .unwrap();
    f.publish(vec![
        resource(space, lyrics, ResourceKind::Lyrics).into(),
        song(audio, "song.flac", Some(lyrics)).into(),
    ]);
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    pass.admit(&f.journal(), key, |value, _| {
        assert!(matches!(value, PortableRecord::Song(s) if s.song_uuid==LOCAL));
        let mut local = song(audio, "local.flac", None);
        if let Record::Song { song_id, .. } = &mut local {
            *song_id = LOCAL;
        }
        Ok(local)
    })
    .unwrap();
    let op = &pass.state().writer.pending()[0];
    assert_eq!(op.base, Some(song(audio, "song.flac", None)));
    let id = op.operation_id;
    let expected = song(audio, "local.flac", Some(lyrics));
    while pass
        .apply_next(&f.journal(), |group, map| {
            if group.kind == Kind::Song {
                assert_eq!(group.records, vec![expected.clone()]);
            }
            f.receive(group, map)
        })
        .unwrap()
    {}
    let (_, pages, writes) = f.io();
    let publisher = Publisher {
        installation: f.journal().installation,
        store: &f.store,
        writer_id: A,
    };
    let pass = pass.publish(&f.journal(), &publisher, &[id]).unwrap();
    assert_eq!(f.io().1, pages);
    assert_eq!(f.io().2, writes + 2);
    assert_eq!(
        pass.catalog().get(ObjectKey::uuid(Kind::Song, SONG)),
        Some(&expected)
    );
    assert!(pass.state().writer.pending().is_empty());
}

#[test]
fn local_edit_during_receive_stops_the_stale_range_and_replay_shows_the_conflict() {
    let mut f = Fixture::new();
    let pass = f.initial();
    f.publish(vec![list("remote").into()]);
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    let mut edit = f.batch(vec![f.playlist("local")]);
    edit.origin = ChangeOrigin::LocalEdit;
    let key = LocalKey::of(edit.records[0].record());
    assert!(pass
        .apply_next(&f.journal(), |g, m| {
            f.control.durability().unwrap().commit(f.root, &edit)?;
            f.receive(g, m)
        })
        .is_err());
    assert_eq!(pass.remaining(), 1);
    let mut restored = Incremental::open(&f.journal(), &f.store).unwrap();
    assert_eq!(restored.state().frontier.complete, Some(100));
    restored
        .admit(&f.journal(), key, |_, _| Ok(list("local")))
        .unwrap();
    assert!(matches!(
        restored.incoming(),
        Err(
            echo_core::application::object_store::incremental::Error::Publish(
                echo_core::application::object_store::publication::PublishError::Conflict(_)
            )
        )
    ));
    assert_eq!(restored.remaining(), 1);
    assert_eq!(restored.state().writer.pending()[0].local, list("local"));
}

#[test]
fn a_lost_confirmed_value_triggers_full_comparison_without_an_inferred_removal() {
    use echo_core::domain::object_store::journal::{Body, Fact};
    let f = Fixture::new();
    let pass = f.initial();
    let mut damaged = f.batch(vec![]);
    let key = ObjectKey::uuid(Kind::Playlist, LIST);
    damaged
        .state
        .push(Fact::change(f.scope, Body::Confirmed { key, value: None }).unwrap());
    let durable = f.control.durability().unwrap();
    durable.commit(f.root, &damaged).unwrap();
    let seq = durable.persisted_head_sequence(f.root).unwrap();
    let (_, start, _) = f.io();
    let Err(echo_core::application::object_store::incremental::Error::Review(review)) =
        Incremental::open(&f.journal(), &f.store)
    else {
        panic!("a missing baseline must stop incremental apply")
    };
    assert_eq!(review.0.get(key), pass.catalog().get(key));
    assert_eq!(f.io().1 - start, 8);
    assert_eq!(durable.persisted_head_sequence(f.root).unwrap(), seq);
}

#[test]
fn unknown_put_is_reconciled_from_the_receipt_without_echoing_the_same_local_edit() {
    let mut f = Fixture::new();
    let pass = f.initial();
    let mut edit = f.batch(vec![f.playlist("lost response")]);
    edit.origin = ChangeOrigin::LocalEdit;
    let key = LocalKey::of(edit.records[0].record());
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &edit)
        .unwrap();
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    pass.admit(&f.journal(), key, |_, _| Ok(list("lost response")))
        .unwrap();
    let id = pass.state().writer.pending()[0].operation_id;
    let publisher = Publisher {
        installation: f.journal().installation,
        store: &f.store,
        writer_id: A,
    };
    f.store.0.lock().unwrap().lose_response = true;
    assert!(pass.publish(&f.journal(), &publisher, &[id]).is_err());
    let before = f.store.0.lock().unwrap().publications;
    f.reopen();
    let mut pass = Incremental::open(&f.journal(), &f.store).unwrap();
    assert_eq!(pass.state().writer.last().unwrap().batch_id, 1);
    assert!(!pass.has_pending());
    assert!(pass.finish(&f.journal(), &f.store, true).unwrap());
    assert_eq!(f.store.0.lock().unwrap().publications, before);
    let (_, pages, _) = f.io();
    assert!(!Incremental::open(&f.journal(), &f.store)
        .unwrap()
        .has_pending());
    assert_eq!(f.io().1, pages);
}

#[test]
fn failed_sql_apply_restores_the_accepted_range_before_continuing_the_same_head() {
    let mut f = Fixture::new();
    let pass = f.initial();
    f.publish(vec![list("saved").into(), member(2).into()]);
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    let key = ObjectKey::uuid(Kind::Playlist, LIST);
    assert_eq!(pass.confirmed(key), Some(&list("before")));
    assert_eq!(pass.catalog().get(key), Some(&list("saved")));
    let sql = rusqlite::Connection::open(f.dir.path().join("db")).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER stop_projection BEFORE INSERT ON library_recovery_records
        WHEN json_extract(NEW.envelope_json,'$.payload.body.fact')='confirmed'
        BEGIN SELECT RAISE(ABORT, 'simulated'); END;",
    )
    .unwrap();
    let error = pass
        .apply_next(&f.journal(), |g, m| f.receive(g, m))
        .unwrap_err();
    assert!(matches!(
        error,
        echo_core::application::object_store::incremental::Error::Local(
            echo_core::error::Error::LibrarySavedPending { .. }
        )
    ));
    assert!(!pass.finish(&f.journal(), &f.store, true).unwrap());
    sql.execute_batch("DROP TRIGGER stop_projection").unwrap();
    let (heads, pages, writes) = f.io();
    let mut restored = Incremental::open(&f.journal(), &f.store).unwrap();
    assert_eq!(f.io(), (heads + 1, pages + 2, writes));
    assert_eq!(restored.confirmed(key), Some(&list("saved")));
    assert_eq!(restored.remaining(), 1);
    assert_eq!(restored.incoming().unwrap().unwrap().kind, Kind::Member);
    assert_eq!(restored.state().frontier.complete, Some(100));
    assert!(f.apply(&mut restored).is_empty());
    assert!(restored.finish(&f.journal(), &f.store, true).unwrap());
}
