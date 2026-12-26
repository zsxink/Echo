//! Per-device in-memory observation timing and local transfer task merging.
//! Monotonic durations only; never serialize wall-clock times.
use std::collections::BTreeMap;
use std::time::Duration;

use super::ClaimOutcome;
use crate::domain::object_store::claims::TransferKey;
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
struct ClaimObservation {
    token: String,
    attempt_id: Uuid,
    since: Duration,
}

impl ClaimObservation {
    const fn unchanged_for(&self, now: Duration) -> Duration {
        now.saturating_sub(self.since)
    }
}

#[derive(Default)]
struct Task {
    running: bool,
    result: Option<ClaimOutcome>,
    pending_attempt: Option<Uuid>,
}

/// Result of trying to start or join one local digest transfer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TaskBegin {
    Start(Uuid),
    Running,
    Done(ClaimOutcome),
    Busy,
}

/// Per-device in-memory state. Create a fresh value after a process restart so
/// takeover observation timing restarts; never serialize wall-clock times.
#[derive(Default)]
pub struct TransferState {
    observations: BTreeMap<TransferKey, ClaimObservation>,
    tasks: BTreeMap<TransferKey, Task>,
}

impl TransferState {
    /// Join an existing task, return its cached result, or start a new attempt.
    pub fn begin(&mut self, key: TransferKey) -> TaskBegin {
        if let Some(task) = self.tasks.get(&key) {
            if let Some(result) = &task.result {
                return TaskBegin::Done(result.clone());
            }
            if task.running {
                return TaskBegin::Running;
            }
        }
        if self.tasks.values().any(|task| task.running) {
            return TaskBegin::Busy;
        }
        let task = self.tasks.entry(key).or_default();
        task.running = true;
        let attempt_id = task.pending_attempt.take().unwrap_or_else(Uuid::new_v4);
        TaskBegin::Start(attempt_id)
    }

    /// Resume a previously persisted local attempt after a process restart.
    pub fn resume_attempt(&mut self, key: TransferKey, attempt_id: Uuid) {
        let task = self.tasks.entry(key).or_default();
        if !task.running && task.result.is_none() {
            task.pending_attempt = Some(attempt_id);
        }
    }

    pub(super) fn finish(&mut self, key: TransferKey, outcome: ClaimOutcome) {
        let task = self.tasks.entry(key).or_default();
        task.running = false;
        task.result = Some(outcome);
        task.pending_attempt = None;
    }

    pub(super) fn release_wait(&mut self, key: TransferKey) {
        let task = self.tasks.entry(key).or_default();
        task.running = false;
        task.pending_attempt = None;
    }

    pub(super) fn release_keep_attempt(&mut self, key: TransferKey, attempt_id: Uuid) {
        let task = self.tasks.entry(key).or_default();
        task.running = false;
        task.pending_attempt = Some(attempt_id);
    }

    pub(super) fn release_drop(&mut self, key: TransferKey) {
        let task = self.tasks.entry(key).or_default();
        task.running = false;
        task.pending_attempt = None;
    }

    /// Observe a remote claim token with this device's monotonic clock. A new
    /// token or attempt restarts the continuous observation window.
    pub(super) fn observe(
        &mut self,
        key: TransferKey,
        token: &str,
        attempt_id: Uuid,
        now: Duration,
    ) -> Duration {
        let entry = self
            .observations
            .entry(key)
            .or_insert_with(|| ClaimObservation {
                token: token.to_owned(),
                attempt_id,
                since: now,
            });
        if entry.token != token || entry.attempt_id != attempt_id {
            *entry = ClaimObservation {
                token: token.to_owned(),
                attempt_id,
                since: now,
            };
        }
        entry.unchanged_for(now)
    }

    pub(super) fn reset_observation(&mut self, key: TransferKey) {
        self.observations.remove(&key);
    }

    /// Diagnostic view of how long the current token has been observed.
    #[must_use]
    pub fn observed_for(&self, key: TransferKey, now: Duration) -> Option<Duration> {
        self.observations
            .get(&key)
            .map(|entry| entry.unchanged_for(now))
    }

    /// Drop cached results so a later sync event re-evaluates remote state.
    pub fn clear_results(&mut self) {
        self.tasks.retain(|_, task| task.running);
    }
}
