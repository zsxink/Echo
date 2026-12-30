//! End-to-end durable removal, crash convergence and SQLite projection tests.
#![cfg(feature = "testkit")]
#![allow(clippy::unused_self)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use echo_core::application::library_commit::commit_then_project;
use echo_core::application::library_recovery::RetryLibraryOperation;
use echo_core::application::ports::{
    ControlPlanePort, LibraryDurabilityPort, LibraryProjectionPort, LibraryProjectionVerifiedPort,
    LibraryRepository, LibraryWriteSessionPort,
};
use echo_core::domain::entities::LibraryRoot;
use echo_core::domain::ids::{LibraryRootId, Revision};
use echo_core::domain::library::durability::{
    ChangeOrigin, LibraryBatch, LibraryCommit, LibraryRecoveryRecords, LibraryReplay, RecordRemoval,
};
use echo_core::domain::library::{
    DeviceId, FavoriteRecord, HybridLogicalClock, LibraryId, LibraryManifest, PortableRecord,
    PortableRecordEnvelope, RecordKind, TombstoneRecord,
};
use echo_core::error::{Error, LibraryPersistenceStage};
use echo_core::infrastructure::filesystem::{RootControlPlane, RootRegistry};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use rusqlite::params;
use uuid::Uuid;

struct Fixture {
    dir: tempfile::TempDir,
    registry: RootRegistry,
    root: LibraryRootId,
    library: LibraryId,
    plane: RootControlPlane,
}

fn new_fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let registry = RootRegistry::new();
    let root = LibraryRootId::new();
    registry.register(root, dir.path());
    let library = LibraryId::from_uuid(Uuid::from_u128(0x700));
    let plane = RootControlPlane::new(registry.clone());
    plane
        .write_manifest(root, &LibraryManifest::new(library, "removal-test"))
        .unwrap();
    Fixture {
        dir,
        registry,
        root,
        library,
        plane,
    }
}

impl Fixture {
    fn fresh_plane(&self) -> RootControlPlane {
        RootControlPlane::new(self.registry.clone())
    }

    fn favorite_envelope(&self, id: Uuid, value: bool) -> PortableRecordEnvelope {
        PortableRecordEnvelope::new(
            PortableRecord::Favorite(FavoriteRecord {
                song_uuid: id,
                revision: Revision::INITIAL,
                updated_by_device_id: DeviceId::new(),
                hlc: HybridLogicalClock::default(),
                is_favorite: value,
                favorited_at: None,
            }),
            None,
        )
        .unwrap()
    }

    fn favorite_batch(&self, operation: u128, id: Uuid, value: bool) -> LibraryBatch {
        LibraryBatch::new(
            Uuid::from_u128(operation),
            self.library,
            ChangeOrigin::LocalEdit,
            vec![self.favorite_envelope(id, value)],
        )
    }

    fn tombstone_batch(&self, operation: u128, id: Uuid) -> LibraryBatch {
        LibraryBatch::new(
            Uuid::from_u128(operation),
            self.library,
            ChangeOrigin::Recovery,
            vec![PortableRecordEnvelope::new(
                PortableRecord::Tombstone(TombstoneRecord {
                    object_uuid: id,
                    deleted_kind: RecordKind::Favorite,
                    revision: Revision::INITIAL,
                    updated_by_device_id: DeviceId::new(),
                    hlc: HybridLogicalClock::default(),
                }),
                None,
            )
            .unwrap()],
        )
    }

    fn removal_batch(&self, operation: u128, removals: Vec<RecordRemoval>) -> LibraryBatch {
        let mut batch = LibraryBatch::new(
            Uuid::from_u128(operation),
            self.library,
            ChangeOrigin::Recovery,
            vec![],
        );
        batch.record_removals = removals;
        batch
    }

    fn commit_ok(&self, batch: &LibraryBatch) -> LibraryCommit {
        LibraryDurabilityPort::commit(&self.plane, self.root, batch).unwrap();
        LibraryDurabilityPort::read_operation(&self.plane, self.root, batch.operation_id)
            .unwrap()
            .unwrap()
    }

    fn favorite_path(&self, id: Uuid) -> String {
        let id = id.to_string();
        format!("echo/records/favorites/{}/{id}.json", &id[..2])
    }

