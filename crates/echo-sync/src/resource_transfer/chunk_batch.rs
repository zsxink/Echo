//! Validation and durability for one bounded group within an upload.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};

use echo_core::domain::sync::{DeviceId, SyncBinding};

use super::{regular_file, FileResourceStore, TransferError, TransferProgress};
use crate::protocol::MAX_RESOURCE_CHUNK_BYTES;

/// Maximum number of slices per resource checkpoint group.
pub const MAX_RESOURCE_BATCH_CHUNKS: usize = 4;

/// Configured upper bound on chunks accumulated for one resource checkpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceBatchSize(usize);

impl ResourceBatchSize {
    /// Use the original single-chunk transfer path.
    pub const SINGLE: Self = Self(1);

    /// Accept a size between one chunk and the shared protocol maximum.
    #[must_use]
    pub const fn new(chunks: usize) -> Option<Self> {
        if chunks == 0 || chunks > MAX_RESOURCE_BATCH_CHUNKS {
            None
        } else {
            Some(Self(chunks))
        }
    }

    /// Return the largest group this transfer may accumulate.
    #[must_use]
    pub const fn chunks(self) -> usize {
        self.0
    }
}

impl Default for ResourceBatchSize {
    fn default() -> Self {
        Self(2)
    }
}

/// One independently verified slice of a resource upload.
#[derive(Clone, Copy, Debug)]
pub struct ResourceChunk<'a> {
    /// Zero-based index of the 4 MiB slice.
    pub index: u32,
    /// The raw BLAKE3 digest of this slice.
    pub digest: [u8; 32],
    /// The media bytes for the slice, without request framing.
    pub bytes: &'a [u8],
}

fn validate_chunks(chunks: &[ResourceChunk<'_>]) -> Result<(), TransferError> {
    if chunks.is_empty()
        || chunks.len() > MAX_RESOURCE_BATCH_CHUNKS
        || chunks.windows(2).any(|pair| pair[0].index >= pair[1].index)
        || chunks.iter().any(|chunk| {
            chunk.bytes.is_empty()
                || chunk.bytes.len() > MAX_RESOURCE_CHUNK_BYTES
                || blake3::hash(chunk.bytes).as_bytes() != &chunk.digest
        })
    {
        return Err(TransferError::Invalid);
    }
    Ok(())
}

fn offset(index: u32) -> u64 {
    u64::from(index) * MAX_RESOURCE_CHUNK_BYTES as u64
}

fn new_ranges<'a>(
    progress: &TransferProgress,
    file: &mut File,
    chunks: &[ResourceChunk<'a>],
) -> Result<Vec<ResourceChunk<'a>>, TransferError> {
    let mut new = Vec::with_capacity(chunks.len());
    let mut stored = Vec::new();
    for &chunk in chunks {
        let position = offset(chunk.index);
        let resource_length = progress.resource.length;
        let length = resource_length
            .saturating_sub(position)
            .min(MAX_RESOURCE_CHUNK_BYTES as u64);
        if position >= resource_length || chunk.bytes.len() as u64 != length {
            return Err(TransferError::Invalid);
        }
        if progress.complete || progress.confirmed_chunks.contains(&chunk.index) {
            stored.resize(chunk.bytes.len(), 0);
            file.seek(SeekFrom::Start(position))?;
            file.read_exact(&mut stored)?;
            if stored != chunk.bytes {
                return Err(TransferError::Conflict);
            }
        } else {
            new.push(chunk);
        }
    }
    Ok(new)
}

impl FileResourceStore {
    pub(super) fn write_chunk_batch(
        &self,
        binding: SyncBinding,
        owner: DeviceId,
        upload: &str,
        chunks: &[ResourceChunk<'_>],
    ) -> Result<TransferProgress, TransferError> {
        validate_chunks(chunks)?;
        let partition = self.locks.partition(binding)?;
        let _scope = partition
            .lifecycle
            .read()
            .map_err(|_| TransferError::Conflict)?;
        let directory = self.directory(binding)?;
        let initial = Self::load(&directory, binding, owner, upload)?;
        let resource_lock = partition.resource(&initial.progress.resource.content_hash)?;
        let _resource = resource_lock.lock().map_err(|_| TransferError::Conflict)?;
        let mut checkpoint = Self::load(&directory, binding, owner, upload)?;
        if checkpoint.progress.resource != initial.progress.resource {
            return Err(TransferError::Conflict);
        }
        let filename = if checkpoint.progress.complete {
            format!("{}.blob", checkpoint.progress.resource.content_hash)
        } else {
            format!("{upload}.part")
        };
        let path = directory.join(filename);
        regular_file(&path)?;
        let mut file = OpenOptions::new()
            .read(true)
            .write(!checkpoint.progress.complete)
            .open(path)?;
        let new = new_ranges(&checkpoint.progress, &mut file, chunks)?;
        if new.is_empty() {
            Self::sync_checkpoint_directory(&directory)?;
            return Ok(checkpoint.progress);
        }
        for chunk in &new {
            file.seek(SeekFrom::Start(offset(chunk.index)))?;
            file.write_all(chunk.bytes)?;
        }
        #[cfg(test)]
        super::chunk_batch_tests::before_part_sync()?;
        file.sync_all()?;
        checkpoint
            .progress
            .confirmed_chunks
            .extend(new.iter().map(|chunk| chunk.index));
        checkpoint.progress.confirmed_chunks.sort_unstable();
        Self::save(&directory, &checkpoint)?;
        Ok(checkpoint.progress)
    }
}
