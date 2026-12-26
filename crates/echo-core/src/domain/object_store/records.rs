//! Type-separated shared records. Independent local roots, paths, counters,
//! private history and playback queues never participate in their identity.
use crate::domain::library::durability::ArtistCoverState;
use crate::domain::text::validate_playlist_name;
use crate::RelativeMediaPath;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{bounded, check, ids, Digest, ProtocolError, Resource, Result, MAX_RECORD_BYTES};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialOrd, PartialEq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Song,
    Favorite,
    Playlist,
    Member,
    Overlay,
    ArtistCover,
    Statistics,
    Tombstone,
    Resource,
}

/// Absence of an artist record is distinct from an explicit clear.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "action", deny_unknown_fields)]
pub enum Cover {
    Set { image: Digest },
    Clear {},
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counter {
    pub writer_id: Uuid,
    pub count: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", deny_unknown_fields)]
pub enum Record {
    Song {
        song_id: Uuid,
        audio: Digest,
        /// A logical path relative to media/, never a local file location.
        path: RelativeMediaPath,
        added_at: u64,
        title: Option<String>,
        artist: Option<String>,
        album: Option<String>,
        lyrics: Option<Digest>,
        cover: Option<Digest>,
    },
    Favorite {
        song_id: Uuid,
        liked: bool,
    },
    Playlist {
        playlist_id: Uuid,
        name: String,
        created_at: Option<u64>,
        cover: Option<Digest>,
    },
    Member {
        member_id: Uuid,
        playlist_id: Uuid,
        song_id: Uuid,
        append_key: u64,
        writer_id: Uuid,
        added_at: Option<u64>,
    },
    Overlay {
        song_id: Uuid,
        title: Option<String>,
        artist: Option<String>,
        album: Option<String>,
        lyrics: Option<Digest>,
        cover: Option<Digest>,
    },
    ArtistCover {
        library_id: Uuid,
        artist_key: String,
        cover: Cover,
    },
    Statistics {
        song_id: Uuid,
        counters: Vec<Counter>,
    },
    Tombstone {
        target: Kind,
        object_id: Uuid,
        writer_id: Uuid,
        deleted_version: u64,
    },
    Resource {
        resource: Resource,
    },
}

impl Record {
    #[must_use]
    pub const fn kind(&self) -> Kind {
        match self {
            Self::Song { .. } => Kind::Song,
            Self::Favorite { .. } => Kind::Favorite,
            Self::Playlist { .. } => Kind::Playlist,
            Self::Member { .. } => Kind::Member,
            Self::Overlay { .. } => Kind::Overlay,
            Self::ArtistCover { .. } => Kind::ArtistCover,
            Self::Statistics { .. } => Kind::Statistics,
            Self::Tombstone { .. } => Kind::Tombstone,
            Self::Resource { .. } => Kind::Resource,
        }
    }

    /// Stable range key within the type index. Separate statistics for a song
    /// remain in one record, regardless of the number or order of writers.
    #[must_use]
    pub fn key(&self) -> Digest {
        match self {
            Self::Song { song_id, .. }
            | Self::Favorite { song_id, .. }
            | Self::Overlay { song_id, .. }
            | Self::Statistics { song_id, .. } => Digest::of(song_id.as_bytes()),
            Self::Playlist { playlist_id, .. } => Digest::of(playlist_id.as_bytes()),
            Self::Member { member_id, .. } => Digest::of(member_id.as_bytes()),
            Self::ArtistCover {
                library_id,
                artist_key,
                ..
            } => {
                let mut h = blake3::Hasher::new();
                h.update(library_id.as_bytes());
                h.update(artist_key.as_bytes());
                Digest(*h.finalize().as_bytes())
            }
            Self::Tombstone {
                target, object_id, ..
            } => {
                let mut h = blake3::Hasher::new();
                h.update(object_id.as_bytes());
                h.update(&[match target {
                    Kind::Song => 1,
                    Kind::Favorite => 2,
                    Kind::Playlist => 3,
                    Kind::Member => 4,
                    Kind::Overlay => 5,
                    Kind::Statistics => 6,
                    _ => 0,
                }]);
                Digest(*h.finalize().as_bytes())
            }
            Self::Resource { resource } => resource.digest,
        }
    }

    /// # Errors
    /// Rejects invalid or ambiguous identities and oversized records.
    pub fn validate(&self) -> Result<()> {
        bounded(
            serde_json::to_vec(self)
                .map_err(|_| ProtocolError::Encoding)?
                .len(),
            MAX_RECORD_BYTES,
        )?;
        match self {
            Self::Song { song_id, path, .. } => {
                ids(&[*song_id])?;
                let path = path.normalized();
                check(
                    path.len() <= 4096
                        && !path.contains(':')
                        && !path.chars().any(char::is_control),
                    ProtocolError::Record,
                )
            }
            Self::Favorite { song_id, .. } | Self::Overlay { song_id, .. } => ids(&[*song_id]),
            Self::Playlist {
                playlist_id, name, ..
            } => {
                ids(&[*playlist_id])?;
                validate_playlist_name(name).map_err(|_| ProtocolError::Record)
            }
            Self::Member {
                member_id,
                playlist_id,
                song_id,
                writer_id,
                ..
            } => ids(&[*member_id, *playlist_id, *song_id, *writer_id]),
            Self::ArtistCover {
                library_id,
                artist_key,
                ..
            } => {
                ids(&[*library_id])?;
                ArtistCoverState::validate_artist_key(artist_key).map_err(|_| ProtocolError::Record)
            }
            Self::Statistics { song_id, counters } => {
                ids(&[*song_id])?;
                check(
                    !counters.is_empty()
                        && counters.iter().all(|c| !c.writer_id.is_nil())
                        && counters.windows(2).all(|w| w[0].writer_id < w[1].writer_id)
                        && counters
                            .iter()
                            .try_fold(0u64, |total, c| total.checked_add(c.count))
                            .is_some(),
                    ProtocolError::Record,
                )
            }
            Self::Tombstone {
                object_id,
                writer_id,
                deleted_version,
                target,
            } => {
                ids(&[*object_id, *writer_id])?;
                check(
                    *deleted_version > 0
                        && !matches!(target, Kind::Resource | Kind::Tombstone | Kind::ArtistCover),
                    ProtocolError::Record,
                )
            }
            Self::Resource { resource } => resource.validate(),
        }
    }
}
