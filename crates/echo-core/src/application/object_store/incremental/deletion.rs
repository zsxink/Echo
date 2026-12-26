//! A deletion is a conditional decision about a graph, never a collection of
//! independently sendable tombstones. No physical object is deleted here.
use super::{outgoing, Error, Incoming, Incremental, Result};
use crate::application::object_store::join::lyrics_text;
use crate::application::object_store::{
    publication::Publisher, recovery::Journal, Catalog, Change, ObjectKey,
};
use crate::application::ports::object_store::StoreError;
use crate::domain::ids::Revision;
use crate::domain::library::durability::{LibraryBatch, StateKind};
use crate::domain::library::{
    next_hlc, DeviceId, FavoriteRecord, HybridLogicalClock, LibraryRelativePath, OverrideRecord,
    PlayStatsRecord, PlaylistItemRecord, PlaylistRecord, PortableAssetReference, PortableRecord,
    PortableRecordEnvelope, RecordKind, SongRecord, TombstoneRecord,
};
use crate::domain::object_store::identity::{IdentityMap, Status};
use crate::domain::object_store::journal::{
    deletion::{affected, related, same_records},
    LocalKey, Recovery,
};
use crate::domain::object_store::writer::Intent;
use crate::domain::object_store::{Kind, Outcome, ProtocolError, Record};
use crate::domain::sync::{DeleteIntentState, LocalDeleteIntent};
use crate::error::Error as LocalError;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The caller must display the current group before explicitly overriding a
/// changed baseline. Reusing a decision with another group fails closed.
#[derive(Clone, Debug, Eq)]
pub struct DeletionReview {
    key: LocalKey,
    source: Uuid,
    pub observed: Vec<Record>,
    pub current: Vec<Record>,
}

impl PartialEq for DeletionReview {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.source == other.source
            && same_records(&self.observed, &other.observed)
            && same_records(&self.current, &other.current)
    }
}

impl DeletionReview {
    #[must_use]
    pub fn changed(&self) -> bool {
        !same_records(&self.observed, &self.current)
    }

    /// The local object key this review covers.
    #[must_use]
    pub const fn key(&self) -> LocalKey {
        self.key
    }

    /// The terminal local directory operation that produced the deletion.
    #[must_use]
    pub const fn source(&self) -> Uuid {
        self.source
    }
}

impl Incremental {
    /// # Errors
    /// Requires an actual terminal directory receipt and a live shared target.
    pub fn review_deletion(&self, journal: &Journal<'_>, key: LocalKey) -> Result<DeletionReview> {
        self.verify(journal)?;
        let d = self.state.deletions.get(&key).ok_or(Error::Pending)?;
        let source = *self.state.candidates.get(&key).ok_or(Error::Pending)?;
        if d.state != DeleteIntentState::Finalized || self.state.writer.frozen().is_some() {
            return Err(Error::Pending);
        }
        let (row, receipt) = journal.candidate_receipt(key, source)?;
        if !matches!(row, PortableRecord::Tombstone(_))
            || receipt.origin != crate::domain::library::durability::ChangeOrigin::LocalEdit
        {
            return Err(Error::Pending);
        }
        if key.kind == RecordKind::Song {
            let mapping = self.identities.by_local(key.id).ok_or(Error::Pending)?;
            let terminal = receipt.state.iter().any(|s| {
                if s.kind != StateKind::DeleteIntent || s.id != d.intent {return false;}
                let Ok(intent) = serde_json::from_value::<LocalDeleteIntent>(s.payload.clone()) else {return false;};
                intent.state == DeleteIntentState::Finalized &&
                    matches!(intent.object,crate::domain::sync::ObjectKey::Song(song) if song.as_uuid()==key.id)
            });
            if mapping.status != Status::Confirmed || mapping.shared != d.shared || !terminal {
                return Err(Error::Pending);
            }
        } else if source != d.intent {
            return Err(Error::Pending);
        }
        let target = d.target(key);
        if self.catalog.get(target).is_none() {
            return Err(Error::Pending);
        }
        Ok(DeletionReview {
            key,
            source,
            observed: d.observed.clone(),
            current: if key.kind == RecordKind::PlaylistItem {
                // Never broaden an observed removal to a later re-addition.
                d.observed
                    .iter()
                    .filter_map(|r| self.catalog.get(ObjectKey::of(r)).cloned())
                    .collect()
            } else {
                affected(target, &self.catalog.graph.records)
            },
        })
    }

