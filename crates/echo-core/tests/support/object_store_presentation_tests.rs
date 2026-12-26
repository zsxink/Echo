//! T07/T08 presentation, deletion/replacement and cleanup guarantees.
#![allow(clippy::too_many_lines)]
use super::presentation::{
    apply_presentation, configure_control, confirm_selected, delete_g1, delete_g2, detail,
    insert_local_song, local_fixture, lyrics, publish_shared, replace_g1_audio, set_verified,
    write_root_file, H2_BYTES, HP_BYTES, H_BYTES,
};
use super::{G1, G2, OTHER, W};
use echo_core::application::detail::LyricsAvailability;
use echo_core::application::object_store::presentation::{
    classify_external_audio_change, clean_local_original, layout_conflicts, observed_audio,
    resolve_local, resolve_shared, CleanupBlocker, CleanupOutcome, ExternalAudioChange,
    LayoutConflict, LocalSongLayout, OriginalReferences, PresentationApplier, PresentationError,
};
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::overlay::SaveSongOverlay;
use echo_core::application::ports::{
    ControlPlanePort, CoverRepository, DeviceIdProvider, LibraryRepository, SongOverrideValues,
    SongRepository,
};
use echo_core::domain::entities::{LibraryRoot, SongAvailability};
use echo_core::domain::ids::{OperationId, SongId};
use echo_core::domain::library::{PortableRecord, RecordKind};
use echo_core::infrastructure::filesystem::{
    Blake3ContentHasher, RootConstrainedFileSystem, RootControlPlane, RootRegistry,
};
use echo_core::infrastructure::metadata::{DiskCoverCache, LrcLyricsParser};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_core::RelativeMediaPath;
use std::sync::Arc;

#[test]
fn t07_two_shared_identities_sharing_audio_resolve_own_presentation_by_uuid() {
    let mut f = local_fixture(&[(W, "w.flac", H_BYTES), (OTHER, "other.flac", H_BYTES)]);
    let world = publish_shared(&mut f);
    set_verified(&mut f, &[(W, H_BYTES), (OTHER, H_BYTES)]);
    confirm_selected(&f, &[(W, G2), (OTHER, G1)]);
    let map = f.journal().identities().unwrap();
    assert_eq!(map.by_local(W).unwrap().shared, G2);
    assert_eq!(map.by_local(OTHER).unwrap().shared, G1);

    let g1 = resolve_shared(&f.catalog, G1).unwrap();
    let g2 = resolve_shared(&f.catalog, G2).unwrap();
    assert_eq!(g1.audio, world.h);
    assert_eq!(g2.audio, world.h);
    assert_eq!(g1.effective.title.as_deref(), Some("Overlay G1"));
    assert_eq!(g2.effective.title.as_deref(), Some("Overlay G2"));
    assert_eq!(g1.effective.artist.as_deref(), Some("Artist G1"));
    assert_eq!(g2.effective.artist.as_deref(), Some("Overlay Artist G2"));
    assert_eq!(g1.effective.album.as_deref(), Some("Overlay Album G1"));
    assert_eq!(g2.effective.album.as_deref(), Some("Album G2"));
    assert_eq!(
        g1.effective.lyrics_asset.as_ref().unwrap().digest,
        world.l1_overlay
    );
    assert_eq!(
        g2.effective.lyrics_asset.as_ref().unwrap().digest,
        world.l2_overlay
    );
    assert_eq!(g1.effective.cover_asset.as_ref().unwrap().digest, world.c1);
    assert_eq!(g2.effective.cover_asset.as_ref().unwrap().digest, world.c2);
    assert_ne!(g1.effective, g2.effective);

    // The same local `.lrc` basename next to the shared audio path is only an
    // import clue; it never derives either identity's lyrics.
    write_root_file(&f, "shared/same.lrc", b"[00:00.00]WRONG SAME NAME SIDECAR");
    let again = resolve_local(&f.catalog, &map, W).unwrap();
    assert_eq!(again.shared.song_id, G2);
    assert_eq!(
        again.shared.effective.lyrics_asset.unwrap().digest,
        world.l2_overlay
    );
    let other = resolve_local(&f.catalog, &map, OTHER).unwrap();
    assert_eq!(other.shared.song_id, G1);
    assert_eq!(
        other.shared.effective.lyrics_asset.unwrap().digest,
        world.l1_overlay
    );

    // Shared catalog pages contain no local UUIDs or absolute paths.
    let root_text = f.dir.path().to_string_lossy().to_string();
    for bytes in f.store.0.lock().unwrap().objects.values() {
        let wire = String::from_utf8_lossy(bytes);
        assert!(!wire.contains(&W.to_string()));
        assert!(!wire.contains(&OTHER.to_string()));
        assert!(!wire.contains(&root_text));
    }
}

