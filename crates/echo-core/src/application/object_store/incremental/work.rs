//! A slot is the alignment boundary for split/merged sibling ranges. A key
//! moving to a sibling must not become a synthetic deletion during replay.
use super::{LocalError, Result};
use crate::application::object_store::{contains, Catalog, Delta, ObjectKey};
use crate::domain::library::durability::{LibraryBatch, StateKind};
use crate::domain::library::{PortableRecord, RecordKind};
use crate::domain::object_store::identity::IdentityMap;
use crate::domain::object_store::journal::LocalKey;
use crate::domain::object_store::journal::{Applied, Body, Fact, Recovery};
use crate::domain::object_store::{Digest, Kind, PageRange, Record};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Default)]
pub(super) struct Work {
    pub keys: Vec<ObjectKey>,
    pub prior: BTreeMap<ObjectKey, Record>,
    pub insert: Vec<PageRange>,
    pub remove: Vec<Digest>,
}

type Groups = BTreeMap<(Kind, u8), Work>;

pub(super) fn align(catalog: &Catalog, delta: &Delta) -> VecDeque<(Kind, Work)> {
    let mut slots = Groups::new();
    for (&kind, new) in &delta.indexes {
        let old = catalog.index(kind);
        for range in old.into_iter().flat_map(|i| &i.ranges) {
            if !new.as_ref().is_some_and(|i| contains(i, range)) {
                slots
                    .entry((kind, range.first.slot()))
                    .or_default()
                    .remove
                    .push(range.first);
            }
        }
        for range in new.iter().flat_map(|i| &i.ranges) {
            if !old.is_some_and(|i| contains(i, range)) {
                slots
                    .entry((kind, range.first.slot()))
                    .or_default()
                    .insert
                    .push(range.clone());
            }
        }
    }
    for key in delta.changes.keys() {
        let work = slots.entry((key.kind, key.digest.slot())).or_default();
        work.keys.push(*key);
        if let Some(record) = catalog.get(*key) {
            work.prior.insert(*key, record.clone());
        }
    }
    let mut groups: Vec<_> = slots
        .into_iter()
        .map(|((kind, _), work)| (kind, work))
        .collect();
    groups.sort_by_key(|(kind, _)| match kind {
        Kind::Resource => 0,
        Kind::Song | Kind::Playlist => 1,
        Kind::Tombstone => 3,
        _ => 2,
    });
    groups.into()
}

impl Work {
    pub fn append(
        &self,
        kind: Kind,
        catalog: &Catalog,
        next: &mut Recovery,
        batch: &mut LibraryBatch,
    ) -> Result<()> {
        for first in &self.remove {
            next.ranges.remove(&(kind, *first));
        }
        for range in &self.insert {
            next.ranges.insert(
                (kind, range.first),
                Applied {
                    version: catalog.snapshot().head.version,
                    range: range.clone(),
                },
            );
        }
        for &key in &self.keys {
            let value = catalog.get(key).cloned().map(Box::new);
            batch
                .state
                .push(Fact::change(next.scope, Body::Confirmed { key, value })?);
        }
        Ok(())
    }
}

/// Shared values for a single incoming range group. Only changed values are
/// offered. An absent row is never interpreted as a request to delete files.
pub struct Incoming {
    pub kind: Kind,
    pub records: Vec<Record>,
    /// New content digests, excluding edits to an existing resource's links.
    pub originals: BTreeSet<Digest>,
}

impl Incoming {
    /// Translate a confirmed song or dependent reference for local use.
    ///
    /// # Errors
    /// Unresolved identities must be reconciled before accepting this group.
    pub fn local_records(&self, map: &IdentityMap) -> std::result::Result<Vec<Record>, LocalError> {
        use crate::domain::object_store::identity::Direction;
        self.records
            .iter()
            .map(|record| map.translate(Direction::Inbound, record))
            .collect()
    }
}

pub(super) const fn local_key(record: &Record) -> Option<LocalKey> {
    let (kind, id) = match record {
        Record::Song { song_id, .. } => (Kind::Song, *song_id),
        Record::Favorite { song_id, .. } => (Kind::Favorite, *song_id),
        Record::Playlist { playlist_id, .. } => (Kind::Playlist, *playlist_id),
        Record::Member { member_id, .. } => (Kind::Member, *member_id),
        Record::Overlay { song_id, .. } => (Kind::Overlay, *song_id),
        Record::Statistics { song_id, .. } => (Kind::Statistics, *song_id),
        Record::Tombstone {
            target, object_id, ..
        } => (*target, *object_id),
        Record::ArtistCover { .. } | Record::Resource { .. } => return None,
    };
    let kind = match kind {
        Kind::Song => RecordKind::Song,
        Kind::Favorite => RecordKind::Favorite,
        Kind::Playlist => RecordKind::Playlist,
        Kind::Member => RecordKind::PlaylistItem,
        Kind::Overlay => RecordKind::Override,
        Kind::Statistics => RecordKind::PlayStats,
        _ => return None,
    };
    Some(LocalKey { kind, id })
}

impl Incoming {
    /// An empty or unrelated local batch must not advance the page receipt.
    pub(super) fn verify(&self, map: &IdentityMap, batch: &LibraryBatch) -> Result<()> {
        if batch.state.iter().any(|s| s.kind == StateKind::ObjectStore) {
            return Err(super::Error::Pending);
        }
        let mut targets: BTreeMap<_, _> = batch
            .records
            .iter()
            .map(|r| (LocalKey::of(r.record()), r.record()))
            .collect();
        if targets.len() != batch.records.len() {
            return Err(super::Error::Pending);
        }
        for value in self.local_records(map)? {
            let covered = match &value {
                // prepare_artists already checked exact after-images and originals.
                Record::Resource { .. } | Record::ArtistCover { .. } => true,
                // Clocks are receiver-local. Shared identities, labels, asset
                // digests and original timestamps must come from this page.
                _ => match local_key(&value).and_then(|k| targets.remove(&k)) {
                    Some(PortableRecord::Playlist(p)) => {
                        let digest = p
                            .cover_asset
                            .as_ref()
                            .map(|a| a.content_hash.parse())
                            .transpose()?;
                        matches!(&value, Record::Playlist {name, created_at, cover, ..}
                            if name == &p.display_name && *created_at == p.created_at && *cover == digest)
                    }
                    Some(PortableRecord::PlaylistItem(m)) => {
                        matches!(&value, Record::Member {playlist_id, song_id, added_at, ..}
                            if (*playlist_id, *song_id, *added_at) == (m.playlist_uuid, m.song_uuid, m.added_at))
                    }
                    Some(record) => {
                        record.is_tombstone() == matches!(value, Record::Tombstone { .. })
                    }
                    None => false,
                },
            };
            if !covered {
                return Err(super::Error::Pending);
            }
        }
        // Reject stale members attached to an otherwise valid newer range.
        // Position adjustments are generated internally only after this check.
        if targets
            .keys()
            .any(|key| matches!(key.kind, RecordKind::Playlist | RecordKind::PlaylistItem))
        {
            return Err(super::Error::Pending);
        }
        Ok(())
    }
}
