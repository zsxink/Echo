//! Durable, content-addressed resource transfer. Network paths never become disk paths.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use echo_core::domain::sync::{DeviceId, SyncBinding};
use serde::{Deserialize, Serialize};

use crate::protocol::{validate_resource, ResourceRefDto, MAX_RESOURCE_CHUNK_BYTES};

mod chunk_batch;
#[cfg(any(test, feature = "client", feature = "server"))]
pub(crate) mod chunk_batch_wire;
mod completions;
mod files;
mod local_import;
mod locks;
pub use chunk_batch::{ResourceBatchSize, ResourceChunk, MAX_RESOURCE_BATCH_CHUNKS};
pub(crate) use files::validate_hash;
use files::{
    content_verification_error, existing_directory, regular_file, resumable_part, safe_directory,
    sync_directory, verify_cached_blob, verify_file,
};

/// The upper resource size limit also bounds checkpoint metadata (4,096 chunks).
pub const MAX_RESOURCE_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const MAX_ACTIVE_UPLOADS: usize = 32;

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct PrepareResource {
    pub binding: SyncBinding,
    pub resource: ResourceRefDto,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct TransferProgress {
    pub upload_id: String,
    pub resource: ResourceRefDto,
    pub chunk_size: usize,
    pub confirmed_chunks: Vec<u32>,
    pub complete: bool,
}

#[derive(Clone, Debug)]
pub struct DownloadChunk {
    pub bytes: Vec<u8>,
    pub total_length: u64,
    pub content_hash: String,
    pub chunk_hash: String,
}

#[derive(Debug)]
pub enum TransferError {
    Invalid,
    Unknown,
    Conflict,
    Capacity,
    /// The storage adapter does not support atomic group writes.
    BatchUnsupported,
    Storage(std::io::Error),
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "invalid resource transfer",
            Self::Unknown => "resource transfer unavailable",
            Self::Conflict => "resource transfer content mismatch",
            Self::Capacity => "resource transfer capacity exceeded",
            Self::BatchUnsupported => "resource chunk batches are unsupported",
            Self::Storage(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                "resource storage busy; retry cleanup"
            }
            Self::Storage(_) => "resource storage unavailable",
        })
    }
}
impl std::error::Error for TransferError {}
impl From<std::io::Error> for TransferError {
    fn from(value: std::io::Error) -> Self {
        Self::Storage(value)
    }
}

