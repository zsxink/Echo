//! Durable record removal protocol and coverage alignment regressions.
use super::*;
use crate::application::ports::LibraryWriteSessionPort;
use crate::domain::ids::Revision;
use crate::domain::library::durability::{RecordRemoval, StateRemoval};
use crate::domain::library::{
    DeviceId, FavoriteRecord, HybridLogicalClock, PortableRecord, PortableRecordEnvelope,
    RecordKind,
};

fn favorite_envelope(id: uuid::Uuid, value: bool) -> PortableRecordEnvelope {
    PortableRecordEnvelope::new(
        PortableRecord::Favorite(FavoriteRecord {
            song_uuid: id,
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::new(),
            hlc: HybridLogicalClock::default(),
            is_favorite: value,
            favorited_at: None,
        }),
        None,
    )
    .unwrap()
}

fn favorite_batch(library: LibraryId, operation: uuid::Uuid, id: uuid::Uuid) -> LibraryBatch {
    LibraryBatch::new(
        operation,
        library,
        ChangeOrigin::LocalEdit,
        vec![favorite_envelope(id, true)],
    )
}

fn favorite_removal(id: uuid::Uuid, digest: String) -> RecordRemoval {
    RecordRemoval {
        kind: RecordKind::Favorite,
        object_uuid: id,
        deleted_kind: None,
        expected_digest: digest,
    }
}

fn favorite_path(id: uuid::Uuid) -> String {
    let id = id.to_string();
    format!("echo/records/favorites/{}/{id}.json", &id[..2])
}

fn read_disk(registry: &RootRegistry, root: LibraryRootId, relative: &str) -> String {
    let path = portable::path(registry, root, relative).unwrap();
    std::fs::read_to_string(path).unwrap()
}

