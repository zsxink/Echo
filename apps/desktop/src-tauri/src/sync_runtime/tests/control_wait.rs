//! Control queue timeouts clean up admission and share one operation budget.

use super::*;
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::sync::{AuthorityId, Epoch, LibraryId};

struct FastCycle;

impl SyncCyclePort for FastCycle {
    fn sync_now(&self, _: SyncRole) -> Result<bool, SyncRuntimeError> {
        Ok(true)
    }
}

fn fixture() -> (tempfile::TempDir, Arc<SyncRuntime>) {
    let directory = tempfile::tempdir().unwrap();
    let database = Arc::new(SqliteDatabase::open(directory.path().join("echo.sqlite")).unwrap());
    let root = LibraryRootId::new();
    database
        .upsert(&LibraryRoot::new(
            root,
            directory.path().join("library"),
            true,
            true,
        ))
        .unwrap();
    let binding = SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    };
    database.bind_sync_library(binding, false, root).unwrap();
    let runtime = Arc::new(SyncRuntime::new(database, None, Some(Arc::new(FastCycle))));
    runtime.set_started(
        root,
        binding,
        SyncRole::Peer,
        "https://127.0.0.1:50826".into(),
    );
    (directory, runtime)
}

fn wait_for_manual(runtime: &SyncRuntime) {
    // The admission itself is bounded by the runtime's control budget, but the
    // observation happens on a loaded runner: the poll window is generous so
    // that scheduling noise is never read as a missing admission.
    let deadline = Instant::now() + Duration::from_secs(10);
    while runtime.inner.lock().unwrap().manual_cycle_cancel.is_none() {
        assert!(Instant::now() < deadline, "manual cycle was never admitted");
        thread::park_timeout(Duration::from_millis(1));
    }
}

#[test]
fn manual_queue_timeout_clears_admission_and_allows_retry() {
    let (_directory, runtime) = fixture();
    let (statuses, events) = mpsc::channel();
    runtime.set_status_notifier(Arc::new(move |status| statuses.send(status).unwrap()));
    runtime.start_sync_loop(SyncRole::Peer).unwrap();
    while events.recv_timeout(Duration::from_secs(2)).unwrap().state != SyncState::Connected {}
    let cycle = runtime.cycle.lock().unwrap();
    let waiting = Arc::clone(&runtime);
    let (finished, result) = mpsc::channel();
    let started = Instant::now();
    let waiter = thread::spawn(move || {
        finished
            .send(waiting.sync_now_with_control_budget(Duration::from_millis(40)))
            .unwrap();
    });
    assert_eq!(
        result
            .recv_timeout(Duration::from_millis(250))
            .unwrap()
            .unwrap_err(),
        SyncRuntimeError::Busy
    );
    assert!(started.elapsed() < Duration::from_millis(250));
    waiter.join().unwrap();
    assert!(runtime.inner.lock().unwrap().manual_cycle_cancel.is_none());
    assert_eq!(runtime.status().state, SyncState::Connected);
    drop(cycle);
    assert!(
        runtime.sync_now().is_ok(),
        "a timed-out queue must be retryable"
    );
    runtime.stop().unwrap();
}

#[test]
fn pause_interrupts_an_unstarted_manual_cycle_without_leaving_it_busy() {
    let (_directory, runtime) = fixture();
    let cycle = runtime.cycle.lock().unwrap();
    let waiting = Arc::clone(&runtime);
    let (finished, result) = mpsc::channel();
    let waiter = thread::spawn(move || finished.send(waiting.sync_now()).unwrap());
    wait_for_manual(&runtime);
    let started = Instant::now();
    assert_eq!(
        runtime
            .pause_with_control_budget(Duration::from_millis(60))
            .unwrap_err(),
        SyncRuntimeError::Busy
    );
    assert_eq!(
        result
            .recv_timeout(Duration::from_millis(250))
            .unwrap()
            .unwrap_err(),
        SyncRuntimeError::Busy
    );
    assert!(started.elapsed() < Duration::from_millis(250));
    waiter.join().unwrap();
    assert!(runtime.inner.lock().unwrap().manual_cycle_cancel.is_none());
    assert_eq!(runtime.status().state, SyncState::Connected);
    drop(cycle);
    assert_eq!(runtime.pause().unwrap().state, SyncState::Paused);
    runtime.stop().unwrap();
}

#[test]
fn transition_and_cycle_queueing_share_one_control_deadline() {
    let (_directory, runtime) = fixture();
    let transition = runtime.transition.lock().unwrap();
    let cycle = runtime.cycle.lock().unwrap();
    let waiting = Arc::clone(&runtime);
    let (finished, result) = mpsc::channel();
    let waiter = thread::spawn(move || {
        // The clock starts with the budget, so a runner that schedules this
        // thread late cannot shorten or stretch the measured wait.
        let started = Instant::now();
        let outcome = waiting.sync_now_with_control_budget(Duration::from_secs(3));
        finished.send((started, outcome)).unwrap();
    });
    // The transition lock is held for a whole second: long enough that a
    // budget restarted at the second lock would land a visible second later,
    // and short enough that the waiter's own budget still outlives the hold
    // on a loaded runner.
    thread::sleep(Duration::from_secs(1));
    drop(transition);
    wait_for_manual(&runtime);
    let (started, outcome) = result.recv_timeout(Duration::from_secs(4)).unwrap();
    assert_eq!(outcome.unwrap_err(), SyncRuntimeError::Busy);
    // The shared deadline expires three seconds after the budget started. A
    // budget restarted at the cycle lock would expire four seconds after it.
    assert!(
        started.elapsed() < Duration::from_millis(3500),
        "queue budgets were restarted between locks"
    );
    waiter.join().unwrap();
    assert!(runtime.inner.lock().unwrap().manual_cycle_cancel.is_none());
    drop(cycle);
}

