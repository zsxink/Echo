//! Desktop local-state store: appearance, legacy theme, close behavior, window
//! state and the playback session, persisted to an application-private JSON file.
//!
//! This is the **storage primitive** the desktop shell's preferences and the
//! playback coordinator share. It is deliberately *not* the Core schema — it
//! holds desktop-only, non-catalog state and never flows into `echo-core`
//! (design §macOS 偏好/关闭/窗口 state).
//!
//! Writes use the durable replace sequence the whole pipeline relies on:
//! **write a temp file in the same directory → `fsync` it → atomic `rename`
//! over the target → best-effort directory `fsync`**. A crash at any point
//! leaves either the previous intact file or the fully-flushed new one, never
//! a torn file, and never a partial `desktop-state.json` on disk. Stale temp
//! files from a crashed write are removed before the next write so they never
//! accumulate or collide with a reused process id.
//!
//! Reads are forgiving *per field*: each field is extracted from the JSON
//! independently, so an unknown legacy theme, a wrong-typed close value, or a
//! degenerate window falls back to its safe default — the legacy **coral** value
//! and the caller's **platform default close behavior** (macOS keeps running in
//! the background, Windows/Linux exit) — without taking down the window state or
//! playback session that were stored alongside it. A whole file that is not
//! valid JSON at all (e.g. truncated mid-write) falls back wholesale; there is
//! nothing recoverable inside it.
//!
//! Mutations are a read-modify-write guarded by a lock, so the two real
//! writers (the window and the playback actor) cannot lose each other's field.
//! Because a mutation preserves every *validly-extracted* field from the prior
//! file, fixing the theme after a corrupt close value never erases the session.
//!
//! Versioned effects, normalization and appearance slots remain opaque during
//! unrelated mutations. Their dedicated APIs own validation and slot-local
//! recovery, so an invalid appearance does not mark the whole document corrupt.
//!
//! The structured playback-session *schema* is owned and consumed by task 8.9;
//! this store provides its durable, atomic storage slot (an opaque value) so
//! the coordinator never has to touch a raw file.

use std::fs::{self, OpenOptions};
// `File::open` is only reached through the unix-only `sync_directory`; on
// Windows importing it would be an unused-import (and a `-D warnings` failure).
#[cfg(unix)]
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

mod appearance;
mod effects;
mod normalization;

pub use appearance::{
    AppearanceSelection, AppearanceStoreState, AppearanceThemeId, ImmersiveBackgroundStyle,
    APPEARANCE_SCHEMA_VERSION,
};
pub use normalization::NormalizationStoreState;

/// The notch player defaults to on: on a notched Mac it is the intended
/// out-of-the-box experience, and on a Mac without a notch the preference is
/// inert because the window is never created.
pub const DEFAULT_SHOW_NOTCH_PLAYER: bool = true;

/// Legacy raw `theme` values retained for downgrade compatibility.
/// Built-in appearance selections use [`AppearanceThemeId`] and preserve this field.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DesktopTheme {
    Coral,
    Cobalt,
    Turquoise,
}

impl DesktopTheme {
    /// The fallback for the legacy raw field, independent of appearance recovery.
    #[must_use]
    pub const fn default_theme() -> Self {
        Self::Coral
    }
}

impl From<DesktopTheme> for String {
    fn from(theme: DesktopTheme) -> Self {
        match theme {
            DesktopTheme::Coral => "coral".to_owned(),
            DesktopTheme::Cobalt => "cobalt".to_owned(),
            DesktopTheme::Turquoise => "turquoise".to_owned(),
        }
    }
}

/// What the main window does on close (spec 主窗口关闭行为): exit the process,
/// or keep running in the background with playback continuing.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CloseBehavior {
    /// Quit the process (and interrupt playback).
    Exit,
    /// Hide to the tray/menu bar; playback and process continue.
    Background,
}

