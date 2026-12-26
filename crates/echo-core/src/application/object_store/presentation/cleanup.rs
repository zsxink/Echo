//! Guard explicit cleanup of a local audio original.
//!
//! The last reference must be released before an original can be removed:
//! shared songs, local song rows, playback, pending edits, recorded conflicts
//! and recovery operations all keep the bytes alive. When cleanup is finally
//! allowed, the actual file must still match the declared digest and length;
//! a mismatched file is preserved as a conflict, never silently removed.
use crate::application::object_store::presentation::change::audio_owners;
use crate::application::object_store::presentation::resolve::PresentationError;
use crate::application::object_store::Catalog;
use crate::application::ports::{ContentHasher, LibraryFileSystem};
use crate::domain::entities::Song;
use crate::domain::ids::{LibraryRootId, OperationId, RelativeMediaPath, SongId};
use crate::domain::object_store::identity::Audio;
use uuid::Uuid;

/// One thing that still references the original.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, thiserror::Error)]
pub enum CleanupBlocker {
    #[error("shared song {0} still references the original")]
    SharedSong(Uuid),
    #[error("local song {0} still references the original")]
    LocalSong(SongId),
    #[error("playback of song {0} still references the original")]
    Playback(SongId),
    #[error("pending edit {0} still references the original")]
    PendingEdit(OperationId),
    #[error("recorded conflict {0} still references the original")]
    Conflict(Uuid),
    #[error("recovery operation {0} still references the original")]
    Recovery(OperationId),
}

/// Complete set of live references to one local audio original.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OriginalReferences {
    pub shared_songs: std::collections::BTreeSet<Uuid>,
    pub local_songs: std::collections::BTreeSet<SongId>,
    pub playback: std::collections::BTreeSet<SongId>,
    pub pending_edits: std::collections::BTreeSet<OperationId>,
    pub conflicts: std::collections::BTreeSet<Uuid>,
    pub recovery: std::collections::BTreeSet<OperationId>,
}

impl OriginalReferences {
    /// Collect every shared song that owns `audio`.
    #[must_use]
    pub fn for_audio(catalog: &Catalog, audio: Audio) -> Self {
        Self {
            shared_songs: audio_owners(catalog, audio.digest).into_iter().collect(),
            ..Self::default()
        }
    }

    /// Add a local song row only when its recorded file declaration matches
    /// the original. A row for another file never protects this original.
    #[must_use]
    pub fn with_local_song(mut self, song: &Song, audio: Audio) -> Self {
        if song_references_audio(song, audio) {
            self.local_songs.insert(song.id());
        }
        self
    }

    /// Add every local song row whose recorded file declaration matches.
    #[must_use]
    pub fn with_local_songs(mut self, songs: &[Song], audio: Audio) -> Self {
        for song in songs {
            if song_references_audio(song, audio) {
                self.local_songs.insert(song.id());
            }
        }
        self
    }

    #[must_use]
    pub fn with_playback(mut self, song: SongId) -> Self {
        self.playback.insert(song);
        self
    }

    #[must_use]
    pub fn with_pending_edit(mut self, operation: OperationId) -> Self {
        self.pending_edits.insert(operation);
        self
    }

    #[must_use]
    pub fn with_conflict(mut self, conflict: Uuid) -> Self {
        self.conflicts.insert(conflict);
        self
    }

    #[must_use]
    pub fn with_recovery(mut self, operation: OperationId) -> Self {
        self.recovery.insert(operation);
        self
    }

    /// Every remaining reference in a deterministic order.
    #[must_use]
    pub fn blockers(&self) -> Vec<CleanupBlocker> {
        let mut blockers = Vec::new();
        blockers.extend(
            self.shared_songs
                .iter()
                .copied()
                .map(CleanupBlocker::SharedSong),
        );
        blockers.extend(
            self.local_songs
                .iter()
                .copied()
                .map(CleanupBlocker::LocalSong),
        );
        blockers.extend(self.playback.iter().copied().map(CleanupBlocker::Playback));
        blockers.extend(
            self.pending_edits
                .iter()
                .copied()
                .map(CleanupBlocker::PendingEdit),
        );
        blockers.extend(self.conflicts.iter().copied().map(CleanupBlocker::Conflict));
        blockers.extend(self.recovery.iter().copied().map(CleanupBlocker::Recovery));
        blockers
    }

    /// True only when no live reference remains.
    #[must_use]
    pub fn can_clean(&self) -> bool {
        self.shared_songs.is_empty()
            && self.local_songs.is_empty()
            && self.playback.is_empty()
            && self.pending_edits.is_empty()
            && self.conflicts.is_empty()
            && self.recovery.is_empty()
    }

    /// Fail with the exact remaining blockers unless cleanup is allowed.
    ///
    /// # Errors
    /// Returns `CleanupBlocked` with every remaining reference.
    pub fn require_clean(&self) -> Result<(), PresentationError> {
        let blockers = self.blockers();
        if blockers.is_empty() {
            Ok(())
        } else {
            Err(PresentationError::CleanupBlocked { blockers })
        }
    }
}

/// Whether a local song row's recorded file declaration points at `audio`.
#[must_use]
pub fn song_references_audio(song: &Song, audio: Audio) -> bool {
    let digest = audio.digest.to_string();
    song.blake3_hash() == Some(digest.as_str())
        && song.file_size().is_none_or(|size| size == audio.byte_len)
}

/// Result of an explicit local-original cleanup attempt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanupOutcome {
    Removed,
    AlreadyAbsent,
}

/// Explicitly remove one local original only after every reference is gone.
///
/// # Errors
/// Returns the specific blockers while any reference remains, preserves bytes
/// whose length or digest differs from the declaration, and propagates
/// filesystem failures.
pub fn clean_local_original(
    root: LibraryRootId,
    path: &RelativeMediaPath,
    declared: Audio,
    references: &OriginalReferences,
    files: &dyn LibraryFileSystem,
    hasher: &dyn ContentHasher,
) -> Result<CleanupOutcome, PresentationError> {
    references.require_clean()?;
    if !files.path_exists(root, path)? {
        return Ok(CleanupOutcome::AlreadyAbsent);
    }
    let meta = files.file_meta(root, path)?;
    if meta.size != declared.byte_len {
        return Err(PresentationError::CleanupContentMismatch {
            path: path.display().to_string(),
            expected: declared,
            actual_len: meta.size,
            actual_digest: None,
        });
    }
    let actual_digest = hasher.hash(root, path)?;
    if actual_digest != declared.digest.to_string() {
        return Err(PresentationError::CleanupContentMismatch {
            path: path.display().to_string(),
            expected: declared,
            actual_len: meta.size,
            actual_digest: Some(actual_digest),
        });
    }
    files.discard_published(root, path)?;
    Ok(CleanupOutcome::Removed)
}