    fn tombstone_path(&self, id: Uuid) -> String {
        let id = id.to_string();
        format!("echo/records/tombstones/favorites/{}/{id}.json", &id[..2])
    }

    fn disk_path(&self, relative: &str) -> std::path::PathBuf {
        self.dir.path().join(relative)
    }

    fn removal_for(&self, id: Uuid, relative: &str) -> RecordRemoval {
        let bytes = std::fs::read(self.disk_path(relative)).unwrap();
        RecordRemoval {
            kind: RecordKind::Favorite,
            object_uuid: id,
            deleted_kind: None,
            expected_digest: blake3::hash(&bytes).to_hex().to_string(),
        }
    }

    fn tombstone_removal(&self, id: Uuid) -> RecordRemoval {
        let relative = self.tombstone_path(id);
        let bytes = std::fs::read(self.disk_path(&relative)).unwrap();
        RecordRemoval {
            kind: RecordKind::Tombstone,
            object_uuid: id,
            deleted_kind: Some(RecordKind::Favorite),
            expected_digest: blake3::hash(&bytes).to_hex().to_string(),
        }
    }

    fn checkpoint_bytes(&self) -> Vec<u8> {
        std::fs::read(self.disk_path("echo/state/materialized-checkpoint.json")).unwrap()
    }

    fn indexed_files(&self) -> BTreeMap<String, String> {
        let raw =
            std::fs::read_to_string(self.disk_path("echo/state/materialized-checkpoint.json"))
                .unwrap();
        let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let snapshot = value["files_snapshot"].as_object().unwrap();
        let mut files = BTreeMap::new();
        for digest in snapshot["shards"].as_object().unwrap().values() {
            let leaf = std::fs::read(self.disk_path(&format!(
                "echo/state/checkpoint-chunks/{}.json",
                digest.as_str().unwrap()
            )))
            .unwrap();
            let map: BTreeMap<String, String> = serde_json::from_slice(&leaf).unwrap();
            files.extend(map);
        }
        files
    }
}

fn commit_fault(
    fixture: &Fixture,
    batch: &LibraryBatch,
    fail: impl Fn(&str, usize) -> bool + Send + Sync + 'static,
) -> Result<(), Error> {
    let plane = fixture.fresh_plane().with_commit_hook(move |phase, index| {
        if fail(phase, index) {
            Err(Error::conflict("injected crash"))
        } else {
            Ok(())
        }
    });
    LibraryDurabilityPort::commit(&plane, fixture.root, batch).map(|_| ())
}

#[test]
fn removal_crash_before_marker_preserves_file_and_index() {
    let fixture = new_fixture();
    let id = Uuid::from_u128(0x801);
    fixture.commit_ok(&fixture.favorite_batch(1, id, true));
    let relative = fixture.favorite_path(id);
    let before = fixture.checkpoint_bytes();
    let removal = fixture.removal_for(id, &relative);
    let batch = fixture.removal_batch(2, vec![removal]);
    let error = commit_fault(&fixture, &batch, |phase, _| phase == "marker:file_sync").unwrap_err();
    assert_ne!(error.code(), "library_saved_pending_recovery");
    assert!(fixture.disk_path(&relative).exists());
    assert_eq!(fixture.checkpoint_bytes(), before);
    assert!(!fixture
        .disk_path(&format!(
            "echo/transactions/{}/committed.json",
            batch.operation_id
        ))
        .exists());

    let replay = LibraryDurabilityPort::recover(&fixture.fresh_plane(), fixture.root).unwrap();
    assert_eq!(replay.commits.len(), 1);
    assert!(fixture.disk_path(&relative).exists());
    assert_eq!(fixture.checkpoint_bytes(), before);
}

