//! End-to-end maintenance preservation, tombstone retirement and continuation.

mod maintenance_support;

use echo_core::application::ports::{
    LibraryDurabilityPort, MaintenanceCleanupPort, PlaylistRepository, SongRepository,
};
use echo_core::domain::ids::{LibraryRootId, PlaylistId, PlaylistItemId, SongId};
use echo_core::domain::library::durability::{
    fold_replay_records, fold_replay_states, RecordRemoval,
};
use echo_core::domain::library::maintenance_config::MaintenanceConfig;
use echo_core::domain::library::{
    PortableRecord, PortableRecordEnvelope, RecordKind, SnapshotOrphanCollection,
};
use echo_core::domain::object_store::cleanup::{
    plan_tombstone_removals, RemovalInventory, SyncStateVerifier,
};
use echo_core::error::Error;
use echo_core::infrastructure::filesystem::MaintenanceLogger;
use maintenance_support as support;
use maintenance_support::{set_age_days, snapshot_files, Fixture};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

struct Tamper {
    inner: echo_core::infrastructure::filesystem::RootControlPlane,
    path: std::path::PathBuf,
    tampered: AtomicBool,
}
impl MaintenanceCleanupPort for Tamper {
    fn collect_checkpoint_orphans(
        &self,
        root: LibraryRootId,
    ) -> Result<SnapshotOrphanCollection, Error> {
        self.inner.collect_checkpoint_orphans(root)
    }
    fn removal_inventory(&self, root: LibraryRootId) -> Result<RemovalInventory, Error> {
        let inventory = self.inner.removal_inventory(root)?;
        if !inventory.tombstones.is_empty()
            && !self
                .tampered
                .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            let mut bytes = std::fs::read(&self.path).unwrap();
            bytes.extend_from_slice(b" ");
            std::fs::write(&self.path, &bytes).unwrap();
        }
        Ok(inventory)
    }
}

fn tombstone_removal_plan(
    fixture: &Fixture,
    config: &MaintenanceConfig,
    sync_state: &SyncStateVerifier,
) -> Vec<RecordRemoval> {
    let inventory =
        MaintenanceCleanupPort::removal_inventory(&fixture.plane, fixture.root).unwrap();
    plan_tombstone_removals(
        &inventory.tombstones,
        config.tombstone_retention_days,
        std::time::SystemTime::now(),
        sync_state,
    )
    .items
    .into_iter()
    .map(|item| item.removal)
    .collect()
}

#[test]
fn retiring_superseded_live_record_file_keeps_tombstone_file_and_index() {
    let fixture = Fixture::new();
    let id = Uuid::from_u128(0x8010);
    fixture.commit_and_project(&fixture.batch(1, vec![support::favorite_envelope(id, true)]));
    fixture.commit_and_project(&fixture.batch(2, vec![support::tombstone_envelope(id, 0)]));
    let live_path = fixture.favorite_path(id);
    let tombstone_path = fixture.tombstone_path(id);
    let removal = support::removal_for(&fixture, RecordKind::Favorite, None, id, &live_path);
    let mut batch = support::empty_removal_batch(&fixture, 3);
    batch.record_removals = vec![removal];
    fixture.commit_and_project(&batch);

    assert!(!fixture.path(&live_path).exists());
    assert!(fixture.path(&tombstone_path).is_file());
    let index = support::checkpoint_index(&fixture);
    assert!(!index.contains_key(&live_path));
    assert!(index.contains_key(&tombstone_path));
    let replay = fixture.replay();
    let folded = fold_replay_records(&replay, None).unwrap();
    let key = serde_json::to_string(
        &support::favorite_envelope(id, true)
            .record()
            .object_key()
            .unwrap(),
    )
    .unwrap();
    assert!(folded[&key].record().is_tombstone());
}

