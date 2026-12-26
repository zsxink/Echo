//! Event dispatch for the object-store runtime. All network and directory
//! work runs on a spawned single-flight round worker; callers only enqueue.

use super::binding::{
    config_for, failed, has_pending_work, observe_root, suspend_binding, update_config_cache,
};
pub(super) use super::control::wait;
use super::control::{cancel_active, drain_pending, flush_wait, start_round, wait_for_idle};
use super::error::ObjectStoreRuntimeError;
use super::state::Inner;
use super::status::{
    EventOutcome, FlushOutcome, IgnoreReason, ObjectStoreEvent, ObjectStorePhase, RoundTrigger,
    StopOutcome, UnbindOutcome,
};
use echo_core::application::object_store::batching::{BatchEvent, Dispatch};
use echo_core::LibraryRootId;
use std::sync::Arc;
use std::time::Duration;

pub(super) fn notify(inner: &Arc<Inner>, event: ObjectStoreEvent) -> EventOutcome {
    inner.reap_finished();
    let outcome = dispatch_event(inner, event);
    inner.reap_finished();
    drain_pending(inner);
    outcome
}

pub(super) fn background(inner: &Arc<Inner>, budget: Duration) -> FlushOutcome {
    inner.reap_finished();
    if inner.lock().shutting_down {
        return FlushOutcome::Skipped(IgnoreReason::ShuttingDown);
    }
    let root = match observe_root(inner, false) {
        Ok(root) => root,
        Err(error) => {
            inner.record_failure(error.failure());
            return FlushOutcome::Failed(error.failure());
        }
    };
    let pending = match has_pending_work(inner, root) {
        Ok(pending) => pending,
        Err(error) => {
            inner.record_failure(error.failure());
            return FlushOutcome::Failed(error.failure());
        }
    };
    let active = inner.lock().active.is_some();
    if active {
        if pending {
            inner.lock().pending_trigger = Some(RoundTrigger::Background);
        }
        return flush_wait(inner, budget);
    }
    if !pending {
        return FlushOutcome::Skipped(IgnoreReason::NoPendingWork);
    }
    let Some(root) = root else {
        return FlushOutcome::Skipped(IgnoreReason::NoActiveLibrary);
    };
    match start_round(inner, RoundTrigger::Background, root, false) {
        EventOutcome::Started(_) | EventOutcome::Coalesced(_) => flush_wait(inner, budget),
        EventOutcome::Ignored(reason) => FlushOutcome::Skipped(reason),
        EventOutcome::Failed(failure) => FlushOutcome::Failed(failure),
    }
}

pub(super) fn shutdown(inner: &Arc<Inner>, budget: Duration) -> FlushOutcome {
    inner.reap_finished();
    {
        let mut state = inner.lock();
        state.shutting_down = true;
        state.status.phase = ObjectStorePhase::ShuttingDown;
        state.pending_trigger = None;
    }
    inner.publish_status();
    let root = match observe_root(inner, false) {
        Ok(root) => root,
        Err(error) => {
            inner.record_failure(error.failure());
            return FlushOutcome::Failed(error.failure());
        }
    };
    let pending = match has_pending_work(inner, root) {
        Ok(pending) => pending,
        Err(error) => {
            inner.record_failure(error.failure());
            return FlushOutcome::Failed(error.failure());
        }
    };
    let active = inner.lock().active.is_some();
    if active {
        if pending {
            inner.lock().pending_trigger = Some(RoundTrigger::Exit);
        }
        return flush_wait(inner, budget);
    }
    if !pending {
        return FlushOutcome::Skipped(IgnoreReason::NoPendingWork);
    }
    let Some(root) = root else {
        return FlushOutcome::Skipped(IgnoreReason::NoActiveLibrary);
    };
    match start_round(inner, RoundTrigger::Exit, root, true) {
        EventOutcome::Started(_) | EventOutcome::Coalesced(_) => flush_wait(inner, budget),
        EventOutcome::Ignored(reason) => FlushOutcome::Skipped(reason),
        EventOutcome::Failed(failure) => FlushOutcome::Failed(failure),
    }
}

