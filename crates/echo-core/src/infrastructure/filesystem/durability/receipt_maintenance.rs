//! Offline, reversible conversion of operation receipts. A receipt is never
//! removed: atomic replacement releases redundant bytes at its original key.

use super::{
    chain, decode, invalid, io, portable, receipt, receipt_codec, Hook, ValidationCache, LIMIT,
};
use crate::domain::ids::LibraryRootId;
use crate::domain::library::durability::LibraryCommit;
use crate::domain::library::{
    LibraryManifest, COMPRESSED_RECEIPTS_VERSION, CURRENT_FORMAT_VERSION, MANIFEST_PATH,
    OBJECT_STORE_COMPRESSED_VERSION, OBJECT_STORE_VERSION,
};
use crate::error::Error;
use crate::infrastructure::filesystem::RootRegistry;
use std::collections::VecDeque;
use std::fs;
use std::thread;
use uuid::Uuid;

const OPERATIONS: &str = "echo/state/operations";
const PARALLEL_LIMIT: usize = 16 * 1024 * 1024;

fn worker_limit() -> usize {
    thread::available_parallelism().map_or(1, |n| n.get().min(3))
}

/// Explicit local maintenance, independent of LAN sessions and SQLite.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReceiptMode {
    /// Calculate exact logical sizes without creating a lock or changing files.
    Preview,
    /// Fence v3 writers and compress eligible historical and future receipts.
    Compress,
    /// Restore original bytes and re-enable v3 writers after all file barriers.
    Restore,
}

/// Logical lengths exclude filesystem metadata and retained backup copies.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct ReceiptReport {
    pub inspected: usize,
    pub changed: usize,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub original_bytes: u64,
}

struct Entry {
    id: Uuid,
    digest: blake3::Hash,
    packed: bool,
    length: usize,
    original: usize,
}

fn names(
    registry: &RootRegistry,
    root: LibraryRootId,
    relative: &str,
) -> Result<Vec<String>, Error> {
    let path = portable::path(registry, root, relative)?;
    let entries = match fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(e) if relative == OPERATIONS && e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new())
        }
        Err(e) => return Err(Error::io("list operation receipts", e, &path)),
    };
    let mut result = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| Error::io("inspect operation receipt", e, &path))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("non-UTF8 operation receipt name"))?;
        if name == ".DS_Store" {
            continue;
        }
        let kind = entry
            .file_type()
            .map_err(|e| Error::io("inspect receipt type", e, &path))?;
        if (relative == OPERATIONS && !kind.is_dir()) || (relative != OPERATIONS && !kind.is_file())
        {
            return Err(invalid("unexpected operation receipt entry"));
        }
        result.push(name);
    }
    result.sort_unstable();
    Ok(result)
}

fn read(registry: &RootRegistry, root: LibraryRootId, id: Uuid) -> Result<String, Error> {
    portable::read(registry, root, &receipt(id), LIMIT)?
        .ok_or_else(|| invalid("operation receipt disappeared during maintenance"))
}

fn receipt_ids(registry: &RootRegistry, root: LibraryRootId) -> Result<Vec<Uuid>, Error> {
    let mut ids = Vec::new();
    for shard in names(registry, root, OPERATIONS)? {
        if shard.len() != 2
            || !shard
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(invalid("invalid operation receipt shard"));
        }
        let folder = format!("{OPERATIONS}/{shard}");
        for name in names(registry, root, &folder)? {
            // A killed atomic publication can leave a private temporary.
            // Never promote it, count it as evidence or delete unknown data.
            if name
                .split_once(".tmp-")
                .is_some_and(|(a, b)| Uuid::parse_str(a).is_ok() && Uuid::parse_str(b).is_ok())
            {
                continue;
            }
            let id = name
                .strip_suffix(".json")
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| invalid("invalid operation receipt filename"))?;
            if receipt(id) != format!("{folder}/{name}") {
                return Err(invalid("misplaced operation receipt"));
            }
            ids.push(id);
        }
    }
    Ok(ids)
}

