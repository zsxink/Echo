//! One event-triggered object-store round. The round first observes the
//! verified remote mode, then runs the exclusive first-publication state
//! machine, the shared incremental import/reconcile state machine, or the
//! legacy port-minimal path used by transports without transfer ports.

mod error;
mod initial;
mod legacy;
mod normal;
mod reconcile;

use error::FlowError;

use super::config::{CredentialScope, ObjectStoreConfig};
use super::error::{FailureKind, ObjectStoreFailure, ObjectStoreRuntimeError};
use super::fence::RoundFence;
use super::state::Inner;
use super::status::{RoundId, RoundOutcome, RoundSummary, RoundTrigger};
use super::transport::ObjectStoreRoundContext;
use echo_core::application::object_store::identity::Evidence;
use echo_core::application::object_store::join::active_scope;
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::ports::object_store::claims::{
    ClaimStore, LocalOriginalTransferSource,
};
use echo_core::application::ports::object_store::download::DownloadFiles;
use echo_core::application::ports::object_store::{
    ContentStore, LocalOriginalSource, VersionStore,
};
use echo_core::application::ports::ProjectionReplayMode;
use echo_core::domain::library::durability::LibraryReplay;
use echo_core::domain::library::DeviceId;
use echo_core::domain::object_store::journal::{Recovery, Scope};
use echo_core::domain::object_store::writer::Installation;
use echo_core::domain::object_store::{Digest, Document, Head, Mode};
use echo_core::LibraryRootId;
use error::recover_outcome;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) struct RoundRequest {
    pub id: RoundId,
    pub trigger: RoundTrigger,
    pub root: LibraryRootId,
    pub config: ObjectStoreConfig,
    pub cancel: Arc<AtomicBool>,
}

/// Per-round immutable context shared by the mode-specific state machines.
pub(super) struct Env<'a> {
    pub inner: &'a Arc<Inner>,
    pub fence: RoundFence,
    pub id: RoundId,
    pub trigger: RoundTrigger,
    pub root: LibraryRootId,
    pub scope: Scope,
    pub installation: Installation,
    pub recovered: Recovery,
    pub device: DeviceId,
}

impl Env<'_> {
    pub(super) fn journal(&self) -> Journal<'_> {
        Journal {
            control: self.inner.control.as_ref(),
            projection: self.inner.projection.as_ref(),
            root: self.root,
            scope: self.scope,
            installation: self.installation,
        }
    }

    pub(super) fn failed(&self, outcome: RoundOutcome) -> RoundSummary {
        let recovered = self.journal().recover().ok().flatten();
        build_summary(
            self.id,
            self.trigger,
            outcome,
            recovered.as_ref().or(Some(&self.recovered)),
            None,
        )
    }

    pub(super) fn summary(
        &self,
        outcome: RoundOutcome,
        state: &Recovery,
        version: u64,
    ) -> RoundSummary {
        build_summary(self.id, self.trigger, outcome, Some(state), Some(version))
    }

    pub(super) fn stale(&self, state: Option<&Recovery>, version: Option<u64>) -> RoundSummary {
        build_summary(self.id, self.trigger, RoundOutcome::Stale, state, version)
    }
}

/// Every transfer-capable port of one fenced transport session.
pub(super) struct Ports<'a> {
    pub version: &'a dyn VersionStore,
    pub content: &'a dyn ContentStore,
    pub originals: &'a dyn LocalOriginalSource,
    pub download: &'a dyn DownloadFiles,
    pub claims: &'a dyn ClaimStore,
    pub upload: &'a dyn LocalOriginalTransferSource,
}

fn collect_evidence(env: &Env<'_>) -> Result<Evidence, FlowError> {
    let replay = load_replay(env)?;
    super::evidence::collect(env.inner.scan.as_ref(), env.root, &replay).map_err(FlowError::from)
}

fn load_replay(env: &Env<'_>) -> Result<Arc<LibraryReplay>, FlowError> {
    let durability = env.inner.control.durability().ok_or_else(|| {
        FlowError::Failed(ObjectStoreFailure::new(
            FailureKind::Local,
            "library durability is unavailable",
        ))
    })?;
    durability.recover(env.root).map_err(FlowError::from)
}

