//! Directory durability capability, independent from database transactions.
use crate::domain::ids::LibraryRootId;
use crate::domain::library::durability::{
    CommitOutcome, LibraryBatch, LibraryCommit, LibraryReplay,
};
use crate::error::Error;
use std::sync::Arc;

/// A single ordered edit whose recovery proof remains protected by the
/// directory writer lock until publication finishes.
pub trait LibraryWriteSession {
    /// The whole-library replay this session extends.
    ///
    /// The handle is shared ownership: the session publishes the same replay
    /// the adapter's cache holds, so a caller never receives a copy of the
    /// library.
    fn replay(&self) -> &Arc<LibraryReplay>;
    fn commit(&mut self, batch: &LibraryBatch) -> Result<CommitOutcome, Error>;
}

/// Content-addressed blobs owned by the library directory.
pub trait LibraryAssetPort: Send + Sync {
    fn write_asset(&self, root: LibraryRootId, bytes: &[u8]) -> Result<String, Error>;
    fn read_asset(&self, root: LibraryRootId, hash: &str) -> Result<Option<Vec<u8>>, Error>;
}

/// Optional exclusive write session. Adapters with an exclusive writer guard
/// can recover once and retain that proof through planning and commit; other
/// adapters use the ordinary path.
pub trait LibraryWriteSessionPort: Send + Sync {
    fn begin_write(
        &self,
        _root: LibraryRootId,
    ) -> Result<Option<Box<dyn LibraryWriteSession + '_>>, Error> {
        Ok(None)
    }
}

/// How a background projection replay treats the rebuildable file tree.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectionReplayMode {
    /// Materialize the committed journal suffix into the file tree.
    Materialize,
    /// Read the authenticated journal without materializing files or taking
    /// the writer lock.
    ReadOnly,
}

/// Ordered commits, operation receipts and the recovery proof they leave in
/// the directory.
pub trait LibraryDurabilityPort: LibraryAssetPort + LibraryWriteSessionPort + Send + Sync {
    fn commit(&self, root: LibraryRootId, batch: &LibraryBatch) -> Result<CommitOutcome, Error>;
    /// The whole-library replay, shared with the adapter's cache.
    ///
    /// The handle is shared ownership: a caller never receives a second copy
    /// of the library, and a projection can move it into its write request.
    fn recover(&self, root: LibraryRootId) -> Result<Arc<LibraryReplay>, Error>;
    /// Replay the authenticated journal for background read-model work.
    /// Implementations may skip the expensive full-tree audit here; `recover`
    /// remains the strict verification boundary. The default falls back to
    /// strict recovery, which is correct but expensive for adapters without a
    /// cheap projection path.
    fn replay_projection(
        &self,
        root: LibraryRootId,
        mode: ProjectionReplayMode,
    ) -> Result<Arc<LibraryReplay>, Error> {
        let _ = mode;
        self.recover(root)
    }
    /// Read the persisted head sequence without replaying redo bodies or
    /// auditing materialized bytes. The value matches `LibraryReplay::head()`
    /// after a full replay: the maximum of the coverage checkpoint and active
    /// transaction markers. The default falls back to strict recovery;
    /// directory adapters override it with a marker-only read.
    fn persisted_head_sequence(&self, root: LibraryRootId) -> Result<Option<u64>, Error> {
        Ok(self.recover(root)?.head().map(|(seq, _)| seq))
    }
    /// Read one immutable operation by identity without enumerating history.
    fn read_operation(
        &self,
        root: LibraryRootId,
        id: uuid::Uuid,
    ) -> Result<Option<LibraryCommit>, Error>;
    fn operation_status(
        &self,
        root: LibraryRootId,
        id: uuid::Uuid,
    ) -> Result<Option<CommitOutcome>, Error>;
}
