//! A portable playlist remains usable while a conflicting definition waits.
//! Build local positions from immutable shared order, never the reverse.
use super::{batch, Error, Incremental, Journal, ObjectKey, Result};
use crate::application::ports::object_store::{StoreError, VersionStore};
use crate::domain::library::durability::{LibraryBatch, LibraryReplay};
use crate::domain::library::{
    PlaylistItemRecord, PlaylistRecord, PortableRecord, PortableRecordEnvelope, RecordKind,
};
use crate::domain::object_store::journal::{PlaylistView, Recovery};
use crate::domain::object_store::merge::ordered_members;
use crate::domain::object_store::writer::Intent;
use crate::domain::object_store::{Kind, ProtocolError, Record};
use crate::domain::text::{playlist_name_key, validate_playlist_name};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

type Members = BTreeMap<Uuid, PlaylistItemRecord>;

/// Rebuilt from the same verified directory prefix as the shared baselines.
/// A pre-existing local list need not have any shared identity yet.
#[derive(Default)]
pub(super) struct Playlists {
    definitions: BTreeMap<Uuid, PlaylistRecord>,
    items: BTreeMap<Uuid, Members>,
    parents: BTreeMap<Uuid, Uuid>,
}

impl Playlists {
    pub(super) fn read(replay: &LibraryReplay) -> Self {
        let mut result = Self::default();
        for record in replay
            .checkpoint
            .iter()
            .flat_map(|c| &c.records)
            .chain(replay.commits.iter().flat_map(|c| &c.batch.records))
        {
            result.observe(record.record());
        }
        result
    }

    pub(super) fn observe(&mut self, record: &PortableRecord) {
        match record {
            PortableRecord::Playlist(p) => {
                self.definitions.insert(p.playlist_uuid, p.clone());
            }
            PortableRecord::PlaylistItem(m) => {
                self.parents.insert(m.item_uuid, m.playlist_uuid);
                self.items
                    .entry(m.playlist_uuid)
                    .or_default()
                    .insert(m.item_uuid, m.clone());
            }
            PortableRecord::Tombstone(t) if t.deleted_kind == RecordKind::Playlist => {
                self.definitions.remove(&t.object_uuid);
                self.items.remove(&t.object_uuid);
            }
            PortableRecord::Tombstone(t) if t.deleted_kind == RecordKind::PlaylistItem => {
                if let Some(id) = self.parents.remove(&t.object_uuid) {
                    if let Some(items) = self.items.get_mut(&id) {
                        items.remove(&t.object_uuid);
                    }
                }
            }
            _ => (),
        }
    }

    fn occupied(&self, id: Uuid, key: &str) -> bool {
        self.definitions
            .values()
            .any(|p| p.playlist_uuid != id && playlist_name_key(&p.display_name) == key)
    }
}

fn envelope(value: PortableRecord) -> Result<PortableRecordEnvelope> {
    Ok(PortableRecordEnvelope::new(value, None)?)
}

impl Incremental {
    /// Rename a deferred copy, preserving its UUID, creation time, artwork
    /// and prepared members. The outgoing intent and local view commit together.
    ///
    /// # Errors
    /// A stale root, conflicting name or unapplied range requires fresh review.
    pub fn resolve_playlist_name(
        &mut self,
        journal: &Journal<'_>,
        store: &dyn VersionStore,
        playlist: Uuid,
        name: &str,
    ) -> Result<()> {
        self.verify(journal)?;
        if !self.groups.is_empty() || self.state.writer.frozen().is_some() {
            return Err(Error::Pending);
        }
        validate_playlist_name(name).map_err(|_| ProtocolError::Record)?;
        if store.head(Some(&self.catalog.snapshot().token))?.is_some() {
            return Err(StoreError::Changed.into());
        }
        let key = playlist_name_key(name);
        let shared_conflict = self.catalog.records().any(|r| {
            matches!(r, Record::Playlist { playlist_id, name, .. }
                if *playlist_id != playlist && playlist_name_key(name) == key)
        });
        if shared_conflict || self.playlists.occupied(playlist, &key) {
            return Err(Error::Pending);
        }
        let mut next = self.state.clone();
        let mut restored = next
            .playlists
            .get(&playlist)
            .and_then(|v| v.waiting.clone())
            .ok_or(Error::Pending)?;
        restored.display_name = name.trim().into();
        let mut receipt = batch(&self.state);
        let base = self
            .catalog
            .get(ObjectKey::uuid(Kind::Playlist, playlist))
            .ok_or(Error::Pending)?
            .clone();
        let local = Record::Playlist {
            playlist_id: playlist,
            name: restored.display_name.clone(),
            created_at: restored.created_at,
            cover: restored
                .cover_asset
                .as_ref()
                .map(|a| a.content_hash.parse())
                .transpose()?,
        };
        next.writer.queue(Intent {
            operation_id: receipt.operation_id,
            base: Some(base),
            local,
        })?;
        receipt
            .records
            .push(envelope(PortableRecord::Playlist(restored))?);
        self.arrange_playlists(&mut next, &mut receipt)?;
        self.save(journal, next, receipt)
    }