/// The platform-default close behavior when the user has no valid saved choice:
/// macOS keeps running in the background; Windows/Linux exit (spec 关闭行为,
/// design §窗口关闭事件).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlatformCloseDefault {
    Macos,
    Other,
}

impl PlatformCloseDefault {
    /// The default close behavior for this family.
    #[must_use]
    pub const fn behavior(self) -> CloseBehavior {
        match self {
            Self::Macos => CloseBehavior::Background,
            Self::Other => CloseBehavior::Exit,
        }
    }
}

impl From<CloseBehavior> for String {
    fn from(behavior: CloseBehavior) -> Self {
        match behavior {
            CloseBehavior::Exit => "exit".to_owned(),
            CloseBehavior::Background => "background".to_owned(),
        }
    }
}

/// Restorable window geometry. `x`/`y` are the top-left corner in screen
/// coordinates (desktop-shell-local); the shell validates the position still
/// lies on a visible display before applying it (design §窗口状态恢复).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
}

impl WindowState {
    /// Whether this geometry is usable: positive, non-maximized-degenerate
    /// dimensions. The shell treats a `maximized` flag as opaque and instead
    /// restores the maximized preference separately, so a saved size of `0`
    /// here is ignored, not trusted.
    #[must_use]
    pub const fn is_usable(self) -> bool {
        self.width > 0 && self.height > 0
    }

    /// Re-anchor this window into a visible work area after a display
    /// disconnect (task 9.6: "断开显示器后窗口回到可见区域").
    ///
    /// The shell supplies the target display's [`WorkArea`] (resolved from the
    /// monitor APIs); this method shifts only `x`/`y` — never size or the
    /// maximized flag. When the saved window no longer overlaps the work area
    /// at all, it is re-positioned so it is fully on screen (centred when it
    /// fits, else snapped to the work-area origin). A degenerate work area
    /// (zero width/height) leaves the position untouched so the shell can fall
    /// back to its defaults instead of guessing.
    ///
    /// # Panics
    ///
    /// This cannot panic for valid integers: the computed coordinates are
    /// clamped to the full `i32` range before conversion.
    #[must_use]
    pub fn clamp_to_visible(self, work: WorkArea) -> Self {
        let (ww, wh) = (u64::from(work.width), u64::from(work.height));
        if !self.is_usable() || ww == 0 || wh == 0 {
            return self;
        }
        let (w, h) = (u64::from(self.width), u64::from(self.height));
        let (wx0, wy0) = (i128::from(work.x), i128::from(work.y));
        let (wx1, wy1) = (wx0 + i128::from(ww), wy0 + i128::from(wh));
        let (x, y) = (i128::from(self.x), i128::from(self.y));
        let (x1, y1) = (x + i128::from(w), y + i128::from(h));

        // Does the saved window still overlap the visible area at all?
        let overlaps = x < wx1 && x1 > wx0 && y < wy1 && y1 > wy0;
        let (nx, ny) = if overlaps {
            (x, y)
        } else {
            // Not visible (the display it was on was disconnected): re-anchor it
            // into the work area — centred when it fits, else with its top-left
            // at the work-area origin — and clamp so it never spills past the
            // right/bottom edge (leaving at least the top-left reachable).
            let fit_w = i128::from(w.min(ww));
            let fit_h = i128::from(h.min(wh));
            let cx = wx0 + (i128::from(ww) - i128::from(w)) / 2;
            let cy = wy0 + (i128::from(wh) - i128::from(h)) / 2;
            let nx = cx.clamp(wx0, wx1 - fit_w);
            let ny = cy.clamp(wy0, wy1 - fit_h);
            (nx, ny)
        };

        Self {
            x: i32::try_from(nx.clamp(i128::from(i32::MIN), i128::from(i32::MAX)))
                .expect("value was clamped to the i32 range"),
            y: i32::try_from(ny.clamp(i128::from(i32::MIN), i128::from(i32::MAX)))
                .expect("value was clamped to the i32 range"),
            width: self.width,
            height: self.height,
            maximized: self.maximized,
        }
    }
}

