//! End-to-end tests for the offline materialized-index repair example.
#![allow(clippy::redundant_clone)]

mod maintenance_support;

#[allow(dead_code)]
#[path = "../examples/repair_maintenance_index/tool.rs"]
mod repair_tool;

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use echo_core::application::ports::{
    ControlPlanePort, LibraryDurabilityPort, LibraryProjectionPort, LibraryRepository,
    ProjectionReplayMode,
};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::{LibraryRootId, Revision};
use echo_core::domain::library::durability::{
    fold_replay_records, fold_replay_states, ChangeOrigin, LibraryBatch,
};
use echo_core::domain::library::{
    DeviceId, FavoriteRecord, HybridLogicalClock, LibraryId, LibraryManifest, PortableRecord,
    PortableRecordEnvelope,
};
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use maintenance_support as support;
use repair_tool::{execute, load_mirror_checkpoint, record_materialized_path, RepairOptions};
use serde_json::json;
use uuid::Uuid;

struct RepairFixture {
    dir: tempfile::TempDir,
    root: PathBuf,
    root_id: LibraryRootId,
    library: LibraryId,
    plane: RootControlPlane,
    database: SqliteDatabase,
}

impl RepairFixture {
    fn new(root: PathBuf) -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(&root).unwrap();
        let registry = RootRegistry::new();
        let root_id = LibraryRootId::new();
        registry.register(root_id, &root);
        let library = LibraryId::from_uuid(Uuid::from_u128(0xd001));
        let plane = RootControlPlane::new(registry.clone());
        plane
            .write_manifest(root_id, &LibraryManifest::new(library, "repair-test"))
            .unwrap();
        let database = SqliteDatabase::open(dir.path().join("state.sqlite")).unwrap();
        LibraryRepository::upsert(
            &database,
            &LibraryRoot::new(root_id, root.clone(), true, true),
        )
        .unwrap();
        database.configure_library_control(Arc::new(plane.clone()));
        Self {
            dir,
            root,
            root_id,
            library,
            plane,
            database,
        }
    }

    fn default_root() -> PathBuf {
        tempfile::tempdir().unwrap().keep().join("library")
    }

    fn commit(&self, operation: u128, records: Vec<PortableRecordEnvelope>) {
        let batch = LibraryBatch::new(
            Uuid::from_u128(operation),
            self.library,
            ChangeOrigin::LocalEdit,
            records,
        );
        LibraryDurabilityPort::commit(&self.plane, self.root_id, &batch).unwrap();
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    fn recover(
        &self,
    ) -> Result<echo_core::domain::library::durability::LibraryReplay, echo_core::error::Error>
    {
        LibraryDurabilityPort::recover(&self.plane, self.root_id)
    }

    fn replay_read(&self) -> echo_core::domain::library::durability::LibraryReplay {
        LibraryDurabilityPort::replay_projection(
            &self.plane,
            self.root_id,
            ProjectionReplayMode::ReadOnly,
        )
        .unwrap()
    }
}

struct Damaged {
    fixture: RepairFixture,
    favorite_path: String,
    item_path: String,
    legacy_path: String,
    dangling_path: String,
    canonical_item_digest: String,
    legacy_bytes: Vec<u8>,
    head_before: Option<(u64, String)>,
    coverage_before: Option<Vec<u8>>,
}

fn bucket(key: &str) -> String {
    format!("{:02x}", blake3::hash(key.as_bytes()).as_bytes()[0])
}

fn add_index_entries(root: &Path, extra: &[(&str, &str)]) {
    let raw = fs::read(root.join("echo/state/materialized-checkpoint.json")).unwrap();
    let (mut checkpoint, mut files) = load_mirror_checkpoint(root, &raw).unwrap();
    for (path, digest) in extra {
        files.insert((*path).to_owned(), (*digest).to_owned());
    }
    let mut buckets: BTreeMap<String, BTreeMap<&str, &str>> = BTreeMap::new();
    for (key, value) in &files {
        buckets
            .entry(bucket(key))
            .or_default()
            .insert(key.as_str(), value.as_str());
    }
    let mut shards = BTreeMap::new();
    for (prefix, leaf) in buckets {
        let bytes = serde_json::to_vec(&leaf).unwrap();
        let digest = blake3::hash(&bytes).to_hex().to_string();
        fs::create_dir_all(root.join("echo/state/checkpoint-chunks")).unwrap();
        fs::write(
            root.join(format!("echo/state/checkpoint-chunks/{digest}.json")),
            &bytes,
        )
        .unwrap();
        shards.insert(prefix, digest);
    }
    checkpoint.files_snapshot = Some(repair_tool::MirrorSnapshot {
        shards,
        entries: files.len(),
    });
    fs::write(
        root.join("echo/state/materialized-checkpoint.json"),
        serde_json::to_vec(&checkpoint).unwrap(),
    )
    .unwrap();
}

