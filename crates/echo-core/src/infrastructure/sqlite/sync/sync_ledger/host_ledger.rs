//! HostCommitLedgerPort impl — confirmation staging, commit pages, outcome records.

#[allow(unused_imports, clippy::wildcard_imports)]
use super::*;

#[allow(clippy::wildcard_imports)]
use super::host_ledger_apply::*;
use crate::application::ports::HostCommitPageReader;
use crate::logging::SyncPhaseTimer;

/// The single "plan → directory commit → SQLite projection" tail that every
/// host confirmation branch shares: an exact inbox retry, a terminal rejection,
/// an already-deleted object, and a newly accepted commit all end here.
///
/// Each branch has already written its own rows into `tx`; this consumes the
/// transaction, so a branch cannot accidentally commit the SQLite ledger before
/// the directory has accepted the same after-image, and cannot keep going after
/// a `SavedPendingProjection` result. Keeping one copy is what stops the four
/// branches from drifting apart as the protocol evolves.
fn commit_confirmation(
    control: Option<std::sync::Arc<dyn crate::application::ports::ControlPlanePort>>,
    tx: rusqlite::Transaction<'_>,
    mutation: MutationId,
    first_sequence: u64,
    entries: &[(DeviceId, MutationId)],
) -> Result<(), Error> {
    let root = super::super::durability::active_root(&tx)?;
    let operation =
        super::super::durability::identity("host-confirmation", &mutation.as_uuid().to_string());
    super::super::durability::commit_host_confirmation_projection(
        control,
        tx,
        root,
        operation,
        super::super::durability::HostConfirmationCapture {
            first_sequence,
            entries,
        },
    )
}

type ConfiguredBinding = (String, String, i64, String, Option<String>);

struct PublicationRow {
    checkpoint: CommitCheckpoint,
    sequence: i64,
    previous_digest: Vec<u8>,
    publication_state: String,
    origin_device: String,
    stage_operation: Option<uuid::Uuid>,
}

fn candidate_digest(candidate: &MutationCandidate) -> Result<blake3::Hash, Error> {
    let payload = serde_json::to_vec(candidate).map_err(storage)?;
    Ok(blake3::hash(&payload))
}

/// Namespace of the durable publication watermark. The local root is part of
/// the key so `detach_lan_sync_context`'s `DELETE FROM sync_state WHERE key
/// LIKE '%<root>%'` invalidates it together with the rest of the context.
pub(super) fn published_prefix_key(
    root: &str,
    library: &str,
    authority: &str,
    epoch: i64,
) -> String {
    format!("host_published_seq:{root}:{library}:{authority}:{epoch}")
}

fn write_published_prefix(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    prefix: i64,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO sync_state(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, prefix.to_string()],
    )
    .map_err(storage)?;
    Ok(())
}

pub(super) fn stored_published_prefix(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
) -> Result<Option<i64>, Error> {
    Ok(tx
        .prepare_cached("SELECT value FROM sync_state WHERE key=?1")
        .map_err(storage)?
        .query_row(params![key], |row| row.get::<_, String>(0))
        .optional()
        .map_err(storage)?
        .and_then(|raw| raw.parse::<i64>().ok()))
}

pub(super) fn observed_published_prefix(
    tx: &rusqlite::Transaction<'_>,
    library: &str,
    authority: &str,
    epoch: i64,
) -> Result<i64, Error> {
    // `publication_state` is constrained to exactly these two values, so both
    // boundaries are single index probes on `sync_commits_publication`.
    let first_unpublished: Option<i64> = tx
        .prepare_cached(
            "SELECT MIN(commit_seq) FROM sync_commits WHERE publication_state='pending'",
        )
        .map_err(storage)?
        .query_row([], |row| row.get(0))
        .map_err(storage)?;
    let newest_published: i64 = tx
        .prepare_cached(
            "SELECT COALESCE(MAX(commit_seq),0) FROM sync_commits WHERE publication_state='published' AND library_id=?1 AND authority_id=?2 AND epoch=?3",
        )
        .map_err(storage)?
        .query_row(params![library, authority, epoch], |row| row.get(0))
        .map_err(storage)?;
    Ok(first_unpublished.map_or(newest_published, |first| {
        first.saturating_sub(1).min(newest_published)
    }))
}