    /// With no explicit approval only an unchanged group may be published.
    /// # Errors
    /// Reports new dependencies, unprocessed inbound ranges, competing edits
    /// and uncertain commits. Reopen and reconcile before retrying.
    pub fn publish_deletion(
        mut self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        key: LocalKey,
        approval: Option<&DeletionReview>,
    ) -> Result<Self> {
        publisher.owner(&self.state.writer)?;
        let review = self.review_deletion(journal, key)?;
        if approval.is_some_and(|a| a != &review) || (review.changed() && approval.is_none()) {
            return Err(Error::DeletionChanged(Box::new(review)));
        }
        if !self.groups.is_empty() || review.current.iter().any(|r| self.held_by_copy(r)) {
            return Err(Error::Pending);
        }
        let d = &self.state.deletions[&key];
        let target = d.target(key);
        if self
            .state
            .writer
            .pending()
            .iter()
            .any(|op| related(target, &op.local))
        {
            return Err(Error::Pending);
        }
        if publisher
            .store
            .head(Some(&self.catalog.snapshot().token))?
            .is_some()
        {
            return Err(StoreError::Changed.into());
        }
        let version = self
            .catalog
            .snapshot()
            .head
            .version
            .checked_add(1)
            .ok_or(ProtocolError::Capacity)?;
        let marker = Record::Tombstone {
            target: target.kind,
            object_id: d.shared,
            writer_id: publisher.writer_id,
            deleted_version: version,
        };
        let operation = Intent {
            operation_id: Uuid::new_v5(
                &review.source,
                &serde_json::to_vec(&review.current).map_err(|_| ProtocolError::Encoding)?,
            ),
            base: None,
            local: marker,
        };
        let changes = self.cascade(&review, version)?;
        let mut writer = self.state.writer.clone();
        let prepared = publisher.freeze_deletion(
            &self.catalog,
            &mut writer,
            operation,
            review.source,
            changes,
            |w| outgoing::save_writer(journal, &mut self.directory, &mut self.state, w),
        )?;
        prepared.publish(&mut self.catalog, publisher.store)?;
        Self::open(journal, publisher.store)
    }

    fn cascade(&self, review: &DeletionReview, version: u64) -> Result<Vec<Change>> {
        let removed: BTreeSet<_> = review
            .current
            .iter()
            .filter(|r| r.kind() != Kind::Resource)
            .map(ObjectKey::of)
            .collect();
        let mut changes = Vec::new();
        for r in &review.current {
            let key = ObjectKey::of(r);
            let id = match r {
                Record::Song { song_id, .. }
                | Record::Favorite { song_id, .. }
                | Record::Statistics { song_id, .. }
                | Record::Overlay { song_id, .. } => *song_id,
                Record::Playlist { playlist_id, .. } => *playlist_id,
                Record::Member { member_id, .. } => *member_id,
                Record::Resource { resource } => {
                    if self.catalog.graph.referenced_outside(key, &removed) {
                        let mut next = resource.clone();
                        next.songs
                            .retain(|id| !removed.contains(&ObjectKey::uuid(Kind::Song, *id)));
                        if next != *resource {
                            changes.push(Record::Resource { resource: next }.into());
                        }
                    } else {
                        changes.push(Change::Remove(key));
                    }
                    continue;
                }
                _ => return Err(ProtocolError::Reference.into()),
            };
            changes.push(Change::Remove(key));
            changes.push(
                Record::Tombstone {
                    target: key.kind,
                    object_id: id,
                    writer_id: self.state.scope.writer,
                    deleted_version: version,
                }
                .into(),
            );
        }
        Ok(changes)
    }

