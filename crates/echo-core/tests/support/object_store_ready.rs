//! T09 uses the real directory, disposable SQL projection and conditional remote.
#[path = "object_store_incremental.rs"]
mod fixture;
use super::{
    memory, Condition, Digest, Goal, Head, Kind, ObjectKey, Outcome, PageRef, Progress, Publisher,
    Record, Snapshot, StoreError, StoreResult, Uuid, VersionStore, A, B, LIST, SONG,
};
use echo_core::application::object_store::{
    identity::{Choice, Evidence},
    incremental::{Error, Incremental, OriginalStatus},
};
use echo_core::application::ports::{
    object_store::{ContentStore, Start},
    ControlPlanePort, DeviceIdProvider,
};
use echo_core::domain::ids::Revision;
use echo_core::domain::library::{
    durability::ChangeOrigin, FavoriteRecord, HybridLogicalClock, PlaylistItemRecord,
    PortableRecord,
};
use echo_core::domain::object_store::{identity::Audio, journal::LocalKey, Resource};
use fixture::Fixture;
use std::collections::BTreeSet;
use std::io::Read;

const LOCAL: Uuid = Uuid::from_u128(61);
const NEW: Uuid = Uuid::from_u128(62);
const SHARED: Uuid = Uuid::from_u128(63);
const MEMBER: Uuid = Uuid::from_u128(64);
const AUDIO: &[u8] = b"new audio";

fn publisher(f: &Fixture) -> Publisher<'_> {
    Publisher {
        installation: f.journal().installation,
        store: &f.store,
        writer_id: A,
    }
}

fn edit(f: &Fixture, records: Vec<PortableRecord>) -> Uuid {
    let mut batch = f.batch(records);
    batch.origin = ChangeOrigin::LocalEdit;
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &batch)
        .unwrap();
    batch.operation_id
}

fn favorite(f: &Fixture, liked: bool) -> PortableRecord {
    PortableRecord::Favorite(FavoriteRecord {
        song_uuid: LOCAL,
        revision: Revision::INITIAL,
        updated_by_device_id: f.db.current_device_id(),
        hlc: HybridLogicalClock::new(1, 0),
        is_favorite: liked,
        favorited_at: liked.then_some(1),
    })
}

fn member(f: &Fixture) -> PortableRecord {
    PortableRecord::PlaylistItem(PlaylistItemRecord {
        item_uuid: MEMBER,
        revision: Revision::INITIAL,
        updated_by_device_id: f.db.current_device_id(),
        hlc: HybridLogicalClock::new(1, 0),
        song_uuid: NEW,
        playlist_uuid: LIST,
        position: 2,
        added_at: Some(20),
    })
}

fn identity(f: &Fixture, pass: &Incremental, choice: Choice) {
    let mut evidence = Evidence::default();
    evidence.verified.insert(
        NEW,
        Audio {
            digest: Digest::of(AUDIO),
            byte_len: AUDIO.len() as u64,
        },
    );
    let view = f
        .journal()
        .preview_identities(pass.catalog(), &evidence)
        .unwrap();
    f.journal()
        .confirm_identities(&f.store, &view, &evidence, &[choice], f.batch(vec![]))
        .unwrap();
}

fn admitted(f: &Fixture) -> Incremental {
    let pass = f.initial();
    let mut song = f.portable_song(Digest::of(AUDIO), "new.flac");
    if let PortableRecord::Song(s) = &mut song {
        s.song_uuid = NEW;
    }
    let mut batch = f.batch(vec![song]);
    batch.origin = ChangeOrigin::Import;
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &batch)
        .unwrap();
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert!(matches!(
        pass.admit_new_song(&f.journal(), NEW, "audio/flac"),
        Err(Error::Pending)
    ));
    identity(
        f,
        &pass,
        Choice::Propose {
            local: NEW,
            shared: SHARED,
        },
    );
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    pass.admit_new_song(&f.journal(), NEW, "audio/flac")
        .unwrap();
    pass
}

fn ids(pass: &Incremental) -> BTreeSet<Uuid> {
    pass.state()
        .writer
        .pending()
        .iter()
        .map(|op| op.operation_id)
        .collect()
}