#[test]
fn superseded_live_removal_survives_compaction_and_strict_recover() {
    let fixture = Fixture::new();
    let id = Uuid::from_u128(0x8020);
    fixture.commit_and_project(&fixture.batch(1, vec![support::favorite_envelope(id, true)]));
    fixture.commit_and_project(&fixture.batch(2, vec![support::tombstone_envelope(id, 0)]));
    let live_path = fixture.favorite_path(id);
    let mut removal = support::empty_removal_batch(&fixture, 3);
    removal.record_removals = vec![support::removal_for(
        &fixture,
        RecordKind::Favorite,
        None,
        id,
        &live_path,
    )];
    fixture.commit_and_project(&removal);
    for index in 0..29u128 {
        let filler = Uuid::from_u128(0x8100 + index);
        fixture.commit_and_project(
            &fixture.batch(10 + index, vec![support::favorite_envelope(filler, true)]),
        );
    }
    let replay = fixture.replay();
    assert!(replay.commits.is_empty(), "32nd commit compacts");
    assert_eq!(replay.head().map(|(seq, _)| seq), Some(32));
    assert!(!fixture.path(&live_path).exists());
    assert!(fixture.path(&fixture.tombstone_path(id)).is_file());
    let folded = fold_replay_records(&replay, None).unwrap();
    let key = serde_json::to_string(
        &support::favorite_envelope(id, true)
            .record()
            .object_key()
            .unwrap(),
    )
    .unwrap();
    assert!(folded[&key].record().is_tombstone());
    assert!(!support::checkpoint_index(&fixture).contains_key(&live_path));
}

#[test]
fn eligible_confirmed_tombstone_is_retired_via_durable_commit() {
    let fixture = Fixture::new();
    let id = Uuid::from_u128(0x8030);
    fixture.commit_and_project(&fixture.batch(1, vec![support::favorite_envelope(id, true)]));
    fixture.commit_and_project(&fixture.batch(2, vec![support::tombstone_envelope(id, 5)]));
    let tombstone_path = fixture.tombstone_path(id);
    set_age_days(&fixture.path(&tombstone_path), 40);
    let config = MaintenanceConfig::default();
    let report = fixture
        .run_maintenance(&config, support::recording_sync(5), None)
        .unwrap();
    let cleanup = report.tombstone_cleanup.as_ref().unwrap();
    assert_eq!(cleanup.deleted_count, 1);
    assert!(cleanup.space_saved > 0);
    assert!(!fixture.path(&tombstone_path).exists());
    assert!(!support::checkpoint_index(&fixture).contains_key(&tombstone_path));
    let replay = fixture.replay();
    let key = serde_json::to_string(
        &support::favorite_envelope(id, true)
            .record()
            .object_key()
            .unwrap(),
    )
    .unwrap();
    assert!(!fold_replay_records(&replay, None)
        .unwrap()
        .contains_key(&key));
}

#[test]
fn standalone_synced_tombstone_past_retention_is_retired() {
    let fixture = Fixture::new();
    let id = Uuid::from_u128(0x8040);
    fixture.commit_and_project(&fixture.batch(1, vec![support::favorite_envelope(id, true)]));
    fixture.commit_and_project(&fixture.batch(2, vec![support::tombstone_envelope(id, 0)]));
    let tombstone_path = fixture.tombstone_path(id);
    set_age_days(&fixture.path(&tombstone_path), 40);
    let config = MaintenanceConfig {
        tombstone_retention_days: 7,
        ..MaintenanceConfig::default()
    };
    let report = fixture
        .run_maintenance(&config, SyncStateVerifier::standalone(), None)
        .unwrap();
    assert_eq!(report.tombstone_cleanup.as_ref().unwrap().deleted_count, 1);
    assert!(!fixture.path(&tombstone_path).exists());
}

#[test]
fn tombstone_removal_rejects_when_disk_bytes_change_after_planning() {
    let fixture = Fixture::new();
    let id = Uuid::from_u128(0x8050);
    fixture.commit_and_project(&fixture.batch(1, vec![support::favorite_envelope(id, true)]));
    fixture.commit_and_project(&fixture.batch(2, vec![support::tombstone_envelope(id, 0)]));
    let tombstone_path = fixture.tombstone_path(id);
    set_age_days(&fixture.path(&tombstone_path), 40);
    let config = MaintenanceConfig::default();
    let removals = tombstone_removal_plan(&fixture, &config, &SyncStateVerifier::standalone());
    assert_eq!(removals.len(), 1);
    let index_before = support::checkpoint_index(&fixture);
    let mut bytes = std::fs::read(fixture.path(&tombstone_path)).unwrap();
    bytes.extend_from_slice(b" ");
    std::fs::write(fixture.path(&tombstone_path), &bytes).unwrap();
    let mut batch = support::empty_removal_batch(&fixture, 3);
    batch.record_removals = removals;
    let error = LibraryDurabilityPort::commit(&fixture.plane, fixture.root, &batch).unwrap_err();
    assert_eq!(error.code(), "conflict");
    assert_eq!(std::fs::read(fixture.path(&tombstone_path)).unwrap(), bytes);
    assert_eq!(support::checkpoint_index(&fixture), index_before);
}

