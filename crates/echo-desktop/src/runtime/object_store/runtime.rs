//! Event-driven object-store runtime assembly for the desktop layer.
//!
//! The runtime owns no resident poll loop or timer. A lifecycle event starts at
//! most one single-flight round; credentials and installation identity live in
//! the secure store, never in the library.

use super::config::ObjectStoreConfig;
use super::dispatch;
use super::error::{ObjectStoreFailure, ObjectStoreRuntimeError};
use super::round;
use super::state::{DoneSignal, Inner, RuntimeState};
use super::status::{
    EventOutcome, FlushOutcome, ObjectStoreEvent, ObjectStorePhase, ObjectStoreStatus,
    RoundSummary, RoundTrigger, StatusObserver, StopOutcome, UnbindOutcome, WaitOutcome,
};
use super::transport::ObjectStoreTransport;
use super::vault::ObjectStoreVault;
use echo_core::application::object_store::batching::BatchWindow;
use echo_core::application::ports::{
    ControlPlanePort, DeviceIdProvider, LibraryProjectionPort, LibraryRepository,
};
use echo_core::application::scan::ScanDeps;
use echo_core::LibraryRootId;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_SEND_TIMEOUT: Duration = Duration::from_secs(5);

/// Shared production ports for the desktop object-store runtime.
pub struct ObjectStoreRuntimeDeps {
    pub control: Arc<dyn ControlPlanePort>,
    pub projection: Arc<dyn LibraryProjectionPort>,
    pub libraries: Arc<dyn LibraryRepository>,
    pub devices: Arc<dyn DeviceIdProvider>,
    pub vault: ObjectStoreVault,
    pub transport: Arc<dyn ObjectStoreTransport>,
    pub scan: Arc<ScanDeps>,
}

/// Batching and bounded lifecycle settings.
pub struct ObjectStoreRuntimeOptions {
    pub batch_window: BatchWindow,
    pub background_budget: Duration,
    pub exit_budget: Duration,
    pub status_observer: Option<StatusObserver>,
    /// Maximum songs per first-publication batch. Smaller values exercise
    /// multi-batch publication while keeping production batches large.
    pub initial_batch_size: usize,
}

impl Default for ObjectStoreRuntimeOptions {
    fn default() -> Self {
        Self {
            batch_window: BatchWindow::default(),
            background_budget: DEFAULT_SEND_TIMEOUT,
            exit_budget: DEFAULT_SEND_TIMEOUT,
            status_observer: None,
            initial_batch_size: 64,
        }
    }
}

/// Cloneable handle to one desktop object-store runtime.
#[derive(Clone)]
pub struct ObjectStoreRuntime {
    pub(super) inner: Arc<Inner>,
}

impl ObjectStoreRuntime {
    /// Assemble the runtime over shared desktop ports and the secure vault.
    #[must_use]
    pub fn new(deps: ObjectStoreRuntimeDeps, options: ObjectStoreRuntimeOptions) -> Self {
        let window = options.batch_window;
        let inner = Arc::new(Inner {
            control: deps.control,
            projection: deps.projection,
            libraries: deps.libraries,
            devices: deps.devices,
            vault: deps.vault,
            transport: deps.transport,
            scan: deps.scan,
            options,
            origin: Instant::now(),
            state: Mutex::new(RuntimeState::new(window)),
        });
        Self { inner }
    }

    /// Deliver one lifecycle/business event. Never performs network work on
    /// the caller thread and starts at most one single-flight round.
    #[must_use]
    pub fn notify(&self, event: ObjectStoreEvent) -> EventOutcome {
        dispatch::notify(&self.inner, event)
    }

    /// Redacted typed status. No endpoint credential or key is exposed.
    #[must_use]
    pub fn status(&self) -> ObjectStoreStatus {
        self.inner.lock().status.clone()
    }

    /// Refresh configuration and active-root observation for read-only status
    /// queries, then return the redacted snapshot. This does not start a round
    /// or touch the network.
    #[must_use]
    pub fn refresh_status(&self) -> ObjectStoreStatus {
        let root = match super::binding::observe_root(&self.inner, false) {
            Ok(root) => root,
            Err(error) => {
                self.inner.record_failure(error.failure());
                return self.status();
            }
        };
        if let Some(root) = root {
            match super::binding::config_for(&self.inner, root) {
                Ok(config) => super::binding::update_config_cache(&self.inner, root, config),
                Err(error) => self.inner.record_failure(error.failure()),
            }
        }
        self.status()
    }

    /// Wait for any in-flight or coalesced rounds to finish, without starting
    /// unrelated work. Does not cancel on timeout.
    #[must_use]
    pub fn wait(&self, timeout: Duration) -> WaitOutcome {
        dispatch::wait(&self.inner, timeout)
    }

    /// Attempt a bounded background flush. On timeout the active round is
    /// invalidated; durable pending work remains for the next event.
    #[must_use]
    pub fn background(&self, budget: Duration) -> FlushOutcome {
        dispatch::background(&self.inner, budget)
    }

