//! Real local temporary files and guarded transfer adapters for the budget
//! benchmark. Kept separate from the TCP counting store so each file stays
//! below the repository source-size limit.

use super::client::TcpStore;
use super::metrics::FileStats;
use echo_core::application::ports::object_store::claims::{
    ClaimGuard, LocalOriginalTransferSource, OriginalTransfer, UploadedOriginal,
};
use echo_core::application::ports::object_store::download::{
    DownloadFiles, DownloadIntent, DownloadSlot, Prefix,
};
use echo_core::application::ports::object_store::{
    ContentStore, LocalOriginalSource, Start, StoreError, StoreResult,
};
use echo_core::domain::library::LibraryRelativePath;
use echo_core::domain::object_store::{Digest, Resource};
use echo_core::error::Error;
use echo_core::LibraryRootId;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub struct RealFiles {
    dir: PathBuf,
    stats: Arc<Mutex<FileStats>>,
}

impl RealFiles {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            stats: Arc::new(Mutex::new(FileStats::default())),
        }
    }

    pub fn stats(&self) -> FileStats {
        self.stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn write_file(&self, relative: &str, bytes: &[u8]) -> Result<PathBuf, String> {
        let path = self.dir.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        fs::write(&path, bytes).map_err(|error| error.to_string())?;
        Ok(path)
    }

    pub fn path_of(&self, relative: &str) -> PathBuf {
        self.dir.join(relative)
    }

    pub fn list_relative(&self) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        walk(&self.dir, &self.dir, &mut out)?;
        out.sort();
        Ok(out)
    }

    pub fn reset_stats(&self) {
        *self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = FileStats::default();
    }

    fn bump(&self, update: impl FnOnce(&mut FileStats)) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        update(&mut stats);
    }
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            walk(root, &path, out)?;
        } else if let Ok(relative) = path.strip_prefix(root) {
            out.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

impl LocalOriginalSource for RealFiles {
    fn open(
        &self,
        _root: LibraryRootId,
        path: &LibraryRelativePath,
    ) -> Result<Option<Box<dyn Read + Send>>, Error> {
        let absolute = self.dir.join(path.as_str());
        let file = match File::open(&absolute) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Error::io("open local original", error, path.as_str())),
        };
        self.bump(|stats| stats.original_opens = stats.original_opens.saturating_add(1));
        Ok(Some(Box::new(OriginalReader {
            inner: file,
            stats: self.stats.clone(),
        })))
    }
}

struct OriginalReader {
    inner: File,
    stats: Arc<Mutex<FileStats>>,
}

impl Read for OriginalReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buf)?;
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stats.original_read_bytes = stats.original_read_bytes.saturating_add(read as u64);
        drop(stats);
        Ok(read)
    }
}

struct RealSlot {
    stage_dir: PathBuf,
    stage_path: PathBuf,
    destination: PathBuf,
    expected_hash: String,
    expected_len: u64,
    file: Option<File>,
    written: u64,
    stats: Arc<Mutex<FileStats>>,
    published: bool,
    active: bool,
}

impl RealSlot {
    fn verify_path(&self) -> Result<(), Error> {
        let bytes = fs::read(&self.stage_path)
            .map_err(|error| Error::io("read staged original", error, &self.stage_path))?;
        let len = bytes.len() as u64;
        let digest = Digest::of(&bytes);
        self.bump_stats(|stats| {
            stats.download_verify_bytes = stats.download_verify_bytes.saturating_add(len);
            stats.download_verify_hashed_bytes =
                stats.download_verify_hashed_bytes.saturating_add(len);
        });
        if len != self.expected_len || digest.to_string() != self.expected_hash {
            return Err(Error::conflict("download content mismatch"));
        }
        Ok(())
    }

    fn verify_destination(&self) -> Result<(), Error> {
        let bytes = fs::read(&self.destination)
            .map_err(|error| Error::io("read published original", error, &self.destination))?;
        let len = bytes.len() as u64;
        let digest = Digest::of(&bytes);
        self.bump_stats(|stats| {
            stats.download_verify_bytes = stats.download_verify_bytes.saturating_add(len);
            stats.download_verify_hashed_bytes =
                stats.download_verify_hashed_bytes.saturating_add(len);
        });
        if len != self.expected_len || digest.to_string() != self.expected_hash {
            return Err(Error::conflict("download content mismatch"));
        }
        Ok(())
    }

    fn bump_stats(&self, update: impl FnOnce(&mut FileStats)) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        update(&mut stats);
    }

    fn release_active(&mut self) {
        if self.active {
            let amount = self.written;
            let mut stats = self
                .stats
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            stats.download_stage_active_bytes =
                stats.download_stage_active_bytes.saturating_sub(amount);
            drop(stats);
            self.active = false;
        }
    }
}

impl Write for RealSlot {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.file.is_none() {
            fs::create_dir_all(&self.stage_dir)?;
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.stage_path)?;
            self.file = Some(file);
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("download staging file unavailable"))?;
        let written = file.write(buf)?;
        self.written = self.written.saturating_add(written as u64);
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stats.download_stage_writes = stats.download_stage_writes.saturating_add(1);
        stats.download_stage_bytes = stats.download_stage_bytes.saturating_add(written as u64);
        stats.download_stage_active_bytes = stats
            .download_stage_active_bytes
            .saturating_add(written as u64);
        if stats.download_stage_active_bytes > stats.download_stage_peak_bytes {
            stats.download_stage_peak_bytes = stats.download_stage_active_bytes;
        }
        drop(stats);
        self.active = true;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), Write::flush)
    }
}

