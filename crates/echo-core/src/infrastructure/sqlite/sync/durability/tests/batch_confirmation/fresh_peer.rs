//! A fresh peer batch stops at its first rejection; a re-anchored resend repairs it.
use super::*;

/// Compare the wire protocol's legacy and batched host paths with real
/// directory transactions. Timings exclude fixture creation and peer setup.
#[test]
#[ignore = "manual disk-backed host confirmation measurement"]
fn measure_fresh_peer_confirmation_batches() {
    use crate::application::sync::ConfirmHostMutation;

    for width in [1usize, 8, 8, 1] {
        let f = fixture();
        f.db.configure_library_control(plane(&f));
        let peer = DeviceId::new();
        f.db.authorize_sync_peer(f.b_binding, peer, "peer".into(), "test-token".into())
            .unwrap();
        let checkpoint = RecordingCheckpoint::default();
        let mut previous = None;
        let entries: Vec<_> = (1..=32)
            .map(|seq| {
                let mut candidate = candidate(&f, seq, previous);
                candidate.origin_device_id = peer;
                previous = Some(candidate.mutation_id);
                BatchConfirmationEntry {
                    candidate,
                    changed_at_ms: Some(seq),
                }
            })
            .collect();
        let timer = std::time::Instant::now();
        for chunk in entries.chunks(width) {
            if width == 1 {
                let entry = &chunk[0];
                ConfirmHostMutation::new(&f.db, &checkpoint)
                    .execute_at(f.b_binding, &entry.candidate, entry.changed_at_ms)
                    .unwrap();
            } else {
                let staged =
                    f.db.stage_fresh_peer_batch(f.b_binding, chunk)
                        .unwrap()
                        .unwrap();
                ConfirmHostMutationBatch::new(&f.db, &checkpoint)
                    .publish_staged(&staged)
                    .unwrap();
            }
        }
        let elapsed = timer.elapsed();
        let advances = checkpoint.0.lock().unwrap().len();
        assert_eq!(advances, entries.len() / width);
        let commits =
            f.db.published_commits_after(
                f.b_binding,
                crate::domain::sync::CommitSeq::GENESIS,
                [0; 32],
                64,
            )
            .unwrap();
        assert_eq!(commits.len(), entries.len());
        eprintln!(
            "32 peer edits, batch size {width}: {advances} checkpoint advances in {elapsed:.3?}"
        );
    }
}

/// Task 23.4: a predecessor rejection is the one retryable outcome, and the
/// sender repairs it by re-anchoring onto the host's cursor. Re-anchoring keeps
/// the mutation identity but rewrites the envelope (`origin_seq` and
/// `previous_mutation_id`), which changes the candidate digest. The retry must
/// therefore be recognized *before* the digest is compared, otherwise the
/// repair itself would be refused as "same identity, different content".
#[test]
fn re_anchored_resend_of_a_retryable_identity_is_confirmed() {
    use crate::application::sync::ConfirmHostMutation;

    let f = fixture();
    f.db.configure_library_control(plane(&f));
    let peer = DeviceId::new();
    f.db.authorize_sync_peer(f.b_binding, peer, "peer".into(), "test-token".into())
        .unwrap();
    let checkpoint = RecordingCheckpoint::default();

    // The peer has no cursor on this host, so its chain must start at sequence
    // 1. Sequence 3 is rejected as retryable and never enters the ledger: no
    // checkpoint, no cursor advance, and an inbox row whose commit_seq is NULL.
    let mut detached = candidate(&f, 3, None);
    detached.origin_device_id = peer;
    let rejected =
        f.db.stage_fresh_peer_batch(
            f.b_binding,
            &[BatchConfirmationEntry {
                candidate: detached.clone(),
                changed_at_ms: Some(3),
            }],
        )
        .unwrap()
        .expect("a fresh identity is staged, not deferred to replay");
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].checkpoint.is_none());
    assert!(rejected[0].outcome_json.contains("OutOfOrderPredecessor"));
    assert_eq!(
        ConfirmHostMutationBatch::new(&f.db, &checkpoint)
            .publish_staged(&rejected)
            .unwrap(),
        0,
        "a retryable rejection publishes nothing"
    );
    assert!(checkpoint.0.lock().unwrap().is_empty());

    // The repair: same mutation identity, same event payload, re-anchored
    // envelope.
    let mut reanchored = detached;
    reanchored.origin_seq = 1;
    reanchored.previous_mutation_id = None;
    let entry = BatchConfirmationEntry {
        candidate: reanchored.clone(),
        changed_at_ms: Some(3),
    };
    assert!(
        f.db.stage_fresh_peer_batch(f.b_binding, &[entry])
            .unwrap()
            .is_none(),
        "the batch path hands an existing receipt back to the individual replay path"
    );

    let staged = ConfirmHostMutation::new(&f.db, &checkpoint)
        .execute_at(f.b_binding, &reanchored, Some(3))
        .expect("the re-anchored resend is confirmed");
    assert!(staged.checkpoint.is_some());
    assert_eq!(checkpoint.0.lock().unwrap().len(), 1);
    assert!(f
        .db
        .published_confirmation(f.b_binding, &reanchored)
        .unwrap()
        .is_some());
    assert_eq!(
        f.db.published_commits_after(
            f.b_binding,
            crate::domain::sync::CommitSeq::GENESIS,
            [0; 32],
            64
        )
        .unwrap()
        .len(),
        1
    );

    // The repaired identity is now an ordinary published receipt: replaying it
    // returns the same checkpoint and advances nothing.
    let replay = ConfirmHostMutation::new(&f.db, &checkpoint)
        .execute_at(f.b_binding, &reanchored, Some(3))
        .unwrap();
    assert_eq!(replay.checkpoint, staged.checkpoint);
    assert_eq!(checkpoint.0.lock().unwrap().len(), 1);
}

