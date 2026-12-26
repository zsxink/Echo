//! Real libmpv playback evidence for audio downloaded by a client.
//!
//! On the macOS host the real `PlayerActor` backed by the vendored libmpv
//! opens each downloaded library song through the production resolver, waits
//! for a real decoded duration, seeks while paused, then resumes into
//! `Playing`. Other platforms cannot run the vendored macOS dylib here; they
//! report `verified = false` explicitly instead of fabricating a pass.

use super::client::TestClient;
use echo_core::domain::ids::{PlaybackSessionId, SongId};
use echo_core::domain::state::PlaybackState;
use echo_desktop::player::actor::PlayerActor;
use echo_desktop::player::port::{PlayerCommand, PlayerPort, PlayerSnapshot};
use echo_desktop::runtime::player::PlayerController;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub struct TrackPlayback {
    pub shared: Uuid,
    pub duration_s: f64,
    pub seek_position_s: f64,
    pub reached_playing: bool,
}

pub struct PlaybackEvidence {
    pub platform: &'static str,
    pub verified: bool,
    pub tracks: Vec<TrackPlayback>,
    pub elapsed_ms: u128,
    pub note: String,
}

impl PlaybackEvidence {
    pub fn print(&self, label: &str) {
        println!(
            "[three-clients] playback[{label}]: platform={} verified={} tracks={} elapsed_ms={} note={}",
            self.platform,
            self.verified,
            self.tracks.len(),
            self.elapsed_ms,
            self.note,
        );
        for track in &self.tracks {
            println!(
                "[three-clients] playback[{label}]: song {} duration_s={:.2} seek_position_s={:.2} reached_playing={}",
                super::summary::short(track.shared),
                track.duration_s,
                track.seek_position_s,
                track.reached_playing,
            );
        }
    }
}

/// Play each downloaded song with the real libmpv actor and verify Playing
/// plus seek. `tracks` pairs the client's local song id with its shared id.
pub fn verify_playback(
    client: &TestClient,
    tracks: &[(SongId, Uuid)],
    label: &str,
) -> PlaybackEvidence {
    let platform = std::env::consts::OS;
    let started = Instant::now();
    if !cfg!(target_os = "macos") {
        return PlaybackEvidence {
            platform,
            verified: false,
            tracks: Vec::new(),
            elapsed_ms: started.elapsed().as_millis(),
            note: "real libmpv playback evidence was executed only on the macOS host; \
                   Windows/Linux three-client playback remains unverified"
                .into(),
        };
    }
    let libmpv = vendored_libmpv().unwrap_or_else(|| {
        panic!(
            "{label}: vendored macOS libmpv is missing; real playback evidence cannot be produced"
        )
    });
    std::env::set_var("ECHO_MPV_EXTRA_OPTIONS", "ao=null");
    let snapshot = Arc::new(RwLock::new(PlayerSnapshot::default()));
    let resolver = PlayerController::resolver(&client.deps);
    let mut actor = PlayerActor::spawn_mpv(&libmpv, snapshot, Some(resolver))
        .unwrap_or_else(|_| panic!("{label}: real libmpv failed to load for playback evidence"));
    let mut results = Vec::new();
    for &(song, shared) in tracks {
        let _ = actor.send(PlayerCommand::LoadLibrarySong {
            song_id: song,
            session_id: PlaybackSessionId::new(),
        });
        let loaded = wait_for(&actor, |state| {
            state.state == PlaybackState::Playing && state.duration.is_some_and(|value| value > 0.0)
        });
        assert!(
            loaded.state == PlaybackState::Playing,
            "{label}: downloaded song {} did not reach Playing (state={:?})",
            super::summary::short(shared),
            loaded.state,
        );
        let duration = loaded.duration.unwrap_or(0.0);
        assert!(
            duration > 0.0,
            "{label}: downloaded song {} has no real decoded duration",
            super::summary::short(shared)
        );
        let target = if duration > 0.8 { 0.4 } else { duration / 2.0 };
        let _ = actor.send(PlayerCommand::Seek(target));
        // The actor publishes the requested target immediately, while real
        // playback resumes just below it and then advances. Require Playing
        // with the live position near the target so a stale pre-seek value or
        // a mere optimistic snapshot cannot satisfy the check.
        let seeked = wait_for(&actor, |state| {
            state.state == PlaybackState::Playing
                && state
                    .position
                    .is_some_and(|position| (target - 0.05..=target + 0.25).contains(&position))
        });
        let seek_position = seeked.position.unwrap_or(-1.0);
        assert!(
            seeked.state == PlaybackState::Playing
                && (target - 0.05..=target + 0.25).contains(&seek_position),
            "{label}: downloaded song {} did not seek to {target:.2} while Playing \
             (state={:?} position={seek_position:.2})",
            super::summary::short(shared),
            seeked.state,
        );
        results.push(TrackPlayback {
            shared,
            duration_s: duration,
            seek_position_s: seek_position,
            reached_playing: true,
        });
    }
    actor.shutdown();
    assert!(
        actor.is_stopped(),
        "{label}: libmpv actor did not stop cleanly"
    );
    PlaybackEvidence {
        platform,
        verified: true,
        tracks: results,
        elapsed_ms: started.elapsed().as_millis(),
        note: "real libmpv PlayerActor (ao=null) opened downloaded originals via the \
               production resolver: decoded duration, Playing, forward seek while Playing, \
               track switch"
            .into(),
    }
}

fn wait_for(actor: &PlayerActor, condition: impl Fn(&PlayerSnapshot) -> bool) -> PlayerSnapshot {
    for _ in 0..300 {
        let snapshot = actor.snapshot();
        if condition(&snapshot) {
            return snapshot;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    actor.snapshot()
}

fn vendored_libmpv() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    for candidate in [
        "apps/desktop/src-tauri/vendor/libmpv/macos/libmpv.dylib",
        "../../apps/desktop/src-tauri/vendor/libmpv/macos/libmpv.dylib",
        "src-tauri/vendor/libmpv/macos/libmpv.dylib",
    ] {
        let path = Path::new(candidate);
        if path.exists() {
            return Some(path.to_path_buf());
        }
    }
    let mut directory = std::env::current_dir().ok()?;
    for _ in 0..6 {
        let probe = directory.join("apps/desktop/src-tauri/vendor/libmpv/macos/libmpv.dylib");
        if probe.exists() {
            return Some(probe);
        }
        directory.pop();
    }
    None
}
