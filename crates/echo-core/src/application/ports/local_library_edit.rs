//! Serialized local edits freeze their planned facts before directory commit.
use super::ControlPlanePort;
use crate::domain::ids::{LibraryRootId, PlaylistId, SongId};
use crate::domain::library::DeviceId;
use crate::error::Error;

/// The complete user-edited overlay values of one song. `None` clears that
/// field; applying an overlay never copies or modifies the audio file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SongOverrideValues {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub lyrics_text: Option<String>,
}

pub trait LocalLibraryEditPort: Send + Sync {
    /// Remove a stable member and freeze the remaining playlist in one operation.
    fn remove_library_member(
        &self,
        control: &dyn ControlPlanePort,
        root: LibraryRootId,
        playlist: PlaylistId,
        song: SongId,
        device: DeviceId,
    ) -> Result<(), Error>;

    /// Append once per target, freezing member identities and complete snapshots.
    fn append_library_members(
        &self,
        control: &dyn ControlPlanePort,
        root: LibraryRootId,
        song: SongId,
        targets: &[PlaylistId],
        device: DeviceId,
    ) -> Result<(), Error>;

    /// Save the playlist and all known membership tombstones as one operation.
    fn delete_library_playlist(
        &self,
        control: &dyn ControlPlanePort,
        root: LibraryRootId,
        id: PlaylistId,
        device: DeviceId,
    ) -> Result<(), Error>;

    /// Freeze an explicit favorite value before updating its read model.
    fn set_library_favorite(
        &self,
        control: &dyn ControlPlanePort,
        root: LibraryRootId,
        song: SongId,
        favorite: bool,
        device: DeviceId,
    ) -> Result<(), Error>;

    /// Plan without committing SQL, save the immutable operation, then catch up
    /// the complete directory chain. Never report success for SQL alone.
    /// Returns the persisted playlist identity: when the same unique name was
    /// already saved in the directory, that saved creation is completed and
    /// its identity returned instead of minting a second one.
    fn create_library_playlist(
        &self,
        control: &dyn ControlPlanePort,
        root: LibraryRootId,
        id: PlaylistId,
        name: &str,
        device: DeviceId,
    ) -> Result<PlaylistId, Error>;

    /// Preserve the original playlist facts while freezing a renamed snapshot.
    fn rename_library_playlist(
        &self,
        control: &dyn ControlPlanePort,
        root: LibraryRootId,
        id: PlaylistId,
        name: &str,
        device: DeviceId,
    ) -> Result<(), Error>;
}

/// Freeze a song's complete display/lyrics override before projection.
///
/// This is deliberately separate from [`LocalLibraryEditPort`]: overlay edits
/// are a distinct caller capability, and keeping the playlist/favorite surface
/// within the six-method port limit avoids a god port.
pub trait SongOverrideEditPort: Send + Sync {
    /// Freeze the song's complete override snapshot before updating its read
    /// model. Implementations without override storage refuse explicitly.
    fn save_library_override(
        &self,
        _control: &dyn ControlPlanePort,
        _root: LibraryRootId,
        _song: SongId,
        _values: &SongOverrideValues,
        _device: DeviceId,
    ) -> Result<(), Error> {
        Err(Error::unavailable(
            "song override",
            "ordered override edit adapter is not configured",
        ))
    }
}
