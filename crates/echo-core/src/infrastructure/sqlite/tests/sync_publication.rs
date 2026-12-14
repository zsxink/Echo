use super::*;
use crate::application::ports::{
    HostCommitLedgerPort, HostCommitPageReader, HostPeerAuthorizationPort, HostSnapshotPort,
    PublicationCheckpointPort, StagedConfirmation,
};
use crate::application::sync::ConfirmHostMutation;
use crate::domain::sync::{
    AuthorityId, CommitCheckpoint, CommitSeq, DeviceId, Epoch, LibraryId, MutationCandidate,
    MutationId, ObjectKey, SyncBinding,
};
use std::sync::{Barrier, Mutex};

#[path = "sync_batch_equivalence.rs"]
mod batch_equivalence;

fn host() -> (tempfile::TempDir, SqliteDatabase, SyncBinding) {
    let (directory, database, root) = database();
    let binding = SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    };
    database.bind_sync_library(binding, true, root).unwrap();
    (directory, database, binding)
}

fn candidate(origin: DeviceId) -> MutationCandidate {
    let song = SongId::new();
    MutationCandidate {
        resource_refs: Vec::new(),
        mutation_id: MutationId::new(),
        origin_device_id: origin,
        origin_seq: 1,
        previous_mutation_id: None,
        object: ObjectKey::Song(song),
        base_object_version: None,
        payload: serde_json::json!({
            "song_uuid": song,
            "relative_path": format!("{song}.flac"),
            "title": "publication test",
            "added_at": 1,
        }),
    }
}

fn next(first: &MutationCandidate) -> MutationCandidate {
    MutationCandidate {
        origin_seq: first.origin_seq + 1,
        previous_mutation_id: Some(first.mutation_id),
        ..candidate(first.origin_device_id)
    }
}

fn local_candidate(database: &SqliteDatabase) -> MutationCandidate {
    candidate(DeviceId::from_uuid(database.current_device_id().as_uuid()))
}

#[derive(Default)]
struct Checkpoint {
    fail_once: Mutex<bool>,
    published: Mutex<Vec<CommitCheckpoint>>,
}

impl PublicationCheckpointPort for Checkpoint {
    fn advance(&self, checkpoint: CommitCheckpoint) -> Result<(), Error> {
        let mut fail = self.fail_once.lock().unwrap();
        if std::mem::take(&mut *fail) {
            return Err(Error::unavailable(
                "checkpoint",
                "injected persistence failure",
            ));
        }
        drop(fail);
        let mut published = self.published.lock().unwrap();
        if let Some(last) = published.last() {
            if last.binding != checkpoint.binding {
                return Err(Error::conflict("checkpoint binding mismatch"));
            }
            if checkpoint.sequence < last.sequence {
                return Ok(());
            }
            if checkpoint.sequence == last.sequence {
                return if checkpoint.digest == last.digest {
                    Ok(())
                } else {
                    Err(Error::conflict("checkpoint digest mismatch"))
                };
            }
        }
        published.push(checkpoint);
        drop(published);
        Ok(())
    }
}

