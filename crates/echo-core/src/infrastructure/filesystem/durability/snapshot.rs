//! Content-addressed snapshot leaves keep durable roots independent of history.
//! Only obsolete leaves are collected; user resources and operation receipts stay held.
use super::{decode, invalid, io, portable, verified_files, Hook, LIMIT};
use crate::domain::ids::LibraryRootId;
use crate::error::Error;
use crate::infrastructure::filesystem::RootRegistry;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const DIRECTORY: &str = "echo/state/checkpoint-chunks";
const LEAF_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    shards: BTreeMap<String, String>,
    entries: usize,
}

fn bucket(key: &str) -> String {
    blake3::hash(key.as_bytes()).to_hex()[..2].to_owned()
}
fn relative(digest: &str) -> Result<String, Error> {
    if !crate::domain::library::durability::valid_digest(digest) {
        return Err(invalid("invalid snapshot leaf digest"));
    }
    Ok(format!("{DIRECTORY}/{digest}.json"))
}

fn owned_temporary(name: &str) -> bool {
    name.split_once(".tmp-").is_some_and(|(digest, suffix)| {
        crate::domain::library::durability::valid_digest(digest)
            && suffix
                .parse::<uuid::Uuid>()
                .is_ok_and(|id| id.to_string() == suffix)
    })
}

/// Group the values into the leaves they are published as.
///
/// The partition only depends on the key, so the measuring and the publishing
/// path always agree on which values share a leaf.
fn grouped<K: AsRef<str> + Ord, T>(
    values: &BTreeMap<K, T>,
) -> BTreeMap<String, BTreeMap<&str, &T>> {
    let mut shards = BTreeMap::<String, BTreeMap<&str, &T>>::new();
    for (key, value) in values {
        shards
            .entry(bucket(key.as_ref()))
            .or_default()
            .insert(key.as_ref(), value);
    }
    shards
}

/// The limits one snapshot publication must satisfy.
#[derive(Clone, Copy)]
struct Limits {
    /// The bytes one leaf may hold.
    leaf: usize,
    /// The bytes all leaves together may hold.
    aggregate: usize,
}

const LIMITS: Limits = Limits {
    leaf: LEAF_LIMIT,
    aggregate: LIMIT,
};

fn leaves<K: AsRef<str> + Ord, T: Serialize>(
    values: &BTreeMap<K, T>,
) -> Result<Vec<(String, Vec<u8>)>, Error> {
    leaves_within(values, LIMITS)
}

fn leaves_within<K: AsRef<str> + Ord, T: Serialize>(
    values: &BTreeMap<K, T>,
    limits: Limits,
) -> Result<Vec<(String, Vec<u8>)>, Error> {
    let shards = grouped(values);
    let mut total = 0_usize;
    let mut result = Vec::with_capacity(shards.len());
    for (prefix, values) in shards {
        let bytes = portable::encode(&values, limits.leaf)
            .map_err(|_| invalid("snapshot leaf safety limit exceeded"))?;
        total = total.saturating_add(bytes.len());
        if total > limits.aggregate {
            return Err(invalid("snapshot aggregate safety limit exceeded"));
        }
        result.push((prefix, bytes));
    }
    Ok(result)
}

/// Check the leaf and aggregate limits without producing the leaf bytes.
///
/// The counts are the ones `leaves` would have produced, so the decision is
/// the same as publishing the leaves would make.
pub(super) fn preflight<K: AsRef<str> + Ord, T: Serialize>(
    values: &BTreeMap<K, T>,
) -> Result<(), Error> {
    preflight_within(values, LIMITS)
}

fn preflight_within<K: AsRef<str> + Ord, T: Serialize>(
    values: &BTreeMap<K, T>,
    limits: Limits,
) -> Result<(), Error> {
    let shards = grouped(values);
    let mut total = 0_usize;
    for values in shards.values() {
        let bytes = portable::measure(values, limits.leaf)
            .map_err(|_| invalid("snapshot leaf safety limit exceeded"))?;
        total = total.saturating_add(bytes);
        if total > limits.aggregate {
            return Err(invalid("snapshot aggregate safety limit exceeded"));
        }
    }
    Ok(())
}

