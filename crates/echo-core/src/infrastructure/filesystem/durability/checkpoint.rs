//! Coverage images bound recovery work to current state and an active suffix.
//! Operation receipts are addressed individually; resources are never deleted.
use super::{
    decode, invalid, io, manifest, portable, receipt, relative, snapshot, Hook, ANCHOR, LIMIT,
};
use crate::domain::ids::LibraryRootId;
use crate::domain::library::durability::{
    fold_replay_records, fold_replay_states, DurableResource, DurableStateChange, LibraryBatch,
    LibraryCheckpoint, LibraryReplay, RecordRemoval, StateRemoval,
};
use crate::domain::library::SnapshotOrphanCollection;
use crate::domain::library::{PortableRecordEnvelope, PortableSerialize};
use crate::error::Error;
use crate::infrastructure::filesystem::RootRegistry;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Coverage {
    version: u32,
    image: LibraryCheckpoint,
    digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    record_snapshot: Option<snapshot::Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state_snapshot: Option<snapshot::Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource_snapshot: Option<snapshot::Snapshot>,
}

/// Leaf references of the currently published coverage anchor.
struct CoverageSnapshots {
    records: snapshot::Snapshot,
    states: snapshot::Snapshot,
    resources: snapshot::Snapshot,
}

/// Read the published shard references that back `baseline`.
///
/// The anchor was already decoded and its leaves verified by `load` before the
/// replay reached this call. Matching the image identity keeps a stale or
/// concurrently replaced anchor from lending its references to a different
/// baseline; a v1 anchor has no shard references and simply publishes fully.
fn published_snapshots(
    registry: &RootRegistry,
    root: LibraryRootId,
    baseline: &LibraryCheckpoint,
) -> Result<Option<CoverageSnapshots>, Error> {
    let Some(raw) = portable::read(registry, root, ANCHOR, LIMIT)? else {
        return Ok(None);
    };
    let coverage: Coverage = decode(&raw)?;
    if coverage.version != 2
        || coverage.image.library_commit_seq != baseline.library_commit_seq
        || coverage.image.head_digest != baseline.head_digest
    {
        return Ok(None);
    }
    match (
        coverage.record_snapshot,
        coverage.state_snapshot,
        coverage.resource_snapshot,
    ) {
        (Some(records), Some(states), Some(resources)) => Ok(Some(CoverageSnapshots {
            records,
            states,
            resources,
        })),
        _ => Ok(None),
    }
}

pub(super) fn load(
    registry: &RootRegistry,
    cache: &super::ValidationCache,
    root: LibraryRootId,
) -> Result<Option<Arc<LibraryCheckpoint>>, Error> {
    let Some(raw) = portable::read(registry, root, ANCHOR, LIMIT)? else {
        return Ok(None);
    };
    let coverage: Coverage = decode(&raw)?;
    let mut image = coverage.image;
    // A replay may still hold exactly this v2 anchor. Recheck the live leaf
    // bytes, without allocating a second copy of the decoded library.
    let shared = cache.shared_image(root, &raw);
    let image = match (
        coverage.version,
        &coverage.record_snapshot,
        &coverage.state_snapshot,
        &coverage.resource_snapshot,
    ) {
        (1, None, None, None) => {
            image.compact_state_payloads();
            Arc::new(image)
        }
        (2, Some(records), Some(states), Some(resources))
            if image.records.is_empty() && image.state.is_empty() && image.resources.is_empty() =>
        {
            if let Some(shared) = shared {
                for snapshot in [records, states, resources] {
                    snapshot::verify(registry, root, snapshot)?;
                }
                shared
            } else {
                let records: BTreeMap<String, PortableRecordEnvelope> =
                    snapshot::load(registry, root, records)?;
                for (key, record) in &records {
                    if serde_json::to_string(&record.record().object_key()?).map_err(|error| {
                        Error::unavailable_with_source(
                            "snapshot record",
                            "cannot encode typed key",
                            error,
                        )
                    })? != *key
                    {
                        return Err(invalid("snapshot record key mismatch"));
                    }
                }
                let states: BTreeMap<String, DurableStateChange> = snapshot::load_with(
                    registry,
                    root,
                    states,
                    LibraryCheckpoint::state_compactor(),
                )?;
                for (key, state) in &states {
                    if state.storage_key()? != *key {
                        return Err(invalid("snapshot state key mismatch"));
                    }
                }
                let resources: BTreeMap<String, DurableResource> =
                    snapshot::load(registry, root, resources)?;
                if resources
                    .iter()
                    .any(|(key, resource)| key != &resource.relative_path)
                {
                    return Err(invalid("snapshot resource key mismatch"));
                }
                image.records = records.into_values().collect();
                image.state = states.into_values().collect();
                image.resources = resources.into_values().collect();
                Arc::new(image)
            }
        }
        _ => return Err(invalid("unsupported coverage snapshot")),
    };
    // Ownership is contextual and must never be certified by a body cache.
    if image.library_id != manifest(registry, root)?.library_id {
        return Err(invalid("coverage checkpoint identity or checksum mismatch"));
    }
    cache.validate(super::DocumentKind::Coverage, root, &raw, || {
        if image.library_commit_seq == 0
            || !crate::domain::library::durability::valid_digest(&image.head_digest)
            || image.content_hash()? != coverage.digest
        {
            return Err(invalid("coverage checkpoint identity or checksum mismatch"));
        }
        image.validate_contents()
    })?;
    cache.share_image(root, raw.as_bytes(), &image);
    Ok(Some(image))
}

