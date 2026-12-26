//! Conditioned publication. No network operation runs inside a persistence
//! callback. Unknown outcomes are resolved before retry, cancellation or rebase.
use super::{Catalog, Change, Prepared};
use crate::application::ports::object_store::{Condition, StoreError, StoreResult, VersionStore};
use crate::domain::object_store::merge::{merge_record, Conflict};
use crate::domain::object_store::writer::{Cancellation, Installation, Intent, WriterState};
use crate::domain::object_store::{Counter, Mode, Outcome, ProtocolError, Receipt, Record};
use crate::error::Error;
use std::collections::BTreeSet;
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("writer checkpoint was not confirmed")]
    Persist(#[source] Error),
    #[error("concurrent changes require a decision")]
    Conflict(Box<Conflict>),
}

pub type PublishResult<T> = Result<T, PublishError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    Apply,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Confirmed(Receipt),
    Maintenance,
    Contended,
}

pub struct Publisher<'a> {
    pub store: &'a dyn VersionStore,
    /// Supplied by the installation binding, not inferred from copied state.
    pub writer_id: Uuid,
    pub installation: Installation,
}

type Persist<'a> = dyn FnMut(&WriterState) -> Result<(), Error> + 'a;

fn commit(
    writer: &mut WriterState,
    next: WriterState,
    save: &mut Persist<'_>,
) -> PublishResult<()> {
    save(&next).map_err(PublishError::Persist)?;
    *writer = next;
    Ok(())
}