/// Reuse only leaves referenced by a verified materialization checkpoint, a
/// verified coverage anchor, or a checkpoint published successfully in this
/// writer call. Those references can appear only after each leaf completed its
/// file and ancestor-directory syncs. Merely finding an immutable leaf on disk
/// is insufficient after interruption.
pub(super) fn publish_reusing<K: AsRef<str> + Ord, T: Serialize>(
    registry: &RootRegistry,
    root: LibraryRootId,
    values: &BTreeMap<K, T>,
    durable: Option<&Snapshot>,
    hook: &mut Hook<'_>,
) -> Result<Snapshot, Error> {
    let mut snapshot = Snapshot {
        shards: BTreeMap::new(),
        entries: values.len(),
    };
    let mut unchanged = BTreeMap::new();
    let mut expected_bytes = BTreeMap::new();
    let mut changed = Vec::new();
    for (prefix, bytes) in leaves(values)? {
        let digest = blake3::hash(&bytes).to_hex().to_string();
        let path = relative(&digest)?;
        if durable.and_then(|snapshot| snapshot.shards.get(&prefix)) == Some(&digest) {
            if expected_bytes.insert(path.clone(), bytes).is_some() {
                return Err(invalid("duplicate immutable snapshot leaf"));
            }
            unchanged.insert(path, digest.clone());
        } else {
            changed.push((path, bytes));
        }
        snapshot.shards.insert(prefix, digest);
    }
    // The previous checkpoint proves these leaves were synchronized. Recheck
    // their bytes, grouping common parent directories without re-flushing them.
    if !unchanged.is_empty() {
        verified_files::read_verified(
            registry,
            root,
            &unchanged,
            &BTreeSet::new(),
            LEAF_LIMIT,
            |path, bytes| {
                if expected_bytes.get(path).map(Vec::as_slice) != Some(bytes.as_bytes()) {
                    return Err(invalid("immutable snapshot leaf collision"));
                }
                Ok(())
            },
        )?;
    }
    let mut directories = io::DirectorySyncSet::default();
    for (path, bytes) in changed {
        if let Some(existing) = portable::read(registry, root, &path, LEAF_LIMIT)? {
            if existing.as_bytes() != bytes {
                return Err(invalid("immutable snapshot leaf collision"));
            }
            io::flush_existing(registry, root, &path, "snapshot_retry", hook)?;
        } else {
            io::publish_batched(
                registry,
                root,
                &path,
                &bytes,
                true,
                "snapshot",
                hook,
                &mut directories,
            )?;
        }
    }
    // No checkpoint can reference these leaves until every publication's
    // parent and shared ancestors have been synchronized.
    directories.sync(registry, root, "snapshot", hook)?;
    Ok(snapshot)
}

pub(super) fn load<T: DeserializeOwned>(
    registry: &RootRegistry,
    root: LibraryRootId,
    snapshot: &Snapshot,
) -> Result<BTreeMap<String, T>, Error> {
    let started = std::time::Instant::now();
    if snapshot.shards.len() > 256 {
        return Err(invalid("snapshot fanout safety limit exceeded"));
    }
    let mut result = BTreeMap::new();
    let mut total = 0_usize;
    let mut paths = BTreeMap::new();
    let mut prefixes = BTreeMap::new();
    for (prefix, digest) in &snapshot.shards {
        if prefix.len() != 2 || !prefix.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid("invalid snapshot shard prefix"));
        }
        let path = relative(digest)?;
        if prefixes.insert(path.clone(), prefix).is_some() {
            return Err(invalid("snapshot leaf belongs to multiple partitions"));
        }
        paths.insert(path, digest.clone());
    }
    verified_files::read_verified(
        registry,
        root,
        &paths,
        &BTreeSet::new(),
        LEAF_LIMIT,
        |path, bytes| {
            let prefix = prefixes
                .get(path)
                .ok_or_else(|| invalid("unknown snapshot leaf"))?;
            total = total.saturating_add(bytes.len());
            if total > LIMIT {
                return Err(invalid(
                    "snapshot leaf checksum or aggregate limit mismatch",
                ));
            }
            let values: BTreeMap<String, T> = decode(bytes)?;
            if values.is_empty() || values.keys().any(|key| bucket(key) != **prefix) {
                return Err(invalid("snapshot leaf has an invalid key partition"));
            }
            for (key, value) in values {
                if result.insert(key, value).is_some() {
                    return Err(invalid("duplicate snapshot key"));
                }
            }
            Ok(())
        },
    )?;
    if result.len() != snapshot.entries {
        return Err(invalid("snapshot entry count mismatch"));
    }
    super::trace_phase("snapshot_load", started);
    Ok(result)
}

