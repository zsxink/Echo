//! Durable publication intent for downloaded library resources.

use crate::domain::ids::{LibraryRootId, OperationId};
use crate::domain::sync::{ObjectKey, ResourceDigest, SharedResourceManifest};
use crate::error::Error;
use serde::{Deserialize, Serialize};

/// A host declaration and the hash of the local file it may replace. `None`
/// requires an absent destination (or identical, fully verified content).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemoteResourceTarget {
    pub manifest: SharedResourceManifest,
    pub expected_old_digest: Option<ResourceDigest>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum RemoteResourceStage {
    Planned,
    Validated,
    OldIsolated,
    Published,
    Completed,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemoteResourceItem {
    pub target: RemoteResourceTarget,
    pub stage: RemoteResourceStage,
    /// Root-relative, marker-verified Echo staging location.
    pub staging_path: String,
    /// Root-relative published path; first downloads may use the manifest's
    /// logical path, while conflicting or replaced content uses an Echo version path.
    pub local_path: String,
    /// Retained previous local version, verified before association changes.
    pub old_path: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemoteResourcePublication {
    pub root: LibraryRootId,
    pub operation: OperationId,
    pub object: ObjectKey,
    pub items: Vec<RemoteResourceItem>,
    pub completed: bool,
}

/// These writes do not create local mutations or change the object cursor.
/// Preparing reserves destination claims; finalizing verifies the declaration
/// still belongs to the current object and atomically associates all files.
pub trait RemoteResourceJournalPort: Send + Sync {
    fn prepare(&self, publication: &RemoteResourcePublication) -> Result<(), Error>;
    fn load(
        &self,
        root: LibraryRootId,
        operation: OperationId,
    ) -> Result<RemoteResourcePublication, Error>;
    fn save(&self, publication: &RemoteResourcePublication) -> Result<(), Error>;
    fn finish(&self, publication: &RemoteResourcePublication) -> Result<(), Error>;
    /// Finalize several publications in one persistence transaction.
    ///
    /// Each publication keeps its own directory commit and recoverable journal;
    /// only the SQL result (file association, availability, object path) is
    /// shared. Implementations return one result per input, in order. A failing
    /// object must not prevent the others from completing in this batch.
    ///
    /// # Errors
    ///
    /// Reports a storage failure that prevents the batch from running at all.
    fn finish_batch(
        &self,
        publications: &[RemoteResourcePublication],
    ) -> Result<Vec<Result<(), Error>>, Error> {
        Ok(publications
            .iter()
            .map(|publication| self.finish(publication))
            .collect())
    }
    fn incomplete(&self, root: LibraryRootId) -> Result<Vec<OperationId>, Error>;
}

/// Historical evidence for empty staging-directory maintenance.
pub trait CompletedRemotePublicationReader: Send + Sync {
    /// Load a completed journal by its original root and operation.
    ///
    /// # Errors
    /// Rejects missing, incomplete or unreadable evidence. A later declaration
    /// can supersede this publication without invalidating its staging identity.
    fn load_completed(
        &self,
        root: LibraryRootId,
        operation: OperationId,
    ) -> Result<RemoteResourcePublication, Error>;
}

/// One bounded scan of the publication journal index.
#[derive(Debug)]
#[non_exhaustive]
pub struct CompletedRemotePublicationPage {
    /// Completed operations belonging to the selected library.
    pub operations: Vec<OperationId>,
    /// Exclusive continuation even when this physical page has no matches.
    pub next: Option<OperationId>,
}