pub(super) fn pause(inner: &Arc<Inner>, budget: Duration) -> StopOutcome {
    inner.reap_finished();
    let root = match observe_root(inner, false) {
        Ok(root) => root,
        Err(error) => {
            inner.record_failure(error.failure());
            return StopOutcome::Idle;
        }
    };
    if let Some(root) = root {
        match inner.vault.set_paused(root, true) {
            Ok(Some(config)) => update_config_cache(inner, root, Some(config)),
            Ok(None) => {}
            Err(error) => inner.record_failure(error.failure()),
        }
    }
    let had_active = cancel_active(inner);
    let stopped = !had_active || wait_for_idle(inner, budget);
    {
        let mut state = inner.lock();
        state.pending_plays = 0;
        state.pending_edits = false;
        state.status.saved_plays = 0;
        state.status.paused = true;
        state.status.enabled = state.config.as_ref().is_some_and(|c| c.enabled);
        if state.config.is_some() {
            state.status.phase = ObjectStorePhase::Paused;
        }
    }
    inner.publish_status();
    if !had_active {
        StopOutcome::Idle
    } else if stopped {
        StopOutcome::Stopped
    } else {
        StopOutcome::TimedOut
    }
}

pub(super) fn resume(inner: &Arc<Inner>) -> EventOutcome {
    inner.reap_finished();
    let root = match observe_root(inner, false) {
        Ok(root) => root,
        Err(error) => return failed(inner, &error),
    };
    let Some(root) = root else {
        return EventOutcome::Ignored(IgnoreReason::NoActiveLibrary);
    };
    let config = match config_for(inner, root) {
        Ok(Some(config)) => config,
        Ok(None) => return EventOutcome::Ignored(IgnoreReason::Unconfigured),
        Err(error) => return failed(inner, &error),
    };
    if config.paused {
        match inner.vault.set_paused(root, false) {
            Ok(Some(config)) => update_config_cache(inner, root, Some(config)),
            Ok(None) => {}
            Err(error) => return failed(inner, &error),
        }
    }
    {
        let mut state = inner.lock();
        state.status.paused = false;
        if state.status.phase == ObjectStorePhase::Paused {
            state.status.phase = ObjectStorePhase::Idle;
        }
    }
    start_round(inner, RoundTrigger::Resume, root, false)
}

pub(super) fn cancel_round(inner: &Arc<Inner>, budget: Duration) -> StopOutcome {
    inner.reap_finished();
    let had_active = cancel_active(inner);
    if !had_active {
        return StopOutcome::Idle;
    }
    if wait_for_idle(inner, budget) {
        StopOutcome::Stopped
    } else {
        StopOutcome::TimedOut
    }
}

pub(super) fn unbind(
    inner: &Arc<Inner>,
    budget: Duration,
) -> Result<UnbindOutcome, ObjectStoreRuntimeError> {
    inner.reap_finished();
    let root = observe_root(inner, false)?;
    let had_config = if let Some(root) = root {
        let updated = inner.vault.set_enabled(root, false)?;
        update_config_cache(inner, root, updated);
        inner.lock().config.as_ref().is_some()
    } else {
        false
    };
    let had_active = cancel_active(inner);
    let stopped = !had_active || wait_for_idle(inner, budget);
    let suspended = match root {
        Some(root) => suspend_binding(inner, root)?,
        None => false,
    };
    {
        let mut state = inner.lock();
        state.pending_plays = 0;
        state.pending_edits = false;
        state.credential_revoked = false;
        state.status.saved_plays = 0;
        state.status.configured = had_config;
        state.status.enabled = false;
        state.status.paused = false;
        state.status.credential_required = false;
        state.status.phase = ObjectStorePhase::Unbound;
    }
    inner.publish_status();
    Ok(UnbindOutcome { stopped, suspended })
}

pub(super) fn active_library_changed(inner: &Arc<Inner>) {
    inner.reap_finished();
    let _ = observe_root(inner, true);
    inner.publish_status();
}

pub(super) fn retry_after_credentials_changed(inner: &Arc<Inner>) -> EventOutcome {
    inner.reap_finished();
    {
        let mut state = inner.lock();
        state.credential_revoked = false;
        state.status.credential_required = false;
        state.status.last_failure = None;
        if state.status.phase == ObjectStorePhase::AuthorizationRequired {
            state.status.phase = ObjectStorePhase::Idle;
        }
    }
    inner.publish_status();
    let root = match observe_root(inner, false) {
        Ok(root) => root,
        Err(error) => return failed(inner, &error),
    };
    let Some(root) = root else {
        return EventOutcome::Ignored(IgnoreReason::NoActiveLibrary);
    };
    start_round(inner, RoundTrigger::RetryCredentials, root, false)
}

