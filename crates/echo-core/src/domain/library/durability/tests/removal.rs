//! Durable removal declarations and shared replay fold rules.
use super::*;
use crate::domain::ids::Revision;
use crate::domain::library::{
    DeviceId, FavoriteRecord, HybridLogicalClock, LibraryId, PortableRecordEnvelope, RecordKind,
    TombstoneRecord,
};
use crate::domain::sync::{DeviceId as SyncDeviceId, MutationId};
use serde_json::json;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct LegacyBatch {
    operation_id: uuid::Uuid,
    library_id: LibraryId,
    origin: ChangeOrigin,
    records: Vec<serde_json::Value>,
    #[serde(default)]
    state: Vec<serde_json::Value>,
    #[serde(default)]
    resources: Vec<serde_json::Value>,
    #[serde(default)]
    expected: Vec<serde_json::Value>,
}

fn digest(byte: char) -> String {
    byte.to_string().repeat(64)
}

fn library() -> LibraryId {
    LibraryId::from_uuid(uuid::Uuid::from_u128(7))
}

fn favorite(uuid_value: u128, value: bool) -> PortableRecordEnvelope {
    PortableRecordEnvelope::new(
        PortableRecord::Favorite(FavoriteRecord {
            song_uuid: uuid::Uuid::from_u128(uuid_value),
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::from_uuid(uuid::Uuid::from_u128(100)),
            hlc: HybridLogicalClock::new(1_700_000_000, 0),
            is_favorite: value,
            favorited_at: None,
        }),
        None,
    )
    .unwrap()
}

fn tombstone(uuid_value: u128) -> PortableRecordEnvelope {
    PortableRecordEnvelope::new(
        PortableRecord::Tombstone(TombstoneRecord {
            object_uuid: uuid::Uuid::from_u128(uuid_value),
            deleted_kind: RecordKind::Favorite,
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::from_uuid(uuid::Uuid::from_u128(100)),
            hlc: HybridLogicalClock::new(1_700_000_000, 1),
        }),
        None,
    )
    .unwrap()
}

fn record_removal(uuid_value: u128) -> RecordRemoval {
    RecordRemoval {
        kind: RecordKind::Favorite,
        object_uuid: uuid::Uuid::from_u128(uuid_value),
        deleted_kind: None,
        expected_digest: digest('a'),
    }
}

fn state_key() -> StateKey {
    StateKey {
        namespace: StateNamespace::LocalUnbound {
            library_id: library(),
            author: SyncDeviceId::from_uuid(uuid::Uuid::from_u128(100)),
        },
        target: StateTarget::Mutation {
            author: SyncDeviceId::from_uuid(uuid::Uuid::from_u128(100)),
            mutation_id: MutationId::from_uuid(uuid::Uuid::from_u128(101)),
            body_digest: digest('b'),
        },
    }
}

fn valid_state_removal() -> StateRemoval {
    let key = state_key();
    StateRemoval {
        kind: StateKind::Pending,
        id: key.storage_id().unwrap(),
        key: Some(key),
        expected_digest: digest('c'),
    }
}

fn build_batch(records: Vec<PortableRecordEnvelope>) -> LibraryBatch {
    LibraryBatch::new(
        uuid::Uuid::from_u128(1),
        library(),
        ChangeOrigin::Recovery,
        records,
    )
}

#[test]
fn record_removal_target_derives_same_path_and_key_as_portable_record() {
    let live = favorite(0xab, true);
    let record = live.record();
    let removal = RecordRemoval {
        kind: RecordKind::Favorite,
        object_uuid: record.object_uuid(),
        deleted_kind: None,
        expected_digest: digest('d'),
    };
    let id = record.object_uuid().to_string();
    assert_eq!(
        removal.relative_path().unwrap(),
        format!("echo/records/favorites/{}/{id}.json", &id[..2])
    );
    assert_eq!(removal.object_key().unwrap(), record.object_key().unwrap());

    let tombstone_record = PortableRecord::Tombstone(TombstoneRecord {
        object_uuid: record.object_uuid(),
        deleted_kind: RecordKind::Favorite,
        revision: Revision::INITIAL,
        updated_by_device_id: DeviceId::from_uuid(uuid::Uuid::from_u128(100)),
        hlc: HybridLogicalClock::new(1_700_000_000, 1),
    });
    let tombstone_removal = RecordRemoval {
        kind: RecordKind::Tombstone,
        object_uuid: record.object_uuid(),
        deleted_kind: Some(RecordKind::Favorite),
        expected_digest: digest('e'),
    };
    assert_eq!(
        tombstone_removal.relative_path().unwrap(),
        format!("echo/records/tombstones/favorites/{}/{id}.json", &id[..2])
    );
    assert_eq!(
        tombstone_removal.object_key().unwrap(),
        tombstone_record.object_key().unwrap()
    );
    assert_eq!(
        state_materialized_relative(StateKind::Pending, uuid::Uuid::from_u128(9)),
        "echo/state/pending/00000000-0000-0000-0000-000000000009.json"
    );
}

