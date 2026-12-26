#![allow(clippy::too_many_lines, clippy::missing_panics_doc)]
use super::*;

#[test]
fn empty_restore_handles_missing_remote_original_and_history_tombstone() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0x9100);
    let writer = Uuid::from_u128(0x9101);
    let history_deleted = Uuid::from_u128(0x9200);
    let songs: Vec<_> = (0..3u128)
        .map(|index| {
            (
                Uuid::from_u128(0x9300 + index),
                format!("restore-audio-{index}").into_bytes(),
                format!("restore/{index}.flac"),
            )
        })
        .collect();
    let remote_head = seed_remote_songs(&store, library, writer, &songs, &[history_deleted]);
    let counting = CountingStore::new(&store);
    let b = device(0x9400, 0x9401);
    let evidence = Evidence::default();
    let missing_digest = Digest::of(&songs[1].1);
    remote_remove_blob(&store, &remote_head, missing_digest);
    let preview = join(&b, &counting).preview(&evidence, &options()).unwrap();
    assert_eq!(preview.download.items, 3);
    assert!(preview.links.is_empty());
    let outcome = join(&b, &counting)
        .confirm(&preview, &evidence, &options())
        .unwrap();
    assert_eq!(outcome.downloaded.items, 2);
    assert_eq!(outcome.missing.len(), 1);
    assert!(!outcome.complete);
    assert_eq!(local_control_songs(&b), 2);
    assert_eq!(remote_songs(&store), 3);
    assert!(b
        .control
        .read_record(b.root, RecordKind::Song, &history_deleted.to_string())
        .unwrap()
        .is_none());

    remote_restore_blob(&store, &remote_head, missing_digest, &songs[1].1);
    let restored_evidence = Evidence {
        verified: BTreeMap::from([
            (songs[0].0, audio(&songs[0].1)),
            (songs[2].0, audio(&songs[2].1)),
        ]),
        uncertain: BTreeSet::new(),
    };
    let preview = join(&b, &counting)
        .preview(&restored_evidence, &options())
        .unwrap();
    assert_eq!(preview.reuse.items, 2);
    assert_eq!(preview.download.items, 1);
    assert_eq!(preview.upload.items, 0);
    let outcome = join(&b, &counting)
        .confirm(&preview, &restored_evidence, &options())
        .unwrap();
    assert_eq!(outcome.downloaded.items, 1);
    assert!(outcome.complete);
    assert_eq!(local_control_songs(&b), 3);
    assert_eq!(remote_songs(&store), 3);
}

