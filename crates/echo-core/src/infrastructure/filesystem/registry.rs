//! The root-id → absolute-path registry shared by the file-system adapters.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::application::object_store::evidence::TrustedFileEvidence;
use crate::application::read_accounting::ReadAccounting;
use crate::domain::ids::{LibraryRootId, RelativeMediaPath};
use crate::error::Error;

/// Maps a [`LibraryRootId`] to its absolute directory on this machine.
///
/// The desktop composition root registers a root when it is prepared or
/// activated and removes it when the root is unbound; adapters never read the
/// database for paths and use cases never see one. The registry deliberately
/// stores the path as given — canonicalization is a per-operation check so a
/// root whose directory is swapped behind Echo fails the containment check
/// instead of silently following the swap.
#[derive(Clone, Debug)]
pub struct RootRegistry {
    roots: Arc<Mutex<HashMap<LibraryRootId, PathBuf>>>,
    accounting: Arc<ReadAccounting>,
    trusted_files: Arc<TrustedFileEvidence>,
}

impl Default for RootRegistry {
    fn default() -> Self {
        Self {
            roots: Arc::new(Mutex::new(HashMap::new())),
            accounting: Arc::new(ReadAccounting::new()),
            trusted_files: Arc::new(TrustedFileEvidence::new()),
        }
    }
}

