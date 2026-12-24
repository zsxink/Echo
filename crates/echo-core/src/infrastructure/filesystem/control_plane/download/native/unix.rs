//! Walk every component relative to its already opened parent. Even a link
//! swapped in after registry resolution cannot redirect subsequent openat.
use super::{invalid, Access, File, Result, Stamp};
use crate::infrastructure::filesystem::RootRegistry;
use crate::LibraryRootId;
use rustix::fs::{
    mkdirat, open, openat, renameat, renameat_with, unlinkat, AtFlags, Mode, OFlags, RenameFlags,
};
use std::os::unix::fs::MetadataExt;

pub(super) type Dir = File;

const BASE: OFlags = OFlags::CLOEXEC
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
const DIR: OFlags = BASE.union(OFlags::DIRECTORY).union(OFlags::RDONLY);
pub(super) fn root(registry: &RootRegistry, id: LibraryRootId) -> Result<File> {
    let path = registry.path_of(id).map_err(|_| invalid())?;
    Ok(open(path, DIR, Mode::empty())?.into())
}
pub(super) fn identity(file: &File) -> Result<(u64, u64)> {
    let info = file.metadata()?;
    Ok((info.dev(), info.ino()))
}
pub(super) fn create(parent: &File, name: &str) -> Result<bool> {
    match mkdirat(parent, name, Mode::RWXU) {
        Ok(()) => {
            parent.sync_all()?;
            Ok(true)
        }
        Err(rustix::io::Errno::EXIST) => Ok(false),
        Err(e) => Err(e.into()),
    }
}
pub(super) fn directory(parent: &File, name: &str) -> Result<File> {
    Ok(openat(parent, name, DIR, Mode::empty())?.into())
}
pub(super) fn regular(parent: &File, name: &str, access: Access) -> Result<File> {
    let flags = match access {
        Access::Read => OFlags::RDONLY,
        Access::Update => OFlags::RDWR,
        Access::New => OFlags::RDWR | OFlags::CREATE | OFlags::EXCL,
    };
    let file: File = openat(parent, name, flags | BASE, Mode::RUSR | Mode::WUSR)?.into();
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(invalid());
    }
    Ok(file)
}

pub(super) fn stamp(file: &File) -> Result<Stamp> {
    let m = file.metadata()?;
    if !m.is_file() || m.nlink() != 1 {
        return Err(invalid());
    }
    Ok(Stamp {
        id: (m.dev(), m.ino()),
        len: m.len(),
        modified: (m.mtime(), m.mtime_nsec()),
    })
}

pub(super) fn changed(file: &File) -> Result<(i64, i64)> {
    let m = file.metadata()?;
    Ok((m.ctime(), m.ctime_nsec()))
}

pub(super) fn lock(dir: &Dir) -> Result<File> {
    let guard = dir.try_clone()?;
    fs2::FileExt::try_lock_exclusive(&guard)?;
    Ok(guard)
}

pub(super) fn publish(dir: &Dir, source: &str, target: &Dir, name: &str) -> Result<()> {
    Ok(renameat_with(
        dir,
        source,
        target,
        name,
        RenameFlags::NOREPLACE,
    )?)
}

pub(super) fn replace(dir: &Dir, name: &str, target: &str) -> Result<()> {
    Ok(renameat(dir, name, dir, target)?)
}

pub(super) fn remove_file(dir: &Dir, name: &str) -> Result<()> {
    Ok(unlinkat(dir, name, AtFlags::empty())?)
}

pub(super) fn remove_dir(dir: &Dir, name: &str) -> Result<()> {
    Ok(unlinkat(dir, name, AtFlags::REMOVEDIR)?)
}
