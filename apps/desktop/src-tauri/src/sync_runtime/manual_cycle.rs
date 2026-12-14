//! Manual cycle admission and completion, with bounded and cancellable queueing.

use super::control_wait::{ControlDeadline, CONTROL_WAIT_TIMEOUT};
use super::{
    run_observed_cycle, Arc, AtomicBool, Duration, Ordering, SyncProgress, SyncRole, SyncRuntime,
    SyncRuntimeError, SyncState, SyncStatus,
};

struct ManualCycle<'runtime> {
    runtime: &'runtime SyncRuntime,
    cancelled: Arc<AtomicBool>,
    session_id: u64,
    admission_sequence: u64,
    previous_state: SyncState,
}

impl ManualCycle<'_> {
    fn finish(
        &self,
        result: Result<bool, SyncRuntimeError>,
        progress: SyncProgress,
    ) -> Result<SyncStatus, SyncRuntimeError> {
        let mut inner = self
            .runtime
            .inner
            .lock()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?;
        if !inner
            .manual_cycle_cancel
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &self.cancelled))
            || self.cancelled.load(Ordering::Acquire)
            || inner.status.session_id != self.session_id
            || !inner.status.enabled
            || inner.session_fenced
            || inner.status.state == SyncState::Paused
        {
            return Err(SyncRuntimeError::Busy);
        }
        inner.manual_cycle_cancel = None;
        progress.apply(&mut inner.status);
        inner.status.event_sequence += 1;
        match result {
            Ok(changed) => {
                inner.status.state = idle_state(inner.status.role);
                inner.status.catalog_changed = changed;
                inner.status.last_error = None;
            }
            Err(error) => {
                inner.status.state = SyncState::Failed;
                inner.status.catalog_changed = false;
                inner.status.last_error = Some(error.message_key().into());
            }
        }
        let status = inner.status.clone();
        drop(inner);
        Ok(status)
    }
}

impl Drop for ManualCycle<'_> {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        let Ok(mut inner) = self.runtime.inner.lock() else {
            return;
        };
        if !inner
            .manual_cycle_cancel
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, &self.cancelled))
        {
            return;
        }
        inner.manual_cycle_cancel = None;
        let background_running = inner.sync_loop.as_ref().is_some_and(|worker| {
            worker
                .thread
                .as_ref()
                .is_some_and(|thread| !thread.is_finished())
        });
        // An unstarted manual cycle must never leave the session permanently
        // Syncing. A live background cycle still owns its visible state.
        if (inner.status.event_sequence == self.admission_sequence || !background_running)
            && inner.status.session_id == self.session_id
            && inner.status.enabled
            && inner.status.state == SyncState::Syncing
        {
            inner.status.state = if inner.status.event_sequence == self.admission_sequence
                && (self.previous_state != SyncState::Syncing || background_running)
            {
                self.previous_state
            } else {
                idle_state(inner.status.role)
            };
            inner.status.catalog_changed = false;
            inner.status.event_sequence += 1;
        }
    }
}

const fn idle_state(role: SyncRole) -> SyncState {
    if matches!(role, SyncRole::Host) {
        SyncState::Hosting
    } else {
        SyncState::Connected
    }
}

impl SyncRuntime {
    pub fn sync_now(&self) -> Result<SyncStatus, SyncRuntimeError> {
        self.sync_now_with_control_budget(CONTROL_WAIT_TIMEOUT)
    }

    pub(super) fn sync_now_with_control_budget(
        &self,
        budget: Duration,
    ) -> Result<SyncStatus, SyncRuntimeError> {
        let deadline = ControlDeadline::new(budget);
        let transition = self.control_transition(deadline)?;
        let status = self.status();
        if !status.enabled || status.state == SyncState::Paused {
            return Err(SyncRuntimeError::Unconfigured);
        }
        let (root, session_fenced) = {
            let inner = self
                .inner
                .lock()
                .map_err(|_| SyncRuntimeError::WorkerFailed)?;
            (inner.root, inner.session_fenced)
        };
        if session_fenced || Some(self.active_root()?) != root {
            if let Err(error) =
                self.stop_stale_session_for_control(deadline, root, status.session_id)
            {
                tracing::debug!(target: "echo_desktop::sync", error = ?error,
                    "stale sync producers remain fenced and tracked for cleanup");
            }
            return Err(SyncRuntimeError::LibraryUnavailable);
        }
        let cycle_port = self
            .cycle_port
            .as_ref()
            .ok_or(SyncRuntimeError::Unconfigured)?;
        let cancelled = Arc::new(AtomicBool::new(false));
        let admission_sequence = {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| SyncRuntimeError::WorkerFailed)?;
            self.ensure_running()?;
            if inner.status.session_id != status.session_id
                || !inner.status.enabled
                || inner.session_fenced
                || inner.manual_cycle_cancel.is_some()
            {
                return Err(SyncRuntimeError::Busy);
            }
            inner.manual_cycle_cancel = Some(Arc::clone(&cancelled));
            inner.status.state = SyncState::Syncing;
            inner.status.last_error = None;
            inner.status.catalog_changed = false;
            inner.status.event_sequence += 1;
            inner.status.event_sequence
        };
        let manual = ManualCycle {
            runtime: self,
            cancelled,
            session_id: status.session_id,
            admission_sequence,
            previous_state: status.state,
        };
        drop(transition);
        let cycle = deadline.lock(&self.cycle, Some(&manual.cancelled))?;
        let (result, progress) = run_observed_cycle(
            cycle_port.as_ref(),
            status.role,
            Arc::clone(&manual.cancelled),
            status.session_id,
            Arc::clone(&self.inner),
            Arc::clone(&self.status_notifier),
        );
        // Commit telemetry and clear admission before releasing serialization.
        // Completion therefore cannot get stranded behind a concurrent pause's
        // transition lock, nor lose an already durable catalog-change signal.
        let finished = manual.finish(result, progress);
        drop(cycle);
        let completed = finished?;
        self.notify_status(completed);
        let _transition = self.control_transition(deadline)?;
        let current = self.status();
        if current.session_id != status.session_id
            || !current.enabled
            || current.state == SyncState::Paused
        {
            return Err(SyncRuntimeError::Busy);
        }
        if self
            .inner
            .lock()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?
            .manual_cycle_cancel
            .is_some()
        {
            // A later manual command now owns cycle completion and restart.
            result?;
            return Ok(self.status());
        }
        if let Err(error) = self.start_sync_loop(status.role) {
            self.change_state(SyncState::Failed, Some(error.message_key().into()));
            return Err(error);
        }
        result?;
        Ok(self.status())
    }
}