#[test]
fn lost_peer_batch_ack_recovers_without_publishing_twice() {
    use crate::application::ports::{BatchConfirmationEntry, HostBatchConfirmationPort};
    use crate::application::sync::ConfirmHostMutationBatch;
    let (_directory, database, binding) = host();
    let peer = DeviceId::new();
    database
        .authorize_sync_peer(binding, peer, "Peer".into(), "peer-secret".into())
        .unwrap();
    let first = candidate(peer);
    let second = next(&first);
    let entries: Vec<_> = [first, second]
        .into_iter()
        .map(|candidate| BatchConfirmationEntry {
            candidate,
            changed_at_ms: Some(42),
        })
        .collect();
    let staged = database
        .stage_fresh_peer_batch(binding, &entries)
        .unwrap()
        .unwrap();
    assert_eq!(staged.len(), 2);
    assert!(database
        .stage_fresh_peer_batch(binding, &entries)
        .unwrap()
        .is_none());
    let checkpoint = Checkpoint::default();
    ConfirmHostMutationBatch::new(&database, &checkpoint)
        .publish_staged(&staged)
        .unwrap();
    assert_eq!(checkpoint.published.lock().unwrap().len(), 1);
    assert!(database
        .stage_fresh_peer_batch(binding, &entries)
        .unwrap()
        .is_none());
    for (entry, expected) in entries.iter().zip(staged) {
        assert_eq!(
            ConfirmHostMutation::new(&database, &checkpoint)
                .execute_at(binding, &entry.candidate, entry.changed_at_ms)
                .unwrap(),
            expected
        );
    }
    assert_eq!(
        database
            .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(checkpoint.published.lock().unwrap().len(), 1);
}

#[test]
fn byte_limited_commit_page_resumes_from_its_last_digest() {
    let (_directory, database, binding) = host();
    let checkpoint = Checkpoint::default();
    let confirm = ConfirmHostMutation::new(&database, &checkpoint);
    let first = local_candidate(&database);
    let second = next(&first);
    let first = confirm
        .execute(binding, &first)
        .unwrap()
        .checkpoint
        .unwrap();
    let second = confirm
        .execute(binding, &second)
        .unwrap()
        .checkpoint
        .unwrap();
    let (page, more) = database
        .published_commit_page(binding, CommitSeq::GENESIS, [0; 32], 512, 1)
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].digest, first.digest);
    assert!(more);
    let (tail, more) = database
        .published_commit_page(binding, page[0].sequence, page[0].digest, 512, 1)
        .unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(tail[0].digest, second.digest);
    assert!(!more);
}

#[test]
fn a_held_poll_recheck_reads_without_taking_the_writer() {
    let (_directory, database, binding) = host();
    let first = local_candidate(&database);
    ConfirmHostMutation::new(&database, &Checkpoint::default())
        .execute(binding, &first)
        .unwrap();
    let writes = database.subscribe_writes();
    while writes.try_recv().is_ok() {}
    // A held long-poll re-reads its page every 500 ms for each watching peer.
    // On the writer actor those reads queue behind confirmations, whose fsync
    // and checkpoint advance are exactly what the peer is waiting on.
    let page = database
        .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
        .unwrap();
    assert_eq!(page.len(), 1);
    assert!(
        writes.try_recv().is_err(),
        "a recheck must not occupy the single writer actor"
    );
}

#[test]
fn checkpoint_failure_blocks_later_ack_until_pending_predecessor_is_recovered() {
    let (directory, database, binding) = host();
    let first = local_candidate(&database);
    let second = next(&first);
    let checkpoint = Checkpoint::default();
    *checkpoint.fail_once.lock().unwrap() = true;
    let confirm = ConfirmHostMutation::new(&database, &checkpoint);
    assert!(confirm.execute(binding, &first).is_err());
    let pending = database.pending_publications(10).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        database.stage_confirmation(binding, &first).unwrap(),
        pending[0]
    );
    assert!(matches!(
        confirm.execute(binding, &second),
        Err(Error::Unavailable { .. })
    ));
    assert!(checkpoint.published.lock().unwrap().is_empty());
    assert!(database
        .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
        .unwrap()
        .is_empty());
    let sizes: (i64, i64, i64, i64) = database.with_reader(|connection| {
        connection.query_row(
            "SELECT (SELECT COUNT(*) FROM sync_commits), (SELECT COUNT(*) FROM sync_inbox), (SELECT COUNT(*) FROM sync_object_versions), (SELECT MAX(origin_seq) FROM sync_origin_cursors)",
            [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).map_err(super::super::support::storage)
    }).unwrap();
    assert_eq!(
        sizes,
        (1, 1, 1, 1),
        "backpressure must not partially consume a candidate"
    );

    drop(database);
    let reopened = SqliteDatabase::open(directory.path().join("echo.db")).unwrap();
    let confirm = ConfirmHostMutation::new(&reopened, &checkpoint);
    assert_eq!(confirm.recover_publications(10).unwrap(), 1);
    assert_eq!(
        confirm
            .execute(binding, &second)
            .unwrap()
            .checkpoint
            .unwrap()
            .sequence,
        CommitSeq::from_u64(2)
    );
    let commits = reopened
        .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
        .unwrap();
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[1].previous_digest, commits[0].digest);
    assert_eq!(
        checkpoint
            .published
            .lock()
            .unwrap()
            .iter()
            .map(|value| value.sequence.as_u64())
            .collect::<Vec<_>>(),
        [1, 2]
    );
}