/// A display work area (the visible region, excluding OS taskbars/menus), in
/// the same screen coordinates as [`WindowState`]. The shell resolves this from
/// the current display before applying a restored position (task 9.6).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkArea {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// An opaque playback-session payload. Task 8.9 owns the structured schema and
/// decides what survives a restart; task 7.6 only guarantees the value is
/// durably + atomically stored and survives a crash. Held as an optional JSON
/// value so a corrupt window/theme field never fails the session restore.
pub type PlaybackSessionValue = serde_json::Value;

/// The raw persisted document (what is serialized and read back for mutation).
///
/// Enum-ish fields are kept as strings so a single unknown value degrades
/// *that field* without invalidating a sibling that was stored correctly.
/// The doc is never deserialized whole for reads — each field is extracted
/// leniently from the raw JSON instead (see [`parse_doc`]), so even a
/// wrong-typed field cannot take down valid siblings.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct RawDoc {
    #[serde(skip_serializing_if = "Option::is_none")]
    theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    close_behavior: Option<String>,
    /// Whether the macOS notch player window should exist. Stored as an
    /// optional bool so a wrong-typed value degrades this field alone; the
    /// window's *availability* (does this Mac have a notch?) is a runtime fact
    /// and is deliberately not persisted — see `ResolvedState`.
    #[serde(skip_serializing_if = "Option::is_none")]
    show_notch_player: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<WindowState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    playback_session: Option<PlaybackSessionValue>,
    /// Opaque versioned payload; its validation belongs to the effects service.
    #[serde(skip_serializing_if = "Option::is_none")]
    effects: Option<serde_json::Value>,
    /// Independent versioned normalization preference; validation belongs to
    /// the normalization service, not to this storage primitive.
    #[serde(skip_serializing_if = "Option::is_none")]
    normalization: Option<serde_json::Value>,
    /// Versioned appearance selection, kept opaque here so invalid and future
    /// payloads survive unrelated desktop-state writes.
    #[serde(skip_serializing_if = "Option::is_none")]
    appearance: Option<serde_json::Value>,
    /// Future desktop fields survive writes from older applications.
    #[serde(flatten)]
    unknown: serde_json::Map<String, serde_json::Value>,
}

/// The resolved, validated view of the store. `load` never fails on disk
/// content: every field is coerced to a usable value or a safe default, and
/// `had_corruption` records whether any field needed a fallback (so the shell
/// can surface a non-blocking "偏好未保存" hint when it next writes).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolvedState {
    pub theme: DesktopTheme,
    pub close_behavior: CloseBehavior,
    /// The user's notch-player preference. Defaults to `true`; whether the
    /// window can actually exist is decided at runtime by notch detection, so
    /// this value is never rewritten just because the current Mac lacks a
    /// notch (a closed lid must not erase the user's choice).
    pub show_notch_player: bool,
    pub window: Option<WindowState>,
    pub had_corruption: bool,
}

impl ResolvedState {
    /// The fully-default state used when the store is missing or unreadable.
    #[must_use]
    pub const fn defaults(platform: PlatformCloseDefault) -> Self {
        Self {
            theme: DesktopTheme::default_theme(),
            close_behavior: platform.behavior(),
            show_notch_player: DEFAULT_SHOW_NOTCH_PLAYER,
            window: None,
            had_corruption: false,
        }
    }
}

/// A thread-safe handle to the desktop's local-state file.
///
/// The window (`set_window_state`) and the playback actor
/// (`set_playback_session`) are distinct writers; they are serialized by an
/// internal lock so one cannot silently lose the other's field. Reads are
/// lock-free (each sees either the old or the new file — never a torn one).
#[derive(Debug)]
pub struct DesktopStateStore {
    path: PathBuf,
    platform: PlatformCloseDefault,
    /// Serializes the read-modify-write mutation (single logical writer).
    write_lock: Mutex<()>,
}

