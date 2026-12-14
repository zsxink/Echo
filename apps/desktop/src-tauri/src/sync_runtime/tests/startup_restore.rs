//! The startup restoration runs off the startup path.
//!
//! The dispatch must return before the session is provisioned, an explicit
//! user transition must fence an in-flight attempt, a failed restoration must
//! stay diagnosable without losing the saved binding, and a library that did
//! not enable sync must not produce any network traffic at all.

use std::sync::atomic::AtomicUsize;

use super::*;
use echo_core::application::ports::LibraryRepository;
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::sync::{AuthorityId, Epoch, LibraryId, SyncBinding, SyncSessionIntent};

/// A provisioner whose peer start can be parked, so a test can observe the
/// window between the dispatch and the restored session.
struct ParkableProvisioner {
    database: Arc<SqliteDatabase>,
    binding: SyncBinding,
    starts: AtomicUsize,
    fail: AtomicBool,
    park: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

impl ParkableProvisioner {
    fn new(database: Arc<SqliteDatabase>, binding: SyncBinding) -> Arc<Self> {
        Arc::new(Self {
            database,
            binding,
            starts: AtomicUsize::new(0),
            fail: AtomicBool::new(false),
            park: Mutex::new(None),
        })
    }

    /// Make the next peer start wait. The returned receiver reports that the
    /// provisioning was reached, the sender releases it again.
    fn park_next_start(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (reached, reached_rx) = mpsc::channel();
        let (resume_tx, resume) = mpsc::channel();
        *self.park.lock().unwrap() = Some((reached, resume));
        (reached_rx, resume_tx)
    }

    fn started(&self) -> usize {
        self.starts.load(Ordering::Acquire)
    }
}

impl SyncProvisioner for ParkableProvisioner {
    fn host(&self, _: LibraryRootId) -> Result<ProvisionedHost, SyncRuntimeError> {
        self.starts.fetch_add(1, Ordering::AcqRel);
        Err(SyncRuntimeError::Unconfigured)
    }

    fn peer(&self, root: LibraryRootId) -> Result<ProvisionedPeer, SyncRuntimeError> {
        self.starts.fetch_add(1, Ordering::AcqRel);
        let park = self.park.lock().unwrap().take();
        if let Some((reached, resume)) = park {
            let _ = reached.send(());
            let _ = resume.recv();
        }
        if self.fail.load(Ordering::Acquire) {
            return Err(SyncRuntimeError::SyncConnectionFailed);
        }
        self.database
            .bind_sync_library(self.binding, false, root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        Ok(ProvisionedPeer {
            binding: self.binding,
            address: "https://127.0.0.1:50826".to_owned(),
            host_device_id: echo_core::domain::sync::DeviceId::new(),
        })
    }

    fn revoke_device(&self, _: &str) -> Result<(), SyncRuntimeError> {
        Ok(())
    }

    fn leave_sync(&self, _: LibraryRootId) -> Result<(), SyncRuntimeError> {
        Ok(())
    }

    fn complete_peer_pairing(
        &self,
        _: LibraryRootId,
        _: &PairingHostDescriptor,
        _: &str,
        _: &PairingGrantDto,
    ) -> Result<(), SyncRuntimeError> {
        Err(SyncRuntimeError::Unconfigured)
    }
}

/// Minimal cycle port so a restored session can start its loop. It never
/// performs network work and parks until the session is cancelled.
struct ParkedCyclePort;

impl SyncCyclePort for ParkedCyclePort {
    fn sync_now(&self, _: SyncRole) -> Result<bool, SyncRuntimeError> {
        Ok(false)
    }
    fn sync_now_with_progress(
        &self,
        _: SyncRole,
        cancelled: Arc<AtomicBool>,
        _: Option<ProgressNotifier>,
    ) -> Result<bool, SyncRuntimeError> {
        let mut waited = 0_u32;
        while !cancelled.load(Ordering::Acquire) && waited < 10_000 {
            std::thread::sleep(Duration::from_millis(1));
            waited += 1;
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(SyncRuntimeError::Busy);
        }
        Ok(false)
    }
    fn watch_host_commits(
        &self,
        cancelled: Arc<AtomicBool>,
        _: Duration,
    ) -> Result<WatchOutcome, SyncRuntimeError> {
        let mut waited = 0_u32;
        while !cancelled.load(Ordering::Acquire) && waited < 10_000 {
            std::thread::sleep(Duration::from_millis(1));
            waited += 1;
        }
        Ok(WatchOutcome::BudgetElapsed)
    }
}

/// Every status the runtime published, in order.
#[derive(Clone, Default)]
struct Published(Arc<Mutex<Vec<SyncStatus>>>);

impl Published {
    fn states(&self) -> Vec<SyncState> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|status| status.state)
            .collect()
    }