fn build_damaged(with_coverage: bool) -> Damaged {
    let root = RepairFixture::default_root();
    let fixture = RepairFixture::new(root);
    let song = Uuid::from_u128(0xd010);
    let favorite = Uuid::from_u128(0xd011);
    let playlist = Uuid::from_u128(0xd012);
    let item = Uuid::from_u128(0xd013);
    fixture.commit(
        1,
        vec![
            support::song_envelope(song, "song", 1),
            support::favorite_envelope(favorite, true),
            support::playlist_envelope(playlist, "list"),
            support::playlist_item_envelope(item, playlist, song, 0, Some(777), 1),
        ],
    );
    if with_coverage {
        for index in 0..31_u128 {
            fixture.commit(
                100 + index,
                vec![support::favorite_envelope(
                    Uuid::from_u128(0xd100 + index),
                    true,
                )],
            );
        }
        assert!(fixture
            .path("echo/state/coverage-checkpoint.json")
            .is_file());
    }
    let favorite_path = {
        let id = favorite.to_string();
        format!("echo/records/favorites/{}/{id}.json", &id[..2])
    };
    let item_path = {
        let id = item.to_string();
        format!("echo/records/playlist-items/{}/{id}.json", &id[..2])
    };
    let legacy_path = {
        let id = Uuid::from_u128(0xd014).to_string();
        format!("echo/records/favorites/{}/{id}.json", &id[..2])
    };
    let dangling_path = {
        let id = Uuid::from_u128(0xd015).to_string();
        format!("echo/records/favorites/{}/{id}.json", &id[..2])
    };
    let legacy_record = PortableRecord::Favorite(FavoriteRecord {
        song_uuid: Uuid::from_u128(0xd016),
        revision: Revision::INITIAL,
        updated_by_device_id: DeviceId::new(),
        hlc: HybridLogicalClock::new(1_700_000_000, 0),
        is_favorite: false,
        favorited_at: None,
    });
    let legacy_bytes = serde_json::to_vec(&legacy_record).unwrap();
    fs::create_dir_all(fixture.path(&legacy_path).parent().unwrap()).unwrap();
    fs::write(fixture.path(&legacy_path), &legacy_bytes).unwrap();

    let tampered_item = support::playlist_item_envelope(item, playlist, song, 0, Some(1000), 1);
    fs::write(
        fixture.path(&item_path),
        serde_json::to_vec(&tampered_item).unwrap(),
    )
    .unwrap();
    fs::remove_file(fixture.path(&favorite_path)).unwrap();
    add_index_entries(
        &fixture.root,
        &[
            (&legacy_path, &"d".repeat(64)),
            (&dangling_path, &"c".repeat(64)),
        ],
    );
    let replay = fixture.replay_read();
    let canonical_item_bytes = serde_json::to_vec(
        fold_replay_records(&replay, None)
            .unwrap()
            .values()
            .find(|envelope| {
                matches!(envelope.record(), PortableRecord::PlaylistItem(_))
                    && envelope.record().object_uuid() == item
            })
            .unwrap(),
    )
    .unwrap();
    let canonical_item_digest = blake3::hash(&canonical_item_bytes).to_hex().to_string();
    let head_before = replay.head().map(|(seq, digest)| (seq, digest.to_owned()));
    let coverage_before = fs::read(fixture.path("echo/state/coverage-checkpoint.json")).ok();
    assert!(fixture.recover().is_err());
    Damaged {
        fixture,
        favorite_path,
        item_path,
        legacy_path,
        dangling_path,
        canonical_item_digest,
        legacy_bytes,
        head_before,
        coverage_before,
    }
}

fn write_lock_file(root: &Path) {
    fs::create_dir_all(root.join("echo")).unwrap();
    fs::write(root.join("echo/write.lock"), b"").unwrap();
}

fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    support::snapshot_files(root, "")
}

fn snapshot_mtimes(root: &Path) -> BTreeMap<String, (Vec<u8>, std::time::SystemTime)> {
    let mut result = BTreeMap::new();
    for relative in snapshot(root).into_keys() {
        let path = root.join(&relative);
        result.insert(
            relative,
            (
                fs::read(&path).unwrap(),
                fs::metadata(&path).unwrap().modified().unwrap(),
            ),
        );
    }
    result
}

fn backup_root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("backup");
    (dir, path)
}

