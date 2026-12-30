//! Checkpoint chunk orphan collection through the real maintenance port.

mod maintenance_support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

use echo_core::application::maintenance::MaintenanceService;
use echo_core::application::ports::{LibraryWriteSessionPort, MaintenanceCleanupPort};
use echo_core::domain::ids::LibraryRootId;
use echo_core::domain::library::maintenance_config::MaintenanceConfig;
use echo_core::domain::library::{
    LibraryManifest, PortableRecord, PortableRecordEnvelope, RecordKind, SnapshotOrphanCollection,
    TombstoneRecord,
};
use echo_core::domain::object_store::cleanup::{RemovalInventory, SyncStateVerifier};
use echo_core::error::Error;
use echo_core::infrastructure::filesystem::RootControlPlane;
use maintenance_support as support;
use maintenance_support::{set_age_days, snapshot_files, Fixture};
use uuid::Uuid;

fn library_with_materialized_root() -> Fixture {
    let fixture = Fixture::new();
    fixture.commit_only(&fixture.batch(
        1,
        vec![support::favorite_envelope(Uuid::from_u128(0xa001), true)],
    ));
    fixture
}

fn library_with_both_roots() -> Fixture {
    let fixture = Fixture::new();
    for index in 0..32u128 {
        fixture.commit_only(&fixture.batch(
            100 + index,
            vec![support::favorite_envelope(
                Uuid::from_u128(0xa100 + index),
                true,
            )],
        ));
    }
    assert!(fixture
        .path("echo/state/coverage-checkpoint.json")
        .is_file());
    fixture
}

fn root_digests(fixture: &Fixture) -> (BTreeSet<String>, BTreeSet<String>) {
    let materialized: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.path("echo/state/materialized-checkpoint.json")).unwrap(),
    )
    .unwrap();
    let coverage: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.path("echo/state/coverage-checkpoint.json")).unwrap(),
    )
    .unwrap();
    let mut materialized_digests = BTreeSet::new();
    for digest in materialized["files_snapshot"]["shards"]
        .as_object()
        .unwrap()
        .values()
    {
        materialized_digests.insert(digest.as_str().unwrap().to_owned());
    }
    let mut coverage_digests = BTreeSet::new();
    for key in ["record_snapshot", "state_snapshot", "resource_snapshot"] {
        if let Some(shards) = coverage[key]["shards"].as_object() {
            for digest in shards.values() {
                coverage_digests.insert(digest.as_str().unwrap().to_owned());
            }
        }
    }
    (materialized_digests, coverage_digests)
}

fn write_chunk(fixture: &Fixture, content: &str) -> String {
    let digest = blake3::hash(content.as_bytes()).to_hex().to_string();
    let path = fixture.path(&format!("echo/state/checkpoint-chunks/{digest}.json"));
    std::fs::write(&path, content).unwrap();
    digest
}

fn chunk_file_names(fixture: &Fixture) -> BTreeMap<String, Vec<u8>> {
    snapshot_files(fixture.dir.path(), "echo/state/checkpoint-chunks")
}

struct FakeCleanup {
    collect_calls: std::sync::atomic::AtomicUsize,
    fail: AtomicBool,
    summary: SnapshotOrphanCollection,
}

impl MaintenanceCleanupPort for FakeCleanup {
    fn collect_checkpoint_orphans(
        &self,
        _root: LibraryRootId,
    ) -> Result<SnapshotOrphanCollection, Error> {
        self.collect_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            Err(Error::unavailable("checkpoint cleanup", "injected failure"))
        } else {
            Ok(self.summary)
        }
    }

    fn removal_inventory(&self, _root: LibraryRootId) -> Result<RemovalInventory, Error> {
        Ok(RemovalInventory::default())
    }
}

