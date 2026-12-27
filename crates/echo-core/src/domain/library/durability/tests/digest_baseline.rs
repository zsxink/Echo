//! Fixed digest baselines for the durable state payloads.
//!
//! The expected values were computed on the implementation that kept a payload
//! as a parsed `serde_json::Value` tree. They must not move: the canonical
//! bytes of a fact are the same bytes either way, and every digest in this
//! repository is taken over those bytes.
use super::*;
use serde_json::json;

/// The batch every baseline is computed from.
fn fixture() -> LibraryBatch {
    let mut batch = LibraryBatch::new(
        uuid::Uuid::from_u128(0x5100_0000_0000_0001),
        LibraryId::from_uuid(uuid::Uuid::from_u128(0x5100_0000_0000_0002)),
        ChangeOrigin::LocalEdit,
        vec![],
    );
    batch.state = vec![
        DurableStateChange::new(
            StateKind::Pending,
            uuid::Uuid::from_u128(0x5100_0000_0000_0003),
            json!({
                "schema": "echo.sync.pending.v1",
                "nested": {"b": [1, 2, {"c": true}], "a": 1.5},
                "unicode": "周杰伦",
                "nothing": null,
                "empty_object": {},
                "empty_array": [],
                "count": 9_007_199_254_740_993_u64
            }),
        ),
        DurableStateChange::new(
            StateKind::Receipt,
            uuid::Uuid::from_u128(0x5100_0000_0000_0004),
            json!({
                "schema": "echo.sync.receipt.v2",
                "sequence": 7,
                "note": "a \"quoted\" value",
                "escaped": "back\\slash"
            }),
        ),
    ];
    batch
}

/// The checkpoint every baseline is computed from.
fn checkpoint() -> LibraryCheckpoint {
    let batch = fixture();
    let LibraryBatch {
        library_id,
        records,
        state,
        resources,
        ..
    } = batch;
    LibraryCheckpoint {
        library_id,
        library_commit_seq: 42,
        head_digest: "b".repeat(64),
        records,
        state,
        resources,
    }
}

/// The digest the parsed-payload implementation produced.
const BATCH_DIGEST: &str = "81eb318d2d964d0cdd5bfce0cf6db02ab1e1bb00756b2163075f37c06ba3dce8";
/// The content hash the parsed-payload implementation produced.
const CHECKPOINT_CONTENT_HASH: &str =
    "75509292b45559b6e893c72ae9c495ed0cb5e8fa3da7a05f6267ce4f4f567bce";
/// The commit digest the parsed-payload implementation produced.
const COMMIT_DIGEST: &str = "fc592e3387268655011118a99d5df8cf6fea8a72b6e8fa1ad11539fe3bd7b227";

#[test]
fn library_durability_batch_digest_matches_the_parsed_payload_baseline() {
    assert_eq!(fixture().digest().unwrap(), BATCH_DIGEST);
}

#[test]
fn library_durability_checkpoint_content_hash_matches_the_parsed_payload_baseline() {
    assert_eq!(
        checkpoint().content_hash().unwrap(),
        CHECKPOINT_CONTENT_HASH
    );
}

#[test]
fn library_durability_commit_digest_matches_the_parsed_payload_baseline() {
    let batch = fixture();
    assert_eq!(
        LibraryCommit::calculate_digest(&batch, 42, Some(&"a".repeat(64))).unwrap(),
        COMMIT_DIGEST
    );
}

#[test]
fn library_durability_a_reused_operation_with_a_different_payload_is_not_equal() {
    let original = fixture();
    let mut changed = original.clone();
    changed.state[0] = DurableStateChange::new(
        StateKind::Pending,
        uuid::Uuid::from_u128(0x5100_0000_0000_0003),
        json!({
            "schema": "echo.sync.pending.v1",
            "nested": {"b": [1, 2, {"c": false}], "a": 1.5},
            "unicode": "周杰伦",
            "nothing": null,
            "empty_object": {},
            "empty_array": [],
            "count": 9_007_199_254_740_993_u64
        }),
    );
    assert_eq!(original.operation_id, changed.operation_id);
    assert_ne!(original, changed);
    assert_ne!(original.digest().unwrap(), changed.digest().unwrap());
}

#[test]
fn library_durability_a_fact_read_back_from_disk_keeps_its_bytes() {
    let original = fixture();
    let encoded = serde_json::to_string(&original).unwrap();
    let read_back: LibraryBatch = serde_json::from_str(&encoded).unwrap();
    assert_eq!(read_back.digest().unwrap(), original.digest().unwrap());
    assert_eq!(read_back, original);
    // The bytes on disk are the canonical bytes: reading them back and
    // writing them again changes nothing.
    assert_eq!(serde_json::to_string(&read_back).unwrap(), encoded);
}