fn digest(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn current_files(registry: &RootRegistry, root: LibraryRootId) -> BTreeMap<String, String> {
    super::super::materialization_checkpoint(registry, root)
        .unwrap()
        .files
}

fn commit_ok(registry: &RootRegistry, root: LibraryRootId, batch: &LibraryBatch) -> CommitOutcome {
    let outcome = commit(registry, root, batch).unwrap();
    assert_eq!(outcome.status, CommitStatus::SavedPendingProjection);
    outcome
}

#[test]
fn removal_commit_removes_disk_file_and_index_entry() {
    let (dir, registry, root, library, _plane) = fixture();
    let id = uuid::Uuid::from_u128(0x101);
    commit_ok(
        &registry,
        root,
        &favorite_batch(library, uuid::Uuid::from_u128(1), id),
    );
    let relative = favorite_path(id);
    let bytes = read_disk(&registry, root, &relative);
    let mut remove = favorite_batch(
        library,
        uuid::Uuid::from_u128(2),
        uuid::Uuid::from_u128(999),
    );
    remove.records.clear();
    remove.record_removals = vec![favorite_removal(id, digest(bytes.as_bytes()))];

    commit_ok(&registry, root, &remove);

    assert!(!dir.path().join(&relative).exists());
    assert!(!current_files(&registry, root).contains_key(&relative));
    let replay = recover(&registry, root).unwrap();
    assert_eq!(replay.commits.len(), 2);
    assert!(!dir.path().join(&relative).exists());
}

#[test]
fn removal_commit_preserves_unrelated_index_entries_and_strict_recover() {
    let (dir, registry, root, library, _plane) = fixture();
    let removed = uuid::Uuid::from_u128(0x111);
    let kept = uuid::Uuid::from_u128(0x112);
    for (index, id) in [removed, kept].into_iter().enumerate() {
        commit_ok(
            &registry,
            root,
            &favorite_batch(library, uuid::Uuid::from_u128(10 + index as u128), id),
        );
    }
    let relative = favorite_path(removed);
    let bytes = read_disk(&registry, root, &relative);
    let mut remove = favorite_batch(
        library,
        uuid::Uuid::from_u128(20),
        uuid::Uuid::from_u128(888),
    );
    remove.records.clear();
    remove.record_removals = vec![favorite_removal(removed, digest(bytes.as_bytes()))];
    commit_ok(&registry, root, &remove);

    let kept_path = favorite_path(kept);
    assert!(dir.path().join(&kept_path).is_file());
    let files = current_files(&registry, root);
    assert!(!files.contains_key(&relative));
    assert_eq!(
        files.get(&kept_path).map(String::as_str),
        Some(digest(&std::fs::read(dir.path().join(&kept_path)).unwrap()).as_str())
    );
    recover(&registry, root).unwrap();
}

#[test]
fn removal_rejects_when_disk_digest_differs_from_expected() {
    let (dir, registry, root, library, plane) = fixture();
    let id = uuid::Uuid::from_u128(0x121);
    commit_ok(
        &registry,
        root,
        &favorite_batch(library, uuid::Uuid::from_u128(1), id),
    );
    let relative = favorite_path(id);
    let expected = digest(read_disk(&registry, root, &relative).as_bytes());
    let mut session = LibraryWriteSessionPort::begin_write(&plane, root)
        .unwrap()
        .unwrap();
    let tampered = b"tampered disk bytes";
    std::fs::write(dir.path().join(&relative), tampered).unwrap();
    let mut remove = favorite_batch(
        library,
        uuid::Uuid::from_u128(2),
        uuid::Uuid::from_u128(999),
    );
    remove.records.clear();
    remove.record_removals = vec![favorite_removal(id, expected)];
    assert!(session.commit(&remove).is_err());
    assert_eq!(std::fs::read(dir.path().join(&relative)).unwrap(), tampered);
}

#[test]
fn removal_rejects_when_index_digest_differs_from_expected() {
    let (dir, registry, root, library, plane) = fixture();
    let id = uuid::Uuid::from_u128(0x131);
    commit_ok(
        &registry,
        root,
        &favorite_batch(library, uuid::Uuid::from_u128(1), id),
    );
    let relative = favorite_path(id);
    let indexed = digest(read_disk(&registry, root, &relative).as_bytes());
    let mut session = LibraryWriteSessionPort::begin_write(&plane, root)
        .unwrap()
        .unwrap();
    let replacement = b"disk bytes matching the removal declaration";
    std::fs::write(dir.path().join(&relative), replacement).unwrap();
    let mut remove = favorite_batch(
        library,
        uuid::Uuid::from_u128(2),
        uuid::Uuid::from_u128(999),
    );
    remove.records.clear();
    remove.record_removals = vec![favorite_removal(id, digest(replacement))];
    assert_ne!(digest(replacement), indexed);
    assert!(session.commit(&remove).is_err());
    assert_eq!(
        std::fs::read(dir.path().join(&relative)).unwrap(),
        replacement
    );
}

#[test]
fn removal_precondition_failure_publishes_no_prepared_or_marker() {
    let (dir, registry, root, library, _plane) = fixture();
    let id = uuid::Uuid::from_u128(0x141);
    commit_ok(
        &registry,
        root,
        &favorite_batch(library, uuid::Uuid::from_u128(1), id),
    );
    let relative = favorite_path(id);
    std::fs::write(
        dir.path().join(&relative),
        b"changed after the index was published",
    )
    .unwrap();
    let checkpoint_before =
        std::fs::read(dir.path().join("echo/state/materialized-checkpoint.json")).unwrap();
    let operation = uuid::Uuid::from_u128(0x142);
    let mut remove = favorite_batch(library, operation, uuid::Uuid::from_u128(999));
    remove.records.clear();
    remove.record_removals = vec![favorite_removal(id, "a".repeat(64))];
    assert!(commit(&registry, root, &remove).is_err());
    assert!(!dir
        .path()
        .join(format!("echo/transactions/{operation}/prepared.json"))
        .exists());
    assert!(!dir
        .path()
        .join(format!("echo/transactions/{operation}/committed.json"))
        .exists());
    assert_eq!(
        std::fs::read(dir.path().join("echo/state/materialized-checkpoint.json")).unwrap(),
        checkpoint_before
    );
}

#[test]
fn removal_drops_dangling_index_entry_when_disk_file_missing() {
    let (dir, registry, root, library, plane) = fixture();
    let id = uuid::Uuid::from_u128(0x151);
    commit_ok(
        &registry,
        root,
        &favorite_batch(library, uuid::Uuid::from_u128(1), id),
    );
    let relative = favorite_path(id);
    let expected = digest(read_disk(&registry, root, &relative).as_bytes());
    let mut session = LibraryWriteSessionPort::begin_write(&plane, root)
        .unwrap()
        .unwrap();
    std::fs::remove_file(dir.path().join(&relative)).unwrap();
    let mut remove = favorite_batch(
        library,
        uuid::Uuid::from_u128(2),
        uuid::Uuid::from_u128(999),
    );
    remove.records.clear();
    remove.record_removals = vec![favorite_removal(id, expected)];
    session.commit(&remove).unwrap();

    recover(&registry, root).unwrap();
    assert!(!current_files(&registry, root).contains_key(&relative));
}

#[test]
fn removal_removes_matching_unindexed_disk_file_without_index_leftover() {
    let (dir, registry, root, library, _plane) = fixture();
    let id = uuid::Uuid::from_u128(0x161);
    let relative = favorite_path(id);
    let bytes = serde_json::to_vec(&favorite_envelope(id, true)).unwrap();
    let target = dir.path().join(&relative);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, &bytes).unwrap();
    assert!(!current_files(&registry, root).contains_key(&relative));

    let mut remove = favorite_batch(
        library,
        uuid::Uuid::from_u128(1),
        uuid::Uuid::from_u128(999),
    );
    remove.records.clear();
    remove.record_removals = vec![favorite_removal(id, digest(&bytes))];
    commit_ok(&registry, root, &remove);

    assert!(!target.exists());
    assert!(!current_files(&registry, root).contains_key(&relative));
    recover(&registry, root).unwrap();
}

