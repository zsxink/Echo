//! Offline restart, search, edits, playback and reconnect reconciliation.
use super::runtime_support::{RuntimeFixture, SONG};
use super::support::OfflineLibrary;
use super::sync_support;
use echo_core::application::object_store::Catalog;
use echo_core::application::overlay::SaveSongOverlay;
use echo_core::application::ports::{SongOverrideValues, SongRepository};
use echo_core::application::root_switch::Blockers;
use echo_core::application::scan::{ScanDeps, ScanSupervisor};
use echo_core::domain::catalog::SongSort;
use echo_core::domain::entities::SongAvailability;
use echo_core::domain::ids::{PlaylistId, SongId};
use echo_core::domain::library::{PortableRecord, RecordKind, OBJECT_STORE_VERSION};
use echo_core::domain::object_store::Record;
use echo_core::domain::state::PlaybackState;
use echo_core::infrastructure::filesystem::RootRegistry;
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_desktop::platform::dialogs::TestDialogs;
use echo_desktop::platform::trash::DesktopTrash;
use echo_desktop::player::port::PlayerPort;
use echo_desktop::player::queue::ViewContext;
use echo_desktop::runtime::object_store::{
    EventOutcome, FailureKind, ObjectStoreEvent, RoundOutcome, WaitOutcome,
};
use echo_desktop::runtime::services::AppServices;
use echo_desktop::runtime::StartupSupervisor;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn build_app(
    deps: &Arc<ScanDeps>,
    registry: &RootRegistry,
    database: &Arc<SqliteDatabase>,
) -> AppServices {
    let startup = Arc::new(StartupSupervisor::new());
    let supervisor = ScanSupervisor::new();
    startup
        .run_recovery(deps, &supervisor, &DesktopTrash::default())
        .unwrap();
    startup.on_ready();
    AppServices::with_runtime(
        deps.clone(),
        supervisor,
        startup,
        Arc::new(TestDialogs::cancelling()),
        registry.clone(),
        database.clone(),
        Blockers::new(),
    )
}

