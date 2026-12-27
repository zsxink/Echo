//! A directory copy can inspect another installation's outstanding work.
//! It never confirms that writer, advances its sequence or adopts its outbox.
use super::{batch, observe, Catalog, Error, Incremental, Journal, Result};
use crate::application::object_store::publication::Publisher;
use crate::application::object_store::verify_progress;
use crate::application::ports::object_store::{StoreError, VersionStore};
use crate::domain::library::durability::{LibraryReplay, StateKind};
use crate::domain::object_store::identity::IdentityMap;
use crate::domain::object_store::journal::{Body, Disposition, Fact, Recovery, Scope};
use crate::domain::object_store::writer::Intent;
use crate::domain::object_store::{
    Digest, Document, Head, Mode, ObjectKey, Outcome, ProtocolError, Receipt, Record,
};
use crate::error::Error as LocalError;
use uuid::Uuid;

/// Read-only evidence for comparison with the current verified catalog. A
/// later receipt is not evidence of either outcome for the frozen operation.
pub struct PriorWriter {
    pub retained: Recovery,
    pub terminal: Option<Receipt>,
    pub accepted: Option<Digest>,
}

impl PriorWriter {
    /// A proven apply covers only the original operation IDs. An unconfirmed
    /// later edit and a not-applied batch both require an explicit decision.
    #[must_use]
    pub fn pending(&self) -> bool {
        if self.accepted.is_some() {
            return false;
        }
        let old = &self.retained;
        !old.candidates.is_empty()
            || !old.artist_edits.is_empty()
            || !old.deletions.is_empty()
            || old.playlists.values().any(|p| p.waiting.is_some())
            || old
                .writer
                .pending()
                .iter()
                .any(|op| !self.covered(op.operation_id))
    }

    fn covered(&self, id: Uuid) -> bool {
        self.terminal.is_some_and(|r| r.result == Outcome::Applied)
            && self
                .retained
                .writer
                .frozen()
                .is_some_and(|batch| batch.operations.iter().any(|op| op.operation_id == id))
    }

    pub(super) fn observe(&mut self, head: &Head, next: &mut Recovery) -> Result<()> {
        let old = &self.retained;
        let writer = &old.writer;
        let cursor = writer.cursor();
        let observed = head.version;
        let digest = Digest::of(&head.encode()?);
        if (head.library_id, head.generation) != (old.scope.shared, old.scope.generation)
            || observed < old.frontier.observed
            || observed == old.frontier.observed && Some(digest) != old.frontier.observed_digest
            || observed < cursor.observed_version
            || observed == cursor.observed_version && digest != cursor.observed_digest
        {
            return Err(ProtocolError::Transition.into());
        }
        let actual = head
            .receipts
            .iter()
            .find(|r| r.writer_id == old.scope.writer);
        let last = writer.last().map_or(0, |r| r.batch_id);
        let known = writer.frozen().map_or(last, |b| b.batch_id);
        if let Some(r) = actual.filter(|r| r.batch_id > known) {
            // Only a foreign installation may have legitimately continued.
            // There must have been room for every intervening publication.
            if r.result_version.saturating_sub(cursor.observed_version) < r.batch_id - last {
                return Err(ProtocolError::Transition.into());
            }
        } else {
            let exact = writer.inspect(head)?;
            if self.terminal.is_some() && exact != self.terminal {
                return Err(ProtocolError::Identity.into());
            }
            self.terminal = exact;
        }
        next.predecessors.insert(
            old.scope.writer,
            Disposition {
                terminal: self.terminal,
                accepted: self.accepted,
            },
        );
        Ok(())
    }

    fn holds(&self, key: ObjectKey) -> bool {
        let old = &self.retained;
        (key.kind == crate::domain::object_store::Kind::ArtistCover
            && old.artist_edits.contains_key(&key.digest))
            || old
                .writer
                .pending()
                .iter()
                .chain(old.writer.frozen().into_iter().flat_map(|f| &f.operations))
                .any(|op| {
                    !self.covered(op.operation_id)
                        && (op.key() == key || op.local.references().any(|linked| linked == key))
                })
            || old.deletions.iter().any(|(k, d)| d.target(*k) == key)
    }
}

