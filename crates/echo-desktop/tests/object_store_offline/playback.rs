//! Deterministic local playback, seek, track switch, session persistence and
//! offline round non-blocking checks without loading libmpv.
use super::support::OfflineLibrary;
use super::sync_support;
use echo_core::domain::catalog::SongSort;
use echo_core::domain::ids::SongId;
use echo_core::domain::state::PlaybackState;
use echo_desktop::platform::local_state::{DesktopStateStore, PlatformCloseDefault};
use echo_desktop::player::coordinator::PlaybackCoordinator;
use echo_desktop::player::port::{
    NormalizationPort, PlayMode, PlayerCommand, PlayerError, PlayerPort, PlayerSnapshot,
};
use echo_desktop::player::queue::ViewContext;
use echo_desktop::player::session::{snapshot_queue, SessionPersistence, StateStoreSession};
use echo_desktop::runtime::object_store::{
    EventOutcome, FailureKind, ObjectStoreEvent, RoundOutcome, WaitOutcome,
};
use echo_desktop::runtime::player::restore_or_prime_playback;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

struct PlayerState {
    snapshot: PlayerSnapshot,
    last_loaded: Option<SongId>,
    last_nonzero_volume: f64,
}

/// Minimal synchronous [`PlayerPort`] test double mirroring the production
/// snapshot semantics without any audio output.
pub struct TestPlayer {
    state: Mutex<PlayerState>,
    subscribers: Mutex<Vec<mpsc::Sender<PlayerSnapshot>>>,
}

impl TestPlayer {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(PlayerState {
                snapshot: PlayerSnapshot::default(),
                last_loaded: None,
                last_nonzero_volume: 1.0,
            }),
            subscribers: Mutex::new(Vec::new()),
        }
    }

    pub fn last_loaded_song(&self) -> Option<SongId> {
        self.state.lock().unwrap().last_loaded
    }

    fn publish(&self, snap: &PlayerSnapshot) {
        let subscribers = {
            let mut guard = self.subscribers.lock().unwrap();
            std::mem::take(&mut *guard)
        };
        let live: Vec<_> = subscribers
            .into_iter()
            .filter(|tx| tx.send(snap.clone()).is_ok())
            .collect();
        self.subscribers.lock().unwrap().extend(live);
    }
}

impl Default for TestPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl NormalizationPort for TestPlayer {}

impl PlayerPort for TestPlayer {
    #[allow(clippy::too_many_lines)]
    fn send(&self, cmd: PlayerCommand) -> Result<(), PlayerError> {
        let snap = {
            let mut guard = self.state.lock().unwrap();
            match cmd {
                PlayerCommand::LoadLibrarySong { song_id, .. } => {
                    guard.last_loaded = Some(song_id);
                    guard.snapshot.state = PlaybackState::Playing;
                    guard.snapshot.position = Some(0.0);
                    guard.snapshot.duration = Some(1.0);
                    guard.snapshot.queue_len = 1;
                }
                PlayerCommand::LoadLibrarySongPaused { song_id, .. } => {
                    guard.last_loaded = Some(song_id);
                    guard.snapshot.state = PlaybackState::Paused;
                    guard.snapshot.position = Some(0.0);
                    guard.snapshot.duration = Some(1.0);
                    guard.snapshot.queue_len = 1;
                }
                PlayerCommand::LoadTemporary { .. } => {
                    guard.snapshot.state = PlaybackState::Playing;
                    guard.snapshot.position = Some(0.0);
                    guard.snapshot.queue_len = 1;
                }
                PlayerCommand::Play => {
                    if guard
                        .snapshot
                        .state
                        .can_transition_to(PlaybackState::Playing)
                    {
                        guard.snapshot.state = PlaybackState::Playing;
                    }
                }
                PlayerCommand::Pause => {
                    if guard
                        .snapshot
                        .state
                        .can_transition_to(PlaybackState::Paused)
                    {
                        guard.snapshot.state = PlaybackState::Paused;
                    }
                }
                PlayerCommand::TogglePlayPause => match guard.snapshot.state {
                    PlaybackState::Playing => guard.snapshot.state = PlaybackState::Paused,
                    PlaybackState::Paused => guard.snapshot.state = PlaybackState::Playing,
                    _ => {}
                },
                PlayerCommand::Next | PlayerCommand::Previous => {
                    guard.snapshot.state = PlaybackState::Ended;
                    guard.snapshot.position = None;
                }
                PlayerCommand::Seek(position) => {
                    guard.snapshot.position = Some(position);
                }
                PlayerCommand::SetMode(mode) => {
                    guard.snapshot.mode = mode;
                }
                PlayerCommand::SetVolume(volume) => {
                    let clamped = volume.clamp(0.0, 1.0);
                    if clamped > 0.0 {
                        guard.last_nonzero_volume = clamped;
                    }
                    guard.snapshot.volume = clamped;
                    guard.snapshot.muted = guard.snapshot.muted && clamped == 0.0;
                }
                PlayerCommand::ToggleMute => {
                    let target = !guard.snapshot.muted;
                    if target {
                        if guard.snapshot.volume > 0.0 {
                            guard.last_nonzero_volume = guard.snapshot.volume;
                        }
                    } else if guard.last_nonzero_volume > 0.0 {
                        guard.snapshot.volume = guard.last_nonzero_volume;
                    }
                    guard.snapshot.muted = target;
                }
                PlayerCommand::SetMute(mute) => {
                    if guard.snapshot.muted != mute {
                        if mute {
                            if guard.snapshot.volume > 0.0 {
                                guard.last_nonzero_volume = guard.snapshot.volume;
                            }
                        } else if guard.last_nonzero_volume > 0.0 {
                            guard.snapshot.volume = guard.last_nonzero_volume;
                        }
                        guard.snapshot.muted = mute;
                    }
                }
                PlayerCommand::Stop | PlayerCommand::Shutdown => {
                    guard.snapshot.state = PlaybackState::Stopped;
                    guard.snapshot.position = None;
                }
                PlayerCommand::SetForeground(_) => {}
            }
            guard.snapshot.clone()
        };
        self.publish(&snap);
        Ok(())
    }