impl DesktopStateStore {
    /// Bind the store to a concrete file path with the caller's platform close
    /// default. `path` is the *final* `desktop-state.json`; the store creates
    /// its parent directory on first write.
    #[must_use]
    pub const fn new(path: PathBuf, platform: PlatformCloseDefault) -> Self {
        Self {
            path,
            platform,
            write_lock: Mutex::new(()),
        }
    }

    /// The final store path (for diagnostics; the caller already knows it).
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load and validate the store. A missing file yields the defaults without
    /// corruption (first launch); a file that is not valid JSON at all, or
    /// carries a semantically-invalid field, yields defaults per field with
    /// `had_corruption = true` for anything that fell back. Valid siblings in
    /// a partially-bad file are preserved. Never errors on content — only an
    /// io error reading the file itself is reported.
    ///
    /// # Errors
    ///
    /// An actual io error (e.g. the path is a directory) propagates so the
    /// caller can decide, but the safe fallback is still applied.
    pub fn load(&self) -> Result<ResolvedState, StateError> {
        let Some(bytes) = self.read_bytes()? else {
            return Ok(ResolvedState::defaults(self.platform));
        };
        Ok(parse_doc(&bytes).to_resolved(self.platform))
    }

    /// Durable, atomic mutation of the legacy raw **theme** for rollback compatibility.
    /// New built-in selections use [`Self::set_appearance_theme`] and preserve this field.
    ///
    /// # Errors
    ///
    /// Returns the underlying io error; on failure the previous file is left
    /// intact.
    pub fn set_theme(&self, theme: DesktopTheme) -> Result<(), StateError> {
        self.mutate(|raw| raw.theme = Some(String::from(theme)))
    }

    /// Durable, atomic mutation of the **close behavior**.
    ///
    /// # Errors
    ///
    /// As [`Self::set_theme`].
    pub fn set_close_behavior(&self, behavior: CloseBehavior) -> Result<(), StateError> {
        self.mutate(|raw| raw.close_behavior = Some(String::from(behavior)))
    }

    /// Durable, atomic mutation of the **notch player preference**.
    ///
    /// # Errors
    ///
    /// As [`Self::set_theme`].
    pub fn set_show_notch_player(&self, show: bool) -> Result<(), StateError> {
        self.mutate(|raw| raw.show_notch_player = Some(show))
    }

    /// Durable, atomic mutation of the **window state**. `None` clears any
    /// saved geometry (e.g. after the user resets it or the display changed).
    ///
    /// # Errors
    ///
    /// As [`Self::set_theme`].
    pub fn set_window_state(&self, window: Option<WindowState>) -> Result<(), StateError> {
        self.mutate(|raw| raw.window = window)
    }

    /// Durable, atomic mutation of the **playback session** payload. `None`
    /// clears it (a clean stop). The structured schema is owned by task 8.9;
    /// this only guarantees durable, atomic storage.
    ///
    /// # Errors
    ///
    /// As [`Self::set_theme`].
    pub fn set_playback_session(
        &self,
        session: Option<PlaybackSessionValue>,
    ) -> Result<(), StateError> {
        self.mutate(|raw| raw.playback_session = session)
    }

    /// The currently-valid legacy raw theme, falling back to coral.
    ///
    /// # Errors
    ///
    /// As [`Self::load`].
    pub fn theme(&self) -> Result<DesktopTheme, StateError> {
        Ok(self.load()?.theme)
    }

    /// The currently-valid close behavior, falling back to the platform
    /// default.
    ///
    /// # Errors
    ///
    /// As [`Self::load`].
    pub fn close_behavior(&self) -> Result<CloseBehavior, StateError> {
        Ok(self.load()?.close_behavior)
    }

    /// The currently-valid notch player preference, defaulting to on.
    ///
    /// # Errors
    ///
    /// As [`Self::load`].
    pub fn show_notch_player(&self) -> Result<bool, StateError> {
        Ok(self.load()?.show_notch_player)
    }