impl Publisher<'_> {
    pub(super) fn owner(&self, writer: &WriterState) -> PublishResult<()> {
        if writer.writer_id() != self.writer_id || !self.installation.owns(writer) {
            return Err(ProtocolError::Identity.into());
        }
        Ok(())
    }

    /// Stage every page first. Save the exact conditional request only if the
    /// observed root is still current. The callback must compare local evidence
    /// and commit durably or fail. A failed callback never authorizes a PUT.
    ///
    /// # Errors
    /// Rejects a second batch, changed or duplicate operation IDs, conflicts,
    /// invalid dependencies, binding mismatch or checkpoint failure.
    pub fn freeze(
        &self,
        catalog: &Catalog,
        writer: &mut WriterState,
        ids: &[Uuid],
        save: impl FnMut(&WriterState) -> Result<(), Error>,
    ) -> PublishResult<Prepared> {
        self.freeze_checked(catalog, writer, ids, || Ok(()), save)
    }

    pub(super) fn freeze_checked(
        &self,
        catalog: &Catalog,
        writer: &mut WriterState,
        ids: &[Uuid],
        recheck: impl FnOnce() -> StoreResult<()>,
        mut save: impl FnMut(&WriterState) -> Result<(), Error>,
    ) -> PublishResult<Prepared> {
        self.owner(writer)?;
        let selected: BTreeSet<_> = ids.iter().copied().collect();
        if writer.frozen().is_some() || selected.is_empty() || selected.len() != ids.len() {
            return Err(ProtocolError::Transition.into());
        }
        let mut operations: Vec<_> = writer
            .pending()
            .iter()
            .filter(|op| selected.contains(&op.operation_id))
            .cloned()
            .collect();
        if operations.len() != ids.len() {
            return Err(ProtocolError::Identity.into());
        }
        operations.sort_unstable_by_key(|op| op.operation_id);
        let (prepared, next) = self.stage(catalog, writer, operations)?;
        recheck()?;
        if self.store.head(Some(&prepared.base().token))?.is_some() {
            return Err(StoreError::Changed.into());
        }
        commit(writer, next, &mut save)?;
        Ok(prepared)
    }

    /// Freeze a single user decision. Its stable ID commits to the entire
    /// reviewed graph. Derived removals are never individually selectable.
    pub(super) fn freeze_deletion(
        &self,
        catalog: &Catalog,
        writer: &mut WriterState,
        operation: Intent,
        source: Uuid,
        changes: Vec<Change>,
        mut save: impl FnMut(&WriterState) -> Result<(), Error>,
    ) -> PublishResult<Prepared> {
        self.owner(writer)?;
        let mut queued = writer.clone();
        queued.queue(operation.clone())?;
        let head = queued.successor(
            &catalog.snapshot().head,
            std::slice::from_ref(&operation),
            Outcome::Applied,
        )?;
        let plan = catalog.prepare(self.store, head, changes)?;
        let next = queued.frozen_copy(
            plan.base().token.clone(),
            plan.base().head.clone(),
            plan.candidate().clone(),
            vec![operation.clone()],
            vec![operation.local],
            Some(source),
        )?;
        if self.store.head(Some(&plan.base().token))?.is_some() {
            return Err(StoreError::Changed.into());
        }
        commit(writer, next, &mut save)?;
        Ok(plan)
    }

    fn stage(
        &self,
        catalog: &Catalog,
        writer: &WriterState,
        operations: Vec<Intent>,
    ) -> PublishResult<(Prepared, WriterState)> {
        let next = writer.successor(&catalog.snapshot().head, &operations, Outcome::Applied)?;
        let mut merged = Vec::with_capacity(operations.len());
        for op in &operations {
            let result = merge_record(op.base.as_ref(), Some(&op.local), catalog.get(op.key()))?;
            if let Some(conflict) = result.conflict {
                return Err(PublishError::Conflict(conflict));
            }
            let value = result.value.ok_or(ProtocolError::Record)?;
            if let Record::Statistics { counters, .. } = &value {
                if !same_peer_counts(self.writer_id, catalog.get(op.key()), counters) {
                    return Err(ProtocolError::Identity.into());
                }
            }
            merged.push(value);
        }
        let prepared =
            catalog.prepare(self.store, next, merged.iter().cloned().map(Change::from))?;
        let snapshot = prepared.base();
        let frozen = writer.frozen_copy(
            snapshot.token.clone(),
            snapshot.head.clone(),
            prepared.candidate().clone(),
            operations,
            merged,
            None,
        )?;
        Ok((prepared, frozen))
    }

    /// Reconcile immediately after a crash, ambiguous PUT or successful initial
    /// publication. A persisted cancellation never reverts to an apply retry.
    /// The injected wait should stop on cancellation and is used only while
    /// handling contention. There is no background retry timer.
    ///
    /// # Errors
    /// Returns the original failure if checkpointing, reading or transfer
    /// cannot continue safely. A frozen checkpoint remains recoverable.
    pub fn resume(
        &self,
        catalog: &mut Catalog,
        writer: &mut WriterState,
        goal: Goal,
        save: impl FnMut(&WriterState) -> Result<(), Error>,
        wait: impl FnMut(Duration) -> StoreResult<()>,
    ) -> PublishResult<Progress> {
        self.resume_guarded(catalog, writer, goal, |_| true, save, wait)
    }

    /// Like [`Self::resume`], but a changed root may not re-stage an apply
    /// request unless `allow_apply` agrees with the refreshed catalog. A
    /// rejected apply is reliably terminated as `not_applied` instead.
    ///
    /// # Errors
    /// Same as [`Self::resume`].
    pub fn resume_guarded(
        &self,
        catalog: &mut Catalog,
        writer: &mut WriterState,
        goal: Goal,
        mut allow_apply: impl FnMut(&Catalog) -> bool,
        mut save: impl FnMut(&WriterState) -> Result<(), Error>,
        mut wait: impl FnMut(Duration) -> StoreResult<()>,
    ) -> PublishResult<Progress> {
        const MAX_RETRIES: u32 = 3;
        self.owner(writer)?;
        for attempt in 0..=MAX_RETRIES + 1 {
            catalog.refresh(self.store)?;
            let current = &catalog.snapshot().head;
            if let Some(terminal) = writer.inspect(current)? {
                let next = writer.confirmed(current)?;
                commit(writer, next, &mut save)?;
                return Ok(Progress::Confirmed(terminal));
            }
            if current.mode == Mode::Maintenance {
                return Ok(Progress::Maintenance);
            }
            if attempt > MAX_RETRIES {
                return Ok(Progress::Contended);
            }
            if attempt > 0 {
                let jitter = u64::from(Uuid::new_v4().as_bytes()[0]) % 25;
                wait(Duration::from_millis((25 << attempt) + jitter))?;
            }
            let cancel = goal == Goal::Apply
                && writer
                    .frozen()
                    .is_some_and(|batch| batch.cancellation.is_none())
                && !allow_apply(catalog);
            self.replan(
                catalog,
                writer,
                if cancel { Goal::Cancel } else { goal },
                &mut save,
            )?;
            let batch = writer.frozen().ok_or(ProtocolError::Transition)?;
            let (token, candidate) = batch
                .cancellation
                .as_ref()
                .map_or((&batch.condition, &batch.candidate), |c| {
                    (&c.condition, &c.candidate)
                });
            match self.store.publish(Condition::Match(token), candidate) {
                Ok(_) | Err(StoreError::Changed | StoreError::Unknown) => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Progress::Contended)
    }

    fn replan(
        &self,
        catalog: &Catalog,
        writer: &mut WriterState,
        goal: Goal,
        save: &mut Persist<'_>,
    ) -> PublishResult<()> {
        let batch = writer.frozen().ok_or(ProtocolError::Transition)?;
        let snapshot = catalog.snapshot();
        let head = &snapshot.head;
        if let Some(cancel) = &batch.cancellation {
            if cancel.condition == snapshot.token && cancel.base == *head {
                return Ok(());
            }
            if head.version <= cancel.base.version {
                return Err(ProtocolError::Transition.into());
            }
        } else if goal == Goal::Apply {
            if batch.condition == snapshot.token && batch.base == *head {
                return Ok(());
            }
            if head.version <= batch.base.version {
                return Err(ProtocolError::Transition.into());
            }
            // A deletion is one decision over the displayed dependency set.
            // Fence the original request before considering a different root.
            if batch.deletion_source.is_none()
                && head.resource_space_id == batch.base.resource_space_id
                && head.initial_publish.scope_version == batch.base.initial_publish.scope_version
            {
                match self.stage(catalog, writer, batch.operations.clone()) {
                    Ok((_, next)) => return commit(writer, next, save),
                    Err(
                        PublishError::Conflict(_)
                        | PublishError::Store(StoreError::Protocol(ProtocolError::Reference)),
                    ) => (),
                    Err(e) => return Err(e),
                }
            }
        }
        // The old ETag is now fenced or the user requested cancellation.
        // A not-applied receipt terminates this sequence without changing the
        // original operations. Only a later batch may change their membership.
        let candidate = writer.successor(head, &batch.operations, Outcome::NotApplied)?;
        let next = writer.cancelling(Cancellation {
            candidate,
            base: head.clone(),
            condition: snapshot.token.clone(),
        })?;
        commit(writer, next, save)
    }
}

/// A writer can acknowledge only its own counter. The other buckets must
/// match the remote tree on publication, and the applied tree on recovery.
pub(super) fn same_peer_counts(writer: Uuid, prior: Option<&Record>, counters: &[Counter]) -> bool {
    let peers = match prior {
        Some(Record::Statistics { counters, .. }) => counters.as_slice(),
        _ => &[],
    };
    counters
        .iter()
        .filter(|c| c.writer_id != writer)
        .eq(peers.iter().filter(|c| c.writer_id != writer))
}
