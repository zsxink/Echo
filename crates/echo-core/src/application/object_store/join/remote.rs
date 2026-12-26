//! Read-only summary of the verified remote catalog used by join, restore,
//! initial-scope and repair inspection. No history pages are consulted.
use super::JoinError;
use crate::application::object_store::Catalog;
use crate::domain::object_store::identity::Audio;
use crate::domain::object_store::{Digest, Head, Kind, Record, Resource, ResourceKind};
use crate::RelativeMediaPath;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct RemoteSong {
    pub audio: Audio,
    pub path: RelativeMediaPath,
    pub added_at: u64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RemoteManifest {
    pub head: Head,
    pub token: String,
    pub songs: BTreeMap<Uuid, RemoteSong>,
    pub resources: BTreeMap<Digest, Resource>,
    pub tombstones: BTreeSet<Uuid>,
}

impl RemoteManifest {
    pub fn read(catalog: &Catalog) -> Result<Self, JoinError> {
        let snapshot = catalog.snapshot();
        let mut resources = BTreeMap::new();
        let mut audio_by_song: BTreeMap<Uuid, Audio> = BTreeMap::new();
        let mut tombstones = BTreeSet::new();
        for record in catalog.records() {
            match record {
                Record::Resource { resource } => {
                    if resources
                        .insert(resource.digest, resource.clone())
                        .is_some()
                    {
                        return Err(JoinError::Invalid(
                            "duplicate resource digest in remote catalog".into(),
                        ));
                    }
                    if resource.kind == ResourceKind::Audio {
                        let audio = Audio {
                            digest: resource.digest,
                            byte_len: resource.byte_len,
                        };
                        for &song in &resource.songs {
                            if audio_by_song.insert(song, audio).is_some() {
                                return Err(JoinError::Invalid(
                                    "song belongs to multiple audio resources".into(),
                                ));
                            }
                        }
                    }
                }
                Record::Tombstone {
                    target: Kind::Song,
                    object_id,
                    ..
                } => {
                    tombstones.insert(*object_id);
                }
                _ => (),
            }
        }
        let mut songs = BTreeMap::new();
        for record in catalog.records() {
            if let Record::Song {
                song_id,
                path,
                added_at,
                title,
                artist,
                album,
                ..
            } = record
            {
                let audio = audio_by_song.get(song_id).copied().ok_or_else(|| {
                    JoinError::Invalid("remote song has no audio resource".into())
                })?;
                songs.insert(
                    *song_id,
                    RemoteSong {
                        audio,
                        path: path.clone(),
                        added_at: *added_at,
                        title: title.clone(),
                        artist: artist.clone(),
                        album: album.clone(),
                    },
                );
            }
        }
        if songs.keys().any(|id| tombstones.contains(id)) {
            return Err(JoinError::Invalid(
                "remote catalog has both live song and tombstone".into(),
            ));
        }
        Ok(Self {
            head: snapshot.head.clone(),
            token: snapshot.token.clone(),
            songs,
            resources,
            tombstones,
        })
    }

    #[must_use]
    pub const fn complete(&self) -> bool {
        self.head.initial_publish.complete
    }
}