#[test]
fn earlier_published_mutation_retry_preserves_monotone_platform_checkpoint() {
    let (_directory, database, binding) = host();
    let first = local_candidate(&database);
    let checkpoint = Checkpoint::default();
    let confirm = ConfirmHostMutation::new(&database, &checkpoint);
    let accepted = confirm.execute(binding, &first).unwrap();
    let later = confirm.execute(binding, &next(&first)).unwrap();
    let writes = database.subscribe_writes();
    // The caller may have lost the original ACK. A second reply should come
    // from the durable receipt even if the checkpoint store is now unavailable.
    *checkpoint.fail_once.lock().unwrap() = true;
    assert_eq!(confirm.execute(binding, &first).unwrap(), accepted);
    assert!(*checkpoint.fail_once.lock().unwrap());
    assert!(writes.try_recv().is_err());
    let mut different_body = first;
    different_body.payload["title"] = "reused identity".into();
    assert!(matches!(
        confirm.execute(binding, &different_body),
        Err(Error::Conflict { .. })
    ));
    assert_eq!(
        checkpoint.published.lock().unwrap().last().copied(),
        later.checkpoint
    );
    assert_eq!(checkpoint.published.lock().unwrap().len(), 2);
}

#[test]
fn concurrent_origins_admit_only_one_pending_publication() {
    let (_directory, database, binding) = host();
    let peer = DeviceId::new();
    database
        .authorize_sync_peer(
            binding,
            peer,
            "Peer".to_owned(),
            "secure-store-ref".to_owned(),
        )
        .unwrap();
    let candidates = [local_candidate(&database), candidate(peer)];
    let database = Arc::new(database);
    let barrier = Arc::new(Barrier::new(3));
    // Spawn all participants before entering the barrier; a lazy iterator
    // would defer spawning and leave the first participant waiting forever.
    let mut handles = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let database = Arc::clone(&database);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let result = database.stage_confirmation(binding, &candidate);
            (candidate, result)
        }));
    }
    barrier.wait();
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    assert_eq!(
        results.iter().filter(|(_, result)| result.is_ok()).count(),
        1
    );
    let accepted = results
        .iter()
        .find_map(|(_, result)| result.as_ref().ok())
        .unwrap();
    assert_eq!(
        database.pending_publications(10).unwrap().as_slice(),
        std::slice::from_ref(accepted)
    );
    let blocked = results.iter().find(|(_, result)| result.is_err()).unwrap();
    assert!(matches!(&blocked.1, Err(Error::Unavailable { .. })));
    database
        .mark_published(accepted.checkpoint.unwrap())
        .unwrap();
    let second = database.stage_confirmation(binding, &blocked.0).unwrap();
    assert_eq!(second.checkpoint.unwrap().sequence, CommitSeq::from_u64(2));
    database.mark_published(second.checkpoint.unwrap()).unwrap();
    assert_eq!(
        database
            .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
            .unwrap()
            .len(),
        2
    );
}

fn two_staged(
    database: &SqliteDatabase,
    binding: SyncBinding,
) -> (StagedConfirmation, StagedConfirmation) {
    let first = local_candidate(database);
    let staged = database.stage_confirmation(binding, &first).unwrap();
    database.mark_published(staged.checkpoint.unwrap()).unwrap();
    (
        staged,
        database.stage_confirmation(binding, &next(&first)).unwrap(),
    )
}