#[test]
fn removal_prepared_only_failure_does_not_mutate_materialized_files() {
    let fixture = new_fixture();
    let id = Uuid::from_u128(0x811);
    fixture.commit_ok(&fixture.favorite_batch(1, id, true));
    let relative = fixture.favorite_path(id);
    let before = fixture.checkpoint_bytes();
    let batch = fixture.removal_batch(2, vec![fixture.removal_for(id, &relative)]);
    let error = commit_fault(&fixture, &batch, |phase, _| phase == "prepared").unwrap_err();
    assert_ne!(error.code(), "library_saved_pending_recovery");
    assert!(fixture.disk_path(&relative).exists());
    assert_eq!(fixture.checkpoint_bytes(), before);
    assert!(fixture
        .disk_path(&format!(
            "echo/transactions/{}/prepared.json",
            batch.operation_id
        ))
        .exists());
    assert!(!fixture
        .disk_path(&format!(
            "echo/transactions/{}/committed.json",
            batch.operation_id
        ))
        .exists());

    let replay = LibraryDurabilityPort::recover(&fixture.fresh_plane(), fixture.root).unwrap();
    assert_eq!(replay.commits.len(), 1);
    assert!(fixture.disk_path(&relative).exists());
    assert_eq!(fixture.checkpoint_bytes(), before);
}

#[test]
fn removal_crash_mid_unlink_recovers_to_removed_state() {
    let fixture = new_fixture();
    let first = Uuid::from_u128(0x821);
    let second = Uuid::from_u128(0x822);
    fixture.commit_ok(&fixture.favorite_batch(1, first, true));
    fixture.commit_ok(&fixture.favorite_batch(2, second, true));
    let first_relative = fixture.favorite_path(first);
    let second_relative = fixture.favorite_path(second);
    let removals = vec![
        fixture.removal_for(first, &first_relative),
        fixture.removal_for(second, &second_relative),
    ];
    let batch = fixture.removal_batch(3, removals);
    let error = commit_fault(&fixture, &batch, |phase, index| {
        phase == "remove" && index == 0
    })
    .unwrap_err();
    assert_eq!(error.code(), "library_saved_pending_recovery");
    assert!(!fixture.disk_path(&first_relative).exists());
    assert!(fixture.disk_path(&second_relative).exists());
    assert!(fixture.indexed_files().contains_key(&first_relative));

    let replay = LibraryDurabilityPort::recover(&fixture.fresh_plane(), fixture.root).unwrap();
    assert_eq!(replay.commits.len(), 3);
    assert_eq!(replay.head().map(|(seq, _)| seq), Some(3));
    assert!(!fixture.disk_path(&first_relative).exists());
    assert!(!fixture.disk_path(&second_relative).exists());
    let files = fixture.indexed_files();
    assert!(!files.contains_key(&first_relative));
    assert!(!files.contains_key(&second_relative));
}

#[test]
fn removal_crash_before_checkpoint_publish_recovers_without_index_drift() {
    let fixture = new_fixture();
    let id = Uuid::from_u128(0x831);
    fixture.commit_ok(&fixture.favorite_batch(1, id, true));
    let relative = fixture.favorite_path(id);
    let batch = fixture.removal_batch(2, vec![fixture.removal_for(id, &relative)]);
    let error = commit_fault(&fixture, &batch, |phase, _| phase == "checkpoint").unwrap_err();
    assert_eq!(error.code(), "library_saved_pending_recovery");
    assert!(!fixture.disk_path(&relative).exists());
    assert!(fixture.indexed_files().contains_key(&relative));

    let replay = LibraryDurabilityPort::recover(&fixture.fresh_plane(), fixture.root).unwrap();
    assert_eq!(replay.head().map(|(seq, _)| seq), Some(2));
    assert!(!fixture.disk_path(&relative).exists());
    assert!(!fixture.indexed_files().contains_key(&relative));
}

