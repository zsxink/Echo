//! Both terminal outcomes survive a subsequent writer and a resource-space rotation.
use super::{
    edit, list, Catalog, Condition, ControlPlanePort, Digest, Fixture, Goal, Intent, Maintenance,
    MaintenancePurpose, MemoryStore, Mode, Outcome, Progress, Publisher, Record, Recovery,
    StoreError, Uuid, VersionStore, WriterState, A, B, LIST,
};
use echo_core::domain::object_store::{Counter, Resource, ResourceKind};
use echo_core::RelativeMediaPath;

const SONG: Uuid = Uuid::from_u128(4);
const OTHER: Uuid = Uuid::from_u128(5);
fn statistics(count: u64) -> Record {
    Record::Statistics {
        song_id: SONG,
        counters: vec![Counter {
            writer_id: A,
            count,
        }],
    }
}
pub fn seed(space: Uuid, writer: &mut WriterState) -> Vec<Uuid> {
    let audio = Digest::of(b"song");
    let records = [
        list(LIST, "first"),
        Record::Resource {
            resource: Resource {
                digest: audio,
                resource_space_id: space,
                byte_len: 4,
                kind: ResourceKind::Audio,
                mime: "audio/flac".into(),
                songs: vec![SONG],
            },
        },
        Record::Song {
            song_id: SONG,
            audio,
            path: RelativeMediaPath::new("song.flac").unwrap(),
            added_at: 1,
            title: None,
            artist: None,
            album: None,
            lyrics: None,
            cover: None,
        },
        Record::Member {
            member_id: Uuid::new_v4(),
            playlist_id: LIST,
            song_id: SONG,
            writer_id: A,
            append_key: 1,
            added_at: None,
        },
        statistics(1),
    ];
    records
        .into_iter()
        .map(|local| {
            let operation_id = Uuid::new_v4();
            writer
                .queue(Intent {
                    operation_id,
                    local,
                    base: None,
                })
                .unwrap();
            operation_id
        })
        .collect()
}

fn publish_and_maintain(store: &MemoryStore) {
    let mut catalog = Catalog::load(store).unwrap();
    let mut writer = crate::memory::standalone()
        .start(B, &catalog.snapshot().head)
        .unwrap();
    let op = edit(OTHER, "B");
    let id = op.operation_id;
    writer.queue(op).unwrap();
    Publisher {
        installation: crate::memory::standalone(),
        store,
        writer_id: B,
    }
    .freeze(&catalog, &mut writer, &[id], |_| Ok(()))
    .unwrap()
    .publish(&mut catalog, store)
    .unwrap();
    let mut locked = catalog.snapshot().head.next().unwrap();
    locked.mode = Mode::Maintenance;
    locked.maintenance = Some(Maintenance {
        task_id: Uuid::new_v4(),
        purpose: MaintenancePurpose::Cleanup,
    });
    let token = store
        .publish(Condition::Match(&catalog.snapshot().token), &locked)
        .unwrap();
    let mut done = locked.next().unwrap();
    done.mode = Mode::Normal;
    done.maintenance = None;
    done.resource_space_id = Uuid::new_v4();
    store.publish(Condition::Match(&token), &done).unwrap();
}
fn lose_response(f: &Fixture, store: &MemoryStore, result: Outcome) -> Uuid {
    let db = f.db("original");
    let journal = f.journal(&db);
    let mut current = f.bind(&db);
    let mut writer = current.writer.clone();
    let ids = seed(f.head.resource_space_id, &mut writer);
    let publisher = Publisher {
        installation: crate::memory::installation(f.root, f.scope.local),
        store,
        writer_id: A,
    };
    let catalog = Catalog::load(store).unwrap();
    journal.save_writer(&mut current, &writer).unwrap();
    let prepared = publisher
        .freeze(&catalog, &mut writer, &ids, |w| {
            journal.save_writer(&mut current, w)
        })
        .unwrap();
    let frozen = writer.frozen().unwrap();
    let cancel = writer
        .successor(&frozen.base, &frozen.operations, Outcome::NotApplied)
        .unwrap();
    let (winner, late) = if result == Outcome::Applied {
        (prepared.candidate(), &cancel)
    } else {
        (&cancel, prepared.candidate())
    };
    let condition = Condition::Match(&frozen.condition);
    store.0.lock().unwrap().lose_response = true;
    assert_eq!(store.publish(condition, winner), Err(StoreError::Unknown));
    assert_eq!(store.publish(condition, late), Err(StoreError::Changed));
    let operation_id = Uuid::new_v4();
    writer
        .queue(Intent {
            operation_id,
            base: None,
            local: statistics(2),
        })
        .unwrap();
    journal.save_writer(&mut current, &writer).unwrap();
    let replay = f.control.durability().unwrap().recover(f.root).unwrap();
    for missing in ["writer", "frozen", "pending"] {
        let incomplete = replay
            .states()
            .filter(|s| s.payload.try_value().expect("payload")["body"]["fact"] != missing);
        assert!(Recovery::read(f.scope, incomplete).is_err());
    }
    operation_id
}

