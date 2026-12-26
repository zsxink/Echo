//! Binding-epoch fence and port wrappers for one single-flight round.
//!
//! Pause, cancel, unbind and library switches invalidate the fence. Network
//! responses, content streams, downloads and uploads re-check it before a
//! late callback can reach a directory commit or a status update.

use super::state::Inner;
use super::transport::ObjectStoreSession;
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, ClaimStore, LocalOriginalTransferSource, ObservedClaim, OriginalMetadata,
    OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::download::{
    DownloadFiles, DownloadIntent, DownloadSlot, Prefix,
};
use echo_core::application::ports::object_store::maintenance::{
    MaintenanceStore, MultipartUpload, RemoteObject, VersionListing,
};
use echo_core::application::ports::object_store::{
    ContentStore, ContentStream, LocalOriginalSource, Start, StoreError, StoreResult, VersionStore,
};
use echo_core::domain::library::LibraryRelativePath;
use echo_core::domain::object_store::{Claim, Digest, PageRef, Resource};
use echo_core::error::Error as CoreError;
use echo_core::LibraryRootId;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

/// Cloneable guard handed to transport adapters and checked by fenced ports.
#[derive(Clone)]
pub struct RoundFence {
    inner: Weak<Inner>,
    epoch: u64,
    root: LibraryRootId,
    cancel: Arc<AtomicBool>,
}

impl RoundFence {
    pub(super) const fn new(
        inner: Weak<Inner>,
        epoch: u64,
        root: LibraryRootId,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            inner,
            epoch,
            root,
            cancel,
        }
    }

    /// Whether this round still targets the active, unmodified binding.
    #[must_use]
    pub fn is_current(&self) -> bool {
        if self.cancel.load(Ordering::Acquire) {
            return false;
        }
        let Some(inner) = self.inner.upgrade() else {
            return false;
        };
        let epoch = {
            let state = inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.epoch
        };
        if epoch != self.epoch {
            return false;
        }
        inner
            .libraries
            .active_root()
            .ok()
            .flatten()
            .is_some_and(|root| root.id() == self.root)
    }

    /// Guard for a transport, download or upload callback.
    ///
    /// # Errors
    /// Returns [`StoreError::Cancelled`] after binding invalidation.
    pub fn check(&self) -> StoreResult<()> {
        if self.is_current() {
            Ok(())
        } else {
            Err(StoreError::Cancelled)
        }
    }

    pub(super) fn cancelled(&self) -> bool {
        !self.is_current()
    }
}

pub(super) struct FencedVersionStore {
    inner: Arc<dyn VersionStore>,
    fence: RoundFence,
}

impl FencedVersionStore {
    pub(super) fn new(inner: Arc<dyn VersionStore>, fence: RoundFence) -> Self {
        Self { inner, fence }
    }

    fn after<T>(&self, result: StoreResult<T>) -> StoreResult<T> {
        self.fence.check()?;
        result
    }
}

impl VersionStore for FencedVersionStore {
    fn head(
        &self,
        known: Option<&str>,
    ) -> StoreResult<Option<echo_core::application::ports::object_store::Snapshot>> {
        self.fence.check()?;
        let result = self.inner.head(known);
        self.after(result)
    }

    fn publish(
        &self,
        condition: echo_core::application::ports::object_store::Condition<'_>,
        candidate: &echo_core::domain::object_store::Head,
    ) -> StoreResult<String> {
        self.fence.check()?;
        let result = self.inner.publish(condition, candidate);
        self.after(result)
    }

    fn page(&self, reference: &PageRef) -> StoreResult<Vec<u8>> {
        self.fence.check()?;
        let result = self.inner.page(reference);
        self.after(result)
    }

    fn create_page(&self, reference: &PageRef, bytes: &[u8]) -> StoreResult<()> {
        self.fence.check()?;
        let result = self.inner.create_page(reference, bytes);
        self.after(result)
    }
}

pub(super) struct FencedContentStore {
    inner: Arc<dyn ContentStore>,
    fence: RoundFence,
}

impl FencedContentStore {
    pub(super) fn new(inner: Arc<dyn ContentStore>, fence: RoundFence) -> Self {
        Self { inner, fence }
    }
}

impl ContentStore for FencedContentStore {
    fn open(&self, resource: &Resource, start: Start<'_>) -> StoreResult<ContentStream> {
        self.fence.check()?;
        let stream = self.inner.open(resource, start)?;
        self.fence.check()?;
        let ContentStream { reader, token } = stream;
        Ok(ContentStream {
            reader: Box::new(FencedReader::new(reader, self.fence.clone())),
            token,
        })
    }

    fn create(&self, resource: &Resource, reader: &mut dyn Read) -> StoreResult<String> {
        self.fence.check()?;
        let mut fenced = FencedReader::new(reader, self.fence.clone());
        let result = self.inner.create(resource, &mut fenced);
        self.fence.check()?;
        result
    }
}

