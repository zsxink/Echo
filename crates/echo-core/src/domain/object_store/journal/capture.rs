//! Capture the first pre-edit value while the directory writer still owns the
//! exact replay. Later edits move only the immutable receipt reference.
use super::{Body, Fact, LocalKey, Scope};
use crate::domain::library::{
    durability::{ChangeOrigin, LibraryBatch, LibraryReplay, StateKind},
    PortableRecord,
};
use crate::error::Error;
use std::collections::{BTreeMap, BTreeSet};

fn active(replay: &LibraryReplay) -> Result<Option<Scope>, Error> {
    let mut scope = None;
    for state in replay.states().filter(|s| {
        s.kind == StateKind::ObjectStore
            && s.payload
                .pointer("/body/fact")
                .and_then(serde_json::Value::as_str)
                == Some("binding")
    }) {
        let fact = Fact::decode(state)?;
        if let Body::Binding { enabled } = fact.body {
            scope = enabled.then_some(fact.scope);
        }
    }
    Ok(scope)
}

fn unchanged_scan(old: Option<&PortableRecord>, new: &PortableRecord) -> bool {
    match (old, new) {
        (Some(PortableRecord::Song(a)), PortableRecord::Song(b)) => {
            a.song_uuid == b.song_uuid
                && a.media_path.as_str() == b.media_path.as_str()
                && a.content_hash == b.content_hash
                && a.title == b.title
                && a.artist == b.artist
                && a.album == b.album
        }
        _ => old == Some(new),
    }
}

pub fn capture(
    replay: &LibraryReplay,
    batch: &LibraryBatch,
) -> Result<Option<LibraryBatch>, Error> {
    if !matches!(
        batch.origin,
        ChangeOrigin::LocalEdit | ChangeOrigin::Import | ChangeOrigin::Scan
    ) || (batch.records.is_empty()
        && !batch
            .state
            .iter()
            .any(|s| matches!(s.kind, StateKind::DeleteIntent | StateKind::ArtistCover)))
    {
        return Ok(None);
    }
    let Some(scope) = active(replay)? else {
        return Ok(None);
    };
    let wanted: BTreeSet<_> = batch
        .records
        .iter()
        .map(|r| LocalKey::of(r.record()))
        .collect();
    let mut existing = BTreeMap::new();
    for state in replay.states().filter(|s| {
        s.kind == StateKind::ObjectStore
            && s.payload
                .pointer("/body/fact")
                .and_then(serde_json::Value::as_str)
                == Some("candidate")
    }) {
        let fact = Fact::decode(state)?;
        if fact.scope == scope {
            if let Body::Candidate { key, operation } = fact.body {
                if wanted.contains(&key) {
                    existing.insert(key, operation);
                }
            }
        }
    }
    let mut prior = BTreeMap::new();
    for envelope in replay
        .checkpoint
        .iter()
        .flat_map(|c| &c.records)
        .chain(replay.commits.iter().flat_map(|c| &c.batch.records))
    {
        let key = LocalKey::of(envelope.record());
        if wanted.contains(&key) {
            prior.insert(key, envelope.record());
        }
    }
    let mut augmented = None;
    super::deletion::capture(replay, batch, scope, &mut augmented)?;
    for state in batch
        .state
        .iter()
        .filter(|s| s.kind == StateKind::ArtistCover)
    {
        let fact = super::ArtistEdit::capture(scope, batch.operation_id, state)?;
        augmented
            .get_or_insert_with(|| batch.clone())
            .state
            .push(fact);
    }
    for envelope in &batch.records {
        let record = envelope.record();
        let key = LocalKey::of(record);
        let old = prior.get(&key).copied();
        // The local playlist planner also emits its parent snapshot for a
        // member edit. The LAN revision changed but the shared definition did not.
        if matches!((old,record),(Some(PortableRecord::Playlist(a)),PortableRecord::Playlist(b)) if a.display_name==b.display_name && a.created_at==b.created_at && a.cover_asset==b.cover_asset)
            && batch.records.iter().any(|r| {
                LocalKey::of(r.record()).kind == crate::domain::library::RecordKind::PlaylistItem
            })
        {
            continue;
        }
        if batch.origin == ChangeOrigin::Scan && unchanged_scan(old, record) {
            continue;
        }
        let target = augmented.get_or_insert_with(|| batch.clone());
        if existing.get(&key).copied().flatten().is_none() {
            if let Some(base) = old {
                target.state.push(Fact::change(
                    scope,
                    Body::Baseline {
                        key,
                        previous: Some(Box::new(base.clone())),
                    },
                )?);
            }
        }
        target.state.push(Fact::change(
            scope,
            Body::Candidate {
                key,
                operation: Some(batch.operation_id),
            },
        )?);
    }
    Ok(augmented)
}

/// The caller retries the original request. Only facts derived under the lock
/// may be absent from it. Never waive a mismatch in caller-supplied evidence.
pub fn equivalent_request(saved: &LibraryBatch, request: &LibraryBatch) -> bool {
    if saved == request {
        return true;
    }
    if !matches!(
        request.origin,
        ChangeOrigin::LocalEdit | ChangeOrigin::Import | ChangeOrigin::Scan
    ) || !saved.state.starts_with(&request.state)
    {
        return false;
    }
    let mut original = saved.clone();
    let mut expected = request.records.clone();
    for change in original.state.drain(request.state.len()..) {
        let key = match Fact::decode(&change).map(|f| f.body) {
            Ok(Body::ArtistEdit {
                value: Some(edit), ..
            }) if edit.operation == request.operation_id
                && request.state.iter().any(|s| {
                    s.kind == StateKind::ArtistCover
                        && crate::domain::library::durability::ArtistCoverState::from_change(s)
                            .is_ok_and(|a| a == edit.artwork)
                }) =>
            {
                continue
            }
            Ok(Body::Deletion { key, value }) if request.origin == ChangeOrigin::LocalEdit => {
                if key.kind == crate::domain::library::RecordKind::PlaylistItem {
                    let Some(d) = value else {
                        return false;
                    };
                    let Ok(records) = super::deletion::duplicate_tombstones(request, key, &d)
                    else {
                        return false;
                    };
                    expected.extend(records);
                }
                if request.state.iter().any(|s| {
                    use crate::domain::sync::{LocalDeleteIntent, ObjectKey};
                    if s.kind != StateKind::DeleteIntent
                        || key.kind != crate::domain::library::RecordKind::Song
                    {
                        return false;
                    }
                    let Ok(intent) = serde_json::from_value::<LocalDeleteIntent>(s.payload.clone())
                    else {
                        return false;
                    };
                    matches!(intent.object, ObjectKey::Song(song) if song.as_uuid() == key.id)
                }) {
                    continue;
                }
                key
            }
            Ok(Body::Candidate {
                key,
                operation: Some(id),
            }) if id == request.operation_id => key,
            Ok(Body::Baseline {
                key,
                previous: Some(_),
            }) => key,
            _ => return false,
        };
        if !request
            .records
            .iter()
            .any(|r| LocalKey::of(r.record()) == key)
        {
            return false;
        }
    }
    if original.records != expected {
        return false;
    }
    original.records.truncate(request.records.len());
    original == *request
}
