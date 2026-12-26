//! Local-only file evidence. These values are never serialized into the
//! shared object-store protocol: they describe one file on one machine and
//! become stale when its identity or change evidence no longer matches.

use crate::domain::ids::{LibraryRootId, OperationId, RelativeMediaPath};

use super::Digest;

/// Platform-neutral snapshot of a local file's identity and change evidence.
///
/// Unix fills `identity` with `(dev, ino)` and `changed` with `(ctime,
/// ctime_nsec)`. Windows fills `identity` with `(volume_serial, file_index)`
/// and `changed` with the creation time ticks. A weak stamp (only size and
/// modification time) is never recorded as trusted evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct FileStamp {
    identity: (u64, u64),
    length: u64,
    modified: (i64, i64),
    changed: Option<(i64, i64)>,
}

impl FileStamp {
    /// Build a stamp from platform-specific identity and change evidence.
    #[must_use]
    pub const fn new(
        identity: (u64, u64),
        length: u64,
        modified: (i64, i64),
        changed: Option<(i64, i64)>,
    ) -> Self {
        Self {
            identity,
            length,
            modified,
            changed,
        }
    }

    /// Build the legacy size/modification-time stamp. It is never strong
    /// enough to establish trusted evidence.
    #[must_use]
    pub const fn weak(length: u64, modified_ns: i64) -> Self {
        Self {
            identity: (0, 0),
            length,
            modified: (modified_ns, 0),
            changed: None,
        }
    }

    #[must_use]
    pub const fn identity(self) -> (u64, u64) {
        self.identity
    }

    #[must_use]
    pub const fn length(self) -> u64 {
        self.length
    }

    #[must_use]
    pub const fn modified(self) -> (i64, i64) {
        self.modified
    }

    #[must_use]
    pub const fn changed(self) -> Option<(i64, i64)> {
        self.changed
    }

    /// A strong stamp carries both file identity and change evidence.
    #[must_use]
    pub const fn is_strong(self) -> bool {
        self.identity.0 != 0 && self.identity.1 != 0 && self.changed.is_some()
    }

    /// Whether two observations still describe the same unchanged file.
    #[must_use]
    pub const fn same_file(self, other: Self) -> bool {
        self.identity.0 == other.identity.0
            && self.identity.1 == other.identity.1
            && self.length == other.length
            && self.modified.0 == other.modified.0
            && self.modified.1 == other.modified.1
            && match (self.changed, other.changed) {
                (Some(left), Some(right)) => left.0 == right.0 && left.1 == right.1,
                (None, None) => true,
                _ => false,
            }
    }

    /// Whether `other` can be the same file after a same-volume rename. The
    /// change time may move on rename, so identity, length and modification
    /// version must still agree and both observations must be strong.
    #[must_use]
    pub const fn same_renamed_file(self, other: Self) -> bool {
        self.is_strong()
            && other.is_strong()
            && self.identity.0 == other.identity.0
            && self.identity.1 == other.identity.1
            && self.length == other.length
            && self.modified.0 == other.modified.0
            && self.modified.1 == other.modified.1
    }
}

/// A verified local file observation bound to one root, operation, path,
/// directory version and content digest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileEvidence {
    root: LibraryRootId,
    operation: OperationId,
    path: RelativeMediaPath,
    version: u64,
    stamp: FileStamp,
    digest: Digest,
}

impl FileEvidence {
    #[must_use]
    pub const fn new(
        root: LibraryRootId,
        operation: OperationId,
        path: RelativeMediaPath,
        version: u64,
        stamp: FileStamp,
        digest: Digest,
    ) -> Self {
        Self {
            root,
            operation,
            path,
            version,
            stamp,
            digest,
        }
    }

    #[must_use]
    pub const fn root(&self) -> LibraryRootId {
        self.root
    }

    #[must_use]
    pub const fn operation(&self) -> OperationId {
        self.operation
    }

    #[must_use]
    pub const fn path(&self) -> &RelativeMediaPath {
        &self.path
    }

    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    #[must_use]
    pub const fn stamp(&self) -> FileStamp {
        self.stamp
    }

    #[must_use]
    pub const fn digest(&self) -> Digest {
        self.digest
    }

    /// Whether this evidence still describes the same path and file.
    #[must_use]
    pub fn matches(&self, root: LibraryRootId, path: &RelativeMediaPath, stamp: FileStamp) -> bool {
        self.root == root && self.path == *path && self.stamp.same_file(stamp)
    }

    /// Whether the evidence can follow a rename to `path`.
    #[must_use]
    pub fn matches_rename(
        &self,
        root: LibraryRootId,
        path: &RelativeMediaPath,
        stamp: FileStamp,
    ) -> bool {
        self.root == root && self.stamp.same_renamed_file(stamp) && self.path != *path
    }

    /// Rebind the same verified bytes to a new path and directory version.
    #[must_use]
    pub const fn moved(&self, path: RelativeMediaPath, version: u64, stamp: FileStamp) -> Self {
        Self {
            root: self.root,
            operation: self.operation,
            path,
            version,
            stamp,
            digest: self.digest,
        }
    }
}
