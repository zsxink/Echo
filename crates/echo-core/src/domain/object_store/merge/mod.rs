//! Three-way reconciliation after translating both sides to shared identities.
//! Missing observations carry no delete authority. Only an explicit, finalized
//! tombstone is compared as a removal. Dependency checks precede publication.
mod collections;
pub use collections::{merge_play_counts, ordered_members, CountMerge, MemberOrder, PlayCounts};

use super::{check, ObjectKey, ProtocolError, Record, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Favorite,
    Audio,
    Path,
    Title,
    Artist,
    Album,
    Lyrics,
    Cover,
    Name,
    AddedAt,
    Member,
    Deletion,
    Resource,
}

/// Local evidence only. Do not put this envelope in the shared catalog.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conflict {
    pub fields: Vec<Field>,
    pub base: Option<Record>,
    pub local: Option<Record>,
    pub remote: Option<Record>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Merged {
    /// Preview includes independent edits. Fields requiring a decision retain
    /// the remote value. A conflicted object must not be published as resolved.
    pub value: Option<Record>,
    pub conflict: Option<Box<Conflict>>,
}

/// Compare a single shared identity. A missing favorite means no action,
/// whereas an explicit Favorite with `liked = false` is a user decision.
/// Use this only for writer-attributed statistics. Unproven historical totals
/// must pass through [`merge_play_counts`] first.
///
/// # Errors
/// Rejects mixed identities, invalid input or a result outside protocol limits.
pub fn merge_record(
    base: Option<&Record>,
    local: Option<&Record>,
    remote: Option<&Record>,
) -> Result<Merged> {
    let mut key = None;
    for record in [base, local, remote].into_iter().flatten() {
        record.validate()?;
        let identity = target(record);
        check(key.is_none_or(|k| k == identity), ProtocolError::Identity)?;
        key = Some(identity);
    }
    let mut fields = Vec::new();
    let value = match (local.or(base), remote.or(base)) {
        (None, None) => None,
        (Some(one), None) | (None, Some(one)) => Some(one.clone()),
        (Some(a), Some(b)) => Some(reconcile(base, a, b, &mut fields)?),
    };
    if let Some(record) = &value {
        record.validate()?;
    }
    let conflict = (!fields.is_empty()).then(|| {
        Box::new(Conflict {
            fields,
            base: base.cloned(),
            local: local.cloned(),
            remote: remote.cloned(),
        })
    });
    Ok(Merged { value, conflict })
}

fn target(record: &Record) -> ObjectKey {
    if let Record::Tombstone {
        target, object_id, ..
    } = record
    {
        ObjectKey::uuid(*target, *object_id)
    } else {
        ObjectKey::of(record)
    }
}

const fn deleted(record: &Record) -> bool {
    matches!(record, Record::Tombstone { .. })
}

fn reconcile(
    base: Option<&Record>,
    local: &Record,
    remote: &Record,
    fields: &mut Vec<Field>,
) -> Result<Record> {
    // A terminated identity cannot be brought back by replay, even if both
    // live input values happen to match.
    if let Some(proof) = base.filter(|v| deleted(v)) {
        if !deleted(local) || !deleted(remote) {
            fields.push(Field::Deletion);
        }
        return Ok(proof.clone());
    }
    if deleted(remote) || deleted(local) {
        if deleted(remote) && deleted(local) {
            return Ok(remote.clone());
        }
        let live = if deleted(remote) { local } else { remote };
        if base != Some(live) {
            fields.push(Field::Deletion);
            return Ok(remote.clone());
        }
        return Ok(if deleted(remote) { remote } else { local }.clone());
    }
    if let Record::Statistics { song_id, .. } = local {
        let counters = collections::combine(
            [base, Some(local), Some(remote)]
                .into_iter()
                .flatten()
                .filter_map(|r| match r {
                    Record::Statistics { counters, .. } => Some(counters.as_slice()),
                    _ => None,
                })
                .flatten(),
        )?;
        return Ok(Record::Statistics {
            song_id: *song_id,
            counters,
        });
    }
    let mut result = remote.clone();
    // Keep projections typed. For an optional field, absence has no authority
    // at join time, but a change to None against an existing base is a clear.
    macro_rules! merge {
        ($variant:ident, $name:ident, $field:ident $(, $empty:expr)?) => {{
            let (
                Record::$variant { $name: a, .. },
                Record::$variant { $name: b, .. },
                Record::$variant { $name: destination, .. },
            ) = (local, remote, &mut result) else { return Err(ProtocolError::Identity) };
            let old = match base {
                Some(Record::$variant { $name, .. }) => Some($name),
                Some(_) => return Err(ProtocolError::Identity),
                None => None$(.or(Some(&$empty)))?,
            };
            if a != b && old != Some(a) {
                if old == Some(b) { destination.clone_from(a); }
                else { fields.push(Field::$field); }
            }
        }};
    }
    match local {
        Record::Song { .. } => {
            merge!(Song, audio, Audio);
            // Independent libraries may have imported the same bytes at
            // different times and paths. A confirmed match keeps the shared
            // facts, leaving the local locator and original time local.
            if base.is_some() {
                merge!(Song, path, Path);
                merge!(Song, added_at, AddedAt);
            }
            merge!(Song, title, Title, None);
            merge!(Song, artist, Artist, None);
            merge!(Song, album, Album, None);
            merge!(Song, lyrics, Lyrics, None);
            merge!(Song, cover, Cover, None);
        }
        Record::Overlay { .. } => {
            merge!(Overlay, title, Title, None);
            merge!(Overlay, artist, Artist, None);
            merge!(Overlay, album, Album, None);
            merge!(Overlay, lyrics, Lyrics, None);
            merge!(Overlay, cover, Cover, None);
        }
        Record::Playlist { .. } => {
            merge!(Playlist, name, Name);
            merge!(Playlist, cover, Cover, None);
            merge!(Playlist, created_at, AddedAt, None);
        }
        Record::Favorite { .. } => merge!(Favorite, liked, Favorite),
        Record::ArtistCover { .. } => merge!(ArtistCover, cover, Cover),
        // Member identity, append key, writer, song and original time are
        // immutable. A reused member ID is never a request to move it.
        Record::Member { .. } => {
            if local != remote || base.is_some_and(|v| v != local) {
                fields.push(Field::Member);
            }
        }
        // Resource references are derived from the final graph, not unioned
        // from two independent snapshots.
        Record::Resource { .. } => merge!(Resource, resource, Resource),
        Record::Tombstone { .. } | Record::Statistics { .. } => return Err(ProtocolError::Record),
    }
    Ok(result)
}
