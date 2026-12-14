//! Default-off reclamation of the published host log below a proven watermark.

use rusqlite::{params, TransactionBehavior};

use crate::domain::sync::{CommitCheckpoint, CommitSeq, SyncBinding};
use crate::error::Error;
use crate::infrastructure::sqlite::{support::storage, SqliteDatabase};

use super::host_ledger::{
    published_prefix_key, stored_published_prefix, validated_host_binding, write_published_prefix,
};

impl SqliteDatabase {
    /// Fold the published prefix proven durable by every currently authorized
    /// peer into the snapshot baseline, then delete exactly that prefix.
    ///
    /// The switch only gates deletion: verification, applied-checkpoint
    /// reporting and snapshot reads always stay available. A missing report
    /// counts as GENESIS, a revoked or rebound authorization does not
    /// participate, and zero effective authorizations skip the cycle. The
    /// baseline write and every deletion share this writer transaction.
    pub fn truncate_host_log(
        &self,
        binding: SyncBinding,
    ) -> Result<Option<CommitCheckpoint>, Error> {
        self.writer.run(move |connection| {
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let configured = validated_host_binding(&tx, binding)?;
            let enabled: bool = tx
                .query_row(
                    "SELECT host_log_truncation FROM sync_binding WHERE singleton=1",
                    [],
                    |row| row.get(0),
                )
                .map_err(storage)?;
            if !enabled {
                return Ok(None);
            }
            let root = super::super::durability::active_root(&tx)?.to_string();
            if configured.4.as_deref() != Some(root.as_str()) {
                return Err(Error::conflict(
                    "host log truncation requires the active local root",
                ));
            }
            // Re-read the effective authorizations inside the writer
            // transaction. Only an unrevoked peer with its current credential
            // generation can prove progress; a missing or superseded report
            // contributes GENESIS so it can only hold the watermark back.
            let mut statement = tx
                .prepare(
                    "SELECT COALESCE(a.applied_commit_seq,0)
                     FROM sync_peers p
                     LEFT JOIN sync_host_applied_checkpoints a
                       ON a.local_root_uuid=?1 AND a.library_id=?2
                      AND a.authority_id=?3 AND a.epoch=?4
                      AND a.device_id=p.device_id
                      AND a.authorization_generation=p.authorization_generation
                     WHERE p.library_id=?2 AND p.revoked_at IS NULL",
                )
                .map_err(storage)?;
            let rows = statement
                .query_map(
                    params![root, configured.0, configured.1, configured.2],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(storage)?;
            let mut peers = 0u64;
            let mut watermark: Option<i64> = None;
            for row in rows {
                let reported = row.map_err(storage)?;
                peers = peers.saturating_add(1);
                // Re-prove each stored watermark inside this transaction. A
                // report that no longer resolves to the contiguous published
                // prefix (for example after a rebuilt projection) proves
                // nothing and counts as GENESIS.
                let value = if reported > 0
                    && super::applied_checkpoints::contains_published_prefix(
                        &tx,
                        &root,
                        &configured.0,
                        &configured.1,
                        configured.2,
                        reported,
                    )? {
                    reported
                } else {
                    0
                };
                watermark = Some(watermark.map_or(value, |old| old.min(value)));
            }
            drop(statement);
            if peers == 0 {
                return Ok(None);
            }
            let upper = watermark.unwrap_or(0);
            let floor = super::super::snapshot::baseline_anchor(&tx, binding)?
                .map(|checkpoint| i64::try_from(checkpoint.sequence.as_u64()).map_err(storage))
                .transpose()?
                .unwrap_or(0);
            if upper <= floor {
                return Ok(None);
            }
            let upper_sequence = CommitSeq::from_u64(u64::try_from(upper).map_err(storage)?);
            // Replay the existing baseline plus the retained suffix. A
            // watermark above the contiguous published prefix is not provable
            // and therefore cannot become a new deletion boundary.
            let (checkpoint, records) =
                super::super::snapshot::fold_published_records(&tx, binding, upper_sequence)?;
            if checkpoint.sequence != upper_sequence {
                return Ok(None);
            }
            super::super::snapshot::persist_baseline(&tx, binding, checkpoint, &records)?;
            tx.execute(
                "DELETE FROM sync_commits
                 WHERE library_id=?1 AND authority_id=?2 AND epoch=?3
                   AND publication_state='published' AND commit_seq<=?4",
                params![configured.0, configured.1, configured.2, upper],
            )
            .map_err(storage)?;
            // The published-prefix watermark stays valid after reclamation:
            // H is now proven by the baseline, and any already-proven higher
            // suffix remains published.
            let key = published_prefix_key(&root, &configured.0, &configured.1, configured.2);
            let stored = stored_published_prefix(&tx, &key)?;
            write_published_prefix(&tx, &key, stored.unwrap_or(0).max(upper))?;
            tx.commit().map_err(storage)?;
            Ok(Some(checkpoint))
        })
    }
}
