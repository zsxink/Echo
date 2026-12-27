//! Match the complete verified resource index against directory song evidence.
//! Candidate groups share one sorted UUID vector, even for skewed digests.
use super::{recovery::Journal, Catalog, ObjectKey};
use crate::application::ports::object_store::VersionStore;
use crate::domain::library::durability::{CommitOutcome, LibraryBatch, LibraryReplay};
use crate::domain::library::{PortableRecord, RecordKind};
use crate::domain::object_store::identity::{conflict, Audio, Basis, IdentityMap, Mapping, Status};
use crate::domain::object_store::journal::{Body, Fact, Recovery};
use crate::domain::object_store::{Digest, Document, Kind, Mode, Record, ResourceKind};
use crate::error::Error;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Supplied only for songs with current whole-file evidence. Old backup or
/// conflicting provenance must be explicitly marked for manual reconciliation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Evidence {
    pub verified: BTreeMap<Uuid, Audio>,
    pub uncertain: BTreeSet<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    AwaitCompletion,
    MissingEvidence,
    Review,
    New,
    Proposed(Uuid),
    Existing(Uuid),
    Unique(Uuid),
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Only the unique, fully checked audio match in a complete preview.
    Accept(Uuid),
    /// Explicit user selection from an ambiguous group.
    Select {
        local: Uuid,
        shared: Uuid,
    },
    /// Reserve the shared UUID before publishing a distinct new local song.
    Propose {
        local: Uuid,
        shared: Uuid,
    },
    /// Confirm a previously proposed identity observed in the verified root.
    Acknowledge(Uuid),
    /// A fresh local song after-image must be in this same directory batch.
    Restore {
        local: Uuid,
        shared: Uuid,
    },
    Retire(Uuid),
}

#[derive(Debug)]
pub struct IdentityPreview {
    map: IdentityMap,
    token: String,
    version: u64,
    publish_id: Uuid,
    directory: (u64, String),
    complete: bool,
    initial_owner: bool,
    evidence: Evidence,
    songs: BTreeMap<Uuid, Digest>,
    deleted: BTreeSet<Uuid>,
    remote: BTreeMap<Uuid, Audio>,
    terminated: BTreeSet<Uuid>,
    groups: BTreeMap<Digest, Vec<Uuid>>,
    counts: BTreeMap<Digest, usize>,
}

impl IdentityPreview {
    fn build(
        journal: &Journal<'_>,
        replay: &LibraryReplay,
        catalog: &Catalog,
        evidence: &Evidence,
    ) -> Result<Self, Error> {
        let snapshot = catalog.snapshot();
        let head = &snapshot.head;
        let scope = journal.scope;
        if (scope.shared, scope.generation) != (head.library_id, head.generation)
            || head.mode == Mode::Maintenance
        {
            return Err(conflict());
        }
        let current = Recovery::read(scope, replay.states())?.ok_or_else(conflict)?;
        journal.authorize(&current)?;
        let cursor = current.writer.cursor();
        let digest = Digest::of(&head.encode().map_err(|_| conflict())?);
        if cursor.observed_version > head.version
            || (cursor.observed_version == head.version && cursor.observed_digest != digest)
            || current.frontier.observed > head.version
            || (current.frontier.observed == head.version
                && current.frontier.observed_digest != Some(digest))
        {
            return Err(conflict());
        }
        let map = IdentityMap::read(journal.root, scope, replay.states())?.ok_or_else(conflict)?;
        if !map.accepts(head.version, head.publish_id) {
            return Err(conflict());
        }
        let (seq, hash) = replay.head().ok_or_else(conflict)?;
        let mut view = Self {
            map,
            token: snapshot.token.clone(),
            version: head.version,
            publish_id: head.publish_id,
            directory: (seq, hash.into()),
            complete: head.initial_publish.complete,
            initial_owner: scope.writer == head.initial_publish.writer_id,
            evidence: evidence.clone(),
            songs: BTreeMap::new(),
            deleted: BTreeSet::new(),
            remote: BTreeMap::new(),
            terminated: BTreeSet::new(),
            groups: BTreeMap::new(),
            counts: BTreeMap::new(),
        };
        for record in catalog.records() {
            match record {
                Record::Resource { resource: r } if r.kind == ResourceKind::Audio => {
                    view.groups.insert(r.digest, r.songs.clone());
                    for &id in &r.songs {
                        view.remote.insert(
                            id,
                            Audio {
                                digest: r.digest,
                                byte_len: r.byte_len,
                            },
                        );
                    }
                }
                Record::Tombstone {
                    target: Kind::Song,
                    object_id,
                    ..
                } => {
                    view.terminated.insert(*object_id);
                }
                _ => (),
            }
        }
        view.collect_local(replay, catalog)?;
        Ok(view)
    }

