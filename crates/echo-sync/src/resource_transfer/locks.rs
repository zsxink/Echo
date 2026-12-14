//! Partition lifecycle and per-content serialization for private transfer files.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock, RwLockWriteGuard, TryLockError, Weak};

use echo_core::domain::sync::SyncBinding;

use super::TransferError;

#[derive(Default)]
pub(super) struct StoreLocks {
    partitions: Mutex<HashMap<[u8; 32], Weak<PartitionLocks>>>,
}

#[derive(Default)]
pub(super) struct PartitionLocks {
    // Cleanup owns the write side. Transfers share the read side, then lock
    // their content hash, so peers transferring unrelated bytes can progress.
    pub(super) lifecycle: RwLock<()>,
    // Only the bounded active-part count and creation need this shared mutex.
    pub(super) admission: Mutex<()>,
    resources: Mutex<HashMap<String, Weak<Mutex<()>>>>,
}

impl StoreLocks {
    pub(super) fn partition(
        &self,
        binding: SyncBinding,
    ) -> Result<Arc<PartitionLocks>, TransferError> {
        let encoded = serde_json::to_vec(&binding).map_err(|_| TransferError::Invalid)?;
        let key = *blake3::hash(&encoded).as_bytes();
        let mut partitions = self
            .partitions
            .lock()
            .map_err(|_| TransferError::Conflict)?;
        partitions.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = partitions.get(&key).and_then(Weak::upgrade) {
            return Ok(lock);
        }
        let lock = Arc::new(PartitionLocks::default());
        partitions.insert(key, Arc::downgrade(&lock));
        drop(partitions);
        Ok(lock)
    }
}

impl PartitionLocks {
    pub(super) fn try_cleanup(&self) -> Result<RwLockWriteGuard<'_, ()>, TransferError> {
        // A queued writer can keep unrelated transfers from acquiring a read
        // guard. Live-cache maintenance is retryable on the next cycle.
        self.lifecycle.try_write().map_err(|error| match error {
            TryLockError::WouldBlock => std::io::Error::from(std::io::ErrorKind::WouldBlock).into(),
            TryLockError::Poisoned(_) => TransferError::Conflict,
        })
    }

    pub(super) fn resource(&self, hash: &str) -> Result<Arc<Mutex<()>>, TransferError> {
        let mut resources = self.resources.lock().map_err(|_| TransferError::Conflict)?;
        resources.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = resources.get(hash).and_then(Weak::upgrade) {
            return Ok(lock);
        }
        let lock = Arc::new(Mutex::new(()));
        resources.insert(hash.to_owned(), Arc::downgrade(&lock));
        drop(resources);
        Ok(lock)
    }
}
