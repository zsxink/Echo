//! One event-driven sync pass. The current remote tree is validated before
//! accepting a single local range. Only accepted ranges survive as baselines.
mod artist;
pub use artist::ArtistChoice;
mod cache;
mod deletion;
mod edits;
pub use deletion::DeletionReview;
pub use edits::EditAdmission;
mod copies;
pub use copies::PriorWriter;
mod import;
pub use import::{Import, ImportError, ImportItem, ImportOutcome, ImportStatus, TransferReport};
mod outgoing;
mod playlists;
mod ready;
pub use ready::OriginalStatus;
mod work;
pub use work::Incoming;

use super::publication::{same_peer_counts, PublishError};
use super::recovery::Journal;
use super::{equivalent, Catalog, Delta, ObjectKey};
use crate::application::ports::object_store::{Snapshot, StoreError, VersionStore};
use crate::domain::library::durability::{ChangeOrigin, LibraryBatch};
use crate::domain::object_store::identity::IdentityMap;
use crate::domain::object_store::journal::{Body, Fact, Recovery};
use crate::domain::object_store::merge::merge_record;
use crate::domain::object_store::{Digest, Document, Kind, Mode, ProtocolError, Record};
use crate::error::Error as LocalError;
use std::collections::VecDeque;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Local(#[from] LocalError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    Publish(#[from] PublishError),
    #[error("confirmed values are unavailable, reconcile the verified current tree")]
    Review(Box<Review>),
    #[error("deletion dependencies changed, review the current group")]
    DeletionChanged(Box<DeletionReview>),
    #[error("artist image {image} needs repair in shared library {library_id}")]
    ArtistRepair { library_id: Uuid, image: Digest },
    #[error("resolve outstanding local work before accepting this range")]
    Pending,
}

/// When the previous baseline cannot be reproduced the caller must perform a
/// full comparison, retaining all local work and never inferring deletions.
pub struct Review(pub Catalog);

impl std::fmt::Debug for Review {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Review")
            .field("version", &self.0.snapshot().head.version)
            .finish_non_exhaustive()
    }
}

type Result<T> = std::result::Result<T, Error>;

pub struct Incremental {
    catalog: Catalog,
    state: Recovery,
    prior: Vec<PriorWriter>,
    identities: IdentityMap,
    playlists: playlists::Playlists,
    groups: VecDeque<(Kind, work::Work)>,
    directory: (u64, String),
}

fn batch(state: &Recovery) -> LibraryBatch {
    LibraryBatch::new(
        Uuid::new_v4(),
        state.scope.local,
        ChangeOrigin::Remote,
        vec![],
    )
}

fn observe(next: &mut Recovery, latest: &Snapshot, batch: &mut LibraryBatch) -> Result<()> {
    next.frontier.observed = latest.head.version;
    next.frontier.observed_digest = Some(Digest::of(&latest.head.encode()?));
    batch.state.push(Fact::change(
        next.scope,
        Body::Anchor {
            head: Box::new(latest.head.clone()),
            token: latest.token.clone(),
        },
    )?);
    Ok(())
}

impl Incremental {
    /// Cold start after SQLite loss or an interrupted apply. The old remote
    /// tree is never accessed. A warm pass can use [`Self::refresh`] instead.
    ///
    /// # Errors
    /// Returns the current verified tree for full review on lost baselines.
    pub fn open(journal: &Journal<'_>, store: &dyn VersionStore) -> Result<Self> {
        journal.check()?;
        let replay = journal
            .control
            .durability()
            .ok_or(Error::Pending)?
            .recover(journal.root)?;
        let state = Recovery::read(journal.scope, replay.states())?.ok_or(Error::Pending)?;
        journal.authorize(&state)?;
        let identities = IdentityMap::read(journal.root, journal.scope, replay.states())?
            .ok_or(Error::Pending)?;
        journal
            .projection
            .project_library_commits(journal.root, &replay)?;
        let (catalog, latest, delta, changed) = cache::read(store, &replay, &state)?;
        let directory = replay
            .head()
            .map(|(v, d)| (v, d.to_owned()))
            .ok_or(Error::Pending)?;
        let mut pass = Self {
            catalog,
            prior: copies::read(&state, &replay)?,
            state,
            identities,
            playlists: playlists::Playlists::read(&replay),
            groups: VecDeque::new(),
            directory,
        };
        pass.install(journal, latest, delta, changed)?;
        Ok(pass)
    }

