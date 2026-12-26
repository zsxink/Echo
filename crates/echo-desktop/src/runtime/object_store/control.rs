//! Bounded single-flight round control: starting, waiting, coalescing and
//! cancelling the one active worker. No resident poll loop or timer lives here.

use super::binding::{config_for, failed, observe_root};
use super::round::RoundRequest;
use super::runtime::spawn_round;
use super::state::{ActiveRound, DoneSignal, Inner};
use super::status::{
    EventOutcome, FlushOutcome, IgnoreReason, ObjectStorePhase, RoundTrigger, WaitOutcome,
};
use echo_core::LibraryRootId;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) fn wait(inner: &Arc<Inner>, timeout: Duration) -> WaitOutcome {
    let deadline = Instant::now() + timeout;
    loop {
        inner.reap_finished();
        drain_pending(inner);
        let done = inner
            .lock()
            .active
            .as_ref()
            .map(|active| Arc::clone(&active.done));
        let Some(done) = done else {
            let last = inner.lock().last_round.clone();
            return last.map_or(WaitOutcome::Idle, WaitOutcome::Completed);
        };
        if done.is_done() {
            continue;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return WaitOutcome::TimedOut;
        }
        if !done.wait(remaining) {
            return WaitOutcome::TimedOut;
        }
    }
}

pub(super) fn start_round(
    inner: &Arc<Inner>,
    trigger: RoundTrigger,
    root: LibraryRootId,
    allow_shutdown: bool,
) -> EventOutcome {
    let config = match config_for(inner, root) {
        Ok(Some(config)) => config,
        Ok(None) => {
            let mut state = inner.lock();
            state.status.configured = false;
            state.status.phase = ObjectStorePhase::Unconfigured;
            drop(state);
            inner.publish_status();
            return EventOutcome::Ignored(IgnoreReason::Unconfigured);
        }
        Err(error) => return failed(inner, &error),
    };
    let mut state = inner.lock();
    if state.shutting_down && !allow_shutdown {
        return EventOutcome::Ignored(IgnoreReason::ShuttingDown);
    }
    if !config.enabled {
        state.status.enabled = false;
        state.status.phase = ObjectStorePhase::Disabled;
        drop(state);
        inner.publish_status();
        return EventOutcome::Ignored(IgnoreReason::Disabled);
    }
    if config.paused {
        state.status.enabled = true;
        state.status.paused = true;
        state.status.phase = ObjectStorePhase::Paused;
        drop(state);
        inner.publish_status();
        return EventOutcome::Ignored(IgnoreReason::Paused);
    }
    if state.credential_revoked {
        state.status.phase = ObjectStorePhase::AuthorizationRequired;
        state.status.credential_required = true;
        drop(state);
        inner.publish_status();
        return EventOutcome::Ignored(IgnoreReason::CredentialRequired);
    }
    if let Some(active) = &state.active {
        let id = active.id;
        state.pending_trigger = Some(trigger);
        return EventOutcome::Coalesced(id);
    }
    let id = state.next_round_id;
    state.next_round_id = state.next_round_id.saturating_add(1);
    state.window = inner.options.batch_window;
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(DoneSignal::new());
    let captured_plays = state.pending_plays;
    let captured_edits = state.pending_edits;
    state.active = Some(ActiveRound {
        id,
        root,
        cancel: Arc::clone(&cancel),
        done,
        join: None,
        captured_plays,
        captured_edits,
    });
    state.status.active_round = Some(id);
    state.status.phase = ObjectStorePhase::Running;
    state.status.last_failure = None;
    state.status.configured = true;
    state.status.enabled = true;
    state.status.paused = false;
    state.status.saved_plays = state.pending_plays;
    drop(state);
    inner.publish_status();
    let request = RoundRequest {
        id,
        trigger,
        root,
        config,
        cancel,
    };
    spawn_round(inner, request, trigger);
    EventOutcome::Started(id)
}

pub(super) fn flush_wait(inner: &Arc<Inner>, budget: Duration) -> FlushOutcome {
    let deadline = Instant::now() + budget;
    loop {
        inner.reap_finished();
        drain_pending(inner);
        let done = inner
            .lock()
            .active
            .as_ref()
            .map(|active| Arc::clone(&active.done));
        let Some(done) = done else {
            let last = inner.lock().last_round.clone();
            return last.map_or(
                FlushOutcome::Skipped(IgnoreReason::NoPendingWork),
                FlushOutcome::Completed,
            );
        };
        if done.is_done() {
            continue;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            cancel_active(inner);
            return FlushOutcome::TimedOut;
        }
        if !done.wait(remaining) {
            cancel_active(inner);
            return FlushOutcome::TimedOut;
        }
    }
}

pub(super) fn drain_pending(inner: &Arc<Inner>) -> bool {
    loop {
        inner.reap_finished();
        let trigger = {
            let mut state = inner.lock();
            if state.active.is_some() {
                return false;
            }
            state.pending_trigger.take()
        };
        let Some(trigger) = trigger else {
            return false;
        };
        let root = match observe_root(inner, false) {
            Ok(root) => root,
            Err(error) => {
                inner.record_failure(error.failure());
                return false;
            }
        };
        let Some(root) = root else {
            return false;
        };
        let allow_shutdown = matches!(trigger, RoundTrigger::Exit | RoundTrigger::Background);
        match start_round(inner, trigger, root, allow_shutdown) {
            EventOutcome::Started(_) => return true,
            EventOutcome::Coalesced(_) => {}
            EventOutcome::Ignored(_) | EventOutcome::Failed(_) => return false,
        }
    }
}

pub(super) fn cancel_active(inner: &Arc<Inner>) -> bool {
    let mut state = inner.lock();
    state.epoch = state.epoch.wrapping_add(1);
    state.pending_trigger = None;
    let had = state.active.is_some();
    if let Some(active) = &state.active {
        active.cancel.store(true, Ordering::Release);
    }
    drop(state);
    had
}

pub(super) fn wait_for_idle(inner: &Arc<Inner>, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    loop {
        inner.reap_finished();
        let done = inner
            .lock()
            .active
            .as_ref()
            .map(|active| Arc::clone(&active.done));
        let Some(done) = done else {
            return true;
        };
        if done.is_done() {
            continue;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        if !done.wait(remaining) {
            return false;
        }
    }
}
