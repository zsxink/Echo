#[allow(clippy::wildcard_imports)]
use super::*;

impl HostBatchConfirmationPort for SqliteDatabase {
    fn stage_confirmation_batch(
        &self,
        binding: SyncBinding,
        entries: &[BatchConfirmationEntry],
    ) -> Result<Vec<StagedConfirmation>, Error> {
        self.stage_ordered_batch(binding, entries, false)?
            .ok_or_else(|| Error::conflict("unexpected replay in local batch"))
    }

    fn stage_fresh_peer_batch(
        &self,
        binding: SyncBinding,
        entries: &[BatchConfirmationEntry],
    ) -> Result<Option<Vec<StagedConfirmation>>, Error> {
        self.stage_ordered_batch(binding, entries, true)
    }

    #[allow(clippy::too_many_lines)]
    fn mark_published_batch(&self, checkpoints: &[CommitCheckpoint]) -> Result<(), Error> {
        if checkpoints.is_empty() {
            return Ok(());
        }
        let binding = checkpoints[0].binding;
        if checkpoints.iter().any(|entry| entry.binding != binding) {
            return Err(Error::conflict(
                "publication batch spans more than one sync binding",
            ));
        }
        let control = self.library_control();
        let checkpoints = checkpoints.to_vec();
        let batch_size = checkpoints.len();
        let operation_label = "mark_published_batch";
        self.writer.run_with_sync_wake_traced(operation_label, "metadata", batch_size, move |connection| {
            let _transaction =
                SyncPhaseTimer::new("sqlite_transaction", operation_label, "metadata", batch_size);
            let tx = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let library = binding.library_id.as_uuid().to_string();
            let authority = binding.authority_id.as_uuid().to_string();
            let epoch = i64::try_from(binding.epoch.as_u64()).map_err(storage)?;
            let mut rows = Vec::with_capacity(checkpoints.len());
            let mut statement = tx.prepare_cached(
                "SELECT c.previous_digest, c.publication_state, c.origin_device_id, i.outcome_json
                 FROM sync_commits c
                 LEFT JOIN sync_inbox i ON c.publication_state='pending'
                     AND c.mutation_id=i.mutation_id AND c.origin_device_id=i.origin_device_id
                 WHERE c.commit_seq=?1 AND c.commit_digest=?2 AND c.library_id=?3 AND c.authority_id=?4 AND c.epoch=?5",
            ).map_err(storage)?;
            for checkpoint in &checkpoints {
                let sequence = i64::try_from(checkpoint.sequence.as_u64()).map_err(storage)?;
                let row: Option<(Vec<u8>, String, String, Option<String>)> = statement
                    .query_row(
                        params![sequence, checkpoint.digest.as_slice(), library, authority, epoch],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()
                    .map_err(storage)?;
                let Some((previous_digest, publication_state, origin_device, stage_json)) = row
                else {
                    return Err(Error::conflict(
                        "publication checkpoint does not match a staged commit",
                    ));
                };
                let stage_operation = stage_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<StagedConfirmation>(raw).ok())
                    .and_then(|staged| {
                        let value: serde_json::Value = serde_json::from_str(&staged.outcome_json).ok()?;
                        match value.get("batch_operation") {
                            Some(operation) => uuid::Uuid::parse_str(operation.as_str()?).ok(),
                            // A single remote confirmation is recovered by the
                            // same batch publisher after a host restart.
                            None => Some(crate::infrastructure::sqlite::sync::durability::identity(
                                "host-confirmation",
                                &staged.mutation_id.as_uuid().to_string(),
                            )),
                        }
                    });
                rows.push(PublicationRow {
                    checkpoint: *checkpoint,
                    sequence,
                    previous_digest,
                    publication_state,
                    origin_device,
                    stage_operation,
                });
            }
            drop(statement);
            for pair in rows.windows(2) {
                if pair[1].sequence != pair[0].sequence.saturating_add(1) {
                    return Err(Error::conflict(
                        "publication batch is not a contiguous sequence range",
                    ));
                }
            }
            // Exact retries may include rows already published. They must be a
            // prefix of the requested range, never a hole in the middle.
            let first_pending = rows
                .iter()
                .position(|row| row.publication_state != "published")
                .unwrap_or(rows.len());
            if first_pending == rows.len() {
                return Ok(((), false));
            }
            if rows[first_pending..]
                .iter()
                .any(|row| row.publication_state == "published")
            {
                return Err(Error::conflict(
                    "publication batch contains a published entry after a pending one",
                ));
            }
            let pending = &rows[first_pending..];
            let first_sequence = pending[0].sequence;
            let root = crate::infrastructure::sqlite::sync::durability::active_root(&tx)?;
            let prefix = resolve_published_prefix(
                &tx,
                &root.to_string(),
                &library,
                &authority,
                epoch,
                first_sequence,
            )?;
            if prefix < first_sequence - 1 {
                return Err(Error::conflict(
                    "publication requires a continuous published predecessor prefix",
                ));
            }
            let expected_previous: Vec<u8> = if first_sequence == 1 {
                vec![0; 32]
            } else {
                let previous: Option<Vec<u8>> = tx
                    .query_row(
                        "SELECT commit_digest FROM sync_commits WHERE commit_seq=?1",
                        params![first_sequence - 1],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(storage)?;
                match previous {
                    Some(bytes) => bytes,
                    None => match snapshot_baseline(&tx, &library, &authority, epoch)? {
                        Some((baseline, digest)) if baseline == first_sequence - 1 => {
                            digest.to_vec()
                        }
                        _ => {
                            return Err(Error::conflict(
                                "publication predecessor digest mismatch",
                            ))
                        }
                    },
                }
            };
            if pending[0].previous_digest != expected_previous {
                return Err(Error::conflict("publication predecessor digest mismatch"));
            }
            for pair in pending.windows(2) {
                if pair[1].previous_digest != pair[0].checkpoint.digest {
                    return Err(Error::conflict("publication batch digest chain mismatch"));
                }
            }
            let local_device: String = tx
                .query_row(
                    "SELECT value FROM device_state WHERE key='device_id'",
                    [],
                    |row| row.get(0),
                )
                .map_err(storage)?;
            let sync_work = pending
                .iter()
                .any(|row| row.origin_device != local_device);
            let last_sequence = pending.last().map_or(first_sequence, |row| row.sequence);
            tx.execute(
                "UPDATE sync_commits SET publication_state='published' WHERE commit_seq BETWEEN ?1 AND ?2 AND publication_state='pending'",
                params![first_sequence, last_sequence],
            )
            .map_err(storage)?;
            write_published_prefix(
                &tx,
                &published_prefix_key(&root.to_string(), &library, &authority, epoch),
                prefix.max(last_sequence),
            )?;
            let operation = crate::infrastructure::sqlite::sync::durability::identity(
                "host-published-batch",
                &format!(
                    "{}:{}:{}",
                    binding.library_id.as_uuid(),
                    first_sequence,
                    last_sequence
                ),
            );
            let items: Vec<(CommitCheckpoint, Option<uuid::Uuid>)> = pending
                .iter()
                .map(|row| (row.checkpoint, row.stage_operation))
                .collect();
            crate::infrastructure::sqlite::sync::durability::commit_publication_batch_projection(
                control, tx, root, operation, items,
            )?;
            Ok(((), sync_work))
        })
    }
}
