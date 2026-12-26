//! T18. The directory alone must never confer authority on its recipient.
use super::{
    edit, playlist, terminal, Catalog, ChangeOrigin, Condition, ControlPlanePort, DeviceIdProvider,
    Digest, Fixture, Journal, LibraryRootId, MemoryStore, Outcome, PortableRecord, Publisher,
    Recovery, RootControlPlane, RootRegistry, Scope, Uuid, VersionStore, WriterState, A,
};
use echo_core::application::object_store::incremental::Incremental;
use echo_core::domain::object_store::{writer::Installation, Document, Receipt};
use std::{fs, path::Path};

fn copy_tree(source: &Path, dest: &Path) {
    fs::create_dir(dest).unwrap();
    for item in fs::read_dir(source).unwrap() {
        let item = item.unwrap();
        let target = dest.join(item.file_name());
        if item.file_type().unwrap().is_dir() {
            copy_tree(&item.path(), &target);
        } else {
            fs::copy(item.path(), target).unwrap();
        }
    }
}

fn duplicate(f: &Fixture) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library");
    copy_tree(&f.dir.path().join("library"), &path);
    let root = LibraryRootId::new();
    let registry = RootRegistry::new();
    registry.register(root, path);
    Fixture {
        dir,
        control: RootControlPlane::new(registry),
        root,
        scope: f.scope,
        head: f.head.clone(),
    }
}

fn hundred() -> (Fixture, MemoryStore, Recovery) {
    let mut f = Fixture::new();
    let mut cursor = f.state().writer.cursor();
    let last = Receipt {
        writer_id: A,
        batch_id: 99,
        result_version: 100,
        result: Outcome::Applied,
        intent_hash: Digest::of(b"99"),
    };
    f.head.version = 100;
    f.head.receipts.push(last);
    cursor.observed_version = 100;
    cursor.observed_digest = Digest::of(&f.head.encode().unwrap());
    cursor.last = Some(last);
    let store = MemoryStore::default();
    store.publish(Condition::Create, &f.head).unwrap();
    let mut writer = WriterState::restore(cursor, vec![], None).unwrap();
    let ids = terminal::seed(f.head.resource_space_id, &mut writer);
    let mut state = Recovery::new(f.scope.local, writer.clone());
    let db = f.db("original");
    let journal = f.journal(&db);
    journal.commit(None, &state, f.checkpoint()).unwrap();
    let publisher = Publisher {
        store: &store,
        writer_id: A,
        installation: journal.installation,
    };
    publisher
        .freeze(&Catalog::load(&store).unwrap(), &mut writer, &ids, |w| {
            journal.save_writer(&mut state, w)
        })
        .unwrap();
    assert_eq!(writer.frozen().unwrap().batch_id, 100);
    (f, store, state)
}

fn foreign<'a>(f: &'a Fixture, db: &'a super::SqliteDatabase) -> Journal<'a> {
    Journal {
        installation: Installation::load(f.root, f.scope.local, Uuid::new_v4()).unwrap(),
        ..f.journal(db)
    }
}

fn publish_next(f: &Fixture, store: &MemoryStore, frozen: &Recovery) {
    let db = f.db("original");
    let device = db.current_device_id();
    drop(db);
    fs::remove_file(f.dir.path().join("original")).unwrap();
    let db = f.db("rebuilt");
    assert_ne!(device, db.current_device_id());
    let journal = f.journal(&db);
    let mut state = journal.recover().unwrap().unwrap();
    assert_eq!(state.writer.frozen(), frozen.writer.frozen());
    let mut writer = state.writer.clone();
    let batch = writer.frozen().unwrap();
    let cancel = writer
        .successor(&batch.base, &batch.operations, Outcome::NotApplied)
        .unwrap();
    store
        .publish(Condition::Match(&batch.condition), &cancel)
        .unwrap();
    writer = writer.confirmed(&cancel).unwrap();
    journal.save_writer(&mut state, &writer).unwrap();
    let op = edit(OTHER, "newer");
    let id = op.operation_id;
    writer.queue(op).unwrap();
    journal.save_writer(&mut state, &writer).unwrap();
    let publisher = Publisher {
        store,
        writer_id: A,
        installation: journal.installation,
    };
    let mut catalog = Catalog::load(store).unwrap();
    publisher
        .freeze(&catalog, &mut writer, &[id], |w| {
            journal.save_writer(&mut state, w)
        })
        .unwrap()
        .publish(&mut catalog, store)
        .unwrap();
    writer = writer.confirmed(&catalog.snapshot().head).unwrap();
    journal.save_writer(&mut state, &writer).unwrap();
    assert_eq!(writer.last().unwrap().batch_id, 101);
}