    pub(super) fn arrange_playlists(
        &self,
        next: &mut Recovery,
        receipt: &mut LibraryBatch,
    ) -> Result<()> {
        let mut changes = BTreeMap::<Uuid, Members>::new();
        let mut removed = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut items = vec![];
        for record in std::mem::take(&mut receipt.records) {
            match record.record() {
                PortableRecord::Playlist(p) => {
                    let id = p.playlist_uuid;
                    let key = playlist_name_key(&p.display_name);
                    let view = next.playlists.entry(id).or_default();
                    if self.playlists.occupied(id, &key) || !names.insert(key) {
                        view.waiting = Some(p.clone());
                        continue;
                    }
                    if view.waiting.take().is_some() {
                        changes.insert(id, std::mem::take(&mut view.deferred));
                    }
                }
                PortableRecord::PlaylistItem(m) => {
                    items.push(m.clone());
                    continue;
                }
                PortableRecord::Tombstone(t) if t.deleted_kind == RecordKind::PlaylistItem => {
                    removed.insert(t.object_uuid);
                    if let Some(id) = self.playlists.parents.get(&t.object_uuid) {
                        changes.entry(*id).or_default();
                    }
                    for v in next.playlists.values_mut() {
                        v.deferred.remove(&t.object_uuid);
                    }
                }
                PortableRecord::Tombstone(t) if t.deleted_kind == RecordKind::Playlist => {
                    next.playlists.remove(&t.object_uuid);
                }
                _ => (),
            }
            receipt.records.push(record);
        }
        for item in items {
            let view = next.playlists.entry(item.playlist_uuid).or_default();
            if view.waiting.is_some() {
                view.deferred.insert(item.item_uuid, item);
            } else {
                changes
                    .entry(item.playlist_uuid)
                    .or_default()
                    .insert(item.item_uuid, item);
            }
        }
        for (id, edits) in changes {
            let view = next.playlists.entry(id).or_default();
            self.position(id, edits, &removed, view, receipt)?;
        }
        next.playlists
            .retain(|_, v| v.waiting.is_some() || !v.hidden.is_empty());
        Ok(())
    }

    fn position(
        &self,
        id: Uuid,
        edits: Members,
        removed: &BTreeSet<Uuid>,
        view: &mut PlaylistView,
        receipt: &mut LibraryBatch,
    ) -> Result<()> {
        let before = self.playlists.items.get(&id);
        let mut items = before.cloned().unwrap_or_default();
        items.extend(edits);
        items.retain(|key, _| !removed.contains(key));
        let mut records = Vec::new();
        for m in items.values() {
            let key = ObjectKey::uuid(Kind::Member, m.item_uuid);
            let shared = self.catalog.get(key).or_else(|| {
                self.state
                    .writer
                    .pending()
                    .iter()
                    .find(|o| o.key() == key)
                    .map(|o| &o.local)
            });
            let (append_key, writer_id) = match shared {
                Some(Record::Member {
                    append_key,
                    writer_id,
                    playlist_id,
                    ..
                }) if *playlist_id == id => (*append_key, *writer_id),
                None => (m.position, self.state.scope.writer),
                _ => return Err(ProtocolError::Identity.into()),
            };
            records.push(Record::Member {
                member_id: m.item_uuid,
                playlist_id: id,
                song_id: m.song_uuid,
                append_key,
                writer_id,
                added_at: m.added_at,
            });
        }
        let order = ordered_members(id, &records)?;
        let mut floor = 0;
        view.hidden.clear();
        for record in order.visible {
            if let Record::Member {
                member_id,
                append_key,
                ..
            } = record
            {
                let position = floor.max((*append_key).min(i64::MAX as u64 / 2));
                items.get_mut(member_id).ok_or(Error::Pending)?.position = position;
                floor = position.checked_add(1).ok_or(ProtocolError::Capacity)?;
            }
        }
        for record in order.duplicates {
            if let Record::Member { member_id, .. } = record {
                view.hidden.insert(*member_id);
                let m = items.get_mut(member_id).ok_or(Error::Pending)?;
                m.position = m.position.min(i64::MAX as u64 / 2);
            }
        }
        for (key, m) in items {
            if before.and_then(|b| b.get(&key)) != Some(&m) {
                receipt
                    .records
                    .push(envelope(PortableRecord::PlaylistItem(m))?);
            }
        }
        Ok(())
    }
}
