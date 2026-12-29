//! The read-only replay, the catch-up and the operation status query share one
//! verified replay result while the journal and the published anchor hold.
use super::*;
use crate::application::ports::ProjectionReplayMode;

/// Every published snapshot leaf, coverage or materialization.
fn leaves(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut found = std::fs::read_dir(dir.join("echo/state/checkpoint-chunks"))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_file())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    found.sort();
    found
}

/// The published file set and its sizes.
fn listing(dir: &std::path::Path) -> Vec<(String, u64)> {
    let mut files = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                files.push((
                    path.strip_prefix(dir)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    entry.metadata().unwrap().len(),
                ));
            }
        }
    }
    files.sort();
    files
}

/// Publish a coverage anchor without removing the covered transactions.
fn publish_anchor(
    registry: &RootRegistry,
    plane: &RootControlPlane,
    root: LibraryRootId,
) -> Result<(), Error> {
    checkpoint::compact(
        registry,
        &plane.validation_cache,
        root,
        &chain(registry, root)?,
        &mut |phase, _| {
            if phase.starts_with("coverage_gc") {
                return Err(fail());
            }
            Ok(())
        },
    )?;
    Ok(())
}

#[test]
fn replay_cache_compaction_publishes_the_baseline_a_full_reread_returns() {
    let (_dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "compacted");
    commit(&registry, root, &change).unwrap();

    let image = checkpoint::compact(
        &registry,
        &plane.validation_cache,
        root,
        &chain(&registry, root).unwrap(),
        &mut |_, _| Ok(()),
    )
    .unwrap()
    .expect("a replay with a head compacts into an anchor");

    // The published image is exactly what a full journal re-read produces.
    let reread = chain(&registry, root).unwrap();
    assert_eq!(Some(&image), reread.checkpoint.as_ref());
    let verified = plane.recover(root).unwrap().checkpoint.unwrap();
    assert!(Arc::ptr_eq(&image, &verified));
    assert!(reread.commits.is_empty());
}

#[test]
fn replay_cache_readonly_replay_reuses_the_verified_coverage_image() {
    let (dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "coverage");
    commit(&registry, root, &change).unwrap();
    checkpoint::compact(
        &registry,
        &plane.validation_cache,
        root,
        &chain(&registry, root).unwrap(),
        &mut |_, _| Ok(()),
    )
    .unwrap();

    let warm = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    assert!(warm.commits.is_empty());
    let published = leaves(dir.path());
    assert!(!published.is_empty());
    for leaf in &published {
        std::fs::remove_file(leaf).unwrap();
    }

    // The cached replay answers without reading a single coverage leaf.
    let cached = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    assert_eq!(cached, warm);
    assert!(std::sync::Arc::ptr_eq(
        cached.checkpoint.as_ref().unwrap(),
        warm.checkpoint.as_ref().unwrap(),
    ));

    // A cold adapter has to read those leaves and can no longer answer.
    let cold = RootControlPlane::new(registry);
    assert!(cold
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .is_err());
}

#[test]
fn replay_cache_readonly_replay_takes_no_write_lock_and_writes_nothing() {
    let (dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "read-only");
    commit(&registry, root, &change).unwrap();
    let lock = dir.path().join("echo/write.lock");
    let _ = std::fs::remove_file(&lock);
    let before = listing(dir.path());

    plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    plane.operation_status(root, change.operation_id).unwrap();

    assert!(!lock.exists(), "a read path must not take the writer lock");
    assert_eq!(listing(dir.path()), before, "a read path must not write");
}

