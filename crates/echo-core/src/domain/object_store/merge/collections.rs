//! Monotone play counters and the deterministic view of playlist members.
use super::super::{check, ids, Counter, Kind, ProtocolError, Record, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayCounts {
    Attributed(Vec<Counter>),
    /// May be a copy of an already counted bucket. Never invent an author.
    Unattributed(u64),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CountMerge {
    Confirmed(Vec<Counter>),
    Review {
        local: PlayCounts,
        remote: PlayCounts,
    },
}

/// # Errors
/// Rejects a nil writer or an aggregate that would lose counts to overflow.
pub fn merge_play_counts(local: PlayCounts, remote: PlayCounts) -> Result<CountMerge> {
    match (&local, &remote) {
        (PlayCounts::Attributed(a), PlayCounts::Attributed(b)) => {
            combine(a.iter().chain(b)).map(CountMerge::Confirmed)
        }
        _ => Ok(CountMerge::Review { local, remote }),
    }
}

pub(super) fn combine<'a>(counters: impl Iterator<Item = &'a Counter>) -> Result<Vec<Counter>> {
    let mut writers = BTreeMap::<Uuid, u64>::new();
    for counter in counters {
        ids(&[counter.writer_id])?;
        let previous = writers.entry(counter.writer_id).or_default();
        *previous = (*previous).max(counter.count);
    }
    let mut total = 0_u64;
    writers
        .into_iter()
        .map(|(writer_id, count)| {
            total = total.checked_add(count).ok_or(ProtocolError::Capacity)?;
            Ok(Counter { writer_id, count })
        })
        .collect()
}

#[derive(Debug, Eq, PartialEq, Default)]
pub struct MemberOrder<'a> {
    pub visible: Vec<&'a Record>,
    /// Keep these UUIDs when preparing a removal of the observed song.
    pub duplicates: Vec<&'a Record>,
}

/// Resolve an unordered stream of members and member tombstones for one list.
/// Tombstones always exclude the corresponding UUID, including late replays.
///
/// # Errors
/// Rejects malformed records, unrelated objects and conflicting member UUIDs.
pub fn ordered_members<'a>(
    playlist: Uuid,
    observed: impl IntoIterator<Item = &'a Record>,
) -> Result<MemberOrder<'a>> {
    ids(&[playlist])?;
    let mut members = BTreeMap::new();
    let mut removed = BTreeSet::new();
    for record in observed {
        record.validate()?;
        match record {
            Record::Member {
                playlist_id,
                member_id,
                append_key,
                writer_id,
                song_id,
                ..
            } => {
                check(*playlist_id == playlist, ProtocolError::Identity)?;
                let entry = ((*append_key, *writer_id, *member_id), *song_id, record);
                check(
                    members
                        .insert(*member_id, entry)
                        .is_none_or(|old| old == entry),
                    ProtocolError::Identity,
                )?;
            }
            Record::Tombstone {
                target: Kind::Member,
                object_id,
                ..
            } => {
                removed.insert(*object_id);
            }
            _ => return Err(ProtocolError::Record),
        }
    }
    members.retain(|id, _| !removed.contains(id));
    let mut entries = members.into_values().collect::<Vec<_>>();
    entries.sort_unstable_by_key(|(key, _, _)| *key);
    let mut seen = BTreeSet::new();
    let mut order = MemberOrder::default();
    for (_, song, record) in entries {
        if seen.insert(song) {
            order.visible.push(record);
        } else {
            order.duplicates.push(record);
        }
    }
    Ok(order)
}
