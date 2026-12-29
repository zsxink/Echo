//! Instance-scoped admission and drain barrier for local library work.
use std::collections::HashMap;
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use crate::error::Error;

/// What kind of local work holds an admission. A static label only: it names
/// the operation's category, never a path, identifier or content, so it is safe
/// to put in a log line when a drain gives up waiting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    /// An interactive library write issued through a runtime command
    /// (favorite, playlist edit, rating, and the like).
    LocalWrite,
    /// A library scan.
    Scan,
    /// A single published song being re-indexed.
    PublishedSongRefresh,
    /// Reconciling one filesystem event against the library.
    WatchEvent,
    /// Retrying a saved operation or projecting lagging commits on request.
    Recovery,
    /// Recovering files hidden by remote tombstones.
    RemoteDeleteRecovery,
    /// Finalizing an expired delete into the system trash.
    DeleteFinalization,
    /// Preparing or activating a library root.
    RootSwitch,
    /// Reporting a qualified playback.
    PlaybackRecord,
    /// Automatic cleanup and diagnostics for the active library.
    Maintenance,
    /// An enrollment or publication operation that asked to run alone.
    Exclusive,
}

#[derive(Clone, Copy, Default)]
struct Owner {
    depth: usize,
    /// The kind of the outermost admission this thread holds. Nested
    /// admissions are released before it, so this is the one a drain waits on.
    outermost: Option<ActivityKind>,
}

#[derive(Default)]
struct State {
    closed: bool,
    generation: u64,
    exclusive: bool,
    waiting_exclusive: usize,
    #[cfg(test)]
    waiting_shared: usize,
    owners: HashMap<ThreadId, Owner>,
}

/// Shared by every local writer belonging to one application runtime.
#[derive(Default)]
pub struct LocalActivity {
    state: Mutex<State>,
    changed: Condvar,
}

impl LocalActivity {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Admit an operation of `kind`. Already admitted threads may nest during a
    /// drain; a nested admission does not replace the outer kind.
    /// # Errors
    /// Returns unavailable after admission closes.
    pub fn enter(&self, kind: ActivityKind) -> Result<ActivityLease<'_>, Error> {
        let owner = thread::current().id();
        let mut state = self.lock();
        let generation = state.generation;
        loop {
            if let Some(holder) = state.owners.get_mut(&owner) {
                holder.depth += 1;
                break;
            }
            if state.closed || state.generation != generation {
                return Err(closed());
            }
            if !state.exclusive && state.waiting_exclusive == 0 {
                state.owners.insert(
                    owner,
                    Owner {
                        depth: 1,
                        outermost: Some(kind),
                    },
                );
                break;
            }
            #[cfg(test)]
            {
                state.waiting_shared += 1;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            #[cfg(test)]
            {
                state.waiting_shared -= 1;
            }
        }
        drop(state);
        Ok(ActivityLease {
            gate: self,
            owner,
            not_send: PhantomData,
        })
    }

    /// The outermost kinds still held, one entry per holding thread, sorted so
    /// the same set of holders always reports the same way. Threads that hold
    /// nothing are absent.
    #[must_use]
    pub fn held_kinds(&self) -> Vec<ActivityKind> {
        let mut kinds: Vec<_> = self
            .lock()
            .owners
            .values()
            .filter_map(|owner| owner.outermost)
            .collect();
        kinds.sort_unstable_by_key(|kind| *kind as u8);
        kinds.dedup();
        kinds
    }