const OTHER: Uuid = Uuid::from_u128(901);
fn check_copy(f: &Fixture, store: &MemoryStore, frozen: &Recovery) -> Scope {
    let db = f.db("foreign");
    let lost = foreign(f, &db);
    assert!(lost.recover().is_err());
    assert!(Incremental::open(&lost, store).is_err());
    let mut attempted = frozen.clone();
    assert!(lost.save_writer(&mut attempted, &frozen.writer).is_err());
    let journal = lost.confirm_join(store).unwrap();
    assert_ne!(journal.scope.writer, A);
    let mut pass = Incremental::open(&journal, store).unwrap();
    assert_eq!(pass.prior_writers().len(), 1);
    let prior = &pass.prior_writers()[0];
    assert!(prior.pending());
    assert_eq!(prior.terminal, None);
    assert_eq!(prior.retained.writer.frozen(), frozen.writer.frozen());
    assert_eq!(prior.retained.writer.pending().len(), 5);
    assert!(pass.state().writer.pending().is_empty());
    while pass
        .apply_next(&journal, |incoming, _| {
            let records = incoming
                .records
                .iter()
                .map(|value| {
                    let super::Record::Playlist {
                        playlist_id, name, ..
                    } = value
                    else {
                        panic!("old member or statistics replayed")
                    };
                    let PortableRecord::Playlist(mut inbound) = playlist(&db, name) else {
                        unreachable!()
                    };
                    inbound.playlist_uuid = *playlist_id;
                    PortableRecord::Playlist(inbound)
                })
                .collect();
            Ok(Some(f.batch(ChangeOrigin::Remote, records)))
        })
        .unwrap()
    {}
    assert_eq!(pass.remaining(), 0);
    assert!(!pass.finish(&journal, store, true).unwrap());
    let publisher = Publisher {
        store,
        writer_id: journal.scope.writer,
        installation: journal.installation,
    };
    let before = store.0.lock().unwrap().publications;
    let pass = pass
        .publish_ready(&journal, &publisher, |_| panic!("old reservation"))
        .unwrap();
    assert_eq!(store.0.lock().unwrap().publications, before);
    let PortableRecord::Playlist(mut new) = playlist(&db, "independent") else {
        unreachable!()
    };
    new.playlist_uuid = Uuid::new_v4();
    new.display_name = new.playlist_uuid.to_string();
    let request = f.batch(ChangeOrigin::LocalEdit, vec![PortableRecord::Playlist(new)]);
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &request)
        .unwrap();
    let mut pass = pass.refresh(&journal, store).unwrap();
    assert_eq!(
        pass.admit_edits(&journal, db.current_device_id()).unwrap(),
        1
    );
    let mut pass = pass
        .publish_ready(&journal, &publisher, |_| panic!("old reservation"))
        .unwrap();
    assert_eq!(pass.state().writer.last().unwrap().batch_id, 1);
    assert!(!pass.finish(&journal, store, true).unwrap());
    let head = store.head(None).unwrap().unwrap().head;
    assert_eq!(
        head.receipts
            .iter()
            .find(|r| r.writer_id == A)
            .unwrap()
            .batch_id,
        101
    );
    assert_eq!(store.0.lock().unwrap().publications, before + 1);
    let mut reopened = Incremental::open(&journal, store).unwrap();
    assert_eq!(
        reopened.prior_writers()[0].retained.writer.frozen(),
        frozen.writer.frozen()
    );
    assert!(!reopened.finish(&journal, store, true).unwrap());
    reopened.accept_current(&journal, store, A).unwrap();
    let mut accepted = Incremental::open(&journal, store).unwrap();
    assert!(accepted.prior_writers()[0].accepted.is_some());
    assert!(!accepted.prior_writers()[0].pending());
    assert_eq!(
        accepted.prior_writers()[0].retained.writer.frozen(),
        frozen.writer.frozen()
    );
    assert!(accepted.finish(&journal, store, true).unwrap());
    assert_eq!(store.0.lock().unwrap().publications, before + 1);
    journal.scope
}

#[test]
fn sql_rebuild_and_foreign_installations_diverge_after_the_hundredth_receipt_is_replaced() {
    let (f, store, state) = hundred();
    let copy = duplicate(&f);
    let mut reinstall = duplicate(&f);
    reinstall.root = f.root;
    reinstall.reopen();
    publish_next(&f, &store, &state);
    // A second process with the real credentials and stale sequence must halt.
    let db = reinstall.db("clone");
    assert!(Incremental::open(&reinstall.journal(&db), &store).is_err());
    assert!(reinstall.journal(&db).confirm_join(&store).is_err());
    let b = check_copy(&copy, &store, &state);
    let a = check_copy(&reinstall, &store, &state);
    assert_ne!(b.writer, a.writer);
}

#[test]
fn reauthorization_cannot_bypass_an_equivocating_writer_or_a_rollback() {
    let (f, store, state) = hundred();
    let db = f.db("other");
    let batch = state.writer.frozen().unwrap();
    let mut wrong = batch.candidate.clone();
    wrong.receipts[0].intent_hash = Digest::of(b"other writer");
    store
        .publish(Condition::Match(&batch.condition), &wrong)
        .unwrap();
    assert!(foreign(&f, &db).confirm_join(&store).is_err());
    let mut back = f.head.clone();
    back.version = 99;
    back.receipts.clear();
    let rollback = MemoryStore::default();
    rollback.publish(Condition::Create, &back).unwrap();
    assert!(foreign(&f, &db).confirm_join(&rollback).is_err());
    assert_eq!(
        f.journal(&db).recover().unwrap().unwrap().writer.frozen(),
        Some(batch)
    );
}