fn original(f: &Fixture, resource: &Resource) -> StoreResult<OriginalStatus> {
    let mut bytes = vec![];
    f.store
        .open(resource, Start::Beginning)?
        .reader
        .read_to_end(&mut bytes)
        .map_err(|_| StoreError::Unavailable)?;
    assert_eq!(Digest::of(&bytes), resource.digest);
    assert_eq!(bytes.len() as u64, resource.byte_len);
    Ok(OriginalStatus::Verified)
}

#[test]
fn t09_waiting_for_audio_releases_independent_edits_without_consuming_an_extra_number() {
    for reason in [OriginalStatus::Offline, OriginalStatus::AwaitingClaim] {
        let mut f = Fixture::new();
        let pass = admitted(&f);
        let song_ids = ids(&pass);
        assert_eq!(song_ids.len(), 2);
        let key = LocalKey::of(&member(&f));
        let source = edit(
            &f,
            vec![member(&f), favorite(&f, true), f.playlist("renamed")],
        );
        let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
        assert_eq!(
            pass.admit_edits(&f.journal(), f.db.current_device_id())
                .unwrap(),
            2
        );
        let writes = f.io().2;
        let pass = pass
            .publish_ready(&f.journal(), &publisher(&f), |_| Ok(reason))
            .unwrap();
        assert_eq!(pass.state().writer.last().unwrap().batch_id, 1);
        assert_eq!(f.io().2, writes + 4);
        assert_eq!(
            pass.catalog().get(ObjectKey::uuid(Kind::Playlist, LIST)),
            Some(&fixture::list("renamed"))
        );
        assert_eq!(
            pass.catalog().get(ObjectKey::uuid(Kind::Favorite, SONG)),
            Some(&Record::Favorite {
                song_id: SONG,
                liked: true
            })
        );
        assert!(pass
            .catalog()
            .get(ObjectKey::uuid(Kind::Song, SHARED))
            .is_none());
        assert_eq!(pass.state().candidates[&key], source);
        assert_eq!(ids(&pass), song_ids);
        let writes = f.io().2;
        let pass = pass
            .publish_ready(&f.journal(), &publisher(&f), |_| Ok(reason))
            .unwrap();
        assert_eq!(f.io().2, writes);
        assert!(pass.state().writer.frozen().is_none());
        assert!(matches!(
            pass.publish(
                &f.journal(),
                &publisher(&f),
                &song_ids.iter().copied().collect::<Vec<_>>()
            ),
            Err(Error::Pending)
        ));
        f.reopen();
        let pass = Incremental::open(&f.journal(), &f.store).unwrap();
        assert_eq!(ids(&pass), song_ids);
        assert_eq!(pass.state().candidates[&key], source);
        let mut uploaded = false;
        let pass = pass
            .publish_ready(&f.journal(), &publisher(&f), |resource| {
                if !uploaded {
                    f.store.create(resource, &mut &AUDIO[..])?;
                    uploaded = true;
                }
                original(&f, resource)
            })
            .unwrap();
        assert_eq!(pass.state().writer.last().unwrap().batch_id, 2);
        assert!(pass.state().writer.pending().is_empty());
        assert_eq!(pass.state().candidates[&key], source);
        identity(&f, &pass, Choice::Acknowledge(NEW));
        let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
        assert_eq!(
            pass.admit_edits(&f.journal(), f.db.current_device_id())
                .unwrap(),
            1
        );
        let mut pass = pass
            .publish_ready(&f.journal(), &publisher(&f), |_| panic!("no original"))
            .unwrap();
        assert_eq!(pass.state().writer.last().unwrap().batch_id, 3);
        assert!(
            matches!(pass.catalog().get(ObjectKey::uuid(Kind::Member, MEMBER)),
            Some(Record::Member {song_id, ..}) if *song_id == SHARED)
        );
        assert!(pass.finish(&f.journal(), &f.store, true).unwrap());
        assert!(!Incremental::open(&f.journal(), &f.store)
            .unwrap()
            .has_pending());
        assert_eq!(f.store.0.lock().unwrap().publications, 5);
    }
}