#[test]
fn replay_cache_operation_status_reuses_the_replay_and_keeps_operation_validation() {
    let (dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "status");
    commit(&registry, root, &change).unwrap();
    plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();

    let status = plane.operation_status(root, change.operation_id).unwrap();
    let status = status.expect("the committed operation has a durable status");
    assert_eq!(status.library_commit_seq, 1);

    // The operation's own body is still validated against its digest.
    let prepared = dir
        .path()
        .join(relative(change.operation_id, "prepared.json"));
    let raw = std::fs::read_to_string(&prepared).unwrap();
    let tampered = raw.replace("status", "tampered");
    assert_ne!(raw, tampered);
    std::fs::write(&prepared, tampered).unwrap();
    assert!(plane.operation_status(root, change.operation_id).is_err());
}

#[test]
fn replay_cache_operation_status_does_not_reread_the_coverage_shards() {
    let (dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "status-shards");
    commit(&registry, root, &change).unwrap();
    checkpoint::compact(
        &registry,
        &plane.validation_cache,
        root,
        &chain(&registry, root).unwrap(),
        &mut |_, _| Ok(()),
    )
    .unwrap();
    plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();

    // The status query needs the replay and the operation's own evidence, not
    // the coverage shards a full journal re-read would have to load.
    let published = leaves(dir.path());
    assert!(
        !published.is_empty(),
        "the compaction published coverage leaves"
    );
    for leaf in &published {
        std::fs::remove_file(leaf).unwrap();
    }

    let status = plane
        .operation_status(root, change.operation_id)
        .unwrap()
        .expect("the committed operation has a durable status");
    assert_eq!(status.library_commit_seq, 1);
}

#[test]
fn replay_cache_published_coverage_anchor_invalidates_the_cached_replay() {
    let (_dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "anchor");
    commit(&registry, root, &change).unwrap();

    let warm = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    assert!(warm.checkpoint.is_none(), "no anchor is published yet");

    // The anchor becomes visible before the covered transactions are removed.
    // The journal fingerprint alone cannot see that window.
    publish_anchor(&registry, &plane, root).unwrap_err();

    let after = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    let anchor = after
        .checkpoint
        .expect("the published anchor is the new baseline");
    assert_eq!(anchor.library_commit_seq, 1);
    assert!(after.commits.is_empty());
}

#[test]
fn replay_cache_changed_journal_invalidates_the_cached_replay() {
    let (_dir, registry, root, library, plane) = fixture();
    let first = batch(library, uuid::Uuid::new_v4(), "first");
    commit(&registry, root, &first).unwrap();
    let warm = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    assert_eq!(warm.commits.len(), 1);

    let second = batch(library, uuid::Uuid::new_v4(), "second");
    commit(&registry, root, &second).unwrap();
    let after = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    assert_eq!(after.commits.len(), 2);
}

#[test]
fn replay_cache_strict_recovery_still_audits_materialized_bytes() {
    let (dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "strict");
    commit(&registry, root, &change).unwrap();
    plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();

    let mut record = None;
    let mut folders = vec![dir.path().join("echo/records")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else {
                record = Some(path);
            }
        }
    }
    let record = record.expect("the commit materializes a record");
    std::fs::write(&record, b"corrupted").unwrap();

    // Strict recovery remains the byte-auditing boundary.
    assert!(plane.recover(root).is_err());
}

#[test]
fn replay_cache_phase_events_carry_only_the_stage_name_and_its_duration() {
    let guard = crate::logging::init_test_logger();
    let (_dir, registry, root, library, _) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "traced");
    commit(&registry, root, &change).unwrap();

    // A phase callsite is registered once, by whichever thread reaches it
    // first. Another test thread has no subscriber installed, so that first
    // registration caches the interest as "never" and the event would never
    // reach this capture. Re-evaluate the cached interest against the live
    // dispatchers before asserting.
    tracing::callsite::rebuild_interest_cache();
    chain(&registry, root).unwrap();

    let stages: Vec<String> = guard
        .drain_json()
        .into_iter()
        .filter(|line| line.contains("\"target\":\"echo::durability_performance\""))
        .collect();
    assert!(
        !stages.is_empty(),
        "the durability stages must be observable"
    );
    for line in &stages {
        assert!(
            line.contains("\"phase\":"),
            "the stage name is missing: {line}"
        );
        assert!(
            line.contains("\"elapsed_ms\":"),
            "the duration is missing: {line}"
        );
        assert!(
            !line.contains('/'),
            "a stage event must not carry a path: {line}"
        );
    }
}