fn unchanged_normal(env: &Env<'_>, head: &Head) -> bool {
    if env.recovered.frontier.observed != head.version
        || env.recovered.frontier.complete != Some(head.version)
        || env.recovered.has_pending_work()
    {
        return false;
    }
    let Ok(Some(current)) = env.journal().recover() else {
        return false;
    };
    if current != env.recovered || current.has_pending_work() {
        return false;
    }
    head.encode()
        .is_ok_and(|encoded| current.frontier.observed_digest == Some(Digest::of(&encoded)))
}

#[allow(clippy::too_many_lines)] // One ordered open/mode-dispatch/fenced-session round state machine.
pub(super) fn execute(inner: &Arc<Inner>, request: RoundRequest) -> RoundSummary {
    let fence = RoundFence::new(
        Arc::downgrade(inner),
        inner.current_epoch(),
        request.root,
        request.cancel,
    );
    let id = request.id;
    let trigger = request.trigger;
    if !fence.is_current() {
        return build_summary(id, trigger, RoundOutcome::Stale, None, None);
    }
    if !request.config.enabled {
        return build_summary(id, trigger, RoundOutcome::Disabled, None, None);
    }
    if request.config.paused {
        return build_summary(id, trigger, RoundOutcome::Paused, None, None);
    }
    let credential = match inner.vault.load_credential(&request.config.sync_credential) {
        Ok(credential) => credential,
        Err(ObjectStoreRuntimeError::Credential(_)) => {
            return build_summary(id, trigger, RoundOutcome::AuthorizationRequired, None, None);
        }
        Err(error) => {
            return build_summary(
                id,
                trigger,
                RoundOutcome::Failed(error.failure()),
                None,
                None,
            );
        }
    };
    if credential.scope() != CredentialScope::Sync || credential.permits_cleanup() {
        return build_summary(id, trigger, RoundOutcome::AuthorizationRequired, None, None);
    }
    let binding = match binding_state(inner, request.root) {
        Ok(Some(binding)) => binding,
        Ok(None) => return build_summary(id, trigger, RoundOutcome::Unbound, None, None),
        Err(error) => {
            return build_summary(
                id,
                trigger,
                RoundOutcome::Failed(error.failure()),
                None,
                None,
            )
        }
    };
    let Some(secret) = (match inner
        .vault
        .load_installation_secret(request.root, binding.scope.local)
    {
        Ok(secret) => secret,
        Err(error) => {
            return build_summary(
                id,
                trigger,
                RoundOutcome::Failed(error.failure()),
                None,
                None,
            )
        }
    }) else {
        return build_summary(id, trigger, RoundOutcome::AuthorizationRequired, None, None);
    };
    let Ok(installation) = Installation::load(request.root, binding.scope.local, secret) else {
        return build_summary(id, trigger, RoundOutcome::AuthorizationRequired, None, None);
    };
    let journal = Journal {
        control: inner.control.as_ref(),
        projection: inner.projection.as_ref(),
        root: request.root,
        scope: binding.scope,
        installation,
    };
    let recovered = match journal.recover() {
        Ok(Some(state)) => state,
        Ok(None) => return build_summary(id, trigger, RoundOutcome::Unbound, None, None),
        Err(error) => {
            let outcome = recover_outcome(&error);
            return build_summary(id, trigger, outcome, None, None);
        }
    };
    if !fence.is_current() {
        return build_summary(id, trigger, RoundOutcome::Stale, Some(&recovered), None);
    }
    let context = ObjectStoreRoundContext::new(
        fence.clone(),
        request.root,
        binding.scope.local,
        binding.scope,
    );
    let session = match inner
        .transport
        .connect(&request.config, &credential, &context)
    {
        Ok(session) => session,
        Err(error) => {
            return build_summary(
                id,
                trigger,
                RoundOutcome::Failed(error.failure()),
                Some(&recovered),
                None,
            )
        }
    };
    drop(credential);
    let session = context.fenced(session);
    let env = Env {
        inner,
        fence,
        id,
        trigger,
        root: request.root,
        scope: binding.scope,
        installation,
        recovered,
        device: inner.devices.current_device_id(),
    };
    let ports = match (
        &session.content,
        &session.originals,
        &session.download,
        &session.claims,
        &session.upload,
    ) {
        (Some(content_store), Some(originals), Some(download), Some(claims), Some(upload)) => {
            Some(Ports {
                version: session.version.as_ref(),
                content: content_store.as_ref(),
                originals: originals.as_ref(),
                download: download.as_ref(),
                claims: claims.as_ref(),
                upload: upload.as_ref(),
            })
        }
        _ => None,
    };
    let head = match session.version.head(None) {
        Ok(head) => head,
        Err(error) => return env.failed(error::store_outcome(error)),
    };
    match head {
        None => match &ports {
            Some(ports) => initial::run(&env, ports),
            None => legacy::run(&env, session.version.as_ref()),
        },
        Some(snapshot) => {
            let head = &snapshot.head;
            if head.mode == Mode::Maintenance {
                return env.summary(RoundOutcome::Maintenance, &env.recovered, head.version);
            }
            if head.mode == Mode::Initializing {
                if head.initial_publish.writer_id != binding.scope.writer {
                    // Another device owns first publication; wait for completion.
                    return env.summary(RoundOutcome::Pending, &env.recovered, head.version);
                }
                return match &ports {
                    Some(ports) => initial::run(&env, ports),
                    None => legacy::run(&env, session.version.as_ref()),
                };
            }
            if !head.initial_publish.complete {
                return env.summary(RoundOutcome::Pending, &env.recovered, head.version);
            }
            if head.library_id != binding.scope.shared
                || head.generation != binding.scope.generation
            {
                return env.summary(RoundOutcome::Conflict, &env.recovered, head.version);
            }
            if head.mode == Mode::Normal
                && head.initial_publish.complete
                && unchanged_normal(&env, head)
            {
                return env.summary(
                    RoundOutcome::Synced {
                        version: head.version,
                    },
                    &env.recovered,
                    head.version,
                );
            }
            match &ports {
                Some(ports) => normal::run(&env, ports),
                None => legacy::run(&env, session.version.as_ref()),
            }
        }
    }
}

