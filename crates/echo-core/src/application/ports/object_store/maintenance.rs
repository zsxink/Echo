//! Remote enumeration and conditional deletion used only by explicit
//! maintenance. Ordinary publication never lists the bucket or deletes
//! originals.
use super::StoreResult;
use crate::domain::object_store::maintenance::VersioningState;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteObject {
    /// Key relative to the configured scope prefix.
    pub key: String,
    pub byte_len: u64,
    /// Opaque conditional-delete token (the object `ETag`).
    pub token: String,
    pub modified_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultipartUpload {
    /// Target key relative to the configured scope prefix.
    pub key: String,
    pub upload_id: String,
    pub initiated_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectVersion {
    pub key: String,
    pub version_id: String,
    pub is_latest: bool,
    pub delete_marker: bool,
    pub byte_len: u64,
    pub modified_epoch_secs: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VersionListing {
    pub state: VersioningState,
    pub versions: Vec<ObjectVersion>,
}

/// Strict full-prefix enumeration and conditional deletion. Implementations
/// must fail rather than return a partial or ambiguous listing.
pub trait MaintenanceStore: Send + Sync {
    /// List every object under `prefix` relative to the configured scope.
    ///
    /// # Errors
    /// Rejects denied, missing or malformed pagination and transport failures.
    fn list_objects(&self, prefix: &str) -> StoreResult<Vec<RemoteObject>>;

    /// Read object metadata, including the exact `ETag` used for conditions.
    ///
    /// # Errors
    /// Returns `Missing` for 404 and propagates permission/transport errors.
    fn head_object(&self, key: &str) -> StoreResult<RemoteObject>;

    /// Read a bounded object body for claim/page verification.
    ///
    /// # Errors
    /// Rejects missing, oversized or unreadable objects.
    fn read_object(&self, key: &str, limit: usize) -> StoreResult<Vec<u8>>;

    /// List incomplete multipart uploads under `prefix`.
    ///
    /// # Errors
    /// Rejects malformed pagination, permission and transport failures.
    fn list_multipart_uploads(&self, prefix: &str) -> StoreResult<Vec<MultipartUpload>>;

    /// Read bucket versioning state and all versions under `prefix`.
    ///
    /// # Errors
    /// Reports missing permission or malformed version listings; callers may
    /// treat this as an unknown physical-cost limitation.
    fn list_versions(&self, prefix: &str) -> StoreResult<VersionListing>;

    /// Conditionally delete an object only when its `ETag` still matches.
    ///
    /// # Errors
    /// Returns `Denied` without network when the credential lacks cleanup
    /// permission, `Changed` on 412, `Missing` on 404 and `Unknown` when the
    /// outcome cannot be verified.
    fn delete_object(&self, key: &str, token: &str) -> StoreResult<()>;
}