/// Storage operations are blocking and are invoked on the blocking executor.
/// Implementations must scope every handle and digest to the supplied binding.
pub trait ResourceTransferPort: Send + Sync {
    /// Declare or resume an upload owned by an authenticated device.
    ///
    /// # Errors
    /// Rejects unsafe metadata or unavailable storage.
    fn prepare(
        &self,
        owner: DeviceId,
        request: &PrepareResource,
    ) -> Result<TransferProgress, TransferError>;
    /// Persist one chunk before acknowledging its checkpoint.
    ///
    /// # Errors
    /// Rejects unknown handles, invalid ranges or inconsistent retries.
    fn write_chunk(
        &self,
        binding: SyncBinding,
        owner: DeviceId,
        upload: &str,
        index: u32,
        hash: &str,
        bytes: &[u8],
    ) -> Result<TransferProgress, TransferError>;
    /// Persist a bounded group and acknowledge it with one durable checkpoint.
    ///
    /// # Errors
    /// Returns `BatchUnsupported` when the adapter has only single writes.
    /// Rejects invalid batches, conflicting retries, or storage failures.
    fn write_chunks(
        &self,
        _binding: SyncBinding,
        _owner: DeviceId,
        _upload: &str,
        _chunks: &[ResourceChunk<'_>],
    ) -> Result<TransferProgress, TransferError> {
        Err(TransferError::BatchUnsupported)
    }
    /// Verify and publish immutable bytes.
    ///
    /// # Errors
    /// Rejects incomplete content or full-file digest mismatches.
    fn complete(
        &self,
        binding: SyncBinding,
        owner: DeviceId,
        upload: &str,
    ) -> Result<TransferProgress, TransferError>;
    /// Verify a declared resource is durably complete in this library partition.
    ///
    /// The default rejects access until an adapter implements content verification.
    ///
    /// # Errors
    /// Returns `Unknown` for absent completion and `Conflict` for damaged content.
    fn verify_complete(
        &self,
        _binding: SyncBinding,
        _resource: &ResourceRefDto,
    ) -> Result<(), TransferError> {
        Err(TransferError::Unknown)
    }

    /// Read a bounded range from a library-scoped completed resource.
    ///
    /// # Errors
    /// Rejects unknown resources, invalid ranges or storage failures.
    fn download(
        &self,
        binding: SyncBinding,
        hash: &str,
        offset: u64,
        length: usize,
    ) -> Result<DownloadChunk, TransferError>;
}

#[derive(Clone, Serialize, Deserialize)]
struct Checkpoint {
    owner: DeviceId,
    binding: SyncBinding,
    progress: TransferProgress,
}

/// App-private immutable content store.
///
/// Only digest-derived filenames are used. User-controlled relative paths are
/// metadata for later Core publication. Transfer checkpoints survive restart
/// for recovery; completed resources are explicitly reclaimed after use.
pub struct FileResourceStore {
    root: PathBuf,
    locks: locks::StoreLocks,
    completed_generation: AtomicU64,
    unsealed_completions: completions::UnsealedCompletions,
}

impl FileResourceStore {
    /// Open an app-private store. Existing symlink components are rejected.
    ///
    /// # Errors
    /// Reports an unsafe root or unavailable storage.
    pub fn new(root: PathBuf) -> Result<Self, TransferError> {
        safe_directory(&root)?;
        Ok(Self {
            root: fs::canonicalize(root)?,
            locks: locks::StoreLocks::default(),
            completed_generation: AtomicU64::new(0),
            unsealed_completions: completions::UnsealedCompletions::default(),
        })
    }

    /// Process-local invalidation signal for newly durable resource bytes.
    /// This is only a retry hint, never a content or durability proof.
    #[must_use]
    pub fn completion_generation(&self) -> u64 {
        self.completed_generation.load(Ordering::Acquire)
    }

    fn resource_completed(&self) {
        self.completed_generation.fetch_add(1, Ordering::Release);
    }

    /// Reclaim resources from completed transfers after the caller has safely
    /// consumed them. Incomplete uploads are retained for restart recovery.
    /// A blob shared with an incomplete transfer is retained as well.
    ///
    /// # Errors
    /// Reports unsafe or unavailable storage. A busy partition returns
    /// `TransferError::Storage` with `WouldBlock` so cleanup can be retried.
    pub fn cleanup_completed(&self, binding: SyncBinding) -> Result<(), TransferError> {
        self.cleanup_completed_resources(binding, None, None)
    }