#[test]
fn maintenance_tombstone_phase_surfaces_conflict_and_preserves_bytes() {
    let fixture = Fixture::new();
    let id = Uuid::from_u128(0x8060);
    fixture.commit_and_project(&fixture.batch(1, vec![support::favorite_envelope(id, true)]));
    fixture.commit_and_project(&fixture.batch(2, vec![support::tombstone_envelope(id, 0)]));
    let tombstone_path = fixture.tombstone_path(id);
    set_age_days(&fixture.path(&tombstone_path), 40);

    let original_len = std::fs::read(fixture.path(&tombstone_path)).unwrap().len();
    let index_before = support::checkpoint_index(&fixture);
    let config = MaintenanceConfig::default();
    let logger = MaintenanceLogger::new(fixture.dir.path().join("reports")).unwrap();
    let cleanup = Tamper {
        inner: fixture.fresh_plane(),
        path: fixture.path(&tombstone_path),
        tampered: AtomicBool::new(false),
    };
    let error = echo_core::application::maintenance::MaintenanceService::with_sync_state(
        fixture.root,
        &config,
        &fixture.plane,
        &cleanup,
        &fixture.database,
        Some(&logger),
        SyncStateVerifier::standalone(),
    )
    .run_maintenance()
    .unwrap_err();
    assert_eq!(error.code(), "conflict");
    assert_eq!(
        std::fs::read(fixture.path(&tombstone_path)).unwrap().len(),
        original_len + 1
    );
    assert_eq!(support::checkpoint_index(&fixture), index_before);
    let persisted = logger.latest_report().unwrap().unwrap();
    assert!(persisted.tombstone_cleanup.is_none());
}

#[test]
fn maintenance_does_not_touch_legacy_untyped_tombstone_path_files() {
    let fixture = Fixture::new();
    let id = Uuid::from_u128(0x8070);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![support::song_envelope(Uuid::from_u128(0x8071), "song", 1)],
    ));
    let legacy = fixture.legacy_tombstone_path(id);
    let target = fixture.path(&legacy);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    let record = PortableRecord::Tombstone(echo_core::domain::library::TombstoneRecord {
        object_uuid: id,
        deleted_kind: RecordKind::Favorite,
        revision: echo_core::domain::ids::Revision::INITIAL,
        updated_by_device_id: echo_core::domain::library::DeviceId::new(),
        hlc: support::hlc(),
    });
    let bytes = serde_json::to_vec(&record).unwrap();
    std::fs::write(&target, &bytes).unwrap();
    set_age_days(&target, 400);
    let before = snapshot_files(fixture.dir.path(), "echo/records");
    let config = MaintenanceConfig {
        tombstone_retention_days: 7,
        ..MaintenanceConfig::default()
    };
    let report = fixture
        .run_maintenance(&config, SyncStateVerifier::standalone(), None)
        .unwrap();
    assert_eq!(report.tombstone_cleanup.as_ref().unwrap().deleted_count, 0);
    assert_eq!(std::fs::read(&target).unwrap(), bytes);
    assert_eq!(snapshot_files(fixture.dir.path(), "echo/records"), before);
}

#[test]
fn maintenance_preserves_unindexed_legacy_records_and_untyped_tombstone_files() {
    let fixture = Fixture::new();
    let record_id = Uuid::from_u128(0x8080);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![support::song_envelope(Uuid::from_u128(0x8081), "song", 1)],
    ));
    let legacy_record = format!(
        "echo/records/favorites/{}/{}.json",
        &record_id.to_string()[..2],
        record_id
    );
    let target = fixture.path(&legacy_record);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    let bytes = serde_json::to_vec(&PortableRecord::Favorite(
        echo_core::domain::library::FavoriteRecord {
            song_uuid: Uuid::from_u128(0x8082),
            revision: echo_core::domain::ids::Revision::INITIAL,
            updated_by_device_id: echo_core::domain::library::DeviceId::new(),
            hlc: support::hlc(),
            is_favorite: true,
            favorited_at: None,
        },
    ))
    .unwrap();
    std::fs::write(&target, &bytes).unwrap();
    set_age_days(&target, 400);
    let before = snapshot_files(fixture.dir.path(), "echo/records");
    let report = fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::standalone(),
            None,
        )
        .unwrap();
    assert_eq!(report.tombstone_cleanup.as_ref().unwrap().deleted_count, 0);
    assert_eq!(snapshot_files(fixture.dir.path(), "echo/records"), before);
    assert!(!support::checkpoint_index(&fixture).contains_key(&legacy_record));
}

