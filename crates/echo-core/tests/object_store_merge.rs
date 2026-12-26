//! Shared catalog merge invariants and durable deletion scenarios.
#[path = "support/object_store_deletion.rs"]
mod deletion;
use echo_core::domain::object_store::merge::{
    merge_play_counts, merge_record, ordered_members, CountMerge, Field, PlayCounts,
};
use echo_core::domain::object_store::{Counter, Cover, Digest, Kind, ProtocolError, Record};
use uuid::Uuid;

const SONG: Uuid = Uuid::from_u128(1);
const LIST: Uuid = Uuid::from_u128(2);

const fn favorite(liked: bool) -> Record {
    Record::Favorite {
        song_id: SONG,
        liked,
    }
}

#[test]
fn no_action_differs_from_an_explicit_unlike() {
    let yes = favorite(true);
    let no = favorite(false);
    for (local, remote) in [(Some(&yes), None), (None, Some(&yes))] {
        let join = merge_record(None, local, remote).unwrap();
        assert_eq!(join.value.as_ref(), Some(&yes));
        assert!(join.conflict.is_none());
    }
    let conflict = merge_record(None, Some(&yes), Some(&no))
        .unwrap()
        .conflict
        .unwrap();
    assert_eq!(conflict.fields, [Field::Favorite]);
    assert_eq!(conflict.local.as_ref(), Some(&yes));
    assert_eq!(conflict.remote.as_ref(), Some(&no));
    let changed = merge_record(Some(&yes), Some(&no), Some(&yes)).unwrap();
    assert_eq!(changed.value, Some(no));
    assert!(changed.conflict.is_none());
}

fn overlay(title: Option<&str>, album: Option<&str>, lyrics: Option<&[u8]>) -> Record {
    Record::Overlay {
        song_id: SONG,
        title: title.map(str::to_owned),
        artist: None,
        album: album.map(str::to_owned),
        cover: None,
        lyrics: lyrics.map(Digest::of),
    }
}

#[test]
fn only_conflicting_fields_require_review_and_both_originals_survive() {
    let initial = overlay(Some("old"), None, Some(b"file"));
    let local = overlay(Some("A"), Some("album"), None);
    let remote = overlay(Some("B"), None, Some(b"file"));
    let merged = merge_record(Some(&initial), Some(&local), Some(&remote)).unwrap();
    assert_eq!(merged.value, Some(overlay(Some("B"), Some("album"), None)));
    let evidence = merged.conflict.unwrap();
    assert_eq!(evidence.fields, [Field::Title]);
    assert_eq!(evidence.base, Some(initial));
    assert_eq!(evidence.local, Some(local));
    assert_eq!(evidence.remote, Some(remote));

    let a = overlay(None, Some("album"), Some(b"one"));
    let b = overlay(Some("title"), None, Some(b"two"));
    let joined = merge_record(None, Some(&a), Some(&b)).unwrap();
    assert_eq!(
        joined.value,
        Some(overlay(Some("title"), Some("album"), Some(b"two")))
    );
    assert_eq!(joined.conflict.unwrap().fields, [Field::Lyrics]);
}

const fn member(id: u128, writer: u128, song: u128, append_key: u64) -> Record {
    Record::Member {
        playlist_id: LIST,
        member_id: Uuid::from_u128(id),
        writer_id: Uuid::from_u128(writer),
        song_id: Uuid::from_u128(song),
        append_key,
        added_at: Some(88),
    }
}

const fn deleted(target: Kind, id: Uuid) -> Record {
    Record::Tombstone {
        target,
        object_id: id,
        writer_id: Uuid::from_u128(6),
        deleted_version: 3,
    }
}

#[test]
fn three_clients_converge_by_append_writer_and_id_and_keep_duplicate_evidence() {
    let a = member(9, 2, 11, 20);
    let b = member(8, 1, 12, 20);
    let c = member(7, 1, 13, 20);
    let duplicate = member(6, 3, 13, 10);
    let removed = deleted(Kind::Member, Uuid::from_u128(6));
    for seen in [
        [&c, &a, &duplicate, &b, &c],
        [&a, &duplicate, &a, &b, &c],
        [&b, &b, &a, &c, &duplicate],
    ] {
        let view = ordered_members(LIST, seen).unwrap();
        assert_eq!(view.visible, [&duplicate, &b, &a]);
        assert_eq!(view.duplicates, [&c]);
        let replay = ordered_members(LIST, std::iter::once(&removed).chain(seen)).unwrap();
        assert_eq!(replay.visible, [&c, &b, &a]);
        assert!(replay.duplicates.is_empty());
    }
    let different = member(9, 2, 42, 20);
    assert_eq!(
        ordered_members(LIST, [&a, &different]),
        Err(ProtocolError::Identity)
    );
    let conflict = merge_record(Some(&a), Some(&different), Some(&a)).unwrap();
    assert_eq!(conflict.conflict.unwrap().fields, [Field::Member]);
}

const fn counter(author: u128, count: u64) -> Counter {
    Counter {
        writer_id: Uuid::from_u128(author),
        count,
    }
}
const fn stats(counters: Vec<Counter>) -> Record {
    Record::Statistics {
        song_id: SONG,
        counters,
    }
}

