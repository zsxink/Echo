//! Blocking capabilities for a single event-driven sync round. A worker must
//! release directory locks before calling either remote port.
pub mod claims;
pub mod download;
pub mod maintenance;
use crate::domain::library::durability::{CommitOutcome, LibraryBatch};
use crate::domain::library::LibraryRelativePath;
use crate::domain::object_store::{Head, PageRef, ProtocolError, Resource};
use crate::{error::Error, LibraryRootId};
use std::io::Read;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum StoreError {
    #[error("object not found")]
    Missing,
    #[error("conditional write or read lost a race")]
    Changed,
    #[error("permission denied")]
    Denied,
    #[error("publication result unknown, reconcile before retrying")]
    Unknown,
    #[error("transport unavailable")]
    Unavailable,
    #[error("endpoint failed capability checks")]
    Incompatible,
    #[error("transfer cancelled")]
    Cancelled,
    #[error("invalid content or response")]
    Invalid,
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
}

pub type StoreResult<T> = Result<T, StoreError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub head: Head,
    /// Opaque concurrency token. Never a content checksum.
    pub token: String,
}

#[derive(Clone, Copy, Debug)]
pub enum Condition<'a> {
    Create,
    Match(&'a str),
}

/// A missing head is an error, distinct from a successful unchanged read.
pub trait VersionStore: Send + Sync {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>>;
    fn publish(&self, condition: Condition<'_>, candidate: &Head) -> StoreResult<String>;
    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>>;
    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()>;
}

pub struct ContentStream {
    pub reader: Box<dyn Read + Send>,
    pub token: String,
}

/// Resume only against the exact object previously opened.
#[derive(Clone, Copy, Debug)]
pub enum Start<'a> {
    Beginning,
    Resume { offset: u64, token: &'a str },
}

pub trait ContentStore: Send + Sync {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream>;
    /// The adapter must verify the bytes before exposing the final object.
    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String>;
}

/// Read a local original for upload or targeted repair. `None` means the
/// original is absent or unavailable; it never authorizes deletion or upload
/// of a different file.
pub trait LocalOriginalSource: Send + Sync {
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
    ) -> Result<Option<Box<dyn Read + Send>>, Error>;
}

/// Inbound metadata and its applied range form one durable directory edit.
pub trait DirectoryReceiver: Send + Sync {
    fn receive(&self, root: LibraryRootId, batch: &LibraryBatch) -> Result<CommitOutcome, Error>;
    fn status(&self, root: LibraryRootId, operation: Uuid) -> Result<Option<CommitOutcome>, Error>;
}