#[test]
fn removal_retry_same_operation_id_after_crash_does_not_duplicate_commit() {
    let fixture = new_fixture();
    let id = Uuid::from_u128(0x841);
    fixture.commit_ok(&fixture.favorite_batch(1, id, true));
    let relative = fixture.favorite_path(id);
    let batch = fixture.removal_batch(2, vec![fixture.removal_for(id, &relative)]);
    let error = commit_fault(&fixture, &batch, |phase, _| phase == "committed").unwrap_err();
    assert_eq!(error.code(), "library_saved_pending_recovery");

    let plane = fixture.fresh_plane();
    let outcome = LibraryDurabilityPort::commit(&plane, fixture.root, &batch).unwrap();
    assert_eq!(outcome.library_commit_seq, 2);
    let replay = LibraryDurabilityPort::recover(&plane, fixture.root).unwrap();
    assert_eq!(replay.commits.len(), 2);
    assert_eq!(replay.head().map(|(seq, _)| seq), Some(2));

    let mut different = batch;
    different.state.push(
        echo_core::domain::library::durability::DurableStateChange::new(
            echo_core::domain::library::durability::StateKind::Pending,
            Uuid::from_u128(0x842),
            serde_json::json!({"unexpected": true}),
        ),
    );
    assert!(LibraryDurabilityPort::commit(&plane, fixture.root, &different).is_err());
    let replay = LibraryDurabilityPort::recover(&plane, fixture.root).unwrap();
    assert_eq!(replay.commits.len(), 2);
    assert_eq!(replay.head().map(|(seq, _)| seq), Some(2));
}

#[test]
fn removal_chain_order_preserves_sequential_semantics() {
    // C1 writes X -> C2 removes X: after recovery X is absent.
    let fixture = new_fixture();
    let id = Uuid::from_u128(0x851);
    let first = fixture.favorite_batch(1, id, true);
    let first_digest = blake3::hash(&serde_json::to_vec(&first.records[0]).unwrap())
        .to_hex()
        .to_string();
    let relative = fixture.favorite_path(id);
    let removal = RecordRemoval {
        kind: RecordKind::Favorite,
        object_uuid: id,
        deleted_kind: None,
        expected_digest: first_digest,
    };
    let plane = fixture.fresh_plane();
    {
        let mut session = LibraryWriteSessionPort::begin_write(&plane, fixture.root)
            .unwrap()
            .unwrap();
        session.commit(&first).unwrap();
    }
    {
        let mut session = LibraryWriteSessionPort::begin_write(&plane, fixture.root)
            .unwrap()
            .unwrap();
        session
            .commit(&fixture.removal_batch(2, vec![removal]))
            .unwrap();
    }
    let replay = LibraryDurabilityPort::recover(&fixture.fresh_plane(), fixture.root).unwrap();
    assert_eq!(replay.commits.len(), 2);
    assert!(!fixture.disk_path(&relative).exists());
    assert!(!fixture.indexed_files().contains_key(&relative));

    // C1 removes X -> C2 rewrites X: after recovery X carries C2 bytes.
    let fixture = new_fixture();
    let id = Uuid::from_u128(0x852);
    fixture.commit_ok(&fixture.favorite_batch(1, id, true));
    let relative = fixture.favorite_path(id);
    let removal = fixture.removal_for(id, &relative);
    let rewritten = fixture.favorite_batch(2, id, false);
    let rewritten_digest = blake3::hash(&serde_json::to_vec(&rewritten.records[0]).unwrap())
        .to_hex()
        .to_string();
    let plane = fixture.fresh_plane();
    {
        let mut session = LibraryWriteSessionPort::begin_write(&plane, fixture.root)
            .unwrap()
            .unwrap();
        session
            .commit(&fixture.removal_batch(3, vec![removal]))
            .unwrap();
    }
    {
        let mut session = LibraryWriteSessionPort::begin_write(&plane, fixture.root)
            .unwrap()
            .unwrap();
        session.commit(&rewritten).unwrap();
    }
    let replay = LibraryDurabilityPort::recover(&fixture.fresh_plane(), fixture.root).unwrap();
    assert_eq!(replay.head().map(|(seq, _)| seq), Some(3));
    let bytes = std::fs::read(fixture.disk_path(&relative)).unwrap();
    assert_eq!(blake3::hash(&bytes).to_hex().to_string(), rewritten_digest);
    assert_eq!(
        fixture.indexed_files().get(&relative),
        Some(&rewritten_digest)
    );
}

fn register_root(database: &SqliteDatabase, root: LibraryRootId, path: &Path) {
    LibraryRepository::upsert(
        database,
        &LibraryRoot::new(root, path.to_path_buf(), true, true),
    )
    .unwrap();
}

