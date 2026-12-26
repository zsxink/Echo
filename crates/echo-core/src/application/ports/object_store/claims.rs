//! Conditional claim storage, final-object metadata and guarded transfer
//! hooks used by Core claim coordination. No transport types cross this port.
use super::StoreResult;
use crate::domain::library::LibraryRelativePath;
use crate::domain::object_store::{Claim, Digest, Resource};
use crate::LibraryRootId;
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservedClaim {
    pub claim: Claim,
    /// Opaque conditional token (the object `ETag`) for replacement/deletion.
    pub token: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OriginalMetadata {
    pub byte_len: u64,
    pub token: String,
}

/// Conditional access to one digest's claim/completion record plus the final
/// original metadata needed to verify a completion without reading bytes.
pub trait ClaimStore: Send + Sync {
    fn read_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
    ) -> StoreResult<Option<ObservedClaim>>;
    fn create_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        claim: &Claim,
    ) -> StoreResult<String>;
    fn replace_claim(
        &self,
        resource_space_id: Uuid,
        digest: Digest,
        expected: &str,
        claim: &Claim,
    ) -> StoreResult<String>;
    fn delete_claim(&self, resource_space_id: Uuid, digest: Digest, token: &str)
        -> StoreResult<()>;
    fn head_original(&self, resource: &Resource) -> StoreResult<Option<OriginalMetadata>>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UploadedOriginal {
    Indexed,
    Verified { token: String },
}

/// Guard called by the uploader while it transfers one original under a claim.
pub trait ClaimGuard {
    /// Cheap local check; renew only when the renewal interval elapsed.
    fn check(&mut self) -> StoreResult<()>;
    /// Verify or renew ownership before a single PUT or a new part.
    fn before_write(&mut self) -> StoreResult<()> {
        self.check()
    }
    /// Verify or renew ownership before conditional multipart completion.
    fn before_complete(&mut self) -> StoreResult<()> {
        self.check()
    }
    fn trusted_resource(&self) -> Option<&Resource> {
        None
    }
}

/// One original transfer that obeys the claim guard before every write and
/// completion. Implementations must keep the final key conditional.
pub trait OriginalTransfer {
    fn transfer(
        &mut self,
        resource: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal>;
}

impl<F> OriginalTransfer for F
where
    F: FnMut(&Resource, &mut dyn ClaimGuard) -> StoreResult<UploadedOriginal>,
{
    fn transfer(
        &mut self,
        resource: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        self(resource, guard)
    }
}

/// Factory for one guarded original transfer rooted at a library-relative
/// path. Adapters resolve the path and own checkpoint storage; Core never sees
/// absolute paths or transport types.
pub trait LocalOriginalTransferSource: Send + Sync {
    /// # Errors
    /// Reports a missing/unreadable source or an unavailable checkpoint.
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
        resource: &Resource,
    ) -> StoreResult<Box<dyn OriginalTransfer>>;
}