#[test]
fn t07_presentation_applier_isolates_identity_and_rebuilds_by_identity() {
    let mut f = local_fixture(&[(W, "library/track.flac", H_BYTES)]);
    configure_control(&f);
    let world = publish_shared(&mut f);
    set_verified(&mut f, &[(W, H_BYTES)]);
    confirm_selected(&f, &[(W, G2)]);
    let local = insert_local_song(&f, W, "library/track.flac", H_BYTES, "Local W");
    let audio_path = write_root_file(&f, "library/track.flac", H_BYTES);
    write_root_file(&f, "library/track.lrc", b"[00:00.00]WRONG LOCAL SIDECAR");
    let map = f.journal().identities().unwrap();
    let cache = DiskCoverCache::new(f.dir.path().join("covers")).unwrap();

    let applied = apply_presentation(&f, &f.catalog, &map, &cache, local).unwrap();
    assert_eq!(applied.shared.song_id, G2);
    assert_eq!(applied.cover_key, Some(format!("cv1-{}", world.c2)));
    assert_eq!(std::fs::read(&audio_path).unwrap(), H_BYTES);

    let song = detail(&f, local);
    assert_eq!(song.title.as_deref(), Some("Overlay G2"));
    assert_eq!(song.artist.as_deref(), Some("Overlay Artist G2"));
    assert_eq!(song.album.as_deref(), Some("Album G2"));
    assert!(song.has_cover);
    assert_eq!(song.lyrics, LyricsAvailability::Override);
    let shown = lyrics(&f, local);
    assert_eq!(shown.source.as_deref(), Some("override"));
    assert!(shown.timed);
    let text: Vec<&str> = shown.lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(text, ["G2 overlay lyric"]);
    assert!(!text
        .iter()
        .any(|line| line.contains("G1") || line.contains("WRONG")));
    let cover = f.db.cover_of(local).unwrap().unwrap();
    assert_eq!(cover.content_hash, world.c2.to_string());
    assert_eq!(cover.asset_key, format!("cv1-{}", world.c2));

    // The durable override record is local-only: it carries W and no shared
    // UUID, absolute path, or copied audio resource.
    let replay = f.control.durability().unwrap().recover(f.root).unwrap();
    let root_text = f.dir.path().to_string_lossy().to_string();
    let mut found = false;
    for commit in &replay.commits {
        let has_override = commit
            .batch
            .records
            .iter()
            .any(|envelope| matches!(envelope.record(), PortableRecord::Override(_)));
        if !has_override {
            continue;
        }
        for envelope in &commit.batch.records {
            if let PortableRecord::Override(record) = envelope.record() {
                assert_eq!(record.song_uuid, W);
                assert!(record
                    .lyrics_text
                    .as_deref()
                    .is_some_and(|value| value.contains("G2 overlay lyric")));
                found = true;
                assert!(commit.batch.resources.is_empty());
            }
        }
        let wire = serde_json::to_string(&commit.batch).unwrap();
        assert!(!wire.contains(&G2.to_string()));
        assert!(!wire.contains(&root_text));
    }
    assert!(found);

    // Clearing SQLite and recovering from the directory still resolves the
    // confirmed identity, then reapplying G2 restores its own presentation.
    let fresh = SqliteDatabase::open(f.dir.path().join("rebuilt")).unwrap();
    LibraryRepository::upsert(
        &fresh,
        &LibraryRoot::new(f.root, f.dir.path().join("local"), true, true),
    )
    .unwrap();
    let registry = RootRegistry::new();
    registry.register(f.root, f.dir.path().join("local"));
    let control = RootControlPlane::new(registry);
    let journal = Journal {
        projection: &fresh,
        control: &control,
        ..f.journal()
    };
    journal.recover().unwrap();
    assert_eq!(
        fresh.object_store_identities(f.root, f.scope).unwrap(),
        Some(map)
    );
    assert!(SongRepository::by_id(&fresh, local).unwrap().is_some());
    SongRepository::set_availability(&fresh, local, SongAvailability::Available).unwrap();
    fresh.configure_library_control(Arc::new(control.clone()));
    let rebuilt_map = fresh
        .object_store_identities(f.root, f.scope)
        .unwrap()
        .unwrap();
    let fresh_cache = DiskCoverCache::new(f.dir.path().join("covers-rebuilt")).unwrap();
    let parser = LrcLyricsParser;
    PresentationApplier {
        control: &control,
        songs: &fresh,
        unit: &fresh,
        parser: &parser,
        cover_cache: &fresh_cache,
        device: &fresh,
        root: f.root,
    }
    .apply(&f.catalog, &rebuilt_map, local)
    .unwrap();
    let rebuilt_detail = echo_core::application::detail::GetSongDetail::new(&fresh, &fresh, &fresh)
        .execute(local)
        .unwrap();
    assert_eq!(rebuilt_detail.title.as_deref(), Some("Overlay G2"));
    assert_eq!(rebuilt_detail.lyrics, LyricsAvailability::Override);
    assert!(rebuilt_detail.has_cover);
    let rebuilt_lyrics = echo_core::application::detail::GetSongLyrics::new(&fresh)
        .execute(local)
        .unwrap();
    assert_eq!(rebuilt_lyrics.lines[0].text, "G2 overlay lyric");
    assert_eq!(std::fs::read(&audio_path).unwrap(), H_BYTES);
}