    /// Check whether this partition has files that may require maintenance.
    ///
    /// # Errors
    /// Reports unsafe or unreadable cache storage.
    pub fn has_cached_transfers(&self, binding: SyncBinding) -> Result<bool, TransferError> {
        let partition = self.locks.partition(binding)?;
        let _scope = partition
            .lifecycle
            .read()
            .map_err(|_| TransferError::Conflict)?;
        let directory = self.partition_path(binding)?;
        match existing_directory(&directory) {
            Ok(()) => Ok(fs::read_dir(directory)?.next().transpose()?.is_some()),
            Err(TransferError::Unknown) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Reclaim selected completed resources after they have been published
    /// into the authoritative library. Other completed transfers are untouched.
    ///
    /// # Errors
    /// Reports unsafe or unavailable storage, including `WouldBlock` when
    /// cleanup must be retried because the partition is busy.
    pub fn cleanup_resources(
        &self,
        binding: SyncBinding,
        hashes: &[String],
    ) -> Result<(), TransferError> {
        if hashes.is_empty() {
            return Ok(());
        }
        self.cleanup_completed_resources(binding, Some(hashes), None)
    }

    /// Reclaim stale transfers not referenced by any durable library
    /// declaration. Recent uploads are retained because a peer uploads bytes
    /// just before submitting the mutation that declares them.
    ///
    /// # Errors
    /// Reports unsafe or unavailable storage, including `WouldBlock` when
    /// cleanup must be retried because the partition is busy.
    pub fn cleanup_stale(
        &self,
        binding: SyncBinding,
        referenced_hashes: &[String],
        max_age: Duration,
    ) -> Result<(), TransferError> {
        let partition = self.locks.partition(binding)?;
        let _scope = partition.try_cleanup()?;
        let directory = self.partition_path(binding)?;
        match existing_directory(&directory) {
            Ok(()) => {}
            Err(TransferError::Unknown) => return Ok(()),
            Err(error) => return Err(error),
        }
        local_import::cleanup_stale_snapshots(&directory, max_age)?;
        let referenced: std::collections::HashSet<&str> =
            referenced_hashes.iter().map(String::as_str).collect();
        let now = SystemTime::now();
        let mut stale = Vec::new();
        let mut retained_hashes = std::collections::HashSet::new();
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            regular_file(&path)?;
            let file = File::open(&path)?;
            let checkpoint: Checkpoint = serde_json::from_reader(file.take(2 * 1024 * 1024))
                .map_err(|_| TransferError::Conflict)?;
            if checkpoint.binding != binding {
                return Err(TransferError::Conflict);
            }
            let hash = checkpoint.progress.resource.content_hash;
            let age = fs::metadata(&path)?
                .modified()
                .ok()
                .and_then(|time| now.duration_since(time).ok());
            if !referenced.contains(hash.as_str()) && age.is_some_and(|age| age >= max_age) {
                stale.push((
                    path,
                    hash,
                    checkpoint.progress.upload_id,
                    checkpoint.progress.complete,
                ));
            } else {
                retained_hashes.insert(hash);
            }
        }
        if stale.is_empty() {
            return Ok(());
        }
        for (checkpoint, hash, upload_id, complete) in stale {
            if !retained_hashes.contains(&hash) && complete {
                let blob = directory.join(format!("{hash}.blob"));
                if blob.exists() {
                    regular_file(&blob)?;
                    fs::remove_file(blob)?;
                }
            }
            let part = directory.join(format!("{upload_id}.part"));
            if part.exists() {
                regular_file(&part)?;
                fs::remove_file(part)?;
            }
            fs::remove_file(checkpoint)?;
        }
        sync_directory(&directory)?;
        Ok(())
    }

    /// Reclaim completed resources created by one owner, used for host-local
    /// materializations once the serving session has stopped.
    ///
    /// # Errors
    /// Reports unsafe or unavailable storage, including `WouldBlock` when
    /// cleanup must be retried because the partition is busy.
    pub fn cleanup_owner(
        &self,
        binding: SyncBinding,
        owner: DeviceId,
    ) -> Result<(), TransferError> {
        self.cleanup_completed_resources(binding, None, Some(owner))
    }

    /// # Errors
    /// Reports unsafe storage, an unusable transfer directory, or two
    /// conflicting writers for the same resource.
    /// Remove every resource owned by a binding which has been detached.
    pub fn clear_binding(&self, binding: SyncBinding) -> Result<(), TransferError> {
        let partition = self.locks.partition(binding)?;
        let _scope = partition
            .lifecycle
            .write()
            .map_err(|_| TransferError::Conflict)?;
        let directory = self.partition_path(binding)?;
        match existing_directory(&directory) {
            Ok(()) => {
                fs::remove_dir_all(&directory)?;
                sync_directory(&self.root)?;
            }
            Err(TransferError::Unknown) => (),
            Err(error) => return Err(error),
        }
        self.unsealed_completions.clear(binding);
        Ok(())
    }

    fn cleanup_completed_resources(
        &self,
        binding: SyncBinding,
        selected_hashes: Option<&[String]>,
        selected_owner: Option<DeviceId>,
    ) -> Result<(), TransferError> {
        let partition = self.locks.partition(binding)?;
        let _scope = partition.try_cleanup()?;
        let directory = self.partition_path(binding)?;
        match existing_directory(&directory) {
            Ok(()) => {}
            Err(TransferError::Unknown) => return Ok(()),
            Err(error) => return Err(error),
        }
        let mut completed = Vec::new();
        let mut retained_hashes = std::collections::HashSet::new();
        let selected_hashes: Option<std::collections::HashSet<&str>> =
            selected_hashes.map(|hashes| hashes.iter().map(String::as_str).collect());
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            regular_file(&path)?;
            let file = File::open(&path)?;
            let checkpoint: Checkpoint = serde_json::from_reader(file.take(2 * 1024 * 1024))
                .map_err(|_| TransferError::Conflict)?;
            if checkpoint.binding != binding {
                return Err(TransferError::Conflict);
            }
            let hash = checkpoint.progress.resource.content_hash;
            if checkpoint.progress.complete
                && selected_hashes
                    .as_ref()
                    .is_none_or(|selected| selected.contains(hash.as_str()))
                && selected_owner.is_none_or(|owner| checkpoint.owner == owner)
            {
                completed.push((path, hash, checkpoint.progress.upload_id));
            } else {
                retained_hashes.insert(hash);
            }
        }

        if completed.is_empty() {
            return Ok(());
        }
        for (checkpoint, hash, upload_id) in completed {
            // An atomic local import may finish before its old network part
            // was removed. Keep the checkpoint until both files are reclaimed.
            validate_hash(&upload_id)?;
            let part = directory.join(format!("{upload_id}.part"));
            if part.exists() {
                regular_file(&part)?;
                fs::remove_file(part)?;
            }
            if !retained_hashes.contains(&hash) {
                let blob = directory.join(format!("{hash}.blob"));
                if blob.exists() {
                    regular_file(&blob)?;
                    fs::remove_file(blob)?;
                }
            }
            // Keep the checkpoint as the recovery marker until its blob has
            // been removed successfully. A crash or unlink error can then be
            // retried by the next cleanup pass.
            fs::remove_file(checkpoint)?;
        }
        sync_directory(&directory)?;
        Ok(())
    }

