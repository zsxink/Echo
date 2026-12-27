//! A local undo window and the exact shared relationships visible when it
//! opened. The scope is per target, never a copy of the library or media.
use super::{invalid, Body, Fact, LocalKey, Scope};
use crate::domain::library::durability::{ChangeOrigin, LibraryBatch, LibraryReplay, StateKind};
use crate::domain::library::{PortableRecord, PortableRecordEnvelope, RecordKind};
use crate::domain::object_store::{identity::Status, Kind, ObjectKey, Record};
use crate::domain::sync::{DeleteIntentState, LocalDeleteIntent, ObjectKey as SyncKey};
use crate::error::Error;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Debug, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deletion {
    pub intent: Uuid,
    pub shared: Uuid,
    pub state: DeleteIntentState,
    pub observed: Vec<Record>,
    /// Inbound changes are durable even when the local object is in trash.
    pub held: Vec<Record>,
}

// Filesystem identity folds case and Unicode. A displayed deletion decision
// also covers the spelling of the logical path.
pub fn same_records(a: &[Record], b: &[Record]) -> bool {
    a == b
        && a.iter().zip(b).all(|(x, y)| match (x, y) {
            (Record::Song { path: x, .. }, Record::Song { path: y, .. }) => {
                x.normalized() == y.normalized()
            }
            _ => true,
        })
}

impl PartialEq for Deletion {
    fn eq(&self, other: &Self) -> bool {
        self.intent == other.intent
            && self.shared == other.shared
            && self.state == other.state
            && same_records(&self.observed, &other.observed)
            && same_records(&self.held, &other.held)
    }
}

impl Deletion {
    pub(crate) fn valid(&self, key: LocalKey) -> bool {
        matches!(
            key.kind,
            RecordKind::Song | RecordKind::Playlist | RecordKind::PlaylistItem
        ) && !key.id.is_nil()
            && !self.intent.is_nil()
            && !self.shared.is_nil()
            && self
                .observed
                .iter()
                .chain(&self.held)
                .all(|r| r.validate().is_ok())
    }

    pub(crate) fn target(&self, key: LocalKey) -> ObjectKey {
        ObjectKey::uuid(
            if key.kind == RecordKind::Song {
                Kind::Song
            } else if key.kind == RecordKind::PlaylistItem {
                Kind::Member
            } else {
                Kind::Playlist
            },
            self.shared,
        )
    }
}

/// Only outgoing resource references and direct dependents are affected. A
/// member's other parent is deliberately outside the cascade.
pub fn related(target: ObjectKey, record: &Record) -> bool {
    match record {
        Record::Tombstone {
            target: kind,
            object_id,
            ..
        } => ObjectKey::uuid(*kind, *object_id) == target,
        Record::Resource { .. } => false,
        _ => ObjectKey::of(record) == target || record.references().any(|key| key == target),
    }
}

pub fn affected(target: ObjectKey, records: &BTreeMap<ObjectKey, Record>) -> Vec<Record> {
    let mut values = BTreeMap::new();
    for (key, record) in records {
        if related(target, record) && !matches!(record, Record::Tombstone { .. }) {
            values.insert(*key, record.clone());
            for asset in record.references().filter(|k| k.kind == Kind::Resource) {
                if let Some(value) = records.get(&asset) {
                    values.insert(asset, value.clone());
                }
            }
        }
    }
    values.into_values().collect()
}

fn observed(
    replay: &LibraryReplay,
    scope: Scope,
    key: LocalKey,
    intent: Uuid,
    state: DeleteIntentState,
) -> Result<Option<Deletion>, Error> {
    let mut shared = (key.kind != RecordKind::Song).then_some(key.id);
    let mut confirmed = BTreeMap::new();
    for raw in replay.states().filter(|s| s.kind == StateKind::ObjectStore) {
        if !matches!(
            super::fact_name(&raw.payload).as_deref(),
            Some("confirmed" | "identity")
        ) {
            continue;
        }
        let fact = Fact::decode(raw)?;
        match fact.body {
            Body::Identity { mapping }
                if key.kind == RecordKind::Song
                    && mapping.local == key.id
                    && (fact.scope.local, fact.scope.shared, fact.scope.generation)
                        == (scope.local, scope.shared, scope.generation) =>
            {
                shared = (mapping.status == Status::Confirmed).then_some(mapping.shared);
            }
            Body::Confirmed { key, value } if fact.scope == scope => {
                super::update(&mut confirmed, key, value.map(|v| *v));
            }
            _ => (),
        }
    }
    let Some(shared) = shared else {
        return Ok(None);
    };
    let mut deletion = Deletion {
        intent,
        shared,
        state,
        observed: vec![],
        held: vec![],
    };
    let target = deletion.target(key);
    if !confirmed.contains_key(&target) {
        return Ok(None);
    }
    deletion.observed = if let Some(Record::Member {
        playlist_id,
        song_id,
        ..
    }) = confirmed.get(&target)
    {
        confirmed
            .values()
            .filter(|r| {
                matches!(r, Record::Member { playlist_id: p, song_id: s, .. }
                if p == playlist_id && s == song_id)
            })
            .cloned()
            .collect()
    } else {
        affected(target, &confirmed)
    };
    Ok(Some(deletion))
}

