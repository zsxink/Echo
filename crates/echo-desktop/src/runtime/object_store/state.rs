//! Shared runtime state, single-flight round handles and status publication.

use super::config::ObjectStoreConfig;
use super::error::ObjectStoreFailure;
use super::runtime::ObjectStoreRuntimeOptions;
use super::status::{ObjectStorePhase, ObjectStoreStatus, RoundId, RoundSummary, RoundTrigger};
use super::transport::ObjectStoreTransport;
use super::vault::ObjectStoreVault;
use echo_core::application::object_store::batching::BatchWindow;
use echo_core::application::ports::{
    ControlPlanePort, DeviceIdProvider, LibraryProjectionPort, LibraryRepository,
};
use echo_core::application::scan::ScanDeps;
use echo_core::LibraryRootId;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub(super) struct Inner {
    pub(super) control: Arc<dyn ControlPlanePort>,
    pub(super) projection: Arc<dyn LibraryProjectionPort>,
    pub(super) libraries: Arc<dyn LibraryRepository>,
    pub(super) devices: Arc<dyn DeviceIdProvider>,
    pub(super) vault: ObjectStoreVault,
    pub(super) transport: Arc<dyn ObjectStoreTransport>,
    pub(super) scan: Arc<ScanDeps>,
    pub(super) options: ObjectStoreRuntimeOptions,
    pub(super) origin: Instant,
    pub(super) state: Mutex<RuntimeState>,
}

#[allow(clippy::struct_excessive_bools)] // Orthogonal lifecycle gates, not combinable modes.
pub(super) struct RuntimeState {
    pub(super) epoch: u64,
    pub(super) last_root: Option<LibraryRootId>,
    pub(super) config: Option<ObjectStoreConfig>,
    pub(super) config_root: Option<LibraryRootId>,
    pub(super) config_loaded: bool,
    pub(super) window: BatchWindow,
    pub(super) pending_plays: u64,
    pub(super) pending_edits: bool,
    pub(super) active: Option<ActiveRound>,
    pub(super) pending_trigger: Option<RoundTrigger>,
    pub(super) next_round_id: RoundId,
    pub(super) last_round: Option<RoundSummary>,
    pub(super) status: ObjectStoreStatus,
    pub(super) shutting_down: bool,
    pub(super) credential_revoked: bool,
    pub(super) last_notified: Option<ObjectStoreStatus>,
}

impl RuntimeState {
    pub(super) fn new(window: BatchWindow) -> Self {
        Self {
            epoch: 1,
            last_root: None,
            config: None,
            config_root: None,
            config_loaded: false,
            window,
            pending_plays: 0,
            pending_edits: false,
            active: None,
            pending_trigger: None,
            next_round_id: 1,
            last_round: None,
            status: ObjectStoreStatus::default(),
            shutting_down: false,
            credential_revoked: false,
            last_notified: None,
        }
    }
}

pub(super) struct ActiveRound {
    pub(super) id: RoundId,
    pub(super) root: LibraryRootId,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) done: Arc<DoneSignal>,
    pub(super) join: Option<JoinHandle<()>>,
    pub(super) captured_plays: u64,
    pub(super) captured_edits: bool,
}

pub(super) struct DoneSignal {
    done: Mutex<bool>,
    ready: Condvar,
    summary: Mutex<Option<RoundSummary>>,
}

impl DoneSignal {
    pub(super) const fn new() -> Self {
        Self {
            done: Mutex::new(false),
            ready: Condvar::new(),
            summary: Mutex::new(None),
        }
    }

    pub(super) fn complete(&self, summary: RoundSummary) {
        *self
            .summary
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(summary);
        let mut done = self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *done = true;
        drop(done);
        self.ready.notify_all();
    }

