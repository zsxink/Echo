//! A restored queue can predate the completed snapshot. Its accepted prefix is
//! then behind the pull cursor, so the original commits cannot be pulled again.

use std::collections::{HashMap, HashSet};

use super::super::{durability, manifests, projection, queue::decode_pending_mutation};
use super::{
    load_session, now_ms, object_identity, params, replica_root, storage, Connection, DeviceId,
    Error, HostSnapshotRecord, OptionalExtension, ReplicaSnapshotPage, Session, SqliteDatabase,
    TransactionBehavior,
};
use crate::application::ports::SnapshotMutationReceipt;
use crate::domain::ids::LibraryRootId;
use crate::domain::library::durability::ChangeOrigin;
use crate::domain::sync::{CommitCheckpoint, ObjectKey};

impl SqliteDatabase {
    /// Settle authenticated replays only after rechecking the submitted events
    /// against this root's queue and the completed host snapshot under one lock.
    ///
    /// # Errors
    /// Returns a conflict for a changed binding, cursor, event or inconsistent
    /// evidence. A failed directory publication leaves the pending rows intact.
    pub fn confirm_snapshot_receipts_for_root(
        &self,
        root: LibraryRootId,
        host: DeviceId,
        anchor: CommitCheckpoint,
        receipts: Vec<SnapshotMutationReceipt>,
    ) -> Result<usize, Error> {
        if receipts.is_empty() {
            return Ok(0);
        }
        let control = self.library_control();
        self.writer.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let peer = host.as_uuid().to_string();
            let root_uuid = replica_root(&tx, anchor.binding)?;
            if root_uuid != root.to_string() {
                return Err(Error::conflict("snapshot receipt belongs to another root"));
            }
            let Some(session) = load_session(&tx, &peer)?.filter(|s| s.completed) else {
                return Ok(0);
            };
            verify_cursor(&tx, &root_uuid, &peer, anchor, &session)?;
            let keys = receipts
                .iter()
                .map(|r| r.submitted.candidate.object)
                .collect();
            let records = covered_objects(&tx, &session, &keys)?;
            let mut confirmed = Vec::new();
            let mut affected = HashSet::new();
            for receipt in &receipts {
                let candidate = &receipt.submitted.candidate;
                let Some(record) = records.get(&candidate.object) else {
                    continue;
                };
                if retire(&tx, &root_uuid, &session, receipt, record)? {
                    confirmed.push(candidate.mutation_id.as_uuid().to_string());
                    affected.insert(candidate.object);
                }
            }
            if confirmed.is_empty() {
                return Ok(0);
            }
            for receipt in &receipts {
                let key = receipt.submitted.candidate.object;
                if affected.remove(&key) {
                    reveal_confirmed(&tx, &root_uuid, &records[&key], anchor)?;
                }
            }
            let operation = durability::identity(
                "snapshot-receipts",
                &format!("{root}:{}:{}", session.token, confirmed.join(":")),
            );
            durability::commit_projection(control, tx, root, ChangeOrigin::Remote, operation)?;
            Ok(confirmed.len())
        })
    }
}

fn verify_cursor(
    tx: &Connection,
    root: &str,
    peer: &str,
    anchor: CommitCheckpoint,
    session: &Session,
) -> Result<(), Error> {
    let current = tx
        .prepare_cached(
            "SELECT 1 FROM sync_peer_cursors p JOIN sync_active_context a ON a.singleton=1
         WHERE p.peer_device_id=?1 AND p.applied_commit_seq=?2 AND p.applied_digest=?3
           AND a.local_root_uuid=?4",
        )
        .and_then(|mut s| {
            s.exists(params![
                peer,
                anchor.sequence.as_u64(),
                anchor.digest.as_slice(),
                root
            ])
        })
        .map_err(storage)?;
    if !current
        || session.binding != anchor.binding
        || session.sequence > anchor.sequence.as_u64()
        || (session.sequence == anchor.sequence.as_u64() && session.digest != anchor.digest)
    {
        return Err(Error::conflict(
            "snapshot receipt cursor is no longer current",
        ));
    }
    Ok(())
}

/// Read the retained, digest-checked pages once per replay batch. The temporary
/// record index is discarded on completion, and a later B may have replaced A.
fn covered_objects(
    tx: &Connection,
    session: &Session,
    keys: &HashSet<ObjectKey>,
) -> Result<HashMap<ObjectKey, HostSnapshotRecord>, Error> {
    let mut statement = tx.prepare(
        "SELECT page_index,body_digest,body_json FROM sync_replica_snapshot_pages WHERE token=?1 ORDER BY page_index",
    ).map_err(storage)?;
    let mut rows = statement.query([&session.token]).map_err(storage)?;
    let mut records = HashMap::new();
    while let Some(row) = rows.next().map_err(storage)? {
        let body: String = row.get(2).map_err(storage)?;
        let digest: Vec<u8> = row.get(1).map_err(storage)?;
        let page: ReplicaSnapshotPage = serde_json::from_str(&body).map_err(storage)?;
        if blake3::hash(body.as_bytes()).as_bytes() != digest.as_slice()
            || page.page_index != row.get::<_, u32>(0).map_err(storage)?
            || page.snapshot_token != session.token
            || page.checkpoint.binding != session.binding
            || page.checkpoint.sequence.as_u64() != session.sequence
            || page.checkpoint.digest != session.digest
        {
            return Err(Error::conflict("retained snapshot page changed"));
        }
        for record in page.records {
            if let HostSnapshotRecord::Object { candidate, .. } = &record {
                if keys.contains(&candidate.object) {
                    records.insert(candidate.object, record);
                }
            }
        }
        if records.len() == keys.len() {
            break;
        }
    }
    Ok(records)
}