fn restart(result: Outcome) {
    let mut f = Fixture::new();
    let store = MemoryStore::default();
    store.publish(Condition::Create, &f.head).unwrap();
    let newer = lose_response(&f, &store, result);
    publish_and_maintain(&store);
    std::fs::remove_file(f.dir.path().join("original")).unwrap();
    f.reopen();
    let fresh = f.db("rebuilt");
    let journal = f.journal(&fresh);
    assert!(fresh
        .object_store_recovery(f.root, f.scope)
        .unwrap()
        .is_none());
    let mut current = journal.recover().unwrap().unwrap();
    assert_eq!(
        fresh
            .object_store_recovery(f.root, f.scope)
            .unwrap()
            .unwrap(),
        current
    );
    let mut writer = current.writer.clone();
    let frozen = writer.frozen().unwrap().clone();
    assert_eq!(frozen.batch_id, 1);
    let mut catalog = Catalog::load(&store).unwrap();
    assert_eq!(catalog.snapshot().head.version, 5);
    let mut bad = catalog.snapshot().head.clone();
    bad.receipts
        .iter_mut()
        .find(|r| r.writer_id == A)
        .unwrap()
        .intent_hash = Digest::of(b"other");
    assert!(writer.inspect(&bad).is_err());
    assert_eq!(writer.frozen(), Some(&frozen));
    let publisher = Publisher {
        installation: crate::memory::installation(f.root, f.scope.local),
        store: &store,
        writer_id: A,
    };
    let progress = publisher
        .resume(
            &mut catalog,
            &mut writer,
            Goal::Apply,
            |w| journal.save_writer(&mut current, w),
            |_| panic!("no retry on receipt"),
        )
        .unwrap();
    assert!(
        matches!(progress,Progress::Confirmed(r) if r.batch_id==1 && r.result_version==2 && r.result==result && r.intent_hash==frozen.intent_hash)
    );
    assert!(catalog.records().any(|r| r == &list(OTHER, "B")));
    assert!(writer.frozen().is_none());
    assert_eq!(
        writer.pending().len(),
        if result == Outcome::Applied { 1 } else { 5 }
    );
    let pending = writer
        .pending()
        .iter()
        .find(|op| op.operation_id == newer)
        .unwrap();
    assert_eq!(pending.local, statistics(2));
    assert_eq!(
        pending.base,
        (result == Outcome::Applied).then(|| statistics(1))
    );
    let new_db = f.db("after");
    let recovered = f.journal(&new_db).recover().unwrap().unwrap();
    assert_eq!(recovered.writer, writer);
    let mut contradiction = catalog.snapshot().head.next().unwrap();
    let receipt = contradiction
        .receipts
        .iter_mut()
        .find(|r| r.writer_id == A)
        .unwrap();
    receipt.result = if result == Outcome::Applied {
        Outcome::NotApplied
    } else {
        Outcome::Applied
    };
    assert!(recovered.writer.inspect(&contradiction).is_err());
    contradiction.receipts.retain(|r| r.writer_id != A);
    assert!(recovered.writer.inspect(&contradiction).is_err());
    assert_eq!(store.0.lock().unwrap().publications, 5);
}

