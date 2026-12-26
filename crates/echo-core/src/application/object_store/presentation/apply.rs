//! Materialize one shared song identity's presentation into its local song.
//!
//! Validation happens before any durable write: the local layout must be able
//! to represent the relation, the shared mapping must be confirmed, and every
//! referenced lyrics/cover asset must exist and match its declaration. Only
//! then are the overlay values and cover reference applied. The audio file is
//! never read, copied, rewritten or tagged here.
use crate::application::object_store::presentation::layout::{layout_conflicts, LocalSongLayout};
use crate::application::object_store::presentation::resolve::{
    resolve_local, PresentationError, SharedPresentation,
};
use crate::application::object_store::Catalog;
use crate::application::overlay::SaveSongOverlay;
use crate::application::ports::{
    ControlPlanePort, CoverAssetRef, CoverCache, DeviceIdProvider, LyricsParser,
    SongOverrideValues, SongRepository, TxAccess, UnitOfWork,
};
use crate::domain::ids::{LibraryRootId, SongId};
use crate::domain::object_store::identity::{Audio, IdentityMap};
use crate::error::Error;

/// Result of applying one shared song's presentation locally.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppliedPresentation {
    pub local: SongId,
    pub shared: SharedPresentation,
    pub mapping_audio: Audio,
    pub cover_key: Option<String>,
}

/// Applies shared presentation to local read-model rows without touching audio.
pub struct PresentationApplier<'a> {
    pub control: &'a dyn ControlPlanePort,
    pub songs: &'a dyn SongRepository,
    pub unit: &'a dyn UnitOfWork,
    pub parser: &'a dyn LyricsParser,
    pub cover_cache: &'a dyn CoverCache,
    pub device: &'a dyn DeviceIdProvider,
    pub root: LibraryRootId,
}

impl PresentationApplier<'_> {
    /// Apply the effective overlay, lyrics and cover of the local song's
    /// confirmed shared identity.
    ///
    /// # Errors
    /// Returns a specific conflict for an unmapped/unconfirmed identity, a
    /// layout that cannot represent shared audio, or a missing/invalid asset.
    /// Durable and projection failures propagate unchanged.
    pub fn apply(
        &self,
        catalog: &Catalog,
        map: &IdentityMap,
        local: SongId,
    ) -> Result<AppliedPresentation, Error> {
        self.apply_inner(catalog, map, local).map_err(Error::from)
    }

    fn apply_inner(
        &self,
        catalog: &Catalog,
        map: &IdentityMap,
        local: SongId,
    ) -> Result<AppliedPresentation, PresentationError> {
        let song = self
            .songs
            .by_id(local)?
            .ok_or(PresentationError::MissingLocalSong {
                local: local.as_uuid(),
            })?;
        if song.root() != self.root {
            return Err(PresentationError::LocalRootMismatch {
                local: local.as_uuid(),
            });
        }
        if !song.availability().is_visible() {
            return Err(PresentationError::LocalSongPendingDelete {
                local: local.as_uuid(),
            });
        }
        let resolved = resolve_local(catalog, map, local.as_uuid())?;
        let layouts: Vec<LocalSongLayout> = self
            .songs
            .all_in_root(self.root)?
            .iter()
            .map(|entry| LocalSongLayout::from_song(catalog, map, entry))
            .collect();
        if let Some(conflict) = layout_conflicts(map, &layouts)
            .into_iter()
            .find(|conflict| conflict.involves(local.as_uuid()))
        {
            return Err(PresentationError::Layout(conflict));
        }

        let durable = self.control.durability().ok_or_else(|| {
            Error::unavailable("presentation", "directory adapter is not configured")
        })?;
        let lyrics_text = resolved
            .shared
            .effective
            .lyrics_asset
            .as_ref()
            .map(|asset| read_lyrics(durable, self.root, asset))
            .transpose()?;
        let cover = resolved
            .shared
            .effective
            .cover_asset
            .as_ref()
            .map(|asset| {
                let bytes = durable
                    .read_asset(self.root, &asset.digest.to_string())?
                    .ok_or(PresentationError::MissingAsset {
                        digest: asset.digest,
                        purpose: "cover",
                    })?;
                if u64::try_from(bytes.len()).ok() != Some(asset.byte_len) {
                    return Err(PresentationError::AssetLengthMismatch {
                        digest: asset.digest,
                        purpose: "cover",
                        expected: asset.byte_len,
                        actual: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                    });
                }
                crate::application::validate_cover(&bytes, &asset.mime).map_err(|error| {
                    PresentationError::InvalidAsset {
                        digest: asset.digest,
                        purpose: "cover",
                        reason: error.to_string(),
                    }
                })?;
                let key = self.cover_cache.put(&bytes, &asset.mime)?;
                Ok::<_, PresentationError>(CoverAssetRef {
                    content_hash: asset.digest.to_string(),
                    mime: asset.mime.clone(),
                    asset_key: key,
                })
            })
            .transpose()?;

        let values = SongOverrideValues {
            title: resolved.shared.effective.title.clone(),
            artist: resolved.shared.effective.artist.clone(),
            album: resolved.shared.effective.album.clone(),
            lyrics_text,
        };
        SaveSongOverlay {
            control: self.control,
            songs: self.songs,
            unit: self.unit,
            parser: self.parser,
            device: self.device.current_device_id(),
        }
        .execute(self.root, local, &values)?;

        if let Some(cover) = &cover {
            let cover = cover.clone();
            self.unit.with_tx(Box::new(move |tx: &mut dyn TxAccess| {
                tx.attach_cover(local, &cover)
            }))?;
        }
        Ok(AppliedPresentation {
            local,
            shared: resolved.shared,
            mapping_audio: resolved.mapping.audio,
            cover_key: cover.map(|cover| cover.asset_key),
        })
    }
}

fn read_lyrics(
    durable: &dyn crate::application::ports::LibraryDurabilityPort,
    root: LibraryRootId,
    asset: &crate::application::object_store::presentation::resolve::PresentationAsset,
) -> Result<String, PresentationError> {
    let bytes = durable.read_asset(root, &asset.digest.to_string())?.ok_or(
        PresentationError::MissingAsset {
            digest: asset.digest,
            purpose: "lyrics",
        },
    )?;
    if u64::try_from(bytes.len()).ok() != Some(asset.byte_len) {
        return Err(PresentationError::AssetLengthMismatch {
            digest: asset.digest,
            purpose: "lyrics",
            expected: asset.byte_len,
            actual: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        });
    }
    String::from_utf8(bytes).map_err(|error| PresentationError::InvalidAsset {
        digest: asset.digest,
        purpose: "lyrics",
        reason: error.to_string(),
    })
}
