//! The folded object prefix of one host binding.

use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension};

use super::{storage, CommitCheckpoint, CommitSeq, Error, HostSnapshotRecord, SyncBinding};
use crate::domain::sync::PROTOCOL_VERSION;

pub(super) fn load(
    connection: &Connection,
    binding: SyncBinding,
) -> Result<(CommitCheckpoint, BTreeMap<String, HostSnapshotRecord>), Error> {
    let mut checkpoint = CommitCheckpoint {
        binding,
        sequence: CommitSeq::GENESIS,
        digest: [0; 32],
    };
    let library = binding.library_id.as_uuid().to_string();
    let authority = binding.authority_id.as_uuid().to_string();
    let epoch = i64::try_from(binding.epoch.as_u64()).map_err(storage)?;
    let anchor = connection
        .query_row(
            "SELECT evidence_version, commit_seq, commit_digest, record_count FROM sync_snapshot_baselines
             WHERE library_id=?1 AND authority_id=?2 AND epoch=?3",
            params![library, authority, epoch],
            |row| {
                Ok((
                    row.get::<_, u16>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, [u8; 32]>(2)?,
                    row.get::<_, u64>(3)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    let mut records = BTreeMap::new();
    let Some((version, sequence, digest, record_count)) = anchor else {
        return Ok((checkpoint, records));
    };
    if version != PROTOCOL_VERSION {
        return Err(Error::conflict(
            "snapshot baseline has an unsupported evidence version",
        ));
    }
    checkpoint.sequence = CommitSeq::from_u64(sequence);
    checkpoint.digest = digest;
    let mut statement = connection
        .prepare(
            "SELECT object_key, record_json FROM sync_snapshot_baseline_records
             WHERE library_id=?1 AND authority_id=?2 AND epoch=?3",
        )
        .map_err(storage)?;
    let rows = statement
        .query_map(params![library, authority, epoch], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(storage)?;
    for row in rows {
        let (key, json) = row.map_err(storage)?;
        let record = serde_json::from_str::<HostSnapshotRecord>(&json).map_err(storage)?;
        let HostSnapshotRecord::Object {
            candidate,
            version,
            resources,
        } = &record
        else {
            return Err(Error::conflict(
                "snapshot baseline contains an alias record",
            ));
        };
        if version.commit_seq() == CommitSeq::GENESIS
            || version.commit_seq() > checkpoint.sequence
            || resources != &candidate.resource_refs
            || key != serde_json::to_string(&candidate.object).map_err(storage)?
        {
            return Err(Error::conflict("snapshot baseline object is inconsistent"));
        }
        records.insert(key, record);
    }
    if records.len() as u64 != record_count {
        return Err(Error::conflict("snapshot baseline records are incomplete"));
    }
    Ok((checkpoint, records))
}