#[test]
fn state_removal_validates_key_identity_and_whitelist() {
    let mut removal = valid_state_removal();
    assert!(removal.validate().is_ok());
    removal.id = uuid::Uuid::from_u128(999);
    assert!(removal.validate().is_err());

    let mut removal = valid_state_removal();
    removal.key = None;
    assert!(removal.validate().is_ok());
    removal.id = uuid::Uuid::nil();
    assert!(removal.validate().is_err());
}

#[test]
fn library_batch_validate_rejects_duplicate_and_overlapping_removals() {
    let mut batch = build_batch(vec![]);
    batch.record_removals = vec![record_removal(1), record_removal(1)];
    assert!(batch.validate().is_err());

    let mut batch = build_batch(vec![favorite(2, true)]);
    batch.record_removals = vec![record_removal(2)];
    assert!(batch.validate().is_err());

    let mut batch = build_batch(vec![]);
    batch.state = vec![DurableStateChange::new(
        StateKind::Pending,
        uuid::Uuid::from_u128(3),
        json!({}),
    )];
    batch.state_removals = vec![StateRemoval {
        kind: StateKind::Pending,
        id: uuid::Uuid::from_u128(3),
        key: None,
        expected_digest: digest('f'),
    }];
    assert!(batch.validate().is_err());

    let mut batch = build_batch(vec![]);
    batch.state_removals = vec![valid_state_removal(), valid_state_removal()];
    assert!(batch.validate().is_err());
}

#[test]
fn library_batch_validate_rejects_invalid_removal_kinds_and_digests() {
    for kind in [
        StateKind::Confirmed,
        StateKind::Cursor,
        StateKind::Receipt,
        StateKind::SyncLedger,
        StateKind::Tombstone,
    ] {
        let mut batch = build_batch(vec![]);
        batch.state_removals = vec![StateRemoval {
            kind,
            id: uuid::Uuid::from_u128(1),
            key: None,
            expected_digest: digest('a'),
        }];
        assert!(batch.validate().is_err(), "kind {kind:?} must be rejected");
    }

    let mut removal = record_removal(1);
    removal.kind = RecordKind::Tombstone;
    assert!(removal.validate().is_err(), "missing deleted kind");
    removal.deleted_kind = Some(RecordKind::Tombstone);
    assert!(removal.validate().is_err(), "nested tombstone kind");
    removal.deleted_kind = Some(RecordKind::Favorite);
    removal.expected_digest = "A".repeat(64);
    assert!(removal.validate().is_err(), "uppercase digest");
    removal.expected_digest = "abc".to_owned();
    assert!(removal.validate().is_err(), "short digest");
    removal.expected_digest = digest('a');
    removal.object_uuid = uuid::Uuid::nil();
    assert!(removal.validate().is_err(), "nil identity");

    let mut removal = record_removal(1);
    removal.deleted_kind = Some(RecordKind::Favorite);
    assert!(
        removal.validate().is_err(),
        "live removal typed deleted kind"
    );
}

#[test]
fn library_batch_allows_tombstone_upsert_with_superseded_live_path_removal() {
    let mut batch = build_batch(vec![tombstone(4)]);
    batch.record_removals = vec![record_removal(4)];
    batch.validate().unwrap();
}

#[test]
fn removal_batch_serde_compatibility_and_legacy_reader_fence() {
    let plain = build_batch(vec![favorite(5, true)]);
    let value = serde_json::to_value(&plain).unwrap();
    assert!(value.get("record_removals").is_none());
    assert!(value.get("state_removals").is_none());

    let mut with_removals = build_batch(vec![tombstone(6)]);
    with_removals.record_removals = vec![record_removal(6)];
    with_removals.state_removals = vec![valid_state_removal()];
    let text = serde_json::to_string(&with_removals).unwrap();
    let decoded: LibraryBatch = serde_json::from_str(&text).unwrap();
    assert_eq!(decoded, with_removals);

    assert!(serde_json::from_str::<LegacyBatch>(&text).is_err());
}

fn commit(replay: &mut LibraryReplay, seq: u64, batch: LibraryBatch) {
    let predecessor = replay.head().map(|(_, digest)| digest.to_owned());
    let digest = LibraryCommit::calculate_digest(&batch, seq, predecessor.as_deref()).unwrap();
    replay.commits.push(LibraryCommit {
        batch,
        library_commit_seq: seq,
        predecessor_digest: predecessor,
        digest,
    });
}

fn removal_batch(
    operation: u128,
    records: Vec<PortableRecordEnvelope>,
    record_removals: Vec<RecordRemoval>,
    states: Vec<DurableStateChange>,
    state_removals: Vec<StateRemoval>,
) -> LibraryBatch {
    let mut batch = LibraryBatch::new(
        uuid::Uuid::from_u128(operation),
        library(),
        ChangeOrigin::Recovery,
        records,
    );
    batch.record_removals = record_removals;
    batch.state = states;
    batch.state_removals = state_removals;
    batch
}

