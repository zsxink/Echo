//! Focused staging captures only the affected objects; a focused rebuild matches a full capture.
use super::*;

fn insert_unrelated_playlists(f: &Fixture, count: usize) -> Vec<PlaylistId> {
    let ids = (0..count).map(|_| PlaylistId::new()).collect::<Vec<_>>();
    let ids_for_write = ids.clone();
    let root = f.b;
    f.db.writer
        .run(move |connection| {
            for (index, id) in ids_for_write.iter().enumerate() {
                connection
                    .execute(
                        "INSERT INTO playlists(uuid,library_root_uuid,display_name,normalized_name_key,created_at,updated_at) VALUES(?1,?2,?3,?4,1,1)",
                        params![
                            id.to_string(),
                            root.to_string(),
                            format!("unrelated {index}"),
                            format!("unrelated-{index}-{id}")
                        ],
                    )
                    .map_err(storage)?;
            }
            Ok(())
        })
        .unwrap();
    ids
}

#[test]
fn batch_confirmation_stage_captures_only_affected_playlists() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane.clone());
    let unrelated = insert_unrelated_playlists(&f, 5);
    let mut entries = Vec::new();
    let mut previous = None;
    let mut affected = Vec::new();
    for sequence in 1..=6 {
        let playlist = PlaylistId::new();
        affected.push(playlist);
        let item = playlist_candidate(
            &f,
            sequence,
            previous,
            playlist,
            json!({"playlist_uuid":playlist,"display_name":format!("batch playlist {sequence}"),"members":[],"created_at":42}),
        );
        previous = Some(item.mutation_id);
        entries.push(BatchConfirmationEntry {
            candidate: item,
            changed_at_ms: Some(100 + sequence),
        });
    }

    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &entries)
            .unwrap();
    assert_eq!(staged.len(), 6);
    let stage = plane
        .read_operation(f.b, batch_operation(&entries))
        .unwrap()
        .expect("stage operation is saved");
    assert_eq!(
        stage.batch.records.len(),
        6,
        "only the six affected playlists are captured, not the five unrelated rows"
    );
    let captured = stage
        .batch
        .records
        .iter()
        .map(|record| match record.record() {
            crate::domain::library::PortableRecord::Playlist(playlist) => {
                playlist.playlist_uuid.to_string()
            }
            other => panic!("unexpected focused record: {other:?}"),
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        captured,
        affected
            .iter()
            .map(std::string::ToString::to_string)
            .collect()
    );
    assert!(!unrelated.is_empty());
    assert!(
        stage.batch.state.len() <= entries.len() * 8,
        "state={} must stay linear in the six-entry batch",
        stage.batch.state.len()
    );
}

#[test]
fn focused_playlist_capture_includes_member_song_rows() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane.clone());
    let song = SongId::new();
    let root = f.b;
    let song_for_write = song;
    f.db.writer
        .run(move |connection| {
            connection
                .execute(
                    "INSERT INTO songs(uuid,library_root_uuid,relative_path,normalized_relative_path,blake3_hash,title,added_at,created_at,updated_at) VALUES(?1,?2,'playlist-member.flac','playlist-member.flac',?3,'playlist member',10,10,10)",
                    params![song_for_write.to_string(), root.to_string(), format!("{:064x}", 1)],
                )
                .map_err(storage)?;
            Ok(())
        })
        .unwrap();
    let playlist = PlaylistId::new();
    let member = crate::domain::ids::PlaylistItemId::new();
    let entries = vec![BatchConfirmationEntry {
        candidate: playlist_candidate(
            &f,
            1,
            None,
            playlist,
            json!({
                "playlist_uuid": playlist,
                "display_name": "with member",
                "members": [{
                    "song_uuid": song,
                    "member_uuid": member,
                    "position": 0,
                    "added_at": 1
                }],
                "created_at": 42
            }),
        ),
        changed_at_ms: Some(100),
    }];
    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &entries)
            .unwrap();
    assert!(staged[0].checkpoint.is_some());
    let stage = plane
        .read_operation(f.b, batch_operation(&entries))
        .unwrap()
        .expect("stage operation is saved");
    let kinds = stage
        .batch
        .records
        .iter()
        .map(|record| match record.record() {
            crate::domain::library::PortableRecord::Song(record) => {
                assert_eq!(record.song_uuid, song.as_uuid());
                "song"
            }
            crate::domain::library::PortableRecord::Favorite(record) => {
                assert_eq!(record.song_uuid, song.as_uuid());
                "favorite"
            }
            crate::domain::library::PortableRecord::PlayStats(record) => {
                assert_eq!(record.song_uuid, song.as_uuid());
                "play-stats"
            }
            crate::domain::library::PortableRecord::Playlist(record) => {
                assert_eq!(record.playlist_uuid, playlist.as_uuid());
                "playlist"
            }
            crate::domain::library::PortableRecord::PlaylistItem(record) => {
                assert_eq!(record.item_uuid, member.as_uuid());
                "playlist-item"
            }
            other => panic!("unexpected focused record: {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            "song",
            "favorite",
            "play-stats",
            "playlist",
            "playlist-item"
        ]
    );
}

