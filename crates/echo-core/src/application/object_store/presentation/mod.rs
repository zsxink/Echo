//! Per-identity presentation resolution and local materialization.
//!
//! Two shared song identities may reference one audio digest. Their lyrics,
//! covers and overlay values are resolved only through their song UUIDs and
//! confirmed local mappings, never through a shared file path. Layouts that
//! cannot represent that relation fail with a specific conflict instead of
//! merging songs or copying audio.
pub mod apply;
pub mod change;
pub mod cleanup;
pub mod layout;
pub mod resolve;

pub use apply::{AppliedPresentation, PresentationApplier};
pub use change::{
    audio_owners, classify_external_audio_change, observed_audio, ExternalAudioChange,
};
pub use cleanup::{
    clean_local_original, song_references_audio, CleanupBlocker, CleanupOutcome, OriginalReferences,
};
pub use layout::{layout_conflicts, LayoutConflict, LocalSongLayout};
pub use resolve::{
    declared_audio, resolve_local, resolve_shared, EffectiveFields, LocalPresentation,
    PresentationAsset, PresentationError, SharedPresentation, SongFields,
};
