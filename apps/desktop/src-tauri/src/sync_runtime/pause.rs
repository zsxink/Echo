//! Retryable pause: cancellation never abandons ownership of a live worker.

use super::control_wait::{ControlDeadline, CONTROL_WAIT_TIMEOUT};
use super::{
    Duration, Ordering, SyncRuntime, SyncRuntimeError, SyncSessionIntent, SyncState, SyncStatus,
};

impl SyncRuntime {
    pub fn pause(&self) -> Result<SyncStatus, SyncRuntimeError> {
        self.pause_with_control_budget(CONTROL_WAIT_TIMEOUT)
    }

    pub(super) fn pause_with_control_budget(
        &self,
        budget: Duration,
    ) -> Result<SyncStatus, SyncRuntimeError> {
        let deadline = ControlDeadline::new(budget);
        self.fence_restore_attempts();
        let transition = self.control_transition(deadline)?;
        if !self.status().enabled {
            return Err(SyncRuntimeError::Unconfigured);
        }
        let active_root = self.active_root().ok();
        let stale_session = {
            let inner = self
                .inner
                .lock()
                .map_err(|_| SyncRuntimeError::WorkerFailed)?;
            (inner.session_fenced || inner.root.is_none() || inner.root != active_root)
                .then_some((inner.root, inner.status.session_id))
        };
        if let Some((root, session_id)) = stale_session {
            self.stop_stale_session_for_control(deadline, root, session_id)
                .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
            return Err(SyncRuntimeError::LibraryUnavailable);
        }
        self.cancel_restore_for_control(deadline)?;
        {
            let inner = self
                .inner
                .lock()
                .map_err(|_| SyncRuntimeError::WorkerFailed)?;
            if let Some(cancelled) = &inner.manual_cycle_cancel {
                cancelled.store(true, Ordering::Release);
            }
            if let Some(worker) = &inner.sync_loop {
                worker.signal_stop();
            }
        }
        self.join_sync_loop_for_control(deadline)?;
        let cycle = deadline.lock(&self.cycle, None)?;
        self.join_host_for_control(deadline)?;
        // Listener teardown is already complete. If persistence fails, retain
        // the session's restart information but do not claim it is still
        // hosting or that an unpersisted pause succeeded.
        if let Err(error) = self.persist_session_intent(SyncSessionIntent::Paused) {
            self.change_state(SyncState::Failed, Some(error.message_key().into()));
            let failed = self.status();
            drop(cycle);
            drop(transition);
            self.notify_status(failed);
            return Err(error);
        }
        // Publish Paused only once producers stopped and its intent is durable.
        self.change_state(SyncState::Paused, None);
        Ok(self.status())
    }

    /// The transition guard held by the caller fixes the session identity.
    /// Fence first; a timeout retains ownership without touching either root's intent.
    pub(super) fn stop_stale_session_for_control(
        &self,
        deadline: ControlDeadline,
        root: Option<super::LibraryRootId>,
        session_id: u64,
    ) -> Result<(), SyncRuntimeError> {
        {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| SyncRuntimeError::WorkerFailed)?;
            if inner.root != root || inner.status.session_id != session_id {
                return Err(SyncRuntimeError::Busy);
            }
            inner.session_fenced = true;
            inner.status.state = SyncState::Failed;
            inner.status.catalog_changed = false;
            inner.status.last_error =
                Some(SyncRuntimeError::LibraryUnavailable.message_key().into());
            inner.status.event_sequence += 1;
            if let Some(cancelled) = &inner.manual_cycle_cancel {
                cancelled.store(true, Ordering::Release);
            }
            if let Some(worker) = &inner.sync_loop {
                worker.signal_stop();
            }
            if let Some(host) = inner.host.as_mut() {
                if let Some(stop) = host.stop.take() {
                    let _ = stop.send(());
                }
            }
        }
        self.fence_restore_attempts();
        self.cancel_restore_for_control(deadline)?;
        self.join_sync_loop_for_control(deadline)?;
        let cycle = deadline.lock(&self.cycle, None)?;
        self.join_host_for_control(deadline)?;
        drop(cycle);
        // All workers have already finished and new admission is fenced while
        // transition is held, so stop_inner cannot queue behind an old cycle.
        // It performs the existing pairing cleanup and in-memory session reset.
        self.stop_inner(super::StopWait::Wait)
    }

    fn join_sync_loop_for_control(
        &self,
        deadline: ControlDeadline,
    ) -> Result<(), SyncRuntimeError> {
        loop {
            let worker = {
                let mut inner = self
                    .inner
                    .lock()
                    .map_err(|_| SyncRuntimeError::WorkerFailed)?;
                match inner.sync_loop.as_ref() {
                    None => return Ok(()),
                    Some(worker)
                        if worker
                            .thread
                            .as_ref()
                            .is_none_or(std::thread::JoinHandle::is_finished) =>
                    {
                        inner.sync_loop.take()
                    }
                    Some(_) => None,
                }
            };
            if let Some(worker) = worker {
                return worker.stop();
            }
            deadline.wait()?;
        }
    }

    fn join_host_for_control(&self, deadline: ControlDeadline) -> Result<(), SyncRuntimeError> {
        loop {
            let host = {
                let mut inner = self
                    .inner
                    .lock()
                    .map_err(|_| SyncRuntimeError::WorkerFailed)?;
                let Some(host) = inner.host.as_mut() else {
                    return Ok(());
                };
                if let Some(stop) = host.stop.take() {
                    let _ = stop.send(());
                }
                if host
                    .thread
                    .as_ref()
                    .is_none_or(std::thread::JoinHandle::is_finished)
                {
                    inner.host.take()
                } else {
                    None
                }
            };
            if let Some(host) = host {
                return host.stop();
            }
            deadline.wait()?;
        }
    }

    fn cancel_restore_for_control(
        &self,
        deadline: ControlDeadline,
    ) -> Result<(), SyncRuntimeError> {
        loop {
            let worker = {
                let mut retry = self
                    .restore_retry
                    .lock()
                    .map_err(|_| SyncRuntimeError::WorkerFailed)?;
                let Some(worker) = retry.worker.as_mut() else {
                    drop(retry);
                    self.clear_restore_retry_state();
                    return Ok(());
                };
                worker.wake.cancel();
                if worker.thread.is_finished() {
                    retry.worker.take()
                } else {
                    None
                }
            };
            if let Some(worker) = worker {
                worker
                    .thread
                    .join()
                    .map_err(|_| SyncRuntimeError::WorkerFailed)?;
                self.clear_restore_retry_state();
                return Ok(());
            }
            deadline.wait()?;
        }
    }
}