    fn attach(&self, runtime: &SyncRuntime) {
        let published = self.clone();
        runtime.set_status_notifier(Arc::new(move |status| {
            published.0.lock().unwrap().push(status);
        }));
    }
}

fn fixture() -> (
    tempfile::TempDir,
    Arc<SqliteDatabase>,
    Arc<ParkableProvisioner>,
) {
    let directory = tempfile::tempdir().unwrap();
    let database = Arc::new(SqliteDatabase::open(directory.path().join("echo.sqlite")).unwrap());
    let root = LibraryRootId::new();
    LibraryRepository::upsert(
        database.as_ref(),
        &LibraryRoot::new(root, directory.path().join("library"), true, true),
    )
    .unwrap();
    let binding = SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    };
    database.bind_sync_library(binding, false, root).unwrap();
    let provisioner = ParkableProvisioner::new(Arc::clone(&database), binding);
    (directory, database, provisioner)
}

fn runtime(
    database: Arc<SqliteDatabase>,
    provisioner: Arc<ParkableProvisioner>,
) -> Arc<SyncRuntime> {
    Arc::new(SyncRuntime::new(
        database,
        Some(provisioner),
        Some(Arc::new(ParkedCyclePort)),
    ))
}

/// Wait until `condition` holds, bounded by a generous deadline.
fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !condition() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The dispatch must not wait for the provisioning: the startup path is the
/// first screen's latency budget.
#[test]
fn the_startup_dispatch_returns_before_the_session_is_restored() {
    let (_directory, database, provisioner) = fixture();
    database
        .set_sync_session_intent(SyncSessionIntent::Enabled)
        .unwrap();
    let (reached, resume) = provisioner.park_next_start();
    let runtime = runtime(Arc::clone(&database), provisioner);
    let published = Published::default();
    published.attach(&runtime);

    // A watchdog releases the provisioning, so a regression fails the
    // assertion below instead of hanging the test.
    let watchdog = resume.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(3));
        let _ = watchdog.send(());
    });

    let started = std::time::Instant::now();
    runtime.start_saved_session_restore().unwrap();
    let dispatch = started.elapsed();

    assert!(
        dispatch < Duration::from_secs(1),
        "the dispatch waited {dispatch:?} for the provisioning"
    );
    reached
        .recv_timeout(Duration::from_secs(2))
        .expect("the background attempt provisions the session");
    assert!(
        !runtime.status().enabled,
        "the session is still being restored"
    );
    assert_eq!(
        published.states(),
        vec![SyncState::Restoring],
        "the pending restoration is a visible state"
    );

    resume.send(()).unwrap();
    wait_until("the restored session", || runtime.status().enabled);
    assert!(
        !published.states().contains(&SyncState::Failed),
        "a restored session never reports a failure: {:?}",
        published.states()
    );
    runtime.shutdown().unwrap();
}

/// A failed restoration is diagnosable and keeps the saved binding and the
/// persisted intent.
#[test]
fn a_failed_startup_restore_is_diagnosable_and_keeps_the_saved_binding() {
    let (_directory, database, provisioner) = fixture();
    database
        .set_sync_session_intent(SyncSessionIntent::Enabled)
        .unwrap();
    provisioner.fail.store(true, Ordering::Release);
    let runtime = runtime(Arc::clone(&database), provisioner);
    let published = Published::default();
    published.attach(&runtime);

    runtime.start_saved_session_restore().unwrap();

    wait_until("the failed restoration", || {
        published.states().contains(&SyncState::Failed)
    });
    let status = runtime.status();
    assert!(!status.enabled);
    assert_eq!(status.state, SyncState::Failed);
    assert_eq!(
        status.last_error.as_deref(),
        Some(SyncRuntimeError::SyncConnectionFailed.message_key())
    );
    assert_eq!(status.restore_attempts, Some(1));

    // The failure never discards the saved binding or the persisted intent.
    let configuration = database.current_sync_configuration().unwrap().unwrap();
    assert_eq!(configuration.session_intent, SyncSessionIntent::Enabled);
    assert_eq!(
        configuration.local_root,
        database.active_root().unwrap().unwrap().id()
    );
    runtime.shutdown().unwrap();
}

/// An explicit user transition advances the generation, so an attempt that is
/// still provisioning must not publish its result afterwards.
#[test]
fn stopping_sync_fences_an_in_flight_startup_restore() {
    assert_cancelled_start(
        |runtime| runtime.stop().map(drop),
        SyncSessionIntent::Stopped,
    );
}

#[test]
fn leave_and_root_handoff_fence_the_restore_before_admission() {
    assert_cancelled_start(
        |runtime| runtime.leave_sync().map(drop),
        SyncSessionIntent::Stopped,
    );
    assert_cancelled_start(
        |runtime| runtime.begin_root_handoff().map(drop),
        SyncSessionIntent::Enabled,
    );
}

