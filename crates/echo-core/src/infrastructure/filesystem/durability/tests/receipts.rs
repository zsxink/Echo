//! Real directory round trips and simulated failures at migration barriers.
use super::*;
use crate::infrastructure::filesystem::control_plane::ReceiptMode;
use std::fs;

fn large(library: LibraryId) -> LibraryBatch {
    let mut value = batch(library, uuid::Uuid::new_v4(), "portable");
    value.state.push(DurableStateChange::new(
        StateKind::Pending,
        uuid::Uuid::new_v4(),
        serde_json::json!({"frozen": "history".repeat(4096)}),
    ));
    value
}

fn compact(registry: &RootRegistry, root: LibraryRootId, hook: &mut Hook<'_>) -> Result<(), Error> {
    checkpoint::compact(
        registry,
        &ValidationCache::default(),
        root,
        &chain(registry, root)?,
        hook,
    )?;
    Ok(())
}

#[test]
fn receipt_conversion_is_opt_in_idempotent_and_reversible() {
    let (dir, registry, root, library, plane) = fixture();
    let change = large(library);
    let small = batch(library, uuid::Uuid::new_v4(), "small");
    let saved = commit(&registry, root, &change).unwrap();
    commit(&registry, root, &small).unwrap();
    compact(&registry, root, &mut |_, _| Ok(())).unwrap();
    let path = dir.path().join(receipt(change.operation_id));
    let original = fs::read(&path).unwrap();
    let anchor = fs::read(dir.path().join(ANCHOR)).unwrap();
    fs::remove_file(dir.path().join("echo/write.lock")).unwrap();
    let preview = plane.maintain_receipts(root, ReceiptMode::Preview).unwrap();
    assert_eq!((preview.inspected, preview.changed), (2, 1));
    assert!(preview.after_bytes < preview.before_bytes);
    assert!(!dir.path().join("echo/write.lock").exists());
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(manifest(&registry, root).unwrap().format_version, 3);
    assert_eq!(
        plane
            .maintain_receipts(root, ReceiptMode::Compress)
            .unwrap(),
        preview
    );
    assert_eq!(manifest(&registry, root).unwrap().format_version, 4);
    assert_eq!(
        plane
            .maintain_receipts(root, ReceiptMode::Compress)
            .unwrap()
            .changed,
        0
    );
    assert_eq!(
        read_operation(&registry, root, change.operation_id)
            .unwrap()
            .unwrap()
            .batch,
        change
    );
    assert_eq!(commit(&registry, root, &change).unwrap(), saved);
    let mut conflicting = change;
    conflicting.state.clear();
    assert!(commit(&registry, root, &conflicting).is_err());
    assert_eq!(fs::read(dir.path().join(ANCHOR)).unwrap(), anchor);
    let restored = plane.maintain_receipts(root, ReceiptMode::Restore).unwrap();
    assert_eq!(restored.after_bytes, preview.before_bytes);
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(manifest(&registry, root).unwrap().format_version, 3);
}

