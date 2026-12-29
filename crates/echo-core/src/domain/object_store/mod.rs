//! Shared v1 object-store documents. The only wire entry points are
//! [`Document::encode`] and [`Document::decode`]. No portable device state,
//! local mappings or transport credentials belong to these documents.

mod catalog;
pub mod claims;
pub mod cleanup;
pub mod diagnostics;
pub mod evidence;
mod graph;
pub use graph::ObjectKey;
pub(crate) use graph::{Changes, Graph};
mod head;
pub mod identity;
pub mod journal;
pub mod maintenance;
pub mod merge;
mod records;
pub mod repair;
mod resource;
pub mod writer;

use std::{fmt, str::FromStr};

use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

pub use catalog::{DataPage, IndexRef, PageRange, PageRef, TypeIndex};
pub use head::{Head, InitialPublish, Maintenance, MaintenancePurpose, Mode, Outcome, Receipt};
pub use records::{Counter, Cover, Kind, Record};
pub use resource::{blob_key, claim_key, Claim, ClaimState, Resource, ResourceKind};

pub const FORMAT_VERSION: u32 = 1;
pub const MAX_HEAD_BYTES: usize = 256 * 1024;
pub const MAX_INDEX_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CLAIM_BYTES: usize = 4096;
pub const MAX_RECORD_BYTES: usize = 16 * 1024;
pub const MAX_PAGES_PER_SLOT: usize = 1024;
/// T20 write target for new and rewritten pages. Previously published pages
/// remain readable up to `MAX_PAGE_BYTES` without rewriting the catalog.
pub const TARGET_PAGE_BYTES: usize = 32 * 1024;
pub const MAX_PAGE_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("unsupported format or minimum peer version")]
    Version,
    #[error("invalid object-store JSON")]
    Encoding,
    #[error("object-store capacity exceeded")]
    Capacity,
    #[error("corrupt object-store reference")]
    Reference,
    #[error("invalid or duplicate object-store identity")]
    Identity,
    #[error("invalid object-store state transition")]
    Transition,
    #[error("invalid object-store record")]
    Record,
}

type Result<T> = std::result::Result<T, ProtocolError>;

const fn check(condition: bool, error: ProtocolError) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(error)
    }
}

const fn version(value: u32) -> Result<()> {
    check(value == FORMAT_VERSION, ProtocolError::Version)
}

fn ids(values: &[Uuid]) -> Result<()> {
    check(!values.iter().any(Uuid::is_nil), ProtocolError::Identity)
}

const fn bounded(bytes: usize, limit: usize) -> Result<()> {
    check(bytes <= limit, ProtocolError::Capacity)
}

/// A document is a JSON object; this marker is kept outside the trait body so
/// naive brace scanners do not miscount the trait's method surface.
const DOCUMENT_OBJECT_START: u8 = b'{';

/// Use typed structs and ordered lists throughout. Direct deserialization
/// rejects duplicate fields before a generic JSON map can discard them.
pub trait Document: Serialize + DeserializeOwned {
    const MAX_BYTES: usize;

    /// # Errors
    /// Rejects unknown formats and invalid document-specific invariants.
    fn validate(&self) -> Result<()>;

    /// # Errors
    /// Rejects oversized, invalid or unserializable documents before publication.
    fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|_| ProtocolError::Encoding)?;
        bounded(bytes.len(), Self::MAX_BYTES)?;
        Ok(bytes)
    }

    /// # Errors
    /// Enforces the wire limit before parsing and validates the typed result.
    fn decode(bytes: &[u8]) -> Result<Self> {
        bounded(bytes.len(), Self::MAX_BYTES)?;
        check(
            bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&DOCUMENT_OBJECT_START),
            ProtocolError::Encoding,
        )?;
        let document: Self = serde_json::from_slice(bytes).map_err(|_| ProtocolError::Encoding)?;
        document.validate()?;
        Ok(document)
    }
}

/// Full BLAKE3, encoded as exactly 64 lowercase hex characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    #[must_use]
    pub const fn slot(self) -> u8 {
        self.0[0]
    }
}

impl FromStr for Digest {
    type Err = ProtocolError;
    fn from_str(s: &str) -> Result<Self> {
        check(
            !s.bytes().any(|b| b.is_ascii_uppercase()),
            ProtocolError::Reference,
        )?;
        let hash = blake3::Hash::from_hex(s).map_err(|_| ProtocolError::Reference)?;
        Ok(Self(*hash.as_bytes()))
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", blake3::Hash::from_bytes(self.0).to_hex())
    }
}

impl Serialize for Digest {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}
