//! Pure maintenance rules: protocol-key recognition, inventory categories,
//! protection eligibility and tombstone identities. Transport details stay in
//! application ports and adapters.
use std::collections::BTreeSet;

use super::{
    blob_key, claim_key, Digest, Document, Kind, ObjectKey, ProtocolError, Record, MAX_INDEX_BYTES,
};
use uuid::Uuid;

/// Exact v1 key grammar inside the configured scope prefix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolKey {
    Head,
    Page { publish_id: Uuid, node_id: Uuid },
    Blob { space: Uuid, digest: Digest },
    Claim { space: Uuid, digest: Digest },
    Probe,
    Unknown,
}

/// Recognize only canonical protocol keys. Anything else is never a cleanup
/// candidate, even if it lives under the configured prefix.
#[must_use]
pub fn parse_key(key: &str) -> ProtocolKey {
    if key.len() > 1024 {
        return ProtocolKey::Unknown;
    }
    if key == "head.json" {
        return ProtocolKey::Head;
    }
    if let Some(rest) = key.strip_prefix("pages/") {
        let mut parts = rest.split('/');
        let (Some(publish), Some(node), None) = (parts.next(), parts.next(), parts.next()) else {
            return ProtocolKey::Unknown;
        };
        return match (canonical_uuid(publish), canonical_uuid(node)) {
            (Some(publish_id), Some(node_id)) => ProtocolKey::Page {
                publish_id,
                node_id,
            },
            _ => ProtocolKey::Unknown,
        };
    }
    if let Some(rest) = key.strip_prefix("blobs/") {
        let parts: Vec<_> = rest.split('/').collect();
        let [space, b3, slot, digest] = parts.as_slice() else {
            return ProtocolKey::Unknown;
        };
        let (Some(space), Ok(digest)) = (canonical_uuid(space), digest.parse::<Digest>()) else {
            return ProtocolKey::Unknown;
        };
        return if *b3 == "b3"
            && *slot == format!("{:02x}", digest.slot())
            && key == blob_key(space, digest)
        {
            ProtocolKey::Blob { space, digest }
        } else {
            ProtocolKey::Unknown
        };
    }
    if let Some(rest) = key.strip_prefix("claims/") {
        let parts: Vec<_> = rest.split('/').collect();
        let [space, b3, digest] = parts.as_slice() else {
            return ProtocolKey::Unknown;
        };
        let (Some(space), Ok(digest)) = (canonical_uuid(space), digest.parse::<Digest>()) else {
            return ProtocolKey::Unknown;
        };
        return if *b3 == "b3" && key == claim_key(space, digest) {
            ProtocolKey::Claim { space, digest }
        } else {
            ProtocolKey::Unknown
        };
    }
    if let Some(rest) = key.strip_prefix("probe/") {
        let valid = !rest.is_empty()
            && rest.split('/').all(|part| {
                !part.is_empty()
                    && !matches!(part, "." | "..")
                    && part.trim() == part
                    && !part.contains(['\\', '%', '?', '#', ':'])
                    && !part.chars().any(char::is_control)
            });
        return if valid {
            ProtocolKey::Probe
        } else {
            ProtocolKey::Unknown
        };
    }
    ProtocolKey::Unknown
}

fn canonical_uuid(value: &str) -> Option<Uuid> {
    Uuid::parse_str(value)
        .ok()
        .filter(|id| !id.is_nil() && id.to_string() == value)
}

/// Space categories shown in previews and used by cleanup candidates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpaceCategory {
    Effective,
    Protected,
    Reclaimable,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SpaceAmount {
    pub objects: usize,
    pub bytes: u64,
}

impl SpaceAmount {
    pub const fn add(&mut self, bytes: u64) {
        self.objects = self.objects.saturating_add(1);
        self.bytes = self.bytes.saturating_add(bytes);
    }