pub(super) struct FencedLocalOriginalSource {
    inner: Arc<dyn LocalOriginalSource>,
    fence: RoundFence,
}

impl FencedLocalOriginalSource {
    pub(super) fn new(inner: Arc<dyn LocalOriginalSource>, fence: RoundFence) -> Self {
        Self { inner, fence }
    }
}

impl LocalOriginalSource for FencedLocalOriginalSource {
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
    ) -> Result<Option<Box<dyn Read + Send>>, CoreError> {
        if self.fence.cancelled() {
            return Err(binding_changed());
        }
        let opened = self.inner.open(root, path)?;
        if self.fence.cancelled() {
            return Err(binding_changed());
        }
        Ok(opened.map(|reader| {
            Box::new(FencedReader::new(reader, self.fence.clone())) as Box<dyn Read + Send>
        }))
    }
}

pub(super) struct FencedLocalOriginalTransferSource {
    inner: Arc<dyn LocalOriginalTransferSource>,
    fence: RoundFence,
}

impl FencedLocalOriginalTransferSource {
    pub(super) fn new(inner: Arc<dyn LocalOriginalTransferSource>, fence: RoundFence) -> Self {
        Self { inner, fence }
    }
}

impl LocalOriginalTransferSource for FencedLocalOriginalTransferSource {
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
        resource: &Resource,
    ) -> StoreResult<Box<dyn OriginalTransfer>> {
        self.fence.check()?;
        let transfer = self.inner.open(root, path, resource)?;
        self.fence.check()?;
        Ok(Box::new(FencedOriginalTransfer {
            inner: transfer,
            fence: self.fence.clone(),
        }))
    }
}

struct FencedOriginalTransfer {
    inner: Box<dyn OriginalTransfer>,
    fence: RoundFence,
}

impl OriginalTransfer for FencedOriginalTransfer {
    fn transfer(
        &mut self,
        resource: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        self.fence.check()?;
        let outcome = self.inner.transfer(resource, guard);
        self.fence.check()?;
        outcome
    }
}

pub(super) struct FencedMaintenanceStore {
    inner: Arc<dyn MaintenanceStore>,
    fence: RoundFence,
}

impl FencedMaintenanceStore {
    pub(super) fn new(inner: Arc<dyn MaintenanceStore>, fence: RoundFence) -> Self {
        Self { inner, fence }
    }

    fn after<T>(&self, result: StoreResult<T>) -> StoreResult<T> {
        self.fence.check()?;
        result
    }
}

impl MaintenanceStore for FencedMaintenanceStore {
    fn list_objects(&self, prefix: &str) -> StoreResult<Vec<RemoteObject>> {
        self.fence.check()?;
        let result = self.inner.list_objects(prefix);
        self.after(result)
    }

    fn head_object(&self, key: &str) -> StoreResult<RemoteObject> {
        self.fence.check()?;
        let result = self.inner.head_object(key);
        self.after(result)
    }

    fn read_object(&self, key: &str, limit: usize) -> StoreResult<Vec<u8>> {
        self.fence.check()?;
        let result = self.inner.read_object(key, limit);
        self.after(result)
    }

    fn list_multipart_uploads(&self, prefix: &str) -> StoreResult<Vec<MultipartUpload>> {
        self.fence.check()?;
        let result = self.inner.list_multipart_uploads(prefix);
        self.after(result)
    }

    fn list_versions(&self, prefix: &str) -> StoreResult<VersionListing> {
        self.fence.check()?;
        let result = self.inner.list_versions(prefix);
        self.after(result)
    }

    fn delete_object(&self, key: &str, token: &str) -> StoreResult<()> {
        self.fence.check()?;
        let result = self.inner.delete_object(key, token);
        self.after(result)
    }
}

pub(super) struct FencedClaimStore {
    inner: Arc<dyn ClaimStore>,
    fence: RoundFence,
}

impl FencedClaimStore {
    pub(super) fn new(inner: Arc<dyn ClaimStore>, fence: RoundFence) -> Self {
        Self { inner, fence }
    }

    fn after<T>(&self, result: StoreResult<T>) -> StoreResult<T> {
        self.fence.check()?;
        result
    }
}

impl ClaimStore for FencedClaimStore {
    fn read_claim(
        &self,
        resource_space_id: uuid::Uuid,
        digest: Digest,
    ) -> StoreResult<Option<ObservedClaim>> {
        self.fence.check()?;
        let result = self.inner.read_claim(resource_space_id, digest);
        self.after(result)
    }

    fn create_claim(
        &self,
        resource_space_id: uuid::Uuid,
        digest: Digest,
        claim: &Claim,
    ) -> StoreResult<String> {
        self.fence.check()?;
        let result = self.inner.create_claim(resource_space_id, digest, claim);
        self.after(result)
    }

    fn replace_claim(
        &self,
        resource_space_id: uuid::Uuid,
        digest: Digest,
        expected: &str,
        claim: &Claim,
    ) -> StoreResult<String> {
        self.fence.check()?;
        let result = self
            .inner
            .replace_claim(resource_space_id, digest, expected, claim);
        self.after(result)
    }

