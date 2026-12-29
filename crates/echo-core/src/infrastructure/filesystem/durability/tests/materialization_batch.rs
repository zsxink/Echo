//! D17: a caught-up batch publishes one materialization checkpoint per bounded
//! group instead of one per commit, and an interrupted group still converges.
use super::*;
use crate::application::ports::{LibraryWriteSessionPort, ProjectionReplayMode};

/// Append journal-only commits: the write session tracks their after-images
/// without materializing, exactly like a sync cycle's remote apply does. A
/// write session is consumed by one commit, so each change opens its own.
fn journal_only(plane: &RootControlPlane, root: LibraryRootId, library: LibraryId, count: usize) {
    for index in 0..count {
        let mut session = plane.begin_write(root).unwrap().expect("write session");
        session
            .commit(&batch(
                library,
                uuid::Uuid::new_v4(),
                &format!("batched change {index}"),
            ))
            .unwrap();
    }
}

fn catch_up_counting_checkpoints(
    registry: &RootRegistry,
    root: LibraryRootId,
    hook: &mut Hook<'_>,
) -> Result<LibraryReplay, Error> {
    super::catch_up_projection(registry, &ValidationCache::default(), root, None, hook)
        .map(WriteSessionState::into_replay)
}

#[test]
fn a_caught_up_batch_publishes_one_checkpoint_per_group_not_per_commit() {
    let (_dir, registry, root, library, plane) = fixture();
    // One more than a compaction window, so the batch needs two groups.
    journal_only(&plane, root, library, WINDOW + 8);

    let mut checkpoints = 0_usize;
    let replay = catch_up_counting_checkpoints(&registry, root, &mut |phase, _| {
        if phase == "checkpoint" {
            checkpoints += 1;
        }
        Ok(())
    })
    .unwrap();

    assert_eq!(replay.head().unwrap().0, (WINDOW + 8) as u64);
    assert_eq!(
        checkpoints, 2,
        "a batch of {WINDOW}+8 commits must publish two checkpoints, not one per commit"
    );
    // The published watermark is the last materialized commit, never ahead of it.
    let checkpoint = super::materialization_checkpoint(&registry, root).unwrap();
    assert_eq!(checkpoint.seq, (WINDOW + 8) as u64);
    assert_eq!(
        checkpoint.head.as_deref(),
        replay
            .commits
            .last()
            .map(|c| c.digest.as_str())
            .or_else(|| replay.checkpoint.as_ref().map(|c| c.head_digest.as_str()))
    );
}

/// An interruption inside a group leaves the materialization watermark behind
/// the journal. That is the allowed LD-01 lag: the persisted head still proves
/// the journal, and a later pass re-materializes the same content-addressed
/// files and converges on the same head.
#[test]
fn an_interrupted_group_leaves_a_lagging_watermark_that_converges() {
    let (_dir, registry, root, library, plane) = fixture();
    journal_only(&plane, root, library, WINDOW + 8);

    // Fail while materializing the last group's records: its checkpoint is
    // never published.
    let mut records = 0_usize;
    let failed = catch_up_counting_checkpoints(&registry, root, &mut |phase, _| {
        if phase == "record" {
            records += 1;
            if records == WINDOW + 4 {
                return Err(fail());
            }
        }
        Ok(())
    });
    assert!(failed.is_err());

    let lagging = super::materialization_checkpoint(&registry, root).unwrap();
    assert_eq!(
        lagging.seq, WINDOW as u64,
        "only the first group reached a published watermark"
    );
    assert_eq!(
        persisted_head_sequence(&registry, root).unwrap(),
        Some((WINDOW + 8) as u64),
        "the journal head is durable independently of the materialization lag"
    );

    let replay = catch_up_counting_checkpoints(&registry, root, &mut |_, _| Ok(())).unwrap();
    assert_eq!(replay.head().unwrap().0, (WINDOW + 8) as u64);
    assert_eq!(
        super::materialization_checkpoint(&registry, root)
            .unwrap()
            .seq,
        (WINDOW + 8) as u64
    );
    // Strict recovery audits the converged tree and agrees with the journal.
    assert_eq!(
        recover(&registry, root).unwrap().head().unwrap().0,
        (WINDOW + 8) as u64
    );
}

/// A read-only projection must still see the whole journal, whether or not the
/// materialization watermark caught up.
#[test]
fn a_read_only_replay_does_not_depend_on_the_materialization_watermark() {
    let (_dir, registry, root, library, plane) = fixture();
    journal_only(&plane, root, library, 8);
    assert_eq!(
        super::materialization_checkpoint(&registry, root)
            .unwrap()
            .seq,
        0,
        "journal-only writes never publish a materialization checkpoint"
    );
    let read_only = plane
        .replay_projection(root, ProjectionReplayMode::ReadOnly)
        .unwrap();
    assert_eq!(read_only.head().unwrap().0, 8);

    let materialized = plane
        .replay_projection(root, ProjectionReplayMode::Materialize)
        .unwrap();
    assert_eq!(materialized.head().unwrap().0, 8);
    assert_eq!(
        super::materialization_checkpoint(&registry, root)
            .unwrap()
            .seq,
        8,
        "a batch shorter than a group publishes exactly one checkpoint"
    );
}