#[test]
fn replay_cache_catch_up_reuses_the_cached_replay_and_refreshes_it() {
    let (_dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "catch-up");
    commit(&registry, root, &change).unwrap();
    checkpoint::compact(
        &registry,
        &plane.validation_cache,
        root,
        &chain(&registry, root).unwrap(),
        &mut |_, _| Ok(()),
    )
    .unwrap();

    let warm = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    let counts = plane.validation_cache.counts();

    // The catch-up advances the projection from the cached replay; it does not
    // read the coverage image again.
    let caught = plane
        .replay_projection(root, ProjectionReplayMode::Materialize)
        .unwrap();
    assert_eq!(caught, warm);
    assert_eq!(plane.validation_cache.counts(), counts);

    // The catch-up refreshed the entry, so the read path still answers from it.
    let again = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    assert_eq!(again, warm);
    assert_eq!(plane.validation_cache.counts(), counts);
}

#[test]
fn strict_recovery_shares_a_live_image_but_rechecks_the_published_bytes() {
    let (dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "checked");
    commit(&registry, root, &change).unwrap();
    checkpoint::compact(
        &registry,
        &plane.validation_cache,
        root,
        &chain(&registry, root).unwrap(),
        &mut |_, _| Ok(()),
    )
    .unwrap();

    let warm = plane.recover(root).unwrap().checkpoint.unwrap();
    let again = plane.recover(root).unwrap().checkpoint.unwrap();
    assert!(Arc::ptr_eq(&warm, &again));
    assert_eq!(plane.persisted_head_sequence(root).unwrap(), Some(1));

    let raw = std::fs::read(dir.path().join(ANCHOR)).unwrap();
    let coverage: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    let digest = coverage["record_snapshot"]["shards"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .as_str()
        .unwrap();
    let leaf = dir
        .path()
        .join(format!("echo/state/checkpoint-chunks/{digest}.json"));
    let contents = std::fs::read_to_string(&leaf).unwrap();
    let damaged = contents.replace("checked", "damaged");
    assert_ne!(damaged, contents);
    assert_eq!(damaged.len(), contents.len());
    std::fs::write(&leaf, damaged).unwrap();
    assert!(plane.recover(root).is_err());
    assert!(plane.persisted_head_sequence(root).is_err());
    assert!(plane.list_records(root, RecordKind::Playlist).is_err());
    std::fs::write(&leaf, contents).unwrap();
    assert_eq!(plane.persisted_head_sequence(root).unwrap(), Some(1));

    let foreign = LibraryManifest::new(LibraryId::from_uuid(uuid::Uuid::new_v4()), "other");
    std::fs::write(
        dir.path().join("echo/manifest.json"),
        serde_json::to_vec(&foreign).unwrap(),
    )
    .unwrap();
    assert!(plane.recover(root).is_err());
    assert!(plane.persisted_head_sequence(root).is_err());
}

#[test]
fn verified_image_does_not_outlive_its_last_reader() {
    let (_dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "unpinned");
    commit(&registry, root, &change).unwrap();
    checkpoint::compact(
        &registry,
        &plane.validation_cache,
        root,
        &chain(&registry, root).unwrap(),
        &mut |_, _| Ok(()),
    )
    .unwrap();
    let loaded = checkpoint::load(&registry, &plane.validation_cache, root)
        .unwrap()
        .unwrap();
    let weak = Arc::downgrade(&loaded);
    drop(loaded);
    assert!(weak.upgrade().is_none());
}

#[test]
fn materialization_proof_rejects_a_leaf_lost_after_recovery() {
    let (dir, registry, root, library, plane) = fixture();
    commit(
        &registry,
        root,
        &batch(library, uuid::Uuid::new_v4(), "verified"),
    )
    .unwrap();
    let state = super::super::recover(&registry, &plane.validation_cache, root).unwrap();
    let proof = state.materialization_proof(&registry).unwrap();
    assert_eq!(proof.is_some(), cfg!(unix));
    if let Some(proof) = proof {
        assert!(materialization_current(
            &registry,
            &plane.validation_cache,
            root,
            state.replay(),
            &proof,
        )
        .unwrap());
    }
    let leaf = leaves(dir.path()).pop().expect("materialization leaf");
    std::fs::remove_file(leaf).unwrap();
    assert!(state.materialization_proof(&registry).is_err());
}

#[test]
fn noop_catch_up_reuses_only_the_exact_materialized_checkpoint() {
    let (dir, registry, root, library, plane) = fixture();
    commit(
        &registry,
        root,
        &batch(library, uuid::Uuid::new_v4(), "indexed"),
    )
    .unwrap();
    let warm = plane
        .replay_projection(root, ProjectionReplayMode::Materialize)
        .unwrap();
    let marker = dir.path().join(CHECKPOINT);
    let raw = std::fs::read(&marker).unwrap();
    let leaf = leaves(dir.path()).pop().expect("materialization leaf");
    let original = std::fs::read(&leaf).unwrap();
    for damaged in [true, false] {
        if damaged {
            let modified = std::fs::metadata(&leaf).unwrap().modified().unwrap();
            std::fs::write(&leaf, vec![b'x'; original.len()]).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&leaf)
                .unwrap()
                .set_modified(modified)
                .unwrap();
        } else {
            std::fs::remove_file(&leaf).unwrap();
        }
        assert!(plane
            .replay_projection(root, ProjectionReplayMode::Materialize)
            .is_err());
        assert!(plane.recover(root).is_err());
        assert_eq!(
            plane
                .replay_projection(root, ProjectionReplayMode::ReadOnly)
                .unwrap(),
            warm
        );
        std::fs::write(&leaf, &original).unwrap();
    }
    assert_eq!(
        plane
            .replay_projection(root, ProjectionReplayMode::Materialize)
            .unwrap(),
        warm
    );
    let mut changed: Checkpoint = serde_json::from_slice(&raw).unwrap();
    changed.head = Some("c".repeat(64));
    std::fs::write(&marker, serde_json::to_vec(&changed).unwrap()).unwrap();
    assert!(plane
        .replay_projection(root, ProjectionReplayMode::Materialize)
        .is_err());
}