fn project_commit(
    fixture: &Fixture,
    database: &SqliteDatabase,
    batch: &LibraryBatch,
) -> LibraryCommit {
    let mut committed = None;
    commit_then_project(&fixture.plane, fixture.root, batch, |commit| {
        database
            .project_verified_library_commit(fixture.root, commit)
            .map(|_| committed = Some(commit.clone()))
    })
    .unwrap();
    committed.unwrap()
}

fn record_map(records: &LibraryRecoveryRecords) -> BTreeMap<String, PortableRecordEnvelope> {
    records
        .records
        .iter()
        .map(|envelope| {
            (
                serde_json::to_string(&envelope.record().object_key().unwrap()).unwrap(),
                envelope.clone(),
            )
        })
        .collect()
}

fn state_map(
    records: &LibraryRecoveryRecords,
) -> BTreeMap<String, echo_core::domain::library::durability::DurableStateChange> {
    records
        .state
        .iter()
        .map(|state| (state.storage_key().unwrap(), state.clone()))
        .collect()
}

#[test]
fn tombstone_removal_projection_distinguishes_tombstone_from_live_row() {
    let fixture = new_fixture();
    let db_path = fixture.dir.path().join("state.sqlite");
    let database = SqliteDatabase::open(&db_path).unwrap();
    register_root(&database, fixture.root, fixture.dir.path());
    let id = Uuid::from_u128(0x861);
    project_commit(&fixture, &database, &fixture.tombstone_batch(1, id));
    project_commit(&fixture, &database, &fixture.favorite_batch(2, id, true));
    let live_relative = fixture.favorite_path(id);
    let live_removal = fixture.removal_for(id, &live_relative);
    project_commit(
        &fixture,
        &database,
        &fixture.removal_batch(3, vec![live_removal]),
    );
    let recovery = LibraryProjectionPort::read_recovery_records(&database, fixture.root).unwrap();
    let records = record_map(&recovery);
    let key = serde_json::to_string(
        &fixture
            .favorite_envelope(id, true)
            .record()
            .object_key()
            .unwrap(),
    )
    .unwrap();
    let entry = records
        .get(&key)
        .expect("tombstone row survives live removal");
    assert!(entry.record().is_tombstone());
    assert!(!fixture.disk_path(&live_relative).exists());

    let tombstone_removal = fixture.tombstone_removal(id);
    project_commit(
        &fixture,
        &database,
        &fixture.removal_batch(4, vec![tombstone_removal]),
    );
    let recovery = LibraryProjectionPort::read_recovery_records(&database, fixture.root).unwrap();
    assert!(!record_map(&recovery).contains_key(&key));
    assert!(!fixture.disk_path(&fixture.tombstone_path(id)).exists());
}

fn compare_projection(fixture: &Fixture, incremental: &SqliteDatabase, rebuilt: &SqliteDatabase) {
    let left = LibraryProjectionPort::read_recovery_records(incremental, fixture.root).unwrap();
    let right = LibraryProjectionPort::read_recovery_records(rebuilt, fixture.root).unwrap();
    assert_eq!(record_map(&left), record_map(&right));
    assert_eq!(state_map(&left), state_map(&right));
    let left_status = LibraryProjectionPort::projection_status(incremental, fixture.root).unwrap();
    let right_status = LibraryProjectionPort::projection_status(rebuilt, fixture.root).unwrap();
    assert_eq!(
        left_status.applied_library_commit_seq,
        right_status.applied_library_commit_seq
    );
    assert_eq!(
        left_status.applied_head_digest,
        right_status.applied_head_digest
    );
}

