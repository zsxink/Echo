//! Reconcile pre-enrollment device counters on the authoritative host.
//! Never infer device attribution from the aggregate song play count.

use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use super::super::{read_device_play_counts, statements, support::storage};
use super::{enqueue, queue, sync_projection};
use crate::domain::sync::{MutationCandidate, ObjectKey};
use crate::error::Error;

/// The candidate must be the exact, still-pending local snapshot. Neither
/// a claimed device ID nor a matching song in the library is sufficient.
pub(super) fn local_evidence(
    tx: &Connection,
    root: Option<&str>,
    candidate: &MutationCandidate,
) -> Result<Option<BTreeMap<Uuid, u64>>, Error> {
    let ObjectKey::PlayStats(song) = candidate.object else {
        return Ok(None);
    };
    // Baseline snapshots have an initial revision. Normal playback events
    // only advance the recording device and need no historical authority.
    if candidate.payload["revision"].as_u64() != Some(0) {
        return Ok(None);
    }
    let origin = candidate.origin_device_id.as_uuid().to_string();
    let frozen = tx
        .prepare_cached(
            "SELECT m.mutation_id,m.origin_seq,m.previous_mutation_id,m.object_type,
                m.object_uuid,m.base_object_version,m.payload_json,m.resource_refs_json
         FROM sync_mutations m
         JOIN songs s ON s.uuid=m.object_uuid AND s.library_root_uuid=m.local_root_uuid
         WHERE m.mutation_id=?1 AND m.origin_device_id=?2 AND m.local_root_uuid=?3
           AND m.origin_device_id=(SELECT value FROM device_state WHERE key='device_id')
           AND m.status='pending' AND m.object_type='play-stats' AND m.operation='upsert'",
        )
        .map_err(storage)?
        .query_row(
            params![candidate.mutation_id.as_uuid().to_string(), origin, root],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    let Some(row) = frozen else {
        return Ok(None);
    };
    if queue::decode_pending_mutation(row, &origin)? != *candidate {
        return Ok(None);
    }
    read_device_play_counts(tx, song).map(Some)
}

/// A terminal rejection already consumed its origin sequence. Keep that
/// receipt intact and append a new snapshot only for missing foreign buckets.
/// A later local playback event may cover the host alone, so compare each
/// bucket separately against both the ledger and outstanding snapshots.
/// A crash may leave a terminal inbox receipt before the local queue records
/// the rejection. Such a pending row will replay its refusal, not its counts.
pub(super) fn enqueue_missing(tx: &Connection, root: &str) -> Result<usize, Error> {
    let mut statement = tx.prepare(
        "WITH rejected AS (
            SELECT DISTINCT COALESCE(a.canonical_song_uuid,m.object_uuid) AS song,
                            m.origin_device_id AS origin
            FROM sync_mutations m
            LEFT JOIN sync_song_aliases a ON a.alias_song_uuid=m.object_uuid
            LEFT JOIN sync_inbox i ON i.origin_device_id=m.origin_device_id AND i.mutation_id=m.mutation_id
            WHERE m.local_root_uuid=?1 AND m.origin_device_id=(SELECT value FROM device_state WHERE key='device_id')
              AND m.status IN ('rejected','pending') AND m.object_type='play-stats' AND m.operation='upsert'
              AND json_extract(CASE WHEN m.status='rejected' THEN m.outcome_json
                                   ELSE json_extract(i.outcome_json,'$.outcome_json') END,
                               '$.reason')='UnauthorizedPlayStatsBucket'
        )
        SELECT DISTINCT r.song
        FROM rejected r
        JOIN songs s ON s.uuid=r.song AND s.library_root_uuid=?1
        JOIN sync_device_play_counts b ON b.song_uuid=r.song
        LEFT JOIN sync_object_versions v ON v.object_type='play-stats' AND v.object_uuid=r.song
        WHERE b.device_id<>r.origin AND b.play_count>0
          AND COALESCE(v.is_tombstone,0)=0
          AND COALESCE(json_extract(v.payload_json,'$.by_device.'||b.device_id),0)<b.play_count
          AND NOT EXISTS(
              SELECT 1 FROM sync_mutations p INDEXED BY sync_mutations_object
              LEFT JOIN sync_inbox i ON i.origin_device_id=p.origin_device_id AND i.mutation_id=p.mutation_id
              WHERE p.object_type='play-stats' AND p.object_uuid=r.song
                AND p.local_root_uuid=?1 AND p.origin_device_id=r.origin
                AND p.status='pending' AND i.mutation_id IS NULL
                AND json_extract(p.payload_json,'$.by_device.'||b.device_id)>=b.play_count)
          AND NOT EXISTS(SELECT 1 FROM tombstones t WHERE t.object_type='song' AND t.object_uuid=r.song)
          AND NOT EXISTS(SELECT 1 FROM sync_object_versions d
                         WHERE d.object_type='song' AND d.object_uuid=r.song AND d.is_tombstone=1)
        ORDER BY r.song",
    ).map_err(storage)?;
    let songs = statement
        .query_map([root], |row| row.get::<_, String>(0))
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    drop(statement);
    for song in &songs {
        let payload = sync_projection::confirmed_play_stats_payload(tx, song)?;
        statements::enqueue_object_snapshot(
            tx,
            enqueue::KIND_PLAY_STATS,
            song,
            &payload,
            enqueue::OP_UPSERT,
        )?;
    }
    Ok(songs.len())
}
