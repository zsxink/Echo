//! Verify a checkpoint's materialized files without resolving the same parent
//! directories thousands of times. Handles and evidence are local to one read;
//! no file contents or filesystem metadata are trusted between operations.

use super::{invalid, LIMIT};
use crate::domain::ids::LibraryRootId;
use crate::error::Error;
use crate::infrastructure::filesystem::RootRegistry;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn verify(
    registry: &RootRegistry,
    root: LibraryRootId,
    files: &BTreeMap<String, String>,
    newer: &BTreeSet<String>,
) -> Result<(), Error> {
    read_verified(registry, root, files, newer, LIMIT, |_, _| Ok(()))
}

/// Verified ancestor directories of the previous checkpoint path. The
/// checkpoint map iterates in sorted order, so paths sharing an ancestor visit
/// it consecutively; keeping the resolved stack lets one pass resolve each
/// directory once instead of once per file.
#[cfg(any(not(unix), test))]
#[derive(Default)]
struct AncestorStack {
    stack: Vec<(String, std::path::PathBuf)>,
}

#[cfg(any(not(unix), test))]
impl AncestorStack {
    /// Resolve `parents` below `base`, invoking `verify` only for directories
    /// an earlier path in this pass has not already verified.
    fn resolve(
        &mut self,
        base: &std::path::Path,
        parents: &[&str],
        mut verify: impl FnMut(&std::path::Path) -> Result<(), Error>,
    ) -> Result<std::path::PathBuf, Error> {
        let common = self
            .stack
            .iter()
            .zip(parents)
            .take_while(|((name, _), parent)| name == **parent)
            .count();
        self.stack.truncate(common);
        let mut path = self
            .stack
            .last()
            .map_or_else(|| base.to_path_buf(), |(_, path)| path.clone());
        for parent in &parents[common..] {
            path.push(parent);
            verify(&path)?;
            self.stack.push(((*parent).to_owned(), path.clone()));
        }
        Ok(path)
    }
}

#[cfg(not(unix))]
pub(super) fn read_verified(
    registry: &RootRegistry,
    root: LibraryRootId,
    files: &BTreeMap<String, String>,
    newer: &BTreeSet<String>,
    limit: usize,
    visit: impl FnMut(&str, &str) -> Result<(), Error>,
) -> Result<(), Error> {
    verify_portable_with_audit_hook(registry, root, files, newer, limit, visit, || {})
}

/// Portable counterpart of the Unix audit-hook entry point: resolve each
/// ancestor directory once, then recheck every traversed directory before
/// trusting the proof.
#[cfg(not(unix))]
#[allow(clippy::too_many_lines)] // Keep traversal and the closing audit together.
fn verify_portable_with_audit_hook(
    registry: &RootRegistry,
    root: LibraryRootId,
    files: &BTreeMap<String, String>,
    newer: &BTreeSet<String>,
    limit: usize,
    mut visit: impl FnMut(&str, &str) -> Result<(), Error>,
    before_audit: impl FnOnce(),
) -> Result<(), Error> {
    use crate::domain::ids::RelativeMediaPath;

    let base = registry.path_of(root)?;
    let root_metadata = std::fs::symlink_metadata(&base)
        .map_err(|error| Error::io("inspect library root", error, &base))?;
    if is_link_like(&root_metadata) || !root_metadata.is_dir() {
        return Err(invalid("library root is not a directory"));
    }
    let canonical_root = base
        .canonicalize()
        .map_err(|error| Error::io("canonicalize library root", error, &base))?;
    let mut ancestors = AncestorStack::default();
    let mut directory_evidence = BTreeSet::from([base.clone()]);
    for (relative, digest) in files {
        if newer.contains(relative) {
            continue;
        }
        let checked = RelativeMediaPath::new(relative)?;
        let components: Vec<_> = checked.normalized().split('/').collect();
        let (filename, parents) = components
            .split_last()
            .ok_or_else(|| invalid("empty checkpoint path"))?;
        let directory = ancestors.resolve(&base, parents, |path| {
            verify_directory(&canonical_root, path)?;
            directory_evidence.insert(path.to_path_buf());
            Ok(())
        })?;
        let file_path = directory.join(filename);
        let raw = read_file(&file_path, limit)?;
        if blake3::hash(raw.as_bytes()).to_hex().as_str() != digest {
            return Err(invalid("checkpoint file digest mismatch"));
        }
        visit(relative, &raw)?;
    }
    // A retained path cannot prove a directory is the same one seen earlier:
    // without a stable file identity (see design D10) a same-name replacement
    // is only observable through its type and link state. Recheck every
    // traversed path after the reads instead of trusting the cached prefixes.
    before_audit();
    if registry.path_of(root)? != base {
        return Err(invalid("library root binding changed during verification"));
    }
    for path in &directory_evidence {
        let metadata = std::fs::symlink_metadata(path)
            .map_err(|error| Error::io("recheck checkpoint directory", error, path))?;
        if is_link_like(&metadata) || !metadata.is_dir() {
            return Err(invalid("checkpoint directory changed during verification"));
        }
    }
    Ok(())
}

