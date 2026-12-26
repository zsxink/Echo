//! Resolve shared song presentation strictly by song UUID.
//!
//! A shared audio digest may belong to several songs. Lyrics, cover art and
//! overlay values belong to one shared song identity, never to the audio path
//! or to a same-named `.lrc` sidecar. Every lookup here starts from the song
//! UUID (or the confirmed local-to-shared mapping) and validates the referenced
//! resource kind and audio ownership before returning anything.
use crate::application::object_store::{Catalog, ObjectKey};
use crate::domain::object_store::identity::{Audio, IdentityMap, Mapping, Status};
use crate::domain::object_store::{Digest, Kind, Record, ResourceKind};
use crate::error::Error;
use uuid::Uuid;

/// A validated lyrics or cover resource referenced by one song identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PresentationAsset {
    pub digest: Digest,
    pub byte_len: u64,
    pub kind: ResourceKind,
    pub mime: String,
}

/// Song-level or overlay-level display values. An overlay field of `None`
/// inherits the song value; `Some` replaces it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SongFields {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub lyrics: Option<Digest>,
    pub cover: Option<Digest>,
}

/// Effective values after overlay fallback, with both referenced assets
/// resolved and validated.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EffectiveFields {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub lyrics: Option<Digest>,
    pub cover: Option<Digest>,
    pub lyrics_asset: Option<PresentationAsset>,
    pub cover_asset: Option<PresentationAsset>,
}

/// Presentation of one shared song identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharedPresentation {
    pub song_id: Uuid,
    pub audio: Audio,
    pub song: SongFields,
    pub overlay: Option<SongFields>,
    pub effective: EffectiveFields,
}

/// Presentation resolved through a confirmed local mapping. `mapping.audio`
/// records the audio evidence captured when the mapping was confirmed; it can
/// legitimately differ from `shared.audio` after an explicit remote replace of
/// only this song.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocalPresentation {
    pub local: Uuid,
    pub mapping: Mapping,
    pub shared: SharedPresentation,
}