    /// Withdraw a local final deletion, atomically restoring shared relations
    /// through the normal receiver. Media verification belongs to that receiver.
    /// # Errors
    /// Rejects a stale decision or incomplete receiver after-images.
    pub fn keep_remote(
        &mut self,
        journal: &Journal<'_>,
        publisher: &Publisher<'_>,
        review: &DeletionReview,
        prepare: impl FnOnce(
            &Incoming,
            &IdentityMap,
        ) -> std::result::Result<Option<LibraryBatch>, LocalError>,
    ) -> Result<()> {
        if self.review_deletion(journal, review.key)? != *review || !self.groups.is_empty() {
            return Err(Error::Pending);
        }
        let mut incoming = Incoming {
            kind: self.state.deletions[&review.key].target(review.key).kind,
            records: review.current.clone(),
            originals: BTreeSet::new(),
        };
        incoming
            .originals
            .extend(review.current.iter().filter_map(|r| match r {
                Record::Resource { resource } => Some(resource.digest),
                _ => None,
            }));
        let mut receipt = prepare(&incoming, &self.identities)?.ok_or(Error::Pending)?;
        incoming.verify(&self.identities, &receipt)?;
        if publisher
            .store
            .head(Some(&self.catalog.snapshot().token))?
            .is_some()
        {
            return Err(StoreError::Changed.into());
        }
        let mut next = self.state.clone();
        self.arrange_playlists(&mut next, &mut receipt)?;
        clear(&mut next, review.key, review.source);
        self.save(journal, next, receipt)
    }

    /// Translate one incoming remote group into a local remote-origin batch.
    /// Used by explicit keep-remote recovery so the normal receiver validates
    /// the exact translated after-images before anything is committed.
    ///
    /// # Errors
    /// Rejects invalid portable records or an unresolved local song identity.
    pub fn restore_batch(
        &self,
        journal: &Journal<'_>,
        incoming: &Incoming,
        device: DeviceId,
    ) -> Result<Option<LibraryBatch>> {
        Self::restore_batch_with(
            journal,
            incoming,
            device,
            &self.identities,
            &self.state,
            &self.catalog,
        )
    }