    /// Import a library-authorized local reader into immutable storage.
    /// The caller resolves and authorizes the local source through Core.
    ///
    /// # Errors
    /// Rejects changed length/content or unavailable durable storage.
    pub fn import_reader(
        &self,
        owner: DeviceId,
        request: &PrepareResource,
        reader: &mut dyn Read,
    ) -> Result<TransferProgress, TransferError> {
        let progress = self.prepare(owner, request)?;
        if progress.complete {
            return Ok(progress);
        }
        let chunks = request
            .resource
            .length
            .div_ceil(MAX_RESOURCE_CHUNK_BYTES as u64);
        for index in 0..chunks {
            let length = (request.resource.length - index * MAX_RESOURCE_CHUNK_BYTES as u64)
                .min(MAX_RESOURCE_CHUNK_BYTES as u64);
            let mut bytes = vec![0; usize::try_from(length).map_err(|_| TransferError::Invalid)?];
            reader.read_exact(&mut bytes)?;
            let hash = blake3::hash(&bytes).to_hex().to_string();
            self.write_chunk(
                request.binding,
                owner,
                &progress.upload_id,
                u32::try_from(index).map_err(|_| TransferError::Invalid)?,
                &hash,
                &bytes,
            )?;
        }
        if reader.read(&mut [0])? != 0 {
            return Err(TransferError::Conflict);
        }
        self.complete(request.binding, owner, &progress.upload_id)
    }

