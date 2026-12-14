//! Batch and individual confirmation preserve the same durable decisions.

use super::*;
use crate::application::ports::{BatchConfirmationEntry, HostBatchConfirmationPort};
use crate::application::sync::ConfirmHostMutationBatch;
use crate::domain::ids::PlaylistId;

fn public_outcome(staged: &StagedConfirmation) -> serde_json::Value {
    let mut value: serde_json::Value = serde_json::from_str(&staged.outcome_json).unwrap();
    value.as_object_mut().unwrap().remove("batch_operation");
    value
}

fn semantic_rows(database: &SqliteDatabase, sql: &str) -> Vec<Vec<String>> {
    database
        .with_reader(|connection| {
            let mut query = connection
                .prepare(sql)
                .map_err(super::super::super::support::storage)?;
            let columns = query.column_count();
            let rows = query
                .query_map([], |row| {
                    (0..columns)
                        .map(|index| row.get(index))
                        .collect::<rusqlite::Result<Vec<String>>>()
                })
                .map_err(super::super::super::support::storage)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(super::super::super::support::storage)
        })
        .unwrap()
}

fn entries_with_conflict_and_rejection(first: MutationCandidate) -> Vec<BatchConfirmationEntry> {
    let mut conflicting = next(&first);
    conflicting.object = first.object;
    conflicting.payload = first.payload.clone();
    conflicting.payload["title"] = "concurrent edit".into();
    let mut rejected = next(&conflicting);
    let playlist = PlaylistId::new();
    rejected.object = ObjectKey::Playlist(playlist);
    rejected.payload = serde_json::json!({
        "playlist_uuid": playlist, "display_name": "malformed",
        "members": "not-an-array", "created_at": 42,
    });
    let last = next(&rejected);
    [first, conflicting, rejected, last]
        .into_iter()
        .enumerate()
        .map(|(index, candidate)| BatchConfirmationEntry {
            candidate,
            changed_at_ms: Some(100 + u64::try_from(index).unwrap()),
        })
        .collect()
}

#[test]
fn peer_batch_partial_rejection_conflicts_and_commit_chain_match_individual_confirmation() {
    let (_left_dir, batch_db, binding) = host();
    let (_right_dir, single_db, root) = database();
    single_db.bind_sync_library(binding, true, root).unwrap();
    let peer = DeviceId::new();
    let earlier_peer = DeviceId::new();
    let seed = candidate(earlier_peer);
    for database in [&batch_db, &single_db] {
        database
            .authorize_sync_peer(binding, peer, "Peer".into(), "peer-secret".into())
            .unwrap();
        database
            .authorize_sync_peer(
                binding,
                earlier_peer,
                "Earlier peer".into(),
                "earlier-peer-secret".into(),
            )
            .unwrap();
        ConfirmHostMutation::new(database, &Checkpoint::default())
            .execute_at(binding, &seed, Some(10))
            .unwrap();
    }
    let mut first = candidate(peer);
    first.object = seed.object;
    first.payload = seed.payload;
    first.payload["title"] = "edit from another device".into();
    let entries = entries_with_conflict_and_rejection(first);
    let batch_checkpoint = Checkpoint::default();
    let prefix = batch_db
        .stage_fresh_peer_batch(binding, &entries)
        .unwrap()
        .unwrap();
    assert_eq!(
        prefix.len(),
        3,
        "a rejected event ends the peer batch after the accepted prefix"
    );
    assert!(prefix[0].checkpoint.is_some());
    assert!(prefix[1].checkpoint.is_some());
    assert!(prefix[2].checkpoint.is_none());
    assert!(prefix[2].outcome_json.contains("WrongObject"));
    ConfirmHostMutationBatch::new(&batch_db, &batch_checkpoint)
        .publish_staged(&prefix)
        .unwrap();
    let tail = batch_db
        .stage_fresh_peer_batch(binding, &entries[3..])
        .unwrap()
        .unwrap();
    ConfirmHostMutationBatch::new(&batch_db, &batch_checkpoint)
        .publish_staged(&tail)
        .unwrap();
    let batched: Vec<_> = prefix.into_iter().chain(tail).collect();
    let single_checkpoint = Checkpoint::default();
    let confirm = ConfirmHostMutation::new(&single_db, &single_checkpoint);
    for (entry, batch) in entries.iter().zip(&batched) {
        let single = confirm
            .execute_at(binding, &entry.candidate, entry.changed_at_ms)
            .unwrap();
        assert_eq!(batch.mutation_id, single.mutation_id);
        assert_eq!(
            batch.checkpoint, single.checkpoint,
            "sequence and digest must be identical"
        );
        assert_eq!(public_outcome(batch), public_outcome(&single));
        let replayed = ConfirmHostMutation::new(&batch_db, &batch_checkpoint)
            .execute_at(binding, &entry.candidate, entry.changed_at_ms)
            .unwrap();
        assert_eq!(
            &replayed, batch,
            "the original durable receipt must survive retry"
        );
    }
    let page = |database: &SqliteDatabase| {
        database
            .published_commits_after(binding, CommitSeq::GENESIS, [0; 32], 10)
            .unwrap()
    };
    assert_eq!(
        page(&batch_db),
        page(&single_db),
        "canonical bytes and digest links match"
    );
    for sql in [
        "SELECT origin_device_id, CAST(origin_seq AS TEXT), last_mutation_id FROM sync_origin_cursors ORDER BY origin_device_id",
        "SELECT object_type, object_uuid, CAST(replaced_version AS TEXT), CAST(accepted_version AS TEXT), replaced_payload_json, accepted_payload_json FROM sync_conflicts ORDER BY accepted_version",
    ] {
        let batched_rows = semantic_rows(&batch_db, sql);
        assert!(!batched_rows.is_empty(), "the comparison must exercise durable state: {sql}");
        assert_eq!(batched_rows, semantic_rows(&single_db, sql));
    }
}
