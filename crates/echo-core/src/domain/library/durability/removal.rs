//! Durable removal declarations for materialized records and scoped state.
//!
//! A removal names a typed identity and the exact bytes expected on disk and
//! in the materialization index. Arbitrary paths are never part of the
//! protocol: every target derives its path from the same pure rules used to
//! materialize it.

use super::{valid_digest, DurableStateChange, LibraryBatch, StateKey, StateKind, StateNamespace};
use crate::domain::library::portable::object_key_for;
use crate::domain::library::{LibraryId, PortableRecord, PortableRecordEnvelope, RecordKind};
use crate::domain::sync::ObjectKey;
use crate::error::Error;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

/// A record materialized file declared removable by a durable batch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordRemoval {
    /// The record's own kind (tombstones remove `RecordKind::Tombstone`).
    pub kind: RecordKind,
    /// Same identity as `PortableRecord::object_uuid`.
    pub object_uuid: Uuid,
    /// Required for tombstones and forbidden for live records.
    pub deleted_kind: Option<RecordKind>,
    /// BLAKE3 digest of the exact materialized file bytes.
    pub expected_digest: String,
}

impl RecordRemoval {
    /// Validate identity, kind pairing and digest syntax.
    ///
    /// # Errors
    /// Rejects nil identities, malformed digests and invalid tombstone kinds.
    pub fn validate(&self) -> Result<(), Error> {
        if self.object_uuid.is_nil() {
            return Err(Error::conflict("nil durable record removal identity"));
        }
        if !valid_digest(&self.expected_digest) {
            return Err(Error::conflict("invalid durable record removal digest"));
        }
        match (self.kind, self.deleted_kind) {
            (RecordKind::Tombstone, Some(deleted)) if deleted != RecordKind::Tombstone => {}
            (RecordKind::Tombstone, _) => {
                return Err(Error::conflict(
                    "tombstone removal requires a typed live deleted kind",
                ));
            }
            (_, None) => {}
            (_, Some(_)) => {
                return Err(Error::conflict(
                    "live record removal must not declare a deleted kind",
                ));
            }
        }
        Ok(())
    }

    /// The shared object identity used by the coverage fold and projections.
    ///
    /// # Errors
    /// Rejects tombstones without a live deleted kind.
    pub fn object_key(&self) -> Result<ObjectKey, Error> {
        object_key_for(self.kind, self.object_uuid, self.deleted_kind)
    }

    /// The exact library-relative materialization path this removal targets.
    ///
    /// # Errors
    /// Rejects invalid removal declarations.
    pub fn relative_path(&self) -> Result<String, Error> {
        self.validate()?;
        Ok(record_materialized_relative(
            self.kind,
            self.object_uuid,
            self.deleted_kind,
        ))
    }
}

/// A scoped state file declared removable by a durable batch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateRemoval {
    /// Only pending facts and their dispositions may be removed.
    pub kind: StateKind,
    /// Same identity as `DurableStateChange::id`.
    pub id: Uuid,
    /// The exact scoped key, when present on the materialized state.
    pub key: Option<StateKey>,
    /// BLAKE3 digest of the exact materialized file bytes.
    pub expected_digest: String,
}

impl StateRemoval {
    /// Validate whitelist, identity, scoped key consistency and digest syntax.
    ///
    /// # Errors
    /// Rejects unsupported state kinds, nil identities and mismatched keys.
    pub fn validate(&self) -> Result<(), Error> {
        if !matches!(
            self.kind,
            StateKind::Pending | StateKind::PendingDisposition
        ) {
            return Err(Error::conflict(
                "state removals are limited to pending facts and dispositions",
            ));
        }
        if self.id.is_nil() {
            return Err(Error::conflict("nil durable state removal identity"));
        }
        if !valid_digest(&self.expected_digest) {
            return Err(Error::conflict("invalid durable state removal digest"));
        }
        if let Some(key) = &self.key {
            key.validate()?;
            if key.target.kind() != self.kind || self.id != key.storage_id()? {
                return Err(Error::conflict(
                    "durable state removal key/id/payload mismatch",
                ));
            }
        }
        Ok(())
    }

