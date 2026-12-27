//! Commit application progress and local after-images together, then release
//! the directory lock before projecting. No application state relies on SQL.
use crate::application::library_commit::project_committed;
use crate::application::ports::{ControlPlanePort, LibraryProjectionPort};
use crate::domain::library::durability::{
    ChangeOrigin, CommitOutcome, LibraryBatch, LibraryReplay,
};
use crate::domain::library::PortableRecord;
use crate::domain::object_store::journal::{Body, Fact, LocalKey, Recovery, Scope};
use crate::domain::object_store::writer::{Installation, WriterState};
use crate::{error::Error, LibraryRootId};
use uuid::Uuid;

pub struct Journal<'a> {
    pub control: &'a dyn ControlPlanePort,
    pub projection: &'a dyn LibraryProjectionPort,
    pub root: LibraryRootId,
    pub scope: Scope,
    pub installation: Installation,
}

impl Journal<'_> {
    pub(super) fn check(&self) -> Result<(), Error> {
        if !self.installation.matches(self.root, self.scope.local)
            || self
                .control
                .read_manifest(self.root)?
                .is_none_or(|m| m.library_id != self.scope.local)
        {
            return Err(Error::conflict("object store directory identity changed"));
        }
        Ok(())
    }

    pub(super) fn authorize(&self, state: &Recovery) -> Result<(), Error> {
        if state.scope != self.scope
            || !self.installation.matches(self.root, self.scope.local)
            || !self.installation.owns(&state.writer)
        {
            return Err(Error::conflict(
                "installation does not own this object-store writer",
            ));
        }
        Ok(())
    }

    /// Recover the authoritative state even when the local projection was lost.
    ///
    /// # Errors
    /// Reports a damaged directory, incompatible binding or projection failure.
    pub fn recover(&self) -> Result<Option<Recovery>, Error> {
        self.check()?;
        let replay = self
            .control
            .durability()
            .ok_or_else(unavailable)?
            .recover(self.root)?;
        let state = Recovery::read(self.scope, replay.states())?;
        if let Some(current) = &state {
            self.authorize(current)?;
        }
        if replay.head().is_some() {
            self.projection
                .project_library_commits(self.root, &replay)?;
        }
        Ok(state)
    }

    /// Stop recording edits for this binding without discarding pending work.
    ///
    /// # Errors
    /// Refuses a stale view or a different active writer.
    pub fn suspend(&self, current: &Recovery) -> Result<CommitOutcome, Error> {
        self.commit(Some(current), current, self.binding_batch(false)?)
    }

    /// After the caller has reverified the same external identity and binding,
    /// restore the original writer. No replacement cursor or batch is accepted.
    ///
    /// # Errors
    /// Requires intact retained evidence and no other active binding.
    pub fn reactivate(&self) -> Result<Recovery, Error> {
        self.check()?;
        let batch = self.binding_batch(true)?;
        self.commit_checked(&batch, |replay| {
            let (active, retained) = Recovery::retained(self.scope, replay.states())?;
            if active.is_some() {
                return Err(Error::conflict("another binding is already active"));
            }
            let current =
                retained.ok_or_else(|| Error::conflict("no retained object-store writer"))?;
            self.authorize(&current)?;
            Ok(current)
        })
        .map(|(_, recovered)| recovered)
    }

    fn binding_batch(&self, enabled: bool) -> Result<LibraryBatch, Error> {
        let mut batch = LibraryBatch::new(
            Uuid::new_v4(),
            self.scope.local,
            ChangeOrigin::Recovery,
            vec![],
        );
        batch
            .state
            .push(Fact::change(self.scope, Body::Binding { enabled })?);
        Ok(batch)
    }

    /// Resolve only the candidate being prepared. Read its immutable local
    /// operation instead of guessing the after-image from a newer projection.
    ///
    /// # Errors
    /// Refuses a missing receipt or one belonging to another scope or key.
    pub fn candidate(&self, key: LocalKey, operation: Uuid) -> Result<PortableRecord, Error> {
        self.candidate_receipt(key, operation)
            .map(|(value, _)| value)
    }

    pub(super) fn candidate_receipt(
        &self,
        key: LocalKey,
        operation: Uuid,
    ) -> Result<(PortableRecord, LibraryBatch), Error> {
        self.check()?;
        let commit = self
            .control
            .durability()
            .ok_or_else(unavailable)?
            .read_operation(self.root, operation)?
            .ok_or_else(|| Error::conflict("candidate receipt missing"))?;
        let proof = Fact::change(
            self.scope,
            Body::Candidate {
                key,
                operation: Some(operation),
            },
        )?;
        if commit.batch.library_id != self.scope.local || !commit.batch.state.contains(&proof) {
            return Err(Error::conflict(
                "candidate receipt does not cover this object",
            ));
        }
        let value = commit
            .batch
            .records
            .iter()
            .find(|r| LocalKey::of(r.record()) == key)
            .map(|r| r.record().clone())
            .ok_or_else(|| Error::conflict("candidate after-image missing"))?;
        Ok((value, commit.batch))
    }

    /// Store independently keyed writer deltas. A concurrent local edit or
    /// a failed projection requires replay before another publication.
    ///
    /// # Errors
    /// Forwards durable commit failures without changing the caller's state.
    pub fn save_writer(&self, current: &mut Recovery, writer: &WriterState) -> Result<(), Error> {
        let mut next = current.clone();
        next.writer = writer.clone();
        let batch = LibraryBatch::new(
            Uuid::new_v4(),
            self.scope.local,
            ChangeOrigin::Recovery,
            vec![],
        );
        self.commit(Some(current), &next, batch)?;
        *current = next;
        Ok(())
    }

    /// Atomically add a progress delta to a real local or received batch. The
    /// old working set is checked under the same directory write session.
    ///
    /// # Errors
    /// A stale view, lost guard or incompatible directory stops publication.
    /// After a committed marker, SQL failure reports the saved operation ID.
    pub fn commit(
        &self,
        previous: Option<&Recovery>,
        next: &Recovery,
        mut batch: LibraryBatch,
    ) -> Result<CommitOutcome, Error> {
        self.check()?;
        self.authorize(next)?;
        if batch.library_id != self.scope.local {
            return Err(Error::conflict("object store binding changed"));
        }
        batch.state.extend(next.changes(previous)?);
        self.commit_checked(&batch, |replay| {
            verify_previous(replay, self.scope, previous)
        })
        .map(|(outcome, ())| outcome)
    }

    pub(super) fn commit_checked<T>(
        &self,
        batch: &LibraryBatch,
        verify: impl FnOnce(&LibraryReplay) -> Result<T, Error>,
    ) -> Result<(CommitOutcome, T), Error> {
        self.commit_checked_at(batch, verify)
            .map(|(result, value, _)| (result, value))
    }

    pub(super) fn commit_checked_at<T>(
        &self,
        batch: &LibraryBatch,
        verify: impl FnOnce(&LibraryReplay) -> Result<T, Error>,
    ) -> Result<(CommitOutcome, T, String), Error> {
        let durable = self.control.durability().ok_or_else(unavailable)?;
        let mut session = durable.begin_write(self.root)?.ok_or_else(unavailable)?;
        let verified = verify(session.replay())?;
        let mut first;
        let batch = if batch.state.iter().any(|s| {
            s.kind == crate::domain::library::durability::StateKind::ObjectStore
                && crate::domain::object_store::journal::fact_name(&s.payload).as_deref()
                    == Some("binding")
                && binding_enabled(&s.payload)
        }) {
            first = batch.clone();
            crate::domain::object_store::journal::ArtistEdit::initial(
                self.scope,
                session.replay(),
                &mut first,
            )?;
            &first
        } else {
            batch
        };
        let outcome = session.commit(batch)?;
        drop(session);
        project_committed(self.control, self.root, batch, outcome, |commit| {
            if self
                .projection
                .project_verified_library_commit(self.root, commit)?
            {
                return Ok(commit.digest.clone());
            }
            let replay = durable.recover(self.root)?;
            self.projection
                .project_library_commits(self.root, &replay)?;
            Ok(commit.digest.clone())
        })
        .and_then(|(outcome, digest)| Ok((outcome, verified, digest.ok_or_else(unavailable)?)))
    }
}

fn verify_previous(
    replay: &LibraryReplay,
    scope: Scope,
    previous: Option<&Recovery>,
) -> Result<(), Error> {
    let (active, current) = Recovery::retained(scope, replay.states())?;
    let matches = match (active, current.as_ref(), previous) {
        (None, None, None) => true,
        (Some(binding), Some(actual), Some(expected)) if binding == scope => {
            expected.changes(Some(actual))?.is_empty()
        }
        _ => false,
    };
    if !matches {
        return Err(Error::conflict(
            "object store checkpoint changed during preparation",
        ));
    }
    Ok(())
}
fn unavailable() -> Error {
    Error::unavailable(
        "object store journal",
        "exclusive directory authority required",
    )
}

/// Whether an object-store binding fact is enabled.
///
/// Only that one flag is read: the fact body carries the whole binding, and
/// copying it for every retained fact would cost more than the answer.
fn binding_enabled(payload: &crate::domain::library::durability::StatePayload) -> bool {
    #[derive(serde::Deserialize)]
    struct Enabled {
        enabled: bool,
    }
    payload
        .decode_field::<Enabled>("body")
        .ok()
        .flatten()
        .is_some_and(|body| body.enabled)
}