#[test]
fn a_newer_unconverted_edit_blocks_only_its_own_shared_target() {
    let f = Fixture::new();
    let pass = f.initial();
    edit(&f, vec![favorite(&f, true), f.playlist("ready")]);
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    pass.admit_edits(&f.journal(), f.db.current_device_id())
        .unwrap();
    let id = |kind| {
        pass.state()
            .writer
            .pending()
            .iter()
            .find(|op| op.key().kind == kind)
            .unwrap()
            .operation_id
    };
    let (stale, ready) = (id(Kind::Favorite), id(Kind::Playlist));
    let source = edit(&f, vec![favorite(&f, false)]);
    let pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert!(matches!(
        pass.publish(&f.journal(), &publisher(&f), &[stale]),
        Err(Error::Pending)
    ));
    let pass = Incremental::open(&f.journal(), &f.store).unwrap();
    let mut pass = pass
        .publish(&f.journal(), &publisher(&f), &[ready])
        .unwrap();
    assert!(pass
        .catalog()
        .get(ObjectKey::uuid(Kind::Favorite, SONG))
        .is_none());
    assert_eq!(ids(&pass), BTreeSet::from([stale]));
    assert_eq!(
        pass.state().candidates[&LocalKey::of(&favorite(&f, false))],
        source
    );
    pass.admit_edits(&f.journal(), f.db.current_device_id())
        .unwrap();
    assert!(!ids(&pass).contains(&stale));
    let pass = pass
        .publish_ready(&f.journal(), &publisher(&f), |_| panic!("no original"))
        .unwrap();
    assert_eq!(
        pass.catalog().get(ObjectKey::uuid(Kind::Favorite, SONG)),
        Some(&Record::Favorite {
            song_id: SONG,
            liked: false
        })
    );
}

#[test]
fn lost_readiness_or_new_local_revision_during_staging_never_freezes() {
    for changed in [false, true] {
        let f = Fixture::new();
        let pass = admitted(&f);
        let before = ids(&pass);
        let writes = f.io().2;
        let result = pass.publish_ready(&f.journal(), &publisher(&f), |resource| {
            if f.io().2 == writes {
                f.store.create(resource, &mut &AUDIO[..])?;
            } else if changed {
                edit(&f, vec![f.playlist("newer")]);
            } else {
                return Ok(OriginalStatus::Offline);
            }
            original(&f, resource)
        });
        assert!(result.is_err());
        assert!(f.io().2 > writes);
        let pass = Incremental::open(&f.journal(), &f.store).unwrap();
        assert_eq!(ids(&pass), before);
        assert!(pass.state().writer.frozen().is_none());
        assert!(pass.state().writer.last().is_none());
        assert_eq!(f.store.0.lock().unwrap().publications, 2);
    }
}

struct AfterCrash<'a> {
    store: &'a memory::MemoryStore,
    reads: usize,
}
impl VersionStore for AfterCrash<'_> {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        self.store.head(known)
    }
    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String> {
        assert!(
            self.store.0.lock().unwrap().head_reads > self.reads,
            "read receipt before PUT"
        );
        self.store.publish(condition, candidate)
    }
    fn page(&self, p: &PageRef) -> StoreResult<Vec<u8>> {
        self.store.page(p)
    }
    fn create_page(&self, _: &PageRef, _: &[u8]) -> StoreResult<()> {
        panic!("must reuse the frozen pages");
    }
}