    /// The canonical storage key of the removed state fact.
    ///
    /// # Errors
    /// Rejects invalid keys or serialization failures.
    pub fn storage_key(&self) -> Result<String, Error> {
        self.validate()?;
        durable_state_storage_key(self.kind, self.id, self.key.as_ref())
    }

    /// The exact library-relative materialization path this removal targets.
    ///
    /// # Errors
    /// Rejects invalid removal declarations.
    pub fn relative_path(&self) -> Result<String, Error> {
        self.validate()?;
        Ok(state_materialized_relative(self.kind, self.id))
    }
}

/// Pure path rule shared by domain validation, materialization and tooling.
#[must_use]
pub fn record_materialized_relative(
    kind: RecordKind,
    object_uuid: Uuid,
    deleted_kind: Option<RecordKind>,
) -> String {
    let id = object_uuid.to_string();
    let typed = deleted_kind.map_or_else(String::new, |kind| format!("{}/", kind.dir_name()));
    format!(
        "echo/records/{}/{typed}{}/{id}.json",
        kind.dir_name(),
        &id[..2]
    )
}

/// Pure path rule for scoped durable state materialization.
#[must_use]
pub fn state_materialized_relative(kind: StateKind, id: Uuid) -> String {
    format!("echo/state/{}/{id}.json", kind.directory())
}

/// Canonical storage key shared by upserts, copies and removal declarations.
///
/// # Errors
/// Reports canonical key serialization failures. Legacy keys are unchanged.
pub(super) fn durable_state_storage_key(
    kind: StateKind,
    id: Uuid,
    key: Option<&StateKey>,
) -> Result<String, Error> {
    key.map_or_else(
        || {
            serde_json::to_string(&(kind, id)).map_err(|error| {
                Error::unavailable_with_source("durable state", "cannot encode key", error)
            })
        },
        StateKey::canonical,
    )
}

/// The materialization path of one validated record envelope.
///
/// # Errors
/// Rejects records whose typed identity cannot derive a path.
pub(super) fn portable_envelope_materialized_relative(
    envelope: &PortableRecordEnvelope,
) -> Result<String, Error> {
    let record = envelope.record();
    record.object_key()?;
    let deleted_kind = match record {
        PortableRecord::Tombstone(tombstone) => Some(tombstone.deleted_kind),
        _ => None,
    };
    Ok(record_materialized_relative(
        record.kind(),
        record.object_uuid(),
        deleted_kind,
    ))
}

/// Validate all removal declarations and reject any path collision.
///
/// # Errors
/// Rejects invalid removals, cross-library scoped state and duplicate or
/// overlapping materialization paths.
pub(super) fn validate_removals(
    owner: LibraryId,
    records: &[PortableRecordEnvelope],
    state: &[DurableStateChange],
    record_removals: &[RecordRemoval],
    state_removals: &[StateRemoval],
) -> Result<(), Error> {
    let mut paths = BTreeSet::new();
    for record in records {
        paths.insert(portable_envelope_materialized_relative(record)?);
    }
    for change in state {
        paths.insert(state_materialized_relative(change.kind, change.id));
    }
    for removal in record_removals {
        let path = removal.relative_path()?;
        if !paths.insert(path) {
            return Err(Error::conflict(
                "duplicate or overlapping durable record removal path",
            ));
        }
    }
    for removal in state_removals {
        if removal.key.as_ref().is_some_and(|key| {
            matches!(key.namespace,
                StateNamespace::LocalUnbound { library_id, .. }
                | StateNamespace::Library { library_id } if library_id != owner)
        }) {
            return Err(Error::conflict(
                "removed state belongs to another local library",
            ));
        }
        let path = removal.relative_path()?;
        if !paths.insert(path) {
            return Err(Error::conflict(
                "duplicate or overlapping durable state removal path",
            ));
        }
    }
    Ok(())
}

/// Validate a whole batch plus its removals. Shared with coverage validation.
///
/// # Errors
/// Rejects any invalid or colliding removal declaration.
pub(super) fn validate_batch_removals(batch: &LibraryBatch) -> Result<(), Error> {
    validate_removals(
        batch.library_id,
        &batch.records,
        &batch.state,
        &batch.record_removals,
        &batch.state_removals,
    )
}
