//! Content-addressed snapshot leaves keep durable roots independent of history.
//! Only obsolete leaves are collected; user resources and operation receipts stay held.
use super::{decode, invalid, io, portable, verified_files, Hook, LIMIT};
use crate::domain::ids::LibraryRootId;
use crate::domain::library::durability::DurableStateChange;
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

impl Snapshot {
    /// In deterministic shard order. A missing leaf, unsafe path or weak
    /// filesystem identity disables reuse, leaving full verification intact.
    pub(super) fn stamps(
        &self,
        registry: &RootRegistry,
        root: LibraryRootId,
    ) -> Option<Vec<super::FileStamp>> {
        // Our Windows stamp has creation time, not change time. A same-size
        // edit can restore the modification time, so keep verifying bytes.
        if !cfg!(unix) {
            return None;
        }
        let directory = portable::path(registry, root, DIRECTORY).ok()?;
        self.shards
            .values()
            .map(|digest| {
                if !crate::domain::library::durability::valid_digest(digest) {
                    return None;
                }
                let path = directory.join(format!("{digest}.json"));
                let stamp = super::super::stamp::capture_path(&path).ok()?;
                stamp.is_strong().then_some(stamp)
            })
            .collect()
    }
}

fn bucket_index(key: &str) -> u8 {
    blake3::hash(key.as_bytes()).as_bytes()[0]
}
fn bucket(key: &str) -> String {
    format!("{:02x}", bucket_index(key))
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

type Leaf<'a, T> = BTreeMap<&'a str, &'a T>;

/// Group the values into the leaves they are published as.
///
/// The partition only depends on the key, so the measuring and the publishing
/// path always agree on which values share a leaf.
fn grouped<K: AsRef<str> + Ord, T>(values: &BTreeMap<K, T>) -> BTreeMap<String, Leaf<'_, T>> {
    let mut shards = BTreeMap::<String, Leaf<'_, T>>::new();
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

impl Limits {
    fn include(self, total: &mut usize, size: usize) -> Result<(), Error> {
        *total = total.saturating_add(size);
        if *total > self.aggregate {
            return Err(invalid("snapshot aggregate safety limit exceeded"));
        }
        Ok(())
    }
}

fn encode_leaf<T: Serialize>(leaf: &Leaf<'_, T>, limit: usize) -> Result<Vec<u8>, Error> {
    portable::encode(leaf, limit).map_err(|_| invalid("snapshot leaf safety limit exceeded"))
}

/// The encoded bytes are borrowed only for this visit. A publication may retain
/// the source references for a later byte comparison, without keeping the JSON.
fn visit_leaves<'a, K: AsRef<str> + Ord, T: Serialize>(
    values: &'a BTreeMap<K, T>,
    limits: Limits,
    mut visit: impl FnMut(String, Leaf<'a, T>, &[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut total = 0;
    for (prefix, leaf) in grouped(values) {
        let bytes = encode_leaf(&leaf, limits.leaf)?;
        limits.include(&mut total, bytes.len())?;
        visit(prefix, leaf, &bytes)?;
    }
    Ok(())
}

/// Check every leaf and return the byte count of the unpartitioned JSON map.
pub(super) fn preflight<K: AsRef<str> + Ord, T: Serialize>(
    values: &BTreeMap<K, T>,
) -> Result<usize, Error> {
    preflight_within(values, LIMITS)
}

fn preflight_within<K: AsRef<str> + Ord, T: Serialize>(
    values: &BTreeMap<K, T>,
    limits: Limits,
) -> Result<usize, Error> {
    measure_map(values, limits, |key, value| {
        portable::measure(&(key, value), limits.leaf)
    })
}

pub(super) fn preflight_states(
    values: &BTreeMap<String, &DurableStateChange>,
) -> Result<usize, Error> {
    // Use the actual state serializer for the header. Replace the single
    // digit 0 with the exact canonical length without expanding any body.
    measure_map(values, LIMITS, |key, state| {
        let header = DurableStateChange {
            kind: state.kind,
            id: state.id,
            key: state.key.clone(),
            payload: serde_json::Value::from(0).into(),
        };
        Ok(portable::measure(&(key, header), LEAF_LIMIT)? - 1 + state.payload.canonical_len())
    })
}

fn measure_map<K: AsRef<str>, T>(
    values: &BTreeMap<K, T>,
    limits: Limits,
    measure_pair: impl Fn(&str, &T) -> Result<usize, Error>,
) -> Result<usize, Error> {
    // In compact JSON [key,value] and {key:value} have identical byte
    // counts. Joining two objects replaces the adjacent braces with a comma.
    let mut leaves = [0_usize; 256];
    let mut unpartitioned = 0;
    for (key, value) in values {
        let key = key.as_ref();
        let pair =
            measure_pair(key, value).map_err(|_| invalid("snapshot leaf safety limit exceeded"))?;
        let leaf = &mut leaves[usize::from(bucket_index(key))];
        *leaf += pair - usize::from(*leaf != 0);
        if *leaf > limits.leaf {
            return Err(invalid("snapshot leaf safety limit exceeded"));
        }
        unpartitioned += pair - usize::from(unpartitioned != 0);
    }
    let mut total = 0;
    for bytes in leaves {
        limits.include(&mut total, bytes)?;
    }
    Ok(unpartitioned.max(2)) // An empty map is "{}".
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
    let mut expected = BTreeMap::new();
    let mut changed = Vec::new();
    // Finish capacity checks and classify every leaf before any disk writes.
    visit_leaves(values, LIMITS, |prefix, leaf, bytes| {
        let hash = blake3::hash(bytes);
        let digest = hash.to_hex().to_string();
        let path = relative(&digest)?;
        if durable.and_then(|snapshot| snapshot.shards.get(&prefix)) == Some(&digest) {
            if expected.insert(path.clone(), (leaf, bytes.len())).is_some() {
                return Err(invalid("duplicate immutable snapshot leaf"));
            }
            unchanged.insert(path, digest.clone());
        } else {
            changed.push((path, leaf, hash, bytes.len()));
        }
        snapshot.shards.insert(prefix, digest);
        Ok(())
    })?;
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
                let (leaf, size) = expected
                    .remove(path)
                    .ok_or_else(|| invalid("unknown snapshot leaf"))?;
                if size != bytes.len() || encode_leaf(&leaf, size)? != bytes.as_bytes() {
                    return Err(invalid("immutable snapshot leaf collision"));
                }
                Ok(())
            },
        )?;
    }
    let mut directories = io::DirectorySyncSet::default();
    for (path, leaf, hash, size) in changed {
        // A non-repeatable serializer must never publish under a stale digest
        // or exceed the size charged against the aggregate in the first pass.
        let bytes = encode_leaf(&leaf, size)?;
        if bytes.len() != size || blake3::hash(&bytes) != hash {
            return Err(invalid("snapshot leaf changed during serialization"));
        }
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
    load_with(registry, root, snapshot, |_| {})
}

