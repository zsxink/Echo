//! Desktop offline scenarios for two shared identities over one audio file.
use super::store::{delete_g1, replace_g1_audio, G1, G2};
use super::support::OfflineLibrary;
use echo_core::application::object_store::presentation::{
    classify_external_audio_change, clean_local_original, observed_audio, resolve_shared,
    CleanupBlocker, CleanupOutcome, ExternalAudioChange, OriginalReferences, PresentationError,
};
use echo_core::application::object_store::Catalog;
use echo_core::application::overlay::SaveSongOverlay;
use echo_core::application::ports::{SongOverrideValues, SongRepository};
use echo_core::domain::ids::OperationId;
use echo_core::domain::library::PortableRecord;
use echo_core::RelativeMediaPath;
use std::path::{Path, PathBuf};
use uuid::Uuid;

fn flac_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "flac") {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn two_identities_sharing_audio_do_not_cross_contaminate_offline() {
    let library = OfflineLibrary::new();
    let song = library.import_fixture();
    let (_store, catalog, world, map) = library.shared_catalog(song);
    let applied = library
        .apply_shared_presentation(&catalog, &map, song)
        .unwrap();
    assert_eq!(applied.shared.song_id, G2);
    assert_eq!(applied.cover_key, Some(format!("cv1-{}", world.c2)));

    let detail = library.app.song_detail(song).unwrap();
    assert_eq!(detail.title.as_deref(), Some("Overlay G2"));
    assert_eq!(detail.artist.as_deref(), Some("Overlay Artist G2"));
    assert_eq!(detail.album.as_deref(), Some("Album G2"));
    assert_eq!(detail.lyrics, "Override");
    assert!(detail.has_cover);
    assert_eq!(detail.availability, "available");
    let lyrics = library.app.get_lyrics(song).unwrap();
    assert_eq!(lyrics.source.as_deref(), Some("override"));
    assert_eq!(lyrics.lines.len(), 1);
    assert_eq!(lyrics.lines[0].text, "G2 shared lyric");
    assert!(!lyrics.lines.iter().any(|line| line.text.contains("G1")));
    let keys = library.app.cover_keys(&[song]).unwrap();
    assert_eq!(
        keys.get(&song.to_string()).map(String::as_str),
        Some(format!("cv1-{}", world.c2).as_str())
    );

    // G1 still owns distinct lyrics, cover and overlay values in the same
    // catalog; only G2's data was materialized for the local song.
    let g1 = resolve_shared(&catalog, G1).unwrap();
    assert_eq!(g1.effective.title.as_deref(), Some("Overlay G1"));
    assert_eq!(g1.effective.lyrics_asset.as_ref().unwrap().digest, world.l1);
    assert_eq!(g1.effective.cover_asset.as_ref().unwrap().digest, world.c1);
    assert_ne!(g1.effective.lyrics_asset.as_ref().unwrap().digest, world.l2);
    assert_ne!(g1.effective.cover_asset.as_ref().unwrap().digest, world.c2);
    assert_ne!(detail.title.as_deref(), Some("Overlay G1"));

    assert!(library.app.playback_song_is_playable(song));
    let path = library.audio_path(song);
    assert!(path.exists());
    assert_eq!(std::fs::read(&path).unwrap(), library.audio_bytes(song));
}

#[test]
fn deleting_or_remotely_replacing_g1_keeps_g2_offline_playable() {
    let library = OfflineLibrary::new();
    let song = library.import_fixture();
    let (store, mut catalog, world, map) = library.shared_catalog(song);
    library
        .apply_shared_presentation(&catalog, &map, song)
        .unwrap();
    let before = library.app.song_detail(song).unwrap();
    let before_lyrics = library.app.get_lyrics(song).unwrap();
    let audio_path = library.audio_path(song);
    let original_bytes = std::fs::read(&audio_path).unwrap();
    assert_eq!(
        flac_files(&library.directory.path().join("library")).len(),
        1
    );

    let hp = replace_g1_audio(&store, &mut catalog, world);
    let mut catalog = Catalog::load(&store).unwrap();
    assert_eq!(resolve_shared(&catalog, G1).unwrap().audio, hp);
    assert_eq!(resolve_shared(&catalog, G2).unwrap().audio, world.h);
    library
        .apply_shared_presentation(&catalog, &map, song)
        .unwrap();
    let replaced = library.app.song_detail(song).unwrap();
    assert_eq!(replaced.title, before.title);
    assert_eq!(replaced.lyrics, before.lyrics);
    assert_eq!(
        library.app.get_lyrics(song).unwrap().lines,
        before_lyrics.lines
    );
    assert!(library.app.playback_song_is_playable(song));
    assert_eq!(library.audio_path(song), audio_path);
    assert_eq!(std::fs::read(&audio_path).unwrap(), original_bytes);
    assert_eq!(
        flac_files(&library.directory.path().join("library")).len(),
        1
    );

    delete_g1(&store, &mut catalog, world, hp);
    let catalog = Catalog::load(&store).unwrap();
    assert!(resolve_shared(&catalog, G1).is_err());
    assert_eq!(resolve_shared(&catalog, G2).unwrap().audio, world.h);
    library
        .apply_shared_presentation(&catalog, &map, song)
        .unwrap();
    let deleted = library.app.song_detail(song).unwrap();
    assert_eq!(deleted.title, before.title);
    assert_eq!(deleted.lyrics, before.lyrics);
    assert_eq!(
        library.app.get_lyrics(song).unwrap().lines,
        before_lyrics.lines
    );
    assert!(library.app.playback_song_is_playable(song));
    assert_eq!(library.audio_path(song), audio_path);
    assert!(audio_path.exists());
    assert_eq!(std::fs::read(&audio_path).unwrap(), original_bytes);
    assert_eq!(
        flac_files(&library.directory.path().join("library")).len(),
        1
    );

    // G2's shared reference still protects the original from cleanup.
    let entity = SongRepository::by_id(library.database.as_ref(), song)
        .unwrap()
        .unwrap();
    let refs = OriginalReferences::for_audio(&catalog, world.h).with_local_song(&entity, world.h);
    assert!(refs.shared_songs.contains(&G2));
    assert!(!refs.shared_songs.contains(&G1));
    let relative: RelativeMediaPath = library.relative_path(song);
    assert!(matches!(
        clean_local_original(
            library.root,
            &relative,
            world.h,
            &refs,
            library.deps.fs.as_ref(),
            library.deps.hasher.as_ref(),
        ),
        Err(PresentationError::CleanupBlocked { .. })
    ));
    assert!(audio_path.exists());
}

#[test]
fn external_ambiguous_change_preserves_conflict_and_never_writes_tags() {
    let library = OfflineLibrary::new();
    let song = library.import_fixture();
    let (store, mut catalog, world, map) = library.shared_catalog(song);
    library
        .apply_shared_presentation(&catalog, &map, song)
        .unwrap();
    let audio_path = library.audio_path(song);
    let external_bytes = b"external tool rewrote shared audio bytes";
    std::fs::write(&audio_path, external_bytes).unwrap();
    let observed = observed_audio(external_bytes);
    let change = classify_external_audio_change(&catalog, world.h, observed);
    match &change {
        ExternalAudioChange::Ambiguous {
            owners,
            declared,
            observed: seen,
        } => {
            assert_eq!(owners, &vec![G1, G2]);
            assert_eq!(*declared, world.h);
            assert_eq!(*seen, observed);
        }
        other => panic!("expected ambiguous conflict, got {other:?}"),
    }
    assert!(change.requires_conflict());
    assert_eq!(change.owners(), &[G1, G2]);

    // Echo applies metadata by identity but leaves actual bytes and the
    // original declaration untouched; it never writes tags back.
    library
        .apply_shared_presentation(&catalog, &map, song)
        .unwrap();
    assert_eq!(std::fs::read(&audio_path).unwrap(), external_bytes);
    assert_eq!(resolve_shared(&catalog, G1).unwrap().audio, world.h);
    assert_eq!(resolve_shared(&catalog, G2).unwrap().audio, world.h);
    assert_eq!(
        library.app.song_detail(song).unwrap().title.as_deref(),
        Some("Overlay G2")
    );
    assert_eq!(
        library.app.get_lyrics(song).unwrap().lines[0].text,
        "G2 shared lyric"
    );
    assert!(library.app.playback_song_is_playable(song));

    // Once only G2 remains an owner, the same external digest is a single
    // owner re-verification instead of an ambiguous conflict.
    delete_g1(&store, &mut catalog, world, world.h);
    let catalog = Catalog::load(&store).unwrap();
    let single = classify_external_audio_change(&catalog, world.h, observed);
    match &single {
        ExternalAudioChange::SingleOwner {
            owner,
            declared,
            observed: seen,
        } => {
            assert_eq!(*owner, G2);
            assert_eq!(*declared, world.h);
            assert_eq!(*seen, observed);
        }
        other => panic!("expected single owner, got {other:?}"),
    }
    assert!(!single.requires_conflict());
    assert_eq!(single.owners(), &[G2]);
    assert_eq!(std::fs::read(&audio_path).unwrap(), external_bytes);
}

#[test]
fn overlay_edit_does_not_copy_or_rewrite_audio() {
    let library = OfflineLibrary::new();
    let song = library.import_fixture();
    let (_store, catalog, _world, map) = library.shared_catalog(song);
    library
        .apply_shared_presentation(&catalog, &map, song)
        .unwrap();
    let audio_path = library.audio_path(song);
    let before_bytes = std::fs::read(&audio_path).unwrap();
    let before_modified = std::fs::metadata(&audio_path).unwrap().modified().unwrap();
    assert_eq!(
        flac_files(&library.directory.path().join("library")).len(),
        1
    );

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
    .execute(library.root, song, &values)
    .unwrap();
    let detail = library.app.song_detail(song).unwrap();
    assert_eq!(detail.title.as_deref(), Some("Offline edited title"));
    assert_eq!(detail.artist.as_deref(), Some("Offline edited artist"));
    assert_eq!(detail.album.as_deref(), Some("Offline edited album"));
    assert_eq!(detail.lyrics, "Override");
    assert_eq!(
        library.app.get_lyrics(song).unwrap().lines[0].text,
        "offline edited lyric"
    );
    assert_eq!(std::fs::read(&audio_path).unwrap(), before_bytes);
    assert_eq!(
        std::fs::metadata(&audio_path).unwrap().modified().unwrap(),
        before_modified
    );
    assert_eq!(library.audio_path(song), audio_path);
    assert_eq!(
        flac_files(&library.directory.path().join("library")).len(),
        1
    );
    assert!(library.app.playback_song_is_playable(song));
    assert!(matches!(
        library
            .control
            .read_record(library.root, echo_core::domain::library::RecordKind::Override, &song.to_string())
            .unwrap(),
        Some(PortableRecord::Override(record))
            if record.song_uuid == song.as_uuid()
                && record.title.as_deref() == Some("Offline edited title")
    ));
}

#[test]
fn cleanup_blocked_until_last_reference_released() {
    let library = OfflineLibrary::new();
    let song = library.import_fixture();
    let (_store, catalog, world, _map) = library.shared_catalog(song);
    let entity = SongRepository::by_id(library.database.as_ref(), song)
        .unwrap()
        .unwrap();
    let relative: RelativeMediaPath = library.relative_path(song);
    let audio_path = library.audio_path(song);
    let original = std::fs::read(&audio_path).unwrap();
    let pending = OperationId::from_uuid(Uuid::from_u128(201));
    let conflict = Uuid::from_u128(202);
    let recovery = OperationId::from_uuid(Uuid::from_u128(203));
    let mut refs = OriginalReferences::for_audio(&catalog, world.h)
        .with_local_song(&entity, world.h)
        .with_playback(song)
        .with_pending_edit(pending)
        .with_conflict(conflict)
        .with_recovery(recovery);
    let blockers = refs.blockers();
    assert!(blockers.contains(&CleanupBlocker::SharedSong(G1)));
    assert!(blockers.contains(&CleanupBlocker::SharedSong(G2)));
    assert!(blockers.contains(&CleanupBlocker::LocalSong(song)));
    assert!(blockers.contains(&CleanupBlocker::Playback(song)));
    assert!(blockers.contains(&CleanupBlocker::PendingEdit(pending)));
    assert!(blockers.contains(&CleanupBlocker::Conflict(conflict)));
    assert!(blockers.contains(&CleanupBlocker::Recovery(recovery)));
    assert!(matches!(
        clean_local_original(
            library.root,
            &relative,
            world.h,
            &refs,
            library.deps.fs.as_ref(),
            library.deps.hasher.as_ref(),
        ),
        Err(PresentationError::CleanupBlocked { .. })
    ));
    assert!(audio_path.exists());

    refs.shared_songs.remove(&G1);
    assert!(matches!(
        clean_local_original(
            library.root,
            &relative,
            world.h,
            &refs,
            library.deps.fs.as_ref(),
            library.deps.hasher.as_ref(),
        ),
        Err(PresentationError::CleanupBlocked { .. })
    ));
    refs.shared_songs.remove(&G2);
    refs.local_songs.remove(&song);
    refs.playback.remove(&song);
    refs.pending_edits.remove(&pending);
    refs.conflicts.remove(&conflict);
    refs.recovery.remove(&recovery);
    assert!(refs.can_clean());

    std::fs::write(&audio_path, b"mismatched managed bytes").unwrap();
    assert!(matches!(
        clean_local_original(
            library.root,
            &relative,
            world.h,
            &refs,
            library.deps.fs.as_ref(),
            library.deps.hasher.as_ref(),
        ),
        Err(PresentationError::CleanupContentMismatch { .. })
    ));
    assert_eq!(
        std::fs::read(&audio_path).unwrap(),
        b"mismatched managed bytes"
    );
    std::fs::write(&audio_path, &original).unwrap();
    assert_eq!(
        clean_local_original(
            library.root,
            &relative,
            world.h,
            &refs,
            library.deps.fs.as_ref(),
            library.deps.hasher.as_ref(),
        )
        .unwrap(),
        CleanupOutcome::Removed
    );
    assert!(!audio_path.exists());
}
