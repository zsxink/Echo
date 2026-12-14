//! Pairing compensation must remain tracked across host control retries.

use super::*;
use echo_core::application::ports::PublicationCheckpointPort;
use echo_core::domain::sync::{CommitCheckpoint, DeviceId};
use echo_sync::pairing::{PairingPort, PairingRegistry, PairingRequestDto, PendingPairingRequest};

struct NoCheckpoint;

impl PublicationCheckpointPort for NoCheckpoint {
    fn advance(&self, _: CommitCheckpoint) -> Result<(), echo_core::error::Error> {
        unreachable!("this fixture only exercises pairing cancellation")
    }
}

struct BlockingPairing {
    entered: mpsc::Sender<SyncBinding>,
    release: Mutex<mpsc::Receiver<Result<(), PairingError>>>,
}

impl PairingPort for BlockingPairing {
    fn approve(&self, _: &PendingPairingRequest) -> Result<PairingGrantDto, PairingError> {
        Err(PairingError::Unavailable)
    }

    fn cancel_approval(&self, request: &PendingPairingRequest) -> Result<(), PairingError> {
        let _ = self.entered.send(request.binding);
        self.release.lock().unwrap().recv().unwrap_or(Ok(()))
    }

    fn load_approved_grant(
        &self,
        _: &PendingPairingRequest,
    ) -> Result<PairingGrantDto, PairingError> {
        Err(PairingError::Unavailable)
    }
}

struct HostPairingFixture {
    // Release compensation before dropping the runtime on test failure.
    release: mpsc::Sender<Result<(), PairingError>>,
    runtime: Arc<SyncRuntime>,
    cancellations: mpsc::Receiver<SyncBinding>,
    api: HostApiState,
    binding: SyncBinding,
    root: LibraryRootId,
    database: Arc<SqliteDatabase>,
    directory: tempfile::TempDir,
}

fn host_with_pending_pairing() -> HostPairingFixture {
    let directory = tempfile::tempdir().unwrap();
    let database = Arc::new(SqliteDatabase::open(directory.path().join("echo.sqlite")).unwrap());
    let root = activate_other_root(&database, directory.path());
    let binding = database
        .current_sync_configuration()
        .unwrap()
        .unwrap()
        .binding;
    let runtime = Arc::new(SyncRuntime::new(Arc::clone(&database), None, None));
    runtime.set_started(
        root,
        binding,
        SyncRole::Host,
        "https://127.0.0.1:50826".into(),
    );

    let (entered, cancellations) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    let registry = Arc::new(PairingRegistry::new(binding));
    let invitation = registry
        .create_invitation(DeviceId::new(), vec![1], Duration::from_secs(60))
        .unwrap();
    registry
        .request(&PairingRequestDto {
            binding,
            invitation_id: invitation.invitation_id,
            invitation_secret: invitation.invitation_secret,
            device_id: DeviceId::new(),
            device_name: "Peer with unfinished pairing".into(),
        })
        .unwrap();
    let api = HostApiState::new(
        binding,
        Vec::new(),
        database.clone(),
        Arc::new(NoCheckpoint),
    )
    .unwrap()
    .with_pairing(
        registry,
        Arc::new(BlockingPairing {
            entered,
            release: Mutex::new(blocked),
        }),
    );
    runtime.inner.lock().unwrap().pairing_api = Some(api.clone());

    HostPairingFixture {
        release,
        runtime,
        cancellations,
        api,
        binding,
        root,
        database,
        directory,
    }
}