#[test]
fn maintenance_never_deletes_revision_zero_or_unfavorited_favorite_records() {
    let fixture = Fixture::new();
    let first = Uuid::from_u128(0x8090);
    let second = Uuid::from_u128(0x8091);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![
            support::favorite_envelope_with_revision(first, false, 0),
            support::favorite_envelope_with_revision(second, false, 5),
        ],
    ));
    let before_records = snapshot_files(fixture.dir.path(), "echo/records");
    let before_index = support::checkpoint_index(&fixture);
    let before_chunks = snapshot_files(fixture.dir.path(), "echo/state");
    let report = fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::unknown(),
            None,
        )
        .unwrap();
    let quality = report.records_quality.as_ref().unwrap();
    assert_eq!(quality.total_favorites, 2);
    assert_eq!(quality.unfavorited_favorites, 2);
    assert_eq!(
        snapshot_files(fixture.dir.path(), "echo/records"),
        before_records
    );
    assert_eq!(support::checkpoint_index(&fixture), before_index);
    assert_eq!(
        snapshot_files(fixture.dir.path(), "echo/state"),
        before_chunks
    );
    assert_eq!(fixture.replay().commits.len(), 1);
}

#[test]
fn maintenance_report_records_quality_counts_false_favorites_without_deletion() {
    let fixture = Fixture::new();
    let liked = Uuid::from_u128(0x80a0);
    let unliked = Uuid::from_u128(0x80a1);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![
            support::favorite_envelope(liked, true),
            support::favorite_envelope(unliked, false),
        ],
    ));
    let report = fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::unknown(),
            None,
        )
        .unwrap();
    let quality = report.records_quality.as_ref().unwrap();
    assert_eq!(quality.total_favorites, 2);
    assert_eq!(quality.unfavorited_favorites, 1);
    assert!(fixture.path(&fixture.favorite_path(liked)).is_file());
    assert!(fixture.path(&fixture.favorite_path(unliked)).is_file());
}

#[test]
fn explicit_false_favorite_survives_maintenance_and_corrects_stale_sqlite_true_on_continuation() {
    let fixture = Fixture::new();
    let song = Uuid::from_u128(0x80b0);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![
            support::song_envelope(song, "song", 1),
            support::favorite_envelope(song, true),
        ],
    ));
    let stored = SongRepository::by_id(&fixture.database, SongId::from_uuid(song))
        .unwrap()
        .unwrap();
    assert!(stored.favorite());
    fixture.commit_only(&fixture.batch(
        2,
        vec![support::favorite_envelope_with_revision(song, false, 2)],
    ));
    let false_relative = fixture.favorite_path(song);
    let bytes = std::fs::read(fixture.path(&false_relative)).unwrap();
    fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::unknown(),
            None,
        )
        .unwrap();
    assert_eq!(std::fs::read(fixture.path(&false_relative)).unwrap(), bytes);
    let _ = fixture.continue_library();
    let stored = SongRepository::by_id(&fixture.database, SongId::from_uuid(song))
        .unwrap()
        .unwrap();
    assert!(!stored.favorite());
    assert_eq!(std::fs::read(fixture.path(&false_relative)).unwrap(), bytes);
}