impl RootRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Shared per-stage read counters for this root binding.
    #[must_use]
    pub fn accounting(&self) -> Arc<ReadAccounting> {
        Arc::clone(&self.accounting)
    }

    /// Process-local trusted file evidence shared by all adapters bound to
    /// this registry. A new registry starts empty; evidence is never read
    /// from SQLite or the shared object-store protocol.
    #[must_use]
    pub fn trusted_files(&self) -> Arc<TrustedFileEvidence> {
        Arc::clone(&self.trusted_files)
    }

    /// Register (or re-point) a root. Called by the runtime / tests.
    ///
    /// # Panics
    ///
    /// Only if the registry mutex is poisoned (a prior panic while holding
    /// it), which indicates a bug in this adapter.
    pub fn register(&self, root: LibraryRootId, path: impl Into<PathBuf>) {
        self.trusted_files.invalidate_root(root);
        self.roots.lock().unwrap().insert(root, path.into());
    }

    /// Remove a root (the runtime dropped its binding).
    ///
    /// # Panics
    ///
    /// Only if the registry mutex is poisoned (see [`Self::register`]).
    pub fn unregister(&self, root: LibraryRootId) {
        self.trusted_files.invalidate_root(root);
        self.roots.lock().unwrap().remove(&root);
    }

    /// The absolute path of a root.
    ///
    /// # Panics
    ///
    /// Only if the registry mutex is poisoned (see [`Self::register`]).
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`] when the root is not currently registered — the
    /// same shape as a root that vanished between prepare and use.
    pub fn path_of(&self, root: LibraryRootId) -> Result<PathBuf, Error> {
        self.roots
            .lock()
            .unwrap()
            .get(&root)
            .cloned()
            .ok_or_else(|| Error::unavailable("library root", "root is not bound"))
    }

    /// Resolve a relative path without traversing symbolic links or Windows
    /// reparse points, including links in intermediate directories. Missing
    /// components are allowed for exclusive-create publication destinations.
    ///
    /// # Errors
    /// Fails closed on an unbound root, symlink/reparse point, unreadable
    /// ancestor, or an existing ancestor outside the canonical root.
    pub fn resolve_relative(
        &self,
        root: LibraryRootId,
        relative: &RelativeMediaPath,
    ) -> Result<PathBuf, Error> {
        self.resolve_path(root, relative, MissingPath::CheckCollision)?
            .ok_or_else(|| Error::invariant("destination resolution returned no path"))
    }

    /// Resolve an existing path without checking potential creation names.
    /// An absent path needs no sibling enumeration for read-only maintenance.
    pub(super) fn resolve_existing_relative(
        &self,
        root: LibraryRootId,
        relative: &RelativeMediaPath,
    ) -> Result<Option<PathBuf>, Error> {
        self.resolve_path(root, relative, MissingPath::Stop)
    }

    fn resolve_path(
        &self,
        root: LibraryRootId,
        relative: &RelativeMediaPath,
        missing: MissingPath,
    ) -> Result<Option<PathBuf>, Error> {
        let base = self.path_of(root)?;
        let root_meta = std::fs::symlink_metadata(&base)
            .map_err(|source| Error::io("inspect library root", source, &base))?;
        if linked(&root_meta) || !root_meta.is_dir() {
            return Err(Error::permission(
                "resolve library root",
                crate::error::PermKind::NotOwner,
            ));
        }
        let canonical_root = base
            .canonicalize()
            .map_err(|source| Error::io("canonicalize library root", source, &base))?;
        let mut path = base;
        for component in relative.normalized().split('/') {
            path.push(component);
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    if linked(&metadata) {
                        return Err(Error::permission(
                            "resolve library path",
                            crate::error::PermKind::NotOwner,
                        ));
                    }
                    let canonical = path
                        .canonicalize()
                        .map_err(|source| Error::io("canonicalize library path", source, &path))?;
                    if !canonical.starts_with(&canonical_root) {
                        return Err(Error::permission(
                            "library path containment",
                            crate::error::PermKind::NotOwner,
                        ));
                    }
                }
                Err(source) if source.kind() == std::io::ErrorKind::NotFound => match missing {
                    MissingPath::CheckCollision => reject_portable_collision(&path, component)?,
                    MissingPath::Stop => return Ok(None),
                },
                Err(source) => return Err(Error::io("inspect library path", source, &path)),
            }
        }
        Ok(Some(path))
    }

    /// Every registered root (diagnostics / shutdown only).
    ///
    /// # Panics
    ///
    /// Only if the registry mutex is poisoned (see [`Self::register`]).
    #[must_use]
    pub fn registered(&self) -> Vec<(LibraryRootId, PathBuf)> {
        self.roots
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| (*k, v.clone()))
            .collect()
    }
}

#[derive(Clone, Copy)]
enum MissingPath {
    CheckCollision,
    Stop,
}

pub(super) fn linked(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

/// A case-sensitive filesystem must not create two names that would address
/// one file on Windows or macOS. Existing exact paths remain readable; a new
/// spelling that aliases a foreign entry fails before exclusive creation.
fn reject_portable_collision(path: &std::path::Path, component: &str) -> Result<(), Error> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => return Err(Error::io("inspect destination names", source, parent)),
    };
    let mut identity = None;
    for entry in entries {
        let entry =
            entry.map_err(|source| Error::io("inspect destination name", source, parent))?;
        let name = entry.file_name();
        let collision = name.to_str().is_some_and(|name| {
            if component.is_ascii() && name.is_ascii() {
                // ASCII case folding and canonical decomposition reduce to a
                // case-insensitive byte comparison. Content-addressed chunks
                // have ASCII names, so avoid allocating Unicode-normalized
                // strings for every existing sibling.
                component.eq_ignore_ascii_case(name)
            } else {
                let expected = identity
                    .get_or_insert_with(|| crate::domain::text::path_identity_key(component));
                crate::domain::text::path_identity_key(name) == *expected
            }
        });
        if collision {
            return Err(Error::conflict(
                "library path collides by case or Unicode normalization",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_round_trips_and_reports_unknown_roots() {
        let registry = RootRegistry::new();
        let root = LibraryRootId::new();
        let dir = tempfile::tempdir().unwrap();
        registry.register(root, dir.path());
        assert_eq!(registry.path_of(root).unwrap(), dir.path());
        registry.unregister(root);
        let error = registry.path_of(root).unwrap_err();
        assert_eq!(error.code(), "unavailable");
    }

    // The fixture deliberately writes the Kelvin sign (U+212A), which is not
    // NFC, to prove portable collision checks fold it with the plain "k".
    #[allow(clippy::unicode_not_nfc)]
    #[test]
    fn portable_collision_fast_path_preserves_unicode_equivalence() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("abc123"), []).unwrap();
        assert!(reject_portable_collision(&dir.path().join("ABC123"), "ABC123").is_err());
        assert!(reject_portable_collision(&dir.path().join("abc124"), "abc124").is_ok());
        std::fs::write(dir.path().join("Kelvin"), []).unwrap();
        assert!(reject_portable_collision(&dir.path().join("kelvin"), "kelvin").is_err());
    }
}
