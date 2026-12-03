use crate::commands::LibraryInvalidated;
use echo_core::domain::ids::LibraryRootId;

fn root() -> LibraryRootId {
    LibraryRootId::from_uuid(uuid::Uuid::from_u128(42))
}

#[test]
fn legacy_library_invalidation_payload_is_unchanged() {
    let json = serde_json::to_value(LibraryInvalidated {
        reason: "favorite",
        song: None,
        library_root_id: None,
        batch_id: None,
    })
    .unwrap();
    assert_eq!(json, serde_json::json!({ "reason": "favorite" }));
}

#[test]
fn sync_batch_invalidation_carries_only_library_identity_and_batch_id() {
    let json = serde_json::to_value(LibraryInvalidated {
        reason: "sync-resource-publication",
        song: None,
        library_root_id: Some(root()),
        batch_id: Some("opaque-batch-id".into()),
    })
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "reason": "sync-resource-publication",
            "libraryRootId": root(),
            "batchId": "opaque-batch-id"
        })
    );
    assert!(json.get("path").is_none());
    assert!(json.get("songs").is_none());
}