pub(super) fn state_path(state: &DurableStateChange) -> String {
    crate::domain::library::durability::state_materialized_relative(state.kind, state.id)
}

pub(super) fn changed_paths(replay: &LibraryReplay, seq: u64) -> Result<BTreeSet<String>, Error> {
    let mut result = BTreeSet::new();
    if let Some(image) = replay
        .checkpoint
        .as_ref()
        .filter(|c| c.library_commit_seq > seq)
    {
        for record in &image.records {
            result.insert(portable::record_relative(record.record())?);
        }
        result.extend(image.state.iter().map(state_path));
    }
    for commit in replay.commits.iter().filter(|c| c.library_commit_seq > seq) {
        for record in &commit.batch.records {
            result.insert(portable::record_relative(record.record())?);
        }
        result.extend(commit.batch.state.iter().map(state_path));
        for removal in &commit.batch.record_removals {
            result.insert(removal.relative_path()?);
        }
        for removal in &commit.batch.state_removals {
            result.insert(removal.relative_path()?);
        }
    }
    Ok(result)
}

/// The upserts and removals one materialization step must apply.
pub(super) struct MaterializeDelta<'a> {
    pub(super) records: &'a [PortableRecordEnvelope],
    pub(super) state: &'a [DurableStateChange],
    pub(super) record_removals: &'a [RecordRemoval],
    pub(super) state_removals: &'a [StateRemoval],
}

impl<'a> MaterializeDelta<'a> {
    pub(super) fn from_batch(batch: &'a LibraryBatch) -> Self {
        Self {
            records: &batch.records,
            state: &batch.state,
            record_removals: &batch.record_removals,
            state_removals: &batch.state_removals,
        }
    }

    pub(super) const fn image(
        records: &'a [PortableRecordEnvelope],
        state: &'a [DurableStateChange],
    ) -> Self {
        Self {
            records,
            state,
            record_removals: &[],
            state_removals: &[],
        }
    }
}

pub(super) fn materialize(
    registry: &RootRegistry,
    root: LibraryRootId,
    delta: &MaterializeDelta<'_>,
    files: &mut BTreeMap<String, String>,
    hook: &mut Hook<'_>,
) -> Result<(), Error> {
    let mut directories = io::DirectorySyncSet::default();
    for (index, record) in delta.records.iter().enumerate() {
        hook("record", index)?;
        let path = portable::record_relative(record.record())?;
        let bytes = portable::encode(record, portable::MAX_RECORD_BYTES)?;
        materialize_file(
            registry,
            root,
            path,
            &bytes,
            files,
            "record",
            hook,
            &mut directories,
        )?;
    }
    for (index, state) in delta.state.iter().enumerate() {
        hook("state", index)?;
        let path = state_path(state);
        let bytes = portable::encode(state, LIMIT)?;
        materialize_file(
            registry,
            root,
            path,
            &bytes,
            files,
            "state",
            hook,
            &mut directories,
        )?;
    }
    let mut removed = 0_usize;
    for removal in delta.record_removals {
        remove_materialized(
            registry,
            root,
            &removal.relative_path()?,
            files,
            hook,
            &mut directories,
            &mut removed,
        )?;
    }
    for removal in delta.state_removals {
        remove_materialized(
            registry,
            root,
            &removal.relative_path()?,
            files,
            hook,
            &mut directories,
            &mut removed,
        )?;
    }
    // The subsequent checkpoint is the visibility boundary for the entire
    // materialization. Sync each shared ancestor once before publishing it.
    directories.sync(registry, root, "materialization", hook)
}

