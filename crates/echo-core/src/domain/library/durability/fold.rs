//! Zero-IO replay fold shared by coverage images, projections and planners.
//!
//! Every source is applied in commit order: upserts first, then that batch's
//! exact-path removals. Records keep tombstone precedence over later live
//! records; removals only clear a slot when the stored envelope's path matches
//! the declared target, so a tombstone and a suppressed live record sharing an
//! object key never remove each other.

use super::removal::portable_envelope_materialized_relative;
use super::{
    state_materialized_relative, DurableStateChange, LibraryBatch, LibraryReplay,
    PortableRecordEnvelope, RecordRemoval, StateRemoval,
};
use crate::error::Error;
use std::collections::BTreeMap;

/// Whether an incoming envelope may replace the slot's existing envelope.
///
/// An established tombstone suppresses any later non-tombstone record; all
/// other combinations take the incoming record.
#[must_use]
pub fn prefer_incoming_record(
    existing: Option<&PortableRecordEnvelope>,
    incoming: &PortableRecordEnvelope,
) -> bool {
    !existing.is_some_and(|envelope| envelope.record().is_tombstone())
        || incoming.record().is_tombstone()
}

/// Fold the effective record view of a replay plus an optional extra batch.
///
/// # Errors
/// Rejects invalid identities, keys and removal declarations.
pub fn fold_replay_records<'a>(
    replay: &'a LibraryReplay,
    extra: Option<&'a LibraryBatch>,
) -> Result<BTreeMap<String, &'a PortableRecordEnvelope>, Error> {
    let mut result = BTreeMap::new();
    if let Some(image) = &replay.checkpoint {
        upsert_records(&mut result, &image.records)?;
    }
    for commit in &replay.commits {
        upsert_records(&mut result, &commit.batch.records)?;
        apply_record_removals(&mut result, &commit.batch.record_removals)?;
    }
    if let Some(batch) = extra {
        upsert_records(&mut result, &batch.records)?;
        apply_record_removals(&mut result, &batch.record_removals)?;
    }
    Ok(result)
}

/// Fold the effective state view of a replay plus an optional extra batch.
///
/// # Errors
/// Rejects invalid state keys or removal declarations.
pub fn fold_replay_states<'a>(
    replay: &'a LibraryReplay,
    extra: Option<&'a LibraryBatch>,
) -> Result<BTreeMap<String, &'a DurableStateChange>, Error> {
    let mut result = BTreeMap::new();
    if let Some(image) = &replay.checkpoint {
        upsert_states(&mut result, &image.state)?;
    }
    for commit in &replay.commits {
        upsert_states(&mut result, &commit.batch.state)?;
        apply_state_removals(&mut result, &commit.batch.state_removals)?;
    }
    if let Some(batch) = extra {
        upsert_states(&mut result, &batch.state)?;
        apply_state_removals(&mut result, &batch.state_removals)?;
    }
    Ok(result)
}

fn record_key(envelope: &PortableRecordEnvelope) -> Result<String, Error> {
    serde_json::to_string(&envelope.record().object_key()?).map_err(|error| {
        Error::unavailable_with_source("coverage key", "cannot encode typed object", error)
    })
}

fn upsert_records<'a>(
    result: &mut BTreeMap<String, &'a PortableRecordEnvelope>,
    records: &'a [PortableRecordEnvelope],
) -> Result<(), Error> {
    for record in records {
        let key = record_key(record)?;
        if prefer_incoming_record(result.get(&key).copied(), record) {
            result.insert(key, record);
        }
    }
    Ok(())
}

fn apply_record_removals(
    result: &mut BTreeMap<String, &PortableRecordEnvelope>,
    removals: &[RecordRemoval],
) -> Result<(), Error> {
    for removal in removals {
        let key = serde_json::to_string(&removal.object_key()?).map_err(|error| {
            Error::unavailable_with_source("coverage key", "cannot encode typed object", error)
        })?;
        let path = removal.relative_path()?;
        if result
            .get(&key)
            .map_or(Ok::<bool, Error>(false), |existing| {
                Ok(portable_envelope_materialized_relative(existing)? == path)
            })?
        {
            result.remove(&key);
        }
    }
    Ok(())
}

fn upsert_states<'a>(
    result: &mut BTreeMap<String, &'a DurableStateChange>,
    states: &'a [DurableStateChange],
) -> Result<(), Error> {
    for state in states {
        result.insert(state.storage_key()?, state);
    }
    Ok(())
}

fn apply_state_removals(
    result: &mut BTreeMap<String, &DurableStateChange>,
    removals: &[StateRemoval],
) -> Result<(), Error> {
    for removal in removals {
        let key = removal.storage_key()?;
        let path = removal.relative_path()?;
        if result
            .get(&key)
            .is_some_and(|state| state_materialized_relative(state.kind, state.id) == path)
        {
            result.remove(&key);
        }
    }
    Ok(())
}
