//! Check the persistent constraints on the two directions independently.
use super::{
    member, Body, Choice, ControlPlanePort, Decision, Direction, Fact, Fixture, Head, Journal,
    Recovery, SqliteDatabase, Status, Uuid, A, G1, G2, OTHER, W,
};

#[test]
fn both_directions_are_unique_and_a_raw_batch_cannot_bypass_the_guard() {
    let mut f = Fixture::new(&[W, OTHER]);
    f.publish(&[G1, G2], &[], true);
    let p = f.preview();
    let select = |local, shared| Choice::Select { local, shared };
    assert!(!f.confirm(&p, &[select(W, G1), select(OTHER, G1)]));
    assert!(!f.confirm(&p, &[select(W, G1), select(W, G2)]));
    assert!(f.confirm(&p, &[select(W, G1)]));
    let map = f.journal().identities().unwrap();
    let mut mapping = *map.by_local(W).unwrap();
    mapping.local = OTHER;
    let mut batch = f.batch();
    batch
        .state
        .push(Fact::change(f.scope, Body::Identity { mapping }).unwrap());
    assert!(f
        .control
        .durability()
        .unwrap()
        .commit(f.root, &batch)
        .is_err());
    assert_eq!(f.journal().identities().unwrap(), map);
}

#[test]
fn retired_pairs_survive_replay_but_never_serve_as_live_references() {
    let mut f = Fixture::new(&[W]);
    f.publish(&[G1], &[], true);
    assert!(f.confirm(&f.preview(), &[Choice::Accept(W)]));
    let mapping = *f.journal().identities().unwrap().by_local(W).unwrap();
    f.publish(&[G2], &[G1], true);
    let p = f.preview();
    assert_eq!(p.decision(W), Decision::Deleted);
    assert!(f.confirm(&p, &[Choice::Retire(W)]));
    let map = f.journal().identities().unwrap();
    assert_eq!(map.by_shared(G1).unwrap().status, Status::Retired);
    assert!(map.translate(Direction::Outbound, &member(W)).is_err());
    assert!(!f.confirm(
        &f.preview(),
        &[Choice::Select {
            local: W,
            shared: G2
        }]
    ));
    let mut batch = f.batch();
    batch
        .state
        .push(Fact::change(f.scope, Body::Identity { mapping }).unwrap());
    assert!(f
        .control
        .durability()
        .unwrap()
        .commit(f.root, &batch)
        .is_err());
}

#[test]
fn detaching_freezes_history_and_another_writer_in_the_same_binding_recovers_it() {
    let mut f = Fixture::new(&[W]);
    f.publish(&[G1], &[], true);
    assert!(f.confirm(&f.preview(), &[Choice::Accept(W)]));
    let j = f.journal();
    j.suspend(&j.recover().unwrap().unwrap()).unwrap();
    assert!(j.identities().is_err());
    assert!(f
        .db
        .object_store_identities(f.root, f.scope)
        .unwrap()
        .is_none());
    let other = Head::initial(Uuid::new_v4(), A);
    for head in [&other, &f.catalog.snapshot().head] {
        let state = Recovery::new(
            f.scope.local,
            f.journal().installation.start(OTHER, head).unwrap(),
        );
        let next = Journal {
            scope: state.scope,
            ..f.journal()
        };
        next.commit(None, &state, f.batch()).unwrap();
        let map = next.identities().unwrap();
        assert_eq!(map.by_local(W).is_some(), head.library_id == f.scope.shared);
        assert_eq!(
            f.db.object_store_identities(f.root, state.scope).unwrap(),
            Some(map)
        );
        assert!(j.identities().is_err());
        next.suspend(&state).unwrap();
    }
    j.reactivate().unwrap();
    assert_eq!(j.identities().unwrap().by_local(W).unwrap().shared, G1);
}

#[test]
fn unverifiable_and_conflicting_audio_is_never_assumed_unique() {
    let mut f = Fixture::new(&[W, OTHER]);
    f.publish(&[G1], &[], true);
    f.evidence.verified.remove(&OTHER);
    assert_eq!(f.preview().decision(W), Decision::Review);
    assert_eq!(f.preview().decision(OTHER), Decision::MissingEvidence);
    f.evidence.verified.get_mut(&W).unwrap().byte_len += 1;
    assert!(f
        .journal()
        .preview_identities(&f.catalog, &f.evidence)
        .is_err());
    let mut single = Fixture::new(&[W]);
    single.publish(&[G1], &[], true);
    single.evidence.uncertain.insert(W);
    assert_eq!(single.preview().decision(W), Decision::Review);
}

