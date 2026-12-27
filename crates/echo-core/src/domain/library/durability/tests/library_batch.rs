//! One durable batch carries one directory, and one fact identity appears once.
use super::*;
use crate::domain::sync::DeviceId;
use serde_json::json;

/// A library identity that is never nil.
fn library() -> LibraryId {
    LibraryId::from_uuid(uuid::Uuid::from_u128(7))
}

/// One empty batch of one library.
fn batch(operation_id: uuid::Uuid) -> LibraryBatch {
    LibraryBatch::new(operation_id, library(), ChangeOrigin::LocalEdit, vec![])
}

#[test]
fn library_durability_every_state_kind_has_its_own_directory() {
    let kinds = [
        StateKind::Confirmed,
        StateKind::Pending,
        StateKind::PendingDisposition,
        StateKind::Receipt,
        StateKind::Alias,
        StateKind::Tombstone,
        StateKind::ResourceLocation,
        StateKind::Cursor,
        StateKind::SyncLedger,
        StateKind::DeleteIntent,
        StateKind::Conflict,
        StateKind::PlaybackEvent,
        StateKind::Adoption,
        StateKind::Claim,
        StateKind::ArtistCover,
        StateKind::ObjectStore,
    ];
    let mut directories: Vec<&str> = kinds.iter().map(|kind| kind.directory()).collect();
    directories.sort_unstable();
    let count = directories.len();
    directories.dedup();
    assert_eq!(
        directories.len(),
        count,
        "every state kind is filed under its own directory"
    );
    assert_eq!(
        StateKind::Tombstone.directory(),
        "tombstones",
        "a tombstone is filed under its own directory"
    );
}

#[test]
fn library_durability_rejects_a_nil_fact_identity() {
    let state = DurableStateChange::new(StateKind::Pending, uuid::Uuid::nil(), json!({}));
    assert!(
        state.validate().is_err(),
        "a fact without an identity cannot be stored"
    );
}

#[test]
fn library_durability_rejects_a_fact_whose_payload_names_another_key() {
    let key = StateKey {
        namespace: namespace(1),
        target: StateTarget::Receipt {
            author: DeviceId::from_uuid(uuid::Uuid::from_u128(3)),
            mutation_id: MutationId::from_uuid(uuid::Uuid::from_u128(4)),
        },
    };
    let state = DurableStateChange {
        kind: StateKind::Receipt,
        id: key.storage_id().expect("storage id"),
        payload: StatePayload::from(json!({"state_key": {"fact": "another"}})),
        key: Some(key),
    };
    assert!(
        state.validate().is_err(),
        "a payload that names another key is not this fact"
    );
}

#[test]
fn library_durability_rejects_a_batch_without_an_operation_identity() {
    assert!(
        batch(uuid::Uuid::nil()).validate().is_err(),
        "a batch without an operation identity cannot be committed"
    );
}

#[test]
fn library_durability_rejects_a_batch_with_one_fact_twice() {
    let fact = DurableStateChange::new(
        StateKind::Pending,
        uuid::Uuid::from_u128(21),
        json!({"schema": "echo.sync.frozen-mutation.v2"}),
    );
    let mut batch = batch(uuid::Uuid::from_u128(22));
    batch.state = vec![fact.clone(), fact];
    assert!(
        batch.validate().is_err(),
        "one fact identity is committed once per batch"
    );
}

#[test]
fn library_durability_accepts_one_empty_batch() {
    assert!(
        batch(uuid::Uuid::from_u128(23)).validate().is_ok(),
        "an empty batch of one library is complete"
    );
}
