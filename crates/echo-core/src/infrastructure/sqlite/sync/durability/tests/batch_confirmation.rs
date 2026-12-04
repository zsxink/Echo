//! Batch confirmation keeps first-host baseline publication bounded.
use super::*;
use crate::application::ports::{
    BatchConfirmationEntry, ControlPlanePort, DeviceIdProvider, HostBatchConfirmationPort,
    HostCommitLedgerPort, LibraryDurabilityPort, LibraryProjectionPort, PublicationCheckpointPort,
};
use crate::application::sync::ConfirmHostMutationBatch;
use crate::domain::{
    ids::{PlaylistId, SongId},
    library::LibraryManifest,
    sync::{CommitCheckpoint, DeviceId, MutationCandidate, MutationId, ObjectKey},
};
use crate::infrastructure::filesystem::{RootControlPlane, RootRegistry};

fn plane(f: &Fixture) -> Arc<RootControlPlane> {
    let registry = RootRegistry::new();
    for root in [f.a, f.b] {
        let path = f.directory.path().join(root.to_string());
        std::fs::create_dir_all(&path).unwrap();
        registry.register(root, &path);
    }
    let plane = Arc::new(RootControlPlane::new(registry));
    for root in [f.a, f.b] {
        plane
            .write_manifest(
                root,
                &LibraryManifest::new(
                    crate::domain::library::LibraryId::from_uuid(Uuid::new_v4()),
                    "batch confirmation",
                ),
            )
            .unwrap();
    }
    plane
}

fn candidate(f: &Fixture, sequence: u64, previous: Option<MutationId>) -> MutationCandidate {
    let playlist = PlaylistId::new();
    playlist_candidate(
        f,
        sequence,
        previous,
        playlist,
        json!({"playlist_uuid":playlist,"display_name":format!("batch playlist {sequence}"),"members":[],"created_at":42}),
    )
}

fn playlist_candidate(
    f: &Fixture,
    sequence: u64,
    previous: Option<MutationId>,
    playlist: PlaylistId,
    payload: serde_json::Value,
) -> MutationCandidate {
    MutationCandidate {
        mutation_id: MutationId::new(),
        origin_device_id: DeviceId::from_uuid(f.db.current_device_id().as_uuid()),
        origin_seq: sequence,
        previous_mutation_id: previous,
        object: ObjectKey::Playlist(playlist),
        base_object_version: None,
        payload,
        resource_refs: vec![],
    }
}

fn transaction_count(f: &Fixture) -> usize {
    let directory = f
        .directory
        .path()
        .join(f.b.to_string())
        .join("echo/transactions");
    match std::fs::read_dir(directory) {
        Ok(entries) => entries.count(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => panic!("read transaction directory: {error}"),
    }
}

#[test]
fn batch_confirmation_uses_one_stage_and_one_publication_operation() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane.clone());
    let mut entries = Vec::new();
    let mut previous = None;
    for sequence in 1..=6 {
        let candidate = candidate(&f, sequence, previous);
        previous = Some(candidate.mutation_id);
        entries.push(BatchConfirmationEntry {
            candidate,
            changed_at_ms: Some(100 + sequence),
        });
    }

    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &entries)
            .unwrap();
    assert_eq!(staged.len(), entries.len());
    let checkpoints: Vec<_> = staged
        .iter()
        .map(|entry| {
            entry
                .checkpoint
                .expect("every baseline mutation is accepted")
        })
        .collect();
    assert!(transaction_count(&f) <= 1, "staging must be one operation");
    f.db.mark_published_batch(&checkpoints).unwrap();

    assert_eq!(transaction_count(&f), 2, "one stage + one publication");
    f.db.with_reader(|connection| {
        let commits: i64 = connection
            .query_row("SELECT COUNT(*) FROM sync_commits", [], |row| row.get(0))
            .map_err(storage)?;
        let published: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sync_commits WHERE publication_state='published'",
                [],
                |row| row.get(0),
            )
            .map_err(storage)?;
        let objects: i64 = connection
            .query_row("SELECT COUNT(*) FROM sync_object_versions", [], |row| {
                row.get(0)
            })
            .map_err(storage)?;
        assert_eq!((commits, published, objects), (6, 6, 7));
        Ok(())
    })
    .unwrap();

    let publication = plane
        .read_operation(
            f.b,
            identity(
                "host-published-batch",
                &format!("{}:1:6", f.b_binding.library_id.as_uuid()),
            ),
        )
        .unwrap()
        .expect("batch publication is saved");
    assert!(
        publication.batch.records.is_empty(),
        "records={} state={}",
        publication.batch.records.len(),
        publication.batch.state.len()
    );
    assert_eq!(publication.batch.state.len(), 6);
    for state in &publication.batch.state {
        state.validate().unwrap();
    }
}

