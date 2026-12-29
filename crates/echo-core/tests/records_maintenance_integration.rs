//! End-to-end records-quality maintenance on a temporary library.

use std::fs;

use echo_core::application::maintenance::MaintenanceService;
use echo_core::domain::library::maintenance_config::MaintenanceConfig;
use echo_core::domain::library::{PortableRecord, PortableRecordDocument};
use echo_core::infrastructure::filesystem::MaintenanceLogger;
use serde_json::json;
use uuid::Uuid;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end fixture keeps the complete maintenance pipeline visible"
)]
fn maintenance_integrates_records_quality_pipeline() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let song_id = Uuid::from_u128(1);
    let item_id = Uuid::from_u128(2);
    let playlist_id = Uuid::from_u128(3);
    let missing_song_id = Uuid::from_u128(4);
    let device_id = Uuid::from_u128(100);
    let favorites = root.join("records/favorites/ab");
    let items = root.join("records/playlist-items/ab");
    let statistics = root.join("records/play-stats/ab");
    fs::create_dir_all(&favorites).unwrap();
    fs::create_dir_all(&items).unwrap();
    fs::create_dir_all(&statistics).unwrap();

    let favorite_path = favorites.join(format!("{song_id}.json"));
    fs::write(
        &favorite_path,
        serde_json::to_vec(&json!({
            "type": "favorite",
            "song_uuid": song_id,
            "revision": 0,
            "updated_by_device_id": device_id,
            "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
            "is_favorite": false,
            "favorited_at": null
        }))
        .unwrap(),
    )
    .unwrap();
    let item_path = items.join(format!("{item_id}.json"));
    fs::write(
        &item_path,
        serde_json::to_vec(&json!({
            "format_version": 2,
            "record": {
                "type": "playlist_item",
                "item_uuid": item_id,
                "revision": 0,
                "updated_by_device_id": device_id,
                "hlc": {"wall_secs": 1_700_000_100_u64, "counter": 0},
                "playlist_uuid": playlist_id,
                "song_uuid": song_id,
                "position": 0
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        statistics.join(format!("{missing_song_id}.json")),
        serde_json::to_vec(&json!({
            "type": "play_stats",
            "song_uuid": missing_song_id,
            "revision": 0,
            "updated_by_device_id": device_id,
            "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
            "by_device": {}
        }))
        .unwrap(),
    )
    .unwrap();

    let config = MaintenanceConfig::default();
    let logger = MaintenanceLogger::new(root.join("logs")).unwrap();
    let report = MaintenanceService::new(root, &config, Some(&logger))
        .run_maintenance()
        .unwrap();

    assert_eq!(
        report.records_optimization.as_ref().unwrap().deleted_count,
        1
    );
    assert!(!favorite_path.exists());
    assert_eq!(
        report
            .playlist_timestamp_repairs
            .as_ref()
            .unwrap()
            .updated_count,
        1
    );
    let orphans = report.orphan_diagnostics.as_ref().unwrap();
    assert_eq!(orphans.playlist_items, 1);
    assert_eq!(orphans.play_stats, 1);
    assert_eq!(orphans.orphans.len(), 2);

    let document: PortableRecordDocument =
        serde_json::from_str(&fs::read_to_string(item_path).unwrap()).unwrap();
    let PortableRecord::PlaylistItem(item) = document.record() else {
        panic!("expected playlist item");
    };
    assert_eq!(item.added_at, Some(1_700_000_100_000));
    assert_eq!(item.revision.as_u64(), 0);
    assert!(matches!(document, PortableRecordDocument::V2(_)));

    let persisted = logger.latest_report().unwrap().unwrap();
    assert_eq!(
        persisted
            .playlist_timestamp_repairs
            .as_ref()
            .unwrap()
            .updated_count,
        1
    );
    assert_eq!(
        persisted.orphan_diagnostics.as_ref().unwrap().orphans.len(),
        2
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture covers every valid record relationship across repeated runs"
)]
fn valid_library_records_survive_repeated_maintenance() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let song_id = Uuid::from_u128(10);
    let playlist_id = Uuid::from_u128(11);
    let item_id = Uuid::from_u128(12);
    let device_id = Uuid::from_u128(100);
    let records = vec![
        (
            root.join("records/songs/ab/song.json"),
            json!({
                "type": "song",
                "song_uuid": song_id,
                "revision": 1,
                "updated_by_device_id": device_id,
                "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
                "media_path": {"normalized": "media/song.flac"},
                "content_hash": "hash",
                "added_at": 1,
                "title": "Song",
                "artist": "Artist",
                "album": null
            }),
        ),
        (
            root.join("records/playlists/ab/playlist.json"),
            json!({
                "type": "playlist",
                "playlist_uuid": playlist_id,
                "revision": 1,
                "updated_by_device_id": device_id,
                "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
                "display_name": "Playlist",
                "created_at": 1,
                "cover_asset": null
            }),
        ),
        (
            root.join("records/favorites/ab/favorite.json"),
            json!({
                "type": "favorite",
                "song_uuid": song_id,
                "revision": 1,
                "updated_by_device_id": device_id,
                "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
                "is_favorite": true,
                "favorited_at": 1
            }),
        ),
        (
            root.join("records/play-stats/ab/stats.json"),
            json!({
                "type": "play_stats",
                "song_uuid": song_id,
                "revision": 1,
                "updated_by_device_id": device_id,
                "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
                "by_device": {}
            }),
        ),
        (
            root.join("records/playlist-items/ab/item.json"),
            json!({
                "type": "playlist_item",
                "item_uuid": item_id,
                "revision": 1,
                "updated_by_device_id": device_id,
                "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
                "playlist_uuid": playlist_id,
                "song_uuid": song_id,
                "position": 0,
                "added_at": 42
            }),
        ),
    ];
    for (path, value) in &records {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }
    let before: Vec<Vec<u8>> = records
        .iter()
        .map(|(path, _)| fs::read(path).unwrap())
        .collect();
    let config = MaintenanceConfig::default();

    for _ in 0..2 {
        let report = MaintenanceService::new(root, &config, None)
            .run_maintenance()
            .unwrap();
        assert_eq!(
            report.records_optimization.as_ref().unwrap().deleted_count,
            0
        );
        assert_eq!(
            report
                .playlist_timestamp_repairs
                .as_ref()
                .unwrap()
                .updated_count,
            0
        );
        assert!(!report.orphan_diagnostics.as_ref().unwrap().has_orphans());
    }

    let after: Vec<Vec<u8>> = records
        .iter()
        .map(|(path, _)| fs::read(path).unwrap())
        .collect();
    assert_eq!(after, before);
}