/// Length of the proven "every commit at or below this sequence is published
/// under this binding" prefix, for a publication that wants to advance to
/// `sequence`.
///
/// The invariant itself is unchanged; only the way it is established is. It
/// used to be re-proved by scanning every predecessor row inside the
/// publication write transaction, which is O(n) per publication and O(n²)
/// across a log of n commits. The watermark stores the already-proven prefix
/// length in the existing `sync_state` KV table (no migration) and is
/// cross-checked against the two index-only O(1) boundaries of a contiguous
/// published prefix: the lowest unpublished sequence and the highest published
/// one. A missing or disagreeing watermark (new epoch, rebind, rebuilt
/// projection, truncated log, an unpublished hole below a published row) falls
/// back to the original scan once and backfills only what that scan proved, so
/// the watermark can save repeated work but can never be more optimistic than
/// the scan it replaces.
fn resolve_published_prefix(
    tx: &rusqlite::Transaction<'_>,
    root: &str,
    library: &str,
    authority: &str,
    epoch: i64,
    sequence: i64,
) -> Result<i64, Error> {
    let key = published_prefix_key(root, library, authority, epoch);
    let stored = stored_published_prefix(tx, &key)?;
    let observed = observed_published_prefix(tx, library, authority, epoch)?;
    if stored == Some(observed) {
        return Ok(observed);
    }
    let (predecessors, invalid): (i64, i64) = tx
        .prepare_cached(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN publication_state!='published' OR library_id!=?2 OR authority_id!=?3 OR epoch!=?4 THEN 1 ELSE 0 END),0) FROM sync_commits WHERE commit_seq<?1",
        )
        .map_err(storage)?
        .query_row(params![sequence, library, authority, epoch], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(storage)?;
    if predecessors != sequence - 1 || invalid != 0 {
        return Err(Error::conflict(
            "publication requires a continuous published predecessor prefix",
        ));
    }
    // Backfill only the prefix this scan proved, never the observed maximum:
    // rows above `sequence` may exist and be published without this call
    // having re-verified the chain that leads to them.
    write_published_prefix(tx, &key, sequence - 1)?;
    Ok(sequence - 1)
}