#[test]
fn removal_rejects_target_absent_from_both_index_and_disk() {
    let (dir, registry, root, library, _plane) = fixture();
    let operation = uuid::Uuid::from_u128(0x171);
    let mut remove = favorite_batch(library, operation, uuid::Uuid::from_u128(999));
    remove.records.clear();
    remove.record_removals = vec![favorite_removal(
        uuid::Uuid::from_u128(0x172),
        "b".repeat(64),
    )];
    assert!(commit(&registry, root, &remove).is_err());
    assert!(!dir
        .path()
        .join(format!("echo/transactions/{operation}/prepared.json"))
        .exists());
}

#[test]
fn contents_merge_keeps_tombstone_over_later_nontombstone_record() {
    use crate::domain::library::TombstoneRecord;
    let (dir, registry, root, library, _plane) = fixture();
    let id = uuid::Uuid::from_u128(0x181);
    let mut tombstone = favorite_batch(
        library,
        uuid::Uuid::from_u128(1),
        uuid::Uuid::from_u128(999),
    );
    tombstone.records = vec![PortableRecordEnvelope::new(
        PortableRecord::Tombstone(TombstoneRecord {
            object_uuid: id,
            deleted_kind: RecordKind::Favorite,
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::new(),
            hlc: HybridLogicalClock::default(),
        }),
        None,
    )
    .unwrap()];
    commit_ok(&registry, root, &tombstone);
    commit_ok(
        &registry,
        root,
        &favorite_batch(library, uuid::Uuid::from_u128(2), id),
    );
    let replay = chain(&registry, root).unwrap();
    let merged = super::super::checkpoint::Contents::merge(&replay, None).unwrap();
    assert_eq!(merged.records.len(), 1);
    assert!(merged
        .records
        .values()
        .all(|envelope| envelope.record().is_tombstone()));

    let cache = ValidationCache::default();
    let compacted =
        super::super::checkpoint::compact(&registry, &cache, root, &replay, &mut |_, _| Ok(()))
            .unwrap()
            .unwrap();
    assert_eq!(compacted.records.len(), 1);
    assert!(compacted.records[0].record().is_tombstone());
    let loaded = super::super::checkpoint::load(&registry, &cache, root)
        .unwrap()
        .unwrap();
    assert_eq!(loaded.records.len(), 1);
    assert!(loaded.records[0].record().is_tombstone());
    let live_path = favorite_path(id);
    let compacted_path = portable::record_relative(loaded.records[0].record()).unwrap();
    assert_ne!(compacted_path, live_path);
    assert_eq!(
        compacted_path,
        format!(
            "echo/records/tombstones/favorites/{}/{id}.json",
            &id.to_string()[..2]
        )
    );
    assert!(dir.path().join(&compacted_path).is_file());
    let merged_paths: Vec<_> = merged
        .records
        .values()
        .map(|envelope| portable::record_relative(envelope.record()).unwrap())
        .collect();
    assert_eq!(merged_paths, vec![compacted_path]);
}

