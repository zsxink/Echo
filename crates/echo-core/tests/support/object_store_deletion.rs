//! OS-03/04 T13. Actual directory receipts, projection rebuilds and conditional roots.
#[path = "object_store_incremental.rs"]
mod fixture;
#[path = "object_store.rs"]
mod memory;
use echo_core::application::object_store::{
    incremental::{Error, Incremental},
    publication::Publisher,
    Catalog, ObjectKey,
};
use echo_core::application::ports::{
    object_store::VersionStore, ControlPlanePort, DeviceIdProvider,
};
use echo_core::domain::ids::{Revision, SongId};
use echo_core::domain::library::{
    durability::{ChangeOrigin, DurableStateChange, StateKind},
    HybridLogicalClock, PortableRecord, RecordKind, TombstoneRecord,
};
use echo_core::domain::object_store::{journal::LocalKey, Digest, Kind, Record, ResourceKind};
use echo_core::domain::sync::{
    DeleteIntentAction, DeleteIntentState, LocalDeleteIntent, ObjectKey as SyncKey,
};
use fixture::{member, resource, song, Fixture};
use uuid::Uuid;
const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const LOCAL: Uuid = Uuid::from_u128(3);
const SONG: Uuid = Uuid::from_u128(4);
const LIST: Uuid = Uuid::from_u128(5);
const TRACK: LocalKey = LocalKey {
    kind: RecordKind::Song,
    id: LOCAL,
};
const PLAYLIST: LocalKey = LocalKey {
    kind: RecordKind::Playlist,
    id: LIST,
};

fn publisher(f: &Fixture) -> Publisher<'_> {
    Publisher {
        installation: f.journal().installation,
        store: &f.store,
        writer_id: A,
    }
}
fn pass(f: &Fixture) -> Incremental {
    Incremental::open(&f.journal(), &f.store).unwrap()
}
fn tombstone(f: &Fixture, key: LocalKey) -> PortableRecord {
    PortableRecord::Tombstone(TombstoneRecord {
        object_uuid: key.id,
        deleted_kind: key.kind,
        revision: Revision::from_u64(2),
        updated_by_device_id: f.db.current_device_id(),
        hlc: HybridLogicalClock::new(2, 0),
    })
}
fn commit(f: &Fixture, intent: &LocalDeleteIntent) {
    let mut b = f.batch(if intent.state == DeleteIntentState::Finalized {
        vec![tombstone(f, TRACK)]
    } else {
        vec![]
    });
    b.origin = ChangeOrigin::LocalEdit;
    b.state.push(DurableStateChange::new(
        StateKind::DeleteIntent,
        intent.intent_id.as_uuid(),
        serde_json::to_value(intent).unwrap(),
    ));
    let d = f.control.durability().unwrap();
    d.commit(f.root, &b).unwrap();
    d.commit(f.root, &b).unwrap();
}
fn begin(f: &Fixture) -> LocalDeleteIntent {
    let intent = LocalDeleteIntent::begin(SyncKey::Song(SongId::from_uuid(LOCAL)), 100).unwrap();
    commit(f, &intent);
    intent
}
fn finalize(f: &Fixture, mut intent: LocalDeleteIntent) {
    intent
        .resolve(DeleteIntentAction::DeadlineReached, intent.undo_deadline_ms)
        .unwrap();
    commit(f, &intent);
}

fn lyrics(f: &mut Fixture, bytes: &[u8]) -> Digest {
    let hash = Digest::of(bytes);
    let space = f.remote.snapshot().head.resource_space_id;
    f.publish(vec![
        song(Digest::of(b"audio"), "song.flac", Some(hash)).into(),
        resource(space, hash, ResourceKind::Lyrics).into(),
    ]);
    hash
}

#[test]
fn undo_replays_held_changes_after_rebuild_without_publishing() {
    let mut f = Fixture::new();
    f.initial();
    let mut intent = begin(&f);
    f.publish(vec![member(2).into()]);
    let hash = lyrics(&mut f, b"new lyrics");
    let mut sync = pass(&f);
    assert!(sync.review_deletion(&f.journal(), TRACK).is_err());
    f.apply(&mut sync);
    let held = &sync.state().deletions[&TRACK].held;
    assert!(held.contains(&member(2)));
    assert!(held.contains(&song(Digest::of(b"audio"), "song.flac", Some(hash))));
    let writes = f.io().2;
    intent.resolve(DeleteIntentAction::Undo, 101).unwrap();
    commit(&f, &intent);
    f.reopen();
    let mut sync = pass(&f);
    assert_eq!(sync.incoming().unwrap().unwrap().records.len(), 2);
    f.apply(&mut sync);
    assert!(!sync.has_pending());
    assert_eq!(sync.catalog().snapshot().head.version, 102);
    assert_eq!(sync.catalog().snapshot().head.receipts.len(), 1);
    assert!(sync.state().deletions.is_empty());
    assert_eq!(f.io().2, writes);
}

