//! Durable scope of the exclusive first publication. Expected digests are
//! recorded per local song so a restart can resume without rescanning audio or
//! re-uploading committed batches. Audio bytes and full-library snapshots are
//! never stored here.
use crate::domain::object_store::{Digest, ProtocolError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitialItem {
    pub digest: Digest,
    pub byte_len: Option<u64>,
}

impl InitialItem {
    fn valid(&self) -> bool {
        self.byte_len.is_none_or(|len| len > 0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InitialException {
    /// An unpublished source was replaced and the user confirmed the range
    /// update. The new digest is now the expected delivery for this item.
    Replaced { old: InitialItem, new: InitialItem },
    /// An unpublished source was terminally deleted and the user confirmed
    /// the range update. Dependants still block completion until resolved.
    Deleted { audio: InitialItem },
    /// The item was already published; later source changes are preserved for
    /// the following ordinary sync rather than rewriting the completed batch.
    Published { audio: InitialItem },
}

impl InitialException {
    fn valid(&self) -> bool {
        match self {
            Self::Replaced { old, new } => old.valid() && new.valid() && old.digest != new.digest,
            Self::Deleted { audio } | Self::Published { audio } => audio.valid(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitialScope {
    pub version: u64,
    pub start: u64,
    pub covered_through: u64,
    pub items: BTreeMap<Uuid, InitialItem>,
    pub exceptions: BTreeMap<Uuid, InitialException>,
}

impl InitialScope {
    #[must_use]
    pub const fn new(
        version: u64,
        start: u64,
        covered_through: u64,
        items: BTreeMap<Uuid, InitialItem>,
    ) -> Self {
        Self {
            version,
            start,
            covered_through,
            items,
            exceptions: BTreeMap::new(),
        }
    }

    pub(super) fn valid(&self) -> bool {
        self.version > 0
            && self.covered_through >= self.start
            && self
                .items
                .iter()
                .all(|(id, item)| !id.is_nil() && item.valid())
            && self
                .exceptions
                .iter()
                .all(|(song, exception)| !song.is_nil() && exception.valid())
    }

    pub(super) fn validate_successor(&self, next: &Self) -> Result<(), ProtocolError> {
        if next.version < self.version
            || next.start != self.start
            || next.covered_through < self.covered_through
            || (next.version == self.version && next != self)
        {
            return Err(ProtocolError::Transition);
        }
        Ok(())
    }
}
