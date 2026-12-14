//! Exit-only fence, serialized with every producer admission.
use super::control_wait::ControlDeadline;
use super::pairing::RestoreAttempt;
use super::{
    Duration, Instant, JoinHandle, LibraryRootId, Ordering, RestoreRetryWorker, SyncRuntime,
    SyncRuntimeError, SyncStatus, EXIT_STOP_TIMEOUT,
};

pub(super) enum RestoreRetryProgress {
    Deferred,
    Complete,
    Failed,
}

impl SyncRuntime {
    pub(super) fn ensure_running(&self) -> Result<(), SyncRuntimeError> {
        if self.shutting_down.load(Ordering::Acquire) {
            Err(SyncRuntimeError::Busy)
        } else {
            Ok(())
        }
    }

    pub(super) fn running_transition(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, ()>, SyncRuntimeError> {
        self.ensure_running()?;
        let transition = self
            .transition
            .lock()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?;
        self.ensure_running()?;
        Ok(transition)
    }

    // Lifecycle transitions cancel and join this worker while holding the
    // transition lock. An automatic attempt must never wait for that lock.
    pub(super) fn try_restore_retry_transition(
        &self,
        generation: u64,
        root: LibraryRootId,
    ) -> Result<Option<std::sync::MutexGuard<'_, ()>>, SyncRuntimeError> {
        let transition = match self.transition.try_lock() {
            Ok(transition) => transition,
            Err(std::sync::TryLockError::WouldBlock) => {
                #[cfg(test)]
                self.restore_retry_contentions
                    .fetch_add(1, Ordering::AcqRel);
                return Ok(None);
            }
            Err(std::sync::TryLockError::Poisoned(_)) => {
                return Err(SyncRuntimeError::WorkerFailed)
            }
        };
        self.ensure_running()?;
        if !self.restore_retry_is_current(generation, root) {
            return Err(SyncRuntimeError::Busy);
        }
        Ok(Some(transition))
    }

    // One admitted attempt owns the transition through both restoration and
    // result publication. Contention cannot consume the finite attempt budget.
    pub(super) fn run_restore_retry_attempt(
        &self,
        generation: u64,
        root: LibraryRootId,
        attempt: u32,
        max_attempts: u32,
    ) -> RestoreRetryProgress {
        let _transition = match self.try_restore_retry_transition(generation, root) {
            Ok(Some(transition)) => transition,
            Ok(None) => return RestoreRetryProgress::Deferred,
            Err(SyncRuntimeError::Busy) => return RestoreRetryProgress::Complete,
            Err(error) => {
                self.notify_status(self.report_error(error));
                self.mark_restore_exhausted();
                return RestoreRetryProgress::Complete;
            }
        };
        self.record_restore_attempt(attempt);
        let previous_session = self.status().session_id;
        let restored = self.restore_with_attempt_locked(Some(RestoreAttempt { root, generation }));
        if !self.restore_retry_is_current(generation, root) {
            // A pause may already have returned Busy. While transition still
            // excludes replacement sessions, clean up only a producer this
            // attempt actually admitted, never an existing explicit session.
            if self.ensure_running().is_ok() {
                let admitted =
                    matches!(&restored, Ok(Some(status)) if status.session_id != previous_session);
                self.clear_restore_retry_state();
                if admitted {
                    let status = match self.stop_inner() {
                        Ok(()) => self.status(),
                        Err(error) => self.report_error(error),
                    };
                    self.notify_status(status);
                } else if self.status().state == super::SyncState::Restoring {
                    self.finish_restore_without_session();
                    self.notify_status(self.status());
                }
            }
            return RestoreRetryProgress::Complete;
        }
        match restored {
            Ok(Some(_)) => {
                self.clear_restore_retry_state();
                self.notify_status(self.status());
                RestoreRetryProgress::Complete
            }
            Ok(None) => {
                // Nothing to restore after all: the library is not bound for
                // sync, so the pending restoration ends without a session.
                self.clear_restore_retry_state();
                self.finish_restore_without_session();
                self.notify_status(self.status());
                RestoreRetryProgress::Complete
            }
            Err(error) => {
                self.notify_status(self.report_restore_failure(error, attempt, max_attempts));
                if attempt == max_attempts {
                    self.mark_restore_exhausted();
                    RestoreRetryProgress::Complete
                } else {
                    RestoreRetryProgress::Failed
                }
            }
        }
    }