#[test]
fn edits_first_require_fresh_review_and_one_cascade_even_after_lost_response() {
    let mut f = Fixture::new();
    f.initial();
    let intent = begin(&f);
    finalize(&f, intent);
    f.publish(vec![member(2).into()]);
    let mut sync = pass(&f);
    f.apply(&mut sync);
    let review = sync.review_deletion(&f.journal(), TRACK).unwrap();
    assert!(review.changed() && review.current.contains(&member(2)));
    assert!(matches!(
        sync.publish_deletion(&f.journal(), &publisher(&f), TRACK, None),
        Err(Error::DeletionChanged(_))
    ));
    let hash = lyrics(&mut f, b"replacement");
    let mut sync = pass(&f);
    f.apply(&mut sync);
    assert!(matches!(
        sync.publish_deletion(&f.journal(), &publisher(&f), TRACK, Some(&review)),
        Err(Error::DeletionChanged(_))
    ));
    let sync = pass(&f);
    let review = sync.review_deletion(&f.journal(), TRACK).unwrap();
    assert!(review
        .current
        .contains(&song(Digest::of(b"audio"), "song.flac", Some(hash))));
    f.store.0.lock().unwrap().lose_response = true;
    assert!(sync
        .publish_deletion(&f.journal(), &publisher(&f), TRACK, Some(&review))
        .is_err());
    f.reopen();
    let sync = pass(&f);
    assert!(!sync.has_pending());
    let tree = Catalog::load(&f.store).unwrap();
    assert_eq!(tree.snapshot().head.version, 103);
    assert!(tree.get(ObjectKey::uuid(Kind::Playlist, LIST)).is_some());
    for key in [
        ObjectKey::uuid(Kind::Song, SONG),
        ObjectKey::of(&member(1)),
        ObjectKey::of(&member(2)),
        ObjectKey::resource(hash),
        ObjectKey::resource(Digest::of(b"audio")),
    ] {
        assert!(tree.get(key).is_none());
    }
    assert!(tree
        .get(ObjectKey::of(&Record::Tombstone {
            target: Kind::Song,
            object_id: SONG,
            writer_id: A,
            deleted_version: 103
        }))
        .is_some());
}

#[test]
fn playlist_cascade_keeps_song_and_audio() {
    let mut f = Fixture::new();
    f.initial();
    let mut b = f.batch(vec![
        tombstone(&f, PLAYLIST),
        tombstone(
            &f,
            LocalKey {
                kind: RecordKind::PlaylistItem,
                id: Uuid::from_u128(7),
            },
        ),
    ]);
    b.origin = ChangeOrigin::LocalEdit;
    f.control.durability().unwrap().commit(f.root, &b).unwrap();
    f.publish(vec![member(2).into()]);
    let mut sync = pass(&f);
    f.apply(&mut sync);
    let review = sync.review_deletion(&f.journal(), PLAYLIST).unwrap();
    assert!(review.changed());
    let sync = sync
        .publish_deletion(&f.journal(), &publisher(&f), PLAYLIST, Some(&review))
        .unwrap();
    assert!(!sync.has_pending());
    let tree = Catalog::load(&f.store).unwrap();
    assert!(tree.get(ObjectKey::uuid(Kind::Song, SONG)).is_some());
    assert!(tree
        .get(ObjectKey::resource(Digest::of(b"audio")))
        .is_some());
    assert!(tree.get(ObjectKey::uuid(Kind::Playlist, LIST)).is_none());
    for i in 1..=2 {
        assert!(tree.get(ObjectKey::of(&member(i))).is_none());
    }
}

