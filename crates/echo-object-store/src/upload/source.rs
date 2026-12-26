//! The handle and the current path must still describe the same original.
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::time::SystemTime;

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Evidence {
    identity: (u64, u64),
    length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl Evidence {
    pub(super) const fn matches_length(&self, length: u64) -> bool {
        self.length == length
    }

    fn capture(file: &File) -> StoreResult<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata().map_err(|error| local_error(&error))?;
        if !metadata.is_file() {
            return Err(StoreError::Invalid);
        }
        #[cfg(unix)]
        let identity = (metadata.dev(), metadata.ino());
        #[cfg(windows)]
        let identity = {
            let info = winapi_util::file::information(file).map_err(|error| local_error(&error))?;
            (info.volume_serial_number(), info.file_index())
        };
        Ok(Self {
            identity,
            length: metadata.len(),
            modified: metadata.modified().map_err(|error| local_error(&error))?,
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

pub(super) struct Source<'a> {
    path: &'a Path,
    file: File,
    pub(super) evidence: Evidence,
}

impl<'a> Source<'a> {
    pub(super) fn open(path: &'a Path, length: u64) -> StoreResult<Self> {
        let file = open_regular(path)?;
        let evidence = Evidence::capture(&file)?;
        if evidence.length != length {
            return Err(StoreError::Changed);
        }
        Ok(Self {
            path,
            file,
            evidence,
        })
    }

    pub(super) fn check(&self) -> StoreResult<()> {
        if Evidence::capture(&self.file)? != self.evidence
            || Evidence::capture(&open_regular(self.path)?)? != self.evidence
        {
            return Err(StoreError::Changed);
        }
        Ok(())
    }

    pub(super) fn read(&mut self, length: usize) -> StoreResult<Vec<u8>> {
        let mut bytes = vec![0; length];
        self.file
            .read_exact(&mut bytes)
            .map_err(|error| local_error(&error))?;
        Ok(bytes)
    }
}

fn open_regular(path: &Path) -> StoreResult<File> {
    if !fs::symlink_metadata(path)
        .map_err(|error| local_error(&error))?
        .is_file()
    {
        return Err(StoreError::Changed);
    }
    File::open(path).map_err(|error| local_error(&error))
}

fn local_error(error: &io::Error) -> StoreError {
    match error.kind() {
        io::ErrorKind::PermissionDenied => StoreError::Denied,
        io::ErrorKind::NotFound | io::ErrorKind::UnexpectedEof => StoreError::Changed,
        _ => StoreError::Unavailable,
    }
}