#[test]
fn mark_published_cannot_skip_pending_predecessor_and_retries_are_idempotent() {
    let (_directory, database, binding) = host();
    let (first, second) = two_staged(&database, binding);
    // Simulate a pre-fix ledger with two staged commits after an interrupted
    // checkpoint write. Publication must repair them in order.
    database
        .writer
        .run(|connection| {
            connection
                .execute(
                    "UPDATE sync_commits SET publication_state='pending' WHERE commit_seq=1",
                    [],
                )
                .map_err(super::super::support::storage)?;
            Ok(())
        })
        .unwrap();
    let later_candidate: MutationCandidate = database
        .with_reader(|connection| {
            let body: String = connection
                .query_row(
                    "SELECT canonical_json FROM sync_commits WHERE commit_seq=2",
                    [],
                    |row| row.get(0),
                )
                .map_err(super::super::support::storage)?;
            let body: serde_json::Value =
                serde_json::from_str(&body).map_err(super::super::support::storage)?;
            serde_json::from_value(body["mutation"].clone()).map_err(super::super::support::storage)
        })
        .unwrap();
    let checkpoint = Checkpoint::default();
    assert!(ConfirmHostMutation::new(&database, &checkpoint)
        .execute(binding, &later_candidate)
        .is_err());
    assert!(checkpoint.published.lock().unwrap().is_empty());
    assert!(database.mark_published(second.checkpoint.unwrap()).is_err());
    assert_eq!(
        database.pending_publications(10).unwrap(),
        [first.clone(), second.clone()]
    );
    database.mark_published(first.checkpoint.unwrap()).unwrap();
    database.mark_published(first.checkpoint.unwrap()).unwrap();
    database.mark_published(second.checkpoint.unwrap()).unwrap();
    database.mark_published(first.checkpoint.unwrap()).unwrap();
    assert!(database.pending_publications(10).unwrap().is_empty());
}

#[test]
fn mark_published_rejects_missing_predecessor_without_updating_state() {
    let (_directory, database, binding) = host();
    let (_, second) = two_staged(&database, binding);
    database
        .writer
        .run(|connection| {
            connection
                .execute("DELETE FROM sync_commits WHERE commit_seq=1", [])
                .map_err(super::super::support::storage)?;
            Ok(())
        })
        .unwrap();
    assert!(database.mark_published(second.checkpoint.unwrap()).is_err());
    assert_eq!(database.pending_publications(10).unwrap(), [second]);
}

#[test]
fn mark_published_rejects_forked_predecessor_digest_without_updating_state() {
    let (_directory, database, binding) = host();
    let (_, second) = two_staged(&database, binding);
    database
        .writer
        .run(|connection| {
            connection
                .execute(
                    "UPDATE sync_commits SET previous_digest=randomblob(32) WHERE commit_seq=2",
                    [],
                )
                .map_err(super::super::support::storage)?;
            Ok(())
        })
        .unwrap();
    assert!(database.mark_published(second.checkpoint.unwrap()).is_err());
    assert_eq!(database.pending_publications(10).unwrap(), [second]);
}

#[test]
fn revoked_peer_cannot_replay_accepted_inbox_result() {
    let (_directory, database, binding) = host();
    let peer = DeviceId::new();
    database
        .authorize_sync_peer(
            binding,
            peer,
            "Peer".to_owned(),
            "secure-store-ref".to_owned(),
        )
        .unwrap();
    assert!(database.peer_is_authorized(binding, peer).unwrap());
    let first = candidate(peer);
    let accepted = database.stage_confirmation(binding, &first).unwrap();
    database.revoke_sync_peer(peer).unwrap();
    assert!(!database.peer_is_authorized(binding, peer).unwrap());
    assert!(!database
        .peer_is_authorized(
            SyncBinding {
                epoch: Epoch::from_u64(2),
                ..binding
            },
            peer,
        )
        .unwrap());
    assert!(matches!(
        database.stage_confirmation(binding, &first),
        Err(Error::Conflict { .. })
    ));
    // Startup recovery is independent of ingress authorization; revocation does
    // not remove an already accepted durable commit.
    let checkpoint = Checkpoint::default();
    assert_eq!(
        ConfirmHostMutation::new(&database, &checkpoint)
            .recover_publications(10)
            .unwrap(),
        1
    );
    assert!(matches!(
        ConfirmHostMutation::new(&database, &checkpoint).execute(binding, &first),
        Err(Error::Conflict { .. })
    ));
    assert_eq!(
        database
            .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
            .unwrap()[0]
            .digest,
        accepted.checkpoint.unwrap().digest
    );
}

