//! Typed private facts in the existing local directory journal. All identifiers
//! are scoped to one library; no endpoint or credential is accepted here.
mod artist;
pub use artist::ArtistEdit;
mod capture;
pub(crate) mod deletion;
pub use deletion::Deletion;
mod initial;
pub use initial::{InitialException, InitialItem, InitialScope};
mod playlist;
pub use playlist::PlaylistView;
mod predecessor;
pub use predecessor::Disposition;
mod replay;
use super::writer::{FrozenBatch, Intent, WriterCursor, WriterState};
use super::{Digest, Document, Head, Kind, ObjectKey, PageRange, Record, MAX_PAGE_BYTES};
use crate::domain::library::{
    durability::{DurableStateChange, StateKind, StatePayload},
    LibraryId, PortableRecord, RecordKind,
};
use crate::error::Error;
pub(crate) use capture::{capture, equivalent_request};
pub(crate) use replay::validate_binding;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

const SCHEMA: &str = "echo.object-store.local.v1";

/// The object-store fact name carried by a payload.
///
/// Every object-store fact names itself in `body.fact`; the name decides which
/// typed body the fact carries. Only that name is read: the rest of the
/// document is skipped instead of being parsed into a tree.
pub(crate) fn fact_name(payload: &StatePayload) -> Option<String> {
    #[derive(Deserialize)]
    struct Named {
        body: NamedBody,
    }
    #[derive(Deserialize)]
    struct NamedBody {
        fact: String,
    }
    serde_json::from_str::<Named>(payload.as_str())
        .ok()
        .map(|named| named.body.fact)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub local: LibraryId,
    pub shared: Uuid,
    pub generation: u64,
    pub writer: Uuid,
}

