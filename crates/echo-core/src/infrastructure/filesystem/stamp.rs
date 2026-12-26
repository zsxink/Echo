//! Platform file identity and change evidence used by trusted file evidence.
//!
//! The domain value stays platform-neutral; this module is the only place
//! that knows `(dev, ino)` / `(volume serial, file index)` and platform change
//! timestamps.

use std::fs::File;
use std::io;
use std::path::Path;

use crate::domain::object_store::evidence::FileStamp;

/// Capture a stamp for an existing path without reading its content.
pub fn capture_path(path: &Path) -> io::Result<FileStamp> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(invalid());
    }
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?
    };
    #[cfg(not(windows))]
    let file = File::open(path)?;
    capture_file(&file)
}

/// Capture a stamp from an already opened file handle. Comparing the stamp
/// before and after a full read proves the bytes read belong to one version.
pub fn capture_file(file: &File) -> io::Result<FileStamp> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(invalid());
        }
        Ok(FileStamp::new(
            (metadata.dev(), metadata.ino()),
            metadata.len(),
            (metadata.mtime(), metadata.mtime_nsec()),
            Some((metadata.ctime(), metadata.ctime_nsec())),
        ))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let metadata = file.metadata()?;
        let info = winapi_util::file::information(file)?;
        if !metadata.is_file()
            || metadata.file_attributes() & 0x400 != 0
            || info.number_of_links() != 1
            || info.file_index() == 0
        {
            return Err(invalid());
        }
        let modified = i64::try_from(metadata.last_write_time()).map_err(|_| invalid())?;
        let created = i64::try_from(metadata.creation_time()).map_err(|_| invalid())?;
        Ok(FileStamp::new(
            (info.volume_serial_number(), info.file_index()),
            metadata.len(),
            (modified, 0),
            Some((created, 0)),
        ))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(invalid());
        }
        Ok(FileStamp::weak(metadata.len(), 0))
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "file identity or change evidence unavailable",
    )
}