    /// Poll once without rebuilding the graph or projecting business rows.
    /// If the directory changed independently, cold-open its latest baselines.
    ///
    /// # Errors
    /// Rechecks the local binding, rollback protection and outstanding receipts.
    pub fn refresh(mut self, journal: &Journal<'_>, store: &dyn VersionStore) -> Result<Self> {
        journal.check()?;
        self.verify(journal)?;
        let durable = journal.control.durability().ok_or(Error::Pending)?;
        if durable.persisted_head_sequence(journal.root)? != Some(self.directory.0) {
            let replay = durable.replay_projection(
                journal.root,
                crate::application::ports::ProjectionReplayMode::ReadOnly,
            )?;
            let state = Recovery::read(journal.scope, replay.states())?.ok_or(Error::Pending)?;
            journal.authorize(&state)?;
            if state.predecessors != self.state.predecessors
                || state.frontier != self.state.frontier
                || state.ranges != self.state.ranges
            {
                return Self::open(journal, store);
            }
            journal
                .projection
                .project_verified_library_suffix(journal.root, &replay)?;
            self.directory = replay
                .head()
                .map(|(v, d)| (v, d.to_owned()))
                .ok_or(Error::Pending)?;
            self.playlists = playlists::Playlists::read(&replay);
            self.state = state;
            self.identities = IdentityMap::read(journal.root, journal.scope, replay.states())?
                .ok_or(Error::Pending)?;
        }
        let Some(latest) = store.head(Some(&self.catalog.snapshot().token))? else {
            if self
                .state
                .writer
                .inspect(&self.catalog.snapshot().head)?
                .is_some()
            {
                self.install(
                    journal,
                    self.catalog.snapshot().clone(),
                    Delta::default(),
                    false,
                )?;
            }
            return Ok(self);
        };
        if !self.groups.is_empty() {
            return Self::open(journal, store);
        }
        let delta = self.catalog.difference(store, &latest, &[])?;
        self.install(journal, latest, delta, true)?;
        Ok(self)
    }

    fn install(
        &mut self,
        journal: &Journal<'_>,
        latest: Snapshot,
        delta: Delta,
        changed: bool,
    ) -> Result<()> {
        let head = &latest.head;
        if !self.identities.accepts(head.version, head.publish_id)
            || head.mode == Mode::Maintenance
            || (head.mode == Mode::Initializing
                && head.initial_publish.writer_id != self.state.scope.writer)
        {
            return Err(Error::Pending);
        }
        let mut next = self.state.clone();
        let mut receipt = batch(&next);
        for prior in &mut self.prior {
            prior.observe(head, &mut next)?;
        }
        let terminal = next.writer.inspect(head)?;
        if terminal.is_some() {
            next.writer = next.writer.confirmed(head)?;
        }
        if changed {
            observe(&mut next, &latest, &mut receipt)?;
        }
        let mut groups = work::align(&self.catalog, &delta);
        self.catalog.install(delta);
        self.catalog.snapshot = latest;
        let own_cascade = terminal.is_some() && self.settle_deletion(&mut next)?;
        self.defer(&mut next, &groups);
        if terminal.is_some_and(|r| r.result == crate::domain::object_store::Outcome::Applied) {
            // The inherited receipt proves the operation. Equality only decides
            // whether a later edit by another writer still needs local apply.
            let frozen = self
                .state
                .writer
                .frozen()
                .ok_or(ProtocolError::Transition)?;
            let covered: std::collections::BTreeMap<_, _> = frozen
                .operations
                .iter()
                .map(|op| (op.key(), &op.local))
                .collect();
            for (kind, work) in groups {
                let covered_cascade = own_cascade
                    && frozen.candidate.indexes.iter().find(|r| r.kind == kind)
                        == self
                            .catalog
                            .snapshot()
                            .head
                            .indexes
                            .iter()
                            .find(|r| r.kind == kind);
                if covered_cascade
                    || !work.keys.is_empty()
                        && work.keys.iter().all(|key| {
                            let Some(&local) = covered.get(key) else {
                                return false;
                            };
                            let current = self.catalog.get(*key);
                            // A listen conveys one author's total. Do not require
                            // peers in the intent or acknowledge unseen peer edits.
                            if let (
                                Record::Statistics { counters: own, .. },
                                Some(Record::Statistics { counters, .. }),
                            ) = (local, current)
                            {
                                let writer = self.state.scope.writer;
                                return same_peer_counts(writer, work.prior.get(key), counters)
                                    && own.iter().find(|c| c.writer_id == writer)
                                        == counters.iter().find(|c| c.writer_id == writer);
                            }
                            equivalent(Some(local), current)
                        })
                {
                    work.append(kind, &self.catalog, &mut next, &mut receipt)?;
                } else {
                    self.groups.push_back((kind, work));
                }
            }
        } else {
            self.groups.append(&mut groups);
        }
        if changed
            || next.writer != self.state.writer
            || next.predecessors != self.state.predecessors
        {
            self.save(journal, next, receipt)?;
        }
        Ok(())
    }