#[test]
fn begin_edit_aligns_materialized_index_to_leading_coverage_without_touching_unindexed_files() {
    let (dir, registry, root, library, plane) = fixture();
    let id = uuid::Uuid::from_u128(0x191);
    commit_ok(
        &registry,
        root,
        &favorite_batch(library, uuid::Uuid::from_u128(1), id),
    );
    let removed_relative = favorite_path(id);
    let expected = digest(read_disk(&registry, root, &removed_relative).as_bytes());
    let legacy_relative = "echo/records/favorites/ff/ffffffff-ffff-ffff-ffff-ffffffffffff.json";
    let legacy = dir.path().join(legacy_relative);
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let legacy_bytes = b"legacy unindexed record bytes";
    std::fs::write(&legacy, legacy_bytes).unwrap();

    let mut session = LibraryWriteSessionPort::begin_write(&plane, root)
        .unwrap()
        .unwrap();
    let mut remove = favorite_batch(
        library,
        uuid::Uuid::from_u128(2),
        uuid::Uuid::from_u128(999),
    );
    remove.records.clear();
    remove.record_removals = vec![favorite_removal(id, expected)];
    session.commit(&remove).unwrap();
    assert!(dir.path().join(&removed_relative).exists());
    assert!(current_files(&registry, root).contains_key(&removed_relative));

    let replay = chain(&registry, root).unwrap();
    let cache = ValidationCache::default();
    super::super::checkpoint::compact(&registry, &cache, root, &replay, &mut |_, _| Ok(()))
        .unwrap()
        .unwrap();
    let anchor = super::super::checkpoint::load(&registry, &cache, root)
        .unwrap()
        .unwrap();
    assert_eq!(anchor.library_commit_seq, 2);
    assert!(
        super::super::materialization_checkpoint(&registry, root)
            .unwrap()
            .seq
            < 2
    );

    recover(&registry, root).unwrap();
    assert!(!dir.path().join(&removed_relative).exists());
    let files = current_files(&registry, root);
    assert!(!files.contains_key(&removed_relative));
    assert!(!files.contains_key(legacy_relative));
    assert_eq!(std::fs::read(&legacy).unwrap(), legacy_bytes);
    assert_eq!(
        super::super::materialization_checkpoint(&registry, root)
            .unwrap()
            .seq,
        2
    );
}

#[test]
fn removal_batch_units_keep_state_removal_outside_index_untouched() {
    // Guard: an invalid state removal kind is rejected before any publication.
    let (_dir, registry, root, library, _plane) = fixture();
    let mut remove = favorite_batch(
        library,
        uuid::Uuid::from_u128(1),
        uuid::Uuid::from_u128(999),
    );
    remove.records.clear();
    remove.state_removals = vec![StateRemoval {
        kind: StateKind::Cursor,
        id: uuid::Uuid::from_u128(2),
        key: None,
        expected_digest: "a".repeat(64),
    }];
    assert!(commit(&registry, root, &remove).is_err());
}