#[test]
#[allow(clippy::too_many_lines)] // One end-to-end offline lifecycle check.
fn offline_restart_search_and_offline_edits_survive_reopen() {
    let library = OfflineLibrary::new();
    let first = library.import_fixture_kind("flac");
    let second = library.import_fixture_kind("mp3");
    let setup = sync_support::configure_sync(&library, first);
    assert_eq!(
        library
            .control
            .read_manifest(library.root)
            .unwrap()
            .unwrap()
            .format_version,
        OBJECT_STORE_VERSION
    );
    let remote_before = Catalog::load(&setup.store).unwrap().snapshot().head.version;

    // A disconnected object store fails the round at connect time without
    // mutating the remote catalog or blocking local use.
    let event = setup.runtime.notify(ObjectStoreEvent::ManualSync);
    assert!(matches!(event, EventOutcome::Started(_)));
    let WaitOutcome::Completed(summary) = setup.runtime.wait(Duration::from_secs(5)) else {
        panic!("offline round did not settle");
    };
    assert!(
        matches!(
            summary.outcome,
            RoundOutcome::Failed(ref failure) if failure.kind == FailureKind::Network
        ),
        "expected offline network failure, got {:?}",
        summary.outcome
    );
    assert_eq!(setup.transport.connects(), 1);
    assert_eq!(
        Catalog::load(&setup.store).unwrap().snapshot().head.version,
        remote_before
    );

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

    let audio_path = library.audio_path(first);
    let audio_before = library.audio_bytes(first);
    let modified_before = std::fs::metadata(&audio_path).unwrap().modified().unwrap();

    let favorite = library.app.set_favorite(first, true).unwrap();
    assert!(favorite.favorite);
    let playlist: PlaylistId = library
        .app
        .create_playlist(library.root, "Offline playlist")
        .unwrap()
        .parse()
        .unwrap();
    library.app.add_to_playlists(first, &[playlist]).unwrap();
    let values = SongOverrideValues {
        title: Some("Offline edited title".into()),
        artist: Some("Offline edited artist".into()),
        album: Some("Offline edited album".into()),
        lyrics_text: Some("[00:05.00]offline edited lyric".into()),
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
    assert_eq!(detail.title.as_deref(), Some("Offline edited title"));
    assert_eq!(detail.artist.as_deref(), Some("Offline edited artist"));
    assert_eq!(detail.album.as_deref(), Some("Offline edited album"));
    assert_eq!(detail.lyrics, "Override");
    assert!(detail.favorite);
    assert_eq!(detail.availability, "available");
    assert_eq!(
        library.app.get_lyrics(first).unwrap().lines[0].text,
        "offline edited lyric"
    );
    let members = library.app.playlist_members(playlist).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].id, first.to_string());
    assert_eq!(
        library
            .app
            .search("tone", false, None, SongSort::default(), None, 16)
            .unwrap()
            .total_count,
        2
    );
    assert_eq!(library.audio_bytes(first), audio_before);
    assert_eq!(
        std::fs::metadata(&audio_path).unwrap().modified().unwrap(),
        modified_before
    );

    let event = setup.runtime.notify(ObjectStoreEvent::SavedEdit);
    assert!(matches!(event, EventOutcome::Started(_)));
    let WaitOutcome::Completed(summary) = setup.runtime.wait(Duration::from_secs(5)) else {
        panic!("offline edit round did not settle");
    };
    assert!(matches!(
        summary.outcome,
        RoundOutcome::Failed(ref failure) if failure.kind == FailureKind::Network
    ));
    assert_eq!(summary.pending_candidates, 4);
    assert_eq!(summary.pending_operations, 0);
    assert_eq!(setup.transport.connects(), 2);
    assert_eq!(
        Catalog::load(&setup.store).unwrap().snapshot().head.version,
        remote_before
    );

    drop(setup);
    let library = library.reopen();
    assert_eq!(
        library
            .control
            .read_manifest(library.root)
            .unwrap()
            .unwrap()
            .format_version,
        OBJECT_STORE_VERSION
    );
    let page = library
        .app
        .search("tone", false, None, SongSort::default(), None, 16)
        .unwrap();
    assert_eq!(page.total_count, 2);
    let page = library
        .app
        .search("flac", false, None, SongSort::default(), None, 16)
        .unwrap();
    assert_eq!(page.total_count, 1);
    assert_eq!(page.items[0].id, first.to_string());

    let detail = library.app.song_detail(first).unwrap();
    assert_eq!(detail.title.as_deref(), Some("Offline edited title"));
    assert_eq!(detail.artist.as_deref(), Some("Offline edited artist"));
    assert_eq!(detail.album.as_deref(), Some("Offline edited album"));
    assert_eq!(detail.lyrics, "Override");
    assert!(detail.favorite);
    assert_eq!(detail.availability, "available");
    assert_eq!(
        library.app.get_lyrics(first).unwrap().lines[0].text,
        "offline edited lyric"
    );
    let members = library.app.playlist_members(playlist).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].id, first.to_string());
    let playlist_id = playlist.to_string();
    let playlists = library.app.playlists().unwrap();
    assert_eq!(
        playlists
            .iter()
            .filter(|view| view.id == playlist_id)
            .count(),
        1
    );
    assert_eq!(
        playlists
            .iter()
            .find(|view| view.id == playlist_id)
            .unwrap()
            .member_count,
        1
    );
    assert_eq!(library.audio_bytes(first), audio_before);
    assert!(library.app.playback_song_is_playable(first));
    assert!(library.app.playback_song_is_playable(second));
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
            if record.title.as_deref() == Some("Offline edited title")
    ));
    assert!(matches!(
        library
            .control
            .read_record(library.root, RecordKind::Playlist, &playlist.to_string())
            .unwrap(),
        Some(PortableRecord::Playlist(record))
            if record.display_name == "Offline playlist"
    ));

    let songs = library
        .app
        .resolve_library_playback_context("all", "", SongSort::default(), first)
        .unwrap();
    assert_eq!(songs.len(), 2);
    let selected_index = songs.iter().position(|id| *id == first).unwrap();
    let (player, _port, coordinator) = super::playback::controller();
    {
        let mut coord = coordinator.lock().unwrap();
        coord
            .play_context(&ViewContext {
                songs,
                selected_index,
            })
            .unwrap();
        coord.seek(14.25);
        assert_eq!(player.snapshot().position, Some(14.25));
        assert!(coord.advance_to_next().is_some());
        coord.seek(21.5);
    }
    assert_eq!(player.snapshot().state, PlaybackState::Playing);
    assert_eq!(player.snapshot().position, Some(21.5));
    assert_ne!(player.last_loaded_song(), Some(first));
}