#[test]
fn t07_unrepresentable_layout_preserves_records_and_reports_conflict() {
    let mut f = local_fixture(&[(W, "w.flac", H_BYTES), (OTHER, "other.flac", H_BYTES)]);
    configure_control(&f);
    let world = publish_shared(&mut f);
    set_verified(&mut f, &[(W, H_BYTES), (OTHER, H_BYTES)]);
    confirm_selected(&f, &[(W, G2), (OTHER, G1)]);
    let local = insert_local_song(&f, W, "w.flac", H_BYTES, "Local W");
    insert_local_song(&f, OTHER, "other.flac", H2_BYTES, "Local OTHER");
    let map = f.journal().identities().unwrap();

    let layouts: Vec<LocalSongLayout> =
        f.db.all_in_root(f.root)
            .unwrap()
            .iter()
            .map(|song| LocalSongLayout::from_song(&f.catalog, &map, song))
            .collect();
    let conflicts = layout_conflicts(&map, &layouts);
    let shared = conflicts
        .iter()
        .find(|conflict| matches!(conflict, LayoutConflict::SharedAudio { .. }))
        .unwrap();
    assert!(matches!(
        shared,
        LayoutConflict::SharedAudio { digest, locals, shareds, .. }
            if *digest == world.h.digest
                && locals.contains(&W)
                && locals.contains(&OTHER)
                && shareds.contains(&G1)
                && shareds.contains(&G2)
    ));
    assert!(shared.involves(W) && shared.involves(OTHER));

    let cache = DiskCoverCache::new(f.dir.path().join("covers")).unwrap();
    let error = apply_presentation(&f, &f.catalog, &map, &cache, local).unwrap_err();
    assert!(error
        .to_string()
        .contains("shared by multiple available local songs"));
    assert!(f.db.override_of(local).unwrap().is_none());
    assert!(f.db.cover_of(local).unwrap().is_none());
    assert_eq!(
        SongRepository::by_id(&f.db, local)
            .unwrap()
            .unwrap()
            .title(),
        Some("Local W")
    );
    assert_eq!(
        SongRepository::by_id(&f.db, SongId::from_uuid(OTHER))
            .unwrap()
            .unwrap()
            .title(),
        Some("Local OTHER")
    );

    let path = RelativeMediaPath::new("dup.flac").unwrap();
    let duplicate_path = vec![
        LocalSongLayout {
            local: W,
            path: path.clone(),
            audio: None,
            shared: None,
            shared_audio: None,
            available: true,
        },
        LocalSongLayout {
            local: OTHER,
            path,
            audio: None,
            shared: None,
            shared_audio: None,
            available: true,
        },
    ];
    let path_conflict = layout_conflicts(&map, &duplicate_path);
    assert!(path_conflict.iter().any(|conflict| matches!(
        conflict,
        LayoutConflict::SharedPath { locals, .. }
            if locals.contains(&W) && locals.contains(&OTHER)
    )));
}

