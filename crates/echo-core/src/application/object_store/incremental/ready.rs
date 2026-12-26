//! Select a closed subset of the durable outbox. Transfer checkpoints are
//! disposable. Only the verified, merged records enter a numbered batch.
use super::{batch, work, Error, Incremental, Result};
use crate::application::object_store::{recovery::Journal, ObjectKey};
use crate::application::ports::object_store::StoreResult;
use crate::domain::library::{PortableRecord, RecordKind};
use crate::domain::object_store::identity::{Direction, Status};
use crate::domain::object_store::journal::LocalKey;
use crate::domain::object_store::merge::merge_record;
use crate::domain::object_store::writer::Intent;
use crate::domain::object_store::{Kind, ProtocolError, Record, Resource, ResourceKind};
use crate::RelativeMediaPath;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OriginalStatus {
    /// The transfer layer verified the final immutable object for this exact
    /// space, digest and length. A claim or completed part is insufficient.
    Verified,
    Offline,
    AwaitingClaim,
}

pub(super) fn operation_id(source: Uuid, key: LocalKey) -> Result<Uuid> {
    Ok(Uuid::new_v5(
        &source,
        &serde_json::to_vec(&key).map_err(|_| ProtocolError::Encoding)?,
    ))
}

impl Incremental {
    /// Admit a song creation only under a previously reserved identity. The
    /// audio index and song share a source receipt but have distinct stable
    /// operation IDs. Members still require a confirmed mapping.
    ///
    /// # Errors
    /// Rejects changed bytes, missing proposals and competing shared songs.
    pub fn admit_new_song(&mut self, journal: &Journal<'_>, local: Uuid, mime: &str) -> Result<()> {
        self.verify(journal)?;
        let key = LocalKey {
            kind: RecordKind::Song,
            id: local,
        };
        let source = *self.state.candidates.get(&key).ok_or(Error::Pending)?;
        let PortableRecord::Song(song) = journal.candidate(key, source)? else {
            return Err(Error::Pending);
        };
        let mapping = self
            .identities
            .by_local(local)
            .filter(|m| m.status == Status::Proposed)
            .ok_or(Error::Pending)?;
        let audio = mapping.audio;
        if song.content_hash != audio.digest.to_string()
            || !self.unclaimed(mapping.shared, audio.digest)
        {
            return Err(Error::Pending);
        }
        let path = song.media_path.as_str();
        let path = RelativeMediaPath::new(path.strip_prefix("media/").unwrap_or(path))?;
        let operation_id = operation_id(source, key)?;
        let mut next = self.state.clone();
        next.admit(
            key,
            source,
            Intent {
                operation_id,
                base: None,
                local: Record::Song {
                    song_id: mapping.shared,
                    audio: audio.digest,
                    path,
                    added_at: song.added_at,
                    title: song.title,
                    artist: song.artist,
                    album: song.album,
                    lyrics: None,
                    cover: None,
                },
            },
        )?;
        next.writer.queue(Intent {
            operation_id: Uuid::new_v5(&operation_id, b"audio"),
            base: None,
            local: Record::Resource {
                resource: Resource {
                    digest: audio.digest,
                    byte_len: audio.byte_len,
                    resource_space_id: self.catalog.snapshot().head.resource_space_id,
                    kind: ResourceKind::Audio,
                    mime: mime.into(),
                    songs: vec![mapping.shared],
                },
            },
        })?;
        self.save(journal, next, batch(&self.state))
    }

    fn unclaimed(&self, shared: Uuid, digest: crate::domain::object_store::Digest) -> bool {
        let tombstone = Record::Tombstone {
            target: Kind::Song,
            object_id: shared,
            writer_id: self.state.scope.writer,
            deleted_version: 1,
        };
        self.catalog
            .get(ObjectKey::uuid(Kind::Song, shared))
            .is_none()
            && self.catalog.get(ObjectKey::of(&tombstone)).is_none()
            && self.catalog.get(ObjectKey::resource(digest)).is_none()
    }

    pub(super) fn has_candidate(&self, record: &Record) -> bool {
        if matches!(record, Record::ArtistCover { .. }) {
            return self.state.artist_edits.contains_key(&record.key());
        }
        let Some(mut key) = work::local_key(record) else {
            return false;
        };
        if !matches!(key.kind, RecordKind::Playlist | RecordKind::PlaylistItem) {
            if let Some(link) = self.identities.by_shared(key.id) {
                key.id = link.local;
            }
        }
        self.state.candidates.contains_key(&key)
    }

    fn current_identity(&self, record: &Record) -> bool {
        if self.has_candidate(record) || self.held(record) || self.held_by_copy(record) {
            return false;
        }
        match record {
            Record::Resource { resource } => resource.songs.iter().all(|id| {
                self.identities
                    .by_shared(*id)
                    .is_some_and(|m| match m.status {
                        Status::Retired => false,
                        Status::Confirmed => true,
                        Status::Proposed => {
                            m.audio.digest == resource.digest
                                && m.audio.byte_len == resource.byte_len
                                && self.unclaimed(*id, resource.digest)
                        }
                    })
            }),
            Record::Song { song_id, audio, .. }
                if self
                    .identities
                    .by_shared(*song_id)
                    .is_some_and(|m| m.status == Status::Proposed && m.audio.digest == *audio) =>
            {
                self.unclaimed(*song_id, *audio)
            }
            _ => self
                .identities
                .translate(Direction::Inbound, record)
                .is_ok(),
        }
    }

    pub(super) fn ready(
        &self,
        requested: Option<&[Uuid]>,
        verify: &mut impl FnMut(&Resource) -> StoreResult<OriginalStatus>,
    ) -> Result<(Vec<Uuid>, Vec<Resource>)> {
        if !self.groups.is_empty() || self.state.writer.frozen().is_some() {
            return Err(Error::Pending);
        }
        let requested = requested.map(|ids| ids.iter().copied().collect::<BTreeSet<_>>());
        let mut edits = BTreeMap::new();
        let pending = self.state.writer.pending();
        for op in pending {
            if requested
                .as_ref()
                .is_some_and(|ids| !ids.contains(&op.operation_id))
                || !self.current_identity(&op.local)
            {
                continue;
            }
            let remote = self.catalog.get(op.key());
            let merged = merge_record(op.base.as_ref(), Some(&op.local), remote)?;
            if merged.conflict.is_none() {
                edits.insert(op.key(), merged.value.ok_or(ProtocolError::Record)?);
            }
        }
        self.catalog.graph.retain_ready(&mut edits);
        let mut originals = Vec::new();
        let space = self.catalog.snapshot().head.resource_space_id;
        for op in pending {
            let key = op.key();
            if let Some(Record::Resource { resource }) = edits.get(&key) {
                if self.catalog.get(key).is_some() {
                    continue;
                }
                if resource.resource_space_id == space
                    && verify(resource)? == OriginalStatus::Verified
                {
                    originals.push(resource.clone());
                } else {
                    edits.remove(&key);
                }
            }
        }
        self.catalog.graph.retain_ready(&mut edits);
        originals.retain(|r| edits.contains_key(&ObjectKey::resource(r.digest)));
        let ids = pending
            .iter()
            .filter(|op| edits.contains_key(&op.key()))
            .map(|op| op.operation_id)
            .collect();
        Ok((ids, originals))
    }
}