#[test]
fn maintenance_checkpoint_gc_calls_port_and_maps_report() {
    let fixture = Fixture::new();
    let cleanup = FakeCleanup {
        collect_calls: std::sync::atomic::AtomicUsize::new(0),
        fail: AtomicBool::new(false),
        summary: SnapshotOrphanCollection {
            deleted_count: 7,
            space_saved: 1234,
        },
    };
    let config = MaintenanceConfig::default();
    let report = MaintenanceService::new(
        fixture.root,
        &config,
        &fixture.plane,
        &cleanup,
        &fixture.database,
        None,
    )
    .run_maintenance()
    .unwrap();
    let checkpoint = report.checkpoint_cleanup.as_ref().unwrap();
    assert_eq!(checkpoint.operation, "checkpoint_orphan_cleanup");
    assert_eq!(checkpoint.deleted_count, 7);
    assert_eq!(checkpoint.space_saved, 1234);
    assert_eq!(report.total_space_saved, 1234);
    assert_eq!(cleanup.collect_calls.load(Ordering::SeqCst), 1);

    cleanup.fail.store(true, Ordering::SeqCst);
    let error = MaintenanceService::new(
        fixture.root,
        &config,
        &fixture.plane,
        &cleanup,
        &fixture.database,
        None,
    )
    .run_maintenance()
    .unwrap_err();
    assert_eq!(error.code(), "unavailable");
    assert_eq!(cleanup.collect_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn snapshot_gc_never_removes_leaves_referenced_by_materialized_only_or_coverage_only() {
    let fixture = library_with_both_roots();
    let (materialized, coverage) = root_digests(&fixture);
    assert!(!materialized.is_empty());
    assert!(!coverage.is_empty());
    for path in snapshot_files(fixture.dir.path(), "echo/state/checkpoint-chunks").keys() {
        set_age_days(&fixture.path(path), 3);
    }
    let config = MaintenanceConfig {
        checkpoint_orphan_min_age_hours: 1,
        ..MaintenanceConfig::default()
    };
    fixture
        .run_maintenance(&config, SyncStateVerifier::unknown(), None)
        .unwrap();
    for digest in materialized.iter().chain(coverage.iter()) {
        assert!(fixture
            .path(&format!("echo/state/checkpoint-chunks/{digest}.json"))
            .is_file());
    }
    fixture.replay();
}

#[test]
fn snapshot_gc_keeps_chunks_old_mtime_referenced_by_both_roots() {
    let fixture = library_with_both_roots();
    let (materialized, coverage) = root_digests(&fixture);
    let both: BTreeSet<String> = materialized.intersection(&coverage).cloned().collect();
    for path in snapshot_files(fixture.dir.path(), "echo/state/checkpoint-chunks").keys() {
        set_age_days(&fixture.path(path), 4);
    }
    MaintenanceCleanupPort::collect_checkpoint_orphans(&fixture.plane, fixture.root).unwrap();
    for digest in materialized
        .iter()
        .chain(coverage.iter())
        .chain(both.iter())
    {
        assert!(fixture
            .path(&format!("echo/state/checkpoint-chunks/{digest}.json"))
            .is_file());
    }
}

#[test]
fn snapshot_gc_removes_only_unreferenced_digest_verified_leaves_and_reports_exact_stats() {
    let fixture = library_with_both_roots();
    let (materialized, coverage) = root_digests(&fixture);
    let before = chunk_file_names(&fixture);
    let first_content = "unreferenced-one";
    let second_content = "unreferenced-two-longer";
    let first = write_chunk(&fixture, first_content);
    let second = write_chunk(&fixture, second_content);
    let expected_bytes = (first_content.len() + second_content.len()) as u64;
    let report = fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::unknown(),
            None,
        )
        .unwrap();
    let cleanup = report.checkpoint_cleanup.as_ref().unwrap();
    assert_eq!(cleanup.deleted_count, 2);
    assert_eq!(cleanup.space_saved, expected_bytes);
    assert_eq!(report.total_space_saved, expected_bytes);
    assert!(!fixture
        .path(&format!("echo/state/checkpoint-chunks/{first}.json"))
        .exists());
    assert!(!fixture
        .path(&format!("echo/state/checkpoint-chunks/{second}.json"))
        .exists());
    for digest in materialized.iter().chain(coverage.iter()) {
        assert!(before.contains_key(&format!("echo/state/checkpoint-chunks/{digest}.json")));
        assert!(fixture
            .path(&format!("echo/state/checkpoint-chunks/{digest}.json"))
            .is_file());
    }
    fixture.replay();
}

#[test]
fn snapshot_gc_corrupt_unreferenced_leaf_aborts_with_zero_deletions() {
    let fixture = library_with_both_roots();
    let invalid_digest = blake3::hash(b"different content").to_hex().to_string();
    std::fs::write(
        fixture.path(&format!(
            "echo/state/checkpoint-chunks/{invalid_digest}.json"
        )),
        "corrupt bytes",
    )
    .unwrap();
    let valid = write_chunk(&fixture, "valid unreferenced");
    let before = chunk_file_names(&fixture);
    let error = MaintenanceCleanupPort::collect_checkpoint_orphans(&fixture.plane, fixture.root)
        .unwrap_err();
    assert_eq!(error.code(), "conflict");
    assert_eq!(chunk_file_names(&fixture), before);
    assert!(fixture
        .path(&format!("echo/state/checkpoint-chunks/{valid}.json"))
        .is_file());
}

#[test]
fn snapshot_gc_unknown_filename_aborts_with_zero_deletions_and_skips_owned_tmp() {
    let fixture = library_with_both_roots();
    let valid = write_chunk(&fixture, "valid unreferenced leaf");
    std::fs::write(
        fixture.path("echo/state/checkpoint-chunks/stray.txt"),
        b"stray",
    )
    .unwrap();
    let before = chunk_file_names(&fixture);
    let error = MaintenanceCleanupPort::collect_checkpoint_orphans(&fixture.plane, fixture.root)
        .unwrap_err();
    assert_eq!(error.code(), "conflict");
    assert_eq!(chunk_file_names(&fixture), before);

    std::fs::remove_file(fixture.path("echo/state/checkpoint-chunks/stray.txt")).unwrap();
    let tmp_digest = "b".repeat(64);
    let tmp_name = format!("{tmp_digest}.tmp-{}", Uuid::new_v4());
    let tmp_path = fixture.path(&format!("echo/state/checkpoint-chunks/{tmp_name}"));
    std::fs::write(&tmp_path, b"owned temporary").unwrap();
    let stats =
        MaintenanceCleanupPort::collect_checkpoint_orphans(&fixture.plane, fixture.root).unwrap();
    assert_eq!(stats.deleted_count, 1);
    assert_eq!(stats.space_saved, "valid unreferenced leaf".len() as u64);
    assert!(tmp_path.is_file());
    assert!(!fixture
        .path(&format!("echo/state/checkpoint-chunks/{valid}.json"))
        .exists());
}

#[test]
fn snapshot_gc_fails_fast_when_write_lock_is_held_by_another_owner() {
    let fixture = library_with_both_roots();
    let holder = RootControlPlane::new(fixture.registry.clone());
    let session = LibraryWriteSessionPort::begin_write(&holder, fixture.root)
        .unwrap()
        .unwrap();
    let before = chunk_file_names(&fixture);
    let error = MaintenanceCleanupPort::collect_checkpoint_orphans(&fixture.plane, fixture.root)
        .unwrap_err();
    assert_eq!(error.code(), "io");
    assert_eq!(chunk_file_names(&fixture), before);
    drop(session);
    MaintenanceCleanupPort::collect_checkpoint_orphans(&fixture.plane, fixture.root).unwrap();
}

#[test]
fn snapshot_gc_handles_single_existing_root_and_both_roots_absent_safely() {
    let fixture = library_with_both_roots();
    let before = chunk_file_names(&fixture);
    std::fs::remove_file(fixture.path("echo/state/materialized-checkpoint.json")).unwrap();
    MaintenanceCleanupPort::collect_checkpoint_orphans(&fixture.plane, fixture.root).unwrap();
    for (path, bytes) in &before {
        assert_eq!(&std::fs::read(fixture.path(path)).unwrap(), bytes);
    }
    let _ = std::fs::remove_file(fixture.path("echo/state/coverage-checkpoint.json"));
    let _ = std::fs::remove_file(fixture.path("echo/state/materialized-checkpoint.json"));
    let stats =
        MaintenanceCleanupPort::collect_checkpoint_orphans(&fixture.plane, fixture.root).unwrap();
    assert_eq!(stats.deleted_count, 0);
    assert_eq!(stats.space_saved, 0);
    assert_eq!(chunk_file_names(&fixture), before);
}

#[test]
fn snapshot_gc_only_scans_checkpoint_chunks_directory() {
    let fixture = library_with_materialized_root();
    let pending = fixture.path("echo/state/pending/old.json");
    let record = fixture.path("echo/records/songs/old.json");
    std::fs::create_dir_all(pending.parent().unwrap()).unwrap();
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    std::fs::write(&pending, b"pending evidence").unwrap();
    std::fs::write(&record, b"record evidence").unwrap();
    set_age_days(&pending, 10);
    set_age_days(&record, 10);
    let unreferenced = write_chunk(&fixture, "orphan chunk");
    MaintenanceCleanupPort::collect_checkpoint_orphans(&fixture.plane, fixture.root).unwrap();
    assert_eq!(std::fs::read(&pending).unwrap(), b"pending evidence");
    assert_eq!(std::fs::read(&record).unwrap(), b"record evidence");
    assert!(!fixture
        .path(&format!("echo/state/checkpoint-chunks/{unreferenced}.json"))
        .exists());
}

#[test]
fn checkpoint_orphan_min_age_hours_deserializes_and_validates_but_never_drives_deletion() {
    fn manifest_json(min_age: Option<u32>) -> serde_json::Value {
        let mut maintenance = serde_json::json!({});
        if let Some(value) = min_age {
            maintenance["checkpoint_orphan_min_age_hours"] = serde_json::json!(value);
        }
        serde_json::json!({
            "format_version": 3,
            "library_id": Uuid::from_u128(1),
            "written_by_app_version": "test",
            "maintenance_config": maintenance
        })
    }
    let default: LibraryManifest = serde_json::from_value(manifest_json(None)).unwrap();
    assert_eq!(
        default.maintenance_config.checkpoint_orphan_min_age_hours,
        24
    );
    assert!(default.maintenance_config.validate().is_ok());
    for value in [1_u32, 720] {
        let manifest: LibraryManifest = serde_json::from_value(manifest_json(Some(value))).unwrap();
        assert_eq!(
            manifest.maintenance_config.checkpoint_orphan_min_age_hours,
            value
        );
        assert!(manifest.maintenance_config.validate().is_ok());

        let fixture = library_with_materialized_root();
        let (materialized, _) = root_digests_or_materialized(&fixture);
        let valid_digest = std::fs::read_dir(fixture.path("echo/state/checkpoint-chunks"))
            .unwrap()
            .flatten()
            .find_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                name.strip_suffix(".json")
                    .filter(|digest| !materialized.contains(*digest))
                    .map(str::to_owned)
            });
        if let Some(digest) = valid_digest {
            set_age_days(
                &fixture.path(&format!("echo/state/checkpoint-chunks/{digest}.json")),
                3,
            );
        }
        let referenced: Vec<_> = materialized
            .iter()
            .map(|digest| format!("echo/state/checkpoint-chunks/{digest}.json"))
            .collect();
        for path in &referenced {
            set_age_days(&fixture.path(path), 3);
        }
        fixture
            .run_maintenance(
                &manifest.maintenance_config,
                SyncStateVerifier::unknown(),
                None,
            )
            .unwrap();
        for path in &referenced {
            assert!(fixture.path(path).is_file());
        }

        let corrupt_digest = blake3::hash(b"other valid bytes").to_hex().to_string();
        std::fs::write(
            fixture.path(&format!(
                "echo/state/checkpoint-chunks/{corrupt_digest}.json"
            )),
            "not matching digest",
        )
        .unwrap();
        let error = fixture
            .run_maintenance(
                &manifest.maintenance_config,
                SyncStateVerifier::unknown(),
                None,
            )
            .unwrap_err();
        assert_eq!(error.code(), "conflict");
        assert!(fixture
            .path(&format!(
                "echo/state/checkpoint-chunks/{corrupt_digest}.json"
            ))
            .is_file());
        for path in &referenced {
            assert!(fixture.path(path).is_file());
        }
    }
}

