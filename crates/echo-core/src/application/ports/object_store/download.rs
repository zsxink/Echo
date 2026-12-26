//! A private, restartable transfer slot. No directory write session is held
//! during transfer. Only publish and verify run under the library writer.
use crate::domain::library::durability::{DurableResource, ExpectedRecord};
use crate::domain::object_store::journal::Scope;
use crate::{error::Error, LibraryRootId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadIntent {
    pub root: LibraryRootId,
    pub scope: Scope,
    pub operation: Uuid,
    pub batch_digest: String,
    pub expected: Vec<ExpectedRecord>,
    pub mime: String,
    pub resource_space: Uuid,
    pub destination: DurableResource,
    /// Original media path and digest of the previous portable song, if any.
    pub previous: Option<(String, String)>,
}

/// Rebuilt from the durable prefix, never a serialized hash implementation.
pub struct Prefix {
    pub offset: u64,
    pub token: String,
    pub hasher: blake3::Hasher,
}

pub trait DownloadSlot: std::io::Write {
    /// None means the verified original is ready or already renamed.
    fn restore(&mut self) -> Result<Option<Prefix>, Error>;
    fn restart(&mut self) -> Result<(), Error>;
    fn persist(&mut self, prefix: &Prefix) -> Result<(), Error>;
    fn publish(&mut self) -> Result<(), Error>;
    fn verify(&self) -> Result<(), Error>;
}

pub trait DownloadFiles: Send + Sync {
    fn stage(&self, intent: &DownloadIntent) -> Result<Box<dyn DownloadSlot>, Error>;
    /// Only the matching operation's private bookkeeping may be removed.
    fn complete(
        &self,
        root: LibraryRootId,
        operation: Uuid,
        batch_digest: &str,
    ) -> Result<(), Error>;
}