    /// Same translation as [`Self::restore_batch`] with explicit state so a
    /// caller can build the receiver closure while holding a mutable pass.
    ///
    /// # Errors
    /// Rejects invalid portable records or an unresolved local song identity.
    #[allow(clippy::too_many_lines)] // One ordered receiver translation for every record kind.
    pub fn restore_batch_with(
        journal: &Journal<'_>,
        incoming: &Incoming,
        device: DeviceId,
        identities: &IdentityMap,
        state: &Recovery,
        catalog: &Catalog,
    ) -> Result<Option<LibraryBatch>> {
        let durability = journal.control.durability().ok_or(Error::Pending)?;
        let replay = durability.recover(journal.root)?;
        let mut local_songs: BTreeMap<Uuid, SongRecord> = BTreeMap::new();
        let mut song_tombstones: BTreeMap<Uuid, TombstoneRecord> = BTreeMap::new();
        let mut local_overrides: BTreeMap<Uuid, OverrideRecord> = BTreeMap::new();
        let mut local_favorites: BTreeMap<Uuid, FavoriteRecord> = BTreeMap::new();
        let mut local_playlists: BTreeMap<Uuid, PlaylistRecord> = BTreeMap::new();
        let mut local_members: BTreeMap<Uuid, PlaylistItemRecord> = BTreeMap::new();
        let mut local_stats: BTreeMap<Uuid, PlayStatsRecord> = BTreeMap::new();
        for envelope in replay
            .checkpoint
            .iter()
            .flat_map(|checkpoint| &checkpoint.records)
            .chain(
                replay
                    .commits
                    .iter()
                    .flat_map(|commit| &commit.batch.records),
            )
        {
            match envelope.record() {
                PortableRecord::Song(song) => {
                    local_songs.insert(song.song_uuid, song.clone());
                    song_tombstones.remove(&song.song_uuid);
                }
                PortableRecord::Favorite(record) => {
                    local_favorites.insert(record.song_uuid, record.clone());
                }
                PortableRecord::Override(record) => {
                    local_overrides.insert(record.song_uuid, record.clone());
                }
                PortableRecord::Playlist(record) => {
                    local_playlists.insert(record.playlist_uuid, record.clone());
                }
                PortableRecord::PlaylistItem(record) => {
                    local_members.insert(record.item_uuid, record.clone());
                }
                PortableRecord::PlayStats(record) => {
                    local_stats.insert(record.song_uuid, record.clone());
                }
                PortableRecord::Tombstone(tombstone) => match tombstone.deleted_kind {
                    RecordKind::Song => {
                        local_songs.remove(&tombstone.object_uuid);
                        song_tombstones.insert(tombstone.object_uuid, tombstone.clone());
                    }
                    RecordKind::Favorite => {
                        local_favorites.remove(&tombstone.object_uuid);
                    }
                    RecordKind::Override => {
                        local_overrides.remove(&tombstone.object_uuid);
                    }
                    RecordKind::Playlist => {
                        local_playlists.remove(&tombstone.object_uuid);
                    }
                    RecordKind::PlaylistItem => {
                        local_members.remove(&tombstone.object_uuid);
                    }
                    RecordKind::PlayStats => {
                        local_stats.remove(&tombstone.object_uuid);
                    }
                    RecordKind::Tombstone => (),
                },
            }
        }
        let mut records = Vec::new();
        for record in incoming.local_records(identities)? {
            let portable = match record {
                Record::Resource { .. } | Record::ArtistCover { .. } => continue,
                Record::Song {
                    song_id,
                    audio,
                    path,
                    added_at,
                    title,
                    artist,
                    album,
                    ..
                } => {
                    let song = if let Some(local) = local_songs.get(&song_id) {
                        local.clone()
                    } else if let Some(tombstone) = song_tombstones.get(&song_id) {
                        SongRecord {
                            song_uuid: song_id,
                            revision: Revision::from_u64(
                                tombstone.revision.as_u64().saturating_add(1),
                            ),
                            updated_by_device_id: device,
                            hlc: next_hlc(tombstone.hlc, tombstone.hlc.wall_secs),
                            media_path: LibraryRelativePath::new(&format!(
                                "media/{}",
                                path.normalized()
                            ))?,
                            content_hash: audio.to_string(),
                            added_at,
                            title,
                            artist,
                            album,
                        }
                    } else {
                        SongRecord {
                            song_uuid: song_id,
                            revision: Revision::INITIAL,
                            updated_by_device_id: device,
                            hlc: HybridLogicalClock::new(1, 0),
                            media_path: LibraryRelativePath::new(&format!(
                                "media/{}",
                                path.normalized()
                            ))?,
                            content_hash: audio.to_string(),
                            added_at,
                            title,
                            artist,
                            album,
                        }
                    };
                    PortableRecord::Song(song)
                }
                Record::Playlist {
                    playlist_id,
                    name,
                    created_at,
                    cover,
                } => {
                    let key = LocalKey {
                        kind: RecordKind::Playlist,
                        id: playlist_id,
                    };
                    if let Some(&source) = state.candidates.get(&key) {
                        journal.candidate(key, source)?
                    } else if let Some(local) = local_playlists.get(&playlist_id).filter(|local| {
                        local.display_name == name
                            && local.created_at == created_at
                            && playlist_cover_matches(local, cover)
                    }) {
                        PortableRecord::Playlist(local.clone())
                    } else {
                        let cover_asset = match cover {
                            Some(digest) => {
                                let Some(Record::Resource { resource }) =
                                    catalog.get(ObjectKey::resource(digest))
                                else {
                                    return Ok(None);
                                };
                                Some(PortableAssetReference {
                                    content_hash: digest.to_string(),
                                    byte_len: resource.byte_len,
                                    mime: resource.mime.clone(),
                                })
                            }
                            None => None,
                        };
                        PortableRecord::Playlist(PlaylistRecord {
                            playlist_uuid: playlist_id,
                            revision: Revision::INITIAL,
                            updated_by_device_id: device,
                            hlc: HybridLogicalClock::new(1, 0),
                            display_name: name,
                            created_at,
                            cover_asset,
                        })
                    }
                }
                Record::Member {
                    member_id,
                    playlist_id,
                    song_id,
                    append_key,
                    added_at,
                    ..
                } => {
                    let local = local_members.get(&member_id).filter(|local| {
                        local.playlist_uuid == playlist_id
                            && local.song_uuid == song_id
                            && local.added_at == added_at
                    });
                    PortableRecord::PlaylistItem(local.map_or_else(
                        || PlaylistItemRecord {
                            item_uuid: member_id,
                            revision: Revision::INITIAL,
                            updated_by_device_id: device,
                            hlc: HybridLogicalClock::new(1, 0),
                            playlist_uuid: playlist_id,
                            song_uuid: song_id,
                            position: append_key,
                            added_at,
                        },
                        Clone::clone,
                    ))
                }
                Record::Favorite { song_id, liked } => {
                    let local = local_favorites
                        .get(&song_id)
                        .filter(|local| local.is_favorite == liked);
                    PortableRecord::Favorite(local.map_or_else(
                        || FavoriteRecord {
                            song_uuid: song_id,
                            revision: Revision::INITIAL,
                            updated_by_device_id: device,
                            hlc: HybridLogicalClock::new(1, 0),
                            is_favorite: liked,
                            favorited_at: None,
                        },
                        Clone::clone,
                    ))
                }
                Record::Overlay {
                    song_id,
                    title,
                    artist,
                    album,
                    lyrics,
                    ..
                } => {
                    let local = local_overrides.get(&song_id).filter(|local| {
                        local.title == title
                            && local.artist == artist
                            && local.album == album
                            && local_lyrics_digest(local) == lyrics
                    });
                    PortableRecord::Override(local.map_or_else(
                        || {
                            let text = lyrics_text(
                                durability,
                                journal.root,
                                lyrics,
                                local_overrides.get(&song_id),
                            );
                            OverrideRecord {
                                song_uuid: song_id,
                                revision: Revision::INITIAL,
                                updated_by_device_id: device,
                                hlc: HybridLogicalClock::new(1, 0),
                                title,
                                artist,
                                album,
                                lyrics_text: text,
                            }
                        },
                        Clone::clone,
                    ))
                }
                Record::Statistics { song_id, counters } => {
                    let total = counters
                        .iter()
                        .try_fold(0u64, |sum, counter| sum.checked_add(counter.count))
                        .ok_or(ProtocolError::Capacity)?;
                    let local = local_stats.get(&song_id).filter(|local| {
                        local
                            .by_device
                            .values()
                            .try_fold(0u64, |sum, count| sum.checked_add(*count))
                            == Some(total)
                    });
                    PortableRecord::PlayStats(local.map_or_else(
                        || {
                            let mut by_device = BTreeMap::new();
                            if total > 0 {
                                by_device.insert(device.as_uuid(), total);
                            }
                            PlayStatsRecord {
                                song_uuid: song_id,
                                revision: Revision::INITIAL,
                                updated_by_device_id: device,
                                hlc: HybridLogicalClock::new(1, 0),
                                by_device,
                            }
                        },
                        Clone::clone,
                    ))
                }
                Record::Tombstone {
                    target, object_id, ..
                } => {
                    let deleted_kind = match target {
                        Kind::Song => RecordKind::Song,
                        Kind::Favorite => RecordKind::Favorite,
                        Kind::Playlist => RecordKind::Playlist,
                        Kind::Member => RecordKind::PlaylistItem,
                        Kind::Overlay => RecordKind::Override,
                        Kind::Statistics => RecordKind::PlayStats,
                        _ => return Ok(None),
                    };
                    PortableRecord::Tombstone(TombstoneRecord {
                        object_uuid: object_id,
                        deleted_kind,
                        revision: Revision::INITIAL,
                        updated_by_device_id: device,
                        hlc: HybridLogicalClock::new(1, 0),
                    })
                }
            };
            records.push(PortableRecordEnvelope::new(portable, None)?);
        }
        Ok(Some(LibraryBatch::new(
            Uuid::new_v4(),
            journal.scope.local,
            crate::domain::library::durability::ChangeOrigin::Remote,
            records,
        )))
    }

