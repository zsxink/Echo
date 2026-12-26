//! Shared-record planning for one exclusive initial publication batch.
use super::super::support::{audio_mime, ensure_uploaded, local_counters, shared_path_for_local};
use super::{Initial, JoinError, Opened};
use crate::application::ports::object_store::StoreError;
use crate::domain::object_store::{Digest, Kind, ObjectKey, Record, Resource, ResourceKind};
use std::collections::BTreeMap;
use std::io::Cursor;
use uuid::Uuid;

impl Initial<'_> {
    pub(super) fn pending_playlists(&self, opened: &Opened<'_>) -> Result<Vec<Record>, JoinError> {
        let mut out = Vec::new();
        let head_space = opened.catalog.snapshot().head.resource_space_id;
        for (&id, playlist) in &opened.manifest.playlists {
            let key = ObjectKey::uuid(Kind::Playlist, id);
            if opened.catalog.get(key).is_some() {
                continue;
            }
            let cover = match &playlist.cover_asset {
                Some(asset) => {
                    let digest = asset.content_hash.parse::<Digest>().map_err(|_| {
                        JoinError::Invalid("playlist cover digest is invalid".into())
                    })?;
                    let resource = match opened.catalog.get(ObjectKey::resource(digest)) {
                        Some(Record::Resource { resource }) => {
                            if resource.kind != ResourceKind::Image
                                || resource.byte_len != asset.byte_len
                                || resource.mime != asset.mime
                            {
                                return Err(JoinError::Invalid(
                                    "playlist cover resource contradicts asset".into(),
                                ));
                            }
                            resource.clone()
                        }
                        Some(_) => {
                            return Err(JoinError::Invalid(
                                "playlist cover digest collides with another resource".into(),
                            ))
                        }
                        None => {
                            let bytes = self
                                .local_asset(&asset.content_hash)?
                                .ok_or(JoinError::SourceUnavailable(id))?;
                            if bytes.len() as u64 != asset.byte_len || Digest::of(&bytes) != digest
                            {
                                return Err(JoinError::SourceChanged(id));
                            }
                            let resource = Resource {
                                digest,
                                byte_len: asset.byte_len,
                                resource_space_id: head_space,
                                kind: ResourceKind::Image,
                                mime: asset.mime.clone(),
                                songs: vec![],
                            };
                            let mut reader = Cursor::new(bytes);
                            ensure_uploaded(self.content, &resource, &mut reader).map_err(
                                |error| {
                                    if error == StoreError::Invalid {
                                        JoinError::SourceChanged(id)
                                    } else {
                                        JoinError::Store(error)
                                    }
                                },
                            )?;
                            resource
                        }
                    };
                    if opened.catalog.get(ObjectKey::resource(digest))
                        != Some(&Record::Resource {
                            resource: resource.clone(),
                        })
                        && !out.iter().any(|record| {
                            matches!(record, Record::Resource { resource: current }
                                if current.digest == digest)
                        })
                    {
                        out.push(Record::Resource { resource });
                    }
                    Some(digest)
                }
                None => None,
            };
            let record = Record::Playlist {
                playlist_id: id,
                name: playlist.display_name.clone(),
                created_at: playlist.created_at,
                cover,
            };
            record
                .validate()
                .map_err(|_| JoinError::Invalid("invalid playlist".into()))?;
            out.push(record);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_lines)] // One ordered record plan for a published batch.
    pub(super) fn records_for_batch(
        &self,
        opened: &Opened<'_>,
        selected: &[Uuid],
    ) -> Result<Vec<Record>, JoinError> {
        let mut records = self.pending_playlists(opened)?;
        let mut resources: BTreeMap<Digest, Resource> = BTreeMap::new();
        let mut lyrics_resources: BTreeMap<Digest, Resource> = BTreeMap::new();
        let mut first_local: BTreeMap<Digest, Uuid> = BTreeMap::new();
        for &local_id in selected {
            let Some(song) = opened.manifest.songs.get(&local_id) else {
                continue;
            };
            let Some(audio) = song.audio else {
                return Err(JoinError::SourceUnavailable(local_id));
            };
            let shared = local_id;
            let path = shared_path_for_local(&song.record.media_path)?;
            let song_key = ObjectKey::uuid(Kind::Song, shared);
            if opened.catalog.get(song_key).is_none() {
                let mut lyrics = None;
                if let Some(overlay) = opened.manifest.overrides.get(&local_id) {
                    if let Some(text) = &overlay.lyrics_text {
                        if !text.is_empty() {
                            let bytes = text.as_bytes();
                            let digest = Digest::of(bytes);
                            let resource = match opened.catalog.get(ObjectKey::resource(digest)) {
                                Some(Record::Resource { resource })
                                    if resource.kind == ResourceKind::Lyrics
                                        && resource.byte_len == bytes.len() as u64 =>
                                {
                                    resource.clone()
                                }
                                Some(_) => {
                                    return Err(JoinError::Invalid(
                                        "lyrics resource contradicts text".into(),
                                    ))
                                }
                                None => Resource {
                                    digest,
                                    byte_len: bytes.len() as u64,
                                    resource_space_id: opened
                                        .catalog
                                        .snapshot()
                                        .head
                                        .resource_space_id,
                                    kind: ResourceKind::Lyrics,
                                    mime: "text/plain".into(),
                                    songs: vec![],
                                },
                            };
                            if let std::collections::btree_map::Entry::Vacant(entry) =
                                lyrics_resources.entry(digest)
                            {
                                let mut reader = Cursor::new(bytes);
                                ensure_uploaded(self.content, &resource, &mut reader).map_err(
                                    |error| {
                                        if error == StoreError::Invalid {
                                            JoinError::SourceChanged(local_id)
                                        } else {
                                            JoinError::Store(error)
                                        }
                                    },
                                )?;
                                entry.insert(resource);
                            }
                            lyrics = Some(digest);
                        }
                    }
                    let key = ObjectKey::uuid(Kind::Overlay, shared);
                    if opened.catalog.get(key).is_none() {
                        records.push(Record::Overlay {
                            song_id: shared,
                            title: overlay.title.clone(),
                            artist: overlay.artist.clone(),
                            album: overlay.album.clone(),
                            lyrics,
                            cover: None,
                        });
                    }
                }
                records.push(Record::Song {
                    song_id: shared,
                    audio: audio.digest,
                    path,
                    added_at: song.record.added_at,
                    title: song.record.title.clone(),
                    artist: song.record.artist.clone(),
                    album: song.record.album.clone(),
                    lyrics,
                    cover: None,
                });
            }
            if let Some(favorite) = opened.manifest.favorites.get(&local_id) {
                let key = ObjectKey::uuid(Kind::Favorite, shared);
                if opened.catalog.get(key).is_none() {
                    records.push(Record::Favorite {
                        song_id: shared,
                        liked: favorite.is_favorite,
                    });
                }
            }
            if let Some(stats) = opened.manifest.stats.get(&local_id) {
                let key = ObjectKey::uuid(Kind::Statistics, shared);
                let counters = local_counters(stats, self.writer_id);
                if opened.catalog.get(key).is_none() && !counters.is_empty() {
                    records.push(Record::Statistics {
                        song_id: shared,
                        counters,
                    });
                }
            }
            for member in opened.manifest.members.values() {
                if member.song_uuid != local_id {
                    continue;
                }
                let key = ObjectKey::uuid(Kind::Member, member.item_uuid);
                if opened.catalog.get(key).is_some() {
                    continue;
                }
                if opened
                    .manifest
                    .playlists
                    .contains_key(&member.playlist_uuid)
                    || opened
                        .catalog
                        .get(ObjectKey::uuid(Kind::Playlist, member.playlist_uuid))
                        .is_some()
                {
                    records.push(Record::Member {
                        member_id: member.item_uuid,
                        playlist_id: member.playlist_uuid,
                        song_id: shared,
                        append_key: member.position,
                        writer_id: self.writer_id,
                        added_at: member.added_at,
                    });
                }
            }
            let existing = opened.remote.resources.get(&audio.digest).cloned();
            if let Some(resource) = &existing {
                if resource.kind != ResourceKind::Audio || resource.byte_len != audio.byte_len {
                    return Err(JoinError::Invalid(
                        "remote resource contradicts audio".into(),
                    ));
                }
            }
            let resource = resources.entry(audio.digest).or_insert_with(|| {
                let mut songs = existing
                    .as_ref()
                    .map(|resource| resource.songs.clone())
                    .unwrap_or_default();
                songs.push(shared);
                songs.sort_unstable();
                songs.dedup();
                Resource {
                    digest: audio.digest,
                    byte_len: audio.byte_len,
                    resource_space_id: opened.catalog.snapshot().head.resource_space_id,
                    kind: ResourceKind::Audio,
                    mime: audio_mime(&song.record.media_path),
                    songs,
                }
            });
            if !resource.songs.contains(&shared) {
                resource.songs.push(shared);
                resource.songs.sort_unstable();
            }
            first_local.entry(audio.digest).or_insert(local_id);
        }
        for (digest, resource) in lyrics_resources {
            if opened.catalog.get(ObjectKey::resource(digest))
                != Some(&Record::Resource {
                    resource: resource.clone(),
                })
            {
                records.push(Record::Resource { resource });
            }
        }
        for (digest, resource) in resources {
            let local_id = first_local
                .get(&digest)
                .copied()
                .ok_or_else(|| JoinError::Invalid("resource has no local song".into()))?;
            let song = opened
                .manifest
                .songs
                .get(&local_id)
                .ok_or_else(|| JoinError::SourceUnavailable(local_id))?;
            let mut source = self
                .originals
                .open(self.root, &song.record.media_path)?
                .ok_or(JoinError::SourceUnavailable(local_id))?;
            ensure_uploaded(self.content, &resource, source.as_mut()).map_err(|error| {
                if error == StoreError::Invalid {
                    JoinError::SourceChanged(local_id)
                } else {
                    JoinError::Store(error)
                }
            })?;
            if opened.catalog.get(ObjectKey::resource(digest))
                != Some(&Record::Resource {
                    resource: resource.clone(),
                })
            {
                records.push(Record::Resource { resource });
            }
        }
        for record in &records {
            record
                .validate()
                .map_err(|_| JoinError::Invalid("invalid shared record".into()))?;
        }
        Ok(records)
    }
}
