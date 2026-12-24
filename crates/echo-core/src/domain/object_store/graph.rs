//! Validate references against a transaction's final view, including unchanged
//! objects pointing into it. The reverse map is local and fully rebuildable.
use super::{check, Cover, Digest, Head, Kind, ProtocolError, Record, ResourceKind, Result};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct ObjectKey {
    pub kind: Kind,
    pub digest: Digest,
}

impl ObjectKey {
    #[must_use]
    pub fn of(record: &Record) -> Self {
        Self {
            kind: record.kind(),
            digest: record.key(),
        }
    }

    #[must_use]
    pub fn uuid(kind: Kind, id: Uuid) -> Self {
        Self {
            kind,
            digest: Digest::of(id.as_bytes()),
        }
    }

    #[must_use]
    pub const fn resource(digest: Digest) -> Self {
        Self {
            kind: Kind::Resource,
            digest,
        }
    }
}

pub type Changes = BTreeMap<ObjectKey, Option<Record>>;

#[derive(Default)]
pub struct Graph {
    pub(crate) records: BTreeMap<ObjectKey, Record>,
    incoming: BTreeMap<ObjectKey, BTreeSet<ObjectKey>>,
}

impl Graph {
    /// Prune only edits which would leave a dangling reference. Starting
    /// from the complete set preserves cycles such as song ↔ audio index.
    /// Each removal can invalidate another edit or expose an unchanged
    /// parent, so repeat until the remaining graph is closed.
    pub(crate) fn retain_ready(&self, edits: &mut BTreeMap<ObjectKey, Record>) {
        loop {
            let mut blocked = BTreeSet::new();
            for (&key, record) in edits.iter() {
                for (target, link) in links(record) {
                    if !link.accepts(edits.get(&target).or_else(|| self.records.get(&target))) {
                        blocked.insert(key);
                    }
                }
                for parent in self.incoming.get(&key).into_iter().flatten() {
                    if !edits.contains_key(parent)
                        && self.records.get(parent).is_some_and(|old| {
                            links(old)
                                .into_iter()
                                .any(|(target, link)| target == key && !link.accepts(Some(record)))
                        })
                    {
                        blocked.insert(key);
                    }
                }
            }
            if blocked.is_empty() {
                break;
            }
            for key in blocked {
                edits.remove(&key);
            }
        }
    }

