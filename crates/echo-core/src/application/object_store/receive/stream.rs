//! The remote adapter authenticates the requested range. Core authenticates
//! the entire byte stream, including all bytes retained across interruptions.
use super::{Error, Result};
use crate::application::ports::object_store::{
    download::{DownloadSlot, Prefix},
    ContentStore, ContentStream, Start, StoreError,
};
use crate::domain::object_store::Resource;
use std::io::{ErrorKind, Read};

const BUFFER: usize = 64 * 1024;
const CHECKPOINT: u64 = 4 * 1024 * 1024;

pub(super) fn fetch(
    store: &dyn ContentStore,
    slot: &mut dyn DownloadSlot,
    resource: &Resource,
    recheck: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let Some(mut prefix) = slot.restore()? else {
        return Ok(());
    };
    if prefix.offset >= resource.byte_len || (prefix.offset != 0 && prefix.token.is_empty()) {
        return Err(StoreError::Invalid.into());
    }
    let stream = if prefix.offset == 0 {
        store.open(resource, Start::Beginning)?
    } else {
        let start = Start::Resume {
            offset: prefix.offset,
            token: &prefix.token,
        };
        match store.open(resource, start) {
            Ok(stream) if stream.token == prefix.token => stream,
            Ok(_) | Err(StoreError::Changed | StoreError::Invalid) => {
                recheck()?;
                slot.restart()?;
                prefix.offset = 0;
                prefix.hasher.reset();
                store.open(resource, Start::Beginning)?
            }
            Err(error) => return Err(error.into()),
        }
    };
    if stream.token.is_empty() || stream.token.len() > 4096 {
        return Err(StoreError::Invalid.into());
    }
    copy(slot, resource, prefix, stream)
}

fn copy(
    slot: &mut dyn DownloadSlot,
    resource: &Resource,
    mut prefix: Prefix,
    stream: ContentStream,
) -> Result<()> {
    let ContentStream { mut reader, token } = stream;
    prefix.token = token;
    let mut saved = prefix.offset;
    let mut buffer = vec![0; BUFFER];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) if prefix.offset == resource.byte_len => break,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Ok(0) | Err(_) => {
                if prefix.offset > saved && prefix.offset < resource.byte_len {
                    slot.persist(&prefix)?;
                }
                return Err(StoreError::Unavailable.into());
            }
            Ok(n) => n,
        };
        if read as u64 > resource.byte_len - prefix.offset {
            slot.restart()?;
            return Err(StoreError::Invalid.into());
        }
        slot.write_all(&buffer[..read]).map_err(Error::write)?;
        prefix.hasher.update(&buffer[..read]);
        prefix.offset += read as u64;
        if prefix.offset - saved >= CHECKPOINT && prefix.offset < resource.byte_len {
            slot.persist(&prefix)?;
            saved = prefix.offset;
        }
    }
    if prefix.hasher.finalize().to_hex().as_str() != resource.digest.to_string() {
        slot.restart()?;
        return Err(StoreError::Invalid.into());
    }
    slot.persist(&prefix)?;
    Ok(())
}
