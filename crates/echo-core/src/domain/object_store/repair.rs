//! Pure repair rules: failure context, targeted reference/anomaly decisions,
//! and the exclusive repair session identity. Transport details and the
//! maintenance lock orchestration stay in the application layer.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::maintenance::{parse_key, ProtocolKey};
use super::{blob_key, check, Digest, ProtocolError, Record, Resource, ResourceKind, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepairReason {
    Missing,
    Corrupt,
}

/// Failure context retained by a consumer after a referenced original was
/// observed missing or corrupt. It is not authorization to repair until the
/// latest root, reference and source have been rechecked.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepairFailure {
    pub library_id: Uuid,
    pub generation: u64,
    pub root_version: u64,
    pub digest: Digest,
    pub byte_len: u64,
    pub physical_key: String,
    pub reason: RepairReason,
}

impl RepairFailure {
    /// Capture a failure for one referenced resource.
    ///
    /// # Errors
    /// Rejects nil library IDs, zero versions/lengths and malformed keys.
    pub fn for_resource(
        library_id: Uuid,
        generation: u64,
        root_version: u64,
        resource: &Resource,
        reason: RepairReason,
    ) -> Result<Self> {
        let failure = Self {
            library_id,
            generation,
            root_version,
            digest: resource.digest,
            byte_len: resource.byte_len,
            physical_key: resource.key(),
            reason,
        };
        failure.validate()?;
        Ok(failure)
    }

    /// # Errors
    /// Rejects a nil library, zero binding/version/length or a physical key
    /// that is not the canonical blob key for the recorded digest.
    pub fn validate(&self) -> Result<()> {
        check(
            !self.library_id.is_nil()
                && self.generation > 0
                && self.root_version > 0
                && self.byte_len > 0,
            ProtocolError::Record,
        )?;
        match parse_key(&self.physical_key) {
            ProtocolKey::Blob { digest, .. } if digest == self.digest => Ok(()),
            _ => Err(ProtocolError::Reference),
        }
    }

    #[must_use]
    pub fn matches_resource(&self, resource: &Resource) -> bool {
        resource.digest == self.digest && resource.byte_len == self.byte_len
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReferenceState {
    Referenced,
    Revoked,
    NotIndexed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemoteObjectState {
    Present,
    Missing,
    Corrupt,
    Denied,
    Unavailable,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceState {
    Present,
    Missing,
    Mismatch,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepairPending {
    NoTrustedSource,
    SourceMismatch,
    SourceUnavailable,
    RemoteUnavailable,
    RemoteUnknown,
    PermissionDenied,
    VersionUnknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepairStop {
    ReferenceRevoked,
    NotIndexed,
    MaintenanceActive,
    GenerationChanged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepairAction {
    ReuseExisting,
    Repair,
    Pending(RepairPending),
    Stop(RepairStop),
}

/// Whether a resource digest is still referenced by a live record. A resource
/// record without a live reference is revoked and must never be resurrected.
#[must_use]
pub fn resource_reference(digest: Digest, records: &[&Record]) -> ReferenceState {
    let Some(resource) = records.iter().find_map(|record| match record {
        Record::Resource { resource } if resource.digest == digest => Some(resource),
        _ => None,
    }) else {
        return ReferenceState::NotIndexed;
    };
    let referenced = if resource.kind == ResourceKind::Audio {
        resource.songs.iter().any(|song_id| {
            records.iter().any(|record| {
                matches!(
                    record,
                    Record::Song {
                        song_id: id,
                        audio,
                        ..
                    } if id == song_id && *audio == digest
                )
            })
        })
    } else {
        records.iter().any(|record| match record {
            Record::Song { lyrics, cover, .. } | Record::Overlay { lyrics, cover, .. } => {
                *lyrics == Some(digest) || *cover == Some(digest)
            }
            Record::Playlist { cover, .. } => *cover == Some(digest),
            Record::ArtistCover {
                cover: super::Cover::Set { image },
                ..
            } => *image == digest,
            _ => false,
        })
    };
    if referenced {
        ReferenceState::Referenced
    } else {
        ReferenceState::Revoked
    }
}

/// Combine the observed reference, object anomaly and trusted source state.
/// Only a still-referenced, confirmed missing/corrupt object with a complete
/// matching source authorizes repair.
#[must_use]
pub const fn decide(
    reference: ReferenceState,
    remote: RemoteObjectState,
    source: SourceState,
) -> RepairAction {
    match reference {
        ReferenceState::NotIndexed => RepairAction::Stop(RepairStop::NotIndexed),
        ReferenceState::Revoked => RepairAction::Stop(RepairStop::ReferenceRevoked),
        ReferenceState::Referenced => match remote {
            RemoteObjectState::Present => RepairAction::ReuseExisting,
            RemoteObjectState::Denied => RepairAction::Pending(RepairPending::PermissionDenied),
            RemoteObjectState::Unavailable => {
                RepairAction::Pending(RepairPending::RemoteUnavailable)
            }
            RemoteObjectState::Unknown => RepairAction::Pending(RepairPending::RemoteUnknown),
            RemoteObjectState::Missing | RemoteObjectState::Corrupt => match source {
                SourceState::Present => RepairAction::Repair,
                SourceState::Missing => RepairAction::Pending(RepairPending::NoTrustedSource),
                SourceState::Mismatch => RepairAction::Pending(RepairPending::SourceMismatch),
                SourceState::Unavailable => RepairAction::Pending(RepairPending::SourceUnavailable),
            },
        },
    }
}

/// Local identity of one exclusive repair attempt. The reserved resource space
/// is never published until the final conditional switch; after abandonment it
/// stays unpublished for explicit cleanup.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepairSession {
    pub task_id: Uuid,
    pub failure: RepairFailure,
    pub resource_space_id: Uuid,
    pub previous_key: String,
    pub target_key: String,
}

impl RepairSession {
    /// # Errors
    /// Rejects invalid failures, nil IDs, malformed keys or a reserved space
    /// that equals the old reference space.
    pub fn new(
        task_id: Uuid,
        failure: &RepairFailure,
        resource_space_id: Uuid,
        previous_key: String,
    ) -> Result<Self> {
        failure.validate()?;
        check(
            !task_id.is_nil() && !resource_space_id.is_nil(),
            ProtocolError::Identity,
        )?;
        let previous_space = blob_space(&previous_key, failure.digest)?;
        check(
            previous_space != resource_space_id,
            ProtocolError::Reference,
        )?;
        let session = Self {
            task_id,
            failure: failure.clone(),
            resource_space_id,
            previous_key,
            target_key: blob_key(resource_space_id, failure.digest),
        };
        session.validate()?;
        Ok(session)
    }

    /// # Errors
    /// Rejects a malformed or inconsistent saved session.
    pub fn validate(&self) -> Result<()> {
        self.failure.validate()?;
        check(
            !self.task_id.is_nil() && !self.resource_space_id.is_nil(),
            ProtocolError::Identity,
        )?;
        let previous_space = blob_space(&self.previous_key, self.failure.digest)?;
        check(
            previous_space != self.resource_space_id
                && self.target_key == blob_key(self.resource_space_id, self.failure.digest),
            ProtocolError::Reference,
        )
    }
}

fn blob_space(key: &str, digest: Digest) -> Result<Uuid> {
    match parse_key(key) {
        ProtocolKey::Blob {
            space,
            digest: parsed,
        } if parsed == digest => Ok(space),
        _ => Err(ProtocolError::Reference),
    }
}