#[test]
fn applied_survives_a_lost_response_new_edit_maintenance_and_sql_wipe() {
    restart(Outcome::Applied);
}

#[test]
fn not_applied_survives_a_lost_response_new_edit_maintenance_and_sql_wipe() {
    restart(Outcome::NotApplied);
}

#[test]
fn detached_writer_cannot_be_reinitialized_and_reactivates_its_second_frozen_batch() {
    let mut f = Fixture::new();
    let store = MemoryStore::default();
    store.publish(Condition::Create, &f.head).unwrap();
    let newer = lose_response(&f, &store, Outcome::Applied);
    let expected = {
        let db = f.db("original");
        let journal = f.journal(&db);
        let mut current = journal.recover().unwrap().unwrap();
        let mut writer = current.writer.clone();
        let mut catalog = Catalog::load(&store).unwrap();
        let publisher = Publisher {
            installation: crate::memory::installation(f.root, f.scope.local),
            store: &store,
            writer_id: A,
        };
        publisher
            .resume(
                &mut catalog,
                &mut writer,
                Goal::Apply,
                |w| journal.save_writer(&mut current, w),
                |_| panic!("receipt already exists"),
            )
            .unwrap();
        publisher
            .freeze(&catalog, &mut writer, &[newer], |w| {
                journal.save_writer(&mut current, w)
            })
            .unwrap();
        assert_eq!(writer.frozen().unwrap().batch_id, 2);
        assert_eq!(writer.last().unwrap().batch_id, 1);
        journal.suspend(&current).unwrap();
        assert!(journal.recover().unwrap().is_none());
        assert!(db.object_store_recovery(f.root, f.scope).unwrap().is_none());
        assert!(journal
            .commit(Some(&current), &current, f.checkpoint())
            .is_err());
        current
    };
    std::fs::remove_file(f.dir.path().join("original")).unwrap();
    f.reopen();
    let db = f.db("cleared");
    let journal = f.journal(&db);
    assert!(journal.recover().unwrap().is_none());
    let durable = f.control.durability().unwrap();
    let original = durable.recover(f.root).unwrap();
    assert!(journal.commit(None, &f.state(), f.checkpoint()).is_err());
    let mut raw = f.checkpoint();
    raw.state = f.state().changes(None).unwrap();
    assert!(durable.commit(f.root, &raw).is_err());
    assert_eq!(durable.recover(f.root).unwrap().head(), original.head());
    let mut wrong_writer = f.journal(&db);
    wrong_writer.scope.writer = B;
    assert!(wrong_writer.reactivate().is_err());
    let mut wrong_installation = f.journal(&db);
    wrong_installation.installation = echo_core::domain::object_store::writer::Installation::load(
        f.root,
        f.scope.local,
        Uuid::new_v4(),
    )
    .unwrap();
    assert!(wrong_installation.reactivate().is_err());
    assert_eq!(durable.recover(f.root).unwrap().head(), original.head());
    let restored = journal.reactivate().unwrap();
    assert_eq!(restored, expected);
    assert_eq!(restored.writer.pending()[0].operation_id, newer);
    assert_eq!(
        db.object_store_recovery(f.root, f.scope).unwrap(),
        Some(restored)
    );
    assert_eq!(
        f.journal(&f.db("after-reactivation"))
            .recover()
            .unwrap()
            .unwrap(),
        expected
    );
    assert_eq!(store.0.lock().unwrap().publications, 2);
}