#[test]
fn full_check_and_targeted_repair_inspection_are_read_only() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0xa100);
    let writer = Uuid::from_u128(0xa101);
    let id1 = Uuid::from_u128(0xa200);
    let id2 = Uuid::from_u128(0xa201);
    let bytes1 = b"full-check-audio-one";
    let bytes2 = b"full-check-audio-two";
    let remote_head = seed_remote_songs(
        &store,
        library,
        writer,
        &[
            (id1, bytes1.to_vec(), "one.flac".into()),
            (id2, bytes2.to_vec(), "two.flac".into()),
        ],
        &[],
    );
    let counting = CountingStore::new(&store);
    let b = device(0xa300, 0xa301);
    let evidence = Evidence::default();
    let preview = join(&b, &counting).preview(&evidence, &options()).unwrap();
    join(&b, &counting)
        .confirm(&preview, &evidence, &options())
        .unwrap();
    let local_evidence = Evidence {
        verified: BTreeMap::from([(id1, audio(bytes1)), (id2, audio(bytes2))]),
        uncertain: BTreeSet::new(),
    };
    let report: FullCheckReport = join(&b, &counting)
        .full_check(&local_evidence, &options())
        .unwrap();
    assert!(report.complete, "{report:?}");
    assert_eq!(report.reuse.items, 2);
    assert!(report.upload_candidates.is_empty());
    assert!(report.download_candidates.is_empty());
    assert!(report.missing_local.is_empty());
    assert!(report.missing_remote.is_empty());
    assert!(report.corrupt_remote.is_empty());

    let digest1 = Digest::of(bytes1);
    remote_remove_blob(&store, &remote_head, digest1);
    let before_head = Catalog::load(&store).unwrap().snapshot().head.clone();
    let before_objects = store.0.lock().unwrap().objects.len();
    let inspection = join(&b, &counting)
        .inspect_repair(id1, &local_evidence)
        .unwrap();
    assert_eq!(inspection.remote_state, RemoteOriginalState::Missing);
    assert_eq!(inspection.local_state, LocalOriginalState::Present);
    assert!(inspection.trusted);
    assert!(inspection.can_repair);
    assert_eq!(inspection.action, RepairAction::UploadTrustedLocal);
    assert_eq!(Catalog::load(&store).unwrap().snapshot().head, before_head);
    assert_eq!(store.0.lock().unwrap().objects.len(), before_objects);

    let present = join(&b, &counting)
        .inspect_repair(id2, &local_evidence)
        .unwrap();
    assert_eq!(present.remote_state, RemoteOriginalState::Present);
    assert_eq!(present.action, RepairAction::ReuseExisting);
    assert!(!present.can_repair);

    // Untrusted evidence can inspect but cannot authorize repair.
    let untrusted = join(&b, &counting)
        .inspect_repair(id1, &Evidence::default())
        .unwrap();
    assert_eq!(untrusted.local_state, LocalOriginalState::Present);
    assert!(!untrusted.trusted);
    assert!(!untrusted.can_repair);
    assert_eq!(untrusted.action, RepairAction::None);

    // Missing local original is reported and never inferred as deletion.
    b.files.remove(b.root, "media/one.flac");
    let missing = join(&b, &counting)
        .inspect_repair(id1, &local_evidence)
        .unwrap();
    assert_eq!(missing.local_state, LocalOriginalState::Missing);
    assert!(!missing.trusted);
    assert_eq!(missing.action, RepairAction::None);
    let report = join(&b, &counting)
        .full_check(&local_evidence, &options())
        .unwrap();
    assert!(!report.complete);
    assert!(report.missing_local.iter().any(|item| item.local == id1));
    assert!(report.missing_remote.contains(&digest1));

    // A mapped song whose trusted evidence disappears is pending, not a
    // conflicting audio version and never a deletion.
    let without_id1 = Evidence {
        verified: BTreeMap::from([(id2, audio(bytes2))]),
        uncertain: BTreeSet::new(),
    };
    let preview = join(&b, &counting)
        .preview(&without_id1, &options())
        .unwrap();
    assert!(preview
        .pending
        .contains(&JoinPending::MissingLocalOriginal { local: id1 }));
    assert!(!preview.conflicts.iter().any(|conflict| matches!(
        conflict,
        JoinConflict::MappingConflict { local, .. } if *local == id1
    )));
    assert_eq!(preview.upload.items, 0);
    assert_eq!(preview.download.items, 0);
}