impl Scope {
    #[must_use]
    pub const fn new(local: LibraryId, writer: &WriterState) -> Self {
        Self {
            local,
            shared: writer.library_id(),
            generation: writer.generation(),
            writer: writer.writer_id(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frontier {
    pub observed: u64,
    pub observed_digest: Option<Digest>,
    pub complete: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalKey {
    pub kind: RecordKind,
    pub id: Uuid,
}

impl LocalKey {
    #[must_use]
    pub const fn of(record: &PortableRecord) -> Self {
        let kind = match record {
            PortableRecord::Tombstone(t) => t.deleted_kind,
            _ => record.kind(),
        };
        Self {
            kind,
            id: record.object_uuid(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Applied {
    pub version: u64,
    pub range: PageRange,
}

/// Compact cursor seals its independent working records. A damaged or missing
/// freeze cannot turn into a fresh writer with an apparently empty outbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seal {
    cursor: WriterCursor,
    pending: Digest,
    frozen: Option<Digest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    predecessors: Option<Digest>,
}

fn digest(value: &impl Serialize) -> Result<Digest, Error> {
    Ok(Digest::of(&serde_json::to_vec(value).map_err(encode)?))
}

impl Seal {
    fn new(
        writer: &WriterState,
        predecessors: &BTreeMap<Uuid, Disposition>,
    ) -> Result<Self, Error> {
        let mut pending: Vec<_> = writer.pending().iter().collect();
        pending.sort_unstable_by_key(|op| op.operation_id);
        Ok(Self {
            cursor: writer.cursor(),
            predecessors: (!predecessors.is_empty())
                .then(|| digest(predecessors))
                .transpose()?,
            pending: digest(&pending)?,
            frozen: writer.frozen().map(digest).transpose()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "fact", rename_all = "snake_case", deny_unknown_fields)]
pub enum Body {
    /// Only the current root references and opaque condition, never a page tree.
    Anchor {
        head: Box<Head>,
        token: String,
    },
    /// The shared representation can contain values absent from a portable
    /// record, e.g. explicit clears or counters by writer. Keep one confirmed
    /// value per identity and only update it when that value changes.
    Confirmed {
        key: ObjectKey,
        value: Option<Box<Record>>,
    },
    ArtistEdit {
        key: Digest,
        value: Option<Box<ArtistEdit>>,
    },
    PlaylistView {
        playlist: Uuid,
        value: Option<Box<PlaylistView>>,
    },
    Identity {
        mapping: super::identity::Mapping,
    },
    Binding {
        enabled: bool,
    },
    /// Exclusive first-publication scope and confirmed range changes.
    InitialScope {
        scope: Box<InitialScope>,
    },
    /// The earlier writer stays immutable. A terminal observed by its copy
    /// belongs to the new scope and can outlive replacement of the remote slot.
    Predecessor {
        writer: Uuid,
        disposition: Disposition,
    },
    Writer {
        seal: Box<Seal>,
    },
    Frozen {
        batch: Option<Box<FrozenBatch>>,
    },
    Pending {
        key: ObjectKey,
        work: Option<Box<Intent>>,
    },
    Progress {
        frontier: Frontier,
    },
    Range {
        kind: Kind,
        first: Digest,
        applied: Option<Box<Applied>>,
    },
    /// The after-image is already available in the immutable operation receipt.
    Candidate {
        key: LocalKey,
        operation: Option<Uuid>,
    },
    Deletion {
        key: LocalKey,
        value: Option<Box<Deletion>>,
    },
    Baseline {
        key: LocalKey,
        previous: Option<Box<PortableRecord>>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    schema: String,
    pub scope: Scope,
    pub body: Body,
}

fn encode(e: serde_json::Error) -> Error {
    Error::unavailable_with_source("object store recovery", "invalid private evidence", e)
}
pub(super) fn invalid() -> Error {
    Error::conflict("inconsistent object-store recovery evidence")
}

impl Fact {
    fn id(&self) -> Result<Uuid, Error> {
        let scope = self.scope;
        let key = match &self.body {
            Body::Anchor { .. } => serde_json::to_vec(&("anchor", scope)),
            Body::Confirmed { key, .. } => serde_json::to_vec(&("confirmed", scope, key)),
            Body::ArtistEdit { key, .. } => serde_json::to_vec(&("artist_edit", scope, key)),
            Body::PlaylistView { playlist, .. } => {
                serde_json::to_vec(&("playlist_view", scope, playlist))
            }
            Body::Identity { mapping } => serde_json::to_vec(&(
                "identity",
                scope.local,
                scope.shared,
                scope.generation,
                mapping.local,
            )),
            Body::Binding { .. } => serde_json::to_vec(&("binding", scope.local)),
            Body::InitialScope { .. } => serde_json::to_vec(&("initial_scope", scope)),
            Body::Predecessor { writer, .. } => serde_json::to_vec(&("predecessor", scope, writer)),
            Body::Writer { .. } => serde_json::to_vec(&("writer", scope)),
            Body::Frozen { .. } => serde_json::to_vec(&("frozen", scope)),
            Body::Pending { key, .. } => serde_json::to_vec(&("pending", scope, key)),
            Body::Progress { .. } => serde_json::to_vec(&("progress", scope)),
            Body::Range { kind, first, .. } => serde_json::to_vec(&("range", scope, kind, first)),
            Body::Candidate { key, .. } => serde_json::to_vec(&("candidate", scope, key)),
            Body::Deletion { key, .. } => serde_json::to_vec(&("deletion", scope, key)),
            Body::Baseline { key, .. } => serde_json::to_vec(&("baseline", scope, key)),
        }
        .map_err(encode)?;
        Ok(Uuid::new_v5(&scope.local.as_uuid(), &key))
    }

    /// # Errors
    /// Rejects malformed or cross-library working evidence.
    pub fn change(scope: Scope, body: Body) -> Result<DurableStateChange, Error> {
        let fact = Self {
            schema: SCHEMA.into(),
            scope,
            body,
        };
        fact.validate()?;
        Ok(DurableStateChange::new(
            StateKind::ObjectStore,
            fact.id()?,
            serde_json::to_value(fact).map_err(encode)?,
        ))
    }

    /// # Errors
    /// Requires exact typed storage identity, payload schema and scope.
    pub fn decode(change: &DurableStateChange) -> Result<Self, Error> {
        let fact: Self = change.payload.decode().map_err(encode)?;
        if change.key.is_some() || change.kind != StateKind::ObjectStore || fact.id()? != change.id
        {
            return Err(invalid());
        }
        fact.validate()?;
        Ok(fact)
    }

    fn validate(&self) -> Result<(), Error> {
        let s = self.scope;
        if self.schema != SCHEMA
            || s.local.as_uuid().is_nil()
            || s.shared.is_nil()
            || s.writer.is_nil()
            || s.generation == 0
        {
            return Err(invalid());
        }
        let ok = match &self.body {
            Body::Anchor { head, token } => {
                (head.library_id, head.generation) == (s.shared, s.generation)
                    && head.validate().is_ok()
                    && !token.is_empty()
                    && token.len() <= 256
            }
            Body::Confirmed { key, value } => value
                .as_ref()
                .is_none_or(|v| v.validate().is_ok() && ObjectKey::of(v) == *key),
            Body::ArtistEdit { key, value } => {
                value.as_ref().is_none_or(|edit| edit.valid(s, *key))
            }
            Body::PlaylistView { playlist, value } => {
                !playlist.is_nil() && value.as_ref().is_none_or(|v| v.valid(*playlist))
            }
            Body::Identity { mapping } => mapping.valid(),
            Body::Binding { .. } => true,
            Body::InitialScope { scope } => scope.valid(),
            Body::Predecessor {
                writer,
                disposition,
            } => {
                !writer.is_nil()
                    && *writer != s.writer
                    && disposition.terminal.is_none_or(|r| {
                        r.writer_id == *writer && r.batch_id > 0 && r.result_version > r.batch_id
                    })
            }
            Body::Writer { seal } => {
                seal.cursor.library_id == s.shared
                    && seal.cursor.generation == s.generation
                    && seal.cursor.writer_id == s.writer
            }
            Body::Frozen { batch } => batch
                .as_ref()
                .is_none_or(|b| b.base.library_id == s.shared && b.base.generation == s.generation),
            Body::Pending { key, work } => work.as_ref().is_none_or(|op| {
                op.key() == *key && !op.operation_id.is_nil() && op.local.validate().is_ok()
            }),
            Body::Progress { frontier: f } => {
                f.observed_digest.is_some() == (f.observed > 0)
                    && f.complete.is_none_or(|v| v > 0 && v <= f.observed)
            }
            Body::Range { first, applied, .. } => applied.as_ref().is_none_or(|a| {
                a.version > 0
                    && a.range.first == *first
                    && *first <= a.range.last
                    && first.slot() == a.range.last.slot()
                    && a.range.page.validate(MAX_PAGE_BYTES).is_ok()
            }),
            Body::Candidate { key, operation } => {
                !key.id.is_nil() && operation.is_none_or(|id| !id.is_nil())
            }
            Body::Deletion { key, value } => value.as_ref().is_none_or(|d| d.valid(*key)),
            Body::Baseline { key, previous } => {
                !key.id.is_nil() && previous.as_ref().is_none_or(|r| LocalKey::of(r) == *key)
            }
        };
        if ok {
            Ok(())
        } else {
            Err(invalid())
        }
    }
}

/// Current private working set. The directory's immutable commit receipts
/// still retain prior dispositions after working copies are released.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovery {
    pub scope: Scope,
    pub writer: WriterState,
    pub(crate) predecessors: BTreeMap<Uuid, Disposition>,
    pub frontier: Frontier,
    pub ranges: BTreeMap<(Kind, Digest), Applied>,
    pub candidates: BTreeMap<LocalKey, Uuid>,
    pub artist_edits: BTreeMap<Digest, ArtistEdit>,
    pub playlists: BTreeMap<Uuid, PlaylistView>,
    pub deletions: BTreeMap<LocalKey, Deletion>,
    pub baselines: BTreeMap<LocalKey, PortableRecord>,
    pub initial: Option<InitialScope>,
}

impl Recovery {
    #[must_use]
    pub fn new(local: LibraryId, writer: WriterState) -> Self {
        Self {
            scope: Scope::new(local, &writer),
            writer,
            predecessors: BTreeMap::new(),
            frontier: Frontier::default(),
            ranges: BTreeMap::new(),
            candidates: BTreeMap::new(),
            artist_edits: BTreeMap::new(),
            playlists: BTreeMap::new(),
            deletions: BTreeMap::new(),
            baselines: BTreeMap::new(),
            initial: None,
        }
    }

    /// Whether the private working set still requires the full incremental
    /// round: any local outbox/candidate/edit/deletion, a waiting playlist
    /// definition, or retained predecessor evidence.
    #[must_use]
    pub fn has_pending_work(&self) -> bool {
        !self.writer.pending().is_empty()
            || self.writer.frozen().is_some()
            || !self.candidates.is_empty()
            || !self.artist_edits.is_empty()
            || !self.deletions.is_empty()
            || self.playlists.values().any(|view| view.waiting.is_some())
            || !self.predecessors.is_empty()
    }

    /// Move a converted candidate into the writer without losing a newer edit.
    /// A single directory operation may cover more than one converted record.
    ///
    /// # Errors
    /// Refuses a stale source receipt or invalid writer intent.
    pub fn admit(&mut self, key: LocalKey, source: Uuid, intent: Intent) -> Result<(), Error> {
        if self.candidates.get(&key) != Some(&source) {
            return Err(invalid());
        }
        self.writer.queue(intent).map_err(|_| invalid())?;
        self.candidates.remove(&key);
        self.baselines.remove(&key);
        Ok(())
    }

    fn follows(&self, previous: &Self) -> bool {
        let (before, after) = (previous.writer.cursor(), self.writer.cursor());
        if before.verifier != after.verifier
            || before.observed_version > after.observed_version
            || (before.observed_version == after.observed_version
                && before.observed_digest != after.observed_digest)
        {
            return false;
        }
        match (previous.writer.frozen(), self.writer.frozen()) {
            (Some(frozen), None) => after.last.is_some_and(|receipt| {
                receipt.batch_id == frozen.batch_id && receipt.intent_hash == frozen.intent_hash
            }),
            (Some(a), Some(b)) => {
                before.last == after.last
                    && a.batch_id == b.batch_id
                    && a.operations == b.operations
            }
            (None, _) => before.last == after.last,
        }
    }

    fn validate_transition(&self, previous: Option<&Self>) -> Result<(), Error> {
        self.writer.validate().map_err(|_| invalid())?;
        if Scope::new(self.scope.local, &self.writer) != self.scope
            || self
                .ranges
                .values()
                .any(|a| a.version > self.frontier.observed)
            || self
                .baselines
                .keys()
                .any(|k| !self.candidates.contains_key(k))
            || (self.frontier.complete > previous.and_then(|p| p.frontier.complete)
                && (self.frontier.complete != Some(self.frontier.observed)
                    || self.playlists.values().any(|v| v.waiting.is_some())
                    || !self.deletions.is_empty()
                    || !self.candidates.is_empty()
                    || !self.artist_edits.is_empty()
                    || !self.writer.pending().is_empty()))
            || previous.is_some_and(|p| {
                p.scope != self.scope
                    || !self.follows(p)
                    || p.frontier.observed > self.frontier.observed
                    || p.frontier.complete > self.frontier.complete
                    || (p.frontier.observed == self.frontier.observed
                        && p.frontier.observed_digest != self.frontier.observed_digest)
                    || match (&p.initial, &self.initial) {
                        (Some(before), Some(after)) => before.validate_successor(after).is_err(),
                        (Some(_), None) => true,
                        _ => false,
                    }
            })
        {
            return Err(invalid());
        }
        Ok(())
    }

    /// Emit only changed private facts. Empty slots replace stale snapshots in
    /// the journal's next checkpoint. Historical operation IDs remain valid.
    ///
    /// # Errors
    /// Refuses replacing another binding or rolling back a persisted watermark.
    pub fn changes(&self, previous: Option<&Self>) -> Result<Vec<DurableStateChange>, Error> {
        self.validate_transition(previous)?;
        let mut out = vec![];
        let mut add = |body| -> Result<(), Error> {
            out.push(Fact::change(self.scope, body)?);
            Ok(())
        };
        if previous.is_none() {
            add(Body::Binding { enabled: true })?;
        }
        self.predecessor_changes(previous, &mut add)?;
        let seal = Seal::new(&self.writer, &self.predecessors)?;
        if previous
            .map(|p| Seal::new(&p.writer, &p.predecessors))
            .transpose()?
            .as_ref()
            != Some(&seal)
        {
            add(Body::Writer {
                seal: Box::new(seal),
            })?;
        }
        if previous.and_then(|p| p.writer.frozen()) != self.writer.frozen() {
            add(Body::Frozen {
                batch: self.writer.frozen().cloned().map(Box::new),
            })?;
        }
        if previous.is_none_or(|p| p.frontier != self.frontier) {
            add(Body::Progress {
                frontier: self.frontier,
            })?;
        }
        if let Some(initial) = &self.initial {
            if previous.and_then(|p| p.initial.as_ref()) != Some(initial) {
                add(Body::InitialScope {
                    scope: Box::new(initial.clone()),
                })?;
            }
        }
        let pending = |w: &WriterState| {
            w.pending()
                .iter()
                .map(|op| (op.key(), op.clone()))
                .collect::<BTreeMap<_, _>>()
        };
        let before = previous.map(|p| pending(&p.writer));
        for (key, work) in diff(before.as_ref(), &pending(&self.writer)) {
            add(Body::Pending {
                key,
                work: work.map(Box::new),
            })?;
        }
        for ((kind, first), applied) in diff(previous.map(|p| &p.ranges), &self.ranges) {
            add(Body::Range {
                kind,
                first,
                applied: applied.map(Box::new),
            })?;
        }
        for (key, operation) in diff(previous.map(|p| &p.candidates), &self.candidates) {
            add(Body::Candidate { key, operation })?;
        }
        for (key, value) in diff(previous.map(|p| &p.artist_edits), &self.artist_edits) {
            add(Body::ArtistEdit {
                key,
                value: value.map(Box::new),
            })?;
        }
        for (playlist, value) in diff(previous.map(|p| &p.playlists), &self.playlists) {
            add(Body::PlaylistView {
                playlist,
                value: value.map(Box::new),
            })?;
        }
        for (key, value) in diff(previous.map(|p| &p.deletions), &self.deletions) {
            add(Body::Deletion {
                key,
                value: value.map(Box::new),
            })?;
        }
        for (key, previous) in diff(previous.map(|p| &p.baselines), &self.baselines) {
            add(Body::Baseline {
                key,
                previous: previous.map(Box::new),
            })?;
        }
        Ok(out)
    }
}
fn update<K: Ord, V>(map: &mut BTreeMap<K, V>, key: K, value: Option<V>) {
    if let Some(v) = value {
        map.insert(key, v);
    } else {
        map.remove(&key);
    }
}
fn diff<K: Copy + Ord, V: Clone + Eq>(
    before: Option<&BTreeMap<K, V>>,
    after: &BTreeMap<K, V>,
) -> Vec<(K, Option<V>)> {
    let mut changes = Vec::new();
    for (&key, value) in after {
        if before.and_then(|m| m.get(&key)) != Some(value) {
            changes.push((key, Some(value.clone())));
        }
    }
    if let Some(old) = before {
        changes.extend(
            old.keys()
                .filter(|k| !after.contains_key(*k))
                .map(|&key| (key, None)),
        );
    }
    changes
}
