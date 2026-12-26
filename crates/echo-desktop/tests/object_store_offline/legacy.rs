//! Regression checks for existing local-only libraries without object-store sync.
use super::playback;
use super::support::OfflineLibrary;
use super::sync_support;
use echo_core::application::overlay::SaveSongOverlay;
use echo_core::application::ports::SongOverrideValues;
use echo_core::domain::catalog::SongSort;
use echo_core::domain::ids::PlaylistId;
use echo_core::domain::library::durability::StateKind;
use echo_core::domain::library::{
    PortableRecord, RecordKind, CURRENT_FORMAT_VERSION, OBJECT_STORE_VERSION,
};
use echo_core::domain::state::PlaybackState;
use echo_desktop::platform::sync_security::MemorySecretStore;
use echo_desktop::player::port::PlayerPort;
use echo_desktop::player::queue::ViewContext;
use echo_desktop::runtime::object_store::{
    EventOutcome, IgnoreReason, ObjectStoreEvent, ObjectStorePhase, WaitOutcome,
};
use std::sync::Arc;
use std::time::Duration;

#[test]
#[allow(clippy::too_many_lines)] // One legacy-library regression check.
fn legacy_local_library_without_sync_keeps_search_playback_and_edits() {
    let library = OfflineLibrary::new();
    let first = library.import_fixture_kind("flac");
    let second = library.import_fixture_kind("mp3");
    let manifest = library
        .control
        .read_manifest(library.root)
        .unwrap()
        .unwrap();
    assert_eq!(manifest.format_version, CURRENT_FORMAT_VERSION);
    assert!(manifest.format_version < OBJECT_STORE_VERSION);

    let page = library
        .app
        .search("tone", false, None, SongSort::default(), None, 16)
        .unwrap();
    assert_eq!(page.total_count, 2);
    assert!(page.items.iter().any(|song| song.id == first.to_string()));
    assert!(page.items.iter().any(|song| song.id == second.to_string()));
    let page = library
        .app
        .search("flac", false, None, SongSort::default(), None, 16)
        .unwrap();
    assert_eq!(page.total_count, 1);
    assert_eq!(page.items[0].id, first.to_string());

    let songs = library
        .app
        .resolve_library_playback_context("all", "", SongSort::default(), first)
        .unwrap();
    assert_eq!(songs.len(), 2);
    let selected_index = songs.iter().position(|id| *id == first).unwrap();
    let (player, _port, coordinator) = playback::controller();
    {
        let mut coord = coordinator.lock().unwrap();
        coord
            .play_context(&ViewContext {
                songs,
                selected_index,
            })
            .unwrap();
        assert_eq!(
            coord.current().and_then(|entry| entry.item.song_id()),
            Some(first)
        );
        assert_eq!(coord.queue().len(), 2);
        coord.seek(12.5);
        assert_eq!(player.snapshot().position, Some(12.5));
        assert!(coord.advance_to_next().is_some());
        assert_ne!(player.last_loaded_song(), Some(first));
        coord.seek(3.25);
    }
    assert_eq!(player.snapshot().state, PlaybackState::Playing);
    assert_eq!(player.snapshot().position, Some(3.25));
    assert!(library.app.playback_song_is_playable(first));
    assert!(library.app.playback_song_is_playable(second));

    let audio_path = library.audio_path(first);
    let audio_before = library.audio_bytes(first);
    let modified_before = std::fs::metadata(&audio_path).unwrap().modified().unwrap();

    let favorite = library.app.set_favorite(first, true).unwrap();
    assert!(favorite.favorite);
    let playlist: PlaylistId = library
        .app
        .create_playlist(library.root, "Legacy playlist")
        .unwrap()
        .parse()
        .unwrap();
    library.app.add_to_playlists(first, &[playlist]).unwrap();
    let values = SongOverrideValues {
        title: Some("Legacy edited title".into()),
        artist: Some("Legacy edited artist".into()),
        album: Some("Legacy edited album".into()),
        lyrics_text: Some("[00:05.00]legacy edited lyric".into()),
    };
    SaveSongOverlay {
        control: library.control.as_ref(),
        songs: library.deps.songs.as_ref(),
        unit: library.deps.uow.as_ref(),
        parser: library.deps.lyrics_parser.as_ref(),
        device: library.deps.device_id.current_device_id(),
    }
    .execute(library.root, first, &values)
    .unwrap();
    library.flush();

    let detail = library.app.song_detail(first).unwrap();
    assert_eq!(detail.title.as_deref(), Some("Legacy edited title"));
    assert_eq!(detail.artist.as_deref(), Some("Legacy edited artist"));
    assert_eq!(detail.album.as_deref(), Some("Legacy edited album"));
    assert_eq!(detail.lyrics, "Override");
    assert!(detail.favorite);
    assert_eq!(
        library.app.get_lyrics(first).unwrap().lines[0].text,
        "legacy edited lyric"
    );
    let members = library.app.playlist_members(playlist).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].id, first.to_string());
    assert_eq!(library.audio_bytes(first), audio_before);
    assert_eq!(
        std::fs::metadata(&audio_path).unwrap().modified().unwrap(),
        modified_before
    );

    assert_eq!(
        library
            .control
            .read_manifest(library.root)
            .unwrap()
            .unwrap()
            .format_version,
        CURRENT_FORMAT_VERSION
    );
    let replay = library
        .control
        .durability()
        .unwrap()
        .recover(library.root)
        .unwrap();
    assert!(!replay
        .states()
        .any(|state| state.kind == StateKind::ObjectStore));
    assert!(matches!(
        library
            .control
            .read_record(library.root, RecordKind::Favorite, &first.to_string())
            .unwrap(),
        Some(PortableRecord::Favorite(record)) if record.is_favorite
    ));
    assert!(matches!(
        library
            .control
            .read_record(library.root, RecordKind::Override, &first.to_string())
            .unwrap(),
        Some(PortableRecord::Override(record))
            if record.title.as_deref() == Some("Legacy edited title")
    ));

    let transport = Arc::new(sync_support::ProbeTransport::offline(None));
    let runtime = sync_support::build_runtime(
        &library,
        Arc::new(MemorySecretStore::default()),
        transport.clone(),
    );
    for event in [
        ObjectStoreEvent::ManualSync,
        ObjectStoreEvent::ForegroundResumed,
        ObjectStoreEvent::NetworkRestored,
        ObjectStoreEvent::SavedEdit,
        ObjectStoreEvent::BusinessUpdate,
        ObjectStoreEvent::Enabled,
    ] {
        let outcome = runtime.notify(event);
        assert_eq!(
            outcome,
            EventOutcome::Ignored(IgnoreReason::Unconfigured),
            "event {event:?} should be ignored without configuration"
        );
    }
    assert_eq!(transport.connects(), 0);
    assert_eq!(runtime.wait(Duration::from_millis(30)), WaitOutcome::Idle);
    assert!(runtime.status().active_round.is_none());
    assert_eq!(runtime.status().phase, ObjectStorePhase::Unconfigured);
    assert_eq!(
        library
            .control
            .read_manifest(library.root)
            .unwrap()
            .unwrap()
            .format_version,
        CURRENT_FORMAT_VERSION
    );
    drop(runtime);
    drop(transport);

    let library = library.reopen();
    assert_eq!(
        library
            .control
            .read_manifest(library.root)
            .unwrap()
            .unwrap()
            .format_version,
        CURRENT_FORMAT_VERSION
    );
    let replay = library
        .control
        .durability()
        .unwrap()
        .recover(library.root)
        .unwrap();
    assert!(!replay
        .states()
        .any(|state| state.kind == StateKind::ObjectStore));
    assert_eq!(
        library
            .app
            .search("tone", false, None, SongSort::default(), None, 16)
            .unwrap()
            .total_count,
        2
    );
    let page = library
        .app
        .search("flac", false, None, SongSort::default(), None, 16)
        .unwrap();
    assert_eq!(page.total_count, 1);
    assert_eq!(page.items[0].id, first.to_string());
    let detail = library.app.song_detail(first).unwrap();
    assert_eq!(detail.title.as_deref(), Some("Legacy edited title"));
    assert_eq!(detail.lyrics, "Override");
    assert!(detail.favorite);
    assert_eq!(
        library.app.get_lyrics(first).unwrap().lines[0].text,
        "legacy edited lyric"
    );
    assert_eq!(library.app.playlist_members(playlist).unwrap().len(), 1);
    assert_eq!(library.audio_bytes(first), audio_before);
    assert!(library.app.playback_song_is_playable(first));
    assert!(library.app.playback_song_is_playable(second));
    let songs = library
        .app
        .resolve_library_playback_context("all", "", SongSort::default(), first)
        .unwrap();
    assert_eq!(songs.len(), 2);
    assert!(songs.contains(&first));
    assert!(songs.contains(&second));
}