#[test]
fn t07_remote_replace_and_delete_only_release_one_identity() {
    let mut f = local_fixture(&[(W, "library/track.flac", H_BYTES)]);
    configure_control(&f);
    let world = publish_shared(&mut f);
    set_verified(&mut f, &[(W, H_BYTES)]);
    confirm_selected(&f, &[(W, G2)]);
    let local = insert_local_song(&f, W, "library/track.flac", H_BYTES, "Local W");
    let audio_path = write_root_file(&f, "library/track.flac", H_BYTES);
    let cache = DiskCoverCache::new(f.dir.path().join("covers")).unwrap();
    let map = f.journal().identities().unwrap();
    apply_presentation(&f, &f.catalog, &map, &cache, local).unwrap();
    let before_detail = detail(&f, local);
    let before_lyrics = lyrics(&f, local);

    let hp = replace_g1_audio(&mut f, &world);
    assert_eq!(resolve_shared(&f.catalog, G1).unwrap().audio, hp);
    assert_eq!(resolve_shared(&f.catalog, G2).unwrap().audio, world.h);
    assert!(
        f.control
            .durability()
            .unwrap()
            .read_asset(f.root, &hp.digest.to_string())
            .unwrap()
            .is_none(),
        "remote replacement must not copy audio into local assets"
    );
    let g1 = resolve_shared(&f.catalog, G1).unwrap();
    assert_eq!(g1.effective.lyrics_asset.unwrap().digest, world.l1_overlay);
    assert_eq!(g1.effective.cover_asset.unwrap().digest, world.c1);
    assert_eq!(
        OriginalReferences::for_audio(&f.catalog, world.h)
            .shared_songs
            .into_iter()
            .collect::<Vec<_>>(),
        [G2]
    );
    assert_eq!(
        OriginalReferences::for_audio(&f.catalog, hp)
            .shared_songs
            .into_iter()
            .collect::<Vec<_>>(),
        [G1]
    );

    // G2 still resolves, applies and plays offline with the original bytes.
    apply_presentation(&f, &f.catalog, &map, &cache, local).unwrap();
    assert_eq!(detail(&f, local).title, before_detail.title);
    assert_eq!(detail(&f, local).lyrics, LyricsAvailability::Override);
    assert_eq!(lyrics(&f, local).lines, before_lyrics.lines);
    assert_eq!(std::fs::read(&audio_path).unwrap(), H_BYTES);

    delete_g1(&mut f, &world, hp);
    assert!(resolve_shared(&f.catalog, G1).is_err());
    assert_eq!(
        resolve_local(&f.catalog, &map, W).unwrap().shared.song_id,
        G2
    );
    apply_presentation(&f, &f.catalog, &map, &cache, local).unwrap();
    assert_eq!(detail(&f, local).title, before_detail.title);
    assert_eq!(lyrics(&f, local).lines, before_lyrics.lines);
    assert_eq!(std::fs::read(&audio_path).unwrap(), H_BYTES);
    assert!(audio_path.exists());
    assert_eq!(
        OriginalReferences::for_audio(&f.catalog, world.h)
            .shared_songs
            .into_iter()
            .collect::<Vec<_>>(),
        [G2]
    );
    assert!(OriginalReferences::for_audio(&f.catalog, hp)
        .shared_songs
        .is_empty());

    delete_g2(&mut f, &world);
    assert!(resolve_shared(&f.catalog, G2).is_err());
    assert!(matches!(
        resolve_local(&f.catalog, &map, W),
        Err(PresentationError::MissingSharedSong { .. })
    ));
    assert!(OriginalReferences::for_audio(&f.catalog, world.h)
        .shared_songs
        .is_empty());
    assert!(
        audio_path.exists(),
        "remote deletion preserves the local original"
    );
}

