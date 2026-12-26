//! Durable song overlay edits (display metadata and lyrics override).
//!
//! Editing an overlay changes only presentation facts. The audio file is
//! never copied, renamed or rewritten, and Echo never writes embedded tags.
use crate::application::ports::{
    ControlPlanePort, LyricsParser, SongOverride, SongOverrideValues, SongRepository, TxAccess,
    UnitOfWork,
};
use crate::domain::entities::{LyricsCandidate, LyricsSource};
use crate::domain::ids::{LibraryRootId, SongId};
use crate::domain::library::DeviceId;
use crate::error::Error;

/// Persist one song's complete override layer, then update its effective
/// lyrics candidate in the same read model.
pub struct SaveSongOverlay<'a> {
    pub control: &'a dyn ControlPlanePort,
    pub songs: &'a dyn SongRepository,
    pub unit: &'a dyn UnitOfWork,
    pub parser: &'a dyn LyricsParser,
    pub device: DeviceId,
}

impl SaveSongOverlay<'_> {
    /// Save the override values and return the durable projected override.
    ///
    /// # Errors
    /// Refuses a song outside `root` or pending deletion, propagates durable
    /// commit failures, and never reports success for SQL alone.
    pub fn execute(
        &self,
        root: LibraryRootId,
        song: SongId,
        values: &SongOverrideValues,
    ) -> Result<SongOverride, Error> {
        let current = self
            .songs
            .by_id(song)?
            .ok_or_else(|| Error::unavailable("song", "not in the library"))?;
        if current.root() != root {
            return Err(Error::unavailable(
                "song",
                "not visible in the active library",
            ));
        }
        if !current.availability().is_visible() {
            return Err(Error::unavailable(
                "song",
                "not visible in the active library",
            ));
        }
        let edits = self.unit.song_override_edits().ok_or_else(|| {
            Error::unavailable("song override", "ordered edit adapter is not configured")
        })?;
        edits.save_library_override(self.control, root, song, values, self.device)?;
        let candidate = values
            .lyrics_text
            .as_ref()
            .map(|text| override_candidate(self.parser, text));
        self.unit
            .with_tx(Box::new(move |tx: &mut dyn TxAccess| match candidate {
                Some(candidate) => tx.set_lyrics_candidate(song, &candidate),
                None => tx.clear_lyrics_candidate(song, LyricsSource::Override),
            }))?;
        self.songs
            .override_of(song)?
            .ok_or_else(|| Error::conflict("override edit was not projected"))
    }
}

/// Parse user-entered lyrics text into an override candidate. Empty text is an
/// explicit clear that blocks lower-priority embedded/sidecar fallback.
fn override_candidate(parser: &dyn LyricsParser, text: &str) -> LyricsCandidate {
    if text.trim().is_empty() {
        let mut candidate = LyricsCandidate::with_raw_text(
            LyricsSource::Override,
            text.to_owned(),
            Vec::new(),
            None,
            None,
        );
        candidate.mark_empty_override();
        return candidate;
    }
    let parsed = parser.parse(text);
    let mut candidate = crate::application::scan::rewrap(&parsed, LyricsSource::Override);
    if candidate.parse_error().is_some()
        && candidate.lines().is_empty()
        && candidate.plain_text().is_none()
    {
        candidate.mark_empty_override();
    }
    candidate
}