    fn collect_local(&mut self, replay: &LibraryReplay, catalog: &Catalog) -> Result<(), Error> {
        for envelope in replay
            .checkpoint
            .iter()
            .flat_map(|c| &c.records)
            .chain(replay.commits.iter().flat_map(|c| &c.batch.records))
        {
            match envelope.record() {
                PortableRecord::Song(s) => {
                    if self.deleted.contains(&s.song_uuid) {
                        return Err(conflict());
                    }
                    self.songs
                        .insert(s.song_uuid, s.content_hash.parse().map_err(|_| conflict())?);
                }
                PortableRecord::Tombstone(t) if t.deleted_kind == RecordKind::Song => {
                    self.songs.remove(&t.object_uuid);
                    self.deleted.insert(t.object_uuid);
                }
                _ => (),
            }
        }
        let mut lengths = BTreeMap::new();
        for (&id, &audio) in &self.evidence.verified {
            if self.songs.get(&id) != Some(&audio.digest)
                || audio.byte_len == 0
                || lengths
                    .insert(audio.digest, audio.byte_len)
                    .is_some_and(|n| n != audio.byte_len)
                || matches!(catalog.get(ObjectKey::resource(audio.digest)),Some(Record::Resource{resource}) if resource.byte_len!=audio.byte_len || resource.kind!=ResourceKind::Audio)
            {
                return Err(conflict());
            }
        }
        for &digest in self.songs.values() {
            *self.counts.entry(digest).or_default() += 1;
        }
        Ok(())
    }

    #[must_use]
    pub fn candidates(&self, local: Uuid) -> &[Uuid] {
        self.evidence
            .verified
            .get(&local)
            .and_then(|a| self.groups.get(&a.digest))
            .map_or(&[], Vec::as_slice)
    }

    /// Whether the preview covers a complete verified root.
    #[must_use]
    pub const fn complete(&self) -> bool {
        self.complete
    }

    /// Whether this installation owns the first-publication writer.
    #[must_use]
    pub const fn initial_owner(&self) -> bool {
        self.initial_owner
    }

    /// Local songs included in this preview with their recorded content digest.
    #[must_use]
    pub const fn songs(&self) -> &BTreeMap<Uuid, Digest> {
        &self.songs
    }

    /// Read-only identity map observed by this preview.
    #[must_use]
    pub const fn identities(&self) -> &IdentityMap {
        &self.map
    }

