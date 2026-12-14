//! A stale producer fence survives later root selection changes.

use super::*;

fn activate_other_root(database: &SqliteDatabase, directory: &std::path::Path) -> LibraryRootId {
    let root = LibraryRootId::new();
    database
        .upsert(&LibraryRoot::new(
            root,
            directory.join("second"),
            true,
            true,
        ))
        .unwrap();
    database.select_sync_context(root).unwrap();
    database
        .bind_sync_library(
            SyncBinding {
                library_id: LibraryId::new(),
                authority_id: AuthorityId::new(),
                epoch: Epoch::INITIAL,
            },
            false,
            root,
        )
        .unwrap();
    database
        .set_sync_session_intent(SyncSessionIntent::Enabled)
        .unwrap();
    root
}

fn release_old_cycle(session: &ParkedPeer) {
    session.release.0.as_ref().unwrap().send(()).unwrap();
    wait_until("the fenced old worker to finish", || {
        session
            .runtime
            .inner
            .lock()
            .unwrap()
            .sync_loop
            .as_ref()
            .unwrap()
            .thread
            .as_ref()
            .unwrap()
            .is_finished()
    });
}

#[test]
fn selecting_the_old_root_again_does_not_reopen_a_fenced_cycle() {
    let directory = tempfile::tempdir().unwrap();
    let session = parked_peer(directory.path());
    activate_other_root(&session.database, directory.path());
    assert_eq!(
        session
            .runtime
            .sync_now_with_control_budget(Duration::from_millis(60))
            .unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    // Returning to A restores its context, not the validity of its old producers.
    session
        .database
        .upsert(&LibraryRoot::new(
            session.root,
            directory.path().join("first"),
            true,
            true,
        ))
        .unwrap();
    session.database.select_sync_context(session.root).unwrap();
    release_old_cycle(&session);
    session.entered.store(false, Ordering::Release);
    assert_eq!(
        session.runtime.sync_now().unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert!(
        !session.entered.load(Ordering::Acquire),
        "cleanup must not admit a new cycle against a previously fenced session"
    );
    assert!(session.runtime.inner.lock().unwrap().sync_loop.is_none());
    assert!(!session.runtime.status().enabled);
    assert_eq!(
        current_intent(&session.database),
        SyncSessionIntent::Enabled
    );
}

#[test]
fn pause_as_the_first_command_after_an_abnormal_root_change_preserves_both_intents() {
    let directory = tempfile::tempdir().unwrap();
    let session = parked_peer(directory.path());
    let next_root = activate_other_root(&session.database, directory.path());
    let started = Instant::now();
    assert_eq!(
        session
            .runtime
            .pause_with_control_budget(Duration::from_millis(60))
            .unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert!(started.elapsed() < Duration::from_millis(300));
    assert!(session.cancellation.load(Ordering::Acquire));
    assert!(session.runtime.inner.lock().unwrap().session_fenced);
    assert_eq!(
        current_intent(&session.database),
        SyncSessionIntent::Enabled,
        "the new root's enabled intent must not be replaced by the old session's pause"
    );
    release_old_cycle(&session);
    assert_eq!(
        session.runtime.pause().unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert!(!session.runtime.status().enabled);
    assert_eq!(
        current_intent(&session.database),
        SyncSessionIntent::Enabled
    );
    session.database.select_sync_context(session.root).unwrap();
    assert_eq!(
        current_intent(&session.database),
        SyncSessionIntent::Enabled
    );
    session.database.select_sync_context(next_root).unwrap();
    assert_eq!(
        current_intent(&session.database),
        SyncSessionIntent::Enabled
    );
}

#[test]
fn root_mismatch_fences_a_stuck_old_cycle_without_changing_the_new_roots_intent() {
    let directory = tempfile::tempdir().unwrap();
    let session = parked_peer(directory.path());
    let runtime = &session.runtime;
    let database = &session.database;
    let root = session.root;
    // Simulate an abnormal activation which bypassed the normal root handoff.
    let next_root = LibraryRootId::new();
    database
        .upsert(&LibraryRoot::new(
            next_root,
            directory.path().join("second"),
            true,
            true,
        ))
        .unwrap();
    database.select_sync_context(next_root).unwrap();
    database
        .bind_sync_library(
            SyncBinding {
                library_id: LibraryId::new(),
                authority_id: AuthorityId::new(),
                epoch: Epoch::INITIAL,
            },
            false,
            next_root,
        )
        .unwrap();
    database
        .set_sync_session_intent(SyncSessionIntent::Paused)
        .unwrap();
    let started = Instant::now();
    assert_eq!(
        runtime
            .sync_now_with_control_budget(Duration::from_millis(60))
            .unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert!(started.elapsed() < Duration::from_millis(300));
    assert!(session.cancellation.load(Ordering::Acquire));
    {
        let inner = runtime.inner.lock().unwrap();
        assert_eq!(
            inner.root,
            Some(root),
            "a timed-out cleanup must keep tracking the old session"
        );
        assert!(inner.session_fenced);
        assert!(inner.sync_loop.is_some());
        assert_eq!(inner.status.state, SyncState::Failed);
    }
    assert_eq!(
        runtime.start_sync_loop(SyncRole::Peer).unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert_eq!(current_intent(database), SyncSessionIntent::Paused);
    assert_eq!(
        runtime
            .pause_with_control_budget(Duration::from_millis(40))
            .unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert_eq!(current_intent(database), SyncSessionIntent::Paused);
    session.release.0.as_ref().unwrap().send(()).unwrap();
    wait_until("the cancelled old worker to finish", || {
        runtime
            .inner
            .lock()
            .unwrap()
            .sync_loop
            .as_ref()
            .unwrap()
            .thread
            .as_ref()
            .unwrap()
            .is_finished()
    });
    assert_eq!(
        runtime.start_sync_loop(SyncRole::Peer).unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert_eq!(
        runtime.sync_now().unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert!(runtime.inner.lock().unwrap().sync_loop.is_none());
    assert!(!runtime.status().enabled);
    let next_configuration = database.current_sync_configuration().unwrap().unwrap();
    assert_eq!(next_configuration.local_root, next_root);
    assert_eq!(next_configuration.session_intent, SyncSessionIntent::Paused);
    database.select_sync_context(root).unwrap();
    assert_eq!(current_intent(database), SyncSessionIntent::Enabled);
}

#[path = "stale_pairing.rs"]
mod stale_pairing;