fn validated_host_binding(
    tx: &rusqlite::Transaction<'_>,
    binding: SyncBinding,
) -> Result<ConfiguredBinding, Error> {
    let configured: ConfiguredBinding = tx
        .query_row(
            "SELECT library_id, authority_id, epoch, role, local_root_uuid FROM sync_binding WHERE singleton = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .optional()
        .map_err(storage)?
        .ok_or_else(|| Error::conflict("host sync binding does not match this library"))?;
    let expected = (
        binding.library_id.as_uuid().to_string(),
        binding.authority_id.as_uuid().to_string(),
        i64::try_from(binding.epoch.as_u64()).map_err(|_| {
            Error::validation(crate::error::Subject::Other, "epoch", "out of range")
        })?,
    );
    if configured.3 != "host"
        || configured.4.is_none()
        || (configured.0.as_str(), configured.1.as_str(), configured.2)
            != (expected.0.as_str(), expected.1.as_str(), expected.2)
    {
        return Err(Error::conflict(
            "host sync binding does not match this library",
        ));
    }
    Ok(configured)
}

/// Stage one candidate inside the caller's transaction. The caller owns the
/// directory commit: the single-confirmation path commits its own operation,
/// while the baseline batch path stages many candidates and commits once.
#[allow(clippy::too_many_lines)]
fn stage_candidate_at(
    tx: &rusqlite::Transaction<'_>,
    binding: SyncBinding,
    configured: &ConfiguredBinding,
    candidate: &MutationCandidate,
    changed_at_ms: Option<u64>,
    batch_operation: Option<uuid::Uuid>,
) -> Result<StagedConfirmation, Error> {
    validate_candidate_payload(candidate)?;
    let payload_digest = candidate_digest(candidate)?.to_hex();
    let origin = candidate.origin_device_id.as_uuid().to_string();

    ensure_origin_authorized(tx, &origin, &configured.0)?;

    if let Some(staged) = prior_confirmation(tx, &origin, candidate, payload_digest.as_str())? {
        return Ok(staged);
    }
    let candidate = normalize_member_alias_object(tx, candidate.clone())?;
    let submitted_resources = candidate.resource_refs.clone();
    let (candidate, song_alias) = super::super::song_aliases::normalize(tx, candidate)?;

    // The independent checkpoint is published outside this transaction.
    // Single confirmations check for pending predecessors here so inbox
    // retries above can still finish publication. The batch caller already
    // checked once before staging the first entry in the same transaction.
    if batch_operation.is_none() {
        ensure_no_pending_predecessor(tx, None)?;
    }

    let (kind, object_uuid) = object_identity(candidate.object);
    let (already_deleted, current, current_changed_at_ms) = load_confirmed_object(tx, &candidate)?;
    let current = exclude_final_playlist_members(tx, candidate.object, current)?;
    let cursor = load_origin_cursor(tx, candidate.origin_device_id)?;
    let cursor = recover_adjacent_terminal_predecessor(tx, &origin, &candidate, cursor)?;
    let next: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(commit_seq), 0) + 1 FROM sync_commits",
            [],
            |row| row.get(0),
        )
        .map_err(storage)?;
    let sequence = CommitSeq::from_u64(u64::try_from(next).map_err(storage)?);
    let canonical_candidate = exclude_historical_member_aliases(tx, &candidate)?;
    // Arbitration input: the time frozen when the edit was queued. A
    // payload-embedded HLC only exists on records written by an earlier
    // release, so it is a fallback, never the primary source.
    let candidate_changed_at_ms =
        changed_at_ms.unwrap_or_else(|| payload_changed_at_ms(&candidate.payload).unwrap_or(0));
    let decision = confirm_candidate_at(
        current.as_ref(),
        cursor,
        &canonical_candidate,
        sequence,
        candidate_changed_at_ms,
        current_changed_at_ms,
    );

    if let Err(rejection) = decision {
        let staged = StagedConfirmation {
            mutation_id: candidate.mutation_id,
            outcome_json: rejection_outcome_json(rejection, cursor),
            checkpoint: None,
        };
        // A permanent rejection still consumes a correctly chained
        // origin event. The replica advances its local cursor when it
        // records this outcome; keep the host cursor in lockstep so
        // later events do not remain blocked behind the rejected ID.
        if terminal_rejection_consumes_origin(rejection) {
            advance_origin_cursor_for_terminal_rejection(tx, &origin, &candidate, cursor)?;
        }
        record_inbox_outcome(tx, &origin, &candidate, &payload_digest, &staged, None)?;
        return Ok(staged);
    }
    let confirmed =
        decision.map_err(|error| Error::conflict(format!("mutation rejected: {error:?}")))?;
    if already_deleted {
        return stage_already_deleted(tx, &origin, &candidate, &payload_digest, &confirmed);
    }
    let is_tombstone = candidate.payload == serde_json::json!({"tombstone": true});
    let previous_digest: Vec<u8> = tx
        .query_row(
            "SELECT commit_digest FROM sync_commits ORDER BY commit_seq DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?
        .unwrap_or_else(|| vec![0; 32]);
    if previous_digest.len() != 32 {
        return Err(Error::InvariantViolation {
            why: "invalid previous LAN commit digest".to_owned(),
        });
    }
    let previous_digest: [u8; 32] =
        previous_digest
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvariantViolation {
                why: "invalid previous LAN commit digest".to_owned(),
            })?;
    let (canonical_json, commit_digest) = encode_commit(
        binding,
        &candidate,
        &confirmed.object.payload,
        sequence,
        previous_digest,
        &confirmed.aliases,
        song_alias.as_ref(),
    )?;
    tx.execute("INSERT INTO sync_commits(commit_seq, library_id, authority_id, epoch, origin_device_id, mutation_id, canonical_json, previous_digest, commit_digest, publication_state, created_at) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', ?10)", params![next, configured.0, configured.1, configured.2, origin, candidate.mutation_id.as_uuid().to_string(), canonical_json, previous_digest, commit_digest, now_ms()]).map_err(storage)?;
    super::super::manifests::replace(tx, kind, &object_uuid, &candidate.resource_refs)?;
    if let Some((alias, canonical)) = &song_alias {
        super::super::song_aliases::persist(tx, alias, canonical, next)?;
        // Differing sidecars/covers remain durable held evidence under
        // the original alias, even when the canonical song keeps its
        // first-confirmed resource set.
        super::super::manifests::replace(tx, "song", alias, &submitted_resources)?;
    }
    persist_confirmed_object(
        tx,
        &candidate,
        &confirmed.object,
        next,
        is_tombstone,
        configured.4.as_deref(),
        confirmed.changed_at_ms,
    )?;
    persist_member_aliases(tx, &confirmed.aliases, next)?;
    if let Some((alias, canonical)) = &song_alias {
        super::super::song_aliases::project(tx, alias, canonical)?;
    }
    tx.execute("INSERT INTO sync_origin_cursors(origin_device_id, origin_seq, last_mutation_id) VALUES(?1, ?2, ?3) ON CONFLICT(origin_device_id) DO UPDATE SET origin_seq=excluded.origin_seq, last_mutation_id=excluded.last_mutation_id", params![origin, i64::try_from(confirmed.origin_cursor.origin_seq).map_err(storage)?, candidate.mutation_id.as_uuid().to_string()]).map_err(storage)?;
    if let Some(conflict) = confirmed.conflict {
        tx.execute("INSERT INTO sync_conflicts(conflict_id, object_type, object_uuid, replaced_version, accepted_version, replaced_payload_json, accepted_payload_json, resolved_at) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL)", params![super::super::durability::identity("conflict", &candidate.mutation_id.as_uuid().to_string()).to_string(), kind, object_uuid, i64::try_from(conflict.replaced_version.commit_seq().as_u64()).map_err(storage)?, next, serde_json::to_string(&conflict.replaced_payload).map_err(storage)?, serde_json::to_string(&conflict.accepted_payload).map_err(storage)?]).map_err(storage)?;
    }
    let checkpoint = CommitCheckpoint {
        binding,
        sequence,
        digest: commit_digest
            .as_slice()
            .try_into()
            .map_err(|_| Error::InvariantViolation {
                why: "invalid LAN commit digest length".to_owned(),
            })?,
    };
    let outcome_json = batch_operation.map_or_else(
        || "{\"accepted\":true}".to_owned(),
        |operation| {
            serde_json::json!({
                "accepted": true,
                "batch_operation": operation.to_string(),
            })
            .to_string()
        },
    );
    let staged = StagedConfirmation {
        mutation_id: candidate.mutation_id,
        outcome_json,
        checkpoint: Some(checkpoint),
    };
    record_inbox_outcome(
        tx,
        &origin,
        &candidate,
        &payload_digest,
        &staged,
        Some(next),
    )?;
    Ok(staged)
}