fn retire(
    tx: &Connection,
    root: &str,
    session: &Session,
    receipt: &SnapshotMutationReceipt,
    record: &HostSnapshotRecord,
) -> Result<bool, Error> {
    let submitted = &receipt.submitted;
    let candidate = &submitted.candidate;
    let ack = &receipt.confirmation;
    let Some(checkpoint) = ack.checkpoint else {
        return Ok(false);
    };
    let outcome: serde_json::Value = serde_json::from_str(&ack.outcome_json).map_err(storage)?;
    let HostSnapshotRecord::Object {
        candidate: latest,
        version,
        ..
    } = record
    else {
        return Ok(false);
    };
    if ack.mutation_id != candidate.mutation_id
        || outcome["accepted"] != true
        || !outcome["reason"].is_null()
        || checkpoint.binding != session.binding
        || checkpoint.sequence.as_u64() == 0
        || checkpoint.sequence.as_u64() > session.sequence
        || (checkpoint.sequence.as_u64() == session.sequence && checkpoint.digest != session.digest)
        || version.commit_seq() < checkpoint.sequence
        || (version.commit_seq() == checkpoint.sequence
            && (latest.mutation_id != candidate.mutation_id
                || latest.origin_device_id != candidate.origin_device_id
                || latest.origin_seq != candidate.origin_seq
                || latest.previous_mutation_id != candidate.previous_mutation_id))
    {
        return Ok(false);
    }
    let id = candidate.mutation_id.as_uuid().to_string();
    let author = candidate.origin_device_id.as_uuid().to_string();
    let frozen = tx.query_row(
        "SELECT mutation_id,origin_seq,previous_mutation_id,object_type,object_uuid,base_object_version,payload_json,resource_refs_json,created_at
         FROM sync_mutations WHERE mutation_id=?1 AND origin_device_id=?2 AND local_root_uuid=?3 AND status='pending'
           AND origin_device_id=(SELECT value FROM device_state WHERE key='device_id')",
        params![id, author, root],
        |r| Ok(((
            r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?,
            r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?,
        ), r.get::<_, u64>(8)?)),
    ).optional().map_err(storage)?;
    let Some((row, changed_at)) = frozen else {
        return Ok(false);
    };
    if submitted.changed_at_ms != Some(changed_at)
        || decode_pending_mutation(row, &author)? != *candidate
    {
        return Err(Error::conflict(
            "submitted mutation changed during snapshot replay",
        ));
    }
    // Preserve the frozen event and the allocation cursor: the next pending
    // event may already name this ID as its immutable predecessor.
    tx.execute(
        "UPDATE sync_mutations SET status='confirmed',outcome_json=?2
         WHERE mutation_id=?1 AND status='pending'",
        params![id, ack.outcome_json],
    )
    .map_err(storage)?;
    tx.execute(
        "UPDATE sync_outbox SET pushed_at=?3
         WHERE mutation_id=?1 AND local_root_uuid=?2 AND pushed_at IS NULL",
        params![id, root, now_ms()],
    )
    .map_err(storage)?;
    Ok(true)
}

/// Release the overlay only when this was the last pending local edit. The
/// effective host state can be newer than both the receipt and the snapshot.
fn reveal_confirmed(
    tx: &Connection,
    root: &str,
    record: &HostSnapshotRecord,
    anchor: CommitCheckpoint,
) -> Result<(), Error> {
    let HostSnapshotRecord::Object {
        candidate,
        version,
        resources,
    } = record
    else {
        return Ok(());
    };
    let (kind, id) = object_identity(candidate.object);
    let (sequence, payload, pending): (u64, Option<String>, bool) = tx.query_row(
        "SELECT commit_seq,payload_json,EXISTS(SELECT 1 FROM sync_mutations WHERE local_root_uuid=?3 AND object_type=?1 AND object_uuid=?2 AND status='pending')
         FROM sync_object_versions WHERE object_type=?1 AND object_uuid=?2 AND object_version=commit_seq",
        params![kind,id,root], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))
    ).map_err(storage)?;
    if sequence < version.commit_seq().as_u64() || sequence > anchor.sequence.as_u64() {
        return Err(Error::conflict(
            "snapshot object is outside the applied cursor",
        ));
    }
    if pending {
        return Ok(());
    }
    // Incremental apply already replaced the complete set for a newer suffix.
    if sequence == version.commit_seq().as_u64() {
        manifests::replace(tx, kind, &id, resources)?;
    }
    if let Some(raw) = payload {
        projection::project_confirmed_song_state(
            tx,
            kind,
            &id,
            &serde_json::from_str(&raw).map_err(storage)?,
            Some(root),
        )
    } else {
        projection::project_confirmed_tombstone(tx, kind, &id)
    }
}