#[test]
fn tombstone_retirement_incremental_and_compaction_have_same_retained_rows() {
    let fixture = new_fixture();
    let incremental = SqliteDatabase::open(fixture.dir.path().join("incremental.sqlite")).unwrap();
    register_root(&incremental, fixture.root, fixture.dir.path());
    let id = Uuid::from_u128(0x871);
    project_commit(&fixture, &incremental, &fixture.favorite_batch(1, id, true));
    project_commit(&fixture, &incremental, &fixture.tombstone_batch(2, id));
    let live_relative = fixture.favorite_path(id);
    project_commit(
        &fixture,
        &incremental,
        &fixture.removal_batch(3, vec![fixture.removal_for(id, &live_relative)]),
    );
    for index in 0..28u128 {
        let filler = Uuid::from_u128(0x900 + index);
        project_commit(
            &fixture,
            &incremental,
            &fixture.favorite_batch(10 + index, filler, true),
        );
    }
    let retirement = fixture.tombstone_removal(id);
    project_commit(
        &fixture,
        &incremental,
        &fixture.removal_batch(50, vec![retirement]),
    );
    let replay = LibraryDurabilityPort::recover(&fixture.fresh_plane(), fixture.root).unwrap();
    assert!(replay.commits.is_empty(), "32nd commit compacts the suffix");
    assert_eq!(replay.head().map(|(seq, _)| seq), Some(32));

    let rebuilt = SqliteDatabase::open(fixture.dir.path().join("rebuilt.sqlite")).unwrap();
    register_root(&rebuilt, fixture.root, fixture.dir.path());
    rebuilt.configure_library_control(Arc::new(fixture.fresh_plane()));
    LibraryProjectionPort::project_library_commits(&rebuilt, fixture.root, &replay).unwrap();
    compare_projection(&fixture, &incremental, &rebuilt);

    let rows = LibraryProjectionPort::read_recovery_records(&rebuilt, fixture.root).unwrap();
    let key = serde_json::to_string(
        &fixture
            .favorite_envelope(id, true)
            .record()
            .object_key()
            .unwrap(),
    )
    .unwrap();
    assert!(!record_map(&rows).contains_key(&key));
    assert!(!fixture.disk_path(&live_relative).exists());
    assert!(!fixture.disk_path(&fixture.tombstone_path(id)).exists());
}

#[test]
fn compaction_after_tombstone_keeps_incremental_and_rebuilt_sqlite_equal() {
    let fixture = new_fixture();
    let incremental = SqliteDatabase::open(fixture.dir.path().join("incremental.sqlite")).unwrap();
    register_root(&incremental, fixture.root, fixture.dir.path());
    let id = Uuid::from_u128(0x881);
    project_commit(&fixture, &incremental, &fixture.tombstone_batch(1, id));
    project_commit(&fixture, &incremental, &fixture.favorite_batch(2, id, true));
    for index in 0..30u128 {
        let filler = Uuid::from_u128(0xa00 + index);
        project_commit(
            &fixture,
            &incremental,
            &fixture.favorite_batch(10 + index, filler, true),
        );
    }
    let replay = LibraryDurabilityPort::recover(&fixture.fresh_plane(), fixture.root).unwrap();
    assert!(replay.commits.is_empty());
    assert_eq!(replay.head().map(|(seq, _)| seq), Some(32));

    let rebuilt = SqliteDatabase::open(fixture.dir.path().join("rebuilt.sqlite")).unwrap();
    register_root(&rebuilt, fixture.root, fixture.dir.path());
    rebuilt.configure_library_control(Arc::new(fixture.fresh_plane()));
    LibraryProjectionPort::project_library_commits(&rebuilt, fixture.root, &replay).unwrap();
    compare_projection(&fixture, &incremental, &rebuilt);

    let key = serde_json::to_string(
        &fixture
            .favorite_envelope(id, true)
            .record()
            .object_key()
            .unwrap(),
    )
    .unwrap();
    for database in [&incremental, &rebuilt] {
        let rows = LibraryProjectionPort::read_recovery_records(database, fixture.root).unwrap();
        let records = record_map(&rows);
        assert!(records[&key].record().is_tombstone());
    }
}

struct ToggleProjection<'a> {
    inner: &'a SqliteDatabase,
    fail: AtomicBool,
}

impl LibraryProjectionVerifiedPort for ToggleProjection<'_> {
    fn project_verified_library_suffix(
        &self,
        root: LibraryRootId,
        replay: &LibraryReplay,
    ) -> Result<(), Error> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::unavailable("test projection", "injected failure"));
        }
        self.inner.project_verified_library_suffix(root, replay)
    }

    fn project_verified_library_commit(
        &self,
        root: LibraryRootId,
        commit: &LibraryCommit,
    ) -> Result<bool, Error> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::unavailable("test projection", "injected failure"));
        }
        self.inner.project_verified_library_commit(root, commit)
    }
}