    /// Copy a byte-identical blob from another local binding partition into
    /// this binding's partition. The requested digest and length are verified
    /// before import; callers must first authorize the manifest for this binding.
    ///
    /// # Errors
    /// Rejects invalid resource declarations, unsafe cache entries, and storage
    /// failures. Returns `false` when no verified matching blob exists.
    pub fn import_cached_blob(
        &self,
        owner: DeviceId,
        request: &PrepareResource,
    ) -> Result<bool, TransferError> {
        validate_resource(&request.resource).map_err(|_| TransferError::Invalid)?;
        if request.resource.length > MAX_RESOURCE_BYTES {
            return Err(TransferError::Capacity);
        }
        let active = self.directory(request.binding)?;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if !file_type.is_dir() {
                continue;
            }
            let partition_name = entry.file_name();
            let Some(partition_name) = partition_name.to_str() else {
                continue;
            };
            if validate_hash(partition_name).is_err() || entry.path() == active {
                continue;
            }
            let partition = entry.path();
            if existing_directory(&partition).is_err() {
                continue;
            }
            let blob = partition.join(format!("{}.blob", request.resource.content_hash));
            match verify_file(&blob, &request.resource) {
                Ok(()) => {
                    let mut source = File::open(blob)?;
                    self.import_reader(owner, request, &mut source)?;
                    return Ok(true);
                }
                Err(TransferError::Unknown | TransferError::Invalid | TransferError::Conflict) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(false)
    }

    fn directory(&self, binding: SyncBinding) -> Result<PathBuf, TransferError> {
        let path = self.partition_path(binding)?;
        safe_directory(&path)?;
        Ok(path)
    }

    fn partition_path(&self, binding: SyncBinding) -> Result<PathBuf, TransferError> {
        let encoded = serde_json::to_vec(&binding).map_err(|_| TransferError::Invalid)?;
        Ok(self.root.join(blake3::hash(&encoded).to_hex().as_str()))
    }

    fn discard_upload(directory: &Path, upload: &str) -> Result<(), TransferError> {
        let mut removed = false;
        for suffix in ["json", "json.tmp", "part"] {
            let path = directory.join(format!("{upload}.{suffix}"));
            match fs::remove_file(path) {
                Ok(()) => removed = true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if removed {
            sync_directory(directory)?;
        }
        Ok(())
    }

    fn load(
        directory: &Path,
        binding: SyncBinding,
        owner: DeviceId,
        upload: &str,
    ) -> Result<Checkpoint, TransferError> {
        validate_hash(upload)?;
        let path = directory.join(format!("{upload}.json"));
        regular_file(&path)?;
        let file = File::open(path)?;
        let checkpoint: Checkpoint = serde_json::from_reader(file.take(2 * 1024 * 1024))
            .map_err(|_| TransferError::Invalid)?;
        if checkpoint.binding != binding
            || checkpoint.owner != owner
            || checkpoint.progress.upload_id != upload
        {
            return Err(TransferError::Unknown);
        }
        validate_resource(&checkpoint.progress.resource).map_err(|_| TransferError::Invalid)?;
        Ok(checkpoint)
    }

    fn save(directory: &Path, checkpoint: &Checkpoint) -> Result<(), TransferError> {
        Self::write_checkpoint(directory, checkpoint)?;
        Self::sync_checkpoint_directory(directory)
    }

    fn write_checkpoint(directory: &Path, checkpoint: &Checkpoint) -> Result<(), TransferError> {
        let path = directory.join(format!("{}.json", checkpoint.progress.upload_id));
        let temp = directory.join(format!("{}.json.tmp", checkpoint.progress.upload_id));
        if temp.exists() {
            regular_file(&temp)?;
            fs::remove_file(&temp)?;
        }
        if path.exists() {
            regular_file(&path)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        serde_json::to_writer(&mut file, checkpoint).map_err(|_| TransferError::Invalid)?;
        file.sync_all()?;
        fs::rename(temp, path)?;
        Ok(())
    }

    fn sync_checkpoint_directory(directory: &Path) -> Result<(), TransferError> {
        #[cfg(test)]
        chunk_batch_tests::before_checkpoint_directory_sync()?;
        sync_directory(directory)
    }
}

impl ResourceTransferPort for FileResourceStore {
    fn verify_complete(
        &self,
        binding: SyncBinding,
        resource: &ResourceRefDto,
    ) -> Result<(), TransferError> {
        validate_resource(resource).map_err(|_| TransferError::Invalid)?;
        if resource.length > MAX_RESOURCE_BYTES {
            return Err(TransferError::Capacity);
        }
        let partition = self.locks.partition(binding)?;
        let _scope = partition
            .lifecycle
            .read()
            .map_err(|_| TransferError::Conflict)?;
        let resource_lock = partition.resource(&resource.content_hash)?;
        let _resource = resource_lock.lock().map_err(|_| TransferError::Conflict)?;
        let directory = self.partition_path(binding)?;
        existing_directory(&directory)?;
        let blob = directory.join(format!("{}.blob", resource.content_hash));
        if !verify_cached_blob(&directory, &blob, resource)? {
            return Err(TransferError::Unknown);
        }
        let verified = fs::metadata(&blob)?;

        // Upload identities include the owner and the complete declaration. A
        // blob alone cannot prove that a durable completion checkpoint exists.
        let mut completed = false;
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            // An unrelated resource can replace its checkpoint while we scan.
            // Our own hash is locked; a disappearing name cannot prove completion.
            match regular_file(&path).map_err(content_verification_error) {
                Err(TransferError::Unknown) => continue,
                other => other?,
            }
            let file = match File::open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if file.metadata()?.len() > 2 * 1024 * 1024 {
                return Err(TransferError::Conflict);
            }
            let checkpoint: Checkpoint = serde_json::from_reader(file.take(2 * 1024 * 1024))
                .map_err(|_| TransferError::Conflict)?;
            if checkpoint.binding != binding {
                return Err(TransferError::Conflict);
            }
            if checkpoint.progress.resource.content_hash != resource.content_hash {
                continue;
            }
            validate_resource(&checkpoint.progress.resource)
                .map_err(|_| TransferError::Conflict)?;
            if checkpoint.progress.resource.length != resource.length
                || checkpoint.progress.resource.media_type != resource.media_type
            {
                return Err(TransferError::Conflict);
            }
            if checkpoint.progress.complete && checkpoint.progress.resource == *resource {
                let request = PrepareResource {
                    binding,
                    resource: resource.clone(),
                };
                let identity = serde_json::to_vec(&(checkpoint.owner, request))
                    .map_err(|_| TransferError::Conflict)?;
                let upload = blake3::hash(&identity).to_hex().to_string();
                if checkpoint.progress.upload_id != upload
                    || path.file_stem().and_then(|name| name.to_str()) != Some(upload.as_str())
                    || checkpoint.progress.chunk_size != MAX_RESOURCE_CHUNK_BYTES
                {
                    return Err(TransferError::Conflict);
                }
                completed = true;
            }
        }
        if !completed {
            return Err(TransferError::Unknown);
        }
        // The blob was hashed under this store lock above. A metadata check
        // catches replacement or truncation during the checkpoint scan without
        // re-reading every byte a second time.
        let after = fs::metadata(&blob)?;
        if after.len() != verified.len() || after.modified().ok() != verified.modified().ok() {
            return Err(content_verification_error(TransferError::Unknown));
        }
        Ok(())
    }

    fn prepare(
        &self,
        owner: DeviceId,
        request: &PrepareResource,
    ) -> Result<TransferProgress, TransferError> {
        validate_resource(&request.resource).map_err(|_| TransferError::Invalid)?;
        if request.resource.length > MAX_RESOURCE_BYTES
            || (request.resource.kind != echo_core::domain::sync::SharedResourceKind::Audio
                && request.resource.length > 32 * 1024 * 1024)
        {
            return Err(TransferError::Capacity);
        }
        let partition = self.locks.partition(request.binding)?;
        let _scope = partition
            .lifecycle
            .read()
            .map_err(|_| TransferError::Conflict)?;
        let resource_lock = partition.resource(&request.resource.content_hash)?;
        let _resource = resource_lock.lock().map_err(|_| TransferError::Conflict)?;
        let directory = self.directory(request.binding)?;
        let encoded = serde_json::to_vec(&(owner, request)).map_err(|_| TransferError::Invalid)?;
        let upload = blake3::hash(&encoded).to_hex().to_string();
        let checkpoint = match Self::load(&directory, request.binding, owner, &upload) {
            Ok(checkpoint) if checkpoint.progress.resource == request.resource => {
                Some(checkpoint.progress)
            }
            Err(TransferError::Storage(error)) => return Err(error.into()),
            _ => None,
        };
        let part = directory.join(format!("{upload}.part"));
        if let Some(progress) = checkpoint.as_ref().filter(|progress| !progress.complete) {
            if resumable_part(&part, progress)? {
                // A preceding save can have replaced the checkpoint before
                // reporting a directory sync error. Seal it before a retry ACK.
                Self::sync_checkpoint_directory(&directory)?;
                return Ok(progress.clone());
            }
        }
        let blob = directory.join(format!("{}.blob", request.resource.content_hash));
        let complete = verify_cached_blob(&directory, &blob, &request.resource)?;
        if let Some(progress) = checkpoint.filter(|progress| progress.complete && complete) {
            Self::sync_checkpoint_directory(&directory)?;
            self.confirm_completion(request.binding, &progress.upload_id);
            return Ok(progress);
        }
        // If publication linked the blob before a crash, it can supply the
        // recovered completion even after the part file has been reclaimed.
        Self::discard_upload(&directory, &upload)?;
        if !complete {
            let admission = partition
                .admission
                .lock()
                .map_err(|_| TransferError::Conflict)?;
            let mut active = 0;
            for entry in fs::read_dir(&directory)? {
                if entry?.path().extension().is_some_and(|ext| ext == "part") {
                    active += 1;
                }
            }
            if active >= MAX_ACTIVE_UPLOADS {
                return Err(TransferError::Capacity);
            }
            // The empty file holds no confirmed data. The checkpoint's
            // directory sync makes its name durable with the declaration.
            OpenOptions::new().write(true).create_new(true).open(part)?;
            drop(admission);
        }
        let progress = TransferProgress {
            upload_id: upload,
            resource: request.resource.clone(),
            chunk_size: MAX_RESOURCE_CHUNK_BYTES,
            confirmed_chunks: Vec::new(),
            complete,
        };
        let checkpoint = Checkpoint {
            owner,
            binding: request.binding,
            progress: progress.clone(),
        };
        if complete {
            self.write_completion_checkpoint(&directory, &checkpoint, true)?;
            self.confirm_completion(request.binding, &progress.upload_id);
        } else {
            Self::save(&directory, &checkpoint)?;
        }
        Ok(progress)
    }

    fn write_chunk(
        &self,
        binding: SyncBinding,
        owner: DeviceId,
        upload: &str,
        index: u32,
        hash: &str,
        bytes: &[u8],
    ) -> Result<TransferProgress, TransferError> {
        validate_hash(hash)?;
        let hash = blake3::Hash::from_hex(hash).map_err(|_| TransferError::Invalid)?;
        self.write_chunks(
            binding,
            owner,
            upload,
            &[ResourceChunk {
                index,
                digest: *hash.as_bytes(),
                bytes,
            }],
        )
    }

    fn write_chunks(
        &self,
        binding: SyncBinding,
        owner: DeviceId,
        upload: &str,
        chunks: &[ResourceChunk<'_>],
    ) -> Result<TransferProgress, TransferError> {
        self.write_chunk_batch(binding, owner, upload, chunks)
    }

    fn complete(
        &self,
        binding: SyncBinding,
        owner: DeviceId,
        upload: &str,
    ) -> Result<TransferProgress, TransferError> {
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
        if checkpoint.progress.resource.content_hash != initial.progress.resource.content_hash {
            return Err(TransferError::Conflict);
        }
        if checkpoint.progress.complete {
            Self::sync_checkpoint_directory(&directory)?;
            self.confirm_completion(binding, upload);
            return Ok(checkpoint.progress);
        }
        let count = checkpoint
            .progress
            .resource
            .length
            .div_ceil(MAX_RESOURCE_CHUNK_BYTES as u64);
        if checkpoint.progress.confirmed_chunks.len() as u64 != count
            || checkpoint
                .progress
                .confirmed_chunks
                .iter()
                .enumerate()
                .any(|(index, chunk)| u32::try_from(index).ok() != Some(*chunk))
        {
            return Err(TransferError::Conflict);
        }
        let part = directory.join(format!("{upload}.part"));
        let blob = directory.join(format!(
            "{}.blob",
            checkpoint.progress.resource.content_hash
        ));
        // A crash after publishing but before saving the checkpoint is replayable.
        if verify_cached_blob(&directory, &blob, &checkpoint.progress.resource)? {
            if part.exists() {
                regular_file(&part)?;
                fs::remove_file(part)?;
            }
        } else {
            if let Err(error) = verify_file(&part, &checkpoint.progress.resource) {
                if matches!(
                    error,
                    TransferError::Conflict | TransferError::Invalid | TransferError::Unknown
                ) {
                    // Nothing can repair already confirmed wrong bytes. The
                    // next prepare must request them again from the source.
                    Self::discard_upload(&directory, upload)?;
                }
                return Err(error);
            }
            // Hard-link publishes without replacing any preexisting immutable blob.
            fs::hard_link(&part, &blob)?;
            sync_directory(&directory)?;
            fs::remove_file(part)?;
        }
        checkpoint.progress.complete = true;
        self.write_completion_checkpoint(&directory, &checkpoint, true)?;
        self.confirm_completion(binding, upload);
        Ok(checkpoint.progress)
    }

    fn download(
        &self,
        binding: SyncBinding,
        hash: &str,
        offset: u64,
        length: usize,
    ) -> Result<DownloadChunk, TransferError> {
        validate_hash(hash)?;
        if length == 0 || length > MAX_RESOURCE_CHUNK_BYTES {
            return Err(TransferError::Invalid);
        }
        let mut file = {
            let partition = self.locks.partition(binding)?;
            let _scope = partition
                .lifecycle
                .read()
                .map_err(|_| TransferError::Conflict)?;
            let resource_lock = partition.resource(hash)?;
            let _resource = resource_lock.lock().map_err(|_| TransferError::Conflict)?;
            let directory = self.partition_path(binding)?;
            existing_directory(&directory)?;
            let path = directory.join(format!("{hash}.blob"));
            regular_file(&path)?;
            File::open(path)?
        };
        let total_length = file.metadata()?.len();
        if offset > total_length || (offset == total_length && total_length != 0) {
            return Err(TransferError::Invalid);
        }
        let length = length.min(usize::try_from(total_length - offset).unwrap_or(usize::MAX));
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = vec![0; length];
        file.read_exact(&mut bytes)?;
        let chunk_hash = blake3::hash(&bytes).to_hex().to_string();
        Ok(DownloadChunk {
            bytes,
            total_length,
            content_hash: hash.to_owned(),
            chunk_hash,
        })
    }
}

#[cfg(test)]
mod chunk_batch_tests;
#[cfg(test)]
mod concurrency_tests;
#[cfg(test)]
mod tests;