pub(super) fn read(state: &Recovery, replay: &LibraryReplay) -> Result<Vec<PriorWriter>> {
    state
        .predecessors
        .iter()
        .map(|(&writer, &Disposition { terminal, accepted })| {
            let prior = Scope {
                writer,
                ..state.scope
            };
            let (_, retained) = Recovery::retained(prior, replay.states())?;
            let retained = retained.ok_or(Error::Pending)?;
            if terminal.is_some_and(|r| {
                retained
                    .writer
                    .frozen()
                    .is_none_or(|b| b.batch_id != r.batch_id || b.intent_hash != r.intent_hash)
            }) {
                return Err(ProtocolError::Identity.into());
            }
            Ok(PriorWriter {
                retained,
                terminal,
                accepted,
            })
        })
        .collect()
}

impl Incremental {
    #[must_use]
    pub fn prior_writers(&self) -> &[PriorWriter] {
        &self.prior
    }

    /// Accept the displayed remote values for one earlier writer. This only
    /// resolves the review, preserving the foreign operations for inspection.
    ///
    /// # Errors
    /// A newer root, changed directory or incomplete local apply requires a
    /// new comparison. The decision never sends or cancels a foreign request.
    pub fn accept_current(
        &mut self,
        journal: &Journal<'_>,
        store: &dyn VersionStore,
        writer: Uuid,
    ) -> Result<()> {
        self.verify(journal)?;
        let index = self
            .prior
            .iter()
            .position(|p| p.retained.scope.writer == writer && p.pending())
            .ok_or(Error::Pending)?;
        if !self.groups.is_empty()
            || self.state.writer.frozen().is_some()
            || self.state.playlists.values().any(|p| p.waiting.is_some())
        {
            return Err(Error::Pending);
        }
        let snapshot = self.catalog.snapshot();
        if store.head(Some(&snapshot.token))?.is_some() {
            return Err(StoreError::Changed.into());
        }
        let digest = Digest::of(&snapshot.head.encode()?);
        let mut next = self.state.clone();
        next.predecessors
            .get_mut(&writer)
            .ok_or(Error::Pending)?
            .accepted = Some(digest);
        self.save(journal, next, batch(&self.state))?;
        self.prior[index].accepted = Some(digest);
        Ok(())
    }

    /// Resolve a prior writer by explicitly submitting its safe metadata
    /// differences as a new edit based on the latest confirmed remote values.
    /// Members, statistics, tombstones and original resources are never
    /// replayed. Returns the number of new operations queued/published.
    ///
    /// # Errors
    /// A newer root, changed directory, unapplied range or conflicting edit
    /// requires a fresh comparison.
    pub fn submit_new_edit(
        mut self,
        journal: &Journal<'_>,
        store: &dyn VersionStore,
        writer: Uuid,
        publisher: &Publisher<'_>,
    ) -> Result<(Self, usize)> {
        self.verify(journal)?;
        let index = self
            .prior
            .iter()
            .position(|p| p.retained.scope.writer == writer && p.pending())
            .ok_or(Error::Pending)?;
        if !self.groups.is_empty()
            || self.state.writer.frozen().is_some()
            || self.state.playlists.values().any(|p| p.waiting.is_some())
        {
            return Err(Error::Pending);
        }
        let snapshot = self.catalog.snapshot();
        if store.head(Some(&snapshot.token))?.is_some() {
            return Err(StoreError::Changed.into());
        }
        let digest = Digest::of(&snapshot.head.encode()?);
        let mut ops = Vec::new();
        {
            let prior = &self.prior[index];
            let retained = &prior.retained;
            // Every frozen key is also pending. Its pending value may have
            // advanced since the freeze, so replay only the latest edit.
            for op in retained.writer.pending() {
                if prior.covered(op.operation_id) {
                    continue;
                }
                if !matches!(
                    op.local,
                    Record::Favorite { .. } | Record::Playlist { .. } | Record::Overlay { .. }
                ) {
                    continue;
                }
                let key = op.key();
                let base = self.catalog.get(key).cloned();
                if base.as_ref() == Some(&op.local) {
                    continue;
                }
                ops.push(Intent {
                    operation_id: Uuid::new_v4(),
                    base,
                    local: op.local.clone(),
                });
            }
        }
        let mut next = self.state.clone();
        let mut ids = Vec::new();
        for op in ops {
            ids.push(op.operation_id);
            next.writer.queue(op)?;
        }
        next.predecessors
            .get_mut(&writer)
            .ok_or(Error::Pending)?
            .accepted = Some(digest);
        self.save(journal, next, batch(&self.state))?;
        self.prior[index].accepted = Some(digest);
        if ids.is_empty() {
            return Ok((self, 0));
        }
        let pass = self.publish(journal, publisher, &ids)?;
        Ok((pass, ids.len()))
    }