/// Reject symbolic links and, on Windows, every reparse point: junctions and
/// other redirectors are not reported by [`std::fs::FileType::is_symlink`].
#[cfg(not(unix))]
fn is_link_like(metadata: &std::fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

#[cfg(not(unix))]
fn verify_directory(canonical_root: &std::path::Path, path: &std::path::Path) -> Result<(), Error> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| Error::io("inspect checkpoint directory", error, path))?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(invalid("checkpoint directory is not a directory"));
    }
    let canonical = path
        .canonicalize()
        .map_err(|error| Error::io("canonicalize checkpoint directory", error, path))?;
    if !canonical.starts_with(canonical_root) {
        return Err(invalid("checkpoint directory escapes the library root"));
    }
    Ok(())
}

/// Read one checkpoint file with the same bounds as `portable::read`, but at a
/// path whose ancestors were already verified in this pass.
#[cfg(not(unix))]
fn read_file(path: &std::path::Path, limit: usize) -> Result<String, Error> {
    use std::io::Read as _;

    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(invalid("checkpoint file missing"));
        }
        Err(error) => return Err(Error::io("inspect checkpoint file", error, path)),
    };
    if is_link_like(&metadata) || !metadata.is_file() {
        return Err(invalid("checkpoint file is not a regular file"));
    }
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(invalid("checkpoint file missing"));
        }
        Err(error) => return Err(Error::io("open checkpoint file", error, path)),
    };
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| Error::io("read checkpoint file", error, path))?;
    if bytes.len() > limit {
        return Err(invalid("invalid checkpoint file contents"));
    }
    String::from_utf8(bytes).map_err(|_| invalid("checkpoint file is not UTF-8"))
}

#[cfg(unix)]
pub(super) fn read_verified(
    registry: &RootRegistry,
    root: LibraryRootId,
    files: &BTreeMap<String, String>,
    newer: &BTreeSet<String>,
    limit: usize,
    visit: impl FnMut(&str, &str) -> Result<(), Error>,
) -> Result<(), Error> {
    verify_with_audit_hook(registry, root, files, newer, limit, visit, || {})
}

