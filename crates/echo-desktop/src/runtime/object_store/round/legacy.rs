//! Legacy port-minimal round for transports that expose only a version store.
//! The production S3 session uses the full initial/normal paths instead.

use super::super::status::{RoundOutcome, RoundSummary};
use super::error::incremental_outcome;
use super::{wait_cancellable, Env};
use echo_core::application::object_store::incremental::{Incremental, OriginalStatus};
use echo_core::application::object_store::publication::{Goal, Progress, Publisher};
use echo_core::application::ports::object_store::VersionStore;
use echo_core::domain::object_store::Resource;
use std::cell::Cell;

pub(super) fn run(env: &Env<'_>, version_store: &dyn VersionStore) -> RoundSummary {
    let journal = env.journal();
    let mut pass = match Incremental::open(&journal, version_store) {
        Ok(pass) => pass,
        Err(error) => return env.failed(incremental_outcome(&error, &env.fence)),
    };
    if pass.state().writer.frozen().is_some() {
        let publisher = Publisher {
            store: version_store,
            writer_id: pass.state().scope.writer,
            installation: env.installation,
        };
        let wait = |duration| wait_cancellable(&env.fence, duration);
        let (next, progress) = match pass.resume(&journal, &publisher, Goal::Apply, wait) {
            Ok(result) => result,
            Err(error) => return env.failed(incremental_outcome(&error, &env.fence)),
        };
        pass = next;
        match progress {
            Progress::Confirmed(_) => {}
            Progress::Maintenance => {
                return env.summary(
                    RoundOutcome::Maintenance,
                    pass.state(),
                    pass.catalog().snapshot().head.version,
                );
            }
            Progress::Contended => {
                return env.summary(
                    RoundOutcome::Conflict,
                    pass.state(),
                    pass.catalog().snapshot().head.version,
                );
            }
        }
    }
    if !env.fence.is_current() {
        return env.stale(
            Some(pass.state()),
            Some(pass.catalog().snapshot().head.version),
        );
    }
    if let Err(error) = pass.admit_edits(&journal, env.device) {
        return env.failed(incremental_outcome(&error, &env.fence));
    }
    if !env.fence.is_current() {
        return env.stale(
            Some(pass.state()),
            Some(pass.catalog().snapshot().head.version),
        );
    }
    let originals_ready = Cell::new(true);
    if pass.has_pending() && pass.remaining() == 0 {
        let publisher = Publisher {
            store: version_store,
            writer_id: pass.state().scope.writer,
            installation: env.installation,
        };
        let mut verify = |_resource: &Resource| {
            env.fence.check()?;
            originals_ready.set(false);
            Ok(OriginalStatus::Offline)
        };
        match pass.publish_ready(&journal, &publisher, &mut verify) {
            Ok(next) => pass = next,
            Err(error) => return env.failed(incremental_outcome(&error, &env.fence)),
        }
    }
    if !env.fence.is_current() {
        return env.stale(
            Some(pass.state()),
            Some(pass.catalog().snapshot().head.version),
        );
    }
    let ready = originals_ready.get();
    if let Err(error) = pass.finish(&journal, version_store, ready) {
        return env.failed(incremental_outcome(&error, &env.fence));
    }
    let state = pass.state();
    let version = pass.catalog().snapshot().head.version;
    let complete = state.frontier.complete == Some(version) && !pass.has_pending() && ready;
    let outcome = if complete {
        RoundOutcome::Synced { version }
    } else {
        RoundOutcome::Pending
    };
    let mut summary = env.summary(outcome, state, version);
    summary.pending_incoming = pass.remaining();
    summary
}