#[test]
fn batch_confirmation_stage_captures_only_affected_songs() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane.clone());
    let affected = [
        crate::domain::ids::SongId::new(),
        crate::domain::ids::SongId::new(),
    ];
    let unrelated = [
        crate::domain::ids::SongId::new(),
        crate::domain::ids::SongId::new(),
    ];
    let ids = affected
        .iter()
        .chain(unrelated.iter())
        .copied()
        .collect::<Vec<_>>();
    let root = f.b;
    f.db.writer
        .run(move |connection| {
            for (index, id) in ids.iter().enumerate() {
                let relative = format!("song-{index}.flac");
                let hash = format!("{:064x}", index + 1);
                connection
                    .execute(
                        "INSERT INTO songs(uuid,library_root_uuid,relative_path,normalized_relative_path,blake3_hash,title,added_at,created_at,updated_at) VALUES(?1,?2,?3,?3,?4,?5,10,10,10)",
                        params![id.to_string(), root.to_string(), relative, hash, format!("song {index}")],
                    )
                    .map_err(storage)?;
            }
            Ok(())
        })
        .unwrap();
    let mut entries = Vec::new();
    let mut previous = None;
    for (sequence, id) in affected.iter().enumerate() {
        let item = MutationCandidate {
            mutation_id: MutationId::new(),
            origin_device_id: DeviceId::from_uuid(f.db.current_device_id().as_uuid()),
            origin_seq: u64::try_from(sequence).unwrap() + 1,
            previous_mutation_id: previous,
            object: ObjectKey::Song(*id),
            base_object_version: None,
            payload: json!({
                "song_uuid": id,
                "relative_path": format!("song-{sequence}.flac"),
                "title": format!("song {sequence}"),
                "added_at": 10,
                "blake3_hash": format!("{:064x}", sequence + 1)
            }),
            resource_refs: vec![],
        };
        previous = Some(item.mutation_id);
        entries.push(BatchConfirmationEntry {
            candidate: item,
            changed_at_ms: Some(100 + u64::try_from(sequence).unwrap()),
        });
    }

    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &entries)
            .unwrap();
    assert_eq!(staged.len(), 2);
    let stage = plane
        .read_operation(f.b, batch_operation(&entries))
        .unwrap()
        .expect("stage operation is saved");
    assert_eq!(
        stage.batch.records.len(),
        6,
        "two affected songs produce Song/Favorite/PlayStats each, not unrelated songs"
    );
    assert!(stage.batch.records.iter().all(|record| {
        match record.record() {
            crate::domain::library::PortableRecord::Song(record) => {
                affected.iter().any(|id| id.as_uuid() == record.song_uuid)
            }
            crate::domain::library::PortableRecord::Favorite(record) => {
                affected.iter().any(|id| id.as_uuid() == record.song_uuid)
            }
            crate::domain::library::PortableRecord::PlayStats(record) => {
                affected.iter().any(|id| id.as_uuid() == record.song_uuid)
            }
            _ => false,
        }
    }));
}