#[test]
fn t08_external_ambiguous_change_preserves_bytes_and_never_writes_tags() {
    let mut f = local_fixture(&[(W, "library/track.flac", H_BYTES)]);
    configure_control(&f);
    let world = publish_shared(&mut f);
    set_verified(&mut f, &[(W, H_BYTES)]);
    confirm_selected(&f, &[(W, G2)]);
    let local = insert_local_song(&f, W, "library/track.flac", H_BYTES, "Local W");
    let audio_path = write_root_file(&f, "library/track.flac", H_BYTES);
    let cache = DiskCoverCache::new(f.dir.path().join("covers")).unwrap();
    let map = f.journal().identities().unwrap();
    apply_presentation(&f, &f.catalog, &map, &cache, local).unwrap();
    let declared = resolve_shared(&f.catalog, G2).unwrap().audio;
    assert_eq!(declared, world.h);

    let unchanged = classify_external_audio_change(&f.catalog, declared, observed_audio(H_BYTES));
    assert_eq!(unchanged, ExternalAudioChange::Unchanged { audio: world.h });
    assert!(!unchanged.requires_conflict());

    let observed = observed_audio(HP_BYTES);
    let ambiguous = classify_external_audio_change(&f.catalog, declared, observed);
    match &ambiguous {
        ExternalAudioChange::Ambiguous {
            owners,
            declared: conflict_declared,
            observed: conflict_observed,
        } => {
            assert_eq!(owners, &vec![G1, G2]);
            assert_eq!(*conflict_declared, world.h);
            assert_eq!(*conflict_observed, observed);
        }
        other => panic!("expected ambiguous conflict, got {other:?}"),
    }
    assert!(ambiguous.requires_conflict());

    // An external tool rewrites the shared file. Echo keeps the actual bytes
    // and the original declaration, applies no inferred audio change, and
    // never writes tags back to the audio.
    write_root_file(&f, "library/track.flac", HP_BYTES);
    apply_presentation(&f, &f.catalog, &map, &cache, local).unwrap();
    assert_eq!(std::fs::read(&audio_path).unwrap(), HP_BYTES);
    assert_eq!(resolve_shared(&f.catalog, G1).unwrap().audio, world.h);
    assert_eq!(resolve_shared(&f.catalog, G2).unwrap().audio, world.h);
    assert_eq!(detail(&f, local).title.as_deref(), Some("Overlay G2"));

    // A single-owner ordinary audio change keeps that identity and the new
    // digest is reported for re-verification instead of ambiguous conflict.
    delete_g1(&mut f, &world, world.h);
    let single = classify_external_audio_change(&f.catalog, declared, observed);
    match &single {
        ExternalAudioChange::SingleOwner {
            owner,
            declared: single_declared,
            observed: single_observed,
        } => {
            assert_eq!(*owner, G2);
            assert_eq!(*single_declared, world.h);
            assert_eq!(*single_observed, observed);
        }
        other => panic!("expected single owner, got {other:?}"),
    }
    assert!(!single.requires_conflict());
    assert_eq!(resolve_shared(&f.catalog, G2).unwrap().audio, world.h);
    assert_eq!(std::fs::read(&audio_path).unwrap(), HP_BYTES);
}

