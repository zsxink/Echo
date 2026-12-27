//! Reading evidence: an unusable payload ends the read with a diagnosable
//! error instead of quietly disappearing from the library.
use super::*;
use serde_json::json;

/// A batch carrying one scoped fact.
fn batch_with(change: DurableStateChange) -> LibraryBatch {
    let mut batch = LibraryBatch::new(
        uuid::Uuid::from_u128(0x5400_0000_0000_0001),
        LibraryId::from_uuid(uuid::Uuid::from_u128(0x5400_0000_0000_0002)),
        ChangeOrigin::LocalEdit,
        vec![],
    );
    batch.state = vec![change];
    batch
}

#[test]
fn library_durability_text_that_is_not_json_is_rejected() {
    let error = StatePayload::from_raw("{\"schema\":").expect_err("not json");
    assert!(
        error.to_string().contains("durable state"),
        "{error}"
    );
}

#[test]
fn library_durability_a_fact_with_an_unusable_payload_is_reported_not_dropped() {
    let mut change = frozen(namespace(1));
    change.payload = StatePayload::from_value(&json!(42));
    let batch = batch_with(change);

    let encoded = serde_json::to_string(&batch).expect("batch");
    let read_back: LibraryBatch = serde_json::from_str(&encoded).expect("batch");

    // The fact is still there: it was rejected, not dropped.
    assert_eq!(read_back.state.len(), 1);
    assert_eq!(read_back.state[0].payload.as_str(), "42");

    let error = read_back.state[0].validate().expect_err("unusable payload");
    let source = std::error::Error::source(&error)
        .map(ToString::to_string)
        .unwrap_or_default();
    assert!(
        error.to_string().contains("durable state") && source.contains("expected a JSON object"),
        "{error} / {source}"
    );
}