    fn verify(&self, journal: &Journal<'_>) -> Result<()> {
        journal.authorize(&self.state)?;
        if self.identities.root() != journal.root {
            return Err(ProtocolError::Identity.into());
        }
        Ok(())
    }

    fn save(&mut self, journal: &Journal<'_>, next: Recovery, receipt: LibraryBatch) -> Result<()> {
        self.verify(journal)?;
        let records = receipt.records.clone();
        save_at(journal, &mut self.directory, &mut self.state, next, receipt)?;
        for envelope in records {
            self.playlists.observe(envelope.record());
        }
        Ok(())
    }

    #[must_use]
    pub const fn catalog(&self) -> &Catalog {
        &self.catalog
    }
    #[must_use]
    pub const fn state(&self) -> &Recovery {
        &self.state
    }
    #[must_use]
    pub const fn identities(&self) -> &IdentityMap {
        &self.identities
    }
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.groups.len()
    }
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.groups.is_empty()
            || self.prior.iter().any(PriorWriter::pending)
            || self.state.playlists.values().any(|v| v.waiting.is_some())
            || !self.state.deletions.is_empty()
            || !self.state.candidates.is_empty()
            || !self.state.artist_edits.is_empty()
            || !self.state.writer.pending().is_empty()
            || self.state.writer.frozen().is_some()
    }

    /// Merge just the next changed range group. Unrelated unchanged values
    /// already have confirmed local representations. A conflict leaves all
    /// durable and uncommitted work available for the decision UI.
    ///
    /// # Errors
    /// An unconverted edit to the same target, unresolved batch or conflict blocks apply.
    pub fn incoming(&self) -> Result<Option<Incoming>> {
        if self.state.writer.frozen().is_some() {
            return Err(Error::Pending);
        }
        let Some((kind, _)) = self.groups.front() else {
            let Some(key) = self.cancelled() else {
                return Ok(None);
            };
            let d = &self.state.deletions[&key];
            let records = d
                .held
                .iter()
                .map(|r| self.merge_incoming(r))
                .collect::<Result<Vec<_>>>()?;
            return Ok(Some(Incoming {
                kind: d.target(key).kind,
                records,
                originals: std::collections::BTreeSet::new(),
            }));
        };
        let mut incoming = Incoming {
            kind: *kind,
            records: vec![],
            originals: std::collections::BTreeSet::new(),
        };
        for (_, work) in self.groups.iter().take(self.incoming_ranges()) {
            for &key in &work.keys {
                let Some(remote) = self.catalog.get(key) else {
                    continue;
                };
                if self.held(remote) {
                    continue;
                }
                let value = self.merge_incoming(remote)?;
                if let Record::Resource { resource } = &value {
                    if !work.prior.contains_key(&key) {
                        incoming.originals.insert(resource.digest);
                    }
                }
                incoming.records.push(value);
            }
        }
        Ok(Some(incoming))
    }

    // Only a complete deletion graph may advance local receipts. Removed
    // records and their typed tombstones live in different page ranges.
    fn incoming_ranges(&self) -> usize {
        if self.groups.iter().any(|(kind, _)| *kind == Kind::Tombstone) {
            self.groups.len()
        } else {
            1
        }
    }

    fn merge_incoming(&self, remote: &Record) -> Result<Record> {
        if self.has_candidate(remote) {
            return Err(Error::Pending);
        }
        let target = match remote {
            Record::Tombstone {
                target, object_id, ..
            } => ObjectKey::uuid(*target, *object_id),
            _ => ObjectKey::of(remote),
        };
        let value = if let Some(edit) = self
            .state
            .writer
            .pending()
            .iter()
            .find(|op| op.key() == target)
        {
            let merged = merge_record(edit.base.as_ref(), Some(&edit.local), Some(remote))?;
            if let Some(conflict) = merged.conflict {
                return Err(PublishError::Conflict(conflict).into());
            }
            merged.value.ok_or(ProtocolError::Record)?
        } else {
            remote.clone()
        };
        Ok(value)
    }

    /// The receiver verifies originals and prepares portable after-images
    /// outside the lock. Returning None leaves this group unapplied.
    ///
    /// # Errors
    /// Local after-images, confirmed shared values and page receipts commit
    /// together. A rejected projection can be recovered by reopening.
    pub fn apply_next(
        &mut self,
        journal: &Journal<'_>,
        prepare: impl FnOnce(
            &Incoming,
            &IdentityMap,
        ) -> std::result::Result<Option<LibraryBatch>, LocalError>,
    ) -> Result<bool> {
        let Some(incoming) = self.incoming()? else {
            return Ok(false);
        };
        let Some(mut receipt) = prepare(&incoming, &self.identities)? else {
            return Ok(false);
        };
        self.prepare_artists(journal, &incoming, &mut receipt)?;
        incoming.verify(&self.identities, &receipt)?;
        let mut next = self.state.clone();
        self.arrange_playlists(&mut next, &mut receipt)?;
        let count = self.incoming_ranges().min(self.groups.len());
        for (kind, work) in self.groups.iter().take(count) {
            work.append(*kind, &self.catalog, &mut next, &mut receipt)?;
        }
        if count == 0 {
            next.deletions
                .remove(&self.cancelled().ok_or(Error::Pending)?);
        }
        self.save(journal, next, receipt)?;
        self.groups.drain(..count);
        Ok(true)
    }

    /// Call only after the local resource verifier has reported its result.
    /// Seeing a new head or confirming an outgoing batch is insufficient.
    ///
    /// # Errors
    /// Rejects a concurrent directory edit or a newer root before completion.
    pub fn finish(
        &mut self,
        journal: &Journal<'_>,
        store: &dyn VersionStore,
        originals_ready: bool,
    ) -> Result<bool> {
        self.verify(journal)?;
        if !originals_ready
            || self.has_pending()
            || !self.catalog.snapshot().head.initial_publish.complete
        {
            return Ok(false);
        }
        let version = self.catalog.snapshot().head.version;
        if self.state.frontier.complete == Some(version) {
            let durable = journal.control.durability().ok_or(Error::Pending)?;
            return Ok(durable.persisted_head_sequence(journal.root)? == Some(self.directory.0));
        }
        if store.head(Some(&self.catalog.snapshot().token))?.is_some() {
            return Err(StoreError::Changed.into());
        }
        let mut next = self.state.clone();
        next.frontier.complete = Some(version);
        self.save(journal, next, batch(&self.state))?;
        Ok(true)
    }
}

fn save_at(
    journal: &Journal<'_>,
    directory: &mut (u64, String),
    state: &mut Recovery,
    next: Recovery,
    mut receipt: LibraryBatch,
) -> std::result::Result<(), LocalError> {
    if receipt.library_id != state.scope.local
        || receipt.origin != ChangeOrigin::Remote
        || receipt.state.iter().any(|s| {
            s.kind == crate::domain::library::durability::StateKind::ObjectStore
                && !matches!(
                    crate::domain::object_store::journal::fact_name(&s.payload).as_deref(),
                    Some("anchor" | "confirmed")
                )
        })
    {
        return Err(LocalError::conflict("incorrect object-store receiver"));
    }
    receipt.state.extend(next.changes(Some(state))?);
    let (outcome, (), digest) = journal.commit_checked_at(&receipt, |replay| {
        if replay.head() != Some((directory.0, directory.1.as_str())) {
            return Err(LocalError::conflict(
                "directory changed during object-store preparation",
            ));
        }
        Ok(())
    })?;
    *directory = (outcome.library_commit_seq, digest);
    *state = next;
    Ok(())
}
