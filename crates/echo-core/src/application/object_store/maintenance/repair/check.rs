//! Targeted object and local-source verification for repair. Only the named
//! digest is read; no inventory, listing or per-song probe is involved.
use super::RepairError;
use crate::application::ports::object_store::{
    ContentStore, LocalOriginalSource, Start, StoreError,
};
use crate::domain::library::LibraryRelativePath;
use crate::domain::object_store::repair::{RemoteObjectState, SourceState};
use crate::domain::object_store::{Digest, Resource};
use crate::LibraryRootId;
use std::io::Read;

/// Re-read suspicious content once so a single corrupt or missing response
/// cannot by itself authorize repair.
pub(super) fn check_remote(
    content: &dyn ContentStore,
    resource: &Resource,
) -> Result<RemoteObjectState, RepairError> {
    let first = probe_once(content, resource)?;
    if matches!(
        first,
        RemoteObjectState::Missing | RemoteObjectState::Corrupt
    ) {
        probe_once(content, resource)
    } else {
        Ok(first)
    }
}

fn probe_once(
    content: &dyn ContentStore,
    resource: &Resource,
) -> Result<RemoteObjectState, RepairError> {
    let mut stream = match content.open(resource, Start::Beginning) {
        Ok(stream) => stream,
        Err(StoreError::Missing) => return Ok(RemoteObjectState::Missing),
        Err(StoreError::Denied) => return Ok(RemoteObjectState::Denied),
        Err(StoreError::Invalid) => return Ok(RemoteObjectState::Corrupt),
        Err(StoreError::Protocol(error)) => return Err(RepairError::Protocol(error)),
        Err(
            StoreError::Unknown
            | StoreError::Unavailable
            | StoreError::Cancelled
            | StoreError::Changed
            | StoreError::Incompatible,
        ) => return Ok(RemoteObjectState::Unavailable),
    };
    match digest_reader(stream.reader.as_mut()) {
        Ok((digest, byte_len)) if digest == resource.digest && byte_len == resource.byte_len => {
            Ok(RemoteObjectState::Present)
        }
        Ok(_) => Ok(RemoteObjectState::Corrupt),
        Err(()) => Ok(RemoteObjectState::Unavailable),
    }
}

/// Verify the local source against the currently declared full BLAKE3 digest
/// and byte length.
pub(super) fn check_source(
    originals: &dyn LocalOriginalSource,
    root: LibraryRootId,
    path: Option<&LibraryRelativePath>,
    resource: &Resource,
) -> SourceState {
    let Some(path) = path else {
        return SourceState::Missing;
    };
    match originals.open(root, path) {
        Ok(Some(mut reader)) => match digest_reader(reader.as_mut()) {
            Ok((digest, byte_len))
                if digest == resource.digest && byte_len == resource.byte_len =>
            {
                SourceState::Present
            }
            Ok(_) => SourceState::Mismatch,
            Err(()) => SourceState::Unavailable,
        },
        Ok(None) => SourceState::Missing,
        Err(_) => SourceState::Unavailable,
    }
}

pub(super) fn digest_reader(reader: &mut dyn Read) -> Result<(Digest, u64), ()> {
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let read = reader.read(&mut buffer).map_err(|_| ())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        total = total.checked_add(read as u64).ok_or(())?;
    }
    let digest = hasher
        .finalize()
        .to_hex()
        .as_str()
        .parse()
        .map_err(|_| ())?;
    Ok((digest, total))
}
