//! Exclusive first-publication round: scope confirmation, batched publication
//! and completion. The remote root is created by `Initial::start` when absent.

use super::super::status::{RoundOutcome, RoundSummary};
use super::error::join_outcome;
use super::{collect_evidence, Env, Ports};
use echo_core::application::object_store::join::{Initial, JoinError};
use echo_core::domain::object_store::Mode;

const MAX_BATCHES: usize = 4096;

pub(super) fn run(env: &Env<'_>, ports: &Ports<'_>) -> RoundSummary {
    let evidence = match collect_evidence(env) {
        Ok(evidence) => evidence,
        Err(error) => return env.failed(error.outcome(&env.fence)),
    };
    let journal = env.journal();
    let initial = Initial {
        control: env.inner.control.as_ref(),
        projection: env.inner.projection.as_ref(),
        store: ports.version,
        content: ports.content,
        originals: ports.originals,
        root: env.root,
        installation: env.installation,
        writer_id: env.scope.writer,
        batch_size: env.inner.options.initial_batch_size.max(1),
    };
    let started = match initial.start(&evidence) {
        Ok(status) => status,
        Err(error) => return fail(env, &error),
    };
    let preview = match initial.scope_preview(&evidence) {
        Ok(preview) => preview,
        Err(error) => return fail(env, &error),
    };
    if !preview.changes.is_empty() || !preview.unreadable.is_empty() {
        // Scope replacement/deletion needs explicit confirmation; nothing is
        // published until the advanced scope flow advances the version.
        return env.failed(RoundOutcome::Pending);
    }
    let mut version = started.remote_version;
    for _ in 0..MAX_BATCHES {
        if !env.fence.is_current() {
            return env.stale(None, Some(version));
        }
        let outcome = match initial.publish_batch(&evidence) {
            Ok(outcome) => outcome,
            Err(error) => return fail(env, &error),
        };
        let next = outcome.status.remote_version;
        if !outcome.published || next <= version {
            version = next;
            break;
        }
        version = next;
    }
    if !env.fence.is_current() {
        return env.stale(None, Some(version));
    }
    let status = match initial.finish(&evidence) {
        Ok(status) => status,
        Err(error) => return fail(env, &error),
    };
    let complete = status.complete && status.mode == Mode::Normal;
    let outcome = if complete {
        RoundOutcome::Synced {
            version: status.remote_version,
        }
    } else {
        RoundOutcome::Pending
    };
    let state = journal
        .recover()
        .ok()
        .flatten()
        .unwrap_or_else(|| env.recovered.clone());
    env.summary(outcome, &state, status.remote_version)
}

fn fail(env: &Env<'_>, error: &JoinError) -> RoundSummary {
    env.failed(join_outcome(error, &env.fence))
}
