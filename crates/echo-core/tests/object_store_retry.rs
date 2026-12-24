//! Faults at the durable freeze, conditional PUT and local acknowledgement boundaries.
#[path = "support/object_store.rs"]
mod memory;
use echo_core::application::object_store::publication::{Goal, Progress, PublishError, Publisher};
use echo_core::application::object_store::{Catalog, ObjectKey};
use echo_core::application::ports::object_store::{
    Condition, Snapshot, StoreError, StoreResult, VersionStore,
};
use echo_core::domain::object_store::writer::{Intent, WriterState};
use echo_core::domain::object_store::{
    Counter, Digest, Head, Kind, Mode, Outcome, PageRef, Record, Resource, ResourceKind,
};
use echo_core::{error::Error, RelativeMediaPath};
use memory::MemoryStore;
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);
const SONG: Uuid = Uuid::from_u128(3);
const LIST: Uuid = Uuid::from_u128(4);

fn setup(normal: bool) -> (MemoryStore, Catalog, WriterState) {
    let store = MemoryStore::default();
    let mut root = Head::initial(Uuid::from_u128(9), A);
    if normal {
        root.mode = Mode::Normal;
        root.initial_publish.complete = true;
    }
    let state = crate::memory::standalone().start(A, &root).unwrap();
    store.publish(Condition::Create, &root).unwrap();
    let catalog = Catalog::load(&store).unwrap();
    (store, catalog, state)
}

const fn intent(id: u128, local: Record) -> Intent {
    Intent {
        operation_id: Uuid::from_u128(id),
        base: None,
        local,
    }
}
fn list(id: Uuid, name: &str) -> Record {
    Record::Playlist {
        playlist_id: id,
        name: name.into(),
        created_at: None,
        cover: None,
    }
}
fn count(n: u64) -> Record {
    Record::Statistics {
        song_id: SONG,
        counters: vec![Counter {
            writer_id: A,
            count: n,
        }],
    }
}

fn seed(writer: &mut WriterState, catalog: &Catalog) -> Vec<Uuid> {
    let audio = Digest::of(b"test");
    let operations = [
        intent(10, list(LIST, "one")),
        intent(
            11,
            Record::Song {
                song_id: SONG,
                audio,
                path: RelativeMediaPath::new("one.flac").unwrap(),
                added_at: 1,
                title: None,
                artist: None,
                album: None,
                lyrics: None,
                cover: None,
            },
        ),
        intent(
            12,
            Record::Resource {
                resource: Resource {
                    digest: audio,
                    resource_space_id: catalog.snapshot().head.resource_space_id,
                    byte_len: 4,
                    kind: ResourceKind::Audio,
                    mime: "audio/flac".into(),
                    songs: vec![SONG],
                },
            },
        ),
        intent(
            13,
            Record::Member {
                member_id: Uuid::from_u128(5),
                playlist_id: LIST,
                song_id: SONG,
                writer_id: A,
                append_key: 10,
                added_at: Some(12),
            },
        ),
        intent(14, count(1)),
    ];
    let mut ids = vec![];
    for op in operations {
        ids.push(op.operation_id);
        writer.queue(op).unwrap();
    }
    ids
}

fn restart(writer: &WriterState) -> WriterState {
    let bytes = serde_json::to_vec(writer).unwrap();
    let recovered: WriterState = serde_json::from_slice(&bytes).unwrap();
    WriterState::restore(
        recovered.cursor(),
        recovered.pending().to_vec(),
        recovered.frozen().cloned(),
    )
    .unwrap()
}