fn options(root: &Path) -> RepairOptions {
    RepairOptions {
        root: Some(root.to_path_buf()),
        ..RepairOptions::default()
    }
}

#[test]
fn repair_example_dry_run_writes_zero_files_or_lockfiles() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("Music").join("音乐库");
    let fixture = RepairFixture::new(root.clone());
    let song = Uuid::from_u128(0xe001);
    fixture.commit(1, vec![support::song_envelope(song, "song", 1)]);
    let favorite = Uuid::from_u128(0xe002);
    fixture.commit(2, vec![support::favorite_envelope(favorite, true)]);
    let favorite_path = format!(
        "echo/records/favorites/{}/{}.json",
        &favorite.to_string()[..2],
        favorite
    );
    fs::remove_file(fixture.path(&favorite_path)).unwrap();
    let _ = fs::remove_file(fixture.path("echo/write.lock"));
    assert!(fixture.recover().is_err());
    let _ = fs::remove_file(fixture.path("echo/write.lock"));
    let before = snapshot_mtimes(&fixture.root);
    let mut opts = options(&fixture.root);
    opts.home_dir_override = Some(home.path().to_path_buf());
    let summary = execute(opts).unwrap();
    assert_eq!(summary.restored_files, 1);
    assert!(!fixture.path("echo/write.lock").exists());
    assert_eq!(snapshot_mtimes(&fixture.root), before);
    assert!(fixture.recover().is_err());
}

#[test]
fn repair_example_refuses_real_library_without_flag_and_held_write_lock() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("Music").join("音乐库");
    let fixture = RepairFixture::new(root.clone());
    let song = Uuid::from_u128(0xe010);
    fixture.commit(1, vec![support::song_envelope(song, "song", 1)]);
    let favorite = Uuid::from_u128(0xe011);
    fixture.commit(2, vec![support::favorite_envelope(favorite, true)]);
    let favorite_path = format!(
        "echo/records/favorites/{}/{}.json",
        &favorite.to_string()[..2],
        favorite
    );
    fs::remove_file(fixture.path(&favorite_path)).unwrap();
    let _ = fs::remove_file(fixture.path("echo/write.lock"));
    let before = snapshot(&fixture.root);
    let mut opts = options(&fixture.root);
    opts.apply = true;
    opts.home_dir_override = Some(home.path().to_path_buf());
    let error = execute(opts).unwrap_err();
    assert_eq!(error.code, repair_tool::EXIT_REAL_LIBRARY_REFUSED);
    assert_eq!(snapshot(&fixture.root), before);
    assert!(!fixture.path("echo/write.lock").exists());

    let fixture = RepairFixture::new(RepairFixture::default_root());
    let song = Uuid::from_u128(0xe012);
    fixture.commit(1, vec![support::song_envelope(song, "song", 1)]);
    let favorite = Uuid::from_u128(0xe013);
    fixture.commit(2, vec![support::favorite_envelope(favorite, true)]);
    let favorite_path = format!(
        "echo/records/favorites/{}/{}.json",
        &favorite.to_string()[..2],
        favorite
    );
    fs::remove_file(fixture.path(&favorite_path)).unwrap();
    write_lock_file(&fixture.root);
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(fixture.path("echo/write.lock"))
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&lock).unwrap();
    let before = snapshot(&fixture.root);
    let mut opts = options(&fixture.root);
    opts.apply = true;
    let error = execute(opts).unwrap_err();
    assert_eq!(error.code, 1);
    assert_eq!(snapshot(&fixture.root), before);
    fs2::FileExt::unlock(&lock).unwrap();
}

#[test]
fn repair_example_refuses_missing_manifest_or_checkpoint_without_creating_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(dir.path());
    opts.apply = true;
    assert!(execute(opts).is_err());
    assert!(snapshot(dir.path()).is_empty());

    let dir = tempfile::tempdir().unwrap();
    let echo = dir.path().join("echo");
    fs::create_dir(&echo).unwrap();
    fs::write(
        echo.join("manifest.json"),
        serde_json::to_vec(&LibraryManifest::new(
            LibraryId::from_uuid(Uuid::from_u128(1)),
            "test",
        ))
        .unwrap(),
    )
    .unwrap();
    let before = snapshot(dir.path());
    let mut opts = options(dir.path());
    opts.apply = true;
    assert!(execute(opts).is_err());
    assert_eq!(snapshot(dir.path()), before);
    assert!(!dir.path().join("echo/state").exists());
}