fn remove_materialized(
    registry: &RootRegistry,
    root: LibraryRootId,
    path: &str,
    files: &mut BTreeMap<String, String>,
    hook: &mut Hook<'_>,
    directories: &mut io::DirectorySyncSet,
    removed: &mut usize,
) -> Result<(), Error> {
    let full = portable::path(registry, root, path)?;
    match std::fs::remove_file(&full) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::io("remove materialized file", error, &full)),
    }
    if let Some(parent) = full.parent() {
        directories.include_ancestors(registry, root, parent)?;
    }
    files.remove(path);
    hook("remove", *removed)?;
    *removed += 1;
    Ok(())
}

/// Drop index entries absent from a leading coverage image and idempotently
/// unlink only those tracked paths. Unindexed legacy files are never touched.
pub(super) fn align_materialized_paths(
    registry: &RootRegistry,
    root: LibraryRootId,
    records: &[PortableRecordEnvelope],
    state: &[DurableStateChange],
    files: &mut BTreeMap<String, String>,
    hook: &mut Hook<'_>,
) -> Result<(), Error> {
    let mut image_paths = BTreeSet::new();
    for record in records {
        image_paths.insert(portable::record_relative(record.record())?);
    }
    for state in state {
        image_paths.insert(state_path(state));
    }
    let removed_paths: Vec<String> = files
        .keys()
        .filter(|path| !image_paths.contains(*path))
        .cloned()
        .collect();
    if removed_paths.is_empty() {
        return Ok(());
    }
    let mut directories = io::DirectorySyncSet::default();
    for (index, path) in removed_paths.iter().enumerate() {
        let full = portable::path(registry, root, path)?;
        match std::fs::remove_file(&full) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(Error::io("remove stale materialized file", error, &full));
            }
        }
        if let Some(parent) = full.parent() {
            directories.include_ancestors(registry, root, parent)?;
        }
        files.remove(path);
        hook("remove", index)?;
    }
    directories.sync(registry, root, "alignment", hook)
}

/// Advance the in-memory materialization index for a journal-only commit.
/// These hashes are capacity metadata until the background materializer writes
/// the actual files and publishes a checkpoint.
pub(super) fn track(
    batch: &LibraryBatch,
    files: &mut BTreeMap<String, String>,
) -> Result<(), Error> {
    for record in &batch.records {
        let bytes = portable::encode(record, portable::MAX_RECORD_BYTES)?;
        files.insert(
            portable::record_relative(record.record())?,
            blake3::hash(&bytes).to_hex().to_string(),
        );
    }
    for state in &batch.state {
        let bytes = portable::encode(state, LIMIT)?;
        files.insert(state_path(state), blake3::hash(&bytes).to_hex().to_string());
    }
    for removal in &batch.record_removals {
        files.remove(&removal.relative_path()?);
    }
    for removal in &batch.state_removals {
        files.remove(&removal.relative_path()?);
    }
    Ok(())
}

// files contains only the previous durable checkpoint plus publications that
// completed all native sync boundaries in this recovery. Equal bytes on disk
// alone do not prove durability: a failed rename/directory-sync must be redone.
#[allow(clippy::too_many_arguments)]
fn materialize_file(
    registry: &RootRegistry,
    root: LibraryRootId,
    path: String,
    bytes: &[u8],
    files: &mut BTreeMap<String, String>,
    label: &str,
    hook: &mut Hook<'_>,
    directories: &mut io::DirectorySyncSet,
) -> Result<(), Error> {
    let digest = blake3::hash(bytes).to_hex().to_string();
    if files.get(&path) == Some(&digest) {
        // Constrained reading also rechecks the path for symlinks. A durable
        // checkpoint is evidence to verify, never permission to repair tampering.
        let raw = portable::read(registry, root, &path, LIMIT)?
            .ok_or_else(|| invalid("checkpoint file missing"))?;
        if raw.as_bytes() != bytes {
            return Err(invalid("checkpoint file digest mismatch"));
        }
    } else {
        io::publish_batched(
            registry,
            root,
            &path,
            bytes,
            false,
            label,
            hook,
            directories,
        )?;
        files.insert(path, digest);
    }
    Ok(())
}