#[test]
fn batch_confirmation_records_a_rejection_and_keeps_the_chain_contiguous() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane);
    let first = candidate(&f, 1, None);
    let bad_playlist = PlaylistId::new();
    let rejected = playlist_candidate(
        &f,
        2,
        Some(first.mutation_id),
        bad_playlist,
        json!({
            "playlist_uuid": bad_playlist,
            "display_name": "malformed",
            "members": "not-an-array",
            "created_at": 42
        }),
    );
    let third = candidate(&f, 3, Some(rejected.mutation_id));
    let entries = vec![
        BatchConfirmationEntry {
            candidate: first,
            changed_at_ms: Some(100),
        },
        BatchConfirmationEntry {
            candidate: rejected,
            changed_at_ms: Some(101),
        },
        BatchConfirmationEntry {
            candidate: third,
            changed_at_ms: Some(102),
        },
    ];

    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &entries)
            .unwrap();
    assert_eq!(staged.len(), 3);
    assert!(staged[0].checkpoint.is_some());
    assert!(staged[1].checkpoint.is_none());
    assert!(staged[1].outcome_json.contains("WrongObject"));
    assert!(
        staged[2].checkpoint.is_some(),
        "a terminal rejection consumes its origin event, so the next mutation stays contiguous"
    );
    let checkpoints: Vec<_> = staged.iter().filter_map(|entry| entry.checkpoint).collect();
    assert_eq!(checkpoints.len(), 2);
    assert_eq!(checkpoints[1].sequence.as_u64(), 2);
    f.db.mark_published_batch(&checkpoints).unwrap();
    f.db.with_reader(|connection| {
        let commits: i64 = connection
            .query_row("SELECT COUNT(*) FROM sync_commits", [], |row| row.get(0))
            .map_err(storage)?;
        assert_eq!(commits, 2);
        Ok(())
    })
    .unwrap();
}

#[test]
fn only_rejected_batch_captures_no_records_and_keeps_its_receipt() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane.clone());
    let playlist = PlaylistId::new();
    let entries = vec![BatchConfirmationEntry {
        candidate: playlist_candidate(
            &f,
            1,
            None,
            playlist,
            json!({
                "playlist_uuid": playlist,
                "display_name": "malformed",
                "members": "not-an-array",
                "created_at": 42
            }),
        ),
        changed_at_ms: Some(100),
    }];
    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &entries)
            .unwrap();
    assert_eq!(staged.len(), 1);
    assert!(staged[0].checkpoint.is_none());
    let stage = plane
        .read_operation(f.b, batch_operation(&entries))
        .unwrap()
        .expect("stage operation is saved");
    assert!(
        stage.batch.records.is_empty(),
        "a rejected batch has no affected objects"
    );
    assert!(
        stage
            .batch
            .state
            .iter()
            .any(|state| { state.kind == crate::domain::library::durability::StateKind::Receipt }),
        "the terminal rejection still keeps its receipt"
    );
}

#[test]
fn batch_confirmation_reports_already_deleted_without_stopping_later_entries() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane);
    let playlist = PlaylistId::new();
    let upsert = playlist_candidate(
        &f,
        1,
        None,
        playlist,
        json!({"playlist_uuid":playlist,"display_name":"temporary","members":[],"created_at":42}),
    );
    let delete = playlist_candidate(
        &f,
        2,
        Some(upsert.mutation_id),
        playlist,
        json!({"tombstone":true}),
    );
    let resurrection = playlist_candidate(
        &f,
        3,
        Some(delete.mutation_id),
        playlist,
        json!({"playlist_uuid":playlist,"display_name":"resurrected","members":[],"created_at":43}),
    );
    let entries = vec![
        BatchConfirmationEntry {
            candidate: upsert,
            changed_at_ms: Some(100),
        },
        BatchConfirmationEntry {
            candidate: delete,
            changed_at_ms: Some(101),
        },
        BatchConfirmationEntry {
            candidate: resurrection,
            changed_at_ms: Some(102),
        },
    ];

    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &entries)
            .unwrap();
    assert_eq!(staged.len(), 3);
    assert!(staged[0].checkpoint.is_some());
    assert!(staged[1].checkpoint.is_some());
    assert!(staged[2].checkpoint.is_none());
    assert!(staged[2].outcome_json.contains("object_already_deleted"));
    let checkpoints: Vec<_> = staged.iter().filter_map(|entry| entry.checkpoint).collect();
    f.db.mark_published_batch(&checkpoints).unwrap();
}

