//! Library-local durable transaction protocol. These values never contain paths
//! outside the library, credentials, database handles, or transport clients.

mod adoption;
mod artist_cover;
mod change_set;
mod confirmed;
mod fold;
mod frozen;
mod payload;
pub mod projection;
mod publication;
mod receipt;
pub(crate) mod removal;
mod session;
mod state;
#[cfg(test)]
mod tests;
pub use adoption::{
    adoption, adoption_key, AdoptionEvidence, AdoptionEvidenceKind, AdoptionState,
    HistoricalIntent, IntentVerdict, Reconciliation, VerifiedLedgerCommit,
};
pub use artist_cover::ArtistCoverState;
pub use fold::{fold_replay_records, fold_replay_states, prefer_incoming_record};
pub use frozen::{FrozenMutation, MutationDisposition, MutationOperation, MutationStatus};
pub use payload::StatePayload;
pub use projection::{
    LibraryProjectionStatus, LibraryRecoveryRecords, ProjectionTarget, ProjectionUnresolvedReason,
    UnresolvedProjectionRecord,
};
use removal::durable_state_storage_key;
pub(crate) use removal::{record_materialized_relative, state_materialized_relative};
pub use removal::{RecordRemoval, StateRemoval};
pub use session::{RecoverySessionRole, SyncRecoveryContext};
pub use state::{StateKey, StateNamespace, StateTarget};

use super::{
    LibraryId, PlaylistRecord, PortableRecord, PortableRecordEnvelope, PortableSerialize,
    RecordKind,
};
use crate::error::Error;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;