/// Task 23.4: the retryable exemption is narrow. An identity the ledger really
/// did record — accepted and published, or accepted and still pending — must
/// still refuse a resend that carries different content.
#[test]
fn reusing_an_identity_with_different_content_is_rejected() {
    use crate::application::sync::ConfirmHostMutation;

    let f = fixture();
    f.db.configure_library_control(plane(&f));
    let checkpoint = RecordingCheckpoint::default();
    let original = candidate(&f, 1, None);
    let staged = ConfirmHostMutation::new(&f.db, &checkpoint)
        .execute_at(f.b_binding, &original, Some(100))
        .unwrap();
    assert!(staged.checkpoint.is_some());
    assert_eq!(checkpoint.0.lock().unwrap().len(), 1);

    // Same identity, different event content. The rewritten payload is still
    // well-formed, so only the digest can catch it.
    let mut rewritten = original;
    rewritten.payload["display_name"] = json!("renamed behind the identity");
    let error = ConfirmHostMutation::new(&f.db, &checkpoint)
        .execute_at(f.b_binding, &rewritten, Some(100))
        .unwrap_err();
    match error {
        Error::Conflict { what, .. } => assert!(
            what.contains("mutation identity was reused with different content"),
            "unexpected conflict: {what}"
        ),
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert_eq!(
        checkpoint.0.lock().unwrap().len(),
        1,
        "the rejected resend advances nothing"
    );
    assert_eq!(
        f.db.published_commits_after(
            f.b_binding,
            crate::domain::sync::CommitSeq::GENESIS,
            [0; 32],
            64
        )
        .unwrap()
        .len(),
        1
    );

    // The same rule holds before publication: an accepted but unpublished
    // commit is already a recorded outcome, so the rewritten resend must be
    // refused as identity reuse rather than slipping through as a pending
    // predecessor.
    let g = fixture();
    g.db.configure_library_control(plane(&g));
    let pending_checkpoint = RecordingCheckpoint::default();
    let pending = candidate(&g, 1, None);
    let entries = vec![BatchConfirmationEntry {
        candidate: pending.clone(),
        changed_at_ms: Some(100),
    }];
    let pending_staged =
        g.db.stage_confirmation_batch(g.b_binding, &entries)
            .unwrap();
    assert_eq!(pending_staged.len(), 1);
    assert!(pending_staged[0].checkpoint.is_some());
    assert!(
        g.db.stage_fresh_peer_batch(g.b_binding, &entries)
            .unwrap()
            .is_none(),
        "an existing receipt is never restaged through the batch path"
    );
    let mut rewritten_pending = pending;
    rewritten_pending.payload["display_name"] = json!("renamed while still pending");
    let error = ConfirmHostMutation::new(&g.db, &pending_checkpoint)
        .execute_at(g.b_binding, &rewritten_pending, Some(100))
        .unwrap_err();
    match error {
        Error::Conflict { what, .. } => assert!(
            what.contains("mutation identity was reused with different content"),
            "unexpected conflict: {what}"
        ),
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert!(pending_checkpoint.0.lock().unwrap().is_empty());
    g.db.with_reader(|connection| {
        let pending_commits: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sync_commits WHERE publication_state='pending'",
                [],
                |row| row.get(0),
            )
            .map_err(storage)?;
        assert_eq!(pending_commits, 1, "the recorded commit is untouched");
        Ok(())
    })
    .unwrap();
}

/// Task 23.4: a fresh peer batch can express "entry k was rejected, entries
/// 1..k-1 were accepted". The accepted prefix is confirmed and published in
/// one go; staging stops at the rejection so the peer re-anchors the tail.
/// Unlike the host-local path, *any* rejection stops a fresh peer batch,
/// because re-anchoring rewrites the remaining chain.
#[test]
#[allow(clippy::too_many_lines)]
fn a_fresh_peer_batch_publishes_its_accepted_prefix_and_stops_at_the_rejection() {
    let f = fixture();
    f.db.configure_library_control(plane(&f));
    let peer = DeviceId::new();
    f.db.authorize_sync_peer(f.b_binding, peer, "peer".into(), "test-token".into())
        .unwrap();
    let checkpoint = RecordingCheckpoint::default();

    let first = candidate(&f, 1, None);
    let second = candidate(&f, 2, Some(first.mutation_id));
    // The third entry claims an origin sequence the host never saw: the one
    // retryable rejection.
    let gap = candidate(&f, 4, Some(second.mutation_id));
    let tail = candidate(&f, 5, Some(gap.mutation_id));
    let entries = [first, second, gap, tail]
        .into_iter()
        .map(|mut candidate| {
            candidate.origin_device_id = peer;
            BatchConfirmationEntry {
                candidate,
                changed_at_ms: Some(7),
            }
        })
        .collect::<Vec<_>>();

    let staged =
        f.db.stage_fresh_peer_batch(f.b_binding, &entries)
            .unwrap()
            .expect("no identity in the batch has a receipt yet");

    // "The k-th entry is rejected, the first k-1 are confirmed": the outcome
    // list stops at the rejection and never reaches the tail.
    assert_eq!(staged.len(), 3, "staging stops at the first rejection");
    assert!(staged[0].checkpoint.is_some());
    assert!(staged[1].checkpoint.is_some());
    assert!(staged[2].checkpoint.is_none());
    assert!(staged[2].outcome_json.contains("OutOfOrderPredecessor"));
    assert!(
        !staged
            .iter()
            .any(|entry| entry.mutation_id == entries[3].candidate.mutation_id),
        "the entry after the rejection is left for the re-anchored retry"
    );

    // The accepted prefix is published as one batch: two checkpoints, one
    // advance to the last of them.
    assert_eq!(
        ConfirmHostMutationBatch::new(&f.db, &checkpoint)
            .publish_staged(&staged)
            .unwrap(),
        2
    );
    let advanced = checkpoint.0.lock().unwrap().clone();
    assert_eq!(advanced.len(), 1);
    assert_eq!(advanced[0], staged[1].checkpoint.unwrap());

    // The prefix is durable and visible; the rejection and the untouched tail
    // published nothing.
    assert_eq!(
        f.db.published_commits_after(
            f.b_binding,
            crate::domain::sync::CommitSeq::GENESIS,
            [0; 32],
            64
        )
        .unwrap()
        .len(),
        2
    );
    for accepted in &entries[..2] {
        assert!(f
            .db
            .published_confirmation(f.b_binding, &accepted.candidate)
            .unwrap()
            .is_some());
    }
    for unsettled in &entries[2..] {
        assert!(
            f.db.published_confirmation(f.b_binding, &unsettled.candidate)
                .unwrap()
                .is_none(),
            "a rejected or unstaged entry has no published receipt"
        );
    }

    // The host's origin cursor for this peer advanced by exactly the accepted
    // prefix and points at the prefix's last identity, so the rejected entry's
    // repair is a resend anchored on it.
    f.db.with_reader(|connection| {
        let (cursor, anchor): (i64, String) = connection
            .query_row(
                "SELECT origin_seq, last_mutation_id FROM sync_origin_cursors WHERE origin_device_id=?1",
                params![peer.as_uuid().to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(storage)?;
        assert_eq!(cursor, 2, "only the accepted prefix advanced the cursor");
        assert_eq!(
            anchor,
            entries[1].candidate.mutation_id.as_uuid().to_string()
        );
        Ok(())
    })
    .unwrap();
}
