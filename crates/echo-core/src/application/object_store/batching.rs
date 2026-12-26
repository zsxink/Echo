//! Event-driven batching of changes already committed to the local directory.
//! A window owns no task or timer. Losing it never loses durable candidates.
use std::num::NonZeroU32;
use std::time::Duration;

/// Event-driven edit and playback batching for v1. A manual or lifecycle sync can
/// always drain a smaller batch, including after a restart.
#[derive(Debug, Clone, Copy)]
pub struct BatchWindow {
    threshold: NonZeroU32,
    interval: Duration,
    plays: u32,
    deadline: Option<Duration>,
}

impl Default for BatchWindow {
    fn default() -> Self {
        Self::new(
            NonZeroU32::new(32).unwrap_or(NonZeroU32::MIN),
            Duration::from_millis(500),
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatchEvent {
    /// Only newly accepted playback sessions, never a lifetime total.
    SavedPlays(u32),
    SavedEdit,
    /// The single deadline returned by Schedule. Stale callbacks are harmless.
    Deadline,
    /// A manual sync, another transfer, foreground, reconnect, background or quit.
    Sync,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Dispatch {
    Idle,
    /// Absolute deadline on the caller's monotone clock. No periodic wakeup.
    Schedule(Duration),
    /// Drain the durable outbox, including any plays below the threshold.
    Flush,
}

impl BatchWindow {
    #[must_use]
    pub const fn new(threshold: NonZeroU32, interval: Duration) -> Self {
        Self {
            threshold,
            interval,
            plays: 0,
            deadline: None,
        }
    }

    /// Feed events from one binding. The deadline is anchored at the first
    /// edit, so sustained editing cannot postpone publication indefinitely.
    #[must_use]
    pub fn on_event(&mut self, event: BatchEvent, now: Duration) -> Dispatch {
        match event {
            BatchEvent::SavedPlays(n) => self.plays = self.plays.saturating_add(n),
            BatchEvent::SavedEdit if self.deadline.is_none() && !self.interval.is_zero() => {
                let deadline = now.saturating_add(self.interval);
                self.deadline = Some(deadline);
                return Dispatch::Schedule(deadline);
            }
            BatchEvent::SavedEdit | BatchEvent::Deadline | BatchEvent::Sync => (),
        }
        if event == BatchEvent::Sync
            || self.plays >= self.threshold.get()
            || (event == BatchEvent::SavedEdit && self.interval.is_zero())
            || self.deadline.is_some_and(|at| now >= at)
        {
            self.plays = 0;
            self.deadline = None;
            Dispatch::Flush
        } else {
            Dispatch::Idle
        }
    }
}
