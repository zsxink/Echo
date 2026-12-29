//! Repeatedly compiling distinct event wrappers increases `WebKit` memory
//! use during playback. Its literal-call path can deliver a pair of numbers
//! without compiling that wrapper. Keep all content on the typed Tauri event.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use echo_desktop::{ipc::events::PLAYER_SNAPSHOT_EVENT, runtime::player::UiPlayerSnapshot};
use tauri::{AppHandle, Emitter, Manager};

use crate::{notch, MAIN_WINDOW};

/// A renderer that attaches mid-track must get a complete frame promptly.
const REFRESH: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct SnapshotStream {
    baseline: Mutex<Option<(Instant, UiPlayerSnapshot)>>,
}

impl SnapshotStream {
    /// Only the forwarder writes this state. Never hold the lock across IPC.
    fn position_call(&self, frame: &UiPlayerSnapshot, now: Instant) -> Option<String> {
        let mut baseline = self.baseline.lock().ok()?;
        if let Some((at, previous)) = baseline.as_mut() {
            // Compare the entire DTO so newly added fields automatically cause
            // a full event. A seek can be sent just like any other position.
            previous.position = frame.position;
            if frame.state == "playing" && now.duration_since(*at) < REFRESH && previous == frame {
                if let Some(position) = frame.position.filter(|p| p.is_finite() && *p >= 0.0) {
                    // Only numeric literals. Never interpolate a track field,
                    // file path, event name or other string into JavaScript.
                    return Some(format!(
                        "window.__echoPlaybackPosition([{},{}])",
                        frame.queue_revision, position
                    ));
                }
            }
        }
        *baseline = Some((now, frame.clone()));
        None
    }

    pub fn publish(&self, app: &AppHandle, frame: &UiPlayerSnapshot) {
        let call = self.position_call(frame, Instant::now());
        // The on-demand controls subscribe to ordinary events. Use that
        // transport for both windows throughout the panel's lifetime.
        if let Some(call) = call {
            if app.get_webview_window(notch::window::LABEL).is_none()
                && app
                    .get_webview_window(MAIN_WINDOW)
                    .is_some_and(|window| window.eval(call).is_ok())
            {
                return;
            }
        }
        if app.emit(PLAYER_SNAPSHOT_EVENT, frame).is_err() {
            if let Ok(mut baseline) = self.baseline.lock() {
                *baseline = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> UiPlayerSnapshot {
        UiPlayerSnapshot {
            state: "playing",
            position: Some(10.25),
            duration: Some(200.0),
            volume: 0.7,
            muted: false,
            current_queue_entry_id: Some("entry".into()),
            current_song_id: Some("song".into()),
            queue_len: 1,
            mode: "repeatOne",
            current_title: Some("'); alert('metadata".into()),
            current_artist: None,
            current_album: None,
            current_cover_key: None,
            current_lyrics: None,
            current_can_import: false,
            queue_revision: 7,
        }
    }

    #[test]
    fn interleaves_full_events_with_numeric_ticks_and_reanchors_on_changes() {
        let stream = SnapshotStream::default();
        let now = Instant::now();
        let mut current = frame();
        assert!(stream.position_call(&current, now).is_none());
        current.position = Some(0.5);
        assert_eq!(
            stream.position_call(&current, now).as_deref(),
            Some("window.__echoPlaybackPosition([7,0.5])")
        );
        assert!(stream.position_call(&current, now + REFRESH).is_none());
        let now = now + REFRESH;
        current.queue_revision += 1;
        assert!(stream.position_call(&current, now).is_none());
        current.current_title = None;
        assert!(stream.position_call(&current, now).is_none());
        current.current_queue_entry_id = Some("next".into());
        assert!(stream.position_call(&current, now).is_none());
        current.muted = true;
        assert!(stream.position_call(&current, now).is_none());
        current.state = "paused";
        assert!(stream.position_call(&current, now).is_none());
        current.position = Some(42.0);
        assert!(stream.position_call(&current, now).is_none());
        current.state = "playing";
        assert!(stream.position_call(&current, now).is_none());
    }

    #[test]
    fn missing_and_invalid_positions_never_enter_the_literal_call() {
        let stream = SnapshotStream::default();
        let now = Instant::now();
        let mut current = frame();
        assert!(stream.position_call(&current, now).is_none());
        for position in [None, Some(-1.0), Some(f64::INFINITY), Some(f64::NAN)] {
            current.position = position;
            assert!(stream.position_call(&current, now).is_none());
        }
    }
}
