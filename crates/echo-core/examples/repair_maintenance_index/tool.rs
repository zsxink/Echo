//! Offline one-time repair for the materialized library index.
#[rustfmt::skip]
mod inner {
use echo_core::application::ports::{LibraryDurabilityPort, ProjectionReplayMode};
use echo_core::domain::ids::LibraryRootId;
use echo_core::domain::library::durability::{
    fold_replay_records, fold_replay_states, LibraryReplay, StateKind,
};
use echo_core::domain::library::{LibraryManifest, PortableRecord};
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;
const CHECKPOINT_PATH: &str = "echo/state/materialized-checkpoint.json";
const COVERAGE_PATH: &str = "echo/state/coverage-checkpoint.json";
const CHUNKS_DIR: &str = "echo/state/checkpoint-chunks";
const MANIFEST_PATH: &str = "echo/manifest.json";
const LOCK_PATH: &str = "echo/write.lock";
/// Exit code for refusing an unconfirmed real music library.
pub const EXIT_REAL_LIBRARY_REFUSED: i32 = 3;
/// Structured tool error with a CLI exit code.
#[rustfmt::skip]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError { pub code: i32, pub message: String }
#[rustfmt::skip]
impl ToolError {
    fn new(code: i32, message: impl Into<String>) -> Self { Self { code, message: message.into() } }
    fn usage(message: impl Into<String>) -> Self { Self::new(2, message) }
    fn failure(message: impl Into<String>) -> Self { Self::new(1, message) }
}
impl From<std::io::Error> for ToolError {
    fn from(error: std::io::Error) -> Self { Self::failure(error.to_string()) }
}
impl From<serde_json::Error> for ToolError {
    fn from(error: serde_json::Error) -> Self { Self::failure(error.to_string()) }
}
impl From<echo_core::error::Error> for ToolError {
    fn from(error: echo_core::error::Error) -> Self { Self::failure(error.to_string()) }
}
fn fail<T>(message: impl Into<String>) -> Result<T, ToolError> { Err(ToolError::failure(message)) }
fn need<T>(value: Option<T>, message: &str) -> Result<T, ToolError> {
    value.ok_or_else(|| ToolError::failure(message))
}
/// Injected failure point for rollback tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairFaultPoint {
    WriteFile,
    Recover,
}
/// CLI/API options for one repair or rollback invocation.
#[rustfmt::skip]
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default)]
pub struct RepairOptions {
    pub root: Option<PathBuf>, pub apply: bool, pub dry_run: bool,
    pub allow_real_library: bool, pub backup_dir: Option<PathBuf>,
    pub rollback: Option<PathBuf>, pub help: bool,
    pub fault_inject: Option<RepairFaultPoint>, pub home_dir_override: Option<PathBuf>,
}
/// Summary returned by a dry-run, apply or rollback execution.
#[rustfmt::skip]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepairSummary {
    pub restored_files: usize, pub reindex_existing_count: usize,
    pub dropped_index_entries: usize, pub unchanged_count: usize,
    pub backup_dir: Option<PathBuf>, pub head: Option<(u64, String)>,
}
/// Mirrors `durability::Checkpoint` exactly for byte-identical round trips.
#[rustfmt::skip]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MirrorCheckpoint {
    pub version: u32, pub seq: u64, pub head: Option<String>,
    pub files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_snapshot: Option<MirrorSnapshot>,
}
/// Mirrors `snapshot::Snapshot` exactly.
#[rustfmt::skip]
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MirrorSnapshot { pub shards: BTreeMap<String, String>, pub entries: usize }
/// One replay file that differs from the current disk bytes.
#[rustfmt::skip]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WriteFromReplay { pub path: String, pub bytes: Vec<u8>, pub after_digest: String }
/// Deterministic repair plan shared by dry-run and apply.
#[rustfmt::skip]
#[derive(Clone, Debug, Default)]
pub struct RepairPlan {
    pub write_from_replay: Vec<WriteFromReplay>, pub reindex_existing_count: usize,
    pub drop_dangling_index: Vec<String>, pub unchanged_count: usize,
    pub desired_index: BTreeMap<String, String>, pub desired_checkpoint_bytes: Vec<u8>,
    pub checkpoint_rewrite: bool, pub leaves: BTreeMap<String, Vec<u8>>,
    pub head: Option<(u64, String)>, pub coverage_before: Option<Vec<u8>>,
}
#[rustfmt::skip]
#[derive(Clone, Debug, Serialize, Deserialize)]
struct BackupEntry {
    rel_path: String, existed_before: bool, backup_file: Option<String>,
    before_digest: Option<String>, after_digest: String,
}
#[rustfmt::skip]
#[derive(Clone, Debug, Serialize, Deserialize)]
struct BackupManifest {
    version: u32, library_root_canonical: String, created_unix_ms: u64,
    head_before: Option<(u64, String)>, checkpoint_before_digest: String,
    files_before: BTreeMap<String, String>, chunks: BTreeMap<String, String>,
    ops: Vec<BackupEntry>,
}
#[rustfmt::skip]
struct FileLock { file: fs::File }
impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}
fn bucket(key: &str) -> String { format!("{:02x}", blake3::hash(key.as_bytes()).as_bytes()[0]) }
fn digest_hex(bytes: &[u8]) -> String { blake3::hash(bytes).to_hex().to_string() }
fn record_relative(record: &PortableRecord) -> String {
    let deleted = match record {
        PortableRecord::Tombstone(value) => Some(value.deleted_kind.dir_name()),
        _ => None,
    };
    let id = record.object_uuid().to_string();
    let typed = deleted.map_or_else(String::new, |kind| format!("{kind}/"));
    format!(
        "echo/records/{}/{typed}{}/{id}.json",
        record.kind().dir_name(),
        &id[..2]
    )
}
fn state_relative(kind: StateKind, id: Uuid) -> String {
    format!("echo/state/{}/{id}.json", kind.directory())
}
fn chunk_relative(digest: &str) -> String { format!("{CHUNKS_DIR}/{digest}.json") }
fn read_optional_regular(root: &Path, relative: &str) -> Result<Option<Vec<u8>>, ToolError> {
    let full = root.join(relative);
    match fs::symlink_metadata(&full) {
        Ok(metadata) if metadata.file_type().is_symlink() => fail(format!("refusing symlink at {relative}")),
        Ok(metadata) if !metadata.is_file() => fail(format!("not a regular file: {relative}")),
        Ok(_) => Ok(Some(fs::read(&full)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => fail(format!("inspect {relative}: {error}")),
    }
}
fn sync_parent(full: &Path) {
    if let Some(parent) = full.parent() {
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
    }
}
fn atomic_write_at(base: &Path, relative: &str, bytes: &[u8]) -> Result<(), ToolError> {
    let full = base.join(relative);
    if let Some(parent) = full.parent() { fs::create_dir_all(parent)?; }
    let file_name = need(full.file_name().and_then(|name| name.to_str()), "invalid target name")?;
    let temporary = full.with_file_name(format!(".{file_name}.repair-{}.tmp", Uuid::new_v4()));
    let result = (|| -> Result<(), ToolError> {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&temporary)?;
        file.write_all(bytes)?; file.sync_all()?; drop(file);
        fs::rename(&temporary, &full)?; sync_parent(&full);
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(&temporary); }
    result
}
fn create_chunk_if_absent(root: &Path, digest: &str, bytes: &[u8]) -> Result<bool, ToolError> {
    let full = root.join(chunk_relative(digest));
    if let Some(parent) = full.parent() { fs::create_dir_all(parent)?; }
    match OpenOptions::new().write(true).create_new(true).open(&full) {
        Ok(mut file) => {
            file.write_all(bytes)?; file.sync_all()?; sync_parent(&full);
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::read(&full)? != bytes { return fail("immutable chunk collision"); }
            Ok(false)
        }
        Err(error) => fail(format!("create chunk: {error}")),
    }
}
/// Parse a materialized checkpoint and inflate its snapshot leaves.
pub fn load_mirror_checkpoint(
    root: &Path,
    raw: &[u8],
) -> Result<(MirrorCheckpoint, BTreeMap<String, String>), ToolError> {
    let checkpoint: MirrorCheckpoint = serde_json::from_slice(raw)?;
    let files = match (checkpoint.version, &checkpoint.files_snapshot) {
        (1, None) => checkpoint.files.clone(),
        (2, Some(snapshot)) if checkpoint.files.is_empty() => expand_snapshot(root, snapshot)?,
        _ => return fail("unsupported materialized checkpoint format"),
    };
    Ok((checkpoint, files))
}
fn expand_snapshot(root: &Path, snapshot: &MirrorSnapshot) -> Result<BTreeMap<String, String>, ToolError> {
    let mut files = BTreeMap::new();
    for (prefix, digest) in &snapshot.shards {
        if prefix.len() != 2 || !prefix.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return fail("invalid snapshot shard prefix");
        }
        let bytes = need(read_optional_regular(root, &chunk_relative(digest))?, "referenced snapshot leaf is missing")?;
        if digest_hex(&bytes) != *digest { return fail("referenced snapshot leaf digest mismatch"); }
        let leaf: BTreeMap<String, String> = serde_json::from_slice(&bytes)?;
        for (key, value) in leaf {
            if bucket(&key) != *prefix { return fail("snapshot leaf key does not match its bucket"); }
            if files.insert(key, value).is_some() { return fail("duplicate snapshot index key"); }
        }
    }
    if files.len() != snapshot.entries { return fail("snapshot entry count mismatch"); }
    Ok(files)
}
/// Public path helper used by tests to cross-check materialization paths.
#[must_use]
pub fn record_materialized_path(record: &PortableRecord) -> String { record_relative(record) }
/// Public path helper used by tests to cross-check state paths.
#[must_use]
pub fn state_materialized_path(kind: StateKind, id: Uuid) -> String { state_relative(kind, id) }
fn build_leaves(index: &BTreeMap<String, String>) -> Result<(MirrorSnapshot, BTreeMap<String, Vec<u8>>), ToolError> {
    let mut buckets: BTreeMap<String, BTreeMap<&str, &str>> = BTreeMap::new();
    for (key, value) in index {
        buckets.entry(bucket(key)).or_default().insert(key.as_str(), value.as_str());
    }
    let mut shards = BTreeMap::new();
    let mut leaves = BTreeMap::new();
    for (prefix, leaf) in buckets {
        let bytes = serde_json::to_vec(&leaf)?;
        let digest = digest_hex(&bytes);
        shards.insert(prefix, digest.clone());
        leaves.insert(digest, bytes);
    }
    Ok((MirrorSnapshot { shards, entries: index.len() }, leaves))
}
/// Compute the deterministic repair plan from the authoritative replay.
pub fn plan_repair(
    root: &Path,
    replay: &LibraryReplay,
    old_files: &BTreeMap<String, String>,
    current_checkpoint_bytes: &[u8],
) -> Result<RepairPlan, ToolError> {
    let mut plan = RepairPlan {
        head: replay.head().map(|(seq, digest)| (seq, digest.to_owned())),
        coverage_before: read_optional_regular(root, COVERAGE_PATH)?,
        ..RepairPlan::default()
    };
    let mut replay_files = Vec::new();
    for envelope in fold_replay_records(replay, None)?.values() {
        replay_files.push((
            record_materialized_path(envelope.record()),
            serde_json::to_vec(*envelope)?,
        ));
    }
    for state in fold_replay_states(replay, None)?.values() {
        replay_files.push((
            state_materialized_path(state.kind, state.id),
            serde_json::to_vec(*state)?,
        ));
    }
    for (path, bytes) in replay_files {
        let digest = digest_hex(&bytes);
        match read_optional_regular(root, &path)? {
            Some(existing) if existing == bytes => plan.unchanged_count += 1,
            _ => plan.write_from_replay.push(WriteFromReplay {
                path: path.clone(),
                bytes,
                after_digest: digest.clone(),
            }),
        }
        plan.desired_index.insert(path, digest);
    }
    for (path, old_digest) in old_files {
        if plan.desired_index.contains_key(path) {
            continue;
        }
        match read_optional_regular(root, path)? {
            Some(existing) => {
                let actual = digest_hex(&existing);
                if actual == old_digest.as_str() {
                    plan.unchanged_count += 1;
                } else {
                    plan.reindex_existing_count += 1;
                }
                plan.desired_index.insert(path.clone(), actual);
            }
            None => plan.drop_dangling_index.push(path.clone()),
        }
    }
    plan.write_from_replay.sort_by(|a, b| a.path.cmp(&b.path));
    plan.drop_dangling_index.sort();
    let (snapshot, leaves) = build_leaves(&plan.desired_index)?;
    let checkpoint = MirrorCheckpoint {
        version: 2,
        seq: plan.head.as_ref().map_or(0, |(seq, _)| *seq),
        head: plan.head.as_ref().map(|(_, digest)| digest.clone()),
        files: BTreeMap::new(),
        files_snapshot: Some(snapshot),
    };
    plan.desired_checkpoint_bytes = serde_json::to_vec(&checkpoint)?;
    plan.checkpoint_rewrite = plan.desired_checkpoint_bytes != current_checkpoint_bytes;
    plan.leaves = leaves;
    Ok(plan)
}
fn open_root_control(root: &Path) -> (LibraryRootId, RootControlPlane) {
    let root_id = LibraryRootId::new();
    let registry = RootRegistry::new();
    registry.register(root_id, root);
    (root_id, RootControlPlane::new(registry))
}
fn is_default_real_library(root: &Path, home_override: Option<&Path>) -> bool {
    let Some(home) = home_override
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
    else {
        return false;
    };
    let default = home.join("Music").join("音乐库");
    let default = fs::canonicalize(&default).unwrap_or(default);
    root == default
}
fn acquire_lock(root: &Path, create: bool, wait: bool) -> Result<Option<FileLock>, ToolError> {
    let lock_path = root.join(LOCK_PATH);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let file = match OpenOptions::new().read(true).write(true).create(create).truncate(false).open(&lock_path) {
            Ok(file) => file,
            Err(error) if !create && error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return fail(format!("open write lock: {error}")),
        };
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => return Ok(Some(FileLock { file })),
            Err(error) => {
                drop(file);
                if wait && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                return fail(format!("library is in use: {error}"));
            }
        }
    }
}
fn canonicalize_target(root: &Path) -> Result<PathBuf, ToolError> {
    let root = fs::canonicalize(root)?;
    if !root.is_dir() { return fail("--root must be an existing directory"); }
    for relative in [MANIFEST_PATH, CHECKPOINT_PATH] {
        let metadata = fs::symlink_metadata(root.join(relative))
            .map_err(|error| ToolError::failure(format!("missing {relative}: {error}")))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return fail(format!("{relative} must be a regular file"));
        }
    }
    Ok(root)
}
fn read_manifest_library(root: &Path) -> Result<LibraryManifest, ToolError> {
    Ok(serde_json::from_slice(&fs::read(root.join(MANIFEST_PATH))?)?)
}
fn load_current_plan(root: &Path) -> Result<RepairPlan, ToolError> {
    let current_checkpoint = fs::read(root.join(CHECKPOINT_PATH))?;
    let (_checkpoint, old_files) = load_mirror_checkpoint(root, &current_checkpoint)?;
    let (root_id, plane) = open_root_control(root);
    let replay =
        LibraryDurabilityPort::replay_projection(&plane, root_id, ProjectionReplayMode::ReadOnly)?;
    plan_repair(root, &replay, &old_files, &current_checkpoint)
}
/// Run either a repair or a rollback according to the supplied options.
#[allow(clippy::needless_pass_by_value)]
pub fn execute(options: RepairOptions) -> Result<RepairSummary, ToolError> {
    if options.rollback.is_some() { execute_rollback(&options) } else { execute_repair(&options) }
}
fn execute_repair(options: &RepairOptions) -> Result<RepairSummary, ToolError> {
    if options.apply && options.dry_run {
        return Err(ToolError::usage(
            "--apply and --dry-run are mutually exclusive",
        ));
    }
    let root = need(options.root.as_deref(), "--root <LIBRARY_DIR> is required")?;
    let root = canonicalize_target(root)?;
    let _manifest = read_manifest_library(&root)?;
    if options.apply
        && !options.allow_real_library
        && is_default_real_library(&root, options.home_dir_override.as_deref())
    {
        return Err(ToolError::new(
            EXIT_REAL_LIBRARY_REFUSED,
            "refusing to modify the default real music library without --allow-real-library",
        ));
    }
    if !options.apply {
        let _probe = acquire_lock(&root, false, false)?;
        let plan = load_current_plan(&root)?;
        println!(
            "dry-run: write_from_replay={} reindex_existing={} drop_dangling_index={} unchanged={} checkpoint_rewrite={}",
            plan.write_from_replay.len(),
            plan.reindex_existing_count,
            plan.drop_dangling_index.len(),
            plan.unchanged_count,
            plan.checkpoint_rewrite
        );
        return Ok(summary(&plan, None));
    }
    let lock = acquire_lock(&root, true, false)?;
    let applied = apply_under_lock(&root, options);
    drop(lock);
    let (plan, backup_dir) = applied?;
    match finish_after_unlock(&root, &plan, backup_dir.as_deref(), options.fault_inject) {
        Ok(()) => Ok(summary(&plan, backup_dir)),
        Err(error) => {
            let rollback = backup_dir
                .as_deref()
                .map_or(Ok(()), |backup| auto_rollback(&root, backup));
            let suffix = match rollback {
                Ok(()) => "rolled back".to_owned(),
                Err(rollback_error) => format!("rollback failed: {}", rollback_error.message),
            };
            let backup = backup_dir
                .map(|path| format!(" (backup: {})", path.display()))
                .unwrap_or_default();
            fail(format!("{}{backup}; {suffix}", error.message))
        }
    }
}
fn summary(plan: &RepairPlan, backup_dir: Option<PathBuf>) -> RepairSummary {
    RepairSummary {
        restored_files: plan.write_from_replay.len(), reindex_existing_count: plan.reindex_existing_count,
        dropped_index_entries: plan.drop_dangling_index.len(), unchanged_count: plan.unchanged_count,
        backup_dir, head: plan.head.clone(),
    }
}
fn apply_under_lock(
    root: &Path,
    options: &RepairOptions,
) -> Result<(RepairPlan, Option<PathBuf>), ToolError> {
    let plan = load_current_plan(root)?;
    if plan.write_from_replay.len()
        + plan.reindex_existing_count
        + plan.drop_dangling_index.len()
        + usize::from(plan.checkpoint_rewrite)
        == 0
    {
        println!("no changes required");
        return Ok((plan, None));
    }
    let backup_dir = create_backup(root, &plan, options.backup_dir.as_deref())?;
    if let Err(error) = write_repair(root, &plan, &backup_dir, options.fault_inject) {
        let suffix = match rollback_from_backup(&backup_dir, root) {
            Ok(_) => "rolled back".to_owned(),
            Err(rollback_error) => format!("rollback failed: {}", rollback_error.message),
        };
        return fail(format!(
            "{} (backup: {}); {suffix}",
            error.message,
            backup_dir.display()
        ));
    }
    Ok((plan, Some(backup_dir)))
}
fn write_repair(
    root: &Path,
    plan: &RepairPlan,
    backup_dir: &Path,
    fault: Option<RepairFaultPoint>,
) -> Result<(), ToolError> {
    let mut steps: Vec<String> = Vec::new();
    let mut triggered = false;
    let mut record_step = |steps: &mut Vec<String>, step: String| -> Result<(), ToolError> {
        steps.push(step);
        let bytes = serde_json::to_vec(&serde_json::json!({"applied_steps": steps}))?;
        atomic_write_at(backup_dir, "journal.json", &bytes)?;
        if fault == Some(RepairFaultPoint::WriteFile) && !triggered {
            triggered = true;
            return fail("injected write fault");
        }
        Ok(())
    };
    for op in &plan.write_from_replay {
        atomic_write_at(root, &op.path, &op.bytes)?;
        record_step(&mut steps, format!("write:{}", op.path))?;
    }
    for (digest, bytes) in &plan.leaves {
        let created = create_chunk_if_absent(root, digest, bytes)?;
        record_step(&mut steps, format!("chunk:{digest}:{created}"))?;
    }
    if plan.checkpoint_rewrite {
        atomic_write_at(root, CHECKPOINT_PATH, &plan.desired_checkpoint_bytes)?;
        record_step(&mut steps, "checkpoint".to_owned())?;
    }
    Ok(())
}
fn finish_after_unlock(
    root: &Path,
    plan: &RepairPlan,
    backup_dir: Option<&Path>,
    fault: Option<RepairFaultPoint>,
) -> Result<(), ToolError> {
    if backup_dir.is_none() {
        return Ok(());
    }
    if fault == Some(RepairFaultPoint::Recover) {
        return fail("injected recover verification fault");
    }
    let (root_id, plane) = open_root_control(root);
    let after = LibraryDurabilityPort::recover(&plane, root_id)?;
    let after_head = after.head().map(|(seq, digest)| (seq, digest.to_owned()));
    if after_head != plan.head {
        return fail("recover changed the replay head");
    }
    if plan.coverage_before != read_optional_regular(root, COVERAGE_PATH)? {
        return fail("coverage checkpoint changed during repair");
    }
    let checkpoint_bytes = fs::read(root.join(CHECKPOINT_PATH))?;
    let (_checkpoint, read_back) = load_mirror_checkpoint(root, &checkpoint_bytes)?;
    if read_back != plan.desired_index {
        return fail("read-back materialized index differs from the plan");
    }
    Ok(())
}
fn backup_path_ok(root: &Path, requested: Option<&Path>) -> Result<PathBuf, ToolError> {
    if let Some(path) = requested {
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()?.join(path)
        };
        let canonical_parent = path.parent().map_or_else(
            || path.clone(),
            |parent| fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf()),
        );
        let candidate = canonical_parent.join(need(path.file_name(), "invalid backup directory")?);
        if candidate.starts_with(root) {
            return fail("--backup-dir must be outside the library root");
        }
        return Ok(candidate);
    }
    let parent = need(root.parent(), "library root has no parent")?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    Ok(parent.join(format!(
        "echo-maintenance-repair-backup-{stamp}-{}",
        &Uuid::new_v4().to_string()[..8]
    )))
}
fn create_backup(
    root: &Path,
    plan: &RepairPlan,
    requested: Option<&Path>,
) -> Result<PathBuf, ToolError> {
    let backup = backup_path_ok(root, requested)?;
    fs::create_dir(&backup)?;
    for relative in ["control", "chunks", "files"] {
        fs::create_dir(backup.join(relative))?;
    }
    let checkpoint = fs::read(root.join(CHECKPOINT_PATH))?;
    atomic_write_at(&backup, "control/materialized-checkpoint.json", &checkpoint)?;
    let checkpoint_digest = digest_hex(&checkpoint);
    let mut chunks = BTreeMap::new();
    let current: MirrorCheckpoint = serde_json::from_slice(&checkpoint)?;
    if let Some(snapshot) = &current.files_snapshot {
        for digest in snapshot.shards.values() {
            let bytes = need(
                read_optional_regular(root, &chunk_relative(digest))?,
                "old referenced chunk is missing",
            )?;
            if digest_hex(&bytes) != *digest {
                return fail("old referenced chunk digest mismatch");
            }
            atomic_write_at(&backup, &format!("chunks/{digest}.json"), &bytes)?;
            chunks.insert(digest.clone(), digest.clone());
        }
    }
    let mut ops = Vec::new();
    let mut files_before = BTreeMap::new();
    let mut backup_index = 0_usize;
    for op in &plan.write_from_replay {
        let (existed_before, backup_file, before_digest) =
            if let Some(bytes) = read_optional_regular(root, &op.path)? {
                let digest = digest_hex(&bytes);
                let file_name = format!("files/{backup_index}.bin");
                backup_index += 1;
                atomic_write_at(&backup, &file_name, &bytes)?;
                files_before.insert(op.path.clone(), digest.clone());
                (true, Some(file_name), Some(digest))
            } else {
                files_before.insert(op.path.clone(), "missing".to_owned());
                (false, None, None)
            };
        ops.push(BackupEntry {
            rel_path: op.path.clone(),
            existed_before,
            backup_file,
            before_digest,
            after_digest: op.after_digest.clone(),
        });
    }
    for digest in plan.leaves.keys() {
        let relative = chunk_relative(digest);
        if read_optional_regular(root, &relative)?.is_none() {
            ops.push(BackupEntry {
                rel_path: relative,
                existed_before: false,
                backup_file: None,
                before_digest: None,
                after_digest: digest.clone(),
            });
        }
    }
    let manifest = BackupManifest {
        version: 1,
        library_root_canonical: root.to_string_lossy().into_owned(),
        created_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| {
                u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
            }),
        head_before: plan.head.clone(),
        checkpoint_before_digest: checkpoint_digest,
        files_before,
        chunks,
        ops,
    };
    atomic_write_at(&backup, "manifest.json", &serde_json::to_vec(&manifest)?)?;
    verify_backup_artifacts(&backup, &manifest)?;
    atomic_write_at(&backup, "ready", b"ready\n")?;
    Ok(backup)
}
fn verify_backup_artifacts(backup: &Path, manifest: &BackupManifest) -> Result<(), ToolError> {
    let checkpoint = need(read_optional_regular(backup, "control/materialized-checkpoint.json")?, "backup checkpoint missing")?;
    if digest_hex(&checkpoint) != manifest.checkpoint_before_digest { return fail("backup checkpoint digest mismatch"); }
    for digest in manifest.chunks.keys() {
        let bytes = need(read_optional_regular(backup, &format!("chunks/{digest}.json"))?, "backup chunk missing")?;
        if digest_hex(&bytes) != *digest { return fail("backup chunk digest mismatch"); }
    }
    for op in &manifest.ops {
        if let Some(backup_file) = &op.backup_file {
            let bytes = need(read_optional_regular(backup, backup_file)?, "backup file missing")?;
            if Some(digest_hex(&bytes)) != op.before_digest { return fail("backup file digest mismatch"); }
        }
    }
    Ok(())
}
fn auto_rollback(root: &Path, backup: &Path) -> Result<(), ToolError> {
    let lock = acquire_lock(root, true, true)?;
    let result = rollback_from_backup(backup, root);
    drop(lock);
    result.map(|_| ())
}
/// Restore one backup directory into its original library root.
pub fn rollback_from_backup(
    backup_dir: &Path,
    expected_root: &Path,
) -> Result<RepairSummary, ToolError> {
    let backup_dir = fs::canonicalize(backup_dir)?;
    let root = fs::canonicalize(expected_root)?;
    let manifest_bytes = fs::read(backup_dir.join("manifest.json"))?;
    let manifest: BackupManifest = serde_json::from_slice(&manifest_bytes)?;
    if manifest.version != 1 || manifest.library_root_canonical != root.to_string_lossy() {
        return fail("backup belongs to another library root");
    }
    if !backup_dir.join("ready").is_file() {
        return fail("backup is not ready; target library was not modified");
    }
    let mut restored = 0_usize;
    for op in &manifest.ops {
        if !op.existed_before || op.rel_path == CHECKPOINT_PATH {
            continue;
        }
        let backup_file = need(op.backup_file.as_deref(), "backup entry missing file")?;
        let expected = need(op.before_digest.as_deref(), "backup entry missing digest")?;
        let bytes = need(
            read_optional_regular(&backup_dir, backup_file)?,
            "backup file missing",
        )?;
        if digest_hex(&bytes) != expected {
            return fail("backup file digest mismatch");
        }
        let already = read_optional_regular(&root, &op.rel_path)?
            .is_some_and(|current| digest_hex(&current) == expected);
        if !already {
            atomic_write_at(&root, &op.rel_path, &bytes)?;
            restored += 1;
        }
    }
    for digest in manifest.chunks.keys() {
        let bytes = need(
            read_optional_regular(&backup_dir, &format!("chunks/{digest}.json"))?,
            "backup chunk missing",
        )?;
        if digest_hex(&bytes) != *digest {
            return fail("backup chunk digest mismatch");
        }
        let relative = chunk_relative(digest);
        if read_optional_regular(&root, &relative)?.as_deref() != Some(bytes.as_slice()) {
            atomic_write_at(&root, &relative, &bytes)?;
            restored += 1;
        }
    }
    for op in &manifest.ops {
        if op.existed_before {
            continue;
        }
        if let Some(current) = read_optional_regular(&root, &op.rel_path)? {
            if digest_hex(&current) != op.after_digest {
                return fail(format!(
                    "refusing to delete externally modified file {}",
                    op.rel_path
                ));
            }
            fs::remove_file(root.join(&op.rel_path))?;
            sync_parent(&root.join(&op.rel_path));
            restored += 1;
        }
    }
    let checkpoint = need(
        read_optional_regular(&backup_dir, "control/materialized-checkpoint.json")?,
        "backup checkpoint missing",
    )?;
    if digest_hex(&checkpoint) != manifest.checkpoint_before_digest {
        return fail("backup checkpoint digest mismatch");
    }
    if read_optional_regular(&root, CHECKPOINT_PATH)?.as_deref() != Some(checkpoint.as_slice()) {
        atomic_write_at(&root, CHECKPOINT_PATH, &checkpoint)?;
        restored += 1;
    }
    verify_rollback(&root, &manifest)?;
    Ok(RepairSummary {
        restored_files: restored,
        backup_dir: Some(backup_dir),
        head: manifest.head_before,
        ..RepairSummary::default()
    })
}
fn verify_rollback(root: &Path, manifest: &BackupManifest) -> Result<(), ToolError> {
    for op in &manifest.ops {
        match (op.existed_before, op.before_digest.as_deref()) {
            (true, Some(expected)) => {
                let bytes = need(
                    read_optional_regular(root, &op.rel_path)?,
                    "rollback did not restore a file",
                )?;
                if digest_hex(&bytes) != expected {
                    return fail("rollback file digest mismatch");
                }
            }
            (false, _) => {
                if read_optional_regular(root, &op.rel_path)?.is_some() {
                    return fail("rollback left a newly created file behind");
                }
            }
            _ => return fail("invalid rollback manifest entry"),
        }
    }
    let checkpoint = need(
        read_optional_regular(root, CHECKPOINT_PATH)?,
        "rollback checkpoint missing",
    )?;
    if digest_hex(&checkpoint) != manifest.checkpoint_before_digest {
        return fail("rollback checkpoint digest mismatch");
    }
    for digest in manifest.chunks.keys() {
        let bytes = need(
            read_optional_regular(root, &chunk_relative(digest))?,
            "rollback chunk missing",
        )?;
        if digest_hex(&bytes) != *digest {
            return fail("rollback chunk digest mismatch");
        }
    }
    Ok(())
}
fn execute_rollback(options: &RepairOptions) -> Result<RepairSummary, ToolError> {
    if options.apply && options.dry_run {
        return Err(ToolError::usage(
            "--apply and --dry-run are mutually exclusive",
        ));
    }
    let root = need(options.root.as_deref(), "--root <LIBRARY_DIR> is required")?;
    let root = canonicalize_target(root)?;
    let backup = need(
        options.rollback.as_deref(),
        "--rollback <BACKUP_DIR> is required",
    )?;
    let manifest_bytes = fs::read(backup.join("manifest.json"))?;
    let manifest: BackupManifest = serde_json::from_slice(&manifest_bytes)?;
    if manifest.version != 1 || manifest.library_root_canonical != root.to_string_lossy() {
        return fail("backup belongs to another library root");
    }
    if !options.apply {
        let _probe = acquire_lock(&root, false, false)?;
        println!(
            "rollback dry-run: manifest ops={} chunks={}",
            manifest.ops.len(),
            manifest.chunks.len()
        );
        return Ok(RepairSummary {
            restored_files: manifest
                .ops
                .iter()
                .filter(|entry| entry.existed_before)
                .count(),
            backup_dir: Some(backup.to_path_buf()),
            head: manifest.head_before,
            ..RepairSummary::default()
        });
    }
    let lock = acquire_lock(&root, true, true)?;
    let result = rollback_from_backup(backup, &root);
    drop(lock);
    result
}
/// Parse CLI arguments into repair options.
pub fn parse_args(args: &[String]) -> Result<RepairOptions, ToolError> {
    let mut options = RepairOptions::default();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--help" | "-h" => options.help = true,
            "--apply" => options.apply = true,
            "--dry-run" => options.dry_run = true,
            "--allow-real-library" => options.allow_real_library = true,
            "--root" | "--backup-dir" | "--rollback" => {
                let flag = args[index].clone();
                index += 1;
                let value = need(args.get(index), &format!("{flag} requires a value"))?;
                let path = PathBuf::from(value);
                match flag.as_str() {
                    "--root" => options.root = Some(path),
                    "--backup-dir" => options.backup_dir = Some(path),
                    "--rollback" => options.rollback = Some(path),
                    _ => unreachable!(),
                }
            }
            other => return Err(ToolError::usage(format!("unknown argument: {other}"))),
        }
        index += 1;
    }
    Ok(options)
}
/// CLI entry point used by the example binary.
pub fn run_cli_from_env() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    let options = match parse_args(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{}", error.message);
            std::process::exit(error.code);
        }
    };
    if options.help {
        println!("{USAGE}");
        return;
    }
    match execute(options) {
        Ok(summary) => println!(
            "repair complete: restored={} reindexed={} dropped_index={} unchanged={} backup={}",
            summary.restored_files,
            summary.reindex_existing_count,
            summary.dropped_index_entries,
            summary.unchanged_count,
            summary
                .backup_dir
                .as_ref()
                .map_or_else(|| "-".to_owned(), |path| path.display().to_string())
        ),
        Err(error) => {
            eprintln!("{}", error.message);
            std::process::exit(error.code);
        }
    }
}
const USAGE: &str = "usage:
  repair_maintenance_index --root <LIBRARY_DIR> [--dry-run]
  repair_maintenance_index --root <LIBRARY_DIR> --apply [--backup-dir <DIR>] [--allow-real-library]
  repair_maintenance_index --root <LIBRARY_DIR> --rollback <BACKUP_DIR> [--apply]";
}
#[allow(unused_imports)]
pub use inner::{
    execute, load_mirror_checkpoint, parse_args, plan_repair, record_materialized_path,
    rollback_from_backup, run_cli_from_env, state_materialized_path, MirrorCheckpoint,
    MirrorSnapshot, RepairFaultPoint, RepairOptions, RepairPlan, RepairSummary, ToolError,
    WriteFromReplay, EXIT_REAL_LIBRARY_REFUSED,
};