/// The two current durable roots are the complete graph for snapshot leaves.
/// Their full historical facts continue to hold all user resources and receipts.
pub(super) fn collect(
    registry: &RootRegistry,
    root: LibraryRootId,
    roots: &[(&str, &[&Snapshot])],
    hook: &mut Hook<'_>,
) -> Result<(), Error> {
    let mut protected = BTreeSet::new();
    let mut directories = io::DirectorySyncSet::default();
    for (path, snapshots) in roots {
        let path = io::flush_file(registry, root, path, "snapshot_root_gc", hook)?;
        directories.include_ancestors(
            registry,
            root,
            path.parent()
                .ok_or_else(|| invalid("snapshot root parent missing"))?,
        )?;
        for snapshot in *snapshots {
            for digest in snapshot.shards.values() {
                if protected.insert(digest.clone()) {
                    let path = io::flush_file(
                        registry,
                        root,
                        &relative(digest)?,
                        "snapshot_leaf_gc",
                        hook,
                    )?;
                    directories.include_ancestors(
                        registry,
                        root,
                        path.parent()
                            .ok_or_else(|| invalid("snapshot leaf parent missing"))?,
                    )?;
                }
            }
        }
    }
    directories.sync(registry, root, "snapshot_proof_gc", hook)?;
    let folder = portable::path(registry, root, DIRECTORY)?;
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Error::io("list snapshot leaves", error, &folder)),
    };
    // Validate every name before deleting anything; unknown evidence is retained.
    let mut obsolete = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| Error::io("read snapshot leaf", error, &folder))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| invalid("invalid snapshot leaf name"))?;
        let Some(digest) = name.strip_suffix(".json") else {
            // A real crash bypasses publish's temporary cleanup. This exact
            // owned name may contain the only prepared bytes: retain it without
            // letting it block later committed snapshot collection.
            if owned_temporary(&name) {
                continue;
            }
            return Err(invalid("unknown snapshot evidence"));
        };
        let path = portable::path(registry, root, &relative(digest)?)?;
        if !protected.contains(digest) {
            let bytes = portable::read(registry, root, &relative(digest)?, LEAF_LIMIT)?
                .ok_or_else(|| invalid("snapshot evidence disappeared"))?;
            if blake3::hash(bytes.as_bytes()).to_hex().as_str() != digest {
                return Err(invalid("corrupt unreferenced snapshot evidence"));
            }
            obsolete.push(path);
        }
    }
    for (index, path) in obsolete.iter().enumerate() {
        std::fs::remove_file(path)
            .map_err(|error| Error::io("collect obsolete snapshot leaf", error, path))?;
        hook("snapshot_gc:remove", index)?;
    }
    if !obsolete.is_empty() {
        io::sync_ancestors(registry, root, &folder, "snapshot_gc", hook)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{leaves_within, preflight_within, Limits};

    fn message(result: Result<(), crate::error::Error>) -> String {
        result.map_or_else(|error| error.to_string(), |()| String::new())
    }

    /// One value whose serialized size is far above the leaf limit.
    fn oversized_leaf() -> std::collections::BTreeMap<String, String> {
        std::collections::BTreeMap::from([("a".to_owned(), "x".repeat(64))])
    }

    /// Many values, each below the leaf limit, together above the aggregate.
    fn oversized_aggregate() -> std::collections::BTreeMap<String, String> {
        (0..64)
            .map(|index| (format!("key-{index:04}"), "y".repeat(64)))
            .collect()
    }

    #[test]
    fn the_leaf_limit_fails_the_same_way_when_publishing_and_when_measuring() {
        let values = oversized_leaf();
        let limits = Limits {
            leaf: 16,
            aggregate: 4096,
        };
        let published = message(leaves_within(&values, limits).map(|_| ()));
        let measured = message(preflight_within(&values, limits));
        assert_eq!(published, measured);
        assert!(published.contains("snapshot leaf safety limit exceeded"));
    }

    #[test]
    fn the_aggregate_limit_fails_the_same_way_when_publishing_and_when_measuring() {
        let values = oversized_aggregate();
        let limits = Limits {
            leaf: 1024,
            aggregate: 1024,
        };
        let published = message(leaves_within(&values, limits).map(|_| ()));
        let measured = message(preflight_within(&values, limits));
        assert_eq!(published, measured);
        assert!(published.contains("snapshot aggregate safety limit exceeded"));
    }

    #[test]
    fn a_snapshot_inside_both_limits_is_accepted_by_both_paths() {
        let values = oversized_aggregate();
        let limits = Limits {
            leaf: 1024,
            aggregate: 1024 * 1024,
        };
        assert!(leaves_within(&values, limits).is_ok());
        assert!(preflight_within(&values, limits).is_ok());
    }
}