#[test]
fn counters_take_per_writer_max_even_when_both_replay_a_stale_baseline() {
    let a = stats(vec![counter(1, 5), counter(2, 6)]);
    let b = stats(vec![counter(1, 4), counter(3, 2)]);
    let c = stats(vec![counter(2, 7), counter(3, 1)]);
    let expected = stats(vec![counter(1, 5), counter(2, 7), counter(3, 2)]);
    for order in [[&a, &b, &c], [&b, &c, &a], [&c, &a, &b]] {
        let mut state = None;
        for record in order.into_iter().cycle().take(9) {
            let merge = merge_record(None, state.as_ref(), Some(record)).unwrap();
            assert!(merge.conflict.is_none());
            state = merge.value;
        }
        assert_eq!(state.as_ref(), Some(&expected));
    }
    let known = merge_record(Some(&expected), Some(&a), Some(&b)).unwrap();
    assert_eq!(known.value, Some(expected));
    assert_eq!(
        merge_play_counts(
            PlayCounts::Attributed(vec![counter(1, u64::MAX)]),
            PlayCounts::Attributed(vec![counter(2, 1)])
        ),
        Err(ProtocolError::Capacity)
    );
}

#[test]
fn an_unattributed_total_might_be_a_backup_and_is_never_added() {
    let local = PlayCounts::Unattributed(500);
    let remote = PlayCounts::Attributed(vec![counter(1, 500)]);
    assert_eq!(
        merge_play_counts(local.clone(), remote.clone()).unwrap(),
        CountMerge::Review { local, remote }
    );
}

#[test]
fn only_a_tombstone_removes_and_concurrent_work_is_never_silently_lost() {
    let old = favorite(true);
    let changed = favorite(false);
    let proof = deleted(Kind::Favorite, SONG);
    let missing = merge_record(Some(&old), None, None).unwrap();
    assert_eq!(missing.value.as_ref(), Some(&old));
    let clean = merge_record(Some(&old), Some(&proof), Some(&old)).unwrap();
    assert_eq!(clean.value.as_ref(), Some(&proof));
    assert!(clean.conflict.is_none());
    for (base, local, remote) in [
        (&old, &changed, &proof),
        (&old, &proof, &changed),
        (&proof, &old, &old),
    ] {
        let merged = merge_record(Some(base), Some(local), Some(remote)).unwrap();
        let conflict = merged.conflict.unwrap();
        assert_eq!(conflict.fields, [Field::Deletion]);
        assert_eq!(conflict.local.as_ref(), Some(local));
        assert_eq!(conflict.remote.as_ref(), Some(remote));
        if base == &proof || remote == &proof {
            assert_eq!(merged.value.as_ref(), Some(&proof));
        }
    }
    assert_eq!(
        merge_record(None, Some(&proof), Some(&deleted(Kind::Song, SONG))),
        Err(ProtocolError::Identity)
    );
}

#[test]
fn independent_playlist_changes_merge_and_cover_clear_is_a_real_value() {
    let playlist = |name: &str, cover: Option<Digest>| Record::Playlist {
        playlist_id: LIST,
        name: name.into(),
        created_at: Some(43),
        cover,
    };
    let a = playlist("old", None);
    let b = playlist("new", None);
    let c = playlist("old", Some(Digest::of(b"photo")));
    let merged = merge_record(Some(&a), Some(&b), Some(&c)).unwrap();
    assert_eq!(
        merged.value,
        Some(playlist("new", Some(Digest::of(b"photo"))))
    );
    assert!(merged.conflict.is_none());
    let artist = |cover| Record::ArtistCover {
        library_id: LIST,
        artist_key: "artist".to_owned(),
        cover,
    };
    let set = artist(Cover::Set {
        image: Digest::of(b"photo"),
    });
    let clear = artist(Cover::Clear {});
    let joined = merge_record(None, Some(&set), Some(&clear)).unwrap();
    assert_eq!(joined.conflict.unwrap().fields, [Field::Cover]);
    let merged = merge_record(Some(&set), Some(&clear), Some(&set)).unwrap();
    assert_eq!(merged.value, Some(clear));
    assert!(merged.conflict.is_none());
}

#[test]
fn independent_libraries_keep_shared_logical_path_and_original_time_at_join() {
    let song = |path: &str, added_at| Record::Song {
        song_id: SONG,
        audio: Digest::of(b"same audio"),
        path: path.parse().unwrap(),
        added_at,
        title: None,
        artist: None,
        album: None,
        cover: None,
        lyrics: None,
    };
    let local = song("local.flac", 27);
    let shared = song("shared.flac", 17);
    let joined = merge_record(None, Some(&local), Some(&shared)).unwrap();
    assert_eq!(joined.value.as_ref(), Some(&shared));
    assert!(joined.conflict.is_none());
    let renamed = song("updated.flac", 17);
    let changed = merge_record(Some(&shared), Some(&renamed), Some(&shared)).unwrap();
    assert_eq!(changed.value, Some(renamed));
    assert!(changed.conflict.is_none());
}