    /// Permanently fence producer admission before stopping the current session.
    /// A failed cleanup keeps the fence set; calling shutdown again retries cleanup.
    /// Ordinary `stop` remains restartable and does not set this fence.
    ///
    /// Graceful exit is not a user action: it only stops the in-process workers
    /// and leaves the persisted session intent untouched, so an `enabled`
    /// binding restores automatically on the next launch. Explicit `stop`,
    /// `pause` and `leave_sync` remain the only writers of `stopped`/`paused`.
    pub fn shutdown(&self) -> Result<SyncStatus, SyncRuntimeError> {
        self.shutdown_with_budget(EXIT_STOP_TIMEOUT)
    }

    pub(super) fn shutdown_with_budget(
        &self,
        budget: Duration,
    ) -> Result<SyncStatus, SyncRuntimeError> {
        let started = Instant::now();
        let deadline = ControlDeadline::new(budget);
        self.shutting_down.store(true, Ordering::Release);
        // Busy here only means the exit budget elapsed. Propagating it would
        // make the desktop coordinator cancel the exit and reopen admission.
        match self.stop_for_exit(deadline) {
            Ok(()) => {}
            Err(SyncRuntimeError::Busy) => {
                tracing::warn!(
                    target: "echo::shutdown",
                    operation = "sync_stop",
                    phase = "sync_stop_timeout",
                    elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    "sync producers did not stop in time; exit continues"
                );
            }
            Err(error) => return Err(error),
        }
        // status() reads SQLite for a closed session. Exit cannot queue behind
        // the same blocking write it just stopped waiting for.
        Ok(self
            .inner
            .try_lock()
            .map_or_else(|_| SyncStatus::default(), |inner| inner.status.clone()))
    }

    fn stop_for_exit(&self, deadline: ControlDeadline) -> Result<(), SyncRuntimeError> {
        // Signal every producer before waiting for any of them. Keep worker
        // ownership in place until an admitted control operation has finished.
        {
            let mut inner = deadline.lock(&self.inner, None)?;
            inner.session_fenced = true;
            if let Some(cancelled) = &inner.manual_cycle_cancel {
                cancelled.store(true, Ordering::Release);
            }
            if let Some(worker) = &inner.sync_loop {
                worker.signal_stop();
            }
            if let Some(api) = &inner.pairing_api {
                api.deactivate();
            }
            if let Some(host) = &mut inner.host {
                host.signal_stop();
            }
        }
        let retry = {
            let mut retry = deadline.lock(&self.restore_retry, None)?;
            retry.generation.fetch_add(1, Ordering::AcqRel);
            retry.attempts = 0;
            retry.worker.take().map(|mut worker| {
                worker.wake.cancel();
                worker.thread
            })
        };
        // A restore can hold transition during filesystem or credential I/O.
        // Release it before joining a cancelled waiter that also needs it.
        let transition = deadline.lock(&self.transition, None);
        // Even a timed-out transition must leave no joining wrappers behind.
        // A bare JoinHandle detaches on drop if the shared deadline expires.
        let workers = {
            let mut inner = deadline.lock(&self.inner, None)?;
            [
                inner
                    .sync_loop
                    .take()
                    .and_then(|mut worker| worker.thread.take()),
                inner
                    .host
                    .take()
                    .and_then(|mut worker| worker.thread.take()),
            ]
        };
        let transition = transition?;
        for worker in workers.into_iter().flatten() {
            join_for_exit(worker, deadline)?;
        }
        let cycle = deadline.lock(&self.cycle, None)?;
        self.finish_pairing_cleanup(deadline)?;
        let mut inner = deadline.lock(&self.inner, None)?;
        inner.reset_stopped_session();
        drop(inner);
        drop(cycle);
        drop(transition);
        if let Some(worker) = retry {
            join_for_exit(worker, deadline)?;
        }
        Ok(())
    }

    pub(super) fn take_restore_retry(&self) -> Option<RestoreRetryWorker> {
        let mut retry = self.restore_retry.lock().ok()?;
        retry.generation.fetch_add(1, Ordering::AcqRel);
        retry.attempts = 0;
        let mut worker = retry.worker.take();
        drop(retry);
        if let Some(worker) = &mut worker {
            worker.wake.cancel();
        }
        worker
    }
}

fn join_for_exit(
    worker: JoinHandle<()>,
    deadline: ControlDeadline,
) -> Result<(), SyncRuntimeError> {
    while !worker.is_finished() {
        deadline.wait()?;
    }
    worker.join().map_err(|_| SyncRuntimeError::WorkerFailed)
}