pub(super) fn capture(
    replay: &LibraryReplay,
    batch: &LibraryBatch,
    scope: Scope,
    augmented: &mut Option<LibraryBatch>,
) -> Result<(), Error> {
    if batch.origin != ChangeOrigin::LocalEdit {
        return Ok(());
    }
    for raw in batch
        .state
        .iter()
        .filter(|s| s.kind == StateKind::DeleteIntent)
    {
        let intent: LocalDeleteIntent = raw.payload.decode().map_err(super::encode)?;
        let SyncKey::Song(song) = intent.object else {
            continue;
        };
        let key = LocalKey {
            kind: RecordKind::Song,
            id: song.as_uuid(),
        };
        if intent.intent_id.as_uuid() != raw.id {
            return Err(invalid());
        }
        let deletion = if intent.state == DeleteIntentState::Open {
            observed(replay, scope, key, raw.id, intent.state)?
        } else {
            let mut prior = None;
            for item in replay.states().filter(|s| s.kind == StateKind::ObjectStore) {
                if super::fact_name(&item.payload).as_deref() != Some("deletion") {
                    continue;
                }
                let fact = Fact::decode(item)?;
                if let Body::Deletion { key: k, value } = fact.body {
                    if fact.scope == scope && k == key {
                        prior = value.map(|v| *v);
                    }
                }
            }
            let Some(mut prior) = prior else { continue };
            if prior.intent != raw.id || prior.state != DeleteIntentState::Open {
                return Err(invalid());
            }
            prior.state = intent.state;
            (intent.state == DeleteIntentState::Finalized || !prior.held.is_empty())
                .then_some(prior)
        };
        augmented
            .get_or_insert_with(|| batch.clone())
            .state
            .push(Fact::change(
                scope,
                Body::Deletion {
                    key,
                    value: deletion.map(Box::new),
                },
            )?);
    }
    let parent_deleted = batch.records.iter().any(|r| {
        matches!(r.record(), PortableRecord::Tombstone(t)
            if matches!(t.deleted_kind, RecordKind::Playlist | RecordKind::Song))
    });
    for envelope in &batch.records {
        let PortableRecord::Tombstone(t) = envelope.record() else {
            continue;
        };
        if t.deleted_kind == RecordKind::Playlist
            || (!parent_deleted && t.deleted_kind == RecordKind::PlaylistItem)
        {
            let key = LocalKey::of(envelope.record());
            if let Some(value) = observed(
                replay,
                scope,
                key,
                batch.operation_id,
                DeleteIntentState::Finalized,
            )? {
                if key.kind == RecordKind::PlaylistItem {
                    let target = augmented.get_or_insert_with(|| batch.clone());
                    target
                        .records
                        .extend(duplicate_tombstones(batch, key, &value)?);
                }
                augmented
                    .get_or_insert_with(|| batch.clone())
                    .state
                    .push(Fact::change(
                        scope,
                        Body::Deletion {
                            key,
                            value: Some(Box::new(value)),
                        },
                    )?);
            }
        }
    }
    Ok(())
}

/// The operation's supplied tombstone covers the visible addition. Its
/// immutable observation, not a later root, determines all generated siblings.
pub(super) fn duplicate_tombstones(
    batch: &LibraryBatch,
    key: LocalKey,
    value: &Deletion,
) -> Result<Vec<PortableRecordEnvelope>, Error> {
    let Some(PortableRecord::Tombstone(t)) = batch
        .records
        .iter()
        .map(PortableRecordEnvelope::record)
        .find(|r| LocalKey::of(r) == key)
    else {
        return Err(invalid());
    };
    let mut result = Vec::new();
    for r in &value.observed {
        let Record::Member { member_id, .. } = r else {
            return Err(invalid());
        };
        let supplied = batch.records.iter().any(|r| {
            matches!(r.record(), PortableRecord::Tombstone(old)
                if old.deleted_kind == RecordKind::PlaylistItem && old.object_uuid == *member_id)
        });
        if !supplied {
            let mut removed = t.clone();
            removed.object_uuid = *member_id;
            result.push(PortableRecordEnvelope::new(
                PortableRecord::Tombstone(removed),
                None,
            )?);
        }
    }
    Ok(result)
}