    pub const fn add_amount(&mut self, other: Self) {
        self.objects = self.objects.saturating_add(other.objects);
        self.bytes = self.bytes.saturating_add(other.bytes);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrphanKind {
    HistoricalPage,
    OldOriginal,
    Claim,
    Probe,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtectionReason {
    GracePeriod,
    UnknownAge,
    Claim,
    ActiveUpload,
    PendingOrConflict,
}

/// An unreferenced protocol object found during inventory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Orphan {
    pub key: String,
    pub kind: OrphanKind,
    pub bytes: u64,
    pub token: String,
    pub modified_epoch_secs: Option<u64>,
    pub category: SpaceCategory,
    pub protection: Option<ProtectionReason>,
}

/// A fully checked object eligible for an explicitly confirmed cleanup.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CleanupCandidate {
    pub key: String,
    pub kind: OrphanKind,
    pub byte_len: u64,
    pub token: String,
    pub modified_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnknownObject {
    pub key: String,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ClaimUsage {
    pub held: usize,
    pub complete: usize,
    pub abandoned: usize,
    pub bytes: u64,
}

impl ClaimUsage {
    #[must_use]
    pub const fn total(self) -> usize {
        self.held + self.complete + self.abandoned
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MultipartUsage {
    /// `None` means enumeration was not proven; `Some(0)` means none found.
    pub uploads: Option<usize>,
    /// Upload part bytes are unknown unless an adapter measured them.
    pub bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum VersioningState {
    #[default]
    Unknown,
    Disabled,
    Enabled,
    Suspended,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VersionUsage {
    pub state: VersioningState,
    pub entries: Option<SpaceAmount>,
    pub history: Option<SpaceAmount>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SpaceCosts {
    pub incomplete_multipart: MultipartUsage,
    pub claims: ClaimUsage,
    pub historical_pages: SpaceAmount,
    pub old_originals: SpaceAmount,
    pub probes: SpaceAmount,
    pub bucket_versions: VersionUsage,
}

/// Server-side physical accounting is separate from logical release. Any
/// unmeasured component remains `None`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PhysicalUsage {
    pub visible_logical_bytes: Option<u64>,
    pub historical_version_bytes: Option<u64>,
    pub incomplete_multipart_bytes: Option<u64>,
    pub total_physical_bytes: Option<u64>,
    pub versioning: VersioningState,
}

/// Local-space view supplied by the caller so local and remote usage remain
/// separate. The object-store adapter never scans local files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalUsage {
    pub effective: SpaceAmount,
    pub protected: SpaceAmount,
    pub reclaimable: SpaceAmount,
    pub unknown: SpaceAmount,
    pub trash: SpaceAmount,
    pub pending_conflicts: usize,
    pub complete: bool,
}

impl Default for LocalUsage {
    fn default() -> Self {
        Self {
            effective: SpaceAmount::default(),
            protected: SpaceAmount::default(),
            reclaimable: SpaceAmount::default(),
            unknown: SpaceAmount::default(),
            trash: SpaceAmount::default(),
            pending_conflicts: 0,
            complete: true,
        }
    }
}

/// Local pending/in-flight operations, recoverable conflicts and other keys
/// that must be protected. Callers must explicitly prove the scope complete.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProtectionInput {
    pub protected_keys: BTreeSet<String>,
    pub complete: bool,
}

impl ProtectionInput {
    #[must_use]
    pub const fn complete() -> Self {
        Self {
            protected_keys: BTreeSet::new(),
            complete: true,
        }
    }

    #[must_use]
    pub const fn incomplete() -> Self {
        Self {
            protected_keys: BTreeSet::new(),
            complete: false,
        }
    }

    #[must_use]
    pub fn protect(mut self, key: impl Into<String>) -> Self {
        self.protected_keys.insert(key.into());
        self
    }
}

/// `true` when an object is still inside the cleanup grace period, or its
/// age cannot be proven. Unknown ages are conservatively protected.
#[must_use]
pub const fn within_grace(modified_epoch_secs: Option<u64>, now: u64, grace: u64) -> bool {
    match modified_epoch_secs {
        Some(modified) => modified.saturating_add(grace) > now,
        None => true,
    }
}

/// Identities finalized by tombstones in a verified catalog.
#[must_use]
pub fn tombstoned_keys<'a>(records: impl IntoIterator<Item = &'a Record>) -> BTreeSet<ObjectKey> {
    records
        .into_iter()
        .filter_map(|record| match record {
            Record::Tombstone {
                target, object_id, ..
            } => Some(ObjectKey::uuid(*target, *object_id)),
            _ => None,
        })
        .collect()
}

/// Check whether a new live record reintroduces an identity finalized in the
/// previous generation. Such records need explicit review, not "new" status.
#[must_use]
pub fn resurrected_identities<'a>(
    previous_tombstones: &BTreeSet<ObjectKey>,
    records: impl IntoIterator<Item = &'a Record>,
) -> Vec<ObjectKey> {
    let mut resurrected: Vec<_> = records
        .into_iter()
        .filter_map(|record| {
            let key = ObjectKey::of(record);
            previous_tombstones.contains(&key).then_some(key)
        })
        .collect();
    resurrected.sort_unstable();
    resurrected.dedup();
    resurrected
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreFailure {
    Missing,
    Changed,
    Denied,
    Unknown,
    Unavailable,
    Incompatible,
    Cancelled,
    Invalid,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum PreflightFailure {
    #[error("local protection scope could not be proven complete")]
    ProtectionIncomplete,
    #[error("referenced object is missing: {key}")]
    MissingObject { key: String },
    #[error("object length mismatch for {key}: declared {declared}, actual {actual}")]
    LengthMismatch {
        key: String,
        declared: u64,
        actual: u64,
    },
    #[error("invalid protocol object {key}: {reason}")]
    InvalidObject { key: String, reason: String },
    #[error("enumeration is incomplete: {reason}")]
    EnumerationIncomplete { reason: String },
    #[error("{operation} failed: {error:?}")]
    Store {
        operation: &'static str,
        error: StoreFailure,
    },
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
}

/// Page payloads are bounded and must decode as either an index or data page.
///
/// # Errors
/// Rejects oversized, malformed or unknown-format page bytes.
pub fn validate_page_payload(bytes: &[u8]) -> Result<(), ProtocolError> {
    if bytes.is_empty() || bytes.len() > MAX_INDEX_BYTES {
        return Err(ProtocolError::Capacity);
    }
    if super::TypeIndex::decode(bytes).is_ok() {
        return Ok(());
    }
    super::DataPage::decode(bytes).map(|_| ())
}

/// Classify a key for cost purposes without treating unknown keys as objects.
#[must_use]
pub const fn orphan_kind(key: ProtocolKey) -> Option<OrphanKind> {
    match key {
        ProtocolKey::Page { .. } => Some(OrphanKind::HistoricalPage),
        ProtocolKey::Blob { .. } => Some(OrphanKind::OldOriginal),
        ProtocolKey::Claim { .. } => Some(OrphanKind::Claim),
        ProtocolKey::Probe => Some(OrphanKind::Probe),
        ProtocolKey::Head | ProtocolKey::Unknown => None,
    }
}

/// Tombstone target kinds are limited by `Record::validate`.
#[must_use]
pub const fn is_terminated_kind(kind: Kind) -> bool {
    !matches!(kind, Kind::Resource | Kind::Tombstone | Kind::ArtistCover)
}