    pub(super) fn defer(
        &self,
        next: &mut Recovery,
        groups: &std::collections::VecDeque<(Kind, super::work::Work)>,
    ) {
        for (&key, d) in &mut next.deletions {
            let target = d.target(key);
            // A member tombstone only names the member. Resolve its old parent
            // before dropping the previous inbound value from the held set.
            let known: BTreeSet<_> = d
                .observed
                .iter()
                .chain(&d.held)
                .map(ObjectKey::of)
                .collect();
            for k in groups.iter().flat_map(|(_, w)| &w.keys) {
                d.held.retain(|r| ObjectKey::of(r) != *k);
                let Some(record) = self.catalog.get(*k) else {
                    continue;
                };
                let was_related = match record {
                    Record::Tombstone {
                        target, object_id, ..
                    } => known.contains(&ObjectKey::uuid(*target, *object_id)),
                    _ => false,
                };
                if was_related || related(target, record) {
                    d.held.push(record.clone());
                }
            }
        }
    }

    pub(super) fn held(&self, record: &Record) -> bool {
        self.state
            .deletions
            .iter()
            .any(|(&k, d)| related(d.target(k), record) || d.held.contains(record))
    }

    pub(super) fn cancelled(&self) -> Option<LocalKey> {
        self.state.deletions.iter().find_map(|(&key, d)| {
            matches!(
                d.state,
                DeleteIntentState::Cancelled | DeleteIntentState::SupersededByRemoteTombstone
            )
            .then_some(key)
        })
    }