#[test]
fn t09_crash_after_directory_freeze_before_first_put_reconciles_the_exact_request() {
    let mut f = Fixture::new();
    let pass = admitted(&f);
    let source = edit(&f, vec![member(&f)]);
    let pass = pass.refresh(&f.journal(), &f.store).unwrap();
    let sql = rusqlite::Connection::open(f.dir.path().join("db")).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER stop_freeze BEFORE INSERT ON library_recovery_records
      WHEN json_extract(NEW.envelope_json,'$.payload.body.fact')='frozen'
      BEGIN SELECT RAISE(ABORT, 'crash after directory commit'); END;",
    )
    .unwrap();
    let mut uploaded = false;
    assert!(pass
        .publish_ready(&f.journal(), &publisher(&f), |resource| {
            if !uploaded {
                f.store.create(resource, &mut &AUDIO[..])?;
                uploaded = true;
            }
            original(&f, resource)
        })
        .is_err());
    assert_eq!(f.store.0.lock().unwrap().publications, 2);
    f.reopen();
    let pass = Incremental::open(&f.journal(), &f.store).unwrap();
    let frozen = pass.state().writer.frozen().unwrap().clone();
    assert_eq!(frozen.batch_id, 1);
    assert_eq!(frozen.operations.len(), 2);
    let store = AfterCrash {
        store: &f.store,
        reads: f.io().0,
    };
    let retry = Publisher {
        installation: f.journal().installation,
        store: &store,
        writer_id: A,
    };
    let (pass, progress) = pass
        .resume(&f.journal(), &retry, Goal::Apply, |_| panic!("no retry"))
        .unwrap();
    assert!(
        matches!(progress, Progress::Confirmed(r) if r.result == Outcome::Applied && r.batch_id == 1 && r.intent_hash == frozen.intent_hash)
    );
    assert_eq!(pass.catalog().snapshot().head, frozen.candidate);
    assert_eq!(pass.remaining(), 0);
    assert_eq!(pass.state().candidates[&LocalKey::of(&member(&f))], source);
    assert_eq!(f.store.0.lock().unwrap().publications, 3);
    identity(&f, &pass, Choice::Acknowledge(NEW));
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert_eq!(
        pass.admit_edits(&f.journal(), f.db.current_device_id())
            .unwrap(),
        1
    );
    let pass = pass
        .publish_ready(&f.journal(), &publisher(&f), |_| panic!("no original"))
        .unwrap();
    assert_eq!(pass.state().writer.last().unwrap().batch_id, 2);
    assert!(!pass.has_pending());
}

#[test]
fn an_unrelated_incoming_range_can_be_applied_while_a_member_is_waiting() {
    let mut f = Fixture::new();
    let pass = admitted(&f);
    let source = edit(&f, vec![member(&f)]);
    f.publish(vec![fixture::list("peer").into()]);
    let mut pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert_eq!(pass.remaining(), 1);
    f.apply(&mut pass);
    assert_eq!(pass.state().candidates[&LocalKey::of(&member(&f))], source);
    edit(&f, vec![f.playlist("local")]);
    f.publish(vec![fixture::list("another peer change").into()]);
    let pass = pass.refresh(&f.journal(), &f.store).unwrap();
    assert!(matches!(pass.incoming(), Err(Error::Pending)));
}

#[test]
fn only_the_initial_owner_can_freeze_and_initial_batches_do_not_mark_completion() {
    use echo_core::domain::object_store::journal::Recovery;

    for owner in [A, B] {
        let mut f = Fixture::new();
        let state = f.journal().recover().unwrap().unwrap();
        f.journal().suspend(&state).unwrap();
        let head = Head::initial(Uuid::new_v4(), owner);
        f.store = memory::MemoryStore::default();
        f.store.publish(Condition::Create, &head).unwrap();
        let next = Recovery::new(
            f.scope.local,
            f.journal().installation.start(A, &head).unwrap(),
        );
        f.scope = next.scope;
        f.journal().commit(None, &next, f.batch(vec![])).unwrap();
        edit(&f, vec![f.playlist("initial")]);
        let opened = Incremental::open(&f.journal(), &f.store);
        if owner != A {
            assert!(matches!(opened, Err(Error::Pending)));
            assert_eq!(f.store.0.lock().unwrap().publications, 1);
            continue;
        }
        let mut pass = opened.unwrap();
        pass.admit_edits(&f.journal(), f.db.current_device_id())
            .unwrap();
        let mut pass = pass
            .publish_ready(&f.journal(), &publisher(&f), |_| panic!("no original"))
            .unwrap();
        assert_eq!(
            pass.catalog()
                .snapshot()
                .head
                .initial_publish
                .confirmed_batches,
            1
        );
        assert!(!pass.finish(&f.journal(), &f.store, true).unwrap());
    }
}
