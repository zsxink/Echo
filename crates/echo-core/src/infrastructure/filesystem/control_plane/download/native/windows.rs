//! Pin each parent without `FILE_SHARE_DELETE`, reject reparse points on
//! the opened handles, and use a same-volume, non-replacing `MoveFileExW`.
//! A slot owns its lock until the OS closes the handle, including on crash.
use super::{invalid, Access, File, Result, Stamp};
use crate::infrastructure::filesystem::RootRegistry;
use crate::LibraryRootId;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::Arc;
use winapi_util::file::information;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_DELETE_ON_CLOSE,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

#[derive(Clone)]
pub(super) struct Dir {
    path: PathBuf,
    handle: Arc<File>,
    _ancestors: Option<Arc<Self>>,
}

impl Dir {
    fn open(path: PathBuf, parent: Option<Arc<Self>>) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(&path)?;
        let metadata = file.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid());
        }
        Ok(Self {
            path,
            handle: Arc::new(file),
            _ancestors: parent,
        })
    }

    // Windows does not expose fsync for a directory. As in the library
    // journal, flush the file before rename and revalidate the directory.
    pub(super) fn sync_all(&self) -> Result<()> {
        if self.handle.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid());
        }
        Ok(())
    }
}

pub(super) fn root(registry: &RootRegistry, id: LibraryRootId) -> Result<Dir> {
    Dir::open(registry.path_of(id).map_err(|_| invalid())?, None)
}

pub(super) fn identity(dir: &Dir) -> Result<(u64, u64)> {
    let info = information(&*dir.handle)?;
    Ok((info.volume_serial_number(), info.file_index()))
}

pub(super) fn lock(dir: &Dir) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir.path.join("download.lock"))
}

pub(super) fn create(dir: &Dir, name: &str) -> Result<bool> {
    match fs::create_dir(dir.path.join(name)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn directory(dir: &Dir, name: &str) -> Result<Dir> {
    Dir::open(dir.path.join(name), Some(Arc::new(dir.clone())))
}

pub(super) fn regular(dir: &Dir, name: &str, access: Access) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(!matches!(access, Access::Read))
        .create_new(matches!(access, Access::New))
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir.path.join(name))?;
    stamp(&file)?;
    Ok(file)
}

pub(super) fn stamp(file: &File) -> Result<Stamp> {
    let meta = file.metadata()?;
    let info = information(file)?;
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.number_of_links() != 1
        || info.file_index() == 0
    {
        return Err(invalid());
    }
    let ticks = i64::try_from(meta.last_write_time()).map_err(|_| invalid())?;
    Ok(Stamp {
        id: (info.volume_serial_number(), info.file_index()),
        len: meta.len(),
        modified: (ticks, 0),
    })
}

pub(super) fn changed(file: &File) -> Result<(i64, i64)> {
    let created = i64::try_from(file.metadata()?.creation_time()).map_err(|_| invalid())?;
    Ok((created, 0))
}

pub(super) fn publish(dir: &Dir, source: &str, target: &Dir, name: &str) -> Result<()> {
    let mut path = tempfile::TempPath::try_from_path(dir.path.join(source))?;
    // A failed exclusive rename must retain both the occupant and the part.
    path.disable_cleanup(true);
    path.persist_noclobber(target.path.join(name))
        .map_err(|e| e.error)
}

pub(super) fn replace(dir: &Dir, name: &str, target: &str) -> Result<()> {
    fs::rename(dir.path.join(name), dir.path.join(target))
}

pub(super) fn remove_file(dir: &Dir, name: &str) -> Result<()> {
    fs::remove_file(dir.path.join(name))
}

pub(super) fn remove_dir(dir: &Dir, name: &str) -> Result<()> {
    fs::remove_dir(dir.path.join(name))
}
