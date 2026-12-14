//! Offline, reversible conversion of operation receipts. A receipt is never
//! removed: atomic replacement releases redundant bytes at its original key.

use super::{
    chain, decode, invalid, io, portable, receipt, receipt_codec, Hook, ValidationCache, LIMIT,
};
use crate::domain::ids::LibraryRootId;
use crate::domain::library::durability::LibraryCommit;
use crate::domain::library::{
    LibraryManifest, COMPRESSED_RECEIPTS_VERSION, CURRENT_FORMAT_VERSION, MANIFEST_PATH,
};
use crate::error::Error;
use crate::infrastructure::filesystem::RootRegistry;
use std::fs;
use uuid::Uuid;

const OPERATIONS: &str = "echo/state/operations";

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

/// Validate the full inventory before the first format change. Only digests
/// and lengths survive the pass, never a library-sized list of commit bodies.
fn inventory(
    registry: &RootRegistry,
    root: LibraryRootId,
    manifest: &LibraryManifest,
    covered: u64,
) -> Result<Vec<Entry>, Error> {
    let mut entries = Vec::new();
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
            let raw = read(registry, root, id)?;
            let length = raw.len();
            let digest = blake3::hash(raw.as_bytes());
            let (original, packed) = receipt_codec::unpack(raw)?;
            let commit: LibraryCommit = decode(&original)?;
            commit.validate()?;
            if commit.batch.operation_id != id
                || commit.batch.library_id != manifest.library_id
                || commit.library_commit_seq > covered
            {
                return Err(invalid("foreign or uncovered operation receipt"));
            }
            if packed && manifest.format_version != COMPRESSED_RECEIPTS_VERSION {
                return Err(invalid("compressed receipt without format fence"));
            }
            entries.push(Entry {
                id,
                digest,
                packed,
                length,
                original: original.len(),
            });
        }
    }
    Ok(entries)
}

fn publish_version(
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
    if entry.packed != (mode == ReceiptMode::Restore) {
        return Ok(None);
    }
    let raw = read(registry, root, entry.id)?;
    if blake3::hash(raw.as_bytes()) != entry.digest {
        return Err(invalid("operation receipt changed after preflight"));
    }
    if entry.packed {
        Ok(Some(receipt_codec::unpack(raw)?.0.into_bytes()))
    } else {
        receipt_codec::pack(raw.as_bytes())
    }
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
        CURRENT_FORMAT_VERSION | COMPRESSED_RECEIPTS_VERSION
    ) {
        return Err(invalid("receipt maintenance requires a v3 or v4 journal"));
    }
    let covered = chain(registry, cache, root)?
        .checkpoint
        .map_or(0, |anchor| anchor.library_commit_seq);
    let entries = inventory(registry, root, &manifest, covered)?;
    let fenced = manifest.format_version == COMPRESSED_RECEIPTS_VERSION;
    if mode == ReceiptMode::Compress && !fenced {
        publish_version(registry, root, &raw, COMPRESSED_RECEIPTS_VERSION, hook)?;
    } else if mode != ReceiptMode::Preview {
        io::flush_existing(registry, root, MANIFEST_PATH, "receipt_fence", hook)?;
    }

    let mut report = ReceiptReport::default();
    let mut directories = io::DirectorySyncSet::default();
    for entry in entries {
        report.inspected += 1;
        report.before_bytes += entry.length as u64;
        report.original_bytes += entry.original as u64;
        let path = receipt(entry.id);
        if let Some(bytes) = replacement(registry, root, &entry, mode)? {
            if mode != ReceiptMode::Preview {
                io::replace_verified(
                    registry,
                    root,
                    &path,
                    &bytes,
                    entry.digest,
                    "receipt_convert",
                    hook,
                )?;
            }
            report.changed += 1;
            report.after_bytes += bytes.len() as u64;
        } else {
            report.after_bytes += entry.length as u64;
            // An interrupted prior attempt may have renamed a file without
            // syncing its parent. Prove it again before allowing old readers.
            if mode == ReceiptMode::Restore && fenced {
                let file = io::flush_file(registry, root, &path, "receipt_restore", hook)?;
                directories.include_ancestors(
                    registry,
                    root,
                    file.parent()
                        .ok_or_else(|| invalid("missing receipt parent"))?,
                )?;
            }
        }
    }
    if mode == ReceiptMode::Restore && fenced {
        directories.sync(registry, root, "receipt_restore", hook)?;
        publish_version(registry, root, &raw, CURRENT_FORMAT_VERSION, hook)?;
    }
    Ok(report)
}