    fn delete_claim(
        &self,
        resource_space_id: uuid::Uuid,
        digest: Digest,
        token: &str,
    ) -> StoreResult<()> {
        self.fence.check()?;
        let result = self.inner.delete_claim(resource_space_id, digest, token);
        self.after(result)
    }

    fn head_original(&self, resource: &Resource) -> StoreResult<Option<OriginalMetadata>> {
        self.fence.check()?;
        let result = self.inner.head_original(resource);
        self.after(result)
    }
}

pub(super) struct FencedDownloadFiles {
    inner: Arc<dyn DownloadFiles>,
    fence: RoundFence,
}

impl FencedDownloadFiles {
    pub(super) fn new(inner: Arc<dyn DownloadFiles>, fence: RoundFence) -> Self {
        Self { inner, fence }
    }
}

impl DownloadFiles for FencedDownloadFiles {
    fn stage(&self, intent: &DownloadIntent) -> Result<Box<dyn DownloadSlot>, CoreError> {
        if self.fence.cancelled() {
            return Err(binding_changed());
        }
        let slot = self.inner.stage(intent)?;
        if self.fence.cancelled() {
            return Err(binding_changed());
        }
        Ok(Box::new(FencedDownloadSlot {
            inner: slot,
            fence: self.fence.clone(),
        }))
    }

    fn complete(
        &self,
        root: LibraryRootId,
        operation: uuid::Uuid,
        batch_digest: &str,
    ) -> Result<(), CoreError> {
        if self.fence.cancelled() {
            return Err(binding_changed());
        }
        self.inner.complete(root, operation, batch_digest)?;
        if self.fence.cancelled() {
            return Err(binding_changed());
        }
        Ok(())
    }
}

struct FencedDownloadSlot {
    inner: Box<dyn DownloadSlot>,
    fence: RoundFence,
}

impl FencedDownloadSlot {
    fn check(&self) -> Result<(), CoreError> {
        if self.fence.cancelled() {
            Err(binding_changed())
        } else {
            Ok(())
        }
    }
}

impl Write for FencedDownloadSlot {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.fence.cancelled() {
            return Err(io::Error::other("object-store binding changed"));
        }
        let written = self.inner.write(buf)?;
        if self.fence.cancelled() {
            return Err(io::Error::other("object-store binding changed"));
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl DownloadSlot for FencedDownloadSlot {
    fn restore(&mut self) -> Result<Option<Prefix>, CoreError> {
        self.check()?;
        let prefix = self.inner.restore()?;
        self.check()?;
        Ok(prefix)
    }

    fn restart(&mut self) -> Result<(), CoreError> {
        self.check()?;
        self.inner.restart()?;
        self.check()
    }

    fn persist(&mut self, prefix: &Prefix) -> Result<(), CoreError> {
        self.check()?;
        self.inner.persist(prefix)?;
        self.check()
    }

    fn publish(&mut self) -> Result<(), CoreError> {
        self.check()?;
        self.inner.publish()?;
        self.check()
    }

    fn verify(&self) -> Result<(), CoreError> {
        self.check()?;
        self.inner.verify()
    }
}

struct FencedReader<R> {
    inner: R,
    fence: RoundFence,
}

impl<R> FencedReader<R> {
    const fn new(inner: R, fence: RoundFence) -> Self {
        Self { inner, fence }
    }
}

impl<R: Read> Read for FencedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.fence.cancelled() {
            return Err(io::Error::other("object-store binding changed"));
        }
        let read = self.inner.read(buf)?;
        if self.fence.cancelled() {
            return Err(io::Error::other("object-store binding changed"));
        }
        Ok(read)
    }
}

fn binding_changed() -> CoreError {
    CoreError::conflict("object-store binding changed")
}

/// Wrap every port exposed by one session in the same binding fence. Late
/// callbacks after pause/cancel/unbind/switch fail with `Cancelled`.
pub(super) fn fenced_session(
    session: ObjectStoreSession,
    fence: &RoundFence,
) -> ObjectStoreSession {
    ObjectStoreSession {
        version: Arc::new(FencedVersionStore::new(session.version, fence.clone())),
        content: session
            .content
            .map(|store| Arc::new(FencedContentStore::new(store, fence.clone())) as _),
        originals: session
            .originals
            .map(|source| Arc::new(FencedLocalOriginalSource::new(source, fence.clone())) as _),
        download: session
            .download
            .map(|files| Arc::new(FencedDownloadFiles::new(files, fence.clone())) as _),
        maintenance: session
            .maintenance
            .map(|store| Arc::new(FencedMaintenanceStore::new(store, fence.clone())) as _),
        claims: session
            .claims
            .map(|store| Arc::new(FencedClaimStore::new(store, fence.clone())) as _),
        upload: session.upload.map(|source| {
            Arc::new(FencedLocalOriginalTransferSource::new(
                source,
                fence.clone(),
            )) as _
        }),
    }
}
