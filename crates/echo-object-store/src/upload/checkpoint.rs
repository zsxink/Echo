//! One private, atomically replaced upload checkpoint per active transfer.
//! The checkpoint is never a business receipt; damaged content is treated as
//! absent and rebuilt from the source and server, while a foreign identity or
//! unsupported format is rejected and preserved for explicit handling.
use super::{UploadCheckpoint, UploadControl, CHECKPOINT_VERSION};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::Digest;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format_version: u32,
    checksum: Digest,
    checkpoint: UploadCheckpoint,
}

/// A replaceable private checkpoint file implementing [`UploadControl`].
///
/// Writes go to a sibling temporary file, are synced, and replace the target
/// atomically. Completion or confirmed cancellation removes both names.
pub struct UploadCheckpointFile {
    path: PathBuf,
}

impl UploadCheckpointFile {
    /// Bind a private checkpoint to one caller-owned path.
    #[must_use]
    pub const fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn temp(&self) -> PathBuf {
        let mut name = self.path.as_os_str().to_os_string();
        name.push(".tmp");
        PathBuf::from(name)
    }

    fn load_file(&self) -> StoreResult<Option<UploadCheckpoint>> {
        if self.path.file_name().is_none() {
            return Err(StoreError::Invalid);
        }
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
                return Err(StoreError::Invalid);
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(local_error(&error)),
        }
        let file = File::open(&self.path).map_err(|error| local_error(&error))?;
        let mut bytes = Vec::new();
        file.take((LIMIT + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| local_error(&error))?;
        if bytes.len() > LIMIT {
            return Ok(None);
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return Ok(None);
        };
        let Some(version) = value.get("format_version") else {
            return Ok(None);
        };
        if version.as_u64() != Some(u64::from(CHECKPOINT_VERSION)) {
            return Ok(None);
        }
        let Ok(envelope) = serde_json::from_value::<Envelope>(value) else {
            return Ok(None);
        };
        let canonical =
            serde_json::to_vec(&envelope.checkpoint).map_err(|_| StoreError::Invalid)?;
        if envelope.checksum != Digest::of(&canonical) || !envelope.checkpoint.shape_valid() {
            return Ok(None);
        }
        Ok(Some(envelope.checkpoint))
    }

    fn save_file(&self, checkpoint: &UploadCheckpoint) -> StoreResult<()> {
        if !checkpoint.shape_valid() {
            return Err(StoreError::Invalid);
        }
        let canonical = serde_json::to_vec(checkpoint).map_err(|_| StoreError::Invalid)?;
        let envelope = Envelope {
            format_version: CHECKPOINT_VERSION,
            checksum: Digest::of(&canonical),
            checkpoint: checkpoint.clone(),
        };
        let bytes = serde_json::to_vec(&envelope).map_err(|_| StoreError::Invalid)?;
        if bytes.len() > LIMIT {
            return Err(StoreError::Invalid);
        }
        let parent = self.path.parent().ok_or(StoreError::Invalid)?;
        check_parent(parent)?;
        // Replacing a regular file is intentional; a symlink or directory is
        // never overwritten.
        check_regular_or_missing(&self.path)?;
        let temp = self.temp();
        remove_regular_if_exists(&temp)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|error| local_error(&error))?;
        let written = file
            .write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|error| local_error(&error));
        drop(file);
        let result = written.and_then(|()| {
            fs::rename(&temp, &self.path).map_err(|error| local_error(&error))?;
            sync_dir(parent)
        });
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }

    fn remove_file(&self) -> StoreResult<()> {
        if self.path.file_name().is_none() {
            return Err(StoreError::Invalid);
        }
        if let Some(parent) = self.path.parent() {
            check_existing_parent(parent)?;
        }
        let target = check_regular_or_missing(&self.path)?;
        let temp = check_regular_or_missing(&self.temp())?;
        if !target && !temp {
            return Ok(());
        }
        if target {
            fs::remove_file(&self.path).map_err(|error| local_error(&error))?;
        }
        if temp {
            fs::remove_file(self.temp()).map_err(|error| local_error(&error))?;
        }
        if let Some(parent) = self.path.parent() {
            if parent.exists() {
                sync_dir(parent)?;
            }
        }
        Ok(())
    }
}

impl UploadControl for UploadCheckpointFile {
    fn check(&mut self) -> StoreResult<()> {
        Ok(())
    }

    fn load(&mut self) -> StoreResult<Option<UploadCheckpoint>> {
        self.load_file()
    }

    fn replace(&mut self, checkpoint: Option<&UploadCheckpoint>) -> StoreResult<()> {
        let Some(checkpoint) = checkpoint else {
            return self.remove_file();
        };
        self.save_file(checkpoint)
    }
}

fn check_parent(parent: &Path) -> StoreResult<()> {
    match fs::symlink_metadata(parent) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(StoreError::Invalid),
        Err(error) if error.kind() == ErrorKind::NotFound => Err(StoreError::Unavailable),
        Err(error) => Err(local_error(&error)),
    }
}

fn check_existing_parent(parent: &Path) -> StoreResult<()> {
    match fs::symlink_metadata(parent) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(StoreError::Invalid),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(local_error(&error)),
    }
}

fn check_regular_or_missing(path: &Path) -> StoreResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => Err(StoreError::Invalid),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(local_error(&error)),
    }
}

fn remove_regular_if_exists(path: &Path) -> StoreResult<()> {
    if check_regular_or_missing(path)? {
        fs::remove_file(path).map_err(|error| local_error(&error))?;
    }
    Ok(())
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> StoreResult<()> {
    match File::open(dir).and_then(|file| file.sync_all()) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(local_error(&error)),
    }
}

// Non-unix platforms have no directory-fsync primitive, so the stub keeps the
// `StoreResult<()>` shape its call sites expect. Clippy's `missing_const_for_fn`
// and `unnecessary_wraps` both fire on the empty body, but each suggestion would
// change the shared signature the unix variant and the callers use, so the two
// lints are silenced here on purpose.
#[cfg(not(unix))]
#[allow(clippy::missing_const_for_fn, clippy::unnecessary_wraps)]
fn sync_dir(_dir: &Path) -> StoreResult<()> {
    Ok(())
}

fn local_error(error: &std::io::Error) -> StoreError {
    match error.kind() {
        ErrorKind::PermissionDenied => StoreError::Denied,
        ErrorKind::InvalidData | ErrorKind::InvalidInput => StoreError::Invalid,
        _ => StoreError::Unavailable,
    }
}
