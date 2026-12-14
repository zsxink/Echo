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
