//! Detect local layouts that cannot losslessly represent two shared identities
//! sharing one audio original.
//!
//! The local read model has unique constraints on normalized path and on an
//! available content hash. Two confirmed identities that both point at one
//! audio cannot be materialized as two available local rows without copying
//! the audio or merging the songs. Instead of doing either, callers retain the
//! original records and report this specific conflict.
use crate::application::object_store::presentation::resolve::declared_audio;
use crate::application::object_store::Catalog;
use crate::domain::entities::{Song, SongAvailability};
use crate::domain::ids::RelativeMediaPath;
use crate::domain::object_store::identity::{Audio, IdentityMap, Status};
use crate::domain::object_store::Digest;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// The local facts needed to decide whether a shared relation fits the
/// existing layout. `audio` is the currently observed local file declaration;
/// `shared_audio` is the shared catalog's declaration for the mapped song.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalSongLayout {
    pub local: Uuid,
    pub path: RelativeMediaPath,
    pub audio: Option<Audio>,
    pub shared: Option<Uuid>,
    pub shared_audio: Option<Audio>,
    pub available: bool,
}

impl LocalSongLayout {
    /// Build one layout entry from a local song, its confirmed mapping and the
    /// verified shared catalog. Unmapped songs remain valid local layouts.
    #[must_use]
    pub fn from_song(catalog: &Catalog, map: &IdentityMap, song: &Song) -> Self {
        let audio = song.blake3_hash().and_then(|hash| {
            hash.parse::<Digest>().ok().map(|digest| Audio {
                digest,
                byte_len: song.file_size().unwrap_or(0),
            })
        });
        let shared = map
            .by_local(song.id().as_uuid())
            .filter(|mapping| mapping.status == Status::Confirmed)
            .map(|mapping| mapping.shared);
        let shared_audio = shared.and_then(|id| declared_audio(catalog, id).ok());
        Self {
            local: song.id().as_uuid(),
            path: song.path().clone(),
            audio,
            shared,
            shared_audio,
            available: song.availability() == SongAvailability::Available,
        }
    }
}

/// A concrete layout relation that cannot be expressed without ambiguity.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LayoutConflict {
    #[error(
        "local path {path} would represent multiple songs (local {locals:?}, shared {shareds:?})"
    )]
    SharedPath {
        path: String,
        locals: Vec<Uuid>,
        shareds: Vec<Uuid>,
    },
    #[error(
        "audio {digest} ({byte_len} bytes) would be shared by multiple available local songs (local {locals:?}, shared {shareds:?})"
    )]
    SharedAudio {
        digest: Digest,
        byte_len: u64,
        locals: Vec<Uuid>,
        shareds: Vec<Uuid>,
    },
}

impl LayoutConflict {
    /// Whether this conflict blocks materializing `local`.
    #[must_use]
    pub fn involves(&self, local: Uuid) -> bool {
        match self {
            Self::SharedPath { locals, .. } | Self::SharedAudio { locals, .. } => {
                locals.contains(&local)
            }
        }
    }
}

/// Find every local layout relation that cannot be represented losslessly.
#[must_use]
pub fn layout_conflicts(_map: &IdentityMap, songs: &[LocalSongLayout]) -> Vec<LayoutConflict> {
    let mut conflicts = Vec::new();

    let mut paths: BTreeMap<String, Vec<&LocalSongLayout>> = BTreeMap::new();
    for song in songs {
        paths
            .entry(song.path.identity_key().to_owned())
            .or_default()
            .push(song);
    }
    for (path, group) in paths {
        if group.len() > 1 {
            let locals: BTreeSet<Uuid> = group.iter().map(|song| song.local).collect();
            let shareds: BTreeSet<Uuid> = group.iter().filter_map(|song| song.shared).collect();
            conflicts.push(LayoutConflict::SharedPath {
                path,
                locals: locals.into_iter().collect(),
                shareds: shareds.into_iter().collect(),
            });
        }
    }

    // Group every available claim on an audio original, whether observed
    // locally or declared by the mapped shared song. A single local song may
    // contribute both claims to the same digest without conflicting with
    // itself; two distinct local songs may not.
    let mut audios: BTreeMap<Digest, (u64, BTreeSet<Uuid>, BTreeSet<Uuid>)> = BTreeMap::new();
    for song in songs.iter().filter(|song| song.available) {
        if let Some(audio) = song.audio {
            let entry = audios
                .entry(audio.digest)
                .or_insert_with(|| (audio.byte_len, BTreeSet::new(), BTreeSet::new()));
            if entry.0 == 0 {
                entry.0 = audio.byte_len;
            }
            entry.1.insert(song.local);
            if let Some(shared) = song.shared {
                entry.2.insert(shared);
            }
        }
        if let Some(audio) = song.shared_audio {
            let entry = audios
                .entry(audio.digest)
                .or_insert_with(|| (audio.byte_len, BTreeSet::new(), BTreeSet::new()));
            if entry.0 == 0 {
                entry.0 = audio.byte_len;
            }
            entry.1.insert(song.local);
            if let Some(shared) = song.shared {
                entry.2.insert(shared);
            }
        }
    }
    for (digest, (byte_len, locals, shareds)) in audios {
        if locals.len() > 1 {
            conflicts.push(LayoutConflict::SharedAudio {
                digest,
                byte_len,
                locals: locals.into_iter().collect(),
                shareds: shareds.into_iter().collect(),
            });
        }
    }
    conflicts
}