fn publish_receipts(
    registry: &RootRegistry,
    root: LibraryRootId,
    replay: &LibraryReplay,
    format: &crate::domain::library::LibraryManifest,
    hook: &mut Hook<'_>,
) -> Result<(), Error> {
    let compress = format.compressed_receipts();
    if compress {
        // A previous upgrade may have stopped just after the manifest rename.
        io::flush_existing(
            registry,
            root,
            crate::domain::library::MANIFEST_PATH,
            "receipt_fence",
            hook,
        )?;
    }
    for commit in &replay.commits {
        let path = receipt(commit.batch.operation_id);
        let bytes = portable::encode(commit, LIMIT)?;
        if let Some(raw) = super::read_receipt(registry, root, commit.batch.operation_id)? {
            if raw.as_bytes() != bytes {
                return Err(invalid("immutable operation receipt collision"));
            }
            io::flush_existing(registry, root, &path, "receipt_retry", hook)?;
        } else {
            let stored = if compress {
                super::receipt_codec::pack(&bytes)?.unwrap_or(bytes)
            } else {
                bytes
            };
            io::publish(registry, root, &path, &stored, true, "receipt", hook)?;
        }
    }
    Ok(())
}

/// Publish a coverage image for the whole active suffix.
///
/// The returned image is the baseline a full journal re-read produces once the
/// anchor is visible: the same records, state and resources in the same order.
/// The caller refreshes its replay from it instead of reading every coverage
/// shard again.
pub(super) fn compact(
    registry: &RootRegistry,
    cache: &super::ValidationCache,
    root: LibraryRootId,
    replay: &LibraryReplay,
    hook: &mut Hook<'_>,
) -> Result<Option<Arc<LibraryCheckpoint>>, Error> {
    let started = std::time::Instant::now();
    let Some((seq, head)) = replay.head() else {
        return Ok(None);
    };
    let contents = Contents::merge(replay, None)?;
    let format = manifest(registry, root)?;
    let mut merged = LibraryCheckpoint {
        library_id: format.library_id,
        library_commit_seq: seq,
        head_digest: head.to_owned(),
        records: contents
            .records
            .values()
            .map(|record| (*record).clone())
            .collect(),
        state: contents
            .states
            .values()
            .map(|state| (*state).clone())
            .collect(),
        resources: contents
            .resources
            .values()
            .map(|resource| (*resource).clone())
            .collect(),
    };
    let digest = merged.content_hash()?;
    // Reuse every leaf the previous anchor already published; only shards whose
    // bytes changed are written and synchronized again. The previous anchor's
    // leaves were verified by `load` before this replay was built, and
    // `publish_reusing` re-reads each reused leaf before the new anchor can
    // reference it.
    let previous = match replay.checkpoint.as_ref() {
        Some(baseline) => published_snapshots(registry, root, baseline)?,
        None => None,
    };
    let record_snapshot = snapshot::publish_reusing(
        registry,
        root,
        &contents.records,
        previous.as_ref().map(|snapshots| &snapshots.records),
        hook,
    )?;
    let state_snapshot = snapshot::publish_reusing(
        registry,
        root,
        &contents.states,
        previous.as_ref().map(|snapshots| &snapshots.states),
        hook,
    )?;
    let resource_snapshot = snapshot::publish_reusing(
        registry,
        root,
        &contents.resources,
        previous.as_ref().map(|snapshots| &snapshots.resources),
        hook,
    )?;
    drop(contents);
    let image = LibraryCheckpoint {
        library_id: merged.library_id,
        library_commit_seq: merged.library_commit_seq,
        head_digest: merged.head_digest.clone(),
        records: Vec::new(),
        state: Vec::new(),
        resources: Vec::new(),
    };
    publish_receipts(registry, root, replay, &format, hook)?;
    let coverage = Coverage {
        version: 2,
        digest,
        image,
        record_snapshot: Some(record_snapshot),
        state_snapshot: Some(state_snapshot),
        resource_snapshot: Some(resource_snapshot),
    };
    hook("coverage", 0)?;
    let published = portable::encode(&coverage, LIMIT)?;
    io::publish(registry, root, ANCHOR, &published, false, "coverage", hook)?;
    // The full graph (both roots and every referenced leaf) is re-flushed before
    // destructive GC. A visible root alone is not proof after an interrupted sync.
    collect_published_orphans(registry, root, hook)?;
    // Receipts and the coverage image retain every user resource declaration;
    // media, candidate/conflict originals and unfinished publications are held.
    cleanup_covered(registry, cache, root, seq, hook)?;
    merged.compact_state_payloads();
    // GC verified the publication using a temporary image. Tie the weak
    // reference to the baseline the writer actually retains, and only to
    // the bytes we published, never a subsequent read of the anchor.
    let image = Arc::new(merged);
    cache.share_image(root, &published, &image);
    super::trace_phase("coverage_compact", started);
    Ok(Some(image))
}