    /// The currently-valid window state, if any.
    ///
    /// # Errors
    ///
    /// As [`Self::load`].
    pub fn window_state(&self) -> Result<Option<WindowState>, StateError> {
        Ok(self.load()?.window)
    }

    /// The durable playback-session payload (structured schema owned by 8.9).
    ///
    /// # Errors
    ///
    /// As [`Self::load`].
    pub fn playback_session(&self) -> Result<Option<PlaybackSessionValue>, StateError> {
        let Some(bytes) = self.read_bytes()? else {
            return Ok(None);
        };
        Ok(parse_doc(&bytes).playback_session)
    }

    /// Re-read the store and return whether any field required a fallback
    /// (a non-blocking "偏好未保存" hint source for the shell).
    ///
    /// # Errors
    ///
    /// As [`Self::load`].
    pub fn had_corruption(&self) -> Result<bool, StateError> {
        Ok(self.load()?.had_corruption)
    }

    /// Read-modify-write the raw doc atomically: load the current file (or a
    /// blank doc on first launch), apply `edit`, and durably replace the file.
    ///
    /// Writers are serialized so the window and the playback actor cannot
    /// overwrite each other's field with a stale read.
    ///
    /// # Errors
    ///
    /// Returns the underlying io error; on failure the previous file is left
    /// intact (the temp file is best-effort removed).
    fn mutate(&self, edit: impl FnOnce(&mut RawDoc)) -> Result<(), StateError> {
        self.mutate_with(|raw| {
            edit(raw);
            Ok(())
        })
    }

    /// Return a mutation's value only after its updated document is committed.
    fn mutate_with<T>(
        &self,
        edit: impl FnOnce(&mut RawDoc) -> Result<T, StateError>,
    ) -> Result<T, StateError> {
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut raw = self.read_raw()?;
        let result = edit(&mut raw)?;
        self.save(&raw)?;
        Ok(result)
    }

    /// Read the raw persisted doc. A missing file yields a blank doc (first
    /// launch); a file that is not valid JSON yields a blank doc (nothing
    /// recoverable — the next mutation writes a fresh one). Any *valid*
    /// fields inside a partially-degraded file are preserved, so fixing one
    /// field never erases the session/window stored alongside it.
    ///
    /// # Errors
    ///
    /// An io error reading the file propagates; a content error does not.
    fn read_raw(&self) -> Result<RawDoc, StateError> {
        let Some(bytes) = self.read_bytes()? else {
            return Ok(RawDoc::default());
        };
        // Preserve the original bytes before a legacy preference repairs a
        // wholly corrupt document. Effects recovery can still inspect them.
        if serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .is_none_or(|value| !value.is_object())
        {
            self.preserve_original(&bytes)?;
        }
        Ok(parse_doc(&bytes).into_raw())
    }

    /// Replace the store file with `doc`, durably and atomically.
    ///
    /// # Errors
    ///
    /// Returns the underlying io error; on failure the previous file is left
    /// intact (the temp file is best-effort removed).
    fn save(&self, raw: &RawDoc) -> Result<(), StateError> {
        let json =
            serde_json::to_vec_pretty(raw).map_err(|e| StateError::Serialize(e.to_string()))?;
        write_atomically(&self.path, &json).map_err(StateError::Io)
    }

    /// Read the store's bytes; `Ok(None)` when the file does not exist.
    fn read_bytes(&self) -> Result<Option<Vec<u8>>, StateError> {
        match fs::read(&self.path) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StateError::Io(e)),
        }
    }
}

/// Leniently parse the raw bytes into a documented view. Every field is
/// extracted independently, so a bad field only degrades itself.
fn parse_doc(bytes: &[u8]) -> ParsedDoc {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        // The file is not valid JSON at all (e.g. truncated mid-write):
        // nothing inside it is recoverable. Fall back wholesale.
        return ParsedDoc::unparseable();
    };
    ParsedDoc::from_value(&value)
}