fn dispatch_event(inner: &Arc<Inner>, event: ObjectStoreEvent) -> EventOutcome {
    let root = match observe_root(inner, false) {
        Ok(root) => root,
        Err(error) => return failed(inner, &error),
    };
    let now = inner.origin.elapsed();
    match event {
        ObjectStoreEvent::SavedPlays(count) => {
            let dispatch = {
                let mut state = inner.lock();
                state.pending_plays = state.pending_plays.saturating_add(u64::from(count));
                state.status.saved_plays = state.pending_plays;
                state.window.on_event(BatchEvent::SavedPlays(count), now)
            };
            if dispatch != Dispatch::Flush {
                return EventOutcome::Ignored(IgnoreReason::BelowThreshold);
            }
            start_for_root(inner, root, RoundTrigger::SavedPlays, false)
        }
        ObjectStoreEvent::SavedEdit | ObjectStoreEvent::BusinessUpdate => {
            {
                let mut state = inner.lock();
                state.pending_edits = true;
                let _ = state.window.on_event(BatchEvent::Sync, now);
            }
            start_for_root(inner, root, RoundTrigger::BusinessUpdate, false)
        }
        ObjectStoreEvent::Enabled => enable(inner, root),
        ObjectStoreEvent::ForegroundResumed => {
            start_for_root(inner, root, RoundTrigger::Foreground, false)
        }
        ObjectStoreEvent::NetworkRestored => {
            start_for_root(inner, root, RoundTrigger::Network, false)
        }
        ObjectStoreEvent::ManualSync => {
            note_sync(inner, now);
            start_for_root(inner, root, RoundTrigger::Manual, false)
        }
        ObjectStoreEvent::OtherSyncTask => {
            note_sync(inner, now);
            start_for_pending(inner, root, RoundTrigger::OtherTask, false)
        }
        ObjectStoreEvent::Background => {
            note_sync(inner, now);
            start_for_pending(inner, root, RoundTrigger::Background, false)
        }
        ObjectStoreEvent::Exit => {
            {
                let mut state = inner.lock();
                if state.shutting_down {
                    return EventOutcome::Ignored(IgnoreReason::ShuttingDown);
                }
                state.shutting_down = true;
                let _ = state.window.on_event(BatchEvent::Sync, now);
            }
            start_for_pending(inner, root, RoundTrigger::Exit, true)
        }
    }
}

fn note_sync(inner: &Arc<Inner>, now: Duration) {
    let mut state = inner.lock();
    let _ = state.window.on_event(BatchEvent::Sync, now);
}

fn start_for_root(
    inner: &Arc<Inner>,
    root: Option<LibraryRootId>,
    trigger: RoundTrigger,
    allow_shutdown: bool,
) -> EventOutcome {
    let Some(root) = root else {
        return EventOutcome::Ignored(IgnoreReason::NoActiveLibrary);
    };
    start_round(inner, trigger, root, allow_shutdown)
}

fn start_for_pending(
    inner: &Arc<Inner>,
    root: Option<LibraryRootId>,
    trigger: RoundTrigger,
    allow_shutdown: bool,
) -> EventOutcome {
    match has_pending_work(inner, root) {
        Ok(true) => {}
        Ok(false) => return EventOutcome::Ignored(IgnoreReason::NoPendingWork),
        Err(error) => return failed(inner, &error),
    }
    start_for_root(inner, root, trigger, allow_shutdown)
}

fn enable(inner: &Arc<Inner>, root: Option<LibraryRootId>) -> EventOutcome {
    let Some(root) = root else {
        return EventOutcome::Ignored(IgnoreReason::NoActiveLibrary);
    };
    match inner.vault.set_enabled(root, true) {
        Ok(Some(config)) => update_config_cache(inner, root, Some(config)),
        Ok(None) => return EventOutcome::Ignored(IgnoreReason::Unconfigured),
        Err(error) => return failed(inner, &error),
    }
    start_round(inner, RoundTrigger::Enabled, root, false)
}