struct BindingState {
    scope: Scope,
}

fn binding_state(
    inner: &Arc<Inner>,
    root: LibraryRootId,
) -> Result<Option<BindingState>, ObjectStoreRuntimeError> {
    let durability = inner.control.durability().ok_or_else(|| {
        ObjectStoreRuntimeError::Library("library durability is unavailable".into())
    })?;
    let replay = durability.replay_projection(root, ProjectionReplayMode::ReadOnly)?;
    let scope = active_scope(&replay).map_err(|_| {
        ObjectStoreRuntimeError::Library("active object-store binding is invalid".into())
    })?;
    Ok(scope.map(|scope| BindingState { scope }))
}

fn build_summary(
    id: RoundId,
    trigger: RoundTrigger,
    outcome: RoundOutcome,
    state: Option<&Recovery>,
    version: Option<u64>,
) -> RoundSummary {
    let (pending_operations, pending_candidates, frozen_batch, confirmed_batch, complete) = state
        .map_or((0, 0, false, None, None), |state| {
            let frozen = state.writer.frozen();
            let pending =
                state.writer.pending().len() + frozen.map_or(0, |batch| batch.operations.len());
            (
                pending,
                state.candidates.len(),
                frozen.is_some(),
                state.writer.last().map(|receipt| receipt.batch_id),
                state.frontier.complete,
            )
        });
    let offline_complete = matches!(outcome, RoundOutcome::Synced { .. });
    RoundSummary {
        id,
        trigger,
        outcome,
        pending_operations,
        pending_candidates,
        pending_incoming: 0,
        frozen_batch,
        confirmed_batch,
        observed_version: version,
        complete_version: complete,
        offline_complete,
    }
}

pub(super) fn wait_cancellable(
    fence: &RoundFence,
    duration: Duration,
) -> echo_core::application::ports::object_store::StoreResult<()> {
    let start = Instant::now();
    loop {
        fence.check()?;
        let elapsed = start.elapsed();
        if elapsed >= duration {
            return Ok(());
        }
        let remaining = duration.saturating_sub(elapsed);
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}