    fn snapshot(&self) -> PlayerSnapshot {
        self.state.lock().unwrap().snapshot.clone()
    }

    fn subscribe_snapshots(&self) -> mpsc::Receiver<PlayerSnapshot> {
        let (tx, rx) = mpsc::channel();
        self.subscribers.lock().unwrap().push(tx);
        rx
    }
}

type TestCoordinator = Arc<Mutex<PlaybackCoordinator<Arc<dyn PlayerPort>>>>;

pub fn controller() -> (Arc<TestPlayer>, Arc<dyn PlayerPort>, TestCoordinator) {
    let player = Arc::new(TestPlayer::new());
    let port: Arc<dyn PlayerPort> = player.clone();
    let coordinator = Arc::new(Mutex::new(PlaybackCoordinator::new(port.clone())));
    (player, port, coordinator)
}

#[test]
#[allow(clippy::too_many_lines)] // One complete play/seek/switch/persist/restore flow.
fn local_playback_switch_seek_and_session_restore_after_offline_restart() {
    let library = OfflineLibrary::new();
    let first = library.import_fixture_kind("flac");
    let second = library.import_fixture_kind("mp3");
    let songs = library
        .app
        .resolve_library_playback_context("all", "", SongSort::default(), first)
        .unwrap();
    assert_eq!(songs.len(), 2);
    assert!(songs.contains(&first));
    assert!(songs.contains(&second));
    let selected = songs[0];
    let next_song = songs[1];
    let context = ViewContext {
        songs,
        selected_index: 0,
    };

    let (player, port, coordinator) = controller();
    {
        let mut coord = coordinator.lock().unwrap();
        coord.play_context(&context).unwrap();
        assert_eq!(
            coord.current().and_then(|entry| entry.item.song_id()),
            Some(selected)
        );
        assert_eq!(coord.queue().len(), 2);
    }
    assert_eq!(player.last_loaded_song(), Some(selected));
    assert_eq!(player.snapshot().state, PlaybackState::Playing);
    assert_eq!(player.snapshot().position, Some(0.0));

    coordinator.lock().unwrap().seek(11.5);
    assert_eq!(player.snapshot().position, Some(11.5));

    let advanced = coordinator.lock().unwrap().advance_to_next();
    assert!(advanced.is_some());
    assert_eq!(player.last_loaded_song(), Some(next_song));
    assert_eq!(player.snapshot().state, PlaybackState::Playing);

    coordinator.lock().unwrap().seek(37.25);
    coordinator.lock().unwrap().set_volume(0.6);
    port.send(PlayerCommand::SetMute(true)).unwrap();
    assert_eq!(player.snapshot().position, Some(37.25));
    assert!((player.snapshot().volume - 0.6).abs() < f64::EPSILON);
    assert!(player.snapshot().muted);

    let state_path = library.directory.path().join("desktop-state.json");
    let session = {
        let coord = coordinator.lock().unwrap();
        let snap = player.snapshot();
        snapshot_queue(
            coord.queue(),
            coord.mode(),
            snap.volume,
            snap.muted,
            snap.position,
            Some("all"),
        )
    };
    let store = Arc::new(DesktopStateStore::new(
        state_path.clone(),
        PlatformCloseDefault::Other,
    ));
    StateStoreSession::new(store).save(Some(&session)).unwrap();
    drop(coordinator);
    drop(port);
    drop(player);

    let library = library.reopen();
    let store = Arc::new(DesktopStateStore::new(
        state_path,
        PlatformCloseDefault::Other,
    ));
    let persistence = StateStoreSession::new(store);
    let (restored_player, restored_port, restored) = controller();
    let outcome = restore_or_prime_playback(
        &restored,
        &persistence,
        |session| library.app.playback_restore_verdicts(session),
        || panic!("a valid restored queue must not fall back to priming"),
    );
    assert_eq!(outcome, "restored");
    let snap = restored_player.snapshot();
    assert_eq!(snap.state, PlaybackState::Paused);
    assert_eq!(snap.position, Some(37.25));
    assert!((snap.volume - 0.6).abs() < f64::EPSILON);
    assert!(snap.muted);
    assert_eq!(snap.mode, PlayMode::Sequential);
    assert_eq!(restored_player.last_loaded_song(), Some(next_song));
    {
        let coord = restored.lock().unwrap();
        assert_eq!(coord.queue().len(), 2);
        assert_eq!(
            coord.current().and_then(|entry| entry.item.song_id()),
            Some(next_song)
        );
    }

    restored_port.send(PlayerCommand::Play).unwrap();
    assert_eq!(restored_player.snapshot().state, PlaybackState::Playing);
    let advanced = restored.lock().unwrap().advance_to_next();
    assert!(advanced.is_some());
    assert_eq!(restored_player.last_loaded_song(), Some(selected));
    assert_eq!(restored_player.snapshot().state, PlaybackState::Playing);
    restored.lock().unwrap().seek(8.0);
    assert_eq!(restored_player.snapshot().position, Some(8.0));
    assert!(library.app.playback_song_is_playable(selected));
    assert!(library.app.playback_song_is_playable(next_song));
}