/// Validate the full inventory before the first format change. Only digests
/// and lengths survive the pass, never a library-sized list of commit bodies.
fn inventory(
    registry: &RootRegistry,
    root: LibraryRootId,
    manifest: &LibraryManifest,
    covered: u64,
) -> Result<Vec<Entry>, Error> {
    let mut entries = Vec::new();
    let width = worker_limit();
    thread::scope(|scope| {
        let mut pending = VecDeque::new();
        for id in receipt_ids(registry, root)? {
            let raw = read(registry, root, id)?;
            let length = raw.len();
            let digest = blake3::hash(raw.as_bytes());
            let (original, packed) = receipt_codec::unpack(raw)?;
            if packed && !manifest.compressed_receipts() {
                return Err(invalid("compressed receipt without format fence"));
            }
            let size = original.len();
            let validate = move || {
                let commit: LibraryCommit = decode(&original)?;
                commit.validate()?;
                if commit.batch.operation_id != id
                    || commit.batch.library_id != manifest.library_id
                    || commit.library_commit_seq > covered
                {
                    return Err(invalid("foreign or uncovered operation receipt"));
                }
                Ok(())
            };
            // Size is known only after bounded unpack. Check small records
            // inline while larger ones validate, never queuing a whole shard.
            if size > PARALLEL_LIMIT {
                while let Some(job) = pending.pop_front() {
                    finish(job)?;
                }
            }
            if width > 1 && (receipt_codec::MIN_BYTES..=PARALLEL_LIMIT).contains(&size) {
                if pending.len() == width {
                    if let Some(job) = pending.pop_front() {
                        finish(job)?;
                    }
                }
                pending.push_back(
                    thread::Builder::new()
                        .spawn_scoped(scope, validate)
                        .map_err(|_| invalid("cannot start receipt validation worker"))?,
                );
            } else {
                validate()?;
            }
            entries.push(Entry {
                id,
                digest,
                packed,
                length,
                original: size,
            });
        }
        for job in pending {
            finish(job)?;
        }
        Ok(entries)
    })
}

fn finish<T>(job: thread::ScopedJoinHandle<'_, Result<T, Error>>) -> Result<T, Error> {
    job.join()
        .map_err(|_| invalid("receipt maintenance worker failed"))?
}

pub(super) fn publish_version(
    registry: &RootRegistry,
    root: LibraryRootId,
    raw: &str,
    version: u64,
    hook: &mut Hook<'_>,
) -> Result<(), Error> {
    // Preserve extension fields instead of round-tripping a typed subset.
    let mut document: serde_json::Value = decode(raw)?;
    document["format_version"] = version.into();
    let bytes = portable::encode(&document, portable::MAX_RECORD_BYTES)?;
    io::replace_verified(
        registry,
        root,
        MANIFEST_PATH,
        &bytes,
        blake3::hash(raw.as_bytes()),
        None,
        "receipt_version",
        hook,
    )
}

fn replacement(
    registry: &RootRegistry,
    root: LibraryRootId,
    entry: &Entry,
    mode: ReceiptMode,
) -> Result<Option<Vec<u8>>, Error> {
    let raw = portable::read(registry, root, &receipt(entry.id), entry.length)?
        .ok_or_else(|| invalid("operation receipt disappeared after preflight"))?;
    if blake3::hash(raw.as_bytes()) != entry.digest {
        return Err(invalid("operation receipt changed after preflight"));
    }
    let original = receipt_codec::unpack(raw)?.0;
    if mode == ReceiptMode::Restore {
        return Ok(Some(original.into_bytes()));
    }
    // Repack only when the savings over the current file justify another write.
    Ok(receipt_codec::pack_offline(original.as_bytes())?
        .filter(|bytes| bytes.len() <= entry.length * 4 / 5))
}

/// Keep a bounded queue of read-only work ahead of the sole publisher. Large
/// records run alone. On failure the scope joins workers before releasing the
/// writer lock, and no worker can publish a prepared replacement.
fn convert(
    registry: &RootRegistry,
    root: LibraryRootId,
    entries: &[&Entry],
    mode: ReceiptMode,
    mut publish: impl FnMut(&Entry, Vec<u8>) -> Result<(), Error>,
) -> Result<(), Error> {
    let width = worker_limit();
    thread::scope(|scope| {
        let mut remaining = entries.iter().copied().peekable();
        let mut pending = VecDeque::new();
        loop {
            while width > 1 && pending.len() < width {
                let Some(entry) = remaining.next_if(|e| e.original.max(e.length) <= PARALLEL_LIMIT)
                else {
                    break;
                };
                let job = thread::Builder::new()
                    .spawn_scoped(scope, move || replacement(registry, root, entry, mode))
                    .map_err(|_| invalid("cannot start receipt conversion worker"))?;
                pending.push_back((entry, job));
            }
            let (entry, bytes) = if let Some((entry, job)) = pending.pop_front() {
                (entry, finish(job)?)
            } else if let Some(entry) = remaining.next() {
                (entry, replacement(registry, root, entry, mode)?)
            } else {
                return Ok(());
            };
            if let Some(bytes) = bytes {
                publish(entry, bytes)?;
            }
        }
    })
}

