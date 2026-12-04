//! Exit must not wait for a sync cycle that ignores its cancellation signal.

use super::*;
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::sync::{AuthorityId, Epoch, LibraryId, SyncBinding, SyncSessionIntent};

/// A cycle that never returns once started. It stands in for the blocking
/// store write and publication step of a real media cycle, which runs on the
/// blocking pool and cannot be interrupted.
struct UninterruptibleCyclePort {
    /// Set once the cycle is running and ignoring its cancel flag.
    entered: Arc<AtomicBool>,
    /// Captures the flag delivered to the in-flight cycle.
    cancellation: Arc<AtomicBool>,
    /// Lets the test release the cycle after it has made its assertions, so
    /// the worker thread does not outlive the runtime.
    release: Mutex<Option<mpsc::Receiver<()>>>,
}

impl SyncCyclePort for UninterruptibleCyclePort {
    fn sync_now(&self, _: SyncRole) -> Result<bool, SyncRuntimeError> {
        Ok(false)
    }

    fn sync_now_with_progress(
        &self,
        _: SyncRole,
        cancelled: Arc<AtomicBool>,
        _: Option<ProgressNotifier>,
    ) -> Result<bool, SyncRuntimeError> {
        // Deliberately ignore `cancelled` for completion, but keep observing it
        // so the test can prove the signal was delivered.
        self.entered.store(true, Ordering::Release);
        let release = self
            .release
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(release) = release {
            loop {
                self.cancellation
                    .store(cancelled.load(Ordering::Acquire), Ordering::Release);
                match release.recv_timeout(Duration::from_millis(10)) {
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        } else {
            // Still observe the delivered flag, but never wait indefinitely for
            // a broken implementation to deliver it.
            let deadline = Instant::now() + Duration::from_secs(7);
            while !cancelled.load(Ordering::Acquire) && Instant::now() < deadline {
                thread::park_timeout(Duration::from_millis(10));
            }
            self.cancellation
                .store(cancelled.load(Ordering::Acquire), Ordering::Release);
        }
        Ok(false)
    }

    fn watch_host_commits(
        &self,
        _: Arc<AtomicBool>,
        _: Duration,
    ) -> Result<WatchOutcome, SyncRuntimeError> {
        Ok(WatchOutcome::Unsupported)
    }
}

#[test]
fn shutdown_returns_within_a_bound_while_a_cycle_ignores_cancellation() {
    struct ReleaseOnDrop(Option<mpsc::Sender<()>>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            if let Some(release) = self.0.take() {
                let _ = release.send(());
            }
        }
    }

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
    database
        .set_sync_session_intent(SyncSessionIntent::Enabled)
        .unwrap();
    let provisioner = Arc::new(StoppingProvisioner {
        database: Arc::clone(&database),
        binding,
    });
    let entered = Arc::new(AtomicBool::new(false));
    let cancellation = Arc::new(AtomicBool::new(false));
    let (release, resume) = mpsc::channel();
    // Always unblock the fake cycle when a test assertion panics, so a broken
    // shutdown cannot leave the test process hanging in runtime destruction.
    let release = ReleaseOnDrop(Some(release));
    let cycle_port = Arc::new(UninterruptibleCyclePort {
        entered: Arc::clone(&entered),
        cancellation: Arc::clone(&cancellation),
        release: Mutex::new(Some(resume)),
    });
    let runtime = Arc::new(SyncRuntime::new(
        Arc::clone(&database),
        Some(provisioner),
        Some(cycle_port),
    ));
    super::restore_now(&runtime).unwrap().unwrap();
    wait_until("the cycle to start", || entered.load(Ordering::Acquire));

    let started = Instant::now();
    let (done, result) = mpsc::channel();
    let exiting = Arc::clone(&runtime);
    thread::spawn(move || {
        done.send(exiting.shutdown()).unwrap();
    });
    let outcome = result
        .recv_timeout(Duration::from_secs(10))
        .expect("shutdown waited on a cycle that ignores cancellation");
    let waited = started.elapsed();
    let bound = Duration::from_secs(5);
    assert!(
        waited <= bound + Duration::from_millis(50),
        "shutdown took {waited:?}, exceeding the {bound:?} exit budget"
    );
    outcome.expect("shutdown reports the stop it completed");
    assert!(
        cancellation.load(Ordering::Acquire),
        "shutdown must deliver cancellation to the in-flight cycle"
    );
    // Release only after shutdown has returned: releasing first would let a
    // broken implementation hide an unbounded join behind the test's timeout.
    drop(release);
}

/// Starts a peer session without touching the network.
struct StoppingProvisioner {
    database: Arc<SqliteDatabase>,
    binding: SyncBinding,
}

impl SyncProvisioner for StoppingProvisioner {
    fn host(&self, _: LibraryRootId) -> Result<ProvisionedHost, SyncRuntimeError> {
        Err(SyncRuntimeError::Unconfigured)
    }

    fn peer(&self, root: LibraryRootId) -> Result<ProvisionedPeer, SyncRuntimeError> {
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

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(2));
    }
}
