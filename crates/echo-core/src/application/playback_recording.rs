//! Qualified playback events are committed to the music library before their
//! absolute per-device buckets are projected. Repeating a session cannot count twice.

use crate::application::ports::{
    ControlPlanePort, PlaybackRecordRequest, SongRepository, UnitOfWork,
};
use crate::domain::ids::{LibraryRootId, PlaybackSessionId, SongId};
use crate::domain::library::DeviceId;
use crate::error::Error;

/// Record one qualified listen through the adapter's serialized directory-first
/// planning boundary.
/// # Errors
/// Missing adapters, directory failures and saved-pending projection propagate.
pub fn record_qualified_playback(
    control: &dyn ControlPlanePort,
    songs: &dyn SongRepository,
    unit: &dyn UnitOfWork,
    device: DeviceId,
    session: PlaybackSessionId,
    song: SongId,
    qualified_at: u64,
) -> Result<bool, Error> {
    let Some(current) = songs.by_id(song)? else {
        return Ok(false);
    };
    if !current.availability().is_visible() {
        return Ok(false);
    }
    record_qualified_playbacks(
        control,
        unit,
        device,
        current.root(),
        &[PlaybackRecordRequest {
            session,
            song,
            qualified_at,
        }],
    )
    .map(|counted| counted.into_iter().all(|counted| counted))
}

/// Record a batch of qualified listens in one directory commit and one
/// projection.
///
/// Every entry must name a distinct song; a caller with two listens of the same
/// song sends two batches. Returns one flag per entry, in input order.
/// # Errors
/// A repeated song, missing adapters, directory failures and saved-pending
/// projection propagate. A failed call may still have committed part of the
/// batch durably; retrying the same sessions is idempotent.
pub fn record_qualified_playbacks(
    control: &dyn ControlPlanePort,
    unit: &dyn UnitOfWork,
    device: DeviceId,
    root: LibraryRootId,
    entries: &[PlaybackRecordRequest],
) -> Result<Vec<bool>, Error> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    unit.playback_edits()
        .ok_or_else(|| Error::unavailable("playback", "ordered adapter missing"))?
        .record_library_playbacks(control, root, device, entries)
}
