#![allow(clippy::too_many_lines, clippy::missing_panics_doc)]
use super::*;

#[test]
fn initial_publish_carries_playlists_members_favorites_stats_and_overrides() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0xc100);
    let writer = Uuid::from_u128(0xc101);
    let head = seed_initial_head(&store, library, writer);
    let counting = CountingStore::new(&store);
    let a = device(0xc200, writer.as_u128());
    let song = Uuid::from_u128(0xc300);
    let playlist = Uuid::from_u128(0xc301);
    let member = Uuid::from_u128(0xc302);
    let bytes = b"initial-metadata-audio";
    let evidence = local_seed(&a, &[(song, "media/meta.flac".into(), bytes.to_vec())]);
    local_playlist(&a, playlist, "metadata list");
    local_member(&a, member, playlist, song, 1);
    local_favorite(&a, song);
    local_stats(&a, song, 3);
    local_override(&a, song, "edited title", Some("edited lyrics"));

    let status = initial(&a, &counting, 10).start(&evidence).unwrap();
    assert_eq!(status.pending_songs, 1);
    let batch = initial(&a, &counting, 10).publish_batch(&evidence).unwrap();
    assert!(batch.published);
    let done = initial(&a, &counting, 10).finish(&evidence).unwrap();
    assert!(done.complete);
    assert!(done.remote_version > head.version);

    let catalog = Catalog::load(&store).unwrap();
    let records: Vec<_> = catalog.records().cloned().collect();
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Playlist { playlist_id, name, .. }
            if *playlist_id == playlist && name == "metadata list"
    )));
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Member { member_id, playlist_id, song_id, .. }
            if *member_id == member && *playlist_id == playlist && *song_id == song
    )));
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Favorite { song_id, liked } if *song_id == song && *liked
    )));
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Statistics { song_id, counters }
            if *song_id == song && counters.iter().any(|counter| counter.count == 3)
    )));
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Overlay { song_id, title, .. }
            if *song_id == song && title.as_deref() == Some("edited title")
    )));
    let lyrics = records.iter().find_map(|record| match record {
        Record::Song {
            song_id, lyrics, ..
        } if *song_id == song => *lyrics,
        _ => None,
    });
    assert!(lyrics.is_some());
    assert_eq!(counting.creates(), 2, "audio and lyrics are uploaded once");
}

#[test]
fn join_confirm_uploads_local_playlists_members_favorites_stats_and_overrides() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0xd100);
    let writer = Uuid::from_u128(0xd101);
    seed_remote_songs(&store, library, writer, &[], &[]);
    let counting = CountingStore::new(&store);
    let b = device(0xd200, 0xd201);
    let song = Uuid::from_u128(0xd300);
    let playlist = Uuid::from_u128(0xd301);
    let member = Uuid::from_u128(0xd302);
    let bytes = b"join-metadata-audio";
    let evidence = local_seed(&b, &[(song, "media/join-meta.flac".into(), bytes.to_vec())]);
    local_playlist(&b, playlist, "join list");
    local_member(&b, member, playlist, song, 1);
    local_favorite(&b, song);
    local_stats(&b, song, 4);
    local_override(&b, song, "join title", Some("join lyrics"));

    let preview = join(&b, &counting).preview(&evidence, &options()).unwrap();
    assert_eq!(preview.upload.items, 1);
    assert!(preview.conflicts.is_empty());
    let outcome = join(&b, &counting)
        .confirm(&preview, &evidence, &options())
        .unwrap();
    assert!(outcome.complete);
    assert_eq!(outcome.uploaded.items, 1);

    let catalog = Catalog::load(&store).unwrap();
    let records: Vec<_> = catalog.records().cloned().collect();
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Playlist { playlist_id, name, .. }
            if *playlist_id == playlist && name == "join list"
    )));
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Member { member_id, playlist_id, song_id, .. }
            if *member_id == member && *playlist_id == playlist && *song_id == song
    )));
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Favorite { song_id, liked } if *song_id == song && *liked
    )));
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Statistics { song_id, .. } if *song_id == song
    )));
    assert!(records.iter().any(|record| matches!(
        record,
        Record::Overlay { song_id, title, .. }
            if *song_id == song && title.as_deref() == Some("join title")
    )));
}

#[test]
fn join_downloads_remote_playlists_members_favorites_stats_and_overlays() {
    let store = MemoryStore::default();
    let library = Uuid::from_u128(0xe100);
    let writer = Uuid::from_u128(0xe101);
    let song = Uuid::from_u128(0xe300);
    let playlist = Uuid::from_u128(0xe301);
    let member = Uuid::from_u128(0xe302);
    let bytes = b"remote-metadata-audio";
    let _head = seed_remote_library(
        &store,
        library,
        writer,
        &[(song, bytes.to_vec(), "remote-meta.flac".into())],
        &[],
        vec![
            Record::Favorite {
                song_id: song,
                liked: true,
            },
            Record::Playlist {
                playlist_id: playlist,
                name: "remote metadata".into(),
                created_at: Some(1),
                cover: None,
            },
            Record::Member {
                member_id: member,
                playlist_id: playlist,
                song_id: song,
                append_key: 1,
                writer_id: writer,
                added_at: Some(2),
            },
            Record::Overlay {
                song_id: song,
                title: Some("remote edited".into()),
                artist: None,
                album: None,
                lyrics: None,
                cover: None,
            },
            Record::Statistics {
                song_id: song,
                counters: vec![Counter {
                    writer_id: writer,
                    count: 2,
                }],
            },
        ],
    );
    let counting = CountingStore::new(&store);
    let b = device(0xe200, 0xe201);
    let evidence = Evidence::default();
    let preview = join(&b, &counting).preview(&evidence, &options()).unwrap();
    assert_eq!(preview.download.items, 1);
    assert_eq!(preview.downloads.len(), 1);
    assert!(preview.conflicts.is_empty());
    let outcome = join(&b, &counting)
        .confirm(&preview, &evidence, &options())
        .unwrap();
    assert!(outcome.complete);
    assert_eq!(outcome.downloaded.items, 1);
    let id = song.to_string();
    assert!(b
        .control
        .read_record(b.root, RecordKind::Favorite, &id)
        .unwrap()
        .is_some());
    assert!(b
        .control
        .read_record(b.root, RecordKind::PlayStats, &id)
        .unwrap()
        .is_some());
    assert!(b
        .control
        .read_record(b.root, RecordKind::Override, &id)
        .unwrap()
        .is_some());
    assert!(b
        .control
        .read_record(b.root, RecordKind::Playlist, &playlist.to_string())
        .unwrap()
        .is_some());
    assert!(b
        .control
        .read_record(b.root, RecordKind::PlaylistItem, &member.to_string())
        .unwrap()
        .is_some());
}
