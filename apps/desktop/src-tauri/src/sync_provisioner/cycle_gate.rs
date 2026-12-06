//! Cycle queueing cannot hide cancellation behind a provisioning operation.

use crate::sync_runtime::SyncRuntimeError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

/// Cycle queueing shares the ordinary control timeout; admitted work is not timed out.
pub(super) const WAIT_BUDGET: Duration = Duration::from_secs(5);

pub(super) fn acquire<'gate>(
    gate: &'gate Mutex<()>,
    cancelled: &AtomicBool,
    budget: Duration,
) -> Result<MutexGuard<'gate, ()>, SyncRuntimeError> {
    let deadline = Instant::now() + budget;
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(SyncRuntimeError::Busy);
        }
        match gate.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(_)) => return Err(SyncRuntimeError::WorkerFailed),
            Err(TryLockError::WouldBlock) => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(SyncRuntimeError::Busy);
        }
        std::thread::park_timeout(Duration::from_millis(10).min(remaining));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Arc};

    #[test]
    fn held_gate_times_out_and_can_be_retried() {
        let gate = Mutex::new(());
        let held = gate.lock().unwrap();
        let cancelled = AtomicBool::new(false);
        let started = Instant::now();
        assert_eq!(
            acquire(&gate, &cancelled, Duration::from_millis(40)).unwrap_err(),
            SyncRuntimeError::Busy
        );
        assert!(started.elapsed() < Duration::from_millis(250));
        drop(held);
        assert!(acquire(&gate, &cancelled, Duration::ZERO).is_ok());
    }

    #[test]
    fn cancellation_interrupts_a_held_gate_before_its_budget() {
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let waiting_gate = Arc::clone(&gate);
        let waiting_cancelled = Arc::clone(&cancelled);
        let (started, waiting) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            started.send(()).unwrap();
            acquire(&waiting_gate, &waiting_cancelled, Duration::from_secs(5)).map(|_| ())
        });
        waiting.recv().unwrap();
        let started = Instant::now();
        cancelled.store(true, Ordering::Release);
        assert_eq!(waiter.join().unwrap(), Err(SyncRuntimeError::Busy));
        assert!(started.elapsed() < Duration::from_millis(250));
        drop(held);
    }

    #[test]
    fn pre_cancelled_cycle_cannot_enter_an_available_gate() {
        assert_eq!(
            acquire(&Mutex::new(()), &AtomicBool::new(true), Duration::ZERO).unwrap_err(),
            SyncRuntimeError::Busy
        );
    }
}