impl HostCommitLedgerPort for SqliteDatabase {
    fn stage_confirmation(
        &self,
        binding: SyncBinding,
        candidate: &MutationCandidate,
    ) -> Result<StagedConfirmation, Error> {
        self.stage_confirmation_at(binding, candidate, None)
    }

    /// Confirm a mutation using the edit time frozen on the sender's queue.
    ///
    /// The wire timestamp is the arbitration input: every device edits the same
    /// object, so the newest edit has to win. Falling back to the payload's
    /// legacy HLC only serves records written by an earlier release.
    fn stage_confirmation_at(
        &self,
        binding: SyncBinding,
        candidate: &MutationCandidate,
        changed_at_ms: Option<u64>,
    ) -> Result<StagedConfirmation, Error> {
        let candidate = candidate.clone();
        let control = self.library_control();
        self.writer
            .run_traced("stage_confirmation_at", "metadata", 1, move |connection| {
                let _transaction = SyncPhaseTimer::new(
                    "sqlite_transaction",
                    "stage_confirmation_at",
                    "metadata",
                    1,
                );
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(storage)?;
                let configured = validated_host_binding(&tx, binding)?;
                let first_sequence: i64 = tx
                    .query_row(
                        "SELECT COALESCE(MAX(commit_seq), 0) + 1 FROM sync_commits",
                        [],
                        |row| row.get(0),
                    )
                    .map_err(storage)?;
                let staged =
                    stage_candidate_at(&tx, binding, &configured, &candidate, changed_at_ms, None)?;
                commit_confirmation(
                    control,
                    tx,
                    candidate.mutation_id,
                    u64::try_from(first_sequence).map_err(storage)?,
                    &[(candidate.origin_device_id, candidate.mutation_id)],
                )?;
                Ok(staged)
            })
    }