#[test]
fn repair_example_restores_missing_favorites_reindexes_playlist_items_and_drops_dangling_entries() {
    let damaged = build_damaged(false);
    let root = damaged.fixture.root.clone();
    let (_backup_holder, backup) = backup_root();
    let mut opts = options(&root);
    opts.apply = true;
    opts.backup_dir = Some(backup.clone());
    let summary = execute(opts).unwrap();
    assert_eq!(summary.restored_files, 2);
    assert_eq!(summary.reindex_existing_count, 1);
    assert_eq!(summary.dropped_index_entries, 1);
    assert_eq!(summary.backup_dir, Some(fs::canonicalize(&backup).unwrap()));
    assert_eq!(
        damaged
            .fixture
            .recover()
            .unwrap()
            .head()
            .map(|(s, d)| (s, d.to_owned())),
        damaged.head_before
    );

    let replay = damaged.fixture.replay_read();
    let records = fold_replay_records(&replay, None).unwrap();
    let favorite_bytes = serde_json::to_vec(
        records
            .values()
            .find(|envelope| {
                matches!(envelope.record(), PortableRecord::Favorite(_))
                    && envelope.record().object_uuid() == Uuid::from_u128(0xd011)
            })
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        fs::read(damaged.fixture.path(&damaged.favorite_path)).unwrap(),
        favorite_bytes
    );
    let item_bytes = fs::read(damaged.fixture.path(&damaged.item_path)).unwrap();
    assert_eq!(
        blake3::hash(&item_bytes).to_hex().to_string(),
        damaged.canonical_item_digest
    );
    assert_eq!(
        fs::read(damaged.fixture.path(&damaged.legacy_path)).unwrap(),
        damaged.legacy_bytes
    );
    let checkpoint_bytes = fs::read(
        damaged
            .fixture
            .path("echo/state/materialized-checkpoint.json"),
    )
    .unwrap();
    let (_cp, files) = load_mirror_checkpoint(&root, &checkpoint_bytes).unwrap();
    assert!(!files.contains_key(&damaged.dangling_path));
    assert_eq!(
        files.get(&damaged.legacy_path).map(String::as_str),
        Some(
            blake3::hash(&damaged.legacy_bytes)
                .to_hex()
                .to_string()
                .as_str()
        )
    );

    damaged
        .fixture
        .database
        .configure_library_control(Arc::new(damaged.fixture.plane.clone()));
    LibraryProjectionPort::project_library_commits(
        &damaged.fixture.database,
        damaged.fixture.root_id,
        &replay,
    )
    .unwrap();
    let retained = LibraryProjectionPort::read_recovery_records(
        &damaged.fixture.database,
        damaged.fixture.root_id,
    )
    .unwrap();
    assert!(retained.records.iter().any(|envelope| matches!(envelope.record(), PortableRecord::Favorite(f) if f.song_uuid == Uuid::from_u128(0xd011) && f.is_favorite)));
    assert!(retained.records.iter().any(|envelope| matches!(envelope.record(), PortableRecord::PlaylistItem(i) if i.item_uuid == Uuid::from_u128(0xd013) && i.added_at == Some(777))));
    let _ = damaged.fixture.dir;
}

#[test]
fn repair_example_preserves_head_digest_and_coverage_checkpoint_bytes() {
    let damaged = build_damaged(true);
    let (_backup_holder, backup) = backup_root();
    let before_committed = snapshot(&damaged.fixture.root)
        .keys()
        .filter(|path| path.ends_with("committed.json"))
        .count();
    let mut opts = options(&damaged.fixture.root);
    opts.apply = true;
    opts.backup_dir = Some(backup);
    execute(opts).unwrap();
    assert_eq!(
        damaged
            .fixture
            .recover()
            .unwrap()
            .head()
            .map(|(seq, digest)| (seq, digest.to_owned())),
        damaged.head_before
    );
    assert_eq!(
        fs::read(damaged.fixture.path("echo/state/coverage-checkpoint.json")).ok(),
        damaged.coverage_before
    );
    let after_committed = snapshot(&damaged.fixture.root)
        .keys()
        .filter(|path| path.ends_with("committed.json"))
        .count();
    assert_eq!(before_committed, after_committed);
}

#[test]
fn repair_example_auto_rolls_back_on_write_fault_and_on_recover_verification_fault() {
    for fault in [
        repair_tool::RepairFaultPoint::WriteFile,
        repair_tool::RepairFaultPoint::Recover,
    ] {
        let damaged = build_damaged(false);
        write_lock_file(&damaged.fixture.root);
        let before = snapshot(&damaged.fixture.root);
        let (_backup_holder, backup) = backup_root();
        let mut opts = options(&damaged.fixture.root);
        opts.apply = true;
        opts.backup_dir = Some(backup);
        opts.fault_inject = Some(fault);
        assert!(execute(opts).is_err());
        assert_eq!(snapshot(&damaged.fixture.root), before, "fault {fault:?}");
    }
}