impl LibraryProjectionPort for ToggleProjection<'_> {
    fn projection_status(
        &self,
        root: LibraryRootId,
    ) -> Result<echo_core::domain::library::durability::LibraryProjectionStatus, Error> {
        self.inner.projection_status(root)
    }

    fn read_recovery_records(&self, root: LibraryRootId) -> Result<LibraryRecoveryRecords, Error> {
        self.inner.read_recovery_records(root)
    }

    fn project_library_commits(
        &self,
        root: LibraryRootId,
        replay: &LibraryReplay,
    ) -> Result<(), Error> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(Error::unavailable("test projection", "injected failure"));
        }
        self.inner.project_library_commits(root, replay)
    }
}

#[test]
fn removal_projection_failure_reports_saved_pending_projection_with_identity() {
    let fixture = new_fixture();
    let db_path = fixture.dir.path().join("state.sqlite");
    let database = SqliteDatabase::open(&db_path).unwrap();
    register_root(&database, fixture.root, fixture.dir.path());
    let id = Uuid::from_u128(0x891);
    project_commit(&fixture, &database, &fixture.favorite_batch(1, id, true));
    let relative = fixture.favorite_path(id);
    let batch = fixture.removal_batch(2, vec![fixture.removal_for(id, &relative)]);
    let projection = ToggleProjection {
        inner: &database,
        fail: AtomicBool::new(true),
    };
    let error = commit_then_project(&fixture.plane, fixture.root, &batch, |commit| {
        projection
            .project_verified_library_commit(fixture.root, commit)
            .map(|_| ())
    })
    .unwrap_err();
    assert_eq!(error.code(), "library_saved_pending_projection");
    let Error::LibrarySavedPending {
        operation, stage, ..
    } = &error
    else {
        panic!("expected saved pending projection");
    };
    assert_eq!(*stage, LibraryPersistenceStage::Projection);
    assert_eq!(operation.as_uuid(), batch.operation_id);
    assert!(!fixture.disk_path(&relative).exists());
    let rows = LibraryProjectionPort::read_recovery_records(&database, fixture.root).unwrap();
    let key = serde_json::to_string(
        &fixture
            .favorite_envelope(id, true)
            .record()
            .object_key()
            .unwrap(),
    )
    .unwrap();
    assert!(record_map(&rows).contains_key(&key));
}

#[test]
fn removal_projection_retry_removes_retained_sqlite_rows_idempotently() {
    let fixture = new_fixture();
    let db_path = fixture.dir.path().join("state.sqlite");
    let database = SqliteDatabase::open(&db_path).unwrap();
    register_root(&database, fixture.root, fixture.dir.path());
    let id = Uuid::from_u128(0x8a1);
    project_commit(&fixture, &database, &fixture.favorite_batch(1, id, true));
    let relative = fixture.favorite_path(id);
    let batch = fixture.removal_batch(2, vec![fixture.removal_for(id, &relative)]);
    let projection = ToggleProjection {
        inner: &database,
        fail: AtomicBool::new(true),
    };
    let error = commit_then_project(&fixture.plane, fixture.root, &batch, |commit| {
        projection
            .project_verified_library_commit(fixture.root, commit)
            .map(|_| ())
    })
    .unwrap_err();
    let Error::LibrarySavedPending { operation, .. } = error else {
        panic!("expected saved pending projection");
    };
    projection.fail.store(false, Ordering::SeqCst);
    let retry = RetryLibraryOperation::new(&fixture.plane, &projection);
    retry.execute(fixture.root, operation).unwrap();
    retry.execute(fixture.root, operation).unwrap();

    let rows = LibraryProjectionPort::read_recovery_records(&database, fixture.root).unwrap();
    let key = serde_json::to_string(
        &fixture
            .favorite_envelope(id, true)
            .record()
            .object_key()
            .unwrap(),
    )
    .unwrap();
    assert!(!record_map(&rows).contains_key(&key));
    assert!(!fixture.disk_path(&relative).exists());

    let connection = rusqlite::Connection::open(&db_path).unwrap();
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM library_applied_operations WHERE library_root_uuid=?1 AND operation_uuid=?2",
            params![fixture.root.to_string(), operation.as_uuid().to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
}