fn assert_cancelled_start(
    cancel: fn(&SyncRuntime) -> Result<(), SyncRuntimeError>,
    expected_intent: SyncSessionIntent,
) {
    let (_directory, database, provisioner) = fixture();
    database
        .set_sync_session_intent(SyncSessionIntent::Enabled)
        .unwrap();
    let (reached, resume) = provisioner.park_next_start();
    let runtime = runtime(Arc::clone(&database), provisioner);
    let published = Published::default();
    published.attach(&runtime);

    runtime.start_saved_session_restore().unwrap();
    reached
        .recv_timeout(Duration::from_secs(2))
        .expect("the background attempt provisions the session");

    let generation = runtime
        .restore_retry
        .lock()
        .unwrap()
        .generation
        .load(Ordering::Acquire);
    let stopper = {
        let runtime = Arc::clone(&runtime);
        thread::spawn(move || cancel(&runtime))
    };
    // The stop fences the attempt before it waits for the transition lock the
    // attempt is holding.
    wait_until("the fenced generation", || {
        runtime
            .restore_retry
            .lock()
            .unwrap()
            .generation
            .load(Ordering::Acquire)
            != generation
    });
    resume.send(()).unwrap();
    stopper.join().unwrap().unwrap();

    let states = published.states();
    assert!(
        !states.contains(&SyncState::Connected) && !states.contains(&SyncState::Hosting),
        "a fenced attempt must not publish a session: {states:?}"
    );
    assert_no_admission(&runtime);
    assert_eq!(
        database
            .current_sync_configuration()
            .unwrap()
            .unwrap()
            .session_intent,
        expected_intent
    );
    runtime.shutdown().unwrap();
}

/// A library that did not enable sync is closed on purpose: the dispatch
/// starts nothing, so no discovery, listener or connection traffic is
/// produced.
#[test]
fn a_library_without_an_enabled_intent_starts_no_restore() {
    for intent in [SyncSessionIntent::Stopped, SyncSessionIntent::Paused] {
        let (_directory, database, provisioner) = fixture();
        database.set_sync_session_intent(intent).unwrap();
        let runtime = runtime(Arc::clone(&database), provisioner.clone());
        let published = Published::default();
        published.attach(&runtime);

        runtime.start_saved_session_restore().unwrap();
        thread::sleep(Duration::from_millis(50));

        assert_eq!(
            provisioner.started(),
            0,
            "a closed library must not provision anything"
        );
        assert!(published.states().is_empty());
        assert!(!runtime.status().enabled);
        runtime.shutdown().unwrap();
    }
}

/// The exit path joins the background worker: no thread outlives the runtime.
#[test]
fn shutdown_joins_the_background_restore_worker() {
    let (_directory, database, provisioner) = fixture();
    database
        .set_sync_session_intent(SyncSessionIntent::Enabled)
        .unwrap();
    let (reached, resume) = provisioner.park_next_start();
    let runtime = runtime(Arc::clone(&database), provisioner);

    runtime.start_saved_session_restore().unwrap();
    reached
        .recv_timeout(Duration::from_secs(2))
        .expect("the background attempt provisions the session");
    assert!(
        runtime.restore_retry.lock().unwrap().worker.is_some(),
        "the restoration runs on its own thread"
    );

    let closer = {
        let runtime = Arc::clone(&runtime);
        thread::spawn(move || runtime.shutdown())
    };
    resume.send(()).unwrap();
    closer.join().unwrap().unwrap();

    assert!(
        runtime.restore_retry.lock().unwrap().worker.is_none(),
        "the exit path joined the worker"
    );
}

fn assert_no_admission(runtime: &SyncRuntime) {
    let inner = runtime.inner.lock().unwrap();
    assert!(!inner.status.enabled);
    assert_eq!(inner.status.state, SyncState::Disabled);
    assert_eq!(
        inner.status.session_id, 0,
        "even a briefly started session increments the ID"
    );
    assert_eq!(inner.status.restore_attempts, None);
    assert!(!inner.status.restore_exhausted);
    assert!(!inner.auto_sync);
    assert!(inner.sync_loop.is_none());
    assert!(inner.host.is_none());
    assert!(inner.pairing_api.is_none());
    drop(inner);
}