    #[must_use]
    pub fn decision(&self, local: Uuid) -> Decision {
        let prior = self.map.by_local(local);
        if self.deleted.contains(&local)
            || prior
                .is_some_and(|m| m.status == Status::Retired || self.terminated.contains(&m.shared))
        {
            return Decision::Deleted;
        }
        if !self.complete && !self.initial_owner {
            return Decision::AwaitCompletion;
        }
        if let Some(m) = prior {
            return match m.status {
                Status::Proposed => {
                    let candidates = self.candidates(local);
                    if self.remote.contains_key(&m.shared) {
                        if candidates == [m.shared] {
                            Decision::Proposed(m.shared)
                        } else {
                            Decision::Review
                        }
                    } else {
                        match candidates {
                            [] => Decision::Proposed(m.shared),
                            [shared]
                                if self.complete
                                    && self.counts.get(&m.audio.digest) == Some(&1)
                                    && self.map.by_shared(*shared).is_none()
                                    && !self.deleted.contains(shared)
                                    && !self.terminated.contains(shared)
                                    && (*shared == local || !self.songs.contains_key(shared))
                                    && !self.evidence.uncertain.contains(shared) =>
                            {
                                Decision::Unique(*shared)
                            }
                            _ => Decision::Review,
                        }
                    }
                }
                Status::Confirmed if self.remote.contains_key(&m.shared) => {
                    Decision::Existing(m.shared)
                }
                _ => Decision::Review,
            };
        }
        let Some(audio) = self.evidence.verified.get(&local) else {
            return Decision::MissingEvidence;
        };
        if self.evidence.uncertain.contains(&local)
            || self.terminated.contains(&local)
            || self.remote.get(&local).is_some_and(|a| a != audio)
            || self.map.by_shared(local).is_some()
        {
            return Decision::Review;
        }
        match self.candidates(local) {
            [] => Decision::New,
            [id] if self.complete
                && self.counts.get(&audio.digest) == Some(&1)
                && self.map.by_shared(*id).is_none()
                && !self.deleted.contains(id)
                && (*id == local || !self.songs.contains_key(id))
                && !self.evidence.uncertain.contains(id) =>
            {
                Decision::Unique(*id)
            }
            _ => Decision::Review,
        }
    }

    fn selected(
        &self,
        choice: Choice,
        restores: &BTreeMap<Uuid, Digest>,
    ) -> Result<Mapping, Error> {
        let (local, shared, basis, status) = match choice {
            Choice::Accept(id) => {
                let Decision::Unique(shared) = self.decision(id) else {
                    return Err(conflict());
                };
                (id, shared, Basis::UniqueAudio, Status::Confirmed)
            }
            Choice::Select { local, shared }
                if self.complete && self.candidates(local).binary_search(&shared).is_ok() =>
            {
                (local, shared, Basis::UserChoice, Status::Confirmed)
            }
            Choice::Propose { local, shared }
                if (self.complete || self.initial_owner)
                    && !self.remote.contains_key(&shared)
                    && !self.terminated.contains(&shared)
                    && self.songs.contains_key(&local)
                    && !self.terminated.contains(&local)
                    && !self.evidence.uncertain.contains(&local) =>
            {
                (local, shared, Basis::LocalCreation, Status::Proposed)
            }
            Choice::Restore { local, shared }
                if !self.songs.contains_key(&local)
                    && !self.deleted.contains(&local)
                    && self
                        .remote
                        .get(&shared)
                        .is_some_and(|a| restores.get(&local) == Some(&a.digest)) =>
            {
                (local, shared, Basis::SharedRestore, Status::Confirmed)
            }
            Choice::Acknowledge(local) if self.complete || self.initial_owner => {
                let old = self.map.by_local(local).ok_or_else(conflict)?;
                if old.status != Status::Proposed
                    || self.remote.get(&old.shared) != Some(&old.audio)
                    || self.deleted.contains(&local)
                {
                    return Err(conflict());
                }
                return Ok(Mapping {
                    version: self.version,
                    publish_id: self.publish_id,
                    status: Status::Confirmed,
                    ..*old
                });
            }
            Choice::Retire(local) if self.decision(local) == Decision::Deleted => {
                let old = self.map.by_local(local).ok_or_else(conflict)?;
                return Ok(Mapping {
                    version: self.version,
                    publish_id: self.publish_id,
                    status: Status::Retired,
                    ..*old
                });
            }
            _ => return Err(conflict()),
        };
        let prior = self.map.by_local(local);
        let supersedes = prior.is_some_and(|old| {
            old.status == Status::Proposed
                && old.shared != shared
                && old.basis == Basis::LocalCreation
                && !self.remote.contains_key(&old.shared)
                && !self.terminated.contains(&old.shared)
        });
        if (prior.is_some() && !supersedes) || self.map.by_shared(shared).is_some() {
            return Err(conflict());
        }
        let audio = if basis == Basis::SharedRestore {
            self.remote.get(&shared)
        } else {
            self.evidence.verified.get(&local)
        }
        .ok_or_else(conflict)?;
        Ok(Mapping {
            local,
            shared,
            audio: *audio,
            basis,
            status,
            version: self.version,
            publish_id: self.publish_id,
        })
    }
}