#[test]
fn case_only_rename_is_a_change_and_keep_remote_restores_relationships() {
    let mut f = Fixture::new();
    f.initial();
    finalize(&f, begin(&f));
    f.publish(vec![song(Digest::of(b"audio"), "SONG.flac", None).into()]);
    let mut sync = pass(&f);
    f.apply(&mut sync);
    let review = sync.review_deletion(&f.journal(), TRACK).unwrap();
    assert!(review.changed());
    sync.keep_remote(&f.journal(), &publisher(&f), &review, |incoming, map| {
        assert!(incoming.records.contains(&member(1)));
        assert!(incoming.originals.contains(&Digest::of(b"audio")));
        f.receive(incoming, map)
    })
    .unwrap();
    f.reopen();
    assert!(!pass(&f).has_pending());
    assert_eq!(f.remote.snapshot().head.version, 101);
}

#[test]
fn held_member_removed_before_undo_is_not_resurrected() {
    let mut f = Fixture::new();
    f.initial();
    let mut intent = begin(&f);
    f.publish(vec![member(2).into()]);
    f.apply(&mut pass(&f));
    let Record::Member { member_id, .. } = member(2) else {
        unreachable!()
    };
    let marker = Record::Tombstone {
        target: Kind::Member,
        object_id: member_id,
        writer_id: B,
        deleted_version: 102,
    };
    f.publish(vec![
        echo_core::application::object_store::Change::Remove(ObjectKey::of(&member(2))),
        marker.clone().into(),
    ]);
    f.apply(&mut pass(&f));
    intent.resolve(DeleteIntentAction::Undo, 101).unwrap();
    commit(&f, &intent);
    assert_eq!(pass(&f).incoming().unwrap().unwrap().records, vec![marker]);
}

#[test]
fn deletion_first_retains_stale_lyrics_and_member_and_never_recreates_identity() {
    use echo_core::domain::object_store::writer::Intent;
    let f = Fixture::new();
    f.initial();
    finalize(&f, begin(&f));
    let sync = pass(&f)
        .publish_deletion(&f.journal(), &publisher(&f), TRACK, None)
        .unwrap();
    let mut state = sync.state().clone();
    let mut writer = state.writer.clone();
    let old = song(Digest::of(b"audio"), "song.flac", None);
    let edited = song(
        Digest::of(b"audio"),
        "song.flac",
        Some(Digest::of(b"old offline lyrics")),
    );
    let changes = [
        Intent {
            operation_id: Uuid::new_v4(),
            base: Some(old),
            local: edited,
        },
        Intent {
            operation_id: Uuid::new_v4(),
            base: None,
            local: member(2),
        },
    ];
    for op in &changes {
        writer.queue(op.clone()).unwrap();
    }
    f.journal().save_writer(&mut state, &writer).unwrap();
    let sync = pass(&f)
        .publish_ready(&f.journal(), &publisher(&f), |_| panic!("no upload"))
        .unwrap();
    for op in &changes {
        assert!(sync.state().writer.pending().contains(op));
    }
    assert_eq!(sync.catalog().snapshot().head.version, 101);
    assert!(sync
        .catalog()
        .get(ObjectKey::uuid(Kind::Song, SONG))
        .is_none());
    assert!(sync.catalog().get(ObjectKey::of(&member(2))).is_none());
}

#[test]
fn deletion_preserves_a_cover_still_referenced_by_a_playlist() {
    let mut f = Fixture::new();
    f.initial();
    let digest = Digest::of(b"cover");
    let mut artwork = resource(
        f.remote.snapshot().head.resource_space_id,
        digest,
        ResourceKind::Image,
    );
    if let Record::Resource { resource } = &mut artwork {
        resource.mime = "image/png".into();
    }
    let mut track = song(Digest::of(b"audio"), "song.flac", None);
    if let Record::Song { cover, .. } = &mut track {
        *cover = Some(digest);
    }
    let mut list = fixture::list("before");
    if let Record::Playlist { cover, .. } = &mut list {
        *cover = Some(digest);
    }
    f.publish(vec![artwork.clone().into(), track.into(), list.into()]);
    f.apply(&mut pass(&f));
    finalize(&f, begin(&f));
    let sync = pass(&f)
        .publish_deletion(&f.journal(), &publisher(&f), TRACK, None)
        .unwrap();
    assert_eq!(
        sync.catalog().get(ObjectKey::resource(digest)),
        Some(&artwork)
    );
    assert!(sync
        .catalog()
        .get(ObjectKey::resource(Digest::of(b"audio")))
        .is_none());
}