#[test]
fn maintenance_never_infers_added_at_from_hlc_wall_secs_or_mtime() {
    let fixture = Fixture::new();
    let song = Uuid::from_u128(0x80c0);
    let playlist = Uuid::from_u128(0x80c1);
    let none = Uuid::from_u128(0x80c2);
    let zero = Uuid::from_u128(0x80c3);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![
            support::song_envelope(song, "song", 1),
            support::playlist_envelope(playlist, "list"),
            support::playlist_item_envelope(none, playlist, song, 0, None, 1_700_000_000),
            support::playlist_item_envelope(zero, playlist, song, 1, Some(0), 1),
        ],
    ));
    let target = fixture.path(&fixture.item_path(none));
    set_age_days(&target, 400);
    let before = snapshot_files(fixture.dir.path(), "echo/records");
    let index_before = support::checkpoint_index(&fixture);
    let report = fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::unknown(),
            None,
        )
        .unwrap();
    let quality = report.records_quality.as_ref().unwrap();
    assert_eq!(quality.total_playlist_items, 2);
    assert_eq!(quality.missing_added_at, 2);
    assert_eq!(snapshot_files(fixture.dir.path(), "echo/records"), before);
    assert_eq!(support::checkpoint_index(&fixture), index_before);
    let replay = fixture.replay();
    let records: Vec<_> = replay
        .commits
        .iter()
        .flat_map(|commit| &commit.batch.records)
        .filter_map(|envelope| match envelope.record() {
            PortableRecord::PlaylistItem(item) => Some(item.clone()),
            _ => None,
        })
        .collect();
    assert!(records
        .iter()
        .all(|item| item.added_at.is_none() || item.added_at == Some(0)));
    assert_eq!(fixture.replay().commits.len(), 1);
}

#[test]
fn records_quality_reports_missing_added_at_count_without_rewriting_bytes() {
    let fixture = Fixture::new();
    let song = Uuid::from_u128(0x80d0);
    let playlist = Uuid::from_u128(0x80d1);
    let item = Uuid::from_u128(0x80d2);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![
            support::song_envelope(song, "song", 1),
            support::playlist_envelope(playlist, "list"),
            support::playlist_item_envelope(item, playlist, song, 0, None, 1_700_000_000),
        ],
    ));
    let bytes = std::fs::read(fixture.path(&fixture.item_path(item))).unwrap();
    let report = fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::unknown(),
            None,
        )
        .unwrap();
    assert_eq!(report.records_quality.as_ref().unwrap().missing_added_at, 1);
    assert_eq!(
        std::fs::read(fixture.path(&fixture.item_path(item))).unwrap(),
        bytes
    );
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains("1000"));
}

#[test]
fn maintenance_preserves_known_nonzero_added_at_across_two_runs() {
    let fixture = Fixture::new();
    let song = Uuid::from_u128(0x80e0);
    let playlist = Uuid::from_u128(0x80e1);
    let known = Uuid::from_u128(0x80e2);
    let missing = Uuid::from_u128(0x80e3);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![
            support::song_envelope(song, "song", 1),
            support::playlist_envelope(playlist, "list"),
            support::playlist_item_envelope(known, playlist, song, 0, Some(1_700_000_000_000), 1),
            support::playlist_item_envelope(missing, playlist, song, 1, None, 1),
        ],
    ));
    let before = snapshot_files(fixture.dir.path(), "echo/records");
    let first = fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::unknown(),
            None,
        )
        .unwrap();
    let second = fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::unknown(),
            None,
        )
        .unwrap();
    assert_eq!(first.records_quality, second.records_quality);
    assert_eq!(snapshot_files(fixture.dir.path(), "echo/records"), before);
    let text = std::fs::read_to_string(fixture.path(&fixture.item_path(known))).unwrap();
    assert!(text.contains("1700000000000"));
    assert_eq!(fixture.replay().commits.len(), 1);
}

#[test]
fn records_quality_phase_leaves_record_and_index_checkpoint_bytes_identical() {
    let fixture = Fixture::new();
    let song = Uuid::from_u128(0x80f0);
    let playlist = Uuid::from_u128(0x80f1);
    let item = Uuid::from_u128(0x80f2);
    let favorite = Uuid::from_u128(0x80f3);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![
            support::song_envelope(song, "song", 1),
            support::playlist_envelope(playlist, "list"),
            support::playlist_item_envelope(item, playlist, song, 0, None, 1),
            support::favorite_envelope(favorite, false),
        ],
    ));
    let legacy_song = Uuid::from_u128(0x80f4);
    let legacy = format!(
        "echo/records/songs/{}/{}.json",
        &legacy_song.to_string()[..2],
        legacy_song
    );
    let legacy_target = fixture.path(&legacy);
    std::fs::create_dir_all(legacy_target.parent().unwrap()).unwrap();
    let legacy_bytes =
        serde_json::to_vec(&support::song_envelope(legacy_song, "legacy", 1).into_record())
            .unwrap();
    std::fs::write(&legacy_target, &legacy_bytes).unwrap();
    let records_before = snapshot_files(fixture.dir.path(), "echo/records");
    let state_before = snapshot_files(fixture.dir.path(), "echo/state");
    let continuation_before = fixture.continue_library();
    fixture
        .run_maintenance(
            &MaintenanceConfig::default(),
            SyncStateVerifier::unknown(),
            None,
        )
        .unwrap();
    let continuation_after = fixture.continue_library();
    assert_eq!(
        continuation_before.projection,
        continuation_after.projection
    );
    assert_eq!(
        snapshot_files(fixture.dir.path(), "echo/records"),
        records_before
    );
    assert_eq!(
        snapshot_files(fixture.dir.path(), "echo/state"),
        state_before
    );
}