/// Specific reasons presentation cannot be resolved or applied safely.
#[derive(Debug, thiserror::Error)]
pub enum PresentationError {
    #[error("shared song {shared} is not present in the verified catalog")]
    MissingSharedSong { shared: Uuid },
    #[error("local song {local} has no shared identity mapping")]
    MissingMapping { local: Uuid },
    #[error("local song {local} mapping to {shared} is not confirmed ({status:?})")]
    UnconfirmedMapping {
        local: Uuid,
        shared: Uuid,
        status: Status,
    },
    #[error("shared song {shared} audio {declared:?} is not backed by its audio resource")]
    AudioResourceMismatch {
        shared: Uuid,
        declared: Audio,
        actual: Option<Audio>,
    },
    #[error("resource {digest} ({expected:?}) is missing from the verified catalog")]
    MissingResource {
        digest: Digest,
        expected: ResourceKind,
    },
    #[error("resource {digest} has kind {actual:?}, expected {expected:?}")]
    ResourceKindMismatch {
        digest: Digest,
        expected: ResourceKind,
        actual: ResourceKind,
    },
    #[error("shared song {shared} references audio resource {digest} without owning it")]
    AudioOwnerMismatch { shared: Uuid, digest: Digest },
    #[error("local song {local} is not present in the library")]
    MissingLocalSong { local: Uuid },
    #[error("local song {local} belongs to a different library root")]
    LocalRootMismatch { local: Uuid },
    #[error("local song {local} is pending deletion")]
    LocalSongPendingDelete { local: Uuid },
    #[error("presentation layout cannot represent the shared identity safely: {0}")]
    Layout(#[from] crate::application::object_store::presentation::LayoutConflict),
    #[error("asset {digest} ({purpose}) is missing from the library directory")]
    MissingAsset {
        digest: Digest,
        purpose: &'static str,
    },
    #[error("asset {digest} ({purpose}) has {actual} bytes, declaration requires {expected}")]
    AssetLengthMismatch {
        digest: Digest,
        purpose: &'static str,
        expected: u64,
        actual: u64,
    },
    #[error("asset {digest} ({purpose}) is invalid: {reason}")]
    InvalidAsset {
        digest: Digest,
        purpose: &'static str,
        reason: String,
    },
    #[error("local original cleanup is blocked: {blockers:?}")]
    CleanupBlocked {
        blockers: Vec<crate::application::object_store::presentation::CleanupBlocker>,
    },
    #[error("local original {path} does not match its declaration")]
    CleanupContentMismatch {
        path: String,
        expected: Audio,
        actual_len: u64,
        actual_digest: Option<String>,
    },
    #[error(transparent)]
    Core(#[from] Error),
}

impl PresentationError {
    /// Classify this failure through the shared Core error vocabulary while
    /// keeping the specific presentation reason in the message.
    #[must_use]
    pub fn into_core(self) -> Error {
        match self {
            Self::MissingMapping { .. }
            | Self::UnconfirmedMapping { .. }
            | Self::MissingLocalSong { .. }
            | Self::LocalRootMismatch { .. }
            | Self::LocalSongPendingDelete { .. }
            | Self::MissingAsset { .. } => {
                Error::unavailable("song presentation", self.to_string())
            }
            Self::Core(error) => error,
            _ => Error::conflict(self.to_string()),
        }
    }
}

impl From<PresentationError> for Error {
    fn from(value: PresentationError) -> Self {
        value.into_core()
    }
}

fn validate_audio(
    catalog: &Catalog,
    shared: Uuid,
    digest: Digest,
) -> Result<Audio, PresentationError> {
    let Some(Record::Resource { resource }) = catalog.get(ObjectKey::resource(digest)) else {
        return Err(PresentationError::MissingResource {
            digest,
            expected: ResourceKind::Audio,
        });
    };
    if resource.kind != ResourceKind::Audio {
        return Err(PresentationError::ResourceKindMismatch {
            digest,
            expected: ResourceKind::Audio,
            actual: resource.kind,
        });
    }
    if resource.digest != digest {
        return Err(PresentationError::AudioResourceMismatch {
            shared,
            declared: Audio {
                digest,
                byte_len: resource.byte_len,
            },
            actual: Some(Audio {
                digest: resource.digest,
                byte_len: resource.byte_len,
            }),
        });
    }
    if resource.songs.binary_search(&shared).is_err() {
        return Err(PresentationError::AudioOwnerMismatch { shared, digest });
    }
    Ok(Audio {
        digest: resource.digest,
        byte_len: resource.byte_len,
    })
}

/// Read the validated audio declaration of one shared song without resolving
/// its sidecar presentation.
///
/// # Errors
/// Returns `MissingSharedSong` when the song does not exist and a specific
/// conflict when its audio resource is missing, wrong-kind or not owned by it.
pub fn declared_audio(catalog: &Catalog, shared: Uuid) -> Result<Audio, PresentationError> {
    let Some(Record::Song { song_id, audio, .. }) =
        catalog.get(ObjectKey::uuid(Kind::Song, shared))
    else {
        return Err(PresentationError::MissingSharedSong { shared });
    };
    if *song_id != shared {
        return Err(PresentationError::MissingSharedSong { shared });
    }
    validate_audio(catalog, shared, *audio)
}

fn asset(
    catalog: &Catalog,
    digest: Digest,
    expected: ResourceKind,
) -> Result<PresentationAsset, PresentationError> {
    let Some(Record::Resource { resource }) = catalog.get(ObjectKey::resource(digest)) else {
        return Err(PresentationError::MissingResource { digest, expected });
    };
    if resource.kind != expected {
        return Err(PresentationError::ResourceKindMismatch {
            digest,
            expected,
            actual: resource.kind,
        });
    }
    Ok(PresentationAsset {
        digest: resource.digest,
        byte_len: resource.byte_len,
        kind: resource.kind,
        mime: resource.mime.clone(),
    })
}

/// Resolve the effective presentation of one shared song identity.
///
/// # Errors
/// Missing songs, audio-resource mismatches and missing or wrong-kind lyrics
/// and image resources return a specific conflict. The function never falls
/// back to a local path or a same-named sidecar file.
pub fn resolve_shared(
    catalog: &Catalog,
    shared: Uuid,
) -> Result<SharedPresentation, PresentationError> {
    let Some(Record::Song {
        song_id,
        audio,
        title,
        artist,
        album,
        lyrics,
        cover,
        ..
    }) = catalog.get(ObjectKey::uuid(Kind::Song, shared))
    else {
        return Err(PresentationError::MissingSharedSong { shared });
    };
    if *song_id != shared {
        return Err(PresentationError::MissingSharedSong { shared });
    }
    let audio = validate_audio(catalog, shared, *audio)?;
    let song = SongFields {
        title: title.clone(),
        artist: artist.clone(),
        album: album.clone(),
        lyrics: *lyrics,
        cover: *cover,
    };
    let overlay = match catalog.get(ObjectKey::uuid(Kind::Overlay, shared)) {
        Some(Record::Overlay {
            song_id,
            title,
            artist,
            album,
            lyrics,
            cover,
        }) => {
            if *song_id != shared {
                return Err(PresentationError::MissingSharedSong { shared });
            }
            Some(SongFields {
                title: title.clone(),
                artist: artist.clone(),
                album: album.clone(),
                lyrics: *lyrics,
                cover: *cover,
            })
        }
        Some(_) => return Err(PresentationError::MissingSharedSong { shared }),
        None => None,
    };
    let effective_lyrics = overlay
        .as_ref()
        .and_then(|value| value.lyrics)
        .or(song.lyrics);
    let effective_cover = overlay
        .as_ref()
        .and_then(|value| value.cover)
        .or(song.cover);
    let effective = EffectiveFields {
        title: overlay
            .as_ref()
            .and_then(|value| value.title.clone())
            .or_else(|| song.title.clone()),
        artist: overlay
            .as_ref()
            .and_then(|value| value.artist.clone())
            .or_else(|| song.artist.clone()),
        album: overlay
            .as_ref()
            .and_then(|value| value.album.clone())
            .or_else(|| song.album.clone()),
        lyrics: effective_lyrics,
        cover: effective_cover,
        lyrics_asset: effective_lyrics
            .map(|digest| asset(catalog, digest, ResourceKind::Lyrics))
            .transpose()?,
        cover_asset: effective_cover
            .map(|digest| asset(catalog, digest, ResourceKind::Image))
            .transpose()?,
    };
    Ok(SharedPresentation {
        song_id: shared,
        audio,
        song,
        overlay,
        effective,
    })
}

/// Resolve one local song through its confirmed mapping.
///
/// # Errors
/// Unmapped, tentative, retired or missing shared identities fail closed.
pub fn resolve_local(
    catalog: &Catalog,
    map: &IdentityMap,
    local: Uuid,
) -> Result<LocalPresentation, PresentationError> {
    let mapping = map
        .by_local(local)
        .ok_or(PresentationError::MissingMapping { local })?;
    if mapping.status != Status::Confirmed {
        return Err(PresentationError::UnconfirmedMapping {
            local,
            shared: mapping.shared,
            status: mapping.status,
        });
    }
    let shared = resolve_shared(catalog, mapping.shared)?;
    Ok(LocalPresentation {
        local,
        mapping: *mapping,
        shared,
    })
}