    fn published_confirmation(
        &self,
        binding: SyncBinding,
        candidate: &MutationCandidate,
    ) -> Result<Option<StagedConfirmation>, Error> {
        let origin = candidate.origin_device_id.as_uuid().to_string();
        let id = candidate.mutation_id.as_uuid().to_string();
        let library = binding.library_id.as_uuid().to_string();
        let authority = binding.authority_id.as_uuid().to_string();
        let epoch = i64::try_from(binding.epoch.as_u64()).map_err(storage)?;
        let receipt = self.with_reader(|connection| {
            let tx = connection.unchecked_transaction().map_err(storage)?;
            let receipt: Option<(String, String, i64, Vec<u8>)> = tx
                .query_row(
                    "SELECT i.payload_digest, i.outcome_json, c.commit_seq, c.commit_digest
                 FROM sync_inbox i
                 JOIN sync_commits c ON c.commit_seq=i.commit_seq
                     AND c.origin_device_id=i.origin_device_id AND c.mutation_id=i.mutation_id
                 JOIN sync_binding b ON b.singleton=1 AND b.role='host'
                     AND b.local_root_uuid IS NOT NULL AND b.library_id=c.library_id
                     AND b.authority_id=c.authority_id AND b.epoch=c.epoch
                 WHERE i.origin_device_id=?1 AND i.mutation_id=?2
                     AND c.publication_state='published'
                     AND c.library_id=?3 AND c.authority_id=?4 AND c.epoch=?5",
                    params![origin, id, library, authority, epoch],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(storage)?;
            if let Some((_, _, sequence, _)) = receipt.as_ref() {
                ensure_origin_authorized(&tx, &origin, &library)?;
                ensure_no_pending_predecessor(&tx, Some(*sequence))?;
            }
            Ok(receipt)
        })?;
        let Some((payload_digest, outcome, sequence, digest)) = receipt else {
            return Ok(None);
        };
        validate_candidate_payload(candidate)?;
        if candidate_digest(candidate)?.to_hex().as_str() != payload_digest {
            return Err(Error::conflict(
                "mutation identity was reused with different content",
            ));
        }
        let staged: StagedConfirmation = serde_json::from_str(&outcome).map_err(storage)?;
        if staged.mutation_id != candidate.mutation_id
            || !staged.checkpoint.is_some_and(|checkpoint| {
                checkpoint.binding == binding
                    && i64::try_from(checkpoint.sequence.as_u64()).ok() == Some(sequence)
                    && checkpoint.digest.as_slice() == digest
            })
        {
            return Err(Error::conflict(
                "published mutation receipt does not match the ledger",
            ));
        }
        Ok(Some(staged))
    }

    fn mark_published(&self, checkpoint: CommitCheckpoint) -> Result<(), Error> {
        let control = self.library_control();
        let operation = "mark_published";
        self.writer.run_with_sync_wake_traced(operation, "metadata", 1, move |connection| {
            let _transaction =
                SyncPhaseTimer::new("sqlite_transaction", operation, "metadata", 1);
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let sequence = i64::try_from(checkpoint.sequence.as_u64()).map_err(storage)?;
            let library = checkpoint.binding.library_id.as_uuid().to_string();
            let authority = checkpoint.binding.authority_id.as_uuid().to_string();
            let epoch = i64::try_from(checkpoint.binding.epoch.as_u64()).map_err(storage)?;
            let publication: Option<(Vec<u8>, String, String)> = tx.query_row(
                "SELECT previous_digest, publication_state, origin_device_id FROM sync_commits WHERE commit_seq=?1 AND commit_digest=?2 AND library_id=?3 AND authority_id=?4 AND epoch=?5",
                params![sequence, checkpoint.digest.as_slice(), library, authority, epoch],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).optional().map_err(storage)?;
            let Some((previous_digest, publication_state, origin_device)) = publication else {
                return Err(Error::conflict("publication checkpoint does not match a staged commit"));
            };
            // Validate and update in the same writer transaction, including on
            // exact retries. Neither a missing nor an unpublished predecessor
            // may be bypassed, even when repairing an older ledger.
            let root = super::super::durability::active_root(&tx)?;
            let prefix = resolve_published_prefix(
                &tx,
                &root.to_string(),
                &library,
                &authority,
                epoch,
                sequence,
            )?;
            if prefix < sequence - 1 {
                return Err(Error::conflict("publication requires a continuous published predecessor prefix"));
            }
            let expected_previous: Vec<u8> = if sequence == 1 {
                vec![0; 32]
            } else {
                tx.query_row("SELECT commit_digest FROM sync_commits WHERE commit_seq=?1", params![sequence - 1], |row| row.get(0)).map_err(storage)?
            };
            if previous_digest != expected_previous {
                return Err(Error::conflict("publication predecessor digest mismatch"));
            }
            let local_device: String = tx.query_row(
                "SELECT value FROM device_state WHERE key='device_id'", [], |row| row.get(0),
            ).map_err(storage)?;
            let sync_work = publication_state != "published" && origin_device != local_device;
            tx.execute("UPDATE sync_commits SET publication_state='published' WHERE commit_seq=?1 AND publication_state!='published'", params![sequence]).map_err(storage)?;
            write_published_prefix(
                &tx,
                &published_prefix_key(&root.to_string(), &library, &authority, epoch),
                prefix.max(sequence),
            )?;
            let operation = super::super::durability::identity("host-published",&format!("{}:{}",checkpoint.binding.library_id.as_uuid(),checkpoint.sequence.as_u64()));
            super::super::durability::commit_publication_projection(control,tx,root,operation,checkpoint)?;
            Ok(((), sync_work))
        })
    }

    fn pending_publications(&self, limit: usize) -> Result<Vec<StagedConfirmation>, Error> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.with_reader(|connection| {
            let mut statement = connection.prepare_cached("SELECT i.outcome_json FROM sync_inbox i JOIN sync_commits c ON c.mutation_id=i.mutation_id AND c.origin_device_id=i.origin_device_id WHERE c.publication_state='pending' ORDER BY c.commit_seq LIMIT ?1").map_err(storage)?;
            let rows = statement.query_map(params![limit], |row| row.get::<_, String>(0)).map_err(storage)?;
            rows.map(|row| serde_json::from_str(&row.map_err(storage)?).map_err(storage)).collect()
        })
    }