/// The merged view of everything a coverage image would publish.
///
/// The values are borrowed: a merge is a read of the replay, and the caller
/// decides whether it publishes the merged values or only measures them.
#[derive(Default)]
pub(super) struct Contents<'a> {
    pub(super) records: BTreeMap<String, &'a PortableRecordEnvelope>,
    pub(super) states: BTreeMap<String, &'a DurableStateChange>,
    pub(super) resources: BTreeMap<String, &'a DurableResource>,
}
impl<'a> Contents<'a> {
    pub(super) fn merge(
        replay: &'a LibraryReplay,
        extra: Option<&'a LibraryBatch>,
    ) -> Result<Self, Error> {
        let mut resources = BTreeMap::new();
        if let Some(image) = &replay.checkpoint {
            for resource in &image.resources {
                resources.insert(resource.relative_path.clone(), resource);
            }
        }
        for commit in &replay.commits {
            for resource in &commit.batch.resources {
                resources.insert(resource.relative_path.clone(), resource);
            }
        }
        if let Some(batch) = extra {
            for resource in &batch.resources {
                resources.insert(resource.relative_path.clone(), resource);
            }
        }
        Ok(Self {
            records: fold_replay_records(replay, extra)?,
            states: fold_replay_states(replay, extra)?,
            resources,
        })
    }
}

pub(super) fn preflight_capacity(
    replay: &LibraryReplay,
    materialized_files: &BTreeMap<String, String>,
    batch: &LibraryBatch,
) -> Result<(), Error> {
    // The merged view borrows the replay and the batch: a capacity check must
    // not copy the library it is checking.
    let contents = Contents::merge(replay, Some(batch))?;
    let states = snapshot::preflight_states(&contents.states)?;
    let records = snapshot::preflight(&contents.records)?;
    let resources = snapshot::preflight(&contents.resources)?;
    drop(contents);
    // The original three-map JSON tuple adds two brackets and two commas.
    if records + states + resources + 4 > LIMIT {
        return Err(invalid("coverage aggregate safety limit exceeded"));
    }
    // The materialization index is borrowed as well: only this batch's own
    // entries are new, and they are counted next to the existing ones.
    let mut files: BTreeMap<Cow<'_, str>, Cow<'_, str>> = materialized_files
        .iter()
        .map(|(path, digest)| (Cow::Borrowed(path.as_str()), Cow::Borrowed(digest.as_str())))
        .collect();
    for record in &batch.records {
        files.insert(
            Cow::Owned(portable::record_relative(record.record())?),
            Cow::Owned("0".repeat(64)),
        );
    }
    for state in &batch.state {
        files.insert(Cow::Owned(state_path(state)), Cow::Owned("0".repeat(64)));
    }
    for removal in &batch.record_removals {
        files.remove(removal.relative_path()?.as_str());
    }
    for removal in &batch.state_removals {
        files.remove(removal.relative_path()?.as_str());
    }
    snapshot::preflight(&files).map(drop)
}

/// Assemble the references of every actually present durable root.
fn published_root_snapshots(
    registry: &RootRegistry,
    root: LibraryRootId,
) -> Result<Vec<(&'static str, Vec<snapshot::Snapshot>)>, Error> {
    let mut roots = Vec::new();
    if let Some(raw) = portable::read(registry, root, ANCHOR, LIMIT)? {
        let coverage: Coverage = decode(&raw)?;
        let mut snapshots = Vec::new();
        if coverage.version == 2 {
            if let (Some(records), Some(states), Some(resources)) = (
                coverage.record_snapshot,
                coverage.state_snapshot,
                coverage.resource_snapshot,
            ) {
                snapshots = vec![records, states, resources];
            }
        }
        roots.push((ANCHOR, snapshots));
    }
    if portable::read(registry, root, super::CHECKPOINT, LIMIT)?.is_some() {
        let materialized = super::materialization_checkpoint(registry, root)?;
        roots.push((
            super::CHECKPOINT,
            materialized.files_snapshot.into_iter().collect(),
        ));
    }
    Ok(roots)
}