#[test]
fn stale_host_controls_share_one_retryable_pairing_cleanup() {
    let fixture = host_with_pending_pairing();
    let HostPairingFixture {
        release,
        runtime,
        cancellations,
        api,
        binding,
        root,
        database,
        directory,
    } = &fixture;
    // This bypasses the usual runtime handoff on purpose. The old listener's
    // pending enrollment must be cleaned up against its original binding.
    let next_root = activate_other_root(database, &directory.path().join("next"));
    database
        .set_sync_session_intent(SyncSessionIntent::Paused)
        .unwrap();
    let (done, results) = mpsc::channel();
    let old_host = Arc::clone(runtime);
    let started = Instant::now();
    let first_control = thread::spawn(move || {
        let _ = done.send(old_host.pause_with_control_budget(Duration::from_millis(60)));
    });
    assert_eq!(
        cancellations.recv_timeout(Duration::from_secs(2)).unwrap(),
        *binding
    );
    assert_eq!(
        results
            .recv_timeout(Duration::from_secs(1))
            .expect("stale pause must return while pairing cancellation is still blocked")
            .unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert!(started.elapsed() < Duration::from_millis(300));
    first_control.join().unwrap();
    {
        let inner = runtime.inner.lock().unwrap();
        assert!(inner.session_fenced);
        assert!(inner.pairing_cleanup.is_some());
        drop(inner);
    }
    assert_eq!(
        api.create_pairing_invitation(DeviceId::new(), vec![1], Duration::from_secs(60))
            .err(),
        Some(PairingError::Unavailable)
    );

    let started = Instant::now();
    assert_eq!(
        runtime
            .sync_now_with_control_budget(Duration::from_millis(40))
            .unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert!(started.elapsed() < Duration::from_millis(300));
    assert!(
        cancellations.try_recv().is_err(),
        "only one cleanup may run"
    );
    assert_eq!(current_intent(database), SyncSessionIntent::Paused);
    database.select_sync_context(*root).unwrap();
    assert_eq!(current_intent(database), SyncSessionIntent::Enabled);

    // Compensation errors retain the old registry for another attempt.
    release
        .send(Err(PairingError::ProvisioningUnavailable))
        .unwrap();
    assert_eq!(
        runtime.pause().unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert!(runtime.inner.lock().unwrap().session_fenced);
    assert!(runtime.status().enabled);
    release.send(Ok(())).unwrap();
    assert_eq!(
        runtime.sync_now().unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert_eq!(
        cancellations.recv_timeout(Duration::from_secs(1)).unwrap(),
        *binding
    );
    assert!(!runtime.status().enabled);
    assert!(cancellations.try_recv().is_err());
    assert_eq!(current_intent(database), SyncSessionIntent::Enabled);
    database.select_sync_context(next_root).unwrap();
    assert_eq!(current_intent(database), SyncSessionIntent::Paused);
}

#[test]
fn explicit_stop_retains_failed_compensation_and_rejects_restart_until_retry() {
    let fixture = host_with_pending_pairing();
    let runtime = &fixture.runtime;
    fixture
        .release
        .send(Err(PairingError::ProvisioningUnavailable))
        .unwrap();
    assert_eq!(
        runtime.stop().unwrap_err(),
        SyncRuntimeError::LibraryUnavailable
    );
    assert_eq!(
        fixture
            .cancellations
            .recv_timeout(Duration::from_secs(1))
            .unwrap(),
        fixture.binding
    );
    assert_eq!(runtime.status().state, SyncState::Failed);
    assert_eq!(
        current_intent(&fixture.database),
        SyncSessionIntent::Stopped
    );
    let address = "127.0.0.1".parse().unwrap();
    assert_eq!(
        runtime.start_host_locked(address).unwrap_err(),
        SyncRuntimeError::Busy
    );
    assert_eq!(
        runtime.complete_root_handoff(fixture.root).unwrap_err(),
        SyncRuntimeError::Busy
    );

    fixture.release.send(Ok(())).unwrap();
    assert_eq!(runtime.stop().unwrap().state, SyncState::Disabled);
    assert_eq!(
        fixture
            .cancellations
            .recv_timeout(Duration::from_secs(1))
            .unwrap(),
        fixture.binding
    );
    // The test has no provisioner, so Unconfigured confirms admission was reopened.
    assert_eq!(
        runtime.start_host_locked(address).unwrap_err(),
        SyncRuntimeError::Unconfigured
    );
}

#[test]
fn exiting_runtime_does_not_wait_twice_for_pairing_cleanup() {
    let HostPairingFixture {
        release,
        runtime,
        cancellations,
        binding,
        ..
    } = host_with_pending_pairing();
    runtime
        .shutdown_with_budget(Duration::from_millis(40))
        .unwrap();
    assert_eq!(
        cancellations.recv_timeout(Duration::from_secs(1)).unwrap(),
        binding
    );
    let started = Instant::now();
    drop(runtime);
    let elapsed = started.elapsed();
    release.send(Ok(())).unwrap();
    assert!(
        elapsed < Duration::from_millis(300),
        "drop took {elapsed:?}"
    );
}

#[test]
fn shutdown_deactivates_the_host_and_signals_the_listener_before_waiting_for_a_cycle() {
    let fixture = host_with_pending_pairing();
    let runtime = &fixture.runtime;
    let (stop, stopped) = oneshot::channel();
    let (observed, notified) = mpsc::channel();
    let listener = thread::spawn(move || {
        let _ = observed.send(stopped.blocking_recv());
    });
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let mut inner = runtime.inner.lock().unwrap();
        inner.host = Some(HostWorker {
            stop: Some(stop),
            thread: Some(listener),
        });
        inner.manual_cycle_cancel = Some(Arc::clone(&cancelled));
    }
    let cycle = runtime.cycle.lock().unwrap();
    let exiting = Arc::clone(runtime);
    let budget = Duration::from_millis(100);
    let closer = thread::spawn(move || exiting.shutdown_with_budget(budget));
    notified
        .recv_timeout(Duration::from_secs(1))
        .unwrap()
        .unwrap();
    assert!(cancelled.load(Ordering::Acquire));
    assert_eq!(
        fixture
            .api
            .create_pairing_invitation(DeviceId::new(), vec![1], Duration::from_secs(60))
            .err(),
        Some(PairingError::Unavailable)
    );
    closer.join().unwrap().unwrap();
    assert!(runtime.inner.lock().unwrap().host.is_none());
    drop(cycle);
}