#[cfg(unix)]
#[allow(clippy::too_many_lines)] // Keep opening and auditing the same namespace proof together.
fn verify_with_audit_hook(
    registry: &RootRegistry,
    root: LibraryRootId,
    files: &BTreeMap<String, String>,
    newer: &BTreeSet<String>,
    limit: usize,
    mut visit: impl FnMut(&str, &str) -> Result<(), Error>,
    before_audit: impl FnOnce(),
) -> Result<(), Error> {
    use crate::domain::ids::RelativeMediaPath;
    use rustix::fs::{open, openat, Mode, OFlags};
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    let base = registry.path_of(root)?;
    let root_metadata = std::fs::symlink_metadata(&base)
        .map_err(|error| Error::io("inspect library root", error, &base))?;
    if root_metadata.file_type().is_symlink() || !root_metadata.is_dir() {
        return Err(invalid("library root is not a directory"));
    }
    let directory_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let root_handle = std::fs::File::from(
        open(&base, directory_flags, Mode::empty())
            .map_err(|error| Error::io("open library root", error.into(), &base))?,
    );
    let opened_root = root_handle
        .metadata()
        .map_err(|error| Error::io("inspect library root", error, &base))?;
    if (opened_root.dev(), opened_root.ino()) != (root_metadata.dev(), root_metadata.ino()) {
        return Err(invalid("library root changed during verification"));
    }
    let mut directory_evidence =
        BTreeMap::from([(base.clone(), (opened_root.dev(), opened_root.ino()))]);
    let mut stack: Vec<(String, std::fs::File)> = Vec::new();
    for (relative, digest) in files {
        if newer.contains(relative) {
            continue;
        }
        let checked = RelativeMediaPath::new(relative)?;
        let components: Vec<_> = checked.normalized().split('/').collect();
        let (filename, parents) = components
            .split_last()
            .ok_or_else(|| invalid("empty checkpoint path"))?;
        let common = stack
            .iter()
            .zip(parents)
            .take_while(|((name, _), parent)| name == **parent)
            .count();
        stack.truncate(common);
        let mut directory_path: PathBuf = base.clone();
        for parent in &parents[..common] {
            directory_path.push(parent);
        }
        for parent in &parents[common..] {
            directory_path.push(parent);
            let parent_handle = stack.last().map_or(&root_handle, |(_, file)| file);
            let handle = std::fs::File::from(
                openat(parent_handle, *parent, directory_flags, Mode::empty()).map_err(
                    |error| Error::io("open checkpoint directory", error.into(), &directory_path),
                )?,
            );
            let metadata = handle.metadata().map_err(|error| {
                Error::io("inspect checkpoint directory", error, &directory_path)
            })?;
            let identity = (metadata.dev(), metadata.ino());
            if directory_evidence
                .insert(directory_path.clone(), identity)
                .is_some_and(|before| before != identity)
            {
                return Err(invalid("checkpoint directory changed during verification"));
            }
            stack.push(((*parent).to_owned(), handle));
        }
        let parent_handle = stack.last().map_or(&root_handle, |(_, file)| file);
        let file_path = base.join(checked.normalized());
        let file = std::fs::File::from(
            openat(
                parent_handle,
                *filename,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::empty(),
            )
            .map_err(|error| Error::io("open checkpoint file", error.into(), &file_path))?,
        );
        if !file
            .metadata()
            .map_err(|error| Error::io("inspect checkpoint file", error, &file_path))?
            .is_file()
        {
            return Err(invalid("checkpoint file is not a regular file"));
        }
        let mut bytes = Vec::new();
        file.take((limit + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| Error::io("read checkpoint file", error, &file_path))?;
        if bytes.len() > limit {
            return Err(invalid("invalid checkpoint file contents"));
        }
        let raw =
            std::str::from_utf8(&bytes).map_err(|_| invalid("checkpoint file is not UTF-8"))?;
        if blake3::hash(&bytes).to_hex().as_str() != digest {
            return Err(invalid("checkpoint file digest mismatch"));
        }
        visit(relative, raw)?;
    }
    // A retained directory handle remains usable after rename or replacement.
    // Check every traversed namespace edge again before trusting the proof.
    before_audit();
    if registry.path_of(root)? != base {
        return Err(invalid("library root binding changed during verification"));
    }
    for (path, expected) in directory_evidence {
        let actual = std::fs::symlink_metadata(&path)
            .map_err(|error| Error::io("recheck checkpoint directory", error, &path))?;
        if actual.file_type().is_symlink()
            || !actual.is_dir()
            || (actual.dev(), actual.ino()) != expected
        {
            return Err(invalid("checkpoint directory changed during verification"));
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn verified_checkpoint_files_reject_tampering_and_symlinked_directories() {
        let directory = tempfile::tempdir().unwrap();
        let registry = RootRegistry::new();
        let root = LibraryRootId::new();
        registry.register(root, directory.path());
        let relative = "echo/records/song/aa/example.json";
        let path = directory.path().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"original").unwrap();
        let files = BTreeMap::from([(
            relative.to_owned(),
            blake3::hash(b"original").to_hex().to_string(),
        )]);
        verify(&registry, root, &files, &BTreeSet::new()).unwrap();
        std::fs::write(&path, b"tampered").unwrap();
        assert!(verify(&registry, root, &files, &BTreeSet::new()).is_err());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        let outside = directory.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("example.json"), b"original").unwrap();
        std::os::unix::fs::symlink(&outside, path.parent().unwrap()).unwrap();
        assert!(verify(&registry, root, &files, &BTreeSet::new()).is_err());
    }

    #[test]
    fn verified_checkpoint_files_reject_directory_replacement_during_read() {
        let directory = tempfile::tempdir().unwrap();
        let registry = RootRegistry::new();
        let root = LibraryRootId::new();
        registry.register(root, directory.path());
        let relative = "echo/records/song/aa/example.json";
        let path = directory.path().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"original").unwrap();
        let files = BTreeMap::from([(
            relative.to_owned(),
            blake3::hash(b"original").to_hex().to_string(),
        )]);
        let parent = path.parent().unwrap().to_path_buf();
        let moved = parent.with_file_name("moved");
        let outside = directory.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let result = verify_with_audit_hook(
            &registry,
            root,
            &files,
            &BTreeSet::new(),
            LIMIT,
            |_, _| Ok(()),
            || {
                std::fs::rename(&parent, &moved).unwrap();
                std::os::unix::fs::symlink(&outside, &parent).unwrap();
            },
        );
        assert!(result.is_err());
    }

    #[test]
    #[ignore = "repeatable local filesystem performance measurement"]
    fn compare_checkpoint_verification_paths() {
        let directory = tempfile::tempdir().unwrap();
        let registry = RootRegistry::new();
        let root = LibraryRootId::new();
        registry.register(root, directory.path());
        let mut files = BTreeMap::new();
        for index in 0..1000 {
            let relative = format!("echo/records/song/{:02x}/{index:032x}.json", index % 256);
            let path = directory.path().join(&relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let bytes = format!("{{\"id\":{index}}}");
            std::fs::write(path, &bytes).unwrap();
            files.insert(
                relative,
                blake3::hash(bytes.as_bytes()).to_hex().to_string(),
            );
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        for _ in 0..20 {
            let start = std::time::Instant::now();
            for (path, digest) in &files {
                let raw = super::super::portable::read(&registry, root, path, LIMIT)
                    .unwrap()
                    .unwrap();
                assert_eq!(blake3::hash(raw.as_bytes()).to_hex().as_str(), digest);
            }
            before.push(start.elapsed());
            let start = std::time::Instant::now();
            verify(&registry, root, &files, &BTreeSet::new()).unwrap();
            after.push(start.elapsed());
        }
        before.sort();
        after.sort();
        eprintln!(
            "checkpoint files=1000 p95 before={:.2}ms after={:.2}ms",
            before[18].as_secs_f64() * 1000.0,
            after[18].as_secs_f64() * 1000.0
        );
    }
}

/// The ancestor cache is platform-neutral so the reuse contract is testable
/// everywhere, including hosts that never compile the portable branch.
#[cfg(test)]
mod ancestor_tests {
    use super::*;
    use crate::domain::ids::RelativeMediaPath;

    #[test]
    fn one_pass_resolves_each_ancestor_directory_once() {
        let base = std::path::Path::new("library");
        // Sorted like the checkpoint `BTreeMap`; consecutive paths share
        // prefixes and each distinct directory appears exactly once.
        let files = [
            "echo/records/song/aa/1.json",
            "echo/records/song/aa/2.json",
            "echo/records/song/ab/3.json",
            "echo/records/tag/aa/4.json",
        ];
        let mut ancestors = AncestorStack::default();
        let mut resolved = Vec::new();
        for relative in files {
            let checked = RelativeMediaPath::new(relative).unwrap();
            let components: Vec<_> = checked.normalized().split('/').collect();
            let (_filename, parents) = components.split_last().unwrap();
            ancestors
                .resolve(base, parents, |path| {
                    resolved.push(path.to_path_buf());
                    Ok(())
                })
                .unwrap();
        }
        let expected: Vec<std::path::PathBuf> = [
            "library/echo",
            "library/echo/records",
            "library/echo/records/song",
            "library/echo/records/song/aa",
            "library/echo/records/song/ab",
            "library/echo/records/tag",
            "library/echo/records/tag/aa",
        ]
        .iter()
        .map(std::path::PathBuf::from)
        .collect();
        assert_eq!(
            resolved, expected,
            "every ancestor directory is verified exactly once per pass"
        );
    }
}

#[cfg(all(test, not(unix)))]
mod portable_tests {
    use super::*;

    struct Fixture {
        _directory: tempfile::TempDir,
        registry: RootRegistry,
        root: LibraryRootId,
        files: BTreeMap<String, String>,
    }

    fn fixture() -> Fixture {
        let directory = tempfile::tempdir().unwrap();
        let registry = RootRegistry::new();
        let root = LibraryRootId::new();
        registry.register(root, directory.path());
        let relative = "echo/records/song/aa/example.json";
        let path = directory.path().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"original").unwrap();
        let files = BTreeMap::from([(
            relative.to_owned(),
            blake3::hash(b"original").to_hex().to_string(),
        )]);
        Fixture {
            _directory: directory,
            registry,
            root,
            files,
        }
    }

    #[test]
    fn portable_verification_accepts_an_unchanged_tree() {
        let fixture = fixture();
        verify(
            &fixture.registry,
            fixture.root,
            &fixture.files,
            &BTreeSet::new(),
        )
        .unwrap();
    }

    #[test]
    fn portable_verification_rejects_directory_replacement_during_read() {
        let fixture = fixture();
        let relative = "echo/records/song/aa/example.json";
        let parent = fixture
            .registry
            .path_of(fixture.root)
            .unwrap()
            .join(relative)
            .parent()
            .unwrap()
            .to_path_buf();
        let moved = parent.with_file_name("moved");
        let result = verify_portable_with_audit_hook(
            &fixture.registry,
            fixture.root,
            &fixture.files,
            &BTreeSet::new(),
            LIMIT,
            |_, _| Ok(()),
            || {
                std::fs::rename(&parent, &moved).unwrap();
                // Replace the traversed directory with a regular file: the
                // closing recheck must fail instead of accepting the prefix.
                std::fs::write(&parent, b"replacement").unwrap();
            },
        );
        assert!(result.is_err());
    }

    /// Windows counterpart of `compare_checkpoint_verification_paths`: the same
    /// 1,000-file tree, comparing per-file `portable::read` (the pre-change
    /// access pattern) with one `verify` pass (ancestor-directory reuse).
    #[test]
    #[ignore = "repeatable local filesystem performance measurement"]
    fn compare_portable_checkpoint_verification_paths() {
        let directory = tempfile::tempdir().unwrap();
        let registry = RootRegistry::new();
        let root = LibraryRootId::new();
        registry.register(root, directory.path());
        let mut files = BTreeMap::new();
        for index in 0..1000 {
            let relative = format!("echo/records/song/{:02x}/{index:032x}.json", index % 256);
            let path = directory.path().join(&relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let bytes = format!("{{\"id\":{index}}}");
            std::fs::write(path, &bytes).unwrap();
            files.insert(
                relative,
                blake3::hash(bytes.as_bytes()).to_hex().to_string(),
            );
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        for _ in 0..20 {
            let start = std::time::Instant::now();
            for (path, digest) in &files {
                let raw = super::super::portable::read(&registry, root, path, LIMIT)
                    .unwrap()
                    .unwrap();
                assert_eq!(blake3::hash(raw.as_bytes()).to_hex().as_str(), digest);
            }
            before.push(start.elapsed());
            let start = std::time::Instant::now();
            verify(&registry, root, &files, &BTreeSet::new()).unwrap();
            after.push(start.elapsed());
        }
        before.sort();
        after.sort();
        eprintln!(
            "portable checkpoint files=1000 p95 before={:.2}ms after={:.2}ms",
            before[18].as_secs_f64() * 1000.0,
            after[18].as_secs_f64() * 1000.0
        );
    }
}