#[test]
fn continuation_after_maintenance_removals_is_idempotent_and_preserves_uuids() {
    let fixture = Fixture::new();
    let song = Uuid::from_u128(0x8110);
    let playlist = Uuid::from_u128(0x8111);
    let item = Uuid::from_u128(0x8112);
    let favorite_false = Uuid::from_u128(0x8113);
    let retired = Uuid::from_u128(0x8114);
    let device = Uuid::from_u128(0x8115);
    fixture.commit_and_project(&fixture.batch(
        1,
        vec![
            support::song_envelope(song, "song", 1),
            support::playlist_envelope(playlist, "list"),
            support::playlist_item_envelope(item, playlist, song, 0, Some(1234), 1),
            support::favorite_envelope(favorite_false, false),
            support::favorite_envelope(retired, true),
            PortableRecordEnvelope::new(
                PortableRecord::PlayStats(echo_core::domain::library::PlayStatsRecord {
                    song_uuid: song,
                    revision: echo_core::domain::ids::Revision::INITIAL,
                    updated_by_device_id: echo_core::domain::library::DeviceId::new(),
                    hlc: support::hlc(),
                    by_device: std::collections::BTreeMap::from([(device, 4)]),
                }),
                None,
            )
            .unwrap(),
        ],
    ));
    fixture.commit_and_project(&fixture.batch(2, vec![support::tombstone_envelope(retired, 0)]));
    let tombstone_path = fixture.tombstone_path(retired);
    set_age_days(&fixture.path(&tombstone_path), 40);
    fixture.continue_library();
    let config = MaintenanceConfig {
        tombstone_retention_days: 7,
        ..MaintenanceConfig::default()
    };
    let report = fixture
        .run_maintenance(&config, SyncStateVerifier::standalone(), None)
        .unwrap();
    assert_eq!(report.tombstone_cleanup.as_ref().unwrap().deleted_count, 1);

    let first = fixture.continue_library();
    let second = fixture.continue_library();
    assert_eq!(first.projection, second.projection);
    let stored_song = SongRepository::by_id(&fixture.database, SongId::from_uuid(song))
        .unwrap()
        .unwrap();
    assert_eq!(stored_song.id(), SongId::from_uuid(song));
    assert!(!stored_song.favorite());
    assert_eq!(stored_song.play_count().as_u64(), 4);
    let playlist_id = PlaylistId::from_uuid(playlist);
    assert_eq!(
        PlaylistRepository::name(&fixture.database, playlist_id)
            .unwrap()
            .as_deref(),
        Some("list")
    );
    let members = PlaylistRepository::members(&fixture.database, playlist_id).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].id(), PlaylistItemId::from_uuid(item));
    assert_eq!(members[0].position(), 0);
    let connection = rusqlite::Connection::open(fixture.dir.path().join("state.sqlite")).unwrap();
    let added_at: Option<u64> = connection
        .query_row(
            "SELECT added_at FROM playlist_songs WHERE playlist_uuid=?1",
            [playlist_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(added_at, Some(1234));
    let replay = fixture.replay();
    let states = fold_replay_states(&replay, None).unwrap();
    assert!(states
        .values()
        .all(|state| state.kind != echo_core::domain::library::durability::StateKind::Pending));
}

// Silence unused helper warning when tests are filtered.
#[allow(dead_code)]
fn _unused(fixture: &Fixture) -> Result<RemovalInventory, Error> {
    MaintenanceCleanupPort::removal_inventory(&fixture.plane, fixture.root)
}
