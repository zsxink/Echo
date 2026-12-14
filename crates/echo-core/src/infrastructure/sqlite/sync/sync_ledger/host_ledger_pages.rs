#[allow(clippy::wildcard_imports)]
use super::*;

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
            let library = binding.library_id.as_uuid().to_string();
            let authority = binding.authority_id.as_uuid().to_string();
            let epoch = i64::try_from(binding.epoch.as_u64()).map_err(storage)?;
            let after_i64 = i64::try_from(after.as_u64()).map_err(storage)?;
            let baseline = snapshot_baseline(&tx, &library, &authority, epoch)?;
            if after_i64 == 0 {
                // Genesis is the only anchor every chain starts from. Once a
                // baseline exists the whole prefix, including genesis, was
                // reclaimed; a peer still parked there must re-bootstrap.
                if expected_digest != [0u8; 32] {
                    return Err(Error::conflict("commit anchor digest mismatch"));
                }
                if baseline.is_some_and(|(sequence, _)| sequence > 0) {
                    return Err(Error::snapshot_required(
                        "the requested commit anchor belongs to a reclaimed published prefix",
                    ));
                }
            }
            let anchor: Option<Vec<u8>> = if after_i64 == 0 { None } else {
                tx.query_row("SELECT commit_digest FROM sync_commits WHERE commit_seq=?1 AND publication_state='published' AND library_id=?2 AND authority_id=?3 AND epoch=?4", params![after_i64, library, authority, epoch], |row| row.get(0)).optional().map_err(storage)?
            };
            let actual_anchor = match anchor {
                Some(bytes) => bytes.as_slice().try_into().map_err(|_| Error::InvariantViolation { why: "invalid published anchor digest".to_owned() })?,
                None if after_i64 == 0 => [0u8; 32],
                // The folded baseline is a valid pull anchor: peers at H
                // continue from the first retained suffix row.
                None => match baseline {
                    Some((baseline, digest)) if baseline == after_i64 => digest,
                    Some((baseline, _)) if after_i64 < baseline => {
                        // A lower anchor is only legal when trusted retained
                        // evidence proves this exact binding and sequence had
                        // one published digest and the peer presents it. An
                        // arbitrary low sequence, bad digest or retained fork
                        // keeps its ordinary failure.
                        return match retained_commit_digest(&tx, binding, after_i64, None)? {
                            Some(retained) if retained == expected_digest => {
                                Err(Error::snapshot_required(
                                    "the requested commit anchor belongs to a reclaimed published prefix",
                                ))
                            }
                            Some(_) => Err(Error::conflict("commit anchor digest mismatch")),
                            None => {
                                Err(Error::conflict("requested commit anchor is unavailable"))
                            }
                        };
                    }
                    _ => return Err(Error::conflict("requested commit anchor is unavailable")),
                },
            };
            if actual_anchor != expected_digest {
                return Err(Error::conflict("commit anchor digest mismatch"));
            }
            let mut statement = tx.prepare("SELECT commit_seq, previous_digest, commit_digest, canonical_json FROM sync_commits WHERE commit_seq>?1 AND publication_state='published' AND library_id=?2 AND authority_id=?3 AND epoch=?4 ORDER BY commit_seq LIMIT ?5").map_err(storage)?;
            let rows = statement.query_map(params![after_i64, library, authority, epoch, i64::try_from(limit).map_err(storage)?], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, Vec<u8>>(2)?, row.get::<_, String>(3)?))).map_err(storage)?;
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