fn race(winner: Outcome) {
    let (store, mut catalog, mut writer) = setup(false);
    let service = Publisher {
        installation: crate::memory::standalone(),
        store: &store,
        writer_id: A,
    };
    let ids = seed(&mut writer, &catalog);
    let prepared = service
        .freeze(&catalog, &mut writer, &ids, |_| Ok(()))
        .unwrap();
    let batch = writer.frozen().unwrap();
    let apply = prepared.candidate().clone();
    let cancel = writer
        .successor(&batch.base, &batch.operations, Outcome::NotApplied)
        .unwrap();
    let condition = Condition::Match(&batch.condition);
    let (first, late) = if winner == Outcome::Applied {
        (&apply, &cancel)
    } else {
        (&cancel, &apply)
    };
    store.0.lock().unwrap().lose_response = true;
    // Both requests are built from exactly the same stale ETag. Release the
    // loser only after the winner has crossed the remote commit boundary.
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        let peer = &store;
        let delayed = scope.spawn(move || {
            rx.recv().unwrap();
            peer.publish(condition, late)
        });
        assert_eq!(store.publish(condition, first), Err(StoreError::Unknown));
        tx.send(()).unwrap();
        assert_eq!(delayed.join().unwrap(), Err(StoreError::Changed));
    });
    writer.queue(intent(15, count(2))).unwrap();
    writer = restart(&writer);
    let result = service
        .resume(
            &mut catalog,
            &mut writer,
            Goal::Apply,
            |_| Ok(()),
            |_| panic!("terminal requires no retry"),
        )
        .unwrap();
    assert!(
        matches!(result,Progress::Confirmed(r) if r.result==winner && r.batch_id==1 && r.result_version==2)
    );
    assert_eq!(store.0.lock().unwrap().publications, 2);
    assert!(writer.frozen().is_none());
    let applied = winner == Outcome::Applied;
    assert_eq!(
        catalog.snapshot().head.initial_publish.confirmed_batches,
        u64::from(applied)
    );
    assert_eq!(writer.pending().len(), if applied { 1 } else { 5 });
    let pending = writer
        .pending()
        .iter()
        .find(|op| op.operation_id == Uuid::from_u128(15))
        .unwrap();
    assert_eq!(pending.local, count(2));
    assert_eq!(pending.base, applied.then(|| count(1)));
    assert_eq!(catalog.records().count(), if applied { 5 } else { 0 });
    let remaining = writer
        .pending()
        .iter()
        .map(|op| op.operation_id)
        .collect::<Vec<_>>();
    service
        .freeze(&catalog, &mut writer, &remaining, |_| Ok(()))
        .unwrap();
    service
        .resume(
            &mut catalog,
            &mut writer,
            Goal::Apply,
            |_| Ok(()),
            |_| Ok(()),
        )
        .unwrap();
    assert_eq!(
        catalog
            .records()
            .filter(|r| r.kind() == Kind::Member)
            .count(),
        1
    );
    assert_eq!(
        catalog.get(ObjectKey::uuid(Kind::Statistics, SONG)),
        Some(&count(2))
    );
    assert!(writer.pending().is_empty());
    assert_eq!(writer.last().unwrap().batch_id, 2);
}

#[test]
fn t02_applied_wins_and_response_is_lost() {
    race(Outcome::Applied);
}
#[test]
fn t03_not_applied_wins_and_response_is_lost() {
    race(Outcome::NotApplied);
}

#[test]
fn freeze_and_acknowledgement_require_successful_directory_commits() {
    let (store, mut catalog, mut state) = setup(true);
    let service = Publisher {
        installation: crate::memory::standalone(),
        store: &store,
        writer_id: A,
    };
    state.queue(intent(10, list(LIST, "one"))).unwrap();
    let ids = [Uuid::from_u128(10)];
    let before = state.clone();
    assert!(matches!(
        service.freeze(&catalog, &mut state, &ids, |_| Err(Error::conflict(
            "stale local revision"
        ))),
        Err(PublishError::Persist(_))
    ));
    assert_eq!(state, before);
    assert_eq!(store.0.lock().unwrap().publications, 1);
    let plan = service
        .freeze(&catalog, &mut state, &ids, |_| Ok(()))
        .unwrap();
    assert!(service
        .freeze(&catalog, &mut state, &ids, |_| Ok(()))
        .is_err());
    plan.publish(&mut catalog, &store).unwrap();
    let saved = state.clone();
    assert!(matches!(
        service.resume(
            &mut catalog,
            &mut state,
            Goal::Apply,
            |_| Err(Error::conflict("disk full")),
            |_| Ok(())
        ),
        Err(PublishError::Persist(_))
    ));
    assert_eq!(state, saved);
    service
        .resume(
            &mut catalog,
            &mut state,
            Goal::Apply,
            |_| Ok(()),
            |_| Ok(()),
        )
        .unwrap();
    assert!(state.pending().is_empty());
    assert_eq!(store.0.lock().unwrap().publications, 2);
}