struct CompletingCycle {
    entered: mpsc::Sender<()>,
    release: Mutex<Option<mpsc::Receiver<()>>>,
}

impl SyncCyclePort for CompletingCycle {
    fn sync_now(&self, _: SyncRole) -> Result<bool, SyncRuntimeError> {
        let release = self.release.lock().unwrap().take();
        if let Some(release) = release {
            self.entered.send(()).unwrap();
            release.recv().unwrap();
        }
        Ok(true)
    }
}

#[test]
fn manual_execution_outlives_queue_budget_and_keeps_completion_on_transition_contention() {
    let (_directory, runtime) = fixture();
    let (entered, running) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    // Replace the private test port before any work is started.
    let mut runtime = Arc::try_unwrap(runtime).ok().unwrap();
    runtime.cycle_port = Some(Arc::new(CompletingCycle {
        entered,
        release: Mutex::new(Some(gate)),
    }));
    let runtime = Arc::new(runtime);
    let (statuses, events) = mpsc::channel();
    runtime.set_status_notifier(Arc::new(move |status| statuses.send(status).unwrap()));
    let waiting = Arc::clone(&runtime);
    let (finished, result) = mpsc::channel();
    let waiter = thread::spawn(move || {
        finished
            .send(waiting.sync_now_with_control_budget(Duration::from_millis(40)))
            .unwrap();
    });
    running.recv_timeout(Duration::from_secs(2)).unwrap();
    let transition = runtime.transition.lock().unwrap();
    assert!(
        matches!(
            result.recv_timeout(Duration::from_millis(70)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ),
        "admitted durable work must not be abandoned on the queue deadline"
    );
    release.send(()).unwrap();
    assert_eq!(
        result
            .recv_timeout(Duration::from_millis(250))
            .unwrap()
            .unwrap_err(),
        SyncRuntimeError::Busy
    );
    waiter.join().unwrap();
    assert!(runtime.inner.lock().unwrap().manual_cycle_cancel.is_none());
    assert_eq!(runtime.status().state, SyncState::Connected);
    assert!(
        runtime.status().catalog_changed,
        "completed durable changes must remain visible when final transition queueing fails"
    );
    assert!(
        events
            .recv_timeout(Duration::from_millis(250))
            .unwrap()
            .catalog_changed,
        "completion must notify the UI before command error reporting can replace the snapshot"
    );
    drop(transition);
    runtime.stop().unwrap();
}

#[test]
fn pause_timeout_retains_host_listener_until_a_retry_can_join_it() {
    struct ReleaseOnDrop(mpsc::Sender<()>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let (_directory, runtime) = fixture();
    runtime
        .database
        .set_sync_session_intent(SyncSessionIntent::Enabled)
        .unwrap();
    let (stop, stopped) = oneshot::channel();
    let (release, blocking) = mpsc::channel();
    let host_thread = thread::spawn(move || {
        let _ = stopped.blocking_recv();
        let _ = blocking.recv();
    });
    {
        let mut inner = runtime.inner.lock().unwrap();
        inner.status.role = SyncRole::Host;
        inner.status.state = SyncState::Hosting;
        inner.host = Some(HostWorker {
            stop: Some(stop),
            thread: Some(host_thread),
        });
    }
    // Ensure the blocking thread is released before runtime destruction on panic.
    let release = ReleaseOnDrop(release);
    let started = Instant::now();
    assert_eq!(
        runtime
            .pause_with_control_budget(Duration::from_millis(40))
            .unwrap_err(),
        SyncRuntimeError::Busy
    );
    assert!(started.elapsed() < Duration::from_millis(250));
    {
        let inner = runtime.inner.lock().unwrap();
        let host = inner
            .host
            .as_ref()
            .expect("unfinished listener must stay tracked");
        assert!(
            host.stop.is_none(),
            "pause must send the listener stop signal"
        );
        assert!(!host.thread.as_ref().unwrap().is_finished());
        assert_ne!(inner.status.state, SyncState::Paused);
    }
    assert_eq!(
        runtime
            .database
            .current_sync_configuration()
            .unwrap()
            .unwrap()
            .session_intent,
        SyncSessionIntent::Enabled
    );
    release.0.send(()).unwrap();
    assert_eq!(runtime.pause().unwrap().state, SyncState::Paused);
    assert!(runtime.inner.lock().unwrap().host.is_none());
    runtime.stop().unwrap();
}