    pub(crate) fn validate(&self, head: &Head, changes: &Changes) -> Result<()> {
        let get = |key: ObjectKey| {
            changes
                .get(&key)
                .map_or_else(|| self.records.get(&key), Option::as_ref)
        };
        let mut check_again = BTreeSet::new();
        for (&key, value) in changes {
            if let Some(old) = self.records.get(&key) {
                check(
                    !matches!(old, Record::Tombstone { .. }) || value.as_ref() == Some(old),
                    ProtocolError::Transition,
                )?;
                if value.is_none() {
                    // An explicit clear must survive as evidence. Absence means
                    // this artist has never had a shared preference.
                    check(key.kind != Kind::ArtistCover, ProtocolError::Transition)?;
                    if let Some(id) = durable_identity(old) {
                        let proof = Record::Tombstone {
                            target: key.kind,
                            object_id: id,
                            writer_id: Uuid::nil(),
                            deleted_version: 0,
                        };
                        check(
                            get(ObjectKey::of(&proof)).is_some(),
                            ProtocolError::Reference,
                        )?;
                    }
                }
            }
            check_again.insert(key);
            if let Some(parents) = self.incoming.get(&key) {
                check_again.extend(parents);
            }
        }
        for key in check_again {
            if let Some(record) = get(key) {
                if let Record::ArtistCover { library_id, .. } = record {
                    check(*library_id == head.library_id, ProtocolError::Identity)?;
                }
                if let Record::Tombstone {
                    deleted_version, ..
                } = record
                {
                    check(*deleted_version <= head.version, ProtocolError::Transition)?;
                }
                for (target, requirement) in links(record) {
                    check(requirement.accepts(get(target)), ProtocolError::Reference)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn apply(&mut self, changes: Changes) {
        for (key, value) in changes {
            if let Some(old) = self.records.remove(&key) {
                for (target, _) in links(&old) {
                    if let Some(parents) = self.incoming.get_mut(&target) {
                        parents.remove(&key);
                        if parents.is_empty() {
                            self.incoming.remove(&target);
                        }
                    }
                }
            }
            if let Some(record) = value {
                for (target, _) in links(&record) {
                    self.incoming.entry(target).or_default().insert(key);
                }
                self.records.insert(key, record);
            }
        }
    }
}

const fn durable_identity(record: &Record) -> Option<Uuid> {
    match record {
        Record::Song { song_id, .. } => Some(*song_id),
        Record::Playlist { playlist_id, .. } => Some(*playlist_id),
        Record::Member { member_id, .. } => Some(*member_id),
        _ => None,
    }
}

enum Link {
    Exists,
    Absent,
    Asset(ResourceKind),
    AudioFor(Uuid),
    UsesAudio(Digest),
}

impl Link {
    fn accepts(&self, target: Option<&Record>) -> bool {
        match self {
            Self::Exists => target.is_some(),
            Self::Absent => target.is_none(),
            Self::Asset(kind) => {
                matches!(target,Some(Record::Resource{resource}) if resource.kind==*kind)
            }
            Self::AudioFor(song) => matches!(target,Some(Record::Resource{resource})
                if resource.kind==ResourceKind::Audio && resource.songs.binary_search(song).is_ok()),
            Self::UsesAudio(hash) => matches!(target,Some(Record::Song{audio,..}) if audio==hash),
        }
    }
}

fn links(record: &Record) -> Vec<(ObjectKey, Link)> {
    let mut out = Vec::new();
    let mut artwork = None;
    let mut text = None;
    match record {
        Record::Member {
            playlist_id,
            song_id,
            ..
        } => {
            out.push((ObjectKey::uuid(Kind::Playlist, *playlist_id), Link::Exists));
            out.push((ObjectKey::uuid(Kind::Song, *song_id), Link::Exists));
        }
        Record::Favorite { song_id, .. } | Record::Statistics { song_id, .. } => {
            out.push((ObjectKey::uuid(Kind::Song, *song_id), Link::Exists));
        }
        Record::Overlay {
            song_id,
            cover,
            lyrics,
            ..
        } => {
            out.push((ObjectKey::uuid(Kind::Song, *song_id), Link::Exists));
            artwork = *cover;
            text = *lyrics;
        }
        Record::Song {
            song_id,
            audio,
            lyrics,
            cover,
            ..
        } => {
            out.push((ObjectKey::resource(*audio), Link::AudioFor(*song_id)));
            artwork = *cover;
            text = *lyrics;
        }
        Record::Playlist { cover, .. } => artwork = *cover,
        Record::ArtistCover { cover, .. } => {
            if let Cover::Set { image } = cover {
                artwork = Some(*image);
            }
        }
        Record::Resource { resource } => {
            for song in &resource.songs {
                out.push((
                    ObjectKey::uuid(Kind::Song, *song),
                    Link::UsesAudio(resource.digest),
                ));
            }
        }
        Record::Tombstone {
            target, object_id, ..
        } => {
            out.push((ObjectKey::uuid(*target, *object_id), Link::Absent));
        }
    }
    if let Some(hash) = artwork {
        out.push((ObjectKey::resource(hash), Link::Asset(ResourceKind::Image)));
    }
    if let Some(hash) = text {
        out.push((ObjectKey::resource(hash), Link::Asset(ResourceKind::Lyrics)));
    }
    out
}

impl Record {
    pub(crate) fn references(&self) -> impl Iterator<Item = ObjectKey> {
        links(self).into_iter().map(|(key, _)| key)
    }
}

impl Graph {
    pub(crate) fn referenced_outside(&self, key: ObjectKey, removed: &BTreeSet<ObjectKey>) -> bool {
        self.incoming
            .get(&key)
            .is_some_and(|parents| parents.iter().any(|p| !removed.contains(p)))
    }
}
