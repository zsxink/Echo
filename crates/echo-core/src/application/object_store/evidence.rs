//! Process-local trusted file evidence keyed by root and path.
//!
//! The store never serializes evidence and never shares it through the
//! remote protocol. Every lookup requires a fresh [`FileStamp`] captured from
//! the actual file; a changed identity, length or change stamp invalidates
//! the old entry before it can be reused.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use crate::domain::ids::{LibraryRootId, RelativeMediaPath};
use crate::domain::object_store::evidence::{FileEvidence, FileStamp};

/// Result of checking the store against a current filesystem stamp.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EvidenceState {
    /// The entry still matches the file and may be reused without reading.
    Trusted(FileEvidence),
    /// An entry existed for this path but no longer matches the file; it has
    /// been removed and the affected file must be re-read.
    Stale,
    /// No entry exists for this root and path.
    Missing,
}

#[derive(Default)]
pub struct TrustedFileEvidence {
    entries: Mutex<BTreeMap<(LibraryRootId, String), FileEvidence>>,
}

impl std::fmt::Debug for TrustedFileEvidence {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let len = self.lock().len();
        formatter
            .debug_struct("TrustedFileEvidence")
            .field("entries", &len)
            .finish()
    }
}

impl TrustedFileEvidence {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<(LibraryRootId, String), FileEvidence>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn key(root: LibraryRootId, path: &RelativeMediaPath) -> (LibraryRootId, String) {
        (root, path.identity_key().to_owned())
    }

    /// Record evidence only when its stamp is strong. Weak size/mtime
    /// observations can never enter the trusted store.
    pub fn record(&self, evidence: FileEvidence) {
        if evidence.stamp().is_strong() {
            self.lock()
                .insert(Self::key(evidence.root(), evidence.path()), evidence);
        }
    }

    /// Record evidence only when no entry exists for the same root and path.
    pub fn record_if_missing(&self, evidence: FileEvidence) {
        if evidence.stamp().is_strong() {
            self.lock()
                .entry(Self::key(evidence.root(), evidence.path()))
                .or_insert(evidence);
        }
    }

    #[must_use]
    pub fn lookup(&self, root: LibraryRootId, path: &RelativeMediaPath) -> Option<FileEvidence> {
        self.lock().get(&Self::key(root, path)).cloned()
    }

    /// Validate the stored entry against the current file stamp. A missing
    /// entry is [`EvidenceState::Missing`]; a mismatched or weak current
    /// observation invalidates the old entry and returns [`EvidenceState::Stale`].
    #[must_use]
    pub fn check(
        &self,
        root: LibraryRootId,
        path: &RelativeMediaPath,
        stamp: Option<&FileStamp>,
    ) -> EvidenceState {
        let key = Self::key(root, path);
        let mut entries = self.lock();
        let Some(entry) = entries.get(&key) else {
            return EvidenceState::Missing;
        };
        if stamp.is_some_and(|stamp| entry.matches(root, path, *stamp)) {
            return EvidenceState::Trusted(entry.clone());
        }
        entries.remove(&key);
        EvidenceState::Stale
    }

    pub fn invalidate(
        &self,
        root: LibraryRootId,
        path: &RelativeMediaPath,
    ) -> Option<FileEvidence> {
        self.lock().remove(&Self::key(root, path))
    }

    pub fn invalidate_root(&self, root: LibraryRootId) {
        self.lock().retain(|(entry_root, _), _| *entry_root != root);
    }

    /// Move evidence to a new path only when the destination stamp proves it
    /// is the same unchanged file. A mismatched entry is discarded.
    pub fn rename(
        &self,
        root: LibraryRootId,
        from: &RelativeMediaPath,
        to: &RelativeMediaPath,
        stamp: FileStamp,
        version: u64,
    ) -> Option<FileEvidence> {
        let mut entries = self.lock();
        let old = entries.remove(&Self::key(root, from))?;
        if !old.matches_rename(root, to, stamp) {
            return None;
        }
        let moved = old.moved(to.clone(), version, stamp);
        entries.insert(Self::key(root, to), moved.clone());
        drop(entries);
        Some(moved)
    }

    pub fn clear(&self) {
        self.lock().clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}