#[test]
fn controls_return_busy_while_startup_restoration_owns_transition() {
    struct ResumeOnDrop(mpsc::Sender<()>);
    impl Drop for ResumeOnDrop {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let (_directory, database, provisioner) = fixture();
    database
        .set_sync_session_intent(SyncSessionIntent::Enabled)
        .unwrap();
    let (reached, resume) = provisioner.park_next_start();
    let runtime = runtime(Arc::clone(&database), provisioner);
    let release = ResumeOnDrop(resume);
    let published = Published::default();
    published.attach(&runtime);
    runtime.start_saved_session_restore().unwrap();
    reached.recv_timeout(Duration::from_secs(2)).unwrap();
    let started = Instant::now();
    assert_eq!(
        runtime
            .pause_with_control_budget(Duration::from_millis(40))
            .unwrap_err(),
        SyncRuntimeError::Busy
    );
    assert_eq!(
        runtime
            .sync_now_with_control_budget(Duration::from_millis(40))
            .unwrap_err(),
        SyncRuntimeError::Busy
    );
    assert!(started.elapsed() < Duration::from_millis(300));
    assert!(runtime.inner.lock().unwrap().manual_cycle_cancel.is_none());
    assert_eq!(
        database
            .current_sync_configuration()
            .unwrap()
            .unwrap()
            .session_intent,
        SyncSessionIntent::Enabled
    );
    release.0.send(()).unwrap();
    wait_until(
        "the cancelled worker to exit without a cleanup command",
        || {
            runtime
                .restore_retry
                .lock()
                .unwrap()
                .worker
                .as_ref()
                .unwrap()
                .thread
                .is_finished()
        },
    );
    assert_no_admission(&runtime);
    assert_eq!(
        published.states(),
        vec![SyncState::Restoring, SyncState::Disabled]
    );
    let started = runtime.peer_start().unwrap();
    assert!(started.enabled);
    assert_eq!(started.session_id, 1);
    assert!(runtime.inner.lock().unwrap().sync_loop.is_some());
    runtime.shutdown().unwrap();
}

#[test]
fn shutdown_times_out_while_provisioning_and_rejects_the_late_session() {
    let (_directory, database, provisioner) = fixture();
    database
        .set_sync_session_intent(SyncSessionIntent::Enabled)
        .unwrap();
    let (reached, resume) = provisioner.park_next_start();
    let runtime = runtime(Arc::clone(&database), provisioner);
    let published = Published::default();
    published.attach(&runtime);
    runtime.start_saved_session_restore().unwrap();
    reached.recv_timeout(Duration::from_secs(2)).unwrap();

    let exiting = Arc::clone(&runtime);
    let (done, completed) = mpsc::channel();
    let budget = Duration::from_millis(60);
    let closer = thread::spawn(move || {
        let start = Instant::now();
        let result = exiting.shutdown_with_budget(budget);
        let _ = done.send((result, start.elapsed()));
    });
    // Dropping resume on panic also releases the parked provisioner.
    let (result, elapsed) = completed.recv_timeout(Duration::from_secs(1)).unwrap();
    result.unwrap();
    assert!(
        elapsed <= budget + Duration::from_millis(50),
        "exit took {elapsed:?}"
    );
    assert_eq!(runtime.peer_start().unwrap_err(), SyncRuntimeError::Busy);
    assert!(runtime.restore_retry.lock().unwrap().worker.is_none());
    resume.send(()).unwrap();
    closer.join().unwrap();
    wait_until("the fenced restore to return", || {
        runtime.transition.try_lock().is_ok()
    });
    assert!(!runtime.status().enabled);
    assert!(runtime.inner.lock().unwrap().sync_loop.is_none());
    assert_eq!(published.states(), vec![SyncState::Restoring]);
    assert_eq!(
        database
            .current_sync_configuration()
            .unwrap()
            .unwrap()
            .session_intent,
        SyncSessionIntent::Enabled
    );
}

#[test]
fn busy_pause_during_failed_provisioning_finishes_restoring_without_retry() {
    let (_directory, database, provisioner) = fixture();
    database
        .set_sync_session_intent(SyncSessionIntent::Enabled)
        .unwrap();
    provisioner.fail.store(true, Ordering::Release);
    let (reached, resume) = provisioner.park_next_start();
    let runtime = runtime(Arc::clone(&database), provisioner.clone());
    let published = Published::default();
    published.attach(&runtime);
    runtime.start_saved_session_restore().unwrap();
    reached.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(
        runtime
            .pause_with_control_budget(Duration::ZERO)
            .unwrap_err(),
        SyncRuntimeError::Busy
    );
    resume.send(()).unwrap();
    wait_until("the failed provisioner to observe cancellation", || {
        runtime
            .restore_retry
            .lock()
            .unwrap()
            .worker
            .as_ref()
            .unwrap()
            .thread
            .is_finished()
    });
    assert_no_admission(&runtime);
    assert_eq!(provisioner.started(), 1);
    assert_eq!(
        published.states(),
        vec![SyncState::Restoring, SyncState::Disabled]
    );
    runtime.shutdown().unwrap();
}