    pub(super) fn settle_deletion(&self, next: &mut Recovery) -> Result<bool> {
        let Some(frozen) = self.state.writer.frozen() else {
            return Ok(false);
        };
        let Some(source) = frozen.deletion_source else {
            return Ok(false);
        };
        let [Intent {
            local: Record::Tombstone {
                target, object_id, ..
            },
            ..
        }] = frozen.operations.as_slice()
        else {
            return Ok(false);
        };
        if next
            .writer
            .last()
            .is_none_or(|r| r.result != Outcome::Applied)
        {
            return Ok(false);
        }
        let (&key, _) = next
            .deletions
            .iter()
            .find(|(k, d)| d.target(**k) == ObjectKey::uuid(*target, *object_id))
            .ok_or(Error::Pending)?;
        if key.kind == RecordKind::PlaylistItem {
            for item in &next.deletions[&key].observed {
                if let Record::Member {
                    playlist_id,
                    member_id,
                    ..
                } = item
                {
                    if let Some(view) = next.playlists.get_mut(playlist_id) {
                        view.hidden.remove(member_id);
                    }
                }
            }
            next.playlists
                .retain(|_, v| v.waiting.is_some() || !v.hidden.is_empty());
        }
        clear(next, key, source);
        Ok(true)
    }
}

fn clear(next: &mut Recovery, key: LocalKey, source: Uuid) {
    next.deletions.remove(&key);
    let covered = |k: LocalKey| {
        k == key || (key.kind == RecordKind::Playlist && k.kind == RecordKind::PlaylistItem)
    };
    next.candidates
        .retain(|k, id| *id != source || !covered(*k));
    next.baselines
        .retain(|k, _| next.candidates.contains_key(k));
}

fn playlist_cover_matches(
    local: &PlaylistRecord,
    cover: Option<crate::domain::object_store::Digest>,
) -> bool {
    match (&local.cover_asset, cover) {
        (None, None) => true,
        (Some(asset), Some(digest)) => {
            asset
                .content_hash
                .parse::<crate::domain::object_store::Digest>()
                .ok()
                == Some(digest)
        }
        _ => false,
    }
}

fn local_lyrics_digest(local: &OverrideRecord) -> Option<crate::domain::object_store::Digest> {
    let text = local
        .lyrics_text
        .as_deref()
        .filter(|text| !text.is_empty())?;
    Some(crate::domain::object_store::Digest::of(text.as_bytes()))
}