#[test]
fn cloned_writer_different_hash_and_sequence_gaps_stop_all_writes() {
    let (store, mut catalog, mut state) = setup(true);
    let a = Publisher {
        installation: crate::memory::standalone(),
        store: &store,
        writer_id: A,
    };
    let mut cloned = state.clone();
    state.queue(intent(10, list(LIST, "one"))).unwrap();
    cloned.queue(intent(11, list(LIST, "other"))).unwrap();
    let plan = a
        .freeze(&catalog, &mut state, &[Uuid::from_u128(10)], |_| Ok(()))
        .unwrap();
    a.freeze(&catalog, &mut cloned, &[Uuid::from_u128(11)], |_| Ok(()))
        .unwrap();
    let mut gap = plan.candidate().clone();
    gap.version = 3;
    gap.receipts[0].batch_id = 2;
    gap.receipts[0].result_version = 3;
    assert!(state.inspect(&gap).is_err());
    let mut contradicted = plan.candidate().clone();
    contradicted.receipts[0].result = Outcome::NotApplied;
    assert!(state.inspect(&contradicted).is_err());
    plan.publish(&mut catalog, &store).unwrap();
    assert!(a
        .resume(
            &mut catalog,
            &mut cloned,
            Goal::Cancel,
            |_| Ok(()),
            |_| Ok(())
        )
        .is_err());
    assert!(Publisher {
        installation: crate::memory::standalone(),
        store: &store,
        writer_id: B
    }
    .resume(
        &mut catalog,
        &mut state,
        Goal::Cancel,
        |_| Ok(()),
        |_| Ok(())
    )
    .is_err());
    assert!(cloned.frozen().is_some());
    assert_eq!(store.0.lock().unwrap().publications, 2);
}

#[test]
fn conflicting_batch_is_terminated_before_releasing_an_independent_edit() {
    let (store, mut catalog, mut state) = setup(true);
    let a = Publisher {
        installation: crate::memory::standalone(),
        store: &store,
        writer_id: A,
    };
    let b = Publisher {
        installation: crate::memory::standalone(),
        store: &store,
        writer_id: B,
    };
    let mut other = crate::memory::standalone()
        .start(B, &catalog.snapshot().head)
        .unwrap();
    state.queue(intent(10, list(LIST, "first"))).unwrap();
    state.queue(intent(11, list(SONG, "independent"))).unwrap();
    let ids = [Uuid::from_u128(10), Uuid::from_u128(11)];
    a.freeze(&catalog, &mut state, &ids, |_| Ok(())).unwrap();
    other.queue(intent(20, list(LIST, "second"))).unwrap();
    b.freeze(&catalog, &mut other, &[Uuid::from_u128(20)], |_| Ok(()))
        .unwrap()
        .publish(&mut catalog, &store)
        .unwrap();
    let other_indexes = catalog.snapshot().head.indexes.clone();
    let progress = a
        .resume(
            &mut catalog,
            &mut state,
            Goal::Apply,
            |_| Ok(()),
            |_| Ok(()),
        )
        .unwrap();
    assert!(
        matches!(progress,Progress::Confirmed(r) if r.result==Outcome::NotApplied && r.batch_id==1)
    );
    assert_eq!(catalog.snapshot().head.indexes, other_indexes);
    assert_eq!(state.pending().len(), 2);
    assert!(matches!(
        a.freeze(&catalog, &mut state, &ids[..1], |_| Ok(())),
        Err(PublishError::Conflict(_))
    ));
    a.freeze(&catalog, &mut state, &ids[1..], |_| Ok(()))
        .unwrap();
    a.resume(
        &mut catalog,
        &mut state,
        Goal::Apply,
        |_| Ok(()),
        |_| Ok(()),
    )
    .unwrap();
    assert_eq!(state.last().unwrap().batch_id, 2);
    assert_eq!(state.pending(), &[intent(10, list(LIST, "first"))]);
    assert_eq!(catalog.records().count(), 2);
}