pub(in crate::infrastructure::filesystem) fn maintain(
    registry: &RootRegistry,
    cache: &ValidationCache,
    root: LibraryRootId,
    mode: ReceiptMode,
    hook: &mut Hook<'_>,
) -> Result<ReceiptReport, Error> {
    let raw = portable::read(registry, root, MANIFEST_PATH, portable::MAX_RECORD_BYTES)?
        .ok_or_else(|| invalid("missing library manifest"))?;
    let manifest: LibraryManifest = decode(&raw)?;
    if !matches!(
        manifest.format_version,
        CURRENT_FORMAT_VERSION
            | COMPRESSED_RECEIPTS_VERSION
            | OBJECT_STORE_VERSION
            | OBJECT_STORE_COMPRESSED_VERSION
    ) {
        return Err(invalid("receipt maintenance requires a compatible journal"));
    }
    let covered = chain(registry, cache, root)?
        .checkpoint
        .map_or(0, |anchor| anchor.library_commit_seq);
    let entries = inventory(registry, root, &manifest, covered)?;
    let fenced = manifest.compressed_receipts();
    let (plain, compressed) = if manifest.format_version >= OBJECT_STORE_VERSION {
        (OBJECT_STORE_VERSION, OBJECT_STORE_COMPRESSED_VERSION)
    } else {
        (CURRENT_FORMAT_VERSION, COMPRESSED_RECEIPTS_VERSION)
    };
    if mode == ReceiptMode::Compress && !fenced {
        publish_version(registry, root, &raw, compressed, hook)?;
    } else if mode != ReceiptMode::Preview {
        io::flush_existing(registry, root, MANIFEST_PATH, "receipt_fence", hook)?;
    }

    let mut report = ReceiptReport::default();
    let mut directories = io::DirectorySyncSet::default();
    let mut candidates = Vec::new();
    for entry in &entries {
        report.inspected += 1;
        report.before_bytes += entry.length as u64;
        report.original_bytes += entry.original as u64;
        report.after_bytes += entry.length as u64;
        if mode == ReceiptMode::Restore {
            if entry.packed {
                candidates.push(entry);
            } else if fenced {
                // An earlier restore may have stopped just after rename.
                let file =
                    io::flush_file(registry, root, &receipt(entry.id), "receipt_restore", hook)?;
                directories.include_ancestors(
                    registry,
                    root,
                    file.parent()
                        .ok_or_else(|| invalid("missing receipt parent"))?,
                )?;
            }
        } else {
            if entry.original >= receipt_codec::MIN_BYTES {
                candidates.push(entry);
            }
            if mode == ReceiptMode::Compress && entry.packed {
                // A retry must also cover a previous, already visible rename.
                let file = portable::path(registry, root, &receipt(entry.id))?;
                directories.include_ancestors(
                    registry,
                    root,
                    file.parent()
                        .ok_or_else(|| invalid("missing receipt parent"))?,
                )?;
            }
        }
    }
    convert(registry, root, &candidates, mode, |entry, bytes| {
        if mode != ReceiptMode::Preview {
            io::replace_verified(
                registry,
                root,
                &receipt(entry.id),
                &bytes,
                entry.digest,
                Some(&mut directories),
                "receipt_convert",
                hook,
            )?;
        }
        report.changed += 1;
        report.after_bytes = report.after_bytes - entry.length as u64 + bytes.len() as u64;
        Ok(())
    })?;
    if mode != ReceiptMode::Preview {
        directories.sync(registry, root, "receipt_convert", hook)?;
    }
    if mode == ReceiptMode::Restore && fenced {
        publish_version(registry, root, &raw, plain, hook)?;
    }
    Ok(report)
}