#[test]
fn journal_only_overlay_never_proves_a_materialized_head() {
    use crate::application::ports::LibraryWriteSessionPort;
    let (_dir, registry, root, library, plane) = fixture();
    commit(
        &registry,
        root,
        &batch(library, uuid::Uuid::new_v4(), "first"),
    )
    .unwrap();
    plane.recover(root).unwrap();
    plane
        .begin_write(root)
        .unwrap()
        .unwrap()
        .commit(&batch(library, uuid::Uuid::new_v4(), "second"))
        .unwrap();
    assert_eq!(materialization_checkpoint(&registry, root).unwrap().seq, 1);
    plane
        .replay_projection(root, ProjectionReplayMode::Materialize)
        .unwrap();
    assert_eq!(materialization_checkpoint(&registry, root).unwrap().seq, 2);
    assert_eq!(plane.recover(root).unwrap().head().unwrap().0, 2);
}

#[test]
fn replay_cache_invalidates_when_an_existing_preparation_is_committed() {
    let (_dir, registry, root, library, plane) = fixture();
    let change = batch(library, uuid::Uuid::new_v4(), "retried");
    commit_with_hook(&registry, root, &change, &mut |phase, _| {
        if phase == "prepared" {
            Err(fail())
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    let before = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    assert!(before.head().is_none());
    commit(&registry, root, &change).unwrap();
    let after = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    assert_eq!(after.head().unwrap().0, 1);
}