#[test]
fn repair_example_rollback_command_is_idempotent_and_restores_exact_bytes() {
    let damaged = build_damaged(false);
    write_lock_file(&damaged.fixture.root);
    let before = snapshot(&damaged.fixture.root);
    let (_backup_holder, backup) = backup_root();
    let mut opts = options(&damaged.fixture.root);
    opts.apply = true;
    opts.backup_dir = Some(backup.clone());
    let summary = execute(opts).unwrap();
    let backup_dir = summary.backup_dir.unwrap();
    assert_ne!(snapshot(&damaged.fixture.root), before);
    for _ in 0..2 {
        let mut rollback = options(&damaged.fixture.root);
        rollback.apply = true;
        rollback.rollback = Some(backup_dir.clone());
        execute(rollback).unwrap();
        assert_eq!(snapshot(&damaged.fixture.root), before);
        assert!(backup_dir.join("ready").is_file());
    }
    let _ = backup;
}

#[test]
fn repair_example_second_apply_is_byte_identical_and_creates_no_commits() {
    let damaged = build_damaged(false);
    write_lock_file(&damaged.fixture.root);
    let (_backup_holder, backup) = backup_root();
    let mut opts = options(&damaged.fixture.root);
    opts.apply = true;
    opts.backup_dir = Some(backup.clone());
    let first = execute(opts).unwrap();
    assert!(first.backup_dir.is_some());
    let after_first = snapshot(&damaged.fixture.root);
    let replay_after_first = damaged.fixture.replay_read();
    let head = replay_after_first
        .head()
        .map(|(seq, digest)| (seq, digest.to_owned()));
    let mut second_opts = options(&damaged.fixture.root);
    second_opts.apply = true;
    second_opts.backup_dir = Some(backup);
    let second = execute(second_opts).unwrap();
    assert_eq!(second.restored_files, 0);
    assert_eq!(second.reindex_existing_count, 0);
    assert_eq!(second.dropped_index_entries, 0);
    assert!(second.backup_dir.is_none());
    assert_eq!(snapshot(&damaged.fixture.root), after_first);
    assert_eq!(
        damaged
            .fixture
            .replay_read()
            .head()
            .map(|(seq, digest)| (seq, digest.to_owned())),
        head
    );
}

#[test]
fn repair_example_roundtrips_mirror_checkpoint_and_cross_checks_paths_and_fold() {
    let fixture = RepairFixture::new(RepairFixture::default_root());
    let song = Uuid::from_u128(0xf001);
    let favorite = Uuid::from_u128(0xf002);
    let state_id = Uuid::from_u128(0xf003);
    let state = echo_core::domain::library::durability::DurableStateChange::new(
        echo_core::domain::library::durability::StateKind::Claim,
        state_id,
        json!({"active": true}),
    );
    let mut batch = LibraryBatch::new(
        Uuid::from_u128(1),
        fixture.library,
        ChangeOrigin::LocalEdit,
        vec![
            support::song_envelope(song, "song", 1),
            support::favorite_envelope(favorite, true),
        ],
    );
    batch.state = vec![state];
    LibraryDurabilityPort::commit(&fixture.plane, fixture.root_id, &batch).unwrap();
    let checkpoint_raw = fs::read(fixture.path("echo/state/materialized-checkpoint.json")).unwrap();
    let (checkpoint, files) = load_mirror_checkpoint(&fixture.root, &checkpoint_raw).unwrap();
    assert_eq!(serde_json::to_vec(&checkpoint).unwrap(), checkpoint_raw);

    let replay = fixture.replay_read();
    let records = fold_replay_records(&replay, None).unwrap();
    let states = fold_replay_states(&replay, None).unwrap();
    let mut expected = BTreeMap::new();
    for envelope in records.values() {
        let path = record_materialized_path(envelope.record());
        let bytes = fs::read(fixture.path(&path)).unwrap();
        assert_eq!(bytes, serde_json::to_vec(*envelope).unwrap());
        expected.insert(path, blake3::hash(&bytes).to_hex().to_string());
    }
    for state in states.values() {
        let path = repair_tool::state_materialized_path(state.kind, state.id);
        let bytes = fs::read(fixture.path(&path)).unwrap();
        assert_eq!(bytes, serde_json::to_vec(*state).unwrap());
        expected.insert(path, blake3::hash(&bytes).to_hex().to_string());
    }
    assert_eq!(files, expected);
}