#[test]
fn acceptance_rechecks_the_displayed_root_and_directory_until_the_decision_is_durable() {
    let (f, store, state) = hundred();
    let db = f.db("other");
    let journal = foreign(&f, &db).confirm_join(&store).unwrap();
    let mut pass = Incremental::open(&journal, &store).unwrap();
    let old = state.writer.frozen().unwrap();
    let cancel = state
        .writer
        .successor(&old.base, &old.operations, Outcome::NotApplied)
        .unwrap();
    store
        .publish(Condition::Match(&old.condition), &cancel)
        .unwrap();
    assert!(pass.accept_current(&journal, &store, A).is_err());
    let mut pass = pass.refresh(&journal, &store).unwrap();
    let review = &pass.prior_writers()[0];
    assert_eq!(review.terminal.unwrap().result, Outcome::NotApplied);
    assert!(review.pending());
    assert!(review.accepted.is_none());
    let request = f.batch(
        ChangeOrigin::LocalEdit,
        vec![playlist(&db, "blocked dependency")],
    );
    f.control
        .durability()
        .unwrap()
        .commit(f.root, &request)
        .unwrap();
    assert!(pass.accept_current(&journal, &store, A).is_err());
    let mut pass = Incremental::open(&journal, &store).unwrap();
    assert_eq!(
        pass.admit_edits(&journal, db.current_device_id()).unwrap(),
        1
    );
    let publisher = Publisher {
        store: &store,
        writer_id: journal.scope.writer,
        installation: journal.installation,
    };
    let pass = pass
        .publish_ready(&journal, &publisher, |_| panic!("foreign original"))
        .unwrap();
    assert!(pass.state().writer.last().is_none());
    assert_eq!(pass.state().writer.pending().len(), 1);
    assert_eq!(pass.prior_writers()[0].retained.writer.frozen(), Some(old));
    assert_eq!(store.0.lock().unwrap().publications, 2);
}

#[test]
fn a_verified_applied_receipt_resolves_only_the_proven_frozen_operations_on_a_copy() {
    let (f, store, state) = hundred();
    let old = state.writer.frozen().unwrap();
    store
        .publish(Condition::Match(&old.condition), &old.candidate)
        .unwrap();
    let db = f.db("other");
    let journal = foreign(&f, &db).confirm_join(&store).unwrap();
    let pass = Incremental::open(&journal, &store).unwrap();
    assert_eq!(
        pass.prior_writers()[0].terminal.unwrap().result,
        Outcome::Applied
    );
    assert!(!pass.prior_writers()[0].pending());
    assert!(pass.state().writer.last().is_none());
    assert!(pass.state().writer.pending().is_empty());
    assert_eq!(pass.prior_writers()[0].retained.writer.frozen(), Some(old));
    assert_eq!(store.0.lock().unwrap().publications, 2);
}

#[test]
fn a_detached_frozen_writer_cannot_be_dropped_by_starting_an_empty_binding() {
    let (f, store, state) = hundred();
    let db = f.db("other");
    f.journal(&db).suspend(&state).unwrap();
    let lost = foreign(&f, &db);
    let fresh = Recovery::new(
        f.scope.local,
        lost.installation.start(Uuid::new_v4(), &f.head).unwrap(),
    );
    let bypass = Journal {
        scope: fresh.scope,
        installation: lost.installation,
        ..f.journal(&db)
    };
    assert!(bypass.commit(None, &fresh, f.checkpoint()).is_err());
    let next = lost.confirm_join(&store).unwrap();
    let pass = Incremental::open(&next, &store).unwrap();
    assert_eq!(
        pass.prior_writers()[0].retained.writer.frozen(),
        state.writer.frozen()
    );
    assert!(pass.has_pending());
}

#[test]
fn copied_library_can_reissue_a_reviewed_playlist_as_a_fresh_edit_only_once() {
    let (original, store, frozen) = hundred();
    let copy = duplicate(&original);
    let db = copy.db("new-install");
    let journal = foreign(&copy, &db).confirm_join(&store).unwrap();
    let publisher = Publisher {
        store: &store,
        writer_id: journal.scope.writer,
        installation: journal.installation,
    };
    let pass = Incremental::open(&journal, &store).unwrap();
    let (pass, count) = pass
        .submit_new_edit(&journal, &store, A, &publisher)
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(pass.state().writer.last().unwrap().batch_id, 1);
    assert_eq!(
        pass.prior_writers()[0].retained.writer.frozen(),
        frozen.writer.frozen()
    );
    let current = store.head(None).unwrap().unwrap();
    assert_eq!(
        current
            .head
            .receipts
            .iter()
            .find(|r| r.writer_id == A)
            .unwrap()
            .batch_id,
        99
    );
    let reopened = Incremental::open(&journal, &store).unwrap();
    assert!(!reopened.prior_writers()[0].pending());
    assert!(reopened
        .submit_new_edit(&journal, &store, A, &publisher)
        .is_err());
    assert!(store.head(Some(&current.token)).unwrap().is_none());
}