/// Transform one verified partition before retaining it in the result.
/// The caller can release large decoding buffers before the next leaf.
pub(super) fn load_with<T: DeserializeOwned>(
    registry: &RootRegistry,
    root: LibraryRootId,
    snapshot: &Snapshot,
    mut prepare: impl FnMut(std::collections::btree_map::ValuesMut<'_, String, T>),
) -> Result<BTreeMap<String, T>, Error> {
    let started = std::time::Instant::now();
    let mut result = BTreeMap::new();
    visit_verified(registry, root, snapshot, |prefix, bytes| {
        let mut values: BTreeMap<String, T> = decode(bytes)?;
        if values.is_empty() || values.keys().any(|key| bucket(key) != prefix) {
            return Err(invalid("snapshot leaf has an invalid key partition"));
        }
        prepare(values.values_mut());
        for (key, value) in values {
            if result.insert(key, value).is_some() {
                return Err(invalid("duplicate snapshot key"));
            }
        }
        Ok(())
    })?;
    if result.len() != snapshot.entries {
        return Err(invalid("snapshot entry count mismatch"));
    }
    super::trace_phase("snapshot_load", started);
    Ok(result)
}

/// A previously decoded image only proves the contents of its exact leaf
/// digests. Audit the files again at strict boundaries, one leaf at a time.
pub(super) fn verify(
    registry: &RootRegistry,
    root: LibraryRootId,
    snapshot: &Snapshot,
) -> Result<(), Error> {
    visit_verified(registry, root, snapshot, |_, _| Ok(()))
}

fn visit_verified(
    registry: &RootRegistry,
    root: LibraryRootId,
    snapshot: &Snapshot,
    mut visit: impl FnMut(&str, &str) -> Result<(), Error>,
) -> Result<(), Error> {
    if snapshot.shards.len() > 256 {
        return Err(invalid("snapshot fanout safety limit exceeded"));
    }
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
            visit(prefix, bytes)
        },
    )
}

/// Exact statistics for one orphan leaf collection pass.
pub(super) struct SnapshotCollectionStats {
    pub removed_files: usize,
    pub removed_bytes: u64,
}