#[test]
fn genesis_pull_requires_matching_host_binding_even_with_an_empty_log() {
    let (_directory, database, root) = database();
    let binding = SyncBinding {
        library_id: LibraryId::new(),
        authority_id: AuthorityId::new(),
        epoch: Epoch::INITIAL,
    };
    assert!(database
        .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
        .is_err());
    database.bind_sync_library(binding, true, root).unwrap();
    assert!(database
        .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
        .unwrap()
        .is_empty());
    for mismatch in [
        SyncBinding {
            library_id: LibraryId::new(),
            ..binding
        },
        SyncBinding {
            authority_id: AuthorityId::new(),
            ..binding
        },
        SyncBinding {
            epoch: Epoch::from_u64(2),
            ..binding
        },
    ] {
        assert!(database
            .published_commits_after(mismatch, CommitSeq::GENESIS, [0; 32], 10)
            .is_err());
    }
    let (_directory, replica, root) = super::database();
    replica.bind_sync_library(binding, false, root).unwrap();
    assert!(replica
        .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
        .is_err());
}

#[test]
fn sync_wakeup_only_follows_first_remote_publication() {
    let (_directory, database, binding) = host();
    let peer = DeviceId::new();
    database
        .authorize_sync_peer(binding, peer, "peer".into(), "vault-peer".into())
        .unwrap();
    let (wake, wakeups) = std::sync::mpsc::channel();
    database.register_sync_waker(wake);

    let local = local_candidate(&database);
    let local_checkpoint = database
        .stage_confirmation(binding, &local)
        .unwrap()
        .checkpoint
        .unwrap();
    database.mark_published(local_checkpoint).unwrap();
    assert!(
        wakeups.try_recv().is_err(),
        "host confirmation does not schedule another cycle"
    );

    let remote = candidate(peer);
    let remote_checkpoint = database
        .stage_confirmation(binding, &remote)
        .unwrap()
        .checkpoint
        .unwrap();
    assert!(
        wakeups.try_recv().is_err(),
        "staged but unpublished resources are not ready"
    );
    let mut invalid = remote_checkpoint;
    invalid.digest[0] ^= 1;
    database
        .mark_published(invalid)
        .expect_err("invalid checkpoint must fail");
    assert!(
        wakeups.try_recv().is_err(),
        "failed publication cannot wake sync"
    );
    database.mark_published(remote_checkpoint).unwrap();
    wakeups
        .try_recv()
        .expect("newly published peer work wakes the host");
    assert!(wakeups.try_recv().is_err());
    database.mark_published(remote_checkpoint).unwrap();
    assert!(
        wakeups.try_recv().is_err(),
        "publication retries cannot self-wake"
    );

    database.create_host_snapshot(binding, 32, 60_000).unwrap();
    assert!(
        wakeups.try_recv().is_err(),
        "snapshot session writes cannot self-wake"
    );
}

/// The publication watermark's own key. Kept in the test so a rename of the
/// production key shows up here instead of silently passing.
fn watermark_key(database: &SqliteDatabase, binding: SyncBinding) -> String {
    let root: String = database
        .with_reader(|connection| {
            connection
                .query_row(
                    "SELECT local_root_uuid FROM sync_active_context WHERE singleton=1",
                    [],
                    |row| row.get(0),
                )
                .map_err(super::super::support::storage)
        })
        .unwrap();
    format!(
        "host_published_seq:{}:{}:{}:{}",
        root,
        binding.library_id.as_uuid(),
        binding.authority_id.as_uuid(),
        i64::try_from(binding.epoch.as_u64()).unwrap()
    )
}