#[test]
fn t08_overlay_edit_does_not_copy_or_rewrite_audio() {
    let mut f = local_fixture(&[(W, "library/track.flac", H_BYTES)]);
    configure_control(&f);
    let world = publish_shared(&mut f);
    set_verified(&mut f, &[(W, H_BYTES)]);
    confirm_selected(&f, &[(W, G2)]);
    let local = insert_local_song(&f, W, "library/track.flac", H_BYTES, "Local W");
    let audio_path = write_root_file(&f, "library/track.flac", H_BYTES);
    let before_modified = std::fs::metadata(&audio_path).unwrap().modified().unwrap();
    let shared_version = f.catalog.snapshot().head.version;

    let values = SongOverrideValues {
        title: Some("Edited title".into()),
        artist: Some("Edited artist".into()),
        album: Some("Edited album".into()),
        lyrics_text: Some("[00:05.00]edited lyric".into()),
    };
    let parser = LrcLyricsParser;
    let saved = SaveSongOverlay {
        control: &f.control,
        songs: &f.db,
        unit: &f.db,
        parser: &parser,
        device: f.db.current_device_id(),
    }
    .execute(f.root, local, &values)
    .unwrap();
    assert_eq!(saved.title.as_deref(), Some("Edited title"));
    assert_eq!(saved.lyrics_text.as_deref(), Some("[00:05.00]edited lyric"));
    let song = detail(&f, local);
    assert_eq!(song.title.as_deref(), Some("Edited title"));
    assert_eq!(song.artist.as_deref(), Some("Edited artist"));
    assert_eq!(song.album.as_deref(), Some("Edited album"));
    assert_eq!(song.lyrics, LyricsAvailability::Override);
    assert_eq!(lyrics(&f, local).lines[0].text, "edited lyric");

    // No audio bytes, mtime or copy changed; only the local durable override.
    assert_eq!(std::fs::read(&audio_path).unwrap(), H_BYTES);
    assert_eq!(
        std::fs::metadata(&audio_path).unwrap().modified().unwrap(),
        before_modified
    );
    let media_files: Vec<_> = std::fs::read_dir(f.dir.path().join("local/library"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(media_files.len(), 1);
    assert_eq!(media_files[0], "track.flac");
    assert_eq!(f.catalog.snapshot().head.version, shared_version);
    let record = f
        .control
        .read_record(f.root, RecordKind::Override, &local.to_string())
        .unwrap();
    assert!(matches!(
        record,
        Some(PortableRecord::Override(record))
            if record.song_uuid == W && record.title.as_deref() == Some("Edited title")
    ));
    assert_eq!(
        world.c2,
        resolve_shared(&f.catalog, G2)
            .unwrap()
            .effective
            .cover_asset
            .unwrap()
            .digest
    );
}

#[test]
fn t08_cleanup_waits_for_last_reference_and_preserves_mismatched_bytes() {
    let mut f = local_fixture(&[(W, "library/track.flac", H_BYTES)]);
    configure_control(&f);
    let world = publish_shared(&mut f);
    set_verified(&mut f, &[(W, H_BYTES)]);
    confirm_selected(&f, &[(W, G2)]);
    let local = insert_local_song(&f, W, "library/track.flac", H_BYTES, "Local W");
    let audio_path = write_root_file(&f, "library/track.flac", H_BYTES);
    let song = SongRepository::by_id(&f.db, local).unwrap().unwrap();
    let path = RelativeMediaPath::new("library/track.flac").unwrap();
    let registry = RootRegistry::new();
    registry.register(f.root, f.dir.path().join("local"));
    let fs = RootConstrainedFileSystem::new(registry.clone());
    let hasher = Blake3ContentHasher::new(registry);
    let pending = OperationId::from_uuid(uuid::Uuid::from_u128(101));
    let conflict = uuid::Uuid::from_u128(102);
    let recovery = OperationId::from_uuid(uuid::Uuid::from_u128(103));
    let mut refs = OriginalReferences::for_audio(&f.catalog, world.h)
        .with_local_song(&song, world.h)
        .with_playback(local)
        .with_pending_edit(pending)
        .with_conflict(conflict)
        .with_recovery(recovery);
    assert!(!refs.can_clean());
    let blockers = refs.blockers();
    assert!(blockers.contains(&CleanupBlocker::SharedSong(G1)));
    assert!(blockers.contains(&CleanupBlocker::SharedSong(G2)));
    assert!(blockers.contains(&CleanupBlocker::LocalSong(local)));
    assert!(blockers.contains(&CleanupBlocker::Playback(local)));
    assert!(blockers.contains(&CleanupBlocker::PendingEdit(pending)));
    assert!(blockers.contains(&CleanupBlocker::Conflict(conflict)));
    assert!(blockers.contains(&CleanupBlocker::Recovery(recovery)));
    assert!(matches!(
        clean_local_original(f.root, &path, world.h, &refs, &fs, &hasher),
        Err(PresentationError::CleanupBlocked { .. })
    ));
    assert!(audio_path.exists());

    // Releasing G1 alone never releases G2 or the other live references.
    refs.shared_songs.remove(&G1);
    assert!(matches!(
        clean_local_original(f.root, &path, world.h, &refs, &fs, &hasher),
        Err(PresentationError::CleanupBlocked { .. })
    ));
    assert!(audio_path.exists());

    refs.shared_songs.remove(&G2);
    refs.local_songs.remove(&local);
    refs.playback.remove(&local);
    refs.pending_edits.remove(&pending);
    refs.conflicts.remove(&conflict);
    refs.recovery.remove(&recovery);
    assert!(refs.can_clean());

    // A managed original whose actual bytes differ from the declaration is
    // preserved as a conflict, not silently deleted.
    std::fs::write(&audio_path, H2_BYTES).unwrap();
    assert!(matches!(
        clean_local_original(f.root, &path, world.h, &refs, &fs, &hasher),
        Err(PresentationError::CleanupContentMismatch { .. })
    ));
    assert_eq!(std::fs::read(&audio_path).unwrap(), H2_BYTES);

    std::fs::write(&audio_path, H_BYTES).unwrap();
    assert_eq!(
        clean_local_original(f.root, &path, world.h, &refs, &fs, &hasher).unwrap(),
        CleanupOutcome::Removed
    );
    assert!(!audio_path.exists());
    assert_eq!(
        clean_local_original(f.root, &path, world.h, &refs, &fs, &hasher).unwrap(),
        CleanupOutcome::AlreadyAbsent
    );
    assert_eq!(resolve_shared(&f.catalog, G2).unwrap().audio, world.h);
}