#[test]
fn independent_concurrent_changes_rebase_the_same_batch() {
    let (store, mut catalog, mut state) = setup(true);
    let a = Publisher {
        installation: crate::memory::standalone(),
        store: &store,
        writer_id: A,
    };
    let b = Publisher {
        installation: crate::memory::standalone(),
        store: &store,
        writer_id: B,
    };
    let mut other = crate::memory::standalone()
        .start(B, &catalog.snapshot().head)
        .unwrap();
    state.queue(intent(10, list(LIST, "local"))).unwrap();
    a.freeze(&catalog, &mut state, &[Uuid::from_u128(10)], |_| Ok(()))
        .unwrap();
    let original = state.frozen().unwrap().clone();
    other.queue(intent(20, list(SONG, "other"))).unwrap();
    b.freeze(&catalog, &mut other, &[Uuid::from_u128(20)], |_| Ok(()))
        .unwrap()
        .publish(&mut catalog, &store)
        .unwrap();
    let progress = a
        .resume(
            &mut catalog,
            &mut state,
            Goal::Apply,
            |next| {
                if let Some(batch) = next.frozen() {
                    assert_ne!(batch.candidate.publish_id, original.candidate.publish_id);
                    assert_eq!(batch.intent_hash, original.intent_hash);
                }
                Ok(())
            },
            |_| Ok(()),
        )
        .unwrap();
    assert!(
        matches!(progress,Progress::Confirmed(r) if r.result==Outcome::Applied && r.batch_id==1 && r.result_version==3)
    );
    assert_eq!(catalog.records().count(), 2);
}

struct Contended<'a>(&'a MemoryStore, AtomicUsize);
impl VersionStore for Contended<'_> {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        self.0.head(known)
    }
    fn publish(&self, _: Condition<'_>, _: &Head) -> StoreResult<String> {
        self.1.fetch_add(1, Ordering::Relaxed);
        Err(StoreError::Changed)
    }
    fn page(&self, p: &PageRef) -> StoreResult<Vec<u8>> {
        self.0.page(p)
    }
    fn create_page(&self, p: &PageRef, b: &[u8]) -> StoreResult<()> {
        self.0.create_page(p, b)
    }
}

#[test]
fn bounded_jittered_retries_leave_one_frozen_batch() {
    let (store, mut catalog, mut state) = setup(true);
    let blocked = Contended(&store, AtomicUsize::new(0));
    let service = Publisher {
        installation: crate::memory::standalone(),
        store: &blocked,
        writer_id: A,
    };
    state.queue(intent(10, list(LIST, "local"))).unwrap();
    service
        .freeze(&catalog, &mut state, &[Uuid::from_u128(10)], |_| Ok(()))
        .unwrap();
    let before = state.clone();
    let mut waits = Vec::new();
    assert_eq!(
        service
            .resume(
                &mut catalog,
                &mut state,
                Goal::Apply,
                |_| Ok(()),
                |d| {
                    waits.push(d.as_millis());
                    Ok(())
                }
            )
            .unwrap(),
        Progress::Contended
    );
    assert_eq!(blocked.1.load(Ordering::Relaxed), 4);
    assert_eq!(waits.len(), 3);
    for (min, actual) in [50, 100, 200].into_iter().zip(waits) {
        assert!((min..min + 25).contains(&actual));
    }
    assert_eq!(state, before);
}

#[path = "support/object_store_ready.rs"]
mod ready;

#[test]
fn copied_scope_and_frozen_proof_cannot_authorize_a_put_or_cancellation() {
    let (store, mut catalog, mut state) = setup(true);
    let original = Publisher {
        store: &store,
        writer_id: A,
        installation: memory::standalone(),
    };
    state.queue(intent(10, list(LIST, "private"))).unwrap();
    original
        .freeze(&catalog, &mut state, &[Uuid::from_u128(10)], |_| Ok(()))
        .unwrap();
    let mut copy = restart(&state);
    let foreign = Publisher {
        store: &store,
        writer_id: copy.writer_id(),
        installation: echo_core::domain::object_store::writer::Installation::load(
            echo_core::LibraryRootId::from_uuid(Uuid::from_u128(1000)),
            echo_core::domain::library::LibraryId::from_uuid(Uuid::from_u128(1001)),
            Uuid::new_v4(),
        )
        .unwrap(),
    };
    let before = store.0.lock().unwrap().head_reads;
    for goal in [Goal::Apply, Goal::Cancel] {
        assert!(matches!(
            foreign.resume(
                &mut catalog,
                &mut copy,
                goal,
                |_| panic!("foreign checkpoint"),
                |_| panic!("foreign retry")
            ),
            Err(PublishError::Protocol(
                echo_core::domain::object_store::ProtocolError::Identity
            ))
        ));
    }
    assert_eq!(copy, state);
    assert_eq!(store.0.lock().unwrap().head_reads, before);
    assert_eq!(store.0.lock().unwrap().publications, 1);
}