    pub(super) fn is_done(&self) -> bool {
        *self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn wait(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut done = self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*done {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (next, result) = self
                .ready
                .wait_timeout(done, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            done = next;
            if result.timed_out() && !*done {
                return false;
            }
        }
        true
    }
}

impl Inner {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, RuntimeState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn current_epoch(&self) -> u64 {
        self.lock().epoch
    }

    pub(super) fn record_failure(&self, failure: ObjectStoreFailure) {
        {
            let mut state = self.lock();
            state.status.last_failure = Some(failure);
            state.status.phase = ObjectStorePhase::Error;
        }
        self.publish_status();
    }

    pub(super) fn publish_status(&self) {
        let Some(observer) = self.options.status_observer.clone() else {
            return;
        };
        let status = {
            let mut state = self.lock();
            if state.last_notified.as_ref() == Some(&state.status) {
                return;
            }
            let status = state.status.clone();
            state.last_notified = Some(status.clone());
            status
        };
        observer(status);
    }

    pub(super) fn reap_finished(&self) {
        let finished = {
            let mut state = self.lock();
            if state
                .active
                .as_ref()
                .is_some_and(|active| active.done.is_done())
            {
                state.active.take()
            } else {
                None
            }
        };
        if let Some(mut active) = finished {
            if let Some(join) = active.join.take() {
                let _ = join.join();
            }
        }
    }

    pub(super) fn finish_round(&self, id: RoundId, summary: &RoundSummary) {
        {
            let mut state = self.lock();
            let active_info = state
                .active
                .as_ref()
                .filter(|active| active.id == id)
                .map(|active| (active.captured_plays, active.captured_edits, active.root));
            if let Some((captured_plays, captured_edits, active_root)) = active_info {
                let no_pending = summary.pending_operations == 0
                    && summary.pending_candidates == 0
                    && summary.pending_incoming == 0
                    && !summary.frozen_batch;
                if matches!(summary.outcome, super::status::RoundOutcome::Synced { .. })
                    || (matches!(summary.outcome, super::status::RoundOutcome::Pending)
                        && no_pending)
                {
                    state.pending_plays = state.pending_plays.saturating_sub(captured_plays);
                    if captured_edits {
                        state.pending_edits = false;
                    }
                }
                if matches!(
                    summary.outcome,
                    super::status::RoundOutcome::AuthorizationRequired
                ) {
                    state.credential_revoked = true;
                }
                let interrupted = matches!(
                    summary.outcome,
                    super::status::RoundOutcome::Stale | super::status::RoundOutcome::Cancelled
                );
                let root_changed = state.last_root != Some(active_root);
                let previous_phase = state.status.phase;
                state.last_round = Some(summary.clone());
                state.status.last_round = Some(summary.clone());
                state.status.saved_plays = state.pending_plays;
                state.status.active_round = None;
                state.status.apply_summary(summary);
                if interrupted && root_changed {
                    state.status.pending_operations = 0;
                    state.status.pending_candidates = 0;
                    state.status.pending_incoming = 0;
                    state.status.frozen_batch = false;
                    state.status.confirmed_batch = None;
                    state.status.observed_version = None;
                    state.status.complete_version = None;
                    state.status.offline_complete = false;
                    state.status.phase = match &state.config {
                        None => ObjectStorePhase::Unconfigured,
                        Some(config) if !config.enabled => ObjectStorePhase::Disabled,
                        Some(config) if config.paused => ObjectStorePhase::Paused,
                        Some(_) => ObjectStorePhase::Idle,
                    };
                } else if interrupted {
                    if state.shutting_down {
                        state.status.phase = ObjectStorePhase::ShuttingDown;
                    } else if state.config.as_ref().is_some_and(|config| config.paused) {
                        state.status.phase = ObjectStorePhase::Paused;
                    } else if previous_phase == ObjectStorePhase::Unbound {
                        state.status.phase = ObjectStorePhase::Unbound;
                    } else if state.config.is_none() {
                        state.status.phase = ObjectStorePhase::Unconfigured;
                    }
                }
            } else {
                state.last_round = Some(summary.clone());
                state.status.last_round = Some(summary.clone());
                state.status.apply_summary(summary);
            }
        }
        self.publish_status();
    }
}
