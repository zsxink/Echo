//! File safety, hashing and crash-safe transfer artifact checks.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use super::{TransferError, TransferProgress, MAX_RESOURCE_BYTES};
use crate::protocol::{ResourceRefDto, MAX_RESOURCE_CHUNK_BYTES};

pub fn validate_hash(value: &str) -> Result<(), TransferError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(TransferError::Invalid);
    }
    Ok(())
}

pub(super) fn regular_file(path: &Path) -> Result<(), TransferError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(()),
        Ok(_) => Err(TransferError::Invalid),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(TransferError::Unknown),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn content_verification_error(error: TransferError) -> TransferError {
    match error {
        TransferError::Invalid => TransferError::Conflict,
        other => other,
    }
}

/// Verification never creates a missing library partition and rejects symlinks
/// at every existing directory component, including a replaced private root.
pub(super) fn existing_directory(path: &Path) -> Result<(), TransferError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        existing_directory(parent)?;
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(()),
        Ok(_) => Err(TransferError::Conflict),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(TransferError::Unknown),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn safe_directory(path: &Path) -> Result<(), TransferError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        safe_directory(parent)?;
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(()),
        Ok(_) => Err(TransferError::Invalid),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => match fs::create_dir(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => safe_directory(path),
            Err(error) => Err(error.into()),
        },
        Err(error) => Err(error.into()),
    }
}

#[cfg_attr(
    windows,
    allow(clippy::missing_const_for_fn, clippy::unnecessary_wraps)
)]
pub(super) fn sync_directory(path: &Path) -> Result<(), TransferError> {
    #[cfg(not(windows))]
    File::open(path)?.sync_all()?;
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

pub(super) fn resumable_part(
    path: &Path,
    progress: &TransferProgress,
) -> Result<bool, TransferError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let length = progress.resource.length;
    let chunk_size = MAX_RESOURCE_CHUNK_BYTES as u64;
    let count = length.div_ceil(chunk_size);
    let minimum_length = progress
        .confirmed_chunks
        .last()
        .map_or(0, |last| ((u64::from(*last) + 1) * chunk_size).min(length));
    Ok(progress.chunk_size == MAX_RESOURCE_CHUNK_BYTES
        && metadata.len() >= minimum_length
        && metadata.len() <= length
        && progress
            .confirmed_chunks
            .iter()
            .all(|index| u64::from(*index) < count)
        && progress
            .confirmed_chunks
            .windows(2)
            .all(|pair| pair[0] < pair[1]))
}

pub(super) fn verify_cached_blob(
    directory: &Path,
    path: &Path,
    resource: &ResourceRefDto,
) -> Result<bool, TransferError> {
    match regular_file(path) {
        Ok(()) => {
            let mut file = File::open(path)?;
            let length = file.metadata()?.len();
            if length <= MAX_RESOURCE_BYTES
                && checksum(&mut file)?.to_hex().as_str() == resource.content_hash
            {
                // The digest identifies the blob independently of a peer's
                // declared length. A conflicting declaration must not evict it.
                return if length == resource.length {
                    Ok(true)
                } else {
                    Err(TransferError::Conflict)
                };
            }
        }
        Err(TransferError::Unknown) => return Ok(false),
        Err(TransferError::Invalid) => {}
        Err(error) => return Err(error),
    }
    fs::remove_file(path)?;
    sync_directory(directory)?;
    Ok(false)
}

pub(super) fn verify_file(path: &Path, resource: &ResourceRefDto) -> Result<(), TransferError> {
    regular_file(path)?;
    let mut file = File::open(path)?;
    if file.metadata()?.len() != resource.length
        || checksum(&mut file)?.to_hex().as_str() != resource.content_hash
    {
        return Err(TransferError::Conflict);
    }
    Ok(())
}

pub(super) fn checksum(file: &mut File) -> Result<blake3::Hash, TransferError> {
    let mut hash = blake3::Hasher::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(hash.finalize())
}