    /// Attempt a bounded final flush and stop accepting new rounds.
    #[must_use]
    pub fn shutdown(&self, budget: Duration) -> FlushOutcome {
        dispatch::shutdown(&self.inner, budget)
    }

    /// Pause automatic rounds and stop the current one within the default
    /// budget. Pending work stays in the local directory.
    #[must_use]
    pub fn pause(&self) -> StopOutcome {
        let budget = self.inner.options.background_budget;
        dispatch::pause(&self.inner, budget)
    }

    /// Pause and wait at most `budget` for the active round to stop.
    #[must_use]
    pub fn pause_within(&self, budget: Duration) -> StopOutcome {
        dispatch::pause(&self.inner, budget)
    }

    /// Resume from pause and start one round if configured/enabled.
    #[must_use]
    pub fn resume(&self) -> EventOutcome {
        dispatch::resume(&self.inner)
    }

    /// Cancel only the current round, retaining enabled/paused settings.
    #[must_use]
    pub fn cancel_round(&self, budget: Duration) -> StopOutcome {
        dispatch::cancel_round(&self.inner, budget)
    }

    /// Detach the active library binding without deleting files or pending
    /// intentions. Further lifecycle events stop auto-connecting.
    ///
    /// # Errors
    /// Reports a vault or directory failure after the round fence is invalidated.
    pub fn unbind(&self, budget: Duration) -> Result<UnbindOutcome, ObjectStoreRuntimeError> {
        dispatch::unbind(&self.inner, budget)
    }

    /// Explicitly invalidate the current binding epoch after the active root
    /// changed. Late callbacks from the previous library are fenced out.
    pub fn active_library_changed(&self) {
        dispatch::active_library_changed(&self.inner);
    }

    /// Clear the credential-revoked gate after credentials were restored and
    /// attempt one round. Pending/frozen checkpoints are retained throughout.
    #[must_use]
    pub fn retry_after_credentials_changed(&self) -> EventOutcome {
        dispatch::retry_after_credentials_changed(&self.inner)
    }

    /// Persist configuration through the secure vault and refresh the cache.
    ///
    /// # Errors
    /// Reports invalid configuration or vault failures.
    pub fn configure(
        &self,
        root: LibraryRootId,
        config: &ObjectStoreConfig,
    ) -> Result<(), ObjectStoreRuntimeError> {
        self.inner.vault.save_config(root, config)?;
        let mut state = self.inner.lock();
        state.config_root = Some(root);
        state.config = Some(config.clone());
        state.config_loaded = true;
        state.status.configured = true;
        state.status.enabled = config.enabled;
        state.status.paused = config.paused;
        state.status.phase = if config.enabled {
            if config.paused {
                ObjectStorePhase::Paused
            } else {
                ObjectStorePhase::Idle
            }
        } else {
            ObjectStorePhase::Disabled
        };
        drop(state);
        self.inner.publish_status();
        Ok(())
    }

    /// Access the secure vault for credential provisioning by a future
    /// command/capability adapter. Normal rounds use it internally.
    #[must_use]
    pub fn vault(&self) -> &ObjectStoreVault {
        &self.inner.vault
    }
}

pub(super) fn spawn_round(inner: &Arc<Inner>, request: round::RoundRequest, trigger: RoundTrigger) {
    let id = request.id;
    let done = Arc::new(DoneSignal::new());
    let cancel = request.cancel.clone();
    let root = request.root;
    let worker_inner = Arc::clone(inner);
    let worker_done = Arc::clone(&done);
    let join = std::thread::Builder::new()
        .name("echo-object-store-sync".into())
        .spawn(move || {
            let summary = round::execute(&worker_inner, request);
            worker_inner.finish_round(id, &summary);
            worker_done.complete(summary);
        });
    if let Ok(join) = join {
        let mut state = inner.lock();
        if let Some(active) = state.active.as_mut() {
            if active.id == id {
                active.done = done;
                active.cancel = cancel;
                active.root = root;
                active.join = Some(join);
                state.status.active_round = Some(id);
                state.status.phase = ObjectStorePhase::Running;
                state.status.last_failure = None;
            }
        }
        drop(state);
        inner.publish_status();
    } else {
        let summary = RoundSummary {
            id,
            trigger,
            outcome: super::status::RoundOutcome::Failed(ObjectStoreFailure::new(
                super::error::FailureKind::Local,
                "failed to start object-store worker",
            )),
            pending_operations: 0,
            pending_candidates: 0,
            pending_incoming: 0,
            frozen_batch: false,
            confirmed_batch: None,
            observed_version: None,
            complete_version: None,
            offline_complete: false,
        };
        {
            let mut state = inner.lock();
            if state.active.as_ref().is_some_and(|active| active.id == id) {
                state.active = None;
            }
            state.last_round = Some(summary.clone());
            state.status.apply_summary(&summary);
            state.status.active_round = None;
        }
        inner.publish_status();
    }
}
