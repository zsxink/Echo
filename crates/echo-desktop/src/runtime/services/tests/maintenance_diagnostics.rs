use super::*;
use crate::ipc::maintenance_diagnostics::MaintenanceRecordKindDto;
use serde_json::json;
use uuid::Uuid;

#[test]
fn diagnostics_are_scoped_path_free_and_include_health_and_storage() {
    let fixture = ScanFixture::new();
    let app = services(&fixture);
    let directory = tempfile::tempdir().unwrap();
    app.registry().register(fixture.root, directory.path());
    LibraryRepository::upsert(
        &fixture.database,
        &LibraryRoot::new(fixture.root, directory.path().to_path_buf(), true, true),
    )
    .unwrap();
    let song_id = Uuid::from_u128(1);
    let favorites = directory.path().join("echo/records/favorites/ab");
    std::fs::create_dir_all(&favorites).unwrap();
    let bytes = serde_json::to_vec(&json!({
        "type": "favorite",
        "song_uuid": song_id,
        "revision": 0,
        "updated_by_device_id": Uuid::from_u128(100),
        "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
        "is_favorite": true,
        "favorited_at": null
    }))
    .unwrap();
    std::fs::write(favorites.join(format!("{song_id}.json")), &bytes).unwrap();
    let pending = directory.path().join("echo/state/pending");
    std::fs::create_dir_all(&pending).unwrap();
    std::fs::write(pending.join("pending.bin"), [1_u8, 2, 3]).unwrap();

    let report = app.maintenance_diagnostics(fixture.root).unwrap();

    assert_eq!(report.library_root, fixture.root.to_string());
    assert_eq!(report.health.checked_records, 1);
    assert!(report.health.format_issues.is_empty());
    assert!(!report.health.is_healthy);
    assert_eq!(
        report
            .health
            .orphan_diagnostics
            .as_ref()
            .unwrap()
            .orphans
            .len(),
        1
    );
    assert_eq!(
        report.storage.records[&MaintenanceRecordKindDto::Favorite].total_bytes,
        bytes.len() as u64
    );
    assert_eq!(report.storage.pending.total_bytes, 3);
    assert_eq!(report.storage.total.total_bytes, bytes.len() as u64 + 3);
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains(&directory.path().to_string_lossy().to_string()));
    assert!(json.contains("records/favorites/ab/"));
    assert!(app
        .maintenance_diagnostics(echo_core::domain::ids::LibraryRootId::new())
        .is_err());
}
