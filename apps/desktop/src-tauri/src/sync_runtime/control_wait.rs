//! A single queueing budget for each ordinary sync control operation.

use super::{thread, Duration, Instant, Mutex, Ordering, SyncRuntime, SyncRuntimeError};
use std::sync::{atomic::AtomicBool, MutexGuard, TryLockError};

/// Bounds control lock queueing while allowing an admitted durable cycle to finish.
pub(super) const CONTROL_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const WAIT_SLICE: Duration = Duration::from_millis(10);

#[derive(Clone, Copy)]
pub(super) struct ControlDeadline(Instant);

impl ControlDeadline {
    pub(super) fn new(budget: Duration) -> Self {
        Self(Instant::now() + budget)
    }

    pub(super) fn lock<'lock, T>(
        self,
        mutex: &'lock Mutex<T>,
        cancelled: Option<&AtomicBool>,
    ) -> Result<MutexGuard<'lock, T>, SyncRuntimeError> {
        loop {
            if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                return Err(SyncRuntimeError::Busy);
            }
            match mutex.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(_)) => return Err(SyncRuntimeError::WorkerFailed),
                Err(TryLockError::WouldBlock) => self.wait()?,
            }
        }
    }

    pub(super) fn wait(self) -> Result<(), SyncRuntimeError> {
        let remaining = self.0.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SyncRuntimeError::Busy);
        }
        thread::park_timeout(WAIT_SLICE.min(remaining));
        Ok(())
    }
}

impl SyncRuntime {
    pub(super) fn control_transition(
        &self,
        deadline: ControlDeadline,
    ) -> Result<MutexGuard<'_, ()>, SyncRuntimeError> {
        self.ensure_running()?;
        let transition = deadline.lock(&self.transition, Some(&self.shutting_down))?;
        self.ensure_running()?;
        Ok(transition)
    }
}