pub type LibraryOperationId = uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeOrigin {
    LocalEdit,
    Import,
    Scan,
    Remote,
    HostConfirmation,
    Migration,
    Recovery,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateKind {
    Confirmed,
    Pending,
    PendingDisposition,
    Receipt,
    Alias,
    Tombstone,
    ResourceLocation,
    Cursor,
    SyncLedger,
    DeleteIntent,
    Conflict,
    PlaybackEvent,
    Adoption,
    Claim,
    ArtistCover,
    ObjectStore,
}

impl StateKind {
    #[must_use]
    pub const fn directory(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Pending => "pending",
            Self::PendingDisposition => "pending-dispositions",
            Self::Receipt => "receipts",
            Self::Alias => "aliases",
            Self::Tombstone => "tombstones",
            Self::ResourceLocation => "resource-locations",
            Self::Cursor => "cursors",
            Self::SyncLedger => "sync-ledger",
            Self::DeleteIntent => "delete-intents",
            Self::Conflict => "conflicts",
            Self::PlaybackEvent => "playback-events",
            Self::Adoption => "adoptions",
            Self::Claim => "claims",
            Self::ArtistCover => "artist-covers",
            Self::ObjectStore => "object-store",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DurableStateChange {
    pub kind: StateKind,
    pub id: uuid::Uuid,
    /// The canonical JSON text of the fact. Keeping the text instead of a
    /// parsed tree is what lets a whole-library replay stay small; the parsed
    /// form is rebuilt on demand by the rules that need a field.
    pub payload: StatePayload,
    /// Absence denotes the original unscoped evidence format. Omission on
    /// serialization is essential: old committed canonical digests stay valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<StateKey>,
}
impl DurableStateChange {
    #[must_use]
    pub fn new<P: Into<StatePayload>>(kind: StateKind, id: uuid::Uuid, payload: P) -> Self {
        Self {
            kind,
            id,
            payload: payload.into(),
            key: None,
        }
    }
    /// Construct a new scoped fact without changing its protocol event identity.
    ///
    /// # Errors
    /// Rejects invalid keys, non-object payloads, and mismatched typed bodies.
    pub fn scoped<P: Into<StatePayload>>(key: StateKey, payload: P) -> Result<Self, Error> {
        let id = key.storage_id()?;
        let state_key = serde_json::to_value(&key).map_err(state::encode)?;
        let payload = payload.into().mutate(|payload| {
            payload
                .as_object_mut()
                .ok_or_else(|| Error::conflict("scoped state payload is not an object"))?
                .insert("state_key".to_owned(), state_key);
            Ok(())
        })?;
        let result = Self {
            kind: key.target.kind(),
            id,
            payload,
            key: Some(key),
        };
        result.validate()?;
        Ok(result)
    }
    /// # Errors
    /// Rejects mismatched storage identity, payload key, or frozen event body.
    pub fn validate(&self) -> Result<(), Error> {
        if self.id.is_nil() {
            return Err(Error::conflict("nil durable state identity"));
        }
        if self.kind == StateKind::ObjectStore {
            return crate::domain::object_store::journal::Fact::decode(self).map(|_| ());
        }
        if self.kind == StateKind::ArtistCover {
            return ArtistCoverState::from_change(self).map(|_| ());
        }
        let Some(key) = &self.key else {
            return Ok(());
        };
        if self.id != key.storage_id()? || self.kind != key.target.kind() {
            return Err(Error::conflict("durable state key/id/payload mismatch"));
        }
        let expected_key = serde_json::to_value(key).map_err(state::encode)?;
        match key.target {
            // The typed bodies are read straight out of the stored bytes: a
            // parsed tree of the whole payload is never built for them.
            StateTarget::Mutation { .. } => {
                self.require_state_key(&expected_key)?;
                let frozen = self
                    .payload
                    .decode_field::<FrozenMutation>("frozen")
                    .map_err(state::encode)?
                    .ok_or_else(|| Error::conflict("missing frozen mutation body"))?;
                frozen.validate(key)?;
            }
            StateTarget::MutationDisposition { .. } => {
                self.require_state_key(&expected_key)?;
                let disposition = self
                    .payload
                    .decode_field::<MutationDisposition>("disposition")
                    .map_err(state::encode)?
                    .ok_or_else(|| Error::conflict("missing mutation disposition"))?;
                disposition.validate(key)?;
            }
            _ => {
                // One parse serves every rule below: the payload is read as
                // often as the rules need it, not once per rule.
                let payload = self.payload.try_value()?;
                if payload.get("state_key") != Some(&expected_key) {
                    return Err(Error::conflict("durable state key/id/payload mismatch"));
                }
                state::validate_payload(key, &payload)?;
            }
        }
        Ok(())
    }
    /// The scoped payload must carry the very key it is filed under.
    fn require_state_key(&self, expected: &serde_json::Value) -> Result<(), Error> {
        // A payload that is not a JSON object carries no key at all, so it is
        // the same mismatch as a missing or a different key.
        let found = self
            .payload
            .decode_field::<serde_json::Value>("state_key")
            .map_err(|_| Error::conflict("durable state key/id/payload mismatch"))?;
        if found.as_ref() != Some(expected) {
            return Err(Error::conflict("durable state key/id/payload mismatch"));
        }
        Ok(())
    }
    /// # Errors
    /// Reports canonical key serialization failure. Legacy keys are unchanged.
    pub fn storage_key(&self) -> Result<String, Error> {
        durable_state_storage_key(self.kind, self.id, self.key.as_ref())
    }
}

/// Local idempotence evidence for a qualified playback event. Event identity
/// belongs to `DurableStateChange::id`, never to a shared `PlayStatsRecord`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaybackEvent {
    pub song_uuid: uuid::Uuid,
    /// Unix milliseconds, matching the local recorded-play-session projection.
    pub recorded_at: u64,
}

/// A resource already published inside the library. The adapter verifies bytes
/// before accepting the commit. Missing remote resources are not declared ready.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DurableResource {
    pub relative_path: String,
    pub content_hash: String,
    pub byte_length: u64,
}

/// Preconditions use canonical document hashes, not SQLite row versions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedRecord {
    pub kind: super::RecordKind,
    pub object_uuid: uuid::Uuid,
    pub content_hash: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryBatch {
    pub operation_id: LibraryOperationId,
    /// The local directory identity from `LibraryManifest`, independent of any
    /// authority-owned sync library identity retained in records or state.
    pub library_id: LibraryId,
    pub origin: ChangeOrigin,
    pub records: Vec<PortableRecordEnvelope>,
    #[serde(default)]
    pub state: Vec<DurableStateChange>,
    #[serde(default)]
    pub resources: Vec<DurableResource>,
    #[serde(default)]
    pub expected: Vec<ExpectedRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub record_removals: Vec<RecordRemoval>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state_removals: Vec<StateRemoval>,
}
impl LibraryBatch {
    #[must_use]
    pub const fn new(
        operation_id: uuid::Uuid,
        library_id: LibraryId,
        origin: ChangeOrigin,
        records: Vec<PortableRecordEnvelope>,
    ) -> Self {
        Self {
            operation_id,
            library_id,
            origin,
            records,
            state: Vec::new(),
            resources: Vec::new(),
            expected: Vec::new(),
            record_removals: Vec::new(),
            state_removals: Vec::new(),
        }
    }
    /// Validate typed targets, identities, preconditions and resource paths.
    ///
    /// # Errors
    /// Rejects invalid or duplicate identities, unsafe resources and malformed
    /// portable envelopes. Directory ownership is checked by the adapter.
    pub fn validate(&self) -> Result<(), Error> {
        if self.operation_id.is_nil() {
            return Err(Error::conflict("durable operation identity is nil"));
        }
        Self::validate_contents(self.library_id, &self.records, &self.state, &self.resources)?;
        removal::validate_batch_removals(self)?;
        let mut expected = BTreeSet::new();
        for item in &self.expected {
            if item.kind == super::RecordKind::Tombstone
                || item.object_uuid.is_nil()
                || !expected.insert((item.kind.dir_name(), item.object_uuid))
                || item
                    .content_hash
                    .as_ref()
                    .is_some_and(|hash| !valid_digest(hash))
            {
                return Err(Error::conflict("invalid or ambiguous typed precondition"));
            }
        }
        Ok(())
    }

    // A coverage image has the same target and ownership rules as a batch,
    // but no operation identity or preconditions. Validate both in place.
    #[allow(clippy::too_many_lines)]
    fn validate_contents(
        owner: LibraryId,
        records: &[PortableRecordEnvelope],
        changes: &[DurableStateChange],
        resources: &[DurableResource],
    ) -> Result<(), Error> {
        if owner.as_uuid().is_nil() {
            return Err(Error::conflict("durable operation identity is nil"));
        }
        // Sync metadata describes an authority-owned identity, not this local
        // directory owner. Preserving it does not authorize a live sync session.
        let mut targets = BTreeSet::new();
        for envelope in records {
            envelope.validate()?;
            if envelope.record().object_uuid().is_nil() {
                return Err(Error::conflict("durable record identity is nil"));
            }
            match envelope.record() {
                super::PortableRecord::Song(song) => {
                    super::LibraryRelativePath::validate(song.media_path.as_str())?;
                }
                super::PortableRecord::PlaylistItem(item)
                    if item.song_uuid.is_nil() || item.playlist_uuid.is_nil() =>
                {
                    return Err(Error::conflict("durable member has no parent identity"));
                }
                super::PortableRecord::Playlist(playlist) => {
                    if let Some(asset) = &playlist.cover_asset {
                        asset.validate()?;
                    }
                }
                _ => {}
            }
            let key = envelope.record().object_key()?;
            if !targets.insert(serde_json::to_string(&key).map_err(|e| {
                Error::unavailable_with_source("durable target", "cannot encode target", e)
            })?) {
                return Err(Error::conflict("duplicate typed durable record target"));
            }
        }
        // Historical state may name several bindings. Its specialized recovery
        // use case validates trust; JSON field names cannot establish ownership.
        let mut states = BTreeSet::new();
        for state in changes {
            if state.kind == StateKind::ObjectStore {
                let fact = crate::domain::object_store::journal::Fact::decode(state)?;
                if fact.scope.local != owner {
                    return Err(Error::conflict(
                        "object store state belongs to another directory",
                    ));
                }
            } else {
                state.validate()?;
            }
            if state.key.as_ref().is_some_and(|key| {
                matches!(key.namespace,
                StateNamespace::LocalUnbound { library_id, .. }
                | StateNamespace::Library { library_id } if library_id != owner)
            }) {
                return Err(Error::conflict(
                    "unbound state belongs to another local library",
                ));
            }
            if !states.insert(state.storage_key()?) {
                return Err(Error::conflict("duplicate durable state target"));
            }
        }
        let mut paths = BTreeSet::new();
        for resource in resources {
            let path = crate::domain::ids::RelativeMediaPath::new(&resource.relative_path)?;
            if path
                .normalized()
                .split('/')
                .next()
                .is_some_and(|p| p.eq_ignore_ascii_case("echo"))
                && !path.normalized().starts_with("echo/media/")
                && !path.normalized().starts_with("echo/assets/")
            {
                return Err(Error::conflict(
                    "resource is not media or an immutable asset",
                ));
            }
            if path.normalized() != resource.relative_path
                || !paths.insert(path.identity_key().to_owned())
                || resource.relative_path.len() > 4096
                || !valid_digest(&resource.content_hash)
                || (path.normalized().starts_with("echo/assets/")
                    && path.normalized() != format!("echo/assets/{}", resource.content_hash))
            {
                return Err(Error::conflict("resource requires a BLAKE3 digest"));
            }
        }
        for state in changes.iter().filter(|state| {
            matches!(
                state.key.as_ref().map(|key| &key.target),
                Some(StateTarget::ResourceLocation { .. })
            )
        }) {
            publication::validate_resources(&state.payload, resources)?;
        }
        for state in changes
            .iter()
            .filter(|state| state.kind == StateKind::ArtistCover)
        {
            let artwork = ArtistCoverState::from_change(state)?;
            if artwork.library_id != owner {
                return Err(Error::conflict("artist artwork belongs to another library"));
            }
            if let Some(asset) = artwork.asset {
                if !resources.iter().any(|resource| {
                    resource.relative_path == format!("echo/assets/{}", asset.content_hash)
                        && resource.content_hash == asset.content_hash
                        && resource.byte_length == asset.byte_len
                }) {
                    return Err(Error::conflict("artist artwork original is undeclared"));
                }
            }
        }
        Ok(())
    }
    /// Hash the canonical batch payload.
    ///
    /// # Errors
    /// Reports a payload serialization failure.
    pub fn digest(&self) -> Result<String, Error> {
        self.content_hash()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryCommit {
    pub batch: LibraryBatch,
    pub library_commit_seq: u64,
    pub predecessor_digest: Option<String>,
    pub digest: String,
}
impl LibraryCommit {
    /// Bind an immutable payload to its local sequence and predecessor.
    ///
    /// # Errors
    /// Reports a payload serialization failure.
    pub fn calculate_digest(
        batch: &LibraryBatch,
        seq: u64,
        predecessor: Option<&str>,
    ) -> Result<String, Error> {
        (batch, seq, predecessor).content_hash()
    }
    /// Verify the batch and its sequence-bound digest.
    ///
    /// # Errors
    /// Rejects invalid batches, zero sequences or a mismatched digest.
    pub fn validate(&self) -> Result<(), Error> {
        self.batch.validate()?;
        if self.library_commit_seq == 0
            || self
                .predecessor_digest
                .as_deref()
                .map_or(self.library_commit_seq != 1, |hash| {
                    self.library_commit_seq == 1 || !valid_digest(hash)
                })
            || Self::calculate_digest(
                &self.batch,
                self.library_commit_seq,
                self.predecessor_digest.as_deref(),
            )? != self.digest
        {
            return Err(Error::conflict("durable transaction digest mismatch"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitStatus {
    NotSaved,
    SavedPendingRecovery,
    SavedPendingProjection,
    Complete,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommitOutcome {
    pub operation_id: uuid::Uuid,
    pub library_commit_seq: u64,
    pub status: CommitStatus,
    pub reason: Option<String>,
}

/// A complete coverage image, never an invented historical operation. Its head
/// is the digest of the last real commit included in this image.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryCheckpoint {
    pub library_id: LibraryId,
    pub library_commit_seq: u64,
    pub head_digest: String,
    pub records: Vec<PortableRecordEnvelope>,
    pub state: Vec<DurableStateChange>,
    pub resources: Vec<DurableResource>,
}

impl LibraryCheckpoint {
    pub(crate) fn validate_contents(&self) -> Result<(), Error> {
        LibraryBatch::validate_contents(
            self.library_id,
            &self.records,
            &self.state,
            &self.resources,
        )
    }
}

/// A verified coverage image followed by an ordered suffix of real commits.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LibraryReplay {
    /// Readers and the journal cache share this immutable baseline. Compaction
    /// installs a new image while existing readers finish on the previous one.
    pub checkpoint: Option<Arc<LibraryCheckpoint>>,
    pub commits: Vec<LibraryCommit>,
}
impl LibraryReplay {
    /// Verify that a typed frozen body never changes across local commits.
    /// Dispositions have their own keys and may advance independently.
    ///
    /// # Errors
    /// Rejects a different body under the same complete frozen event key.
    pub fn validate_state_history(&self) -> Result<(), Error> {
        self.validate_state_extension(&[])
    }
    /// # Errors
    /// Rejects rewriting any previously frozen, scoped event body.
    pub fn validate_state_extension(&self, extension: &[DurableStateChange]) -> Result<(), Error> {
        let mut frozen = std::collections::BTreeMap::new();
        for state in self.states().chain(extension) {
            if state
                .key
                .as_ref()
                .is_some_and(|key| matches!(key.target, StateTarget::Mutation { .. }))
            {
                let key = state.storage_key()?;
                if frozen
                    .insert(key, state)
                    .is_some_and(|previous| previous != state)
                {
                    return Err(Error::conflict("immutable frozen mutation body changed"));
                }
            }
        }
        Ok(())
    }
    pub fn states(&self) -> impl Iterator<Item = &DurableStateChange> {
        self.checkpoint
            .iter()
            .flat_map(|c| &c.state)
            .chain(self.commits.iter().flat_map(|c| &c.batch.state))
    }
    /// The live playlist after-image under a unique-name key, applying this
    /// coverage image in order and dropping tombstoned identities.
    ///
    /// A creation saved in the directory must stay findable by name while the
    /// projection has not caught up, so a retry completes the saved playlist
    /// instead of minting a second identity under the same unique name.
    #[must_use]
    pub fn playlist_by_name(&self, name_key: &str) -> Option<PlaylistRecord> {
        let mut live = std::collections::BTreeMap::new();
        for envelope in self
            .checkpoint
            .iter()
            .flat_map(|image| &image.records)
            .chain(self.commits.iter().flat_map(|commit| &commit.batch.records))
        {
            match envelope.record() {
                PortableRecord::Playlist(record) => {
                    live.insert(record.playlist_uuid, record.clone());
                }
                PortableRecord::Tombstone(tombstone)
                    if tombstone.deleted_kind == RecordKind::Playlist =>
                {
                    live.remove(&tombstone.object_uuid);
                }
                _ => {}
            }
        }
        live.into_values()
            .find(|record| crate::domain::text::playlist_name_key(&record.display_name) == name_key)
    }
    #[must_use]
    pub fn head(&self) -> Option<(u64, &str)> {
        self.commits
            .last()
            .map(|c| (c.library_commit_seq, c.digest.as_str()))
            .or_else(|| {
                self.checkpoint
                    .as_ref()
                    .map(|c| (c.library_commit_seq, c.head_digest.as_str()))
            })
    }
}

pub(crate) fn valid_digest(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
