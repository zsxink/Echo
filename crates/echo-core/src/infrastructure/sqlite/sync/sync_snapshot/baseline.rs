//! The folded object prefix of one host binding.

use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension};

use super::{storage, CommitCheckpoint, CommitSeq, Error, HostSnapshotRecord, SyncBinding};
use crate::domain::sync::{ObjectKey, PROTOCOL_VERSION};

/// Read one object record folded into the baseline, if the object was already
/// published in the reclaimed prefix.
pub(super) fn record(
    connection: &Connection,
    binding: SyncBinding,
    object: &ObjectKey,
) -> Result<Option<HostSnapshotRecord>, Error> {
    let key = serde_json::to_string(object).map_err(storage)?;
    let raw: Option<String> = connection
        .query_row(
            "SELECT record_json FROM sync_snapshot_baseline_records
             WHERE library_id=?1 AND authority_id=?2 AND epoch=?3 AND object_key=?4",
            params![
                binding.library_id.as_uuid().to_string(),
                binding.authority_id.as_uuid().to_string(),
                i64::try_from(binding.epoch.as_u64()).map_err(storage)?,
                key
            ],
            |row| row.get(0),
        )
        .optional()
        .map_err(storage)?;
    raw.map(|raw| serde_json::from_str(&raw).map_err(storage))
        .transpose()
}

/// Read only the folded checkpoint for a binding, without materializing records.
pub(super) fn anchor(
    connection: &Connection,
    binding: SyncBinding,
) -> Result<Option<CommitCheckpoint>, Error> {
    let row: Option<(u64, [u8; 32])> = connection
        .query_row(
            "SELECT commit_seq, commit_digest FROM sync_snapshot_baselines
             WHERE library_id=?1 AND authority_id=?2 AND epoch=?3",
            params![
                binding.library_id.as_uuid().to_string(),
                binding.authority_id.as_uuid().to_string(),
                i64::try_from(binding.epoch.as_u64()).map_err(storage)?
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(storage)?;
    Ok(row.map(|(sequence, digest)| CommitCheckpoint {
        binding,
        sequence: CommitSeq::from_u64(sequence),
        digest,
    }))
}

/// Atomically replace the baseline for `binding` with a folded prefix.
/// The caller owns the transaction so this can share the prefix deletion.
pub(super) fn persist(
    connection: &Connection,
    binding: SyncBinding,
    checkpoint: CommitCheckpoint,
    records: &[HostSnapshotRecord],
) -> Result<(), Error> {
    if checkpoint.sequence == CommitSeq::GENESIS {
        return Err(Error::conflict(
            "snapshot baseline must advance past genesis",
        ));
    }
    let mut objects = BTreeMap::new();
    for record in records {
        let HostSnapshotRecord::Object { candidate, .. } = record else {
            return Err(Error::conflict(
                "snapshot baseline contains an alias record",
            ));
        };
        let key = serde_json::to_string(&candidate.object).map_err(storage)?;
        if objects.insert(key, record).is_some() {
            return Err(Error::conflict("snapshot baseline repeats an object"));
        }
    }
    if objects.is_empty() {
        return Err(Error::conflict("snapshot baseline has no object records"));
    }
    let record_count = i64::try_from(objects.len()).map_err(storage)?;
    let library = binding.library_id.as_uuid().to_string();
    let authority = binding.authority_id.as_uuid().to_string();
    let epoch = i64::try_from(binding.epoch.as_u64()).map_err(storage)?;
    connection
        .execute(
            "DELETE FROM sync_snapshot_baselines WHERE library_id=?1 AND authority_id=?2 AND epoch=?3",
            params![library, authority, epoch],
        )
        .map_err(storage)?;
    connection
        .execute(
            "INSERT INTO sync_snapshot_baselines
             (library_id,authority_id,epoch,evidence_version,commit_seq,commit_digest,record_count)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                library,
                authority,
                epoch,
                PROTOCOL_VERSION,
                i64::try_from(checkpoint.sequence.as_u64()).map_err(storage)?,
                checkpoint.digest,
                record_count
            ],
        )
        .map_err(storage)?;
    let mut insert = connection
        .prepare(
            "INSERT INTO sync_snapshot_baseline_records
             (library_id,authority_id,epoch,object_key,record_json) VALUES(?1,?2,?3,?4,?5)",
        )
        .map_err(storage)?;
    for (key, record) in &objects {
        insert
            .execute(params![
                library,
                authority,
                epoch,
                key,
                serde_json::to_string(record).map_err(storage)?
            ])
            .map_err(storage)?;
    }
    Ok(())
}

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