#[test]
fn batch_confirmation_stops_at_out_of_order_predecessor() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane);
    let first = candidate(&f, 1, None);
    let gap = candidate(&f, 3, Some(first.mutation_id));
    let entries = vec![
        BatchConfirmationEntry {
            candidate: first,
            changed_at_ms: Some(100),
        },
        BatchConfirmationEntry {
            candidate: gap,
            changed_at_ms: Some(101),
        },
    ];

    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &entries)
            .unwrap();
    assert_eq!(staged.len(), 2, "staging stops at the out-of-order entry");
    assert!(staged[0].checkpoint.is_some());
    assert!(staged[1].checkpoint.is_none());
    assert!(staged[1].outcome_json.contains("OutOfOrderPredecessor"));
    let checkpoints: Vec<_> = staged.iter().filter_map(|entry| entry.checkpoint).collect();
    assert_eq!(checkpoints.len(), 1);
    f.db.mark_published_batch(&checkpoints).unwrap();
}

fn first_file_under(directory: &std::path::Path) -> Option<std::path::PathBuf> {
    for entry in std::fs::read_dir(directory).ok()? {
        let path = entry.ok()?.path();
        if path.is_dir() {
            if let Some(found) = first_file_under(&path) {
                return Some(found);
            }
        } else {
            return Some(path);
        }
    }
    None
}

/// Host confirmations advance the rebuildable projection incrementally: they
/// materialize the new commit but never re-audit bytes already on disk. Startup
/// and explicit recovery remain the strict verification boundary.
#[test]
fn host_confirmation_advances_projection_without_auditing_materialized_bytes() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane.clone());
    let first = candidate(&f, 1, None);
    let first_id = first.mutation_id;
    let staged =
        f.db.stage_confirmation_batch(
            f.b_binding,
            &[BatchConfirmationEntry {
                candidate: first,
                changed_at_ms: Some(100),
            }],
        )
        .unwrap();
    let checkpoints: Vec<_> = staged.iter().filter_map(|entry| entry.checkpoint).collect();
    assert_eq!(checkpoints.len(), 1);
    f.db.mark_published_batch(&checkpoints).unwrap();

    // Stage the next confirmation while the materialized tree is still intact:
    // staging captures only this batch's incremental records, publication only
    // projects ledger state.
    let second = candidate(&f, 2, Some(first_id));
    let staged =
        f.db.stage_confirmation_batch(
            f.b_binding,
            &[BatchConfirmationEntry {
                candidate: second,
                changed_at_ms: Some(101),
            }],
        )
        .unwrap();
    let checkpoints: Vec<_> = staged.iter().filter_map(|entry| entry.checkpoint).collect();
    assert_eq!(checkpoints.len(), 1);

    // Corrupt an already-materialized record. Only strict recovery audits it.
    let root_directory = f.directory.path().join(f.b.to_string());
    let record = first_file_under(&root_directory.join("echo/records"))
        .expect("the confirmation materializes a record");
    std::fs::write(record, b"corrupted").unwrap();

    f.db.mark_published_batch(&checkpoints)
        .expect("host publication must not audit materialized bytes");

    assert!(
        plane.recover(f.b).is_err(),
        "startup and explicit recovery remain the strict byte-auditing boundary"
    );
}

#[derive(Default)]
struct RecordingCheckpoint(std::sync::Mutex<Vec<CommitCheckpoint>>);

impl PublicationCheckpointPort for RecordingCheckpoint {
    fn advance(&self, checkpoint: CommitCheckpoint) -> Result<(), Error> {
        self.0.lock().unwrap().push(checkpoint);
        Ok(())
    }
}

