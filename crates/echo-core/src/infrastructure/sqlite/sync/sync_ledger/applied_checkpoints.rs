//! Host-side confirmations of peer progress, scoped to an authorization.

use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};

use crate::application::ports::{AppliedCheckpointOutcome, HostAppliedCheckpointPort};
use crate::domain::ids::LibraryRootId;
use crate::domain::sync::{CommitCheckpoint, DeviceId};
use crate::error::Error;
use crate::infrastructure::sqlite::{support::storage, SqliteDatabase};

use super::host_ledger::{
    observed_published_prefix, published_prefix_key, snapshot_baseline, stored_published_prefix,
};

impl HostAppliedCheckpointPort for SqliteDatabase {
    fn report_applied_checkpoint(
        &self,
        root: LibraryRootId,
        device: DeviceId,
        generation: [u8; 16],
        checkpoint: CommitCheckpoint,
    ) -> Result<AppliedCheckpointOutcome, Error> {
        self.writer.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let binding = checkpoint.binding;
            let root = root.to_string();
            let library = binding.library_id.as_uuid().to_string();
            let authority = binding.authority_id.as_uuid().to_string();
            let epoch = i64::try_from(binding.epoch.as_u64()).map_err(storage)?;
            let device = device.as_uuid().to_string();
            let authorized: bool = tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM sync_binding b
                    JOIN sync_active_context r ON r.singleton=1 AND r.local_root_uuid=b.local_root_uuid
                    JOIN sync_peers p ON p.library_id=b.library_id
                    WHERE b.singleton=1 AND b.role='host' AND b.local_root_uuid=?1
                      AND b.library_id=?2 AND b.authority_id=?3 AND b.epoch=?4
                      AND p.device_id=?5 AND p.authorization_generation=?6 AND p.revoked_at IS NULL
                )",
                params![root, library, authority, epoch, device, generation],
                |row| row.get(0),
            ).map_err(storage)?;
            if !authorized {
                return Ok(AppliedCheckpointOutcome::Unauthorized);
            }
            let Ok(sequence) = i64::try_from(checkpoint.sequence.as_u64()) else {
                return Ok(AppliedCheckpointOutcome::InvalidCheckpoint);
            };
            if sequence == 0 {
                return Ok(if checkpoint.digest == [0; 32] {
                    AppliedCheckpointOutcome::Accepted
                } else {
                    AppliedCheckpointOutcome::InvalidCheckpoint
                });
            }
            let anchor: Option<[u8; 32]> = tx.query_row(
                "SELECT commit_digest FROM sync_commits
                 WHERE commit_seq=?1 AND publication_state='published'
                   AND library_id=?2 AND authority_id=?3 AND epoch=?4",
                params![sequence, library, authority, epoch],
                |row| row.get(0),
            ).optional().map_err(storage)?;
            // A reclaimed prefix is proven by the folded baseline checkpoint.
            let anchor = match anchor {
                Some(bytes) => Some(bytes),
                None => snapshot_baseline(&tx, &library, &authority, epoch)?
                    .and_then(|(baseline, digest)| (baseline == sequence).then_some(digest)),
            };
            if anchor != Some(checkpoint.digest)
                || !contains_published_prefix(&tx, &root, &library, &authority, epoch, sequence)?
            {
                return Ok(AppliedCheckpointOutcome::InvalidCheckpoint);
            }
            let recorded: Option<(i64, [u8; 32])> = tx.query_row(
                "SELECT applied_commit_seq, applied_digest FROM sync_host_applied_checkpoints
                 WHERE local_root_uuid=?1 AND library_id=?2 AND authority_id=?3 AND epoch=?4
                   AND device_id=?5 AND authorization_generation=?6",
                params![root, library, authority, epoch, device, generation],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional().map_err(storage)?;
            if let Some((recorded_sequence, digest)) = recorded {
                if sequence == recorded_sequence && checkpoint.digest != digest {
                    return Ok(AppliedCheckpointOutcome::InvalidCheckpoint);
                }
                if sequence <= recorded_sequence {
                    return Ok(AppliedCheckpointOutcome::Accepted);
                }
            }
            tx.execute(
                "INSERT INTO sync_host_applied_checkpoints(
                    local_root_uuid,library_id,authority_id,epoch,device_id,authorization_generation,
                    applied_commit_seq,applied_digest
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(local_root_uuid,library_id,authority_id,epoch,device_id) DO UPDATE SET
                    authorization_generation=excluded.authorization_generation,
                    applied_commit_seq=excluded.applied_commit_seq,
                    applied_digest=excluded.applied_digest
                 WHERE sync_host_applied_checkpoints.authorization_generation!=excluded.authorization_generation
                    OR sync_host_applied_checkpoints.applied_commit_seq<excluded.applied_commit_seq",
                params![root, library, authority, epoch, device, generation, sequence, checkpoint.digest],
            ).map_err(storage)?;
            tx.commit().map_err(storage)?;
            Ok(AppliedCheckpointOutcome::Accepted)
        })
    }
}

pub(super) fn contains_published_prefix(
    tx: &Transaction<'_>,
    root: &str,
    library: &str,
    authority: &str,
    epoch: i64,
    sequence: i64,
) -> Result<bool, Error> {
    let key = published_prefix_key(root, library, authority, epoch);
    let stored = stored_published_prefix(tx, &key)?;
    let observed = observed_published_prefix(tx, library, authority, epoch)?;
    if sequence > observed {
        return Ok(false);
    }
    if stored == Some(observed) {
        return Ok(true);
    }
    // A folded baseline proves every sequence at or below itself.
    let baseline = snapshot_baseline(tx, library, authority, epoch)?.map_or(0, |(seq, _)| seq);
    if sequence < baseline {
        return Ok(false);
    }
    if sequence == baseline {
        return Ok(true);
    }
    // Projects made by a build without the watermark can still report an
    // existing valid prefix. An ACK never backfills the publisher's cache.
    let rows: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM sync_commits WHERE publication_state='published'
           AND library_id=?1 AND authority_id=?2 AND epoch=?3 AND commit_seq BETWEEN ?5 AND ?4",
            params![library, authority, epoch, sequence, baseline + 1],
            |row| row.get(0),
        )
        .map_err(storage)?;
    Ok(rows == sequence - baseline)
}