    /// Drain readers and execute an enrollment/publication operation alone.
    /// # Errors
    /// Refuses closed admission or an attempted upgrade from a current lease.
    pub fn exclusive(&self) -> Result<ActivityLease<'_>, Error> {
        let owner = thread::current().id();
        let mut state = self.lock();
        if state.closed {
            return Err(closed());
        }
        if state.owners.contains_key(&owner) {
            return Err(Error::conflict("cannot upgrade a local activity lease"));
        }
        let generation = state.generation;
        state.waiting_exclusive += 1;
        loop {
            if state.closed || state.generation != generation {
                state.waiting_exclusive -= 1;
                self.changed.notify_all();
                return Err(closed());
            }
            if state.owners.is_empty() && !state.exclusive {
                state.waiting_exclusive -= 1;
                state.exclusive = true;
                state.owners.insert(
                    owner,
                    Owner {
                        depth: 1,
                        outermost: Some(ActivityKind::Exclusive),
                    },
                );
                return Ok(ActivityLease {
                    gate: self,
                    owner,
                    not_send: PhantomData,
                });
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// Close admission before cancelling producers, then call `drain`.
    /// The guard reopens admission on failure or after a root activation.
    /// # Errors
    /// Refuses concurrent closure or closure by a thread holding a lease.
    pub fn close(&self) -> Result<ActivityClosure<'_>, Error> {
        let mut state = self.lock();
        if state.closed {
            return Err(closed());
        }
        if state.owners.contains_key(&thread::current().id()) {
            return Err(Error::conflict(
                "cannot drain one's own local activity lease",
            ));
        }
        state.closed = true;
        state.generation = state.generation.wrapping_add(1);
        drop(state);
        self.changed.notify_all();
        Ok(ActivityClosure {
            gate: self,
            permanent: false,
            not_send: PhantomData,
        })
    }

    /// Used after scan registration to close the admission/registration race.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }
}

fn closed() -> Error {
    Error::unavailable("local activity", "library admission is closed")
}

/// A thread-bound lease; dropping it releases one nested admission.
pub struct ActivityLease<'a> {
    gate: &'a LocalActivity,
    owner: ThreadId,
    not_send: PhantomData<Rc<()>>,
}
impl Drop for ActivityLease<'_> {
    fn drop(&mut self) {
        let mut state = self.gate.lock();
        if let Some(holder) = state.owners.get_mut(&self.owner) {
            holder.depth -= 1;
            if holder.depth == 0 {
                state.owners.remove(&self.owner);
            }
        }
        if state.owners.is_empty() {
            state.exclusive = false;
        }
        drop(state);
        self.gate.changed.notify_all();
    }
}

/// How long exit and library activation wait for admitted operations to
/// release. Long enough for a directory commit to finish, short enough that a
/// stuck operation cannot keep the process alive.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// How a bounded [`ActivityClosure::drain`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrainOutcome {
    /// Every admitted operation released before the limit.
    Released,
    /// The limit passed while operations were still admitted. They keep
    /// running; admission stays closed for as long as the closure is held.
    TimedOut,
}

/// Owns a temporary closure, or seals it permanently after a graceful exit.
pub struct ActivityClosure<'a> {
    gate: &'a LocalActivity,
    permanent: bool,
    not_send: PhantomData<Rc<()>>,
}
impl ActivityClosure<'_> {
    /// Wait until every admitted operation has released all nested leases, or
    /// until `timeout` passes. A timeout is logged with the kinds still held
    /// and the time waited; neither carries a path or an identifier.
    pub fn drain(&self, timeout: Duration) -> DrainOutcome {
        let started = Instant::now();
        let mut state = self.gate.lock();
        while !state.owners.is_empty() {
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                let mut kinds: Vec<ActivityKind> = state
                    .owners
                    .values()
                    .filter_map(|owner| owner.outermost)
                    .collect();
                kinds.sort_unstable_by_key(|kind| *kind as u8);
                kinds.dedup();
                drop(state);
                tracing::warn!(
                    target: "echo::shutdown",
                    operation = "activity_drain",
                    phase = "drain_timeout",
                    elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    activity_kinds = ?kinds,
                    "library activity drain timed out; exiting with operations still admitted"
                );
                return DrainOutcome::TimedOut;
            }
            let (next, _) = self
                .gate
                .changed
                .wait_timeout_while(state, remaining, |state| !state.owners.is_empty())
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = next;
        }
        drop(state);
        DrainOutcome::Released
    }
    /// Keep admission closed without waiting again after an explicit drain.
    pub fn seal_after_drain(mut self) {
        self.permanent = true;
    }
    /// Keep admission closed after a drain, whether or not it completed.
    #[must_use]
    pub fn seal(mut self, timeout: Duration) -> DrainOutcome {
        let outcome = self.drain(timeout);
        self.permanent = true;
        outcome
    }
}
impl Drop for ActivityClosure<'_> {
    fn drop(&mut self) {
        if !self.permanent {
            self.gate.lock().closed = false;
            self.gate.changed.notify_all();
        }
    }
}

#[cfg(test)]
mod tests;