impl Journal<'_> {
    /// # Errors
    /// A detached binding has no usable identity index.
    pub fn identities(&self) -> Result<IdentityMap, Error> {
        self.check()?;
        let replay = self
            .control
            .durability()
            .ok_or_else(conflict)?
            .recover(self.root)?;
        self.authorize(&Recovery::read(self.scope, replay.states())?.ok_or_else(conflict)?)?;
        IdentityMap::read(self.root, self.scope, replay.states())?.ok_or_else(conflict)
    }

    /// The catalog has already checked the complete bidirectional audio index.
    ///
    /// # Errors
    /// Rejects a different binding or inconsistent full-file evidence.
    pub fn preview_identities(
        &self,
        catalog: &Catalog,
        evidence: &Evidence,
    ) -> Result<IdentityPreview, Error> {
        self.check()?;
        let replay = self
            .control
            .durability()
            .ok_or_else(conflict)?
            .recover(self.root)?;
        IdentityPreview::build(self, &replay, catalog, evidence)
    }

    /// Recheck the exact remote condition before opening the write session.
    /// The directory digest covers local edits, mapping history and binding.
    /// Any change requires a new preview. No lock is held for network I/O.
    ///
    /// # Errors
    /// Stale decisions, conflicting references and omitted evidence fail closed.
    pub fn confirm_identities(
        &self,
        store: &dyn VersionStore,
        preview: &IdentityPreview,
        evidence: &Evidence,
        choices: &[Choice],
        mut batch: LibraryBatch,
    ) -> Result<CommitOutcome, Error> {
        self.check()?;
        if preview.map.scope() != self.scope
            || preview.map.root() != self.root
            || batch.library_id != self.scope.local
            || &preview.evidence != evidence
            || choices.is_empty()
            || batch.state.iter().any(|s| {
                crate::domain::object_store::journal::fact_name(&s.payload).as_deref()
                    == Some("identity")
            })
        {
            return Err(conflict());
        }
        let mut restores = BTreeMap::new();
        for envelope in &batch.records {
            if let PortableRecord::Song(song) = envelope.record() {
                restores.insert(
                    song.song_uuid,
                    song.content_hash.parse().map_err(|_| conflict())?,
                );
            }
        }
        let mut map = preview.map.clone();
        for choice in choices {
            let mapping = preview.selected(*choice, &restores)?;
            if restores
                .get(&mapping.local)
                .is_some_and(|digest| *digest != mapping.audio.digest)
            {
                return Err(conflict());
            }
            map.add(mapping)?;
            batch
                .state
                .push(Fact::change(self.scope, Body::Identity { mapping })?);
        }
        if store
            .head(Some(&preview.token))
            .map_err(|e| {
                Error::unavailable_with_source("object store", "identity preview verification", e)
            })?
            .is_some()
        {
            return Err(conflict());
        }
        self.commit_checked(&batch, |replay| {
            self.authorize(&Recovery::read(self.scope, replay.states())?.ok_or_else(conflict)?)?;
            if replay.head() != Some((preview.directory.0, preview.directory.1.as_str())) {
                return Err(conflict());
            }
            Ok(())
        })
        .map(|(outcome, ())| outcome)
    }
}