    fn published_commits_after(
        &self,
        binding: SyncBinding,
        after: CommitSeq,
        expected_digest: [u8; 32],
        limit: usize,
    ) -> Result<Vec<PublishedCommit>, Error> {
        self.published_commit_page(binding, after, expected_digest, limit, usize::MAX)
            .map(|(commits, _)| commits)
    }
}

impl HostCommitPageReader for SqliteDatabase {
    fn published_commit_page(
        &self,
        binding: SyncBinding,
        after: CommitSeq,
        expected_digest: [u8; 32],
        limit: usize,
        max_bytes: usize,
    ) -> Result<(Vec<PublishedCommit>, bool), Error> {
        if limit == 0 || limit > 512 {
            return Err(Error::validation(
                crate::error::Subject::Other,
                "commit page size",
                "must be between 1 and 512",
            ));
        }
        // A held long-poll re-reads this page every 500ms per peer. It must not
        // queue behind the single writer actor: a confirmation transaction
        // (fsync + checkpoint advance) would otherwise delay every watching
        // peer's recheck, and the rechecks themselves would interleave with the
        // publisher's own writes. The read is satisfied from WAL by a pooled
        // read-only connection, so it neither takes the writer lock nor blocks
        // the actor.
        self.with_reader(move |connection| {
            let tx = connection.unchecked_transaction().map_err(storage)?;
            // Genesis has no log row from which to infer its binding. Validate
            // the configured host even for an empty log or an empty response.
            let matching_host: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_binding WHERE singleton=1 AND role='host' AND local_root_uuid IS NOT NULL AND library_id=?1 AND authority_id=?2 AND epoch=?3)",
                params![binding.library_id.as_uuid().to_string(), binding.authority_id.as_uuid().to_string(), i64::try_from(binding.epoch.as_u64()).map_err(storage)?],
                |row| row.get(0),
            ).map_err(storage)?;
            if !matching_host {
                return Err(Error::conflict("host sync binding does not match this library"));
            }
            let after_i64 = i64::try_from(after.as_u64()).map_err(storage)?;
            let anchor: Option<Vec<u8>> = if after_i64 == 0 { None } else {
                tx.query_row("SELECT commit_digest FROM sync_commits WHERE commit_seq=?1 AND publication_state='published' AND library_id=?2 AND authority_id=?3 AND epoch=?4", params![after_i64, binding.library_id.as_uuid().to_string(), binding.authority_id.as_uuid().to_string(), i64::try_from(binding.epoch.as_u64()).map_err(storage)?], |row| row.get(0)).optional().map_err(storage)?
            };
            let actual_anchor = match anchor {
                Some(bytes) => bytes.as_slice().try_into().map_err(|_| Error::InvariantViolation { why: "invalid published anchor digest".to_owned() })?,
                None if after_i64 == 0 => [0u8; 32],
                None => return Err(Error::conflict("requested commit anchor is unavailable")),
            };
            if actual_anchor != expected_digest {
                return Err(Error::conflict("commit anchor digest mismatch"));
            }
            let mut statement = tx.prepare("SELECT commit_seq, previous_digest, commit_digest, canonical_json FROM sync_commits WHERE commit_seq>?1 AND publication_state='published' AND library_id=?2 AND authority_id=?3 AND epoch=?4 ORDER BY commit_seq LIMIT ?5").map_err(storage)?;
            let rows = statement.query_map(params![after_i64, binding.library_id.as_uuid().to_string(), binding.authority_id.as_uuid().to_string(), i64::try_from(binding.epoch.as_u64()).map_err(storage)?, i64::try_from(limit).map_err(storage)?], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, Vec<u8>>(2)?, row.get::<_, String>(3)?))).map_err(storage)?;
            let mut commits = Vec::new();
            let mut retained_bytes = 0usize;
            let mut byte_limited = false;
            let mut expected_sequence = after_i64;
            let mut previous = expected_digest;
            for row in rows {
                let (sequence, previous_bytes, digest_bytes, canonical_json) = row.map_err(storage)?;
                retained_bytes = retained_bytes.saturating_add(canonical_json.len());
                if !commits.is_empty() && retained_bytes > max_bytes {
                    byte_limited = true;
                    break;
                }
                expected_sequence = expected_sequence.checked_add(1).ok_or_else(|| Error::InvariantViolation { why: "published sequence overflow".to_owned() })?;
                let previous_digest: [u8; 32] = previous_bytes.as_slice().try_into().map_err(|_| Error::InvariantViolation { why: "invalid previous digest in commit log".to_owned() })?;
                let digest: [u8; 32] = digest_bytes.as_slice().try_into().map_err(|_| Error::InvariantViolation { why: "invalid digest in commit log".to_owned() })?;
                if sequence != expected_sequence || previous_digest != previous {
                    return Err(Error::conflict("published commit log contains a sequence gap or fork"));
                }
                let numeric_sequence = u64::try_from(sequence).map_err(storage)?;
                let verified = crate::domain::sync::lan_commit_digest(
                    numeric_sequence, &previous_digest, canonical_json.as_bytes()
                ).map_err(storage)?;
                if verified != digest {
                    return Err(Error::conflict("published commit digest does not verify"));
                }
                commits.push(PublishedCommit { sequence: CommitSeq::from_u64(numeric_sequence), previous_digest, digest, canonical_json });
                previous = digest;
            }
            drop(statement);
            tx.commit().map_err(storage)?;
            let more = byte_limited || commits.len() == limit;
            Ok((commits, more))
        })
    }
}