fn stored_watermark(database: &SqliteDatabase, binding: SyncBinding) -> Option<i64> {
    let key = watermark_key(database, binding);
    database
        .with_reader(move |connection| {
            connection
                .query_row(
                    "SELECT value FROM sync_state WHERE key=?1",
                    rusqlite::params![key],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(super::super::support::storage)
        })
        .unwrap()
        .and_then(|raw| raw.parse::<i64>().ok())
}

/// The prefix length the two index-only boundary probes agree on. The
/// production check skips the full predecessor scan exactly when the stored
/// watermark equals this value.
fn observed_prefix(database: &SqliteDatabase, binding: SyncBinding) -> i64 {
    database
        .with_reader(move |connection| {
            let first_unpublished: Option<i64> = connection
                .query_row(
                    "SELECT MIN(commit_seq) FROM sync_commits WHERE publication_state='pending'",
                    [],
                    |row| row.get(0),
                )
                .map_err(super::super::support::storage)?;
            let newest_published: i64 = connection
                .query_row(
                    "SELECT COALESCE(MAX(commit_seq),0) FROM sync_commits WHERE publication_state='published' AND library_id=?1 AND authority_id=?2 AND epoch=?3",
                    rusqlite::params![
                        binding.library_id.as_uuid().to_string(),
                        binding.authority_id.as_uuid().to_string(),
                        i64::try_from(binding.epoch.as_u64()).unwrap()
                    ],
                    |row| row.get(0),
                )
                .map_err(super::super::support::storage)?;
            Ok(first_unpublished.map_or(newest_published, |first| {
                first.saturating_sub(1).min(newest_published)
            }))
        })
        .unwrap()
}

fn force_watermark(database: &SqliteDatabase, binding: SyncBinding, value: Option<i64>) {
    let key = watermark_key(database, binding);
    database
        .writer
        .run(move |connection| {
            value.map_or_else(
                || {
                    connection
                        .execute("DELETE FROM sync_state WHERE key=?1", rusqlite::params![key])
                        .map_err(super::super::support::storage)
                },
                |value| {
                    connection
                        .execute(
                            "INSERT INTO sync_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                            rusqlite::params![key, value.to_string()],
                        )
                        .map_err(super::super::support::storage)
                },
            )?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn steady_state_publication_reuses_the_watermark_instead_of_rescanning_the_prefix() {
    let (_directory, database, binding) = host();
    let checkpoint = Checkpoint::default();
    let confirm = ConfirmHostMutation::new(&database, &checkpoint);
    let mut candidate = local_candidate(&database);
    for expected in 1..=8u64 {
        let staged = confirm.execute(binding, &candidate).unwrap();
        assert_eq!(
            staged.checkpoint.unwrap().sequence,
            CommitSeq::from_u64(expected)
        );
        // Agreement with both index-only boundaries is exactly what lets the
        // next publication skip the O(n) predecessor scan.
        assert_eq!(
            stored_watermark(&database, binding),
            Some(i64::try_from(expected).unwrap())
        );
        assert_eq!(
            observed_prefix(&database, binding),
            i64::try_from(expected).unwrap()
        );
        candidate = next(&candidate);
    }
}

#[test]
fn an_optimistic_watermark_never_publishes_over_an_unpublished_predecessor() {
    let (_directory, database, binding) = host();
    let (first, second) = two_staged(&database, binding);
    // A hole below a published row, plus a watermark that claims the whole
    // prefix is published. The boundary probes must disagree with it and fall
    // back to the scan, which refuses the publication.
    database
        .writer
        .run(|connection| {
            connection
                .execute(
                    "UPDATE sync_commits SET publication_state='pending' WHERE commit_seq=1",
                    [],
                )
                .map_err(super::super::support::storage)?;
            Ok(())
        })
        .unwrap();
    force_watermark(&database, binding, Some(2));
    assert!(database.mark_published(second.checkpoint.unwrap()).is_err());
    assert_eq!(
        database.pending_publications(10).unwrap(),
        [first.clone(), second.clone()]
    );
    // Repairing the hole re-proves the prefix by scanning once and backfills.
    database.mark_published(first.checkpoint.unwrap()).unwrap();
    assert_eq!(stored_watermark(&database, binding), Some(1));
    database.mark_published(second.checkpoint.unwrap()).unwrap();
    assert_eq!(stored_watermark(&database, binding), Some(2));
    assert!(database.pending_publications(10).unwrap().is_empty());
}

#[test]
fn a_missing_or_pessimistic_watermark_falls_back_to_the_scan_and_backfills() {
    let (_directory, database, binding) = host();
    let (_, second) = two_staged(&database, binding);
    // Nothing stored at all: the scan proves the prefix and backfills it.
    force_watermark(&database, binding, None);
    database.mark_published(second.checkpoint.unwrap()).unwrap();
    assert_eq!(stored_watermark(&database, binding), Some(2));
    // A watermark that under-reports the prefix is never trusted as-is either.
    force_watermark(&database, binding, Some(0));
    let chained = database
        .with_reader(|connection| {
            let body: String = connection
                .query_row(
                    "SELECT canonical_json FROM sync_commits WHERE commit_seq=2",
                    [],
                    |row| row.get(0),
                )
                .map_err(super::super::support::storage)?;
            let body: serde_json::Value =
                serde_json::from_str(&body).map_err(super::super::support::storage)?;
            serde_json::from_value::<MutationCandidate>(body["mutation"].clone())
                .map_err(super::super::support::storage)
        })
        .unwrap();
    let third = MutationCandidate {
        origin_seq: chained.origin_seq + 1,
        previous_mutation_id: Some(chained.mutation_id),
        ..candidate(chained.origin_device_id)
    };
    let third = database.stage_confirmation(binding, &third).unwrap();
    database.mark_published(third.checkpoint.unwrap()).unwrap();
    assert_eq!(stored_watermark(&database, binding), Some(3));
}

#[test]
fn the_watermark_is_namespaced_per_binding_and_never_applies_to_another_epoch() {
    let (_directory, database, binding) = host();
    let (_, second) = two_staged(&database, binding);
    force_watermark(&database, binding, Some(2));
    let next_epoch = SyncBinding {
        epoch: Epoch::from_u64(2),
        ..binding
    };
    // A different epoch has its own key, so its watermark is absent and the
    // scan — which rejects the foreign-epoch rows below — decides.
    assert_eq!(stored_watermark(&database, next_epoch), None);
    assert!(database.mark_published(second.checkpoint.unwrap()).is_ok());
    assert_eq!(stored_watermark(&database, next_epoch), None);
}

#[test]
fn publication_boundary_probes_stay_index_only_as_the_log_grows() {
    let (_directory, database, _binding) = host();
    let plan = database
        .with_reader(|connection| {
            let mut plans = Vec::new();
            for sql in [
                "SELECT MIN(commit_seq) FROM sync_commits WHERE publication_state='pending'",
                "SELECT COALESCE(MAX(commit_seq),0) FROM sync_commits WHERE publication_state='published' AND library_id='library' AND authority_id='authority' AND epoch=1",
            ] {
                let mut statement = connection
                    .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                    .map_err(super::super::support::storage)?;
                let rows = statement
                    .query_map([], |row| row.get::<_, String>(3))
                    .map_err(super::super::support::storage)?;
                for row in rows {
                    plans.push(row.map_err(super::super::support::storage)?);
                }
            }
            Ok(plans)
        })
        .unwrap();
    assert_eq!(plan.len(), 2, "{plan:?}");
    for entry in &plan {
        assert!(
            entry.contains("USING INDEX")
                || entry.contains("USING COVERING INDEX")
                || entry.contains("USING INTEGER PRIMARY KEY"),
            "boundary probe must stay an index probe: {entry}"
        );
        assert!(
            !entry.starts_with("SCAN sync_commits"),
            "boundary probe must not scan the commit log: {entry}"
        );
    }
}

/// Regression gate for D30. The publication prefix check must not grow with
/// the commit log: at 100,000 published commits it has to stay orders of
/// magnitude below the predecessor scan it replaces (26.5 ms in the design's
/// release-build measurement). The assertion is a ratio against the scan
/// measured in the same build, so it stays meaningful on slow runners.
#[test]
#[ignore = "run explicitly: seeds 100k synthetic commits into a temp SQLite"]
fn publication_prefix_check_stays_constant_at_100k_commits() {
    use std::time::{Duration, Instant};
    const N: i64 = 100_000;
    let (_directory, database, binding) = host();
    let library = binding.library_id.as_uuid().to_string();
    let authority = binding.authority_id.as_uuid().to_string();
    let epoch = i64::try_from(binding.epoch.as_u64()).unwrap();
    database
        .writer
        .run({
            let library = library.clone();
            let authority = authority.clone();
            move |connection| {
                connection
                    .execute_batch(&format!(
                        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{N})
                         INSERT INTO sync_commits(commit_seq, library_id, authority_id, epoch, origin_device_id, mutation_id, canonical_json, previous_digest, commit_digest, publication_state, created_at)
                         SELECT i, '{library}', '{authority}', {epoch}, 'device', 'mutation-' || i, '{{}}', zeroblob(32), randomblob(32), 'published', 1 FROM n;
                         ANALYZE;",
                    ))
                    .map_err(super::super::support::storage)?;
                Ok(())
            }
        })
        .unwrap();
    let key = watermark_key(&database, binding);
    let (watermark, scan) = database
        .with_reader(move |connection| {
            let mut watermark_samples = Vec::with_capacity(50);
            let mut scan_samples = Vec::with_capacity(10);
            for _ in 0..50 {
                let started = Instant::now();
                let _: Option<String> = connection
                    .query_row(
                        "SELECT value FROM sync_state WHERE key=?1",
                        rusqlite::params![key.clone()],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(super::super::support::storage)?;
                let first_unpublished: Option<i64> = connection
                    .query_row(
                        "SELECT MIN(commit_seq) FROM sync_commits WHERE publication_state='pending'",
                        [],
                        |row| row.get(0),
                    )
                    .map_err(super::super::support::storage)?;
                let newest_published: i64 = connection
                    .query_row(
                        "SELECT COALESCE(MAX(commit_seq),0) FROM sync_commits WHERE publication_state='published' AND library_id=?1 AND authority_id=?2 AND epoch=?3",
                        rusqlite::params![library.clone(), authority.clone(), epoch],
                        |row| row.get(0),
                    )
                    .map_err(super::super::support::storage)?;
                let observed = first_unpublished.map_or(newest_published, |first| {
                    first.saturating_sub(1).min(newest_published)
                });
                watermark_samples.push(started.elapsed());
                assert_eq!(observed, N);
            }
            for _ in 0..10 {
                let started = Instant::now();
                let _: (i64, i64) = connection
                    .query_row(
                        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN publication_state!='published' OR library_id!=?2 OR authority_id!=?3 OR epoch!=?4 THEN 1 ELSE 0 END),0) FROM sync_commits WHERE commit_seq<?1",
                        rusqlite::params![N + 1, library.clone(), authority.clone(), epoch],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .map_err(super::super::support::storage)?;
                scan_samples.push(started.elapsed());
            }
            watermark_samples.sort_unstable();
            scan_samples.sort_unstable();
            Ok((
                watermark_samples[watermark_samples.len() / 2],
                scan_samples[scan_samples.len() / 2],
            ))
        })
        .unwrap();
    eprintln!(
        "prefix check at {N} commits: watermark p50 {watermark:?} vs predecessor scan p50 {scan:?}"
    );
    assert!(
        watermark < scan / 50,
        "prefix check must not grow with the log: {watermark:?} vs {scan:?}"
    );
    assert!(
        watermark < Duration::from_millis(1),
        "prefix check must stay O(1): {watermark:?}"
    );
}