impl DownloadSlot for RealSlot {
    fn restore(&mut self) -> Result<Option<Prefix>, Error> {
        let mut prefix = Prefix {
            offset: 0,
            token: String::new(),
            hasher: blake3::Hasher::new(),
        };
        if let Ok(bytes) = fs::read(&self.stage_path) {
            prefix.hasher.update(&bytes);
            prefix.offset = bytes.len() as u64;
            self.written = prefix.offset;
            self.bump_stats(|stats| {
                stats.download_restore_hashed_bytes = stats
                    .download_restore_hashed_bytes
                    .saturating_add(prefix.offset);
            });
        }
        Ok(Some(prefix))
    }

    fn restart(&mut self) -> Result<(), Error> {
        self.file = None;
        let _ = fs::remove_file(&self.stage_path);
        self.written = 0;
        self.release_active();
        Ok(())
    }

    fn persist(&mut self, _prefix: &Prefix) -> Result<(), Error> {
        self.flush()
            .map_err(|error| Error::io("flush staged original", error, &self.stage_path))
    }

    fn publish(&mut self) -> Result<(), Error> {
        self.file = None;
        self.verify_path()?;
        if self.destination.exists() {
            return Err(Error::conflict("destination original already exists"));
        }
        if let Some(parent) = self.destination.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                Error::io("create destination directory", error, &self.destination)
            })?;
        }
        fs::rename(&self.stage_path, &self.destination)
            .map_err(|error| Error::io("publish downloaded original", error, &self.destination))?;
        self.release_active();
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stats.download_publish_count = stats.download_publish_count.saturating_add(1);
        stats.download_publish_bytes = stats.download_publish_bytes.saturating_add(self.written);
        drop(stats);
        self.published = true;
        Ok(())
    }

    fn verify(&self) -> Result<(), Error> {
        if !self.published {
            return Err(Error::conflict("downloaded original was not published"));
        }
        self.verify_destination()
    }
}

impl Drop for RealSlot {
    fn drop(&mut self) {
        self.release_active();
        let _ = fs::remove_dir(&self.stage_dir);
    }
}

impl DownloadFiles for RealFiles {
    fn stage(&self, intent: &DownloadIntent) -> Result<Box<dyn DownloadSlot>, Error> {
        let relative = intent.destination.relative_path.as_str();
        let stage_dir = self.dir.join("echo/tmp").join(intent.operation.to_string());
        let stage_path = stage_dir.join("object.part");
        Ok(Box::new(RealSlot {
            stage_dir,
            stage_path,
            destination: self.dir.join(relative),
            expected_hash: intent.destination.content_hash.clone(),
            expected_len: intent.destination.byte_length,
            file: None,
            written: 0,
            stats: self.stats.clone(),
            published: false,
            active: false,
        }))
    }

    fn complete(
        &self,
        _root: LibraryRootId,
        operation: Uuid,
        _batch_digest: &str,
    ) -> Result<(), Error> {
        let stage_dir = self.dir.join("echo/tmp").join(operation.to_string());
        let _ = fs::remove_dir_all(stage_dir);
        Ok(())
    }
}

pub struct GuardedTransfer {
    store: Arc<TcpStore>,
    files: Arc<RealFiles>,
    root: LibraryRootId,
    path: LibraryRelativePath,
}

impl GuardedTransfer {
    pub const fn new(
        store: Arc<TcpStore>,
        files: Arc<RealFiles>,
        root: LibraryRootId,
        path: LibraryRelativePath,
    ) -> Self {
        Self {
            store,
            files,
            root,
            path,
        }
    }
}

impl OriginalTransfer for GuardedTransfer {
    fn transfer(
        &mut self,
        resource: &Resource,
        guard: &mut dyn ClaimGuard,
    ) -> StoreResult<UploadedOriginal> {
        guard.before_write()?;
        let mut reader = self
            .files
            .open(self.root, &self.path)
            .map_err(|_| StoreError::Unavailable)?
            .ok_or(StoreError::Missing)?;
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .map_err(|_| StoreError::Unavailable)?;
        match self.store.create(resource, &mut Cursor::new(bytes)) {
            Ok(token) => {
                guard.before_complete()?;
                Ok(UploadedOriginal::Verified { token })
            }
            Err(StoreError::Changed | StoreError::Unknown) => {
                let mut stream = self.store.open(resource, Start::Beginning)?;
                let mut existing = Vec::new();
                stream
                    .reader
                    .read_to_end(&mut existing)
                    .map_err(|_| StoreError::Unavailable)?;
                if existing.len() as u64 != resource.byte_len
                    || Digest::of(&existing) != resource.digest
                {
                    return Err(StoreError::Invalid);
                }
                guard.before_complete()?;
                Ok(UploadedOriginal::Verified {
                    token: stream.token,
                })
            }
            Err(error) => Err(error),
        }
    }
}

pub struct FileTransferSource {
    store: Arc<TcpStore>,
    files: Arc<RealFiles>,
}

impl FileTransferSource {
    pub const fn new(store: Arc<TcpStore>, files: Arc<RealFiles>) -> Self {
        Self { store, files }
    }
}

impl LocalOriginalTransferSource for FileTransferSource {
    fn open(
        &self,
        root: LibraryRootId,
        path: &LibraryRelativePath,
        _resource: &Resource,
    ) -> StoreResult<Box<dyn OriginalTransfer>> {
        Ok(Box::new(GuardedTransfer::new(
            self.store.clone(),
            self.files.clone(),
            root,
            path.clone(),
        )))
    }
}