#[test]
fn consumer_retains_404_failure_and_retries_after_rotated_repair() {
    use echo_core::application::object_store::maintenance::{
        Repair, RepairAction as MaintenanceRepairAction, RepairReason, RepairSource, RepairStatus,
    };
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0xb100);
    let writer = Uuid::from_u128(0xb101);
    let songs = vec![
        (
            Uuid::from_u128(0xb200),
            b"consumer-audio-0".to_vec(),
            "restore/0.flac".into(),
        ),
        (
            Uuid::from_u128(0xb201),
            b"consumer-audio-1".to_vec(),
            "restore/1.flac".into(),
        ),
    ];
    let remote_head = seed_remote_songs(&store, library, writer, &songs, &[]);
    let missing_digest = Digest::of(&songs[1].1);
    let old_space = remote_head.resource_space_id;
    let old_key = blob_key(old_space, missing_digest);
    remote_remove_blob(&store, &remote_head, missing_digest);
    let counting = CountingStore::new(&store);
    let b = device(0xb300, 0xb301);
    let evidence = Evidence::default();
    let preview = join(&b, &counting).preview(&evidence, &options()).unwrap();
    let outcome = join(&b, &counting)
        .confirm(&preview, &evidence, &options())
        .unwrap();
    assert_eq!(outcome.downloaded.items, 1);
    assert_eq!(outcome.missing.len(), 1);
    assert!(!outcome.complete);
    let failure = outcome.missing[0]
        .failure
        .as_ref()
        .expect("404 retains repair context");
    assert_eq!(failure.library_id, library);
    assert_eq!(failure.generation, remote_head.generation);
    assert_eq!(failure.root_version, remote_head.version);
    assert_eq!(failure.digest, missing_digest);
    assert_eq!(failure.byte_len, songs[1].1.len() as u64);
    assert_eq!(failure.physical_key, old_key);
    assert_eq!(failure.reason, RepairReason::Missing);
    assert_eq!(local_control_songs(&b), 1);
    assert!(!b.files.contains(b.root, "media/restore/1.flac"));

    // Another complete device repairs the missing original in a fresh space.
    let a_files = MemoryFiles::new();
    let a_root = LibraryRootId::from_uuid(Uuid::from_u128(0xb500));
    a_files.put(a_root, "media/one.flac", &songs[1].1);
    let source = RepairSource {
        path: LibraryRelativePath::new("media/one.flac").unwrap(),
    };
    let repair = Repair {
        version: &counting,
        content: &counting,
        originals: &a_files,
        root: a_root,
    };
    let inspection = repair.inspect(failure, Some(&source)).unwrap();
    assert_eq!(inspection.action, MaintenanceRepairAction::Repair);
    let repaired = repair.confirm(&inspection, Some(&source)).unwrap();
    assert!(matches!(
        repaired.status,
        RepairStatus::Repaired { created: true }
    ));
    let repaired_resource = repaired.resource.unwrap();
    assert_eq!(repaired_resource.digest, missing_digest);
    assert_eq!(repaired_resource.songs, vec![songs[1].0]);
    assert_ne!(repaired_resource.resource_space_id, old_space);
    assert_ne!(repaired_resource.key(), old_key);
    assert_eq!(
        store.0.lock().unwrap().objects.get(&old_key),
        None,
        "old key is not resurrected"
    );

    // The repair device is offline now. C retries against the current key.
    let restored_evidence = Evidence {
        verified: BTreeMap::from([(songs[0].0, audio(&songs[0].1))]),
        uncertain: BTreeSet::new(),
    };
    counting.reset();
    let preview = join(&b, &counting)
        .preview(&restored_evidence, &options())
        .unwrap();
    assert_eq!(preview.download.items, 1);
    assert_eq!(preview.upload.items, 0);
    assert_eq!(counting.opens(), 0, "preview does not probe originals");

    // Corrupt the new object: the gap must stay open until bytes verify.
    let good_new = store
        .0
        .lock()
        .unwrap()
        .objects
        .get(&repaired_resource.key())
        .cloned()
        .unwrap();
    store
        .0
        .lock()
        .unwrap()
        .objects
        .insert(repaired_resource.key(), b"corrupt-new-bytes".to_vec());
    let failed = join(&b, &counting)
        .confirm(&preview, &restored_evidence, &options())
        .unwrap();
    assert_eq!(failed.downloaded.items, 0);
    assert_eq!(failed.missing.len(), 1);
    assert!(!failed.complete);
    let corrupt = failed.missing[0].failure.as_ref().unwrap();
    assert_eq!(corrupt.reason, RepairReason::Corrupt);
    assert_eq!(corrupt.physical_key, repaired_resource.key());
    assert_eq!(corrupt.root_version, remote_head.version + 2);
    assert_eq!(local_control_songs(&b), 1);
    assert!(!b.files.contains(b.root, "media/restore/1.flac"));

    store
        .0
        .lock()
        .unwrap()
        .objects
        .insert(repaired_resource.key(), good_new);
    counting.reset();
    let preview = join(&b, &counting)
        .preview(&restored_evidence, &options())
        .unwrap();
    assert_eq!(preview.download.items, 1);
    assert_eq!(counting.opens(), 0);
    let outcome = join(&b, &counting)
        .confirm(&preview, &restored_evidence, &options())
        .unwrap();
    assert_eq!(outcome.downloaded.items, 1);
    assert!(outcome.missing.is_empty());
    assert!(outcome.complete);
    assert_eq!(local_control_songs(&b), 2);
    assert_eq!(
        b.files.get(b.root, "media/restore/1.flac").unwrap(),
        songs[1].1
    );
    assert_eq!(counting.opens(), 1, "only the missing object is fetched");
    assert_eq!(counting.creates(), 0);
    assert_eq!(remote_songs(&store), 2);
}
