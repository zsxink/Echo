//! Switchable network and bounded fault injection around the production
//! [`S3Transport`]. Every transfer still goes through the real adapter; only
//! connectivity loss and one lost publication response are simulated.

use echo_core::application::ports::object_store::claims::{
    ClaimGuard, LocalOriginalTransferSource, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::Snapshot;
use echo_core::application::ports::object_store::{
    Condition, StoreError, StoreResult, VersionStore,
};
use echo_core::domain::ids::LibraryRootId;
use echo_core::domain::object_store::{Digest, Resource};
use echo_desktop::runtime::object_store::{
    ObjectStoreRoundContext, ObjectStoreRuntimeError, ObjectStoreSession, ObjectStoreTransport,
    S3Transport,
};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// Lost-response fault states on the guarded version port.
pub const FAULT_NONE: u8 = 0;
/// The next successful publication response is dropped.
pub const FAULT_ARMED: u8 = 1;
/// Publication succeeded remotely; the next head read reports unavailable.
pub const FAULT_HEAD_PENDING: u8 = 2;
/// The single lost response has been fully consumed.
pub const FAULT_DONE: u8 = 3;

/// Per-digest count and bytes of guarded original transfers attempted.
#[derive(Default)]
pub struct TransferStats {
    counts: Mutex<BTreeMap<String, (usize, u64)>>,
}

impl TransferStats {
    fn record(&self, digest: &str, byte_len: u64) {
        let mut counts = self
            .counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = counts.entry(digest.to_owned()).or_insert((0, 0));
        entry.0 += 1;
        entry.1 += byte_len;
        drop(counts);
    }

    pub fn reset(&self) {
        self.counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    pub fn for_digest(&self, digest: Digest) -> (usize, u64) {
        self.counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&digest.to_string())
            .copied()
            .unwrap_or((0, 0))
    }

    pub fn total(&self) -> (usize, u64) {
        self.counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .fold((0, 0), |(calls, bytes), (n, b)| (calls + n, bytes + b))
    }
}

struct CountingTransferSource {
    inner: Arc<dyn LocalOriginalTransferSource>,
    stats: Arc<TransferStats>,
}

impl LocalOriginalTransferSource for CountingTransferSource {
    fn open(
        &self,
        root: LibraryRootId,
        path: &echo_core::domain::library::LibraryRelativePath,
        resource: &Resource,
    ) -> StoreResult<Box<dyn OriginalTransfer>> {
        let transfer = self.inner.open(root, path, resource)?;
        Ok(Box::new(CountingTransfer {
            inner: transfer,
            stats: self.stats.clone(),
        }))
    }
}

struct CountingTransfer {
    inner: Box<dyn OriginalTransfer>,
    stats: Arc<TransferStats>,
}

impl OriginalTransfer for CountingTransfer {
    fn transfer(
        &mut self,
        resource: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        self.stats
            .record(&resource.digest.to_string(), resource.byte_len);
        self.inner.transfer(resource, guard)
    }
}

struct FaultyVersionStore {
    inner: Arc<dyn VersionStore>,
    fault: Arc<AtomicU8>,
}

impl VersionStore for FaultyVersionStore {
    fn head(&self, known: Option<&str>) -> StoreResult<Option<Snapshot>> {
        if self
            .fault
            .compare_exchange(
                FAULT_HEAD_PENDING,
                FAULT_DONE,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
        {
            return Err(StoreError::Unavailable);
        }
        self.inner.head(known)
    }

    fn publish(
        &self,
        condition: Condition<'_>,
        candidate: &echo_core::domain::object_store::Head,
    ) -> StoreResult<String> {
        let result = self.inner.publish(condition, candidate);
        if result.is_ok()
            && self
                .fault
                .compare_exchange(
                    FAULT_ARMED,
                    FAULT_HEAD_PENDING,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
        {
            return Err(StoreError::Unknown);
        }
        result
    }

    fn page(&self, reference: &echo_core::domain::object_store::PageRef) -> StoreResult<Vec<u8>> {
        self.inner.page(reference)
    }

    fn create_page(
        &self,
        reference: &echo_core::domain::object_store::PageRef,
        bytes: &[u8],
    ) -> StoreResult<()> {
        self.inner.create_page(reference, bytes)
    }
}

/// Production S3 transport with a switchable network and bounded fault
/// injection on the publication response.
pub struct SwitchTransport {
    inner: S3Transport,
    online: AtomicBool,
    fault: Arc<AtomicU8>,
    stats: Arc<TransferStats>,
}

impl SwitchTransport {
    pub fn new(inner: S3Transport, online: bool) -> Self {
        Self {
            inner,
            online: AtomicBool::new(online),
            fault: Arc::new(AtomicU8::new(FAULT_NONE)),
            stats: Arc::new(TransferStats::default()),
        }
    }

    pub fn set_online(&self, online: bool) {
        self.online.store(online, Ordering::SeqCst);
    }

    pub fn arm_lost_response(&self) {
        self.fault.store(FAULT_ARMED, Ordering::SeqCst);
    }

    pub fn fault_state(&self) -> u8 {
        self.fault.load(Ordering::SeqCst)
    }

    pub fn stats(&self) -> &TransferStats {
        &self.stats
    }

    fn ensure_online(&self) -> Result<(), ObjectStoreRuntimeError> {
        if self.online.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(ObjectStoreRuntimeError::Store(StoreError::Unavailable))
        }
    }

    fn wrap(&self, mut session: ObjectStoreSession) -> ObjectStoreSession {
        session.version = Arc::new(FaultyVersionStore {
            inner: session.version,
            fault: self.fault.clone(),
        });
        if let Some(upload) = session.upload.take() {
            session.upload = Some(Arc::new(CountingTransferSource {
                inner: upload,
                stats: self.stats.clone(),
            }));
        }
        session
    }
}

impl ObjectStoreTransport for SwitchTransport {
    fn connect(
        &self,
        config: &echo_desktop::runtime::object_store::ObjectStoreConfig,
        credential: &echo_desktop::runtime::object_store::ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.ensure_online()?;
        let session = self.inner.connect(config, credential, context)?;
        Ok(self.wrap(session))
    }

    fn connect_read_only(
        &self,
        config: &echo_desktop::runtime::object_store::ObjectStoreConfig,
        credential: &echo_desktop::runtime::object_store::ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.ensure_online()?;
        self.inner.connect_read_only(config, credential, context)
    }

    fn connect_repair(
        &self,
        config: &echo_desktop::runtime::object_store::ObjectStoreConfig,
        credential: &echo_desktop::runtime::object_store::ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.ensure_online()?;
        self.inner.connect_repair(config, credential, context)
    }

    fn connect_repair_read_only(
        &self,
        config: &echo_desktop::runtime::object_store::ObjectStoreConfig,
        credential: &echo_desktop::runtime::object_store::ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.ensure_online()?;
        self.inner
            .connect_repair_read_only(config, credential, context)
    }

    fn connect_maintenance_read_only(
        &self,
        config: &echo_desktop::runtime::object_store::ObjectStoreConfig,
        credential: &echo_desktop::runtime::object_store::ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.ensure_online()?;
        self.inner
            .connect_maintenance_read_only(config, credential, context)
    }

    fn connect_maintenance(
        &self,
        config: &echo_desktop::runtime::object_store::ObjectStoreConfig,
        credential: &echo_desktop::runtime::object_store::ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.ensure_online()?;
        self.inner.connect_maintenance(config, credential, context)
    }
}