#[test]
fn provisional_identity_stays_separate_until_observed_and_empty_restore_is_atomic() {
    let mut f = Fixture::new(&[W]);
    f.publish(&[], &[], true);
    assert!(f.confirm(
        &f.preview(),
        &[Choice::Propose {
            local: W,
            shared: G1
        }]
    ));
    assert_eq!(f.preview().decision(W), Decision::Proposed(G1));
    assert!(f
        .journal()
        .identities()
        .unwrap()
        .translate(Direction::Outbound, &member(W))
        .is_err());
    assert!(!f.confirm(&f.preview(), &[Choice::Acknowledge(W)]));
    f.publish(&[G1], &[], true);
    assert!(f.confirm(&f.preview(), &[Choice::Acknowledge(W)]));
    let mut empty = Fixture::new(&[]);
    empty.publish(&[G1], &[], false);
    let p = empty.preview();
    let choice = Choice::Restore {
        local: G1,
        shared: G1,
    };
    assert!(!empty.confirm(&p, &[choice]));
    let mut batch = empty.batch();
    batch.records.push(empty.song(G1));
    empty
        .journal()
        .confirm_identities(&empty.store, &p, &empty.evidence, &[choice], batch)
        .unwrap();
    assert_eq!(
        empty
            .journal()
            .identities()
            .unwrap()
            .by_shared(G1)
            .unwrap()
            .local,
        G1
    );
}

#[test]
fn migration_0036_rebuilds_both_directions_atomically_and_preserves_existing_rows() {
    let mut f = Fixture::new(&[W]);
    f.publish(&[G1], &[], true);
    assert!(f.confirm(&f.preview(), &[Choice::Accept(W)]));
    let map = f.journal().identities().unwrap();
    let path = f.dir.path().join("db");
    drop(f.db);
    let sql = rusqlite::Connection::open(&path).unwrap();
    sql.execute_batch(
        "DROP INDEX object_identity_local;
        DROP INDEX object_identity_shared;
        DELETE FROM schema_migrations WHERE version=36;
        CREATE TRIGGER fail_36 BEFORE INSERT ON schema_migrations WHEN NEW.version=36
        BEGIN SELECT RAISE(ABORT, 'test'); END;",
    )
    .unwrap();
    assert!(SqliteDatabase::open(&path).is_err());
    let indexes = || {
        sql.query_row("SELECT count(*) FROM sqlite_schema WHERE type='index' AND name IN ('object_identity_local','object_identity_shared')",[],|r|r.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(indexes(), 0);
    sql.execute_batch("DROP TRIGGER fail_36").unwrap();
    let db = SqliteDatabase::open(&path).unwrap();
    assert_eq!(indexes(), 2);
    assert_eq!(
        db.object_store_identities(f.root, f.scope).unwrap(),
        Some(map)
    );
    drop(db);
    sql.execute_batch("UPDATE schema_migrations SET checksum='wrong' WHERE version=36")
        .unwrap();
    assert!(SqliteDatabase::open(&path).is_err());
}

#[test]
fn a_previous_catalog_cannot_replace_a_newer_confirmed_mapping() {
    let mut f = Fixture::new(&[W]);
    let old = super::Catalog::load(&f.store).unwrap();
    f.publish(&[G1], &[], true);
    assert!(f.confirm(&f.preview(), &[Choice::Accept(W)]));
    assert!(f.journal().preview_identities(&old, &f.evidence).is_err());
}

#[test]
fn copied_binding_cannot_confirm_a_matching_identity_preview() {
    let mut f = Fixture::new(&[W]);
    f.publish(&[G1], &[], true);
    let preview = f.preview();
    let foreign = Journal {
        installation: echo_core::domain::object_store::writer::Installation::load(
            f.root,
            f.scope.local,
            Uuid::new_v4(),
        )
        .unwrap(),
        ..f.journal()
    };
    assert!(foreign.identities().is_err());
    assert!(foreign.preview_identities(&f.catalog, &f.evidence).is_err());
    assert!(foreign
        .confirm_identities(
            &f.store,
            &preview,
            &f.evidence,
            &[Choice::Accept(W)],
            f.batch()
        )
        .is_err());
    assert!(f.journal().identities().unwrap().by_local(W).is_none());
}