/// The two current durable roots are the complete graph for snapshot leaves.
/// Their full historical facts continue to hold all user resources and receipts.
pub(super) fn collect(
    registry: &RootRegistry,
    root: LibraryRootId,
    roots: &[(&str, &[&Snapshot])],
    hook: &mut Hook<'_>,
) -> Result<SnapshotCollectionStats, Error> {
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
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SnapshotCollectionStats {
                removed_files: 0,
                removed_bytes: 0,
            });
        }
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
            let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
            obsolete.push((path, size));
        }
    }
    let mut removed_bytes = 0_u64;
    for (index, (path, size)) in obsolete.iter().enumerate() {
        std::fs::remove_file(path)
            .map_err(|error| Error::io("collect obsolete snapshot leaf", error, path))?;
        removed_bytes = removed_bytes.saturating_add(*size);
        hook("snapshot_gc:remove", index)?;
    }
    if !obsolete.is_empty() {
        io::sync_ancestors(registry, root, &folder, "snapshot_gc", hook)?;
    }
    Ok(SnapshotCollectionStats {
        removed_files: obsolete.len(),
        removed_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn check_encoded(values: &BTreeMap<String, String>, limits: Limits) -> Result<(), Error> {
        visit_leaves(values, limits, |_, _, _| Ok(()))
    }

    fn message<T>(result: Result<T, Error>) -> String {
        result.map_or_else(|error| error.to_string(), |_| String::new())
    }

    /// One value whose serialized size is far above the leaf limit.
    fn oversized_leaf() -> BTreeMap<String, String> {
        BTreeMap::from([("a".to_owned(), "x".repeat(64))])
    }

    /// Many values, each below the leaf limit, together above the aggregate.
    fn oversized_aggregate() -> BTreeMap<String, String> {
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
        let published = message(check_encoded(&values, limits));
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
        let published = message(check_encoded(&values, limits));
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
        assert!(check_encoded(&values, limits).is_ok());
        assert!(preflight_within(&values, limits).is_ok());
    }

    #[test]
    fn measured_sizes_match_json_for_empty_and_colliding_buckets() {
        let mut values = BTreeMap::new();
        assert_eq!(preflight(&values).unwrap(), 2);
        for index in 0..512 {
            values.insert(format!("key-{index}\n"), "引号\"和斜线\\");
        }
        let leaves = grouped(&values);
        let sizes: Vec<_> = leaves
            .values()
            .map(|leaf| portable::encode(leaf, LIMIT).unwrap().len())
            .collect();
        let mut limits = Limits {
            leaf: *sizes.iter().max().unwrap(),
            aggregate: sizes.iter().sum(),
        };
        let bytes = portable::encode(&values, LIMIT).unwrap().len();
        assert_eq!(preflight_within(&values, limits).unwrap(), bytes);
        limits.aggregate -= 1;
        assert!(preflight_within(&values, limits).is_err());
        limits.aggregate += 1;
        limits.leaf -= 1;
        assert!(preflight_within(&values, limits).is_err());
    }

    struct Counted<'a>(&'a Cell<usize>);

    impl Serialize for Counted<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let count = self.0.get();
            self.0.set(count + 1);
            serializer.serialize_u64(count as u64)
        }
    }

    #[test]
    fn visiting_the_first_leaf_does_not_encode_later_partitions() {
        let calls = Cell::new(0);
        let values: BTreeMap<_, _> = (0..64)
            .map(|index| (format!("key-{index}"), Counted(&calls)))
            .collect();
        let error = visit_leaves(&values, LIMITS, |_, leaf, _| {
            assert_eq!(calls.get(), leaf.len());
            assert!(leaf.len() < values.len());
            Err(invalid("stop after first partition"))
        })
        .unwrap_err();
        assert!(error.to_string().contains("stop after first partition"));
    }

    #[test]
    fn changed_serialization_is_rejected_before_writing_or_reusing_a_leaf() {
        let directory = tempfile::tempdir().unwrap();
        let registry = RootRegistry::new();
        let root = LibraryRootId::new();
        registry.register(root, directory.path());
        let original = BTreeMap::from([("key", 0_u64)]);
        let durable =
            publish_reusing(&registry, root, &original, None, &mut |_, _| Ok(())).unwrap();

        // The first encoding matches the durable bytes. The second has the
        // same size but different content, even though the disk file is valid.
        for (proof, reason) in [
            (None, "snapshot leaf changed during serialization"),
            (Some(&durable), "immutable snapshot leaf collision"),
        ] {
            let calls = Cell::new(0);
            let values = BTreeMap::from([("key", Counted(&calls))]);
            let error = publish_reusing(&registry, root, &values, proof, &mut |_, _| {
                panic!("unstable bytes must not reach publication")
            })
            .unwrap_err();
            assert!(error.to_string().contains(reason));
        }
        assert_eq!(load::<u64>(&registry, root, &durable).unwrap()["key"], 0);
    }
}