/// The lenient per-field parse result. `corruption` is true when at least one
/// field was *present but invalid* (unknown enum value, wrong type, or
/// degenerate geometry) and had to fall back.
#[derive(Debug, Default)]
struct ParsedDoc {
    theme: Option<DesktopTheme>,
    close_behavior: Option<CloseBehavior>,
    show_notch_player: Option<bool>,
    window: Option<WindowState>,
    playback_session: Option<PlaybackSessionValue>,
    corruption: bool,
    effects: Option<serde_json::Value>,
    normalization: Option<serde_json::Value>,
    appearance: Option<serde_json::Value>,
    unknown: serde_json::Map<String, serde_json::Value>,
}

impl ParsedDoc {
    /// Nothing was recoverable (the file was not valid JSON or missing).
    fn unparseable() -> Self {
        Self {
            corruption: true,
            ..Self::default()
        }
    }

    /// Extract every field independently from the parsed JSON object. A field
    /// that is absent is a default (no corruption); one that is present but
    /// invalid degrades to its default and marks corruption.
    fn from_value(value: &serde_json::Value) -> Self {
        let mut doc = Self::default();
        if let Some(object) = value.as_object() {
            doc.unknown.clone_from(object);
            for key in [
                "version",
                "theme",
                "closeBehavior",
                "showNotchPlayer",
                "window",
                "playbackSession",
                "effects",
                "normalization",
                "appearance",
            ] {
                doc.unknown.remove(key);
            }
        } else {
            return Self::unparseable();
        }
        doc.effects = value.get("effects").cloned();
        doc.normalization = value.get("normalization").cloned();
        doc.appearance = value.get("appearance").cloned();

        match value.get("theme") {
            Some(serde_json::Value::String(s)) => match s.as_str() {
                "coral" => doc.theme = Some(DesktopTheme::Coral),
                "cobalt" => doc.theme = Some(DesktopTheme::Cobalt),
                "turquoise" => doc.theme = Some(DesktopTheme::Turquoise),
                _ => doc.corruption = true, // unknown string -> coral default
            },
            Some(_) => doc.corruption = true, // wrong type -> coral default
            None => {}
        }

        match value.get("closeBehavior") {
            Some(serde_json::Value::String(s)) => match s.as_str() {
                "exit" => doc.close_behavior = Some(CloseBehavior::Exit),
                "background" => doc.close_behavior = Some(CloseBehavior::Background),
                _ => doc.corruption = true, // unknown string -> platform default
            },
            Some(_) => doc.corruption = true, // wrong type -> platform default
            None => {}
        }

        match value.get("showNotchPlayer") {
            Some(serde_json::Value::Bool(b)) => doc.show_notch_player = Some(*b),
            Some(_) => doc.corruption = true, // wrong type -> default (on)
            None => {}
        }

        if let Some(w) = value.get("window") {
            match serde_json::from_value::<WindowState>(w.clone()) {
                Ok(ws) if ws.is_usable() => doc.window = Some(ws),
                // Degenerate or wrong-typed geometry is not trusted; report it.
                _ => doc.corruption = true,
            }
        }

        // The session is opaque; any JSON value is accepted verbatim.
        if let Some(session) = value.get("playbackSession").cloned() {
            doc.playback_session = Some(session);
        }

        doc
    }

    /// The typed resolved view with safe defaults applied.
    fn to_resolved(&self, platform: PlatformCloseDefault) -> ResolvedState {
        ResolvedState {
            theme: self.theme.unwrap_or_else(DesktopTheme::default_theme),
            close_behavior: self.close_behavior.unwrap_or_else(|| platform.behavior()),
            show_notch_player: self.show_notch_player.unwrap_or(DEFAULT_SHOW_NOTCH_PLAYER),
            window: self.window,
            had_corruption: self.corruption,
        }
    }