use echo_core::application::ports::object_store::{Condition, Snapshot, StoreError, StoreResult};
use echo_core::domain::object_store::{Head, Outcome, PageRef};

struct Interrupted<'a>(&'a memory::MemoryStore);
impl VersionStore for Interrupted<'_> {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        self.0.head(known)
    }
    fn publish(&self, _: Condition<'_>, _: &Head) -> StoreResult<String> {
        Err(StoreError::Unknown)
    }
    fn page(&self, r: &PageRef) -> StoreResult<Vec<u8>> {
        self.0.page(r)
    }
    fn create_page(&self, r: &PageRef, b: &[u8]) -> StoreResult<()> {
        self.0.create_page(r, b)
    }
}

#[test]
fn lost_race_fences_old_batch_and_rechecks_membership() {
    use echo_core::application::object_store::publication::{Goal, Progress};
    let mut f = Fixture::new();
    f.initial();
    finalize(&f, begin(&f));
    let sync = pass(&f);
    let approval = sync.review_deletion(&f.journal(), TRACK).unwrap();
    let interrupted = Publisher {
        installation: f.journal().installation,
        store: &Interrupted(&f.store),
        writer_id: A,
    };
    assert!(sync
        .publish_deletion(&f.journal(), &interrupted, TRACK, Some(&approval))
        .is_err());
    f.publish(vec![member(2).into()]);
    f.reopen();
    let (mut sync, progress) = pass(&f)
        .resume(&f.journal(), &publisher(&f), Goal::Apply, |_| Ok(()))
        .unwrap();
    assert!(matches!(progress,Progress::Confirmed(r) if r.result==Outcome::NotApplied));
    assert!(sync.state().writer.pending().is_empty());
    assert!(sync.catalog().get(ObjectKey::of(&member(2))).is_some());
    f.apply(&mut sync);
    assert!(matches!(
        sync.publish_deletion(&f.journal(), &publisher(&f), TRACK, Some(&approval)),
        Err(Error::DeletionChanged(_))
    ));
    let sync = pass(&f);
    let review = sync.review_deletion(&f.journal(), TRACK).unwrap();
    let sync = sync
        .publish_deletion(&f.journal(), &publisher(&f), TRACK, Some(&review))
        .unwrap();
    assert_eq!(sync.state().writer.last().unwrap().batch_id, 2);
    assert!(!sync.has_pending());
}

#[test]
fn inherited_deletion_receipt_does_not_acknowledge_a_later_playlist_edit() {
    let mut f = Fixture::new();
    f.initial();
    finalize(&f, begin(&f));
    f.store.0.lock().unwrap().lose_response = true;
    assert!(pass(&f)
        .publish_deletion(&f.journal(), &publisher(&f), TRACK, None)
        .is_err());
    f.remote.refresh(&f.store).unwrap();
    f.publish(vec![fixture::list("later edit").into()]);
    f.reopen();
    let mut sync = pass(&f);
    assert!(sync.state().deletions.is_empty());
    assert_eq!(
        sync.incoming().unwrap().unwrap().records,
        vec![fixture::list("later edit")]
    );
    f.apply(&mut sync);
    assert!(!sync.has_pending());
}

#[test]
fn keep_remote_restores_tombstoned_song_with_a_newer_revision_and_readable_manifest() {
    use echo_core::application::object_store::identity::Evidence;
    use echo_core::application::object_store::join::LocalManifest;

    let mut f = Fixture::new();
    f.initial();
    finalize(&f, begin(&f));
    let mut sync = pass(&f);
    let review = sync.review_deletion(&f.journal(), TRACK).unwrap();
    let state = sync.state().clone();
    let catalog = Catalog::load(&f.store).unwrap();
    sync.keep_remote(&f.journal(), &publisher(&f), &review, |incoming, map| {
        Incremental::restore_batch_with(
            &f.journal(),
            incoming,
            f.db.current_device_id(),
            map,
            &state,
            &catalog,
        )
        .map_err(|_| echo_core::error::Error::conflict("restore translation failed"))
    })
    .unwrap();
    f.reopen();
    let replay = f.control.durability().unwrap().recover(f.root).unwrap();
    let manifest = LocalManifest::read(&replay, &Evidence::default()).unwrap();
    assert!(manifest.songs.contains_key(&TRACK.id));
    assert!(!manifest.deleted_songs.contains(&TRACK.id));
}

#[path = "object_store_restore.rs"]
mod restore;