#[test]
#[allow(clippy::too_many_lines)] // One offline-edit-to-reconnect reconciliation check.
fn offline_edits_sync_without_loss_or_conflict_after_reconnect() {
    let RuntimeFixture {
        dir: _dir,
        library_path,
        root,
        vault_store,
        store,
        deps,
        database,
        registry,
        ..
    } = RuntimeFixture::new();
    let app = build_app(&deps, &registry, &database);
    let song = SongId::from_uuid(SONG);
    let mut record = SongRepository::by_id(database.as_ref(), song)
        .unwrap()
        .expect("fixture song exists");
    record.apply_metadata(
        Some("Runtime song".into()),
        Some("Runtime artist".into()),
        None,
        Some(Duration::from_secs(1)),
    );
    SongRepository::upsert(database.as_ref(), &record).unwrap();
    SongRepository::set_availability(database.as_ref(), song, SongAvailability::Available).unwrap();
    let audio_source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/tone-short.flac");
    std::fs::copy(audio_source, library_path.join("song.flac")).unwrap();

    let page = app
        .search("Runtime", false, None, SongSort::default(), None, 16)
        .unwrap();
    assert_eq!(page.total_count, 1);
    assert_eq!(page.items[0].id, song.to_string());
    assert_eq!(page.items[0].title.as_deref(), Some("Runtime song"));
    assert_eq!(page.items[0].availability, "available");

    let transport = Arc::new(sync_support::ProbeTransport::offline(Some(store.clone())));
    let runtime = sync_support::build_runtime_for_parts(
        &deps,
        &database,
        vault_store.clone(),
        transport.clone(),
    );

    let favorite = app.set_favorite(song, true).unwrap();
    assert!(favorite.favorite);
    let playlist: PlaylistId = app
        .create_playlist(root, "Offline playlist")
        .unwrap()
        .parse()
        .unwrap();
    app.add_to_playlists(song, &[playlist]).unwrap();
    database
        .flush_library_projection(root, Duration::from_secs(5))
        .unwrap();
    assert_eq!(app.playlist_members(playlist).unwrap().len(), 1);

    let event = runtime.notify(ObjectStoreEvent::ManualSync);
    assert!(matches!(event, EventOutcome::Started(_)));
    let WaitOutcome::Completed(summary) = runtime.wait(Duration::from_secs(5)) else {
        panic!("offline round did not settle");
    };
    assert!(
        matches!(
            summary.outcome,
            RoundOutcome::Failed(ref failure) if failure.kind == FailureKind::Network
        ),
        "expected offline network failure, got {:?}",
        summary.outcome
    );
    assert_eq!(summary.pending_candidates, 3);
    assert_eq!(summary.pending_operations, 0);
    assert_eq!(transport.connects(), 1);
    assert_eq!(store.head_version(), Some(100));
    assert_eq!(store.publications(), 0);

    drop(app);
    drop(runtime);
    let restarted = build_app(&deps, &registry, &database);
    assert!(restarted.song_detail(song).unwrap().favorite);
    let playlists = restarted.playlists().unwrap();
    assert_eq!(playlists.len(), 1);
    assert_eq!(playlists[0].name, "Offline playlist");
    assert_eq!(playlists[0].member_count, 1);
    let members = restarted.playlist_members(playlist).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].id, song.to_string());

    transport.set_online(true);
    let runtime =
        sync_support::build_runtime_for_parts(&deps, &database, vault_store, transport.clone());
    let event = runtime.notify(ObjectStoreEvent::ManualSync);
    assert!(matches!(event, EventOutcome::Started(_)));
    let WaitOutcome::Completed(summary) = runtime.wait(Duration::from_secs(5)) else {
        panic!("reconnect round did not settle");
    };
    assert_eq!(summary.outcome, RoundOutcome::Synced { version: 101 });
    assert_eq!(summary.pending_candidates, 0);
    assert_eq!(summary.pending_operations, 0);
    assert!(summary.offline_complete);
    assert_eq!(transport.connects(), 2);
    assert_eq!(store.head_version(), Some(101));
    assert_eq!(store.publications(), 1);

    let remote = Catalog::load(store.as_ref()).unwrap();
    assert!(remote.records().any(|record| matches!(
        record,
        Record::Favorite {
            song_id,
            liked: true
        } if *song_id == SONG
    )));
    assert!(remote.records().any(|record| matches!(
        record,
        Record::Playlist {
            playlist_id,
            name,
            ..
        } if *playlist_id == playlist.as_uuid() && name == "Offline playlist"
    )));
    assert!(remote.records().any(|record| matches!(
        record,
        Record::Member {
            playlist_id,
            song_id,
            ..
        } if *playlist_id == playlist.as_uuid() && *song_id == SONG
    )));

    database
        .flush_library_projection(root, Duration::from_secs(5))
        .unwrap();
    let detail = restarted.song_detail(song).unwrap();
    assert!(detail.favorite);
    assert_eq!(detail.title.as_deref(), Some("Runtime song"));
    let playlists = restarted.playlists().unwrap();
    assert_eq!(playlists.len(), 1);
    assert_eq!(playlists[0].name, "Offline playlist");
    assert_eq!(playlists[0].member_count, 1);
    assert_eq!(restarted.playlist_members(playlist).unwrap().len(), 1);

    let event = runtime.notify(ObjectStoreEvent::ManualSync);
    assert!(matches!(event, EventOutcome::Started(_)));
    let WaitOutcome::Completed(summary) = runtime.wait(Duration::from_secs(5)) else {
        panic!("idempotent round did not settle");
    };
    assert_eq!(summary.outcome, RoundOutcome::Synced { version: 101 });
    assert_eq!(summary.pending_candidates, 0);
    assert_eq!(store.publications(), 1);
    assert_eq!(store.head_version(), Some(101));

    // Overlay edits are local durable edits. Reconnecting must retain them
    // without conflict even when outbound admission leaves them pending.
    let overlay = SongOverrideValues {
        title: Some("Runtime overlay title".into()),
        artist: Some("Runtime overlay artist".into()),
        album: None,
        lyrics_text: Some("[00:05.00]runtime overlay lyric".into()),
    };
    SaveSongOverlay {
        control: deps.control.as_ref(),
        songs: deps.songs.as_ref(),
        unit: deps.uow.as_ref(),
        parser: deps.lyrics_parser.as_ref(),
        device: deps.device_id.current_device_id(),
    }
    .execute(root, song, &overlay)
    .unwrap();
    database
        .flush_library_projection(root, Duration::from_secs(5))
        .unwrap();
    transport.set_online(false);
    let event = runtime.notify(ObjectStoreEvent::ManualSync);
    assert!(matches!(event, EventOutcome::Started(_)));
    let WaitOutcome::Completed(summary) = runtime.wait(Duration::from_secs(5)) else {
        panic!("offline overlay round did not settle");
    };
    assert!(matches!(
        summary.outcome,
        RoundOutcome::Failed(ref failure) if failure.kind == FailureKind::Network
    ));
    assert_eq!(summary.pending_candidates, 1);
    transport.set_online(true);
    let event = runtime.notify(ObjectStoreEvent::ManualSync);
    assert!(matches!(event, EventOutcome::Started(_)));
    let WaitOutcome::Completed(summary) = runtime.wait(Duration::from_secs(5)) else {
        panic!("overlay reconnect round did not settle");
    };
    assert!(
        matches!(
            summary.outcome,
            RoundOutcome::Pending | RoundOutcome::Synced { .. }
        ),
        "overlay reconnect must not conflict or fail: {:?}",
        summary.outcome
    );
    let detail = restarted.song_detail(song).unwrap();
    assert_eq!(detail.title.as_deref(), Some("Runtime overlay title"));
    assert_eq!(detail.artist.as_deref(), Some("Runtime overlay artist"));
    assert_eq!(detail.lyrics, "Override");
    assert_eq!(
        restarted.get_lyrics(song).unwrap().lines[0].text,
        "runtime overlay lyric"
    );
}