/// Collect unreferenced leaves using the shared two-root reference graph.
fn collect_published_orphans(
    registry: &RootRegistry,
    root: LibraryRootId,
    hook: &mut Hook<'_>,
) -> Result<snapshot::SnapshotCollectionStats, Error> {
    let roots = published_root_snapshots(registry, root)?;
    if roots.is_empty() {
        return Ok(snapshot::SnapshotCollectionStats {
            removed_files: 0,
            removed_bytes: 0,
        });
    }
    let reference_lists: Vec<(&str, Vec<&snapshot::Snapshot>)> = roots
        .iter()
        .map(|(path, snapshots)| (*path, snapshots.iter().collect()))
        .collect();
    let slices: Vec<(&str, &[&snapshot::Snapshot])> = reference_lists
        .iter()
        .map(|(path, snapshots)| (*path, snapshots.as_slice()))
        .collect();
    snapshot::collect(registry, root, &slices, hook)
}

/// Strictly audit and catch up, then collect unreferenced checkpoint chunks.
pub(super) fn collect_orphans(
    registry: &RootRegistry,
    cache: &super::ValidationCache,
    root: LibraryRootId,
    hook: &mut Hook<'_>,
) -> Result<SnapshotOrphanCollection, Error> {
    let _ = super::begin_edit(registry, cache, root, None, None, true, true, hook)?;
    let stats = collect_published_orphans(registry, root, hook)?;
    Ok(SnapshotOrphanCollection {
        deleted_count: stats.removed_files,
        space_saved: stats.removed_bytes,
    })
}

pub(super) fn cleanup_covered(
    registry: &RootRegistry,
    cache: &super::ValidationCache,
    root: LibraryRootId,
    seq: u64,
    hook: &mut Hook<'_>,
) -> Result<(), Error> {
    let directory = portable::path(registry, root, "echo/transactions")?;
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::io("list covered transactions", e, &directory)),
    };
    let mut anchor_flushed = false;
    let mut covered = Vec::new();
    let mut proof_directories = io::DirectorySyncSet::default();
    for entry in entries {
        let entry = entry.map_err(|e| Error::io("read covered transaction", e, &directory))?;
        let id = entry
            .file_name()
            .to_str()
            .and_then(|raw| raw.parse::<uuid::Uuid>().ok())
            .ok_or_else(|| invalid("invalid covered transaction directory"))?;
        let Some(original) = super::read_operation(registry, cache, root, id)? else {
            continue;
        };
        if original.library_commit_seq > seq {
            continue;
        }
        if portable::read(registry, root, &receipt(id), LIMIT)?.is_none() {
            return Err(invalid("cannot collect transaction without receipt"));
        }
        // Recovery can observe an anchor or receipt whose rename completed but
        // whose ancestor sync failed. Before destroying its redo alternative,
        // establish both durable copies anew; no in-memory success is retained.
        if !anchor_flushed {
            if load(registry, cache, root)?.is_none_or(|image| image.library_commit_seq != seq) {
                return Err(invalid(
                    "cannot collect without matching coverage checkpoint",
                ));
            }
            let path = io::flush_file(registry, root, ANCHOR, "coverage_gc", hook)?;
            proof_directories.include_ancestors(
                registry,
                root,
                path.parent()
                    .ok_or_else(|| invalid("missing coverage parent"))?,
            )?;
            anchor_flushed = true;
        }
        let path = io::flush_file(registry, root, &receipt(id), "receipt_gc", hook)?;
        proof_directories.include_ancestors(
            registry,
            root,
            path.parent()
                .ok_or_else(|| invalid("missing receipt parent"))?,
        )?;
        covered.push(id);
    }
    // Finish all proof syncs before the first destructive step. A subsequent
    // receipt failure therefore leaves the entire redo suffix untouched.
    proof_directories.sync(registry, root, "gc_proof", hook)?;
    let had_covered = !covered.is_empty();
    for id in covered {
        for name in ["prepared.json", "committed.json"] {
            let path = portable::path(registry, root, &relative(id, name))?;
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Error::io("collect covered journal", e, &path)),
            }
            hook("gc:remove", usize::from(name == "committed.json"))?;
        }
        let path = portable::path(registry, root, &format!("echo/transactions/{id}"))?;
        // Only remove the known journal files and empty directory. Unknown
        // evidence is preserved and blocks writes instead of recursive deletion.
        std::fs::remove_dir(&path)
            .map_err(|e| Error::io("collect covered transaction directory", e, &path))?;
    }
    if had_covered {
        io::sync_ancestors(registry, root, &directory, "gc", hook)?;
    }
    Ok(())
}