#[test]
fn fold_keeps_tombstone_over_later_nontombstone_and_applies_path_exact_removal() {
    let mut replay = LibraryReplay::default();
    commit(
        &mut replay,
        1,
        removal_batch(1, vec![tombstone(10)], vec![], vec![], vec![]),
    );
    let mut later = build_batch(vec![favorite(10, true)]);
    later.operation_id = uuid::Uuid::from_u128(2);
    commit(&mut replay, 2, later);

    let folded = fold_replay_records(&replay, None).unwrap();
    let key = serde_json::to_string(&tombstone(10).record().object_key().unwrap()).unwrap();
    assert!(folded.get(&key).unwrap().record().is_tombstone());

    // Removing the suppressed live path must never delete the tombstone slot.
    let remove_live = removal_batch(3, vec![], vec![record_removal(10)], vec![], vec![]);
    commit(&mut replay, 3, remove_live);
    let folded = fold_replay_records(&replay, None).unwrap();
    assert!(folded.get(&key).unwrap().record().is_tombstone());

    // Removing the exact tombstone path clears the slot.
    let tombstone_path = RecordRemoval {
        kind: RecordKind::Tombstone,
        object_uuid: uuid::Uuid::from_u128(10),
        deleted_kind: Some(RecordKind::Favorite),
        expected_digest: digest('b'),
    }
    .relative_path()
    .unwrap();
    let remove_tombstone =
        removal_batch(4, vec![], vec![tombstone_path_removal(10)], vec![], vec![]);
    assert_eq!(
        remove_tombstone.record_removals[0].relative_path().unwrap(),
        tombstone_path
    );
    commit(&mut replay, 4, remove_tombstone);
    assert!(!fold_replay_records(&replay, None)
        .unwrap()
        .contains_key(&key));
}

fn tombstone_path_removal(uuid_value: u128) -> RecordRemoval {
    RecordRemoval {
        kind: RecordKind::Tombstone,
        object_uuid: uuid::Uuid::from_u128(uuid_value),
        deleted_kind: Some(RecordKind::Favorite),
        expected_digest: digest('b'),
    }
}

#[test]
fn fold_orders_upserts_and_removals_per_commit_and_reapplies_extra() {
    let mut replay = LibraryReplay::default();
    commit(
        &mut replay,
        1,
        removal_batch(1, vec![favorite(20, true)], vec![], vec![], vec![]),
    );
    commit(
        &mut replay,
        2,
        removal_batch(2, vec![], vec![record_removal(20)], vec![], vec![]),
    );
    let key = serde_json::to_string(&favorite(20, true).record().object_key().unwrap()).unwrap();
    assert!(!fold_replay_records(&replay, None)
        .unwrap()
        .contains_key(&key));

    // C1 remove then C2 upsert is live again.
    let mut replay = LibraryReplay::default();
    commit(
        &mut replay,
        1,
        removal_batch(1, vec![], vec![record_removal(21)], vec![], vec![]),
    );
    commit(
        &mut replay,
        2,
        removal_batch(2, vec![favorite(21, true)], vec![], vec![], vec![]),
    );
    let key = serde_json::to_string(&favorite(21, true).record().object_key().unwrap()).unwrap();
    assert!(fold_replay_records(&replay, None)
        .unwrap()
        .contains_key(&key));

    // Extra can both upsert and remove within one applied source.
    let extra = removal_batch(
        3,
        vec![favorite(22, true)],
        vec![record_removal(22)],
        vec![],
        vec![],
    );
    let key22 = serde_json::to_string(&favorite(22, true).record().object_key().unwrap()).unwrap();
    let folded = fold_replay_records(&replay, Some(&extra)).unwrap();
    assert!(!folded.contains_key(&key22));
    assert!(folded.contains_key(&key));

    // Tombstone upsert plus suppressed live path removal in one batch leaves the tombstone.
    let mut replay = LibraryReplay::default();
    let same_batch = removal_batch(
        1,
        vec![tombstone(23)],
        vec![record_removal(23)],
        vec![],
        vec![],
    );
    commit(&mut replay, 1, same_batch);
    let folded = fold_replay_records(&replay, None).unwrap();
    let key = serde_json::to_string(&tombstone(23).record().object_key().unwrap()).unwrap();
    assert!(folded.get(&key).unwrap().record().is_tombstone());
}

#[test]
fn fold_states_removes_only_the_declared_storage_slot() {
    let first = DurableStateChange::new(StateKind::Pending, uuid::Uuid::from_u128(30), json!({}));
    let second = DurableStateChange::new(StateKind::Pending, uuid::Uuid::from_u128(31), json!({}));
    let mut replay = LibraryReplay::default();
    commit(
        &mut replay,
        1,
        removal_batch(
            1,
            vec![],
            vec![],
            vec![first.clone(), second.clone()],
            vec![],
        ),
    );
    commit(
        &mut replay,
        2,
        removal_batch(
            2,
            vec![],
            vec![],
            vec![],
            vec![StateRemoval {
                kind: StateKind::Pending,
                id: first.id,
                key: None,
                expected_digest: digest('a'),
            }],
        ),
    );
    let states = fold_replay_states(&replay, None).unwrap();
    assert!(!states.contains_key(&first.storage_key().unwrap()));
    assert!(states.contains_key(&second.storage_key().unwrap()));
}
