//! Binding-scoped state helpers: active root observation, config cache,
//! pending-work inspection and explicit unbind suspension.

use super::config::ObjectStoreConfig;
use super::error::ObjectStoreRuntimeError;
use super::state::Inner;
use super::status::{EventOutcome, ObjectStorePhase};
use echo_core::application::object_store::join::active_scope;
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::ports::ProjectionReplayMode;
use echo_core::domain::object_store::journal::Recovery;
use echo_core::domain::object_store::writer::Installation;
use echo_core::LibraryRootId;
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub(super) fn observe_root(
    inner: &Arc<Inner>,
    force: bool,
) -> Result<Option<LibraryRootId>, ObjectStoreRuntimeError> {
    let root = inner
        .libraries
        .active_root()
        .map_err(|error| ObjectStoreRuntimeError::Library(error.to_string()))?
        .map(|library| library.id());
    let mut state = inner.lock();
    if force || state.last_root != root {
        state.last_root = root;
        state.epoch = state.epoch.wrapping_add(1);
        if let Some(active) = &state.active {
            active.cancel.store(true, Ordering::Release);
        }
        state.pending_trigger = None;
        state.config_loaded = false;
        state.config = None;
        state.config_root = None;
        state.window = inner.options.batch_window;
        state.pending_plays = 0;
        state.pending_edits = false;
        state.credential_revoked = false;
        state.status.saved_plays = 0;
        state.status.pending_operations = 0;
        state.status.pending_candidates = 0;
        state.status.pending_incoming = 0;
        state.status.frozen_batch = false;
        state.status.configured = false;
        state.status.enabled = false;
        state.status.paused = false;
        state.status.credential_required = false;
        if state.active.is_none() {
            state.status.active_round = None;
            state.status.phase = ObjectStorePhase::Unconfigured;
        }
    }
    drop(state);
    Ok(root)
}

pub(super) fn config_for(
    inner: &Arc<Inner>,
    root: LibraryRootId,
) -> Result<Option<ObjectStoreConfig>, ObjectStoreRuntimeError> {
    {
        let state = inner.lock();
        if state.config_loaded && state.config_root == Some(root) {
            return Ok(state.config.clone());
        }
    }
    let config = inner.vault.load_config(root)?;
    update_config_cache(inner, root, config.clone());
    Ok(config)
}

pub(super) fn update_config_cache(
    inner: &Arc<Inner>,
    root: LibraryRootId,
    config: Option<ObjectStoreConfig>,
) {
    let mut state = inner.lock();
    if state.last_root != Some(root) && state.last_root.is_some() {
        return;
    }
    let enabled = config.as_ref().map(|config| config.enabled);
    let paused = config.as_ref().map(|config| config.paused);
    state.config_root = Some(root);
    state.config_loaded = true;
    state.config = config;
    state.status.configured = state.config.is_some();
    if let (Some(enabled), Some(paused)) = (enabled, paused) {
        state.status.enabled = enabled;
        state.status.paused = paused;
        if state.active.is_none() {
            state.status.phase = if !enabled && state.status.phase == ObjectStorePhase::Unbound {
                ObjectStorePhase::Unbound
            } else if !enabled {
                ObjectStorePhase::Disabled
            } else if paused {
                ObjectStorePhase::Paused
            } else if matches!(
                state.status.phase,
                ObjectStorePhase::Unconfigured
                    | ObjectStorePhase::Disabled
                    | ObjectStorePhase::Paused
                    | ObjectStorePhase::Unbound
            ) {
                ObjectStorePhase::Idle
            } else {
                state.status.phase
            };
        }
    } else {
        state.status.enabled = false;
        state.status.paused = false;
        if state.active.is_none() {
            state.status.phase = ObjectStorePhase::Unconfigured;
        }
    }
}

pub(super) fn has_pending_work(
    inner: &Arc<Inner>,
    root: Option<LibraryRootId>,
) -> Result<bool, ObjectStoreRuntimeError> {
    {
        let state = inner.lock();
        if state.pending_plays > 0 || state.pending_edits {
            return Ok(true);
        }
    }
    let Some(root) = root else {
        return Ok(false);
    };
    let Some(durability) = inner.control.durability() else {
        return Ok(false);
    };
    let replay = durability
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .map_err(|error| ObjectStoreRuntimeError::Library(error.to_string()))?;
    let scope = active_scope(&replay)
        .map_err(|error| ObjectStoreRuntimeError::Library(error.to_string()))?;
    let Some(scope) = scope else {
        return Ok(false);
    };
    let state = Recovery::read(scope, replay.states()).map_err(ObjectStoreRuntimeError::Core)?;
    let Some(state) = state else {
        return Ok(false);
    };
    Ok(!state.writer.pending().is_empty()
        || state.writer.frozen().is_some()
        || !state.candidates.is_empty()
        || !state.artist_edits.is_empty()
        || !state.deletions.is_empty()
        || state
            .playlists
            .values()
            .any(|view| view.waiting.is_some() || !view.deferred.is_empty()))
}

pub(super) fn suspend_binding(
    inner: &Arc<Inner>,
    root: LibraryRootId,
) -> Result<bool, ObjectStoreRuntimeError> {
    let durability = inner
        .control
        .durability()
        .ok_or_else(|| ObjectStoreRuntimeError::Library("durability unavailable".into()))?;
    let replay = durability
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .map_err(|error| ObjectStoreRuntimeError::Library(error.to_string()))?;
    let scope = active_scope(&replay)
        .map_err(|error| ObjectStoreRuntimeError::Library(error.to_string()))?;
    let Some(scope) = scope else {
        return Ok(false);
    };
    let Some(secret) = inner.vault.load_installation_secret(root, scope.local)? else {
        return Err(ObjectStoreRuntimeError::AuthorizationRequired);
    };
    let installation = Installation::load(root, scope.local, secret)
        .map_err(|_| ObjectStoreRuntimeError::AuthorizationRequired)?;
    let journal = Journal {
        control: inner.control.as_ref(),
        projection: inner.projection.as_ref(),
        root,
        scope,
        installation,
    };
    match journal.recover() {
        Ok(Some(state)) => {
            journal.suspend(&state)?;
            Ok(true)
        }
        Ok(None) => Ok(false),
        Err(error) => {
            let message = error.to_string();
            if message.contains("installation does not own") {
                Err(ObjectStoreRuntimeError::AuthorizationRequired)
            } else {
                Err(ObjectStoreRuntimeError::Core(error))
            }
        }
    }
}

pub(super) fn failed(inner: &Arc<Inner>, error: &ObjectStoreRuntimeError) -> EventOutcome {
    let failure = error.failure();
    inner.record_failure(failure.clone());
    EventOutcome::Failed(failure)
}