fn root_digests_or_materialized(fixture: &Fixture) -> (BTreeSet<String>, BTreeSet<String>) {
    let materialized: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.path("echo/state/materialized-checkpoint.json")).unwrap(),
    )
    .unwrap();
    let mut digests = BTreeSet::new();
    for digest in materialized["files_snapshot"]["shards"]
        .as_object()
        .unwrap()
        .values()
    {
        digests.insert(digest.as_str().unwrap().to_owned());
    }
    (digests, BTreeSet::new())
}

#[test]
fn removal_inventory_only_returns_indexed_typed_tombstones_matching_disk() {
    let fixture = Fixture::new();
    let good = Uuid::from_u128(0xb001);
    let tampered = Uuid::from_u128(0xb002);
    let untyped = Uuid::from_u128(0xb003);
    let favorite = Uuid::from_u128(0xb004);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![
            support::favorite_envelope(favorite, true),
            support::tombstone_envelope(good, 0),
            support::tombstone_envelope(tampered, 0),
        ],
    ));
    let tampered_path = fixture.tombstone_path(tampered);
    let mut bytes = std::fs::read(fixture.path(&tampered_path)).unwrap();
    bytes.extend_from_slice(b" ");
    std::fs::write(fixture.path(&tampered_path), &bytes).unwrap();

    let legacy = fixture.legacy_tombstone_path(untyped);
    let legacy_path = fixture.path(&legacy);
    std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    let record = PortableRecord::Tombstone(TombstoneRecord {
        object_uuid: untyped,
        deleted_kind: RecordKind::Favorite,
        revision: echo_core::domain::ids::Revision::INITIAL,
        updated_by_device_id: echo_core::domain::library::DeviceId::new(),
        hlc: support::hlc(),
    });
    std::fs::write(
        &legacy_path,
        serde_json::to_vec(&PortableRecordEnvelope::new(record, None).unwrap()).unwrap(),
    )
    .unwrap();

    let inventory =
        MaintenanceCleanupPort::removal_inventory(&fixture.plane, fixture.root).unwrap();
    assert_eq!(inventory.tombstones.len(), 1);
    let candidate = &inventory.tombstones[0];
    let PortableRecord::Tombstone(tombstone) = candidate.document.record() else {
        panic!("expected tombstone");
    };
    assert_eq!(tombstone.object_uuid, good);
    assert_eq!(candidate.expected_digest, candidate.indexed_digest);
    assert_eq!(
        candidate.byte_length,
        std::fs::metadata(fixture.path(&fixture.tombstone_path(good)))
            .unwrap()
            .len()
    );
}