#[test]
fn offline_sync_round_does_not_block_playback_or_issue_local_requests() {
    let library = OfflineLibrary::new();
    let song = library.import_fixture();
    let setup = sync_support::configure_sync(&library, song);
    let songs = library
        .app
        .resolve_library_playback_context("all", "", SongSort::default(), song)
        .unwrap();
    let context = ViewContext {
        songs,
        selected_index: 0,
    };
    let (player, _port, coordinator) = controller();

    // Local playback is independent of sync: no event starts a round and no
    // transport connection is attempted.
    {
        let mut coord = coordinator.lock().unwrap();
        coord.play_context(&context).unwrap();
        coord.seek(4.0);
        coord.advance_to_next();
        coord.seek(5.5);
    }
    assert_eq!(player.snapshot().position, Some(5.5));
    assert_eq!(setup.transport.connects(), 0);
    assert!(setup.runtime.status().active_round.is_none());

    // Hold a sync round inside the transport and verify the same local
    // playback/seek path completes without waiting for it.
    setup.transport.block_next_connect();
    let event = setup.runtime.notify(ObjectStoreEvent::ManualSync);
    assert!(matches!(event, EventOutcome::Started(_)));
    assert!(setup
        .transport
        .wait_until_connect_blocked(Duration::from_secs(5)));

    let started = Instant::now();
    {
        let mut coord = coordinator.lock().unwrap();
        coord.advance_to_next();
        coord.seek(9.5);
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "local playback waited on the blocked sync round: {elapsed:?}"
    );
    assert_eq!(player.snapshot().position, Some(9.5));
    assert_eq!(player.snapshot().state, PlaybackState::Playing);
    assert_eq!(setup.transport.connects(), 1);

    setup.transport.release_connect();
    let WaitOutcome::Completed(summary) = setup.runtime.wait(Duration::from_secs(5)) else {
        panic!("offline sync round did not settle");
    };
    assert!(
        matches!(
            summary.outcome,
            RoundOutcome::Failed(ref failure) if failure.kind == FailureKind::Network
        ),
        "expected a network failure, got {:?}",
        summary.outcome
    );
    assert_eq!(setup.transport.connects(), 1);
    assert_eq!(player.snapshot().position, Some(9.5));
    assert!(library.app.playback_song_is_playable(song));
}
