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
    assert!(error.to_string().contains("durable state"), "{error}");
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
    // A payload that is not a JSON object cannot carry a scoped key, so the
    // fact is refused permanently — never reported as a transient failure
    // that a retry could resolve.
    assert!(
        matches!(&error, crate::error::Error::Conflict { .. })
            && error.to_string().contains("durable state"),
        "{error}"
    );
}

#[test]
fn library_durability_a_payload_deeper_than_the_reader_accepts_is_reported() {
    // The JSON reader refuses documents nested deeper than it accepts. Such a
    // payload is a defect of the fact: reading it reports the refusal instead
    // of aborting the process.
    let mut deep = serde_json::Value::Null;
    for _ in 0..200 {
        deep = serde_json::json!({ "a": deep });
    }
    let payload = StatePayload::from_value(&deep);

    let error = payload.try_value().expect_err("too deep to read back");
    assert!(
        matches!(&error, crate::error::Error::Conflict { .. }),
        "{error}"
    );
    // Editing such a payload reports the same refusal rather than aborting.
    assert!(payload.mutate(|_| Ok(())).is_err());
}