impl SqliteDatabase {
    fn stage_ordered_batch(
        &self,
        binding: SyncBinding,
        entries: &[BatchConfirmationEntry],
        fresh_peer: bool,
    ) -> Result<Option<Vec<StagedConfirmation>>, Error> {
        if entries.is_empty() {
            return Ok(Some(Vec::new()));
        }
        // Re-anchoring can keep mutation IDs and change their envelopes. Bind
        // the directory operation to the complete body of this attempt.
        let batch_content = serde_json::to_vec(
            &entries
                .iter()
                .map(|entry| (&entry.candidate, entry.changed_at_ms))
                .collect::<Vec<_>>(),
        )
        .map_err(storage)?;
        let batch_key = blake3::hash(&batch_content).to_hex();
        let operation =
            super::super::durability::identity("host-confirmation-batch", batch_key.as_str());
        let control = self.library_control();
        let entries = entries.to_vec();
        let batch_size = entries.len();
        let operation_label = "stage_confirmation_batch";
        self.writer
            .run_traced(operation_label, "metadata", batch_size, move |connection| {
                let _transaction = SyncPhaseTimer::new(
                    "sqlite_transaction",
                    operation_label,
                    "metadata",
                    batch_size,
                );
                let tx = connection
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(storage)?;
                let configured = validated_host_binding(&tx, binding)?;
                let first_sequence: i64 = tx
                    .query_row(
                        "SELECT COALESCE(MAX(commit_seq), 0) + 1 FROM sync_commits",
                        [],
                        |row| row.get(0),
                    )
                    .map_err(storage)?;
                // Every row staged inside this transaction has a sequence at or
                // above the floor, so only a genuinely older unpublished commit
                // blocks the batch.
                match ensure_no_pending_predecessor(&tx, Some(first_sequence)) {
                    Err(Error::Unavailable { .. }) if fresh_peer => return Ok(None),
                    other => other?,
                }
                let mut staged = Vec::with_capacity(entries.len());
                for entry in &entries {
                    // Replays can span earlier, noncontiguous publications. Leave them to
                    // the individual receipt path, rolling back any uncommitted prefix.
                    if fresh_peer && tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM sync_inbox WHERE origin_device_id=?1 AND mutation_id=?2)",
                        params![entry.candidate.origin_device_id.as_uuid().to_string(), entry.candidate.mutation_id.as_uuid().to_string()],
                        |row| row.get::<_, bool>(0),
                    ).map_err(storage)? {
                        return Ok(None);
                    }
                    let outcome = stage_candidate_at(
                        &tx,
                        binding,
                        &configured,
                        &entry.candidate,
                        entry.changed_at_ms,
                        Some(operation),
                    )?;
                    let needs_rebase = outcome.checkpoint.is_none()
                        && (fresh_peer || outcome.outcome_json.contains("OutOfOrderPredecessor"));
                    staged.push(outcome);
                    // Re-anchoring rewrites the remaining local chain, so the rest
                    // of this batch must be staged on the next attempt.
                    if needs_rebase {
                        break;
                    }
                }
                let root = super::super::durability::active_root(&tx)?;
                let processed_entries = entries
                    .iter()
                    .take(staged.len())
                    .map(|entry| {
                        (
                            entry.candidate.origin_device_id,
                            entry.candidate.mutation_id,
                        )
                    })
                    .collect::<Vec<_>>();
                super::super::durability::commit_host_confirmation_batch_projection(
                    control,
                    tx,
                    root,
                    operation,
                    super::super::durability::HostConfirmationCapture {
                        first_sequence: u64::try_from(first_sequence).map_err(storage)?,
                        entries: &processed_entries,
                    },
                )?;
                Ok(Some(staged))
            })
    }
}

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
                            None => Some(super::super::durability::identity(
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
            let root = super::super::durability::active_root(&tx)?;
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
                tx.query_row(
                    "SELECT commit_digest FROM sync_commits WHERE commit_seq=?1",
                    params![first_sequence - 1],
                    |row| row.get(0),
                )
                .map_err(storage)?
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
            let operation = super::super::durability::identity(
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
            super::super::durability::commit_publication_batch_projection(
                control, tx, root, operation, items,
            )?;
            Ok(((), sync_work))
        })
    }
}