fn batch_operation(entries: &[BatchConfirmationEntry]) -> uuid::Uuid {
    let content = serde_json::to_vec(
        &entries
            .iter()
            .map(|entry| (&entry.candidate, entry.changed_at_ms))
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let hash = blake3::hash(&content).to_hex();
    identity("host-confirmation-batch", hash.as_ref())
}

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
    let last = full.commits.last_mut().unwrap();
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
    replay: &crate::domain::library::durability::LibraryReplay,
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

#[test]
fn staged_batch_is_recovered_through_the_batch_publication_path() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane);
    let mut entries = Vec::new();
    let mut previous = None;
    for sequence in 1..=6 {
        let item = candidate(&f, sequence, previous);
        previous = Some(item.mutation_id);
        entries.push(BatchConfirmationEntry {
            candidate: item,
            changed_at_ms: Some(100 + sequence),
        });
    }

    // Simulate a crash after the stage operation: SQL knows all six pending
    // commits, the directory has the stage after-image, but publication never
    // advanced the independent checkpoint.
    let staged =
        f.db.stage_confirmation_batch(f.b_binding, &entries)
            .unwrap();
    assert!(staged.iter().all(|entry| entry.checkpoint.is_some()));
    let pending = f.db.pending_publications(512).unwrap();
    assert_eq!(pending.len(), 6);
    let checkpoint = RecordingCheckpoint::default();
    let confirmed = ConfirmHostMutationBatch::new(&f.db, &checkpoint)
        .publish_staged(&pending)
        .unwrap();
    assert_eq!(confirmed, 6);
    assert_eq!(
        checkpoint.0.lock().unwrap().last().copied(),
        pending.last().and_then(|entry| entry.checkpoint)
    );
    assert!(f.db.pending_publications(512).unwrap().is_empty());
}

#[test]
fn recovering_single_confirmation_publishes_only_its_retained_ledger() {
    let f = fixture();
    let plane = plane(&f);
    f.db.configure_library_control(plane.clone());
    let candidate = candidate(&f, 1, None);
    let checkpoint =
        f.db.stage_confirmation_at(f.b_binding, &candidate, Some(100))
            .unwrap()
            .checkpoint
            .unwrap();

    let pending = f.db.pending_publications(512).unwrap();
    let secure_checkpoint = RecordingCheckpoint::default();
    assert_eq!(
        ConfirmHostMutationBatch::new(&f.db, &secure_checkpoint)
            .publish_staged(&pending)
            .unwrap(),
        1
    );
    let operation = identity(
        "host-published-batch",
        &format!("{}:1:1", f.b_binding.library_id.as_uuid()),
    );
    let publication = plane.read_operation(f.b, operation).unwrap().unwrap();
    assert!(publication.batch.records.is_empty());
    assert_eq!(publication.batch.state.len(), 1);
    assert_eq!(
        publication.batch.state[0].payload["publication"],
        "published"
    );
    assert_eq!(*secure_checkpoint.0.lock().unwrap(), [checkpoint]);
}

/// Compare the wire protocol's legacy and batched host paths with real
/// directory transactions. Timings exclude fixture creation and peer setup.
#[test]
#[ignore = "manual disk-backed host confirmation measurement"]
fn measure_fresh_peer_confirmation_batches() {
    use crate::application::sync::ConfirmHostMutation;

    for width in [1usize, 8, 8, 1] {
        let f = fixture();
        f.db.configure_library_control(plane(&f));
        let peer = DeviceId::new();
        f.db.authorize_sync_peer(f.b_binding, peer, "peer".into(), "test-token".into())
            .unwrap();
        let checkpoint = RecordingCheckpoint::default();
        let mut previous = None;
        let entries: Vec<_> = (1..=32)
            .map(|seq| {
                let mut candidate = candidate(&f, seq, previous);
                candidate.origin_device_id = peer;
                previous = Some(candidate.mutation_id);
                BatchConfirmationEntry {
                    candidate,
                    changed_at_ms: Some(seq),
                }
            })
            .collect();
        let timer = std::time::Instant::now();
        for chunk in entries.chunks(width) {
            if width == 1 {
                let entry = &chunk[0];
                ConfirmHostMutation::new(&f.db, &checkpoint)
                    .execute_at(f.b_binding, &entry.candidate, entry.changed_at_ms)
                    .unwrap();
            } else {
                let staged =
                    f.db.stage_fresh_peer_batch(f.b_binding, chunk)
                        .unwrap()
                        .unwrap();
                ConfirmHostMutationBatch::new(&f.db, &checkpoint)
                    .publish_staged(&staged)
                    .unwrap();
            }
        }
        let elapsed = timer.elapsed();
        let advances = checkpoint.0.lock().unwrap().len();
        assert_eq!(advances, entries.len() / width);
        let commits =
            f.db.published_commits_after(
                f.b_binding,
                crate::domain::sync::CommitSeq::GENESIS,
                [0; 32],
                64,
            )
            .unwrap();
        assert_eq!(commits.len(), entries.len());
        eprintln!(
            "32 peer edits, batch size {width}: {advances} checkpoint advances in {elapsed:.3?}"
        );
    }
}