    pub(super) fn held_by_copy(&self, value: &Record) -> bool {
        self.prior.iter().any(|prior| {
            if !prior.pending() {
                return false;
            }
            let local = super::work::local_key(value).map(|mut key| {
                if !matches!(
                    key.kind,
                    crate::domain::library::RecordKind::Playlist
                        | crate::domain::library::RecordKind::PlaylistItem
                ) {
                    if let Some(link) = self.identities.by_shared(key.id) {
                        key.id = link.local;
                    }
                }
                key
            });
            local.is_some_and(|k| prior.retained.candidates.contains_key(&k))
                || prior.holds(ObjectKey::of(value))
                || value.references().any(|key| prior.holds(key))
        })
    }
}

impl Journal<'_> {
    /// After explicit reauthorization on a different installation, verify a
    /// complete current tree before atomically replacing the active binding.
    /// The old scope identifies the source, never the next writer.
    ///
    /// # Errors
    /// Refuses an intact original installation, stale directory, changed
    /// remote, incomplete first publication, rollback or contradictory proof.
    pub fn confirm_join(mut self, store: &dyn VersionStore) -> Result<Self> {
        self.check()?;
        let replay = self
            .control
            .durability()
            .ok_or(Error::Pending)?
            .recover(self.root)?;
        let (active, retained) = Recovery::retained(self.scope, replay.states())?;
        let old = retained.ok_or(Error::Pending)?;
        if active.is_some_and(|s| s != self.scope) || self.installation.owns(&old.writer) {
            return Err(ProtocolError::Identity.into());
        }
        let catalog = Catalog::load(store)?;
        let snapshot = catalog.snapshot();
        let head = &snapshot.head;
        if head.mode != Mode::Normal || !head.initial_publish.complete {
            return Err(Error::Pending);
        }
        if let Some(map) = IdentityMap::read(self.root, self.scope, replay.states())? {
            if !map.accepts(head.version, head.publish_id) {
                return Err(ProtocolError::Transition.into());
            }
        }
        let mut prior = read(&old, &replay)?;
        prior.push(PriorWriter {
            retained: old,
            terminal: None,
            accepted: None,
        });
        let mut next = Recovery::new(
            self.scope.local,
            self.installation.start(Uuid::new_v4(), head)?,
        );
        for review in &mut prior {
            if self.installation.owns(&review.retained.writer) {
                review.retained.writer.inspect(head)?;
            }
            review.observe(head, &mut next)?;
        }
        for raw in replay.states().filter(|s| {
            s.kind == StateKind::ObjectStore
                && crate::domain::object_store::journal::fact_name(&s.payload).as_deref()
                    == Some("anchor")
        }) {
            let fact = Fact::decode(raw)?;
            if fact.scope == self.scope {
                if let Body::Anchor { head: before, .. } = fact.body {
                    verify_progress(&before, head)?;
                }
            }
        }
        if store.head(Some(&snapshot.token))?.is_some() {
            return Err(StoreError::Changed.into());
        }
        let mut receipt = batch(&next);
        observe(&mut next, snapshot, &mut receipt)?;
        receipt.state.extend(next.changes(None)?);
        self.scope = next.scope;
        self.commit_checked(&receipt, |current| {
            if current.head() != replay.head() {
                return Err(LocalError::conflict(
                    "directory changed during reauthorization",
                ));
            }
            Ok(())
        })?;
        Ok(self)
    }
}
