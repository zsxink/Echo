//! Host-side confirmations of peer progress, scoped to an authorization.

use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};
use uuid::Uuid;

use crate::application::ports::{AppliedCheckpointOutcome, HostAppliedCheckpointPort};
use crate::domain::ids::LibraryRootId;
use crate::domain::sync::{CommitCheckpoint, CommitSeq, DeviceId, DeviceSyncProgress, SyncBinding};
use crate::error::Error;
use crate::infrastructure::sqlite::{support::storage, SqliteDatabase};

use super::host_ledger::{
    observed_published_prefix, published_prefix_key, snapshot_baseline, stored_published_prefix,
    validated_host_binding,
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

impl SqliteDatabase {
    /// Read every currently authorized peer's verified applied checkpoint.
    /// Missing, stale-generation or unverifiable reports remain GENESIS.
    ///
    /// # Errors
    /// Rejects an inactive host binding, root mismatch and storage failures.
    pub fn host_applied_sync_progress(
        &self,
        binding: SyncBinding,
    ) -> Result<Vec<DeviceSyncProgress>, Error> {
        self.writer.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let configured = validated_host_binding(&tx, binding)?;
            let root = super::super::durability::active_root(&tx)?.to_string();
            if configured.4.as_deref() != Some(root.as_str()) {
                return Err(Error::conflict(
                    "host sync progress requires the active local root",
                ));
            }
            effective_device_progress(&tx, &root, binding)
        })
    }
}

pub(super) fn effective_device_progress(
    tx: &Transaction<'_>,
    root: &str,
    binding: SyncBinding,
) -> Result<Vec<DeviceSyncProgress>, Error> {
    let library = binding.library_id.as_uuid().to_string();
    let authority = binding.authority_id.as_uuid().to_string();
    let epoch = i64::try_from(binding.epoch.as_u64()).map_err(storage)?;
    let mut statement = tx
        .prepare(
            "SELECT p.device_id,COALESCE(a.applied_commit_seq,0),a.applied_digest
             FROM sync_peers p
             LEFT JOIN sync_host_applied_checkpoints a
               ON a.local_root_uuid=?1 AND a.library_id=?2
              AND a.authority_id=?3 AND a.epoch=?4
              AND a.device_id=p.device_id
              AND a.authorization_generation=p.authorization_generation
             WHERE p.library_id=?2 AND p.revoked_at IS NULL
             ORDER BY p.authorized_at,p.device_id",
        )
        .map_err(storage)?;
    let rows = statement
        .query_map(params![root, library, authority, epoch], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<Vec<u8>>>(2)?,
            ))
        })
        .map_err(storage)?;
    let mut progress = Vec::new();
    for row in rows {
        let (device, reported, digest) = row.map_err(storage)?;
        let device = DeviceId::from_uuid(Uuid::parse_str(&device).map_err(storage)?);
        let mut checkpoint = CommitCheckpoint {
            binding,
            sequence: CommitSeq::GENESIS,
            digest: [0; 32],
        };
        if reported > 0 {
            if let Some(digest) = digest.and_then(|bytes| <[u8; 32]>::try_from(bytes).ok()) {
                if published_digest(tx, &library, &authority, epoch, reported)? == Some(digest)
                    && contains_published_prefix(tx, root, &library, &authority, epoch, reported)?
                {
                    checkpoint = CommitCheckpoint {
                        binding,
                        sequence: CommitSeq::from_u64(u64::try_from(reported).map_err(storage)?),
                        digest,
                    };
                }
            }
        }
        progress.push(DeviceSyncProgress { device, checkpoint });
    }
    Ok(progress)
}

fn published_digest(
    tx: &Transaction<'_>,
    library: &str,
    authority: &str,
    epoch: i64,
    sequence: i64,
) -> Result<Option<[u8; 32]>, Error> {
    let published: Option<Vec<u8>> = tx
        .query_row(
            "SELECT commit_digest FROM sync_commits
             WHERE commit_seq=?1 AND publication_state='published'
               AND library_id=?2 AND authority_id=?3 AND epoch=?4",
            params![sequence, library, authority, epoch],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    let digest = match published {
        Some(digest) => Some(digest),
        None => snapshot_baseline(tx, library, authority, epoch)?
            .and_then(|(baseline, digest)| (baseline == sequence).then_some(digest.to_vec())),
    };
    digest
        .map(|bytes| {
            <[u8; 32]>::try_from(bytes).map_err(|_| Error::InvariantViolation {
                why: "invalid published checkpoint digest length".to_owned(),
            })
        })
        .transpose()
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