#[test]
fn focused_host_confirmation_rebuilds_like_full_capture() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane.clone());
    let mut previous = None;
    let mut first_batch = Vec::new();
    for sequence in 1..=3 {
        let playlist = PlaylistId::new();
        let item = playlist_candidate(
            &f,
            sequence,
            previous,
            playlist,
            json!({"playlist_uuid":playlist,"display_name":format!("first {sequence}"),"members":[],"created_at":42}),
        );
        previous = Some(item.mutation_id);
        first_batch.push(BatchConfirmationEntry {
            candidate: item,
            changed_at_ms: Some(100 + sequence),
        });
    }
    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &first_batch)
            .unwrap();
    let checkpoints = staged
        .iter()
        .filter_map(|entry| entry.checkpoint)
        .collect::<Vec<_>>();
    f.db.mark_published_batch(&checkpoints).unwrap();

    let mut second_batch = Vec::new();
    for sequence in 4..=6 {
        let playlist = PlaylistId::new();
        let item = playlist_candidate(
            &f,
            sequence,
            previous,
            playlist,
            json!({"playlist_uuid":playlist,"display_name":format!("second {sequence}"),"members":[],"created_at":42}),
        );
        previous = Some(item.mutation_id);
        second_batch.push(BatchConfirmationEntry {
            candidate: item,
            changed_at_ms: Some(100 + sequence),
        });
    }
    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &second_batch)
            .unwrap();
    let checkpoints = staged
        .iter()
        .filter_map(|entry| entry.checkpoint)
        .collect::<Vec<_>>();
    f.db.mark_published_batch(&checkpoints).unwrap();

    let focused = plane.recover(f.b).unwrap();
    let mut full = focused.clone();
    let (records, state) =
        f.db.with_reader(|connection| {
            Ok((
                crate::infrastructure::sqlite::durability_backfill::export_library_records(
                    connection, f.b,
                )?,
                export_sync_state(connection, f.b)?,
            ))
        })
        .unwrap();
    let last = std::sync::Arc::make_mut(&mut full)
        .commits
        .last_mut()
        .unwrap();
    last.batch.records = records;
    last.batch.state = state;
    last.digest = crate::domain::library::durability::LibraryCommit::calculate_digest(
        &last.batch,
        last.library_commit_seq,
        last.predecessor_digest.as_deref(),
    )
    .unwrap();

    let focused_db = rebuilt_host_library(&f, &plane, &focused, "host-focused.sqlite");
    let full_db = rebuilt_host_library(&f, &plane, &full, "host-full.sqlite");
    assert_eq!(
        host_snapshot(&focused_db, f.b),
        host_snapshot(&full_db, f.b)
    );
}

fn rebuilt_host_library(
    f: &Fixture,
    plane: &Arc<crate::infrastructure::filesystem::RootControlPlane>,
    replay: &Arc<crate::domain::library::durability::LibraryReplay>,
    name: &str,
) -> crate::infrastructure::sqlite::SqliteDatabase {
    let db =
        crate::infrastructure::sqlite::SqliteDatabase::open(f.directory.path().join(name)).unwrap();
    crate::application::ports::LibraryRepository::upsert(
        &db,
        &crate::domain::entities::LibraryRoot::new(
            f.b,
            f.directory.path().join("library"),
            true,
            true,
        ),
    )
    .unwrap();
    db.bind_sync_library(f.b_binding, false, f.b).unwrap();
    db.configure_library_control(plane.clone());
    db.project_library_commits(f.b, replay).unwrap();
    db
}

fn host_snapshot(
    db: &crate::infrastructure::sqlite::SqliteDatabase,
    root: LibraryRootId,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let retained = db.read_recovery_records(root).unwrap();
    let mut records = retained
        .records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect::<Vec<_>>();
    let mut states = retained
        .state
        .iter()
        .map(|state| serde_json::to_string(state).unwrap())
        .collect::<Vec<_>>();
    records.sort();
    states.sort();
    let rows = db
        .with_reader(|connection| {
            let mut statement = connection
                .prepare(
                    "SELECT json_array(uuid,display_name,created_at) FROM playlists ORDER BY uuid",
                )
                .map_err(storage)?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(storage)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(storage)
        })
        .unwrap();
    (records, states, rows)
}