    /// Build the serializable raw doc. Invalid legacy fields are dropped, while
    /// opaque versioned slots survive verbatim for their own recovery flows.
    fn into_raw(self) -> RawDoc {
        RawDoc {
            theme: self.theme.map(String::from),
            close_behavior: self.close_behavior.map(String::from),
            show_notch_player: self.show_notch_player,
            window: self.window,
            playback_session: self.playback_session,
            effects: self.effects,
            normalization: self.normalization,
            appearance: self.appearance,
            unknown: self.unknown,
        }
    }
}

/// Write `bytes` to `path` durably and atomically.
///
/// Sequence: remove stale temps from a crashed write, create a uniquely-named
/// temp file **in the same directory**, write + `fsync` it, then atomic
/// `rename` over `path`, then best-effort `fsync` the directory so the rename
/// itself is durable. On failure the temp file is cleaned up and the previous
/// `path` (if any) is untouched.
///
/// # Errors
///
/// Propagates the failing io error; the target file is never left torn.
fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("desktop-state.json");

    // A previous crash can leave `.desktop-state.json.*.tmp` behind. Remove
    // them first so they neither accumulate nor collide when the OS reuses a
    // process id. Single-writer by design, so no live temp can be touched.
    clean_stale_temps(parent, file_name);

    // `create_new` refuses to clobber, so a leftover we failed to clean (or a
    // pid-reuse race) is dodged by trying a fresh suffix a few times.
    for attempt in 0..8 {
        let temp_name = format!(".{file_name}.{}.{attempt}.tmp", std::process::id());
        let temp_path = parent.join(&temp_name);
        match write_temp_and_rename(&temp_path, path, bytes) {
            Ok(()) => return Ok(()),
            // A stale leftover we could not clean (or a pid-reuse race): fall
            // through and retry with a fresh suffix.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "desktop-state temp file kept colliding with stale leftovers",
    ))
}

/// Write `bytes` into `temp_path` (created exclusively), fsync it, then
/// atomically rename it over `path`. On failure the temp is removed.
fn write_temp_and_rename(temp_path: &Path, path: &Path, bytes: &[u8]) -> io::Result<()> {
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(temp_path)?;
        file.write_all(bytes)?;
        // fsync the file contents before it can ever be renamed into place.
        file.sync_all()?;
        drop(file);
        // Atomic replace on the same filesystem.
        fs::rename(temp_path, path)?;
        // Best-effort: persist the rename itself (durability of the directory
        // entry). Not a durability guarantee on every platform, so failures
        // are ignored, not surfaced as a write error.
        sync_directory(path.parent().unwrap_or_else(|| Path::new(".")));
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    result
}

/// Best-effort removal of stale `.basename.*.tmp` files from crashed writes.
fn clean_stale_temps(parent: &Path, base_name: &str) {
    let prefix = format!(".{base_name}.");
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_tmp = entry
            .path()
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"));
        if name.starts_with(&prefix) && is_tmp {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// `fsync` a directory so a rename is durable. Only meaningful on Unix; Win is
/// a no-op (the file-content `sync_all` above is the real guarantee).
#[cfg(unix)]
fn sync_directory(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
}

// The no-op tail could trivially be `const`, but the unix twin above calls
// `File::open`, so the pair cannot be uniform `const fn` (mirrors
// `bundled_libmpv` in the app shell).
#[cfg(not(unix))]
#[allow(clippy::missing_const_for_fn)]
fn sync_directory(_dir: &Path) {}

/// The desktop-state storage error surface.
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("desktop-state io error: {0}")]
    Io(#[from] io::Error),
    #[error("desktop-state serialization error: {0}")]
    Serialize(String),
    #[error("appearance state uses a future schema version")]
    FutureAppearanceVersion,
}
#[cfg(test)]
mod appearance_tests;
#[cfg(test)]
mod effects_tests;
#[cfg(test)]
mod tests;
