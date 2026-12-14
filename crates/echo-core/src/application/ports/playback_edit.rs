//! Serialized recording of qualified listens and their private event identities.
use super::ControlPlanePort;
use crate::domain::ids::{LibraryRootId, PlaybackSessionId, SongId};
use crate::domain::library::DeviceId;
use crate::error::Error;

/// One qualified listen the caller wants saved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlaybackRecordRequest {
    pub session: PlaybackSessionId,
    pub song: SongId,
    /// The caller's already-persisted intent time. Replanning a retry must
    /// reuse it so the frozen payload stays identical.
    pub qualified_at: u64,
}

pub trait PlaybackEditPort: Send + Sync {
    /// Save a batch of stable events and their absolute device buckets before
    /// projection, in one directory commit and one projection.
    ///
    /// Every entry must name a distinct song: a batch carries at most one
    /// mutation per object, so a caller with two listens of the same song sends
    /// two batches. Returns one flag per entry, in input order; `false` means
    /// that session was already recorded or its song is not visible, so nothing
    /// was committed for it.
    ///
    /// # Errors
    /// Rejects a repeated song and propagates directory and projection failures.
    /// A failed call may still have committed part of the batch durably; a retry
    /// with the same sessions is idempotent.
    fn record_library_playbacks(
        &self,
        control: &dyn ControlPlanePort,
        root: LibraryRootId,
        device: DeviceId,
        entries: &[PlaybackRecordRequest],
    ) -> Result<Vec<bool>, Error>;
}