#[test]
fn receipt_new_compaction_and_gc_recover_without_plain_redo() {
    let (dir, registry, root, library, plane) = fixture();
    plane
        .maintain_receipts(root, ReceiptMode::Compress)
        .unwrap();
    enable_journal(&registry, root, &mut |_, _| Ok(())).unwrap();
    let change = large(library);
    commit(&registry, root, &change).unwrap();
    let path = dir.path().join(receipt(change.operation_id));
    compact(&registry, root, &mut |phase, _| {
        if phase == "receipt:rename" {
            Err(fail())
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    let frame = fs::read_to_string(&path).unwrap();
    assert!(receipt_codec::unpack(frame.clone()).unwrap().1);
    // No durable anchor yet. Offline maintenance cannot reclaim this file.
    assert!(plane.maintain_receipts(root, ReceiptMode::Restore).is_err());
    compact(&registry, root, &mut |phase, index| {
        if phase == "gc:remove" && index == 0 {
            Err(fail())
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert!(!dir
        .path()
        .join(relative(change.operation_id, "prepared.json"))
        .exists());
    assert_eq!(fs::read_to_string(&path).unwrap(), frame);
    recover(&registry, root).unwrap();
    assert_eq!(
        operation_status(&registry, root, change.operation_id)
            .unwrap()
            .unwrap()
            .library_commit_seq,
        1
    );
    assert_eq!(
        commit(&registry, root, &change).unwrap().library_commit_seq,
        1
    );
}

#[test]
fn receipt_upgrade_and_downgrade_retry_after_interrupted_publication() {
    for phase in [
        "receipt_version:rename",
        "receipt_convert:file_sync",
        "receipt_convert:rename",
        "receipt_convert:directory_sync",
    ] {
        let (dir, registry, root, library, plane) = fixture();
        let change = large(library);
        commit(&registry, root, &change).unwrap();
        compact(&registry, root, &mut |_, _| Ok(())).unwrap();
        let path = dir.path().join(receipt(change.operation_id));
        let original = fs::read(&path).unwrap();
        for mode in [ReceiptMode::Compress, ReceiptMode::Restore] {
            receipt_maintenance::maintain(
                &registry,
                &ValidationCache::default(),
                root,
                mode,
                &mut |name, _| {
                    if name == phase {
                        Err(fail())
                    } else {
                        Ok(())
                    }
                },
            )
            .unwrap_err();
            if manifest(&registry, root).unwrap().format_version == 3 {
                assert_eq!(fs::read(&path).unwrap(), original);
            }
            assert_eq!(
                read_operation(&registry, root, change.operation_id)
                    .unwrap()
                    .unwrap()
                    .batch,
                change
            );
            plane.maintain_receipts(root, mode).unwrap();
        }
        assert_eq!(fs::read(path).unwrap(), original);
    }
}

#[test]
fn receipt_conversion_refuses_busy_writer_and_corrupt_evidence() {
    let (dir, registry, root, library, plane) = fixture();
    let change = large(library);
    commit(&registry, root, &change).unwrap();
    compact(&registry, root, &mut |_, _| Ok(())).unwrap();
    let path = dir.path().join(receipt(change.operation_id));
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.path().join("echo/write.lock"))
        .unwrap();
    fs2::FileExt::try_lock_exclusive(&lock).unwrap();
    assert!(plane
        .maintain_receipts(root, ReceiptMode::Compress)
        .is_err());
    drop(lock);
    assert_eq!(manifest(&registry, root).unwrap().format_version, 3);
    plane
        .maintain_receipts(root, ReceiptMode::Compress)
        .unwrap();
    let mut frame = fs::read(&path).unwrap();
    frame.truncate(frame.len() / 2);
    fs::write(&path, &frame).unwrap();
    assert!(operation_status(&registry, root, change.operation_id).is_err());
    assert!(commit(&registry, root, &change).is_err());
    assert!(plane.maintain_receipts(root, ReceiptMode::Restore).is_err());
    assert_eq!(manifest(&registry, root).unwrap().format_version, 4);
    assert_eq!(fs::read(&path).unwrap(), frame);
}

#[test]
fn receipt_replacement_rechecks_staged_path_and_preserves_private_access() {
    let (dir, registry, root, library, plane) = fixture();
    let change = large(library);
    commit(&registry, root, &change).unwrap();
    compact(&registry, root, &mut |_, _| Ok(())).unwrap();
    let path = dir.path().join(receipt(change.operation_id));
    let original = fs::read(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    receipt_maintenance::maintain(
        &registry,
        &ValidationCache::default(),
        root,
        ReceiptMode::Compress,
        &mut |phase, _| {
            if phase == "receipt_convert:file_sync" {
                let temp = fs::read_dir(path.parent().unwrap())
                    .unwrap()
                    .map(|e| e.unwrap().path())
                    .find(|p| p.file_name().unwrap().to_string_lossy().contains(".tmp-"))
                    .unwrap();
                fs::rename(&temp, dir.path().join("moved")).unwrap();
                fs::write(&temp, b"unverified replacement").unwrap();
            }
            Ok(())
        },
    )
    .unwrap_err();
    assert_eq!(fs::read(&path).unwrap(), original);
    for mode in [ReceiptMode::Compress, ReceiptMode::Restore] {
        plane.maintain_receipts(root, mode).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        }
    }
}

#[test]
fn receipt_preflight_refuses_misplaced_files_before_changing_format() {
    let (dir, registry, root, library, plane) = fixture();
    let change = large(library);
    commit(&registry, root, &change).unwrap();
    compact(&registry, root, &mut |_, _| Ok(())).unwrap();
    let path = dir.path().join(receipt(change.operation_id));
    let other = uuid::Uuid::new_v4();
    let target = dir.path().join(receipt(other));
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::copy(&path, &target).unwrap();
    assert!(plane
        .maintain_receipts(root, ReceiptMode::Compress)
        .is_err());
    assert_eq!(manifest(&registry, root).unwrap().format_version, 3);
    assert_eq!(fs::read(&path).unwrap(), fs::read(target).unwrap());
}

#[test]
fn receipt_batch_retry_syncs_every_shard_before_downgrade() {
    let (dir, registry, root, library, plane) = fixture();
    // Two receipts share a shard, the third has its own. The first failure
    // leaves only the first shard renamed, without any directory barrier.
    let mut paths = Vec::new();
    for prefix in [0x1101_u128, 0x1102, 0x2201] {
        let mut change = large(library);
        change.operation_id = uuid::Uuid::from_u128(prefix << 112);
        commit(&registry, root, &change).unwrap();
        paths.push(dir.path().join(receipt(change.operation_id)));
    }
    compact(&registry, root, &mut |_, _| Ok(())).unwrap();
    let originals: Vec<_> = paths.iter().map(|p| fs::read(p).unwrap()).collect();

    for mode in [ReceiptMode::Compress, ReceiptMode::Restore] {
        let mut renamed = 0;
        receipt_maintenance::maintain(
            &registry,
            &ValidationCache::default(),
            root,
            mode,
            &mut |phase, _| {
                assert_ne!(phase, "receipt_convert:directory_sync");
                if phase == "receipt_convert:rename" {
                    renamed += 1;
                    if renamed == 2 {
                        return Err(fail());
                    }
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(renamed, 2);
        assert_eq!(manifest(&registry, root).unwrap().format_version, 4);
        for (index, path) in paths.iter().enumerate() {
            let (raw, packed) = receipt_codec::unpack(fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(raw.as_bytes(), originals[index]);
            assert_eq!(packed, (index < 2) == (mode == ReceiptMode::Compress));
        }

        let mut synced = 0;
        let report = receipt_maintenance::maintain(
            &registry,
            &ValidationCache::default(),
            root,
            mode,
            &mut |phase, _| {
                if phase == "receipt_convert:directory_sync" {
                    synced += 1;
                }
                if phase == "receipt_version:rename" {
                    assert_eq!(synced, 6);
                }
                Ok(())
            },
        )
        .unwrap();
        // Two shards plus operations, state, echo and root, once each.
        assert_eq!(synced, 6);
        assert_eq!(report.changed, 1);
        assert_eq!(plane.maintain_receipts(root, mode).unwrap().changed, 0);
    }
    assert_eq!(manifest(&registry, root).unwrap().format_version, 3);
    for (path, original) in paths.iter().zip(originals) {
        assert_eq!(fs::read(path).unwrap(), original);
    }
}

#[test]
fn receipt_failed_parallel_validation_cannot_publish_the_fence() {
    let (dir, registry, root, library, plane) = fixture();
    let mut paths = Vec::new();
    for _ in 0..4 {
        let change = large(library);
        commit(&registry, root, &change).unwrap();
        paths.push(dir.path().join(receipt(change.operation_id)));
    }
    compact(&registry, root, &mut |_, _| Ok(())).unwrap();
    paths.sort();
    // Keep the JSON valid. With three workers, the first job is checked
    // when the queue fills and the last one when the queue drains.
    for index in [0, 3] {
        let raw = fs::read_to_string(&paths[index]).unwrap();
        let tampered = raw.replacen("history", "changed", 1);
        assert_ne!(tampered, raw);
        fs::write(&paths[index], &tampered).unwrap();
        let before: Vec<_> = paths.iter().map(|p| fs::read(p).unwrap()).collect();
        for mode in [ReceiptMode::Preview, ReceiptMode::Compress] {
            assert!(plane.maintain_receipts(root, mode).is_err());
            assert_eq!(manifest(&registry, root).unwrap().format_version, 3);
            for (path, bytes) in paths.iter().zip(&before) {
                assert_eq!(&fs::read(path).unwrap(), bytes);
            }
        }
        fs::write(&paths[index], raw).unwrap();
    }
}
