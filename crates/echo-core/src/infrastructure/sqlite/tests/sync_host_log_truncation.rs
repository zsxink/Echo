//! D37 production-path coverage for the default-off host log reclamation.

use super::equivalence::{play_count, publish_sparse_stats, read_snapshot};
use super::*;
use crate::application::ports::{
    AppliedCheckpointOutcome, ControlPlanePort, HostAppliedCheckpointPort, HostCommitLedgerPort,
    HostCommitPageReader, LibraryProjectionPort, LibrarySyncRecoveryPort, ResourceRetentionPort,
};
use crate::domain::library::durability::{
    ProjectionUnresolvedReason, RecoverySessionRole, SyncRecoveryContext,
};
use crate::domain::library::LibraryManifest;
use crate::domain::sync::{
    CommitSeq, DeviceId, MutationCandidate, MutationId, ObjectKey, ResourceDigest,
    SharedResourceKind, SharedResourceManifest,
};
use crate::infrastructure::filesystem::{RootControlPlane, RootRegistry};

fn active_root(database: &SqliteDatabase) -> LibraryRootId {
    LibraryRepository::active_root(database)
        .unwrap()
        .unwrap()
        .id()
}

fn publish_chain(
    database: &SqliteDatabase,
    binding: SyncBinding,
    count: usize,
) -> Vec<(MutationCandidate, CommitCheckpoint)> {
    let mut previous = None;
    (1..=count)
        .map(|origin_seq| {
            let song = SongId::new();
            let mut candidate = MutationCandidate {
                origin_seq: origin_seq as u64,
                previous_mutation_id: previous,
                ..candidate(database, song)
            };
            // Every published song needs its own media path; a duplicate path
            // becomes a pending projection row under `echo/`, which portable
            // records deliberately refuse to export.
            candidate.payload["relative_path"] =
                serde_json::json!(format!("media/snapshot-{origin_seq}.flac"));
            let checkpoint = publish(database, binding, &candidate);
            previous = Some(candidate.mutation_id);
            (candidate, checkpoint)
        })
        .collect()
}

fn authorize(database: &SqliteDatabase, binding: SyncBinding, name: &str) -> (DeviceId, [u8; 16]) {
    let device = DeviceId::new();
    database
        .authorize_sync_peer(binding, device, name.to_owned(), format!("vault-{name}"))
        .unwrap();
    let generation = database
        .authorized_sync_peer_credentials()
        .unwrap()
        .into_iter()
        .find(|credential| credential.device == device)
        .unwrap()
        .generation;
    (device, generation)
}

fn report(
    database: &SqliteDatabase,
    root: LibraryRootId,
    device: DeviceId,
    generation: [u8; 16],
    checkpoint: CommitCheckpoint,
) {
    assert_eq!(
        database
            .report_applied_checkpoint(root, device, generation, checkpoint)
            .unwrap(),
        AppliedCheckpointOutcome::Accepted
    );
}

fn published_rows(database: &SqliteDatabase) -> i64 {
    database
        .with_reader(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM sync_commits WHERE publication_state='published'",
                    [],
                    |row| row.get(0),
                )
                .map_err(storage)
        })
        .unwrap()
}

fn baseline_sequence(database: &SqliteDatabase) -> Option<u64> {
    database
        .with_reader(|connection| {
            connection
                .query_row(
                    "SELECT commit_seq FROM sync_snapshot_baselines",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage)
        })
        .unwrap()
}

fn production_host() -> (
    tempfile::TempDir,
    SqliteDatabase,
    SyncBinding,
    LibraryRootId,
    std::sync::Arc<RootControlPlane>,
    LibraryManifest,
) {
    let (directory, database, binding) = host();
    let root = active_root(&database);
    let registry = RootRegistry::new();
    let library_path = directory.path().join("library");
    std::fs::create_dir_all(&library_path).unwrap();
    registry.register(root, &library_path);
    let plane = std::sync::Arc::new(RootControlPlane::new(registry));
    let manifest = LibraryManifest::new(
        crate::domain::library::LibraryId::from_uuid(uuid::Uuid::new_v4()),
        "reclamation recovery",
    );
    plane.write_manifest(root, &manifest).unwrap();
    database.configure_library_control(plane.clone());
    (directory, database, binding, root, plane, manifest)
}

fn json_rows(database: &SqliteDatabase, query: &str) -> Vec<String> {
    database
        .with_reader(|connection| {
            let mut statement = connection.prepare(query).map_err(storage)?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            Ok(rows)
        })
        .unwrap()
}

/// Every durable fact that is not the online `sync_commits` log. Reclamation
/// may remove published commit rows, but none of these values may move.
#[derive(Debug, Eq, PartialEq)]
struct PreservedFacts {
    recovery_records: Vec<String>,
    mutations: Vec<String>,
    outbox: Vec<String>,
    inbox: Vec<String>,
    conflicts: Vec<String>,
    object_versions: Vec<String>,
    song_aliases: Vec<String>,
    member_aliases: Vec<String>,
}

fn preserved_facts(database: &SqliteDatabase) -> PreservedFacts {
    PreservedFacts {
        recovery_records: json_rows(
            database,
            "SELECT json_object('key',object_key,'kind',row_kind)
             FROM library_recovery_records ORDER BY object_key",
        ),
        mutations: json_rows(
            database,
            "SELECT json_object('id',mutation_id,'origin',origin_device_id,'seq',origin_seq,
                    'previous',previous_mutation_id,'kind',object_type,'object',object_uuid,
                    'operation',operation,'revision',local_revision,'base',base_object_version,
                    'payload',payload_json,'digest',payload_digest,'status',status,
                    'outcome',outcome_json,'created',created_at,'resources',resource_refs_json,
                    'root',local_root_uuid)
             FROM sync_mutations ORDER BY mutation_id",
        ),
        outbox: json_rows(
            database,
            "SELECT json_object('id',outbox_id,'kind',object_type,'object',object_uuid,
                    'revision',revision,'operation',operation,'payload',payload_json,
                    'created',created_at,'pushed',pushed_at,'mutation',mutation_id,
                    'root',local_root_uuid)
             FROM sync_outbox ORDER BY outbox_id",
        ),
        inbox: json_rows(
            database,
            "SELECT json_object('origin',origin_device_id,'mutation',mutation_id,
                    'digest',payload_digest,'outcome',outcome_json,'commit',commit_seq,
                    'received',received_at)
             FROM sync_inbox ORDER BY origin_device_id,mutation_id",
        ),
        conflicts: json_rows(
            database,
            "SELECT json_object('id',conflict_id,'kind',object_type,'object',object_uuid,
                    'replaced_version',replaced_version,'accepted_version',accepted_version,
                    'replaced',replaced_payload_json,'accepted',accepted_payload_json,
                    'resolved',resolved_at)
             FROM sync_conflicts ORDER BY conflict_id",
        ),
        object_versions: json_rows(
            database,
            "SELECT json_object('kind',object_type,'object',object_uuid,
                    'version',object_version,'commit',commit_seq,'payload',payload_json,
                    'deleted',is_tombstone,'changed',changed_at_ms)
             FROM sync_object_versions ORDER BY object_type,object_uuid",
        ),
        song_aliases: json_rows(
            database,
            "SELECT json_object('alias',alias_song_uuid,'canonical',canonical_song_uuid,
                    'commit',commit_seq)
             FROM sync_song_aliases ORDER BY alias_song_uuid",
        ),
        member_aliases: json_rows(
            database,
            "SELECT json_object('playlist',playlist_uuid,'alias',alias_member_uuid,
                    'canonical',canonical_member_uuid,'commit',commit_seq)
             FROM sync_member_aliases ORDER BY playlist_uuid,alias_member_uuid",
        ),
    }
}

fn recovery_context(
    database: &SqliteDatabase,
    root: LibraryRootId,
    manifest: &LibraryManifest,
    role: RecoverySessionRole,
    checkpoint: CommitCheckpoint,
) -> SyncRecoveryContext {
    SyncRecoveryContext {
        root,
        local_library_id: manifest.library_id,
        local_author: DeviceId::from_uuid(database.current_device_id().as_uuid()),
        role,
        verified_checkpoint: checkpoint,
    }
}

fn publish_with_resource(
    database: &SqliteDatabase,
    binding: SyncBinding,
    relative_path: &str,
) -> (MutationCandidate, CommitCheckpoint) {
    let manifest = SharedResourceManifest::new(
        SharedResourceKind::Audio,
        ResourceDigest::from_bytes([0xab; 32]),
        3,
        "audio/flac".into(),
        relative_path,
    )
    .unwrap();
    let candidate = MutationCandidate {
        resource_refs: vec![manifest],
        ..candidate(database, SongId::new())
    };
    let checkpoint = publish(database, binding, &candidate);
    (candidate, checkpoint)
}

#[test]
fn truncation_uses_the_slowest_live_report_and_survives_an_empty_suffix() {
    let (_directory, database, binding) = host();
    let root = active_root(&database);
    let chain = publish_chain(&database, binding, 3);
    assert_eq!(published_rows(&database), 3);

    // The independent switch is off by default: a cycle skips before any read
    // or write of the log.
    assert_eq!(database.truncate_host_log(binding).unwrap(), None);
    assert_eq!(published_rows(&database), 3);
    assert_eq!(baseline_sequence(&database), None);

    database.set_host_log_truncation(true).unwrap();
    // Zero effective authorizations skip.
    assert_eq!(database.truncate_host_log(binding).unwrap(), None);
    assert_eq!(baseline_sequence(&database), None);

    let (slow, slow_generation) = authorize(&database, binding, "slow");
    let (fast, fast_generation) = authorize(&database, binding, "fast");
    report(&database, root, fast, fast_generation, chain[2].1);
    // A missing report is GENESIS and holds the watermark at zero.
    assert_eq!(database.truncate_host_log(binding).unwrap(), None);
    assert_eq!(baseline_sequence(&database), None);

    report(&database, root, slow, slow_generation, chain[0].1);
    let first = database.truncate_host_log(binding).unwrap().unwrap();
    assert_eq!(first, chain[0].1);
    assert_eq!(baseline_sequence(&database), Some(1));
    assert_eq!(published_rows(&database), 2);
    assert_eq!(count_rows(&database, "sync_snapshot_baseline_records"), 1);

    report(&database, root, slow, slow_generation, chain[1].1);
    report(&database, root, fast, fast_generation, chain[1].1);
    let second = database.truncate_host_log(binding).unwrap().unwrap();
    assert_eq!(second, chain[1].1);
    assert_eq!(baseline_sequence(&database), Some(2));

    // A revoked authorization no longer pins the watermark.
    database.revoke_sync_peer(slow).unwrap();
    report(&database, root, fast, fast_generation, chain[2].1);
    let third = database.truncate_host_log(binding).unwrap().unwrap();
    assert_eq!(third, chain[2].1);
    assert_eq!(baseline_sequence(&database), Some(3));
    assert_eq!(published_rows(&database), 0);

    // An empty published suffix still continues at H, and the retained
    // baseline is a valid pull anchor.
    let next = MutationCandidate {
        origin_seq: 4,
        previous_mutation_id: Some(chain[2].0.mutation_id),
        ..candidate(&database, SongId::new())
    };
    let next_checkpoint = publish(&database, binding, &next);
    assert_eq!(next_checkpoint.sequence.as_u64(), 4);
    let snapshot = read_snapshot(&database, binding);
    assert_eq!(snapshot.checkpoint, next_checkpoint);
    assert_eq!(snapshot.records.len(), 4);
    let page = database
        .published_commits_after(binding, chain[2].1.sequence, chain[2].1.digest, 16)
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].sequence, next_checkpoint.sequence);
    assert_eq!(
        database.latest_published_sync_checkpoint(binding).unwrap(),
        next_checkpoint
    );
}

#[test]
#[allow(clippy::too_many_lines)] // One end-to-end reclamation scenario covering receipts, tombstones and media.
fn truncation_keeps_receipts_tombstones_and_media_after_reclaim() {
    let (directory, database, binding) = host();
    let root = active_root(&database);
    // Receipt replay below the folded baseline is proven from the retained
    // directory ledger, so this case runs the production control plane.
    let registry = RootRegistry::new();
    let library_path = directory.path().join("library");
    std::fs::create_dir_all(&library_path).unwrap();
    registry.register(root, &library_path);
    let plane = std::sync::Arc::new(RootControlPlane::new(registry));
    plane
        .write_manifest(
            root,
            &LibraryManifest::new(
                crate::domain::library::LibraryId::from_uuid(uuid::Uuid::new_v4()),
                "host log truncation",
            ),
        )
        .unwrap();
    database.configure_library_control(plane);
    let (first, first_checkpoint) =
        publish_with_resource(&database, binding, "media/snapshot.flac");
    let song_b = SongId::new();
    let second = MutationCandidate {
        origin_seq: 2,
        previous_mutation_id: Some(first.mutation_id),
        payload: serde_json::json!({"song_uuid":song_b,"relative_path":"media/b.flac","title":"b","added_at":2}),
        ..candidate(&database, song_b)
    };
    let second_checkpoint = publish(&database, binding, &second);
    let tombstone = MutationCandidate {
        origin_seq: 3,
        previous_mutation_id: Some(second.mutation_id),
        object: ObjectKey::Song(song_b),
        payload: serde_json::json!({"tombstone": true}),
        resource_refs: Vec::new(),
        ..candidate(&database, song_b)
    };
    let tombstone_checkpoint = publish(&database, binding, &tombstone);
    assert_eq!(tombstone_checkpoint.sequence.as_u64(), 3);
    assert_eq!(second_checkpoint.sequence.as_u64(), 2);

    let (peer, generation) = authorize(&database, binding, "peer");
    report(&database, root, peer, generation, tombstone_checkpoint);
    database.set_host_log_truncation(true).unwrap();
    let reclaimed = database.truncate_host_log(binding).unwrap().unwrap();
    assert_eq!(reclaimed, tombstone_checkpoint);
    assert_eq!(published_rows(&database), 0);
    assert_eq!(
        count_rows(&database, "sync_snapshot_resource_refs"),
        0,
        "a baseline must not become a permanent transfer session"
    );

    // Media referenced only from the reclaimed published prefix stays held.
    database.rebuild_resource_holds(root).unwrap();
    let digest = ResourceDigest::from_bytes([0xab; 32]);
    let held: i64 = database
        .with_reader(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM sync_resource_holds
                     WHERE local_root_uuid=?1 AND owner_kind='baseline' AND content_hash=?2",
                    params![root.to_string(), digest.as_bytes().as_slice()],
                    |row| row.get(0),
                )
                .map_err(storage)
        })
        .unwrap();
    assert_eq!(held, 1);

    // A local pending projection may differ from the published value; a new
    // snapshot still folds the original published resource manifest from the
    // baseline.
    let ObjectKey::Song(song_a) = first.object else {
        unreachable!()
    };
    database
        .writer
        .run(move |connection| {
            connection
                .execute(
                    "UPDATE sync_object_versions SET payload_json=?1
                     WHERE object_type='song' AND object_uuid=?2",
                    params![
                        serde_json::json!({"song_uuid": song_a, "title": "local pending"})
                            .to_string(),
                        song_a.as_uuid().to_string()
                    ],
                )
                .map_err(storage)?;
            Ok(())
        })
        .unwrap();
    let snapshot = read_snapshot(&database, binding);
    assert_eq!(snapshot.checkpoint, tombstone_checkpoint);
    assert!(snapshot.records.iter().any(|record| matches!(record,
        HostSnapshotRecord::Object { candidate, resources, .. }
            if candidate.object == ObjectKey::Song(song_a)
                && candidate.payload["title"] == "published"
                && resources.len() == 1
                && resources[0].digest == digest
    )));

    // Published receipts replay for reclaimed rows without a live commit row.
    let replayed = database
        .published_confirmation(binding, &first)
        .unwrap()
        .expect("reclaimed published receipt replays");
    assert_eq!(replayed.checkpoint, Some(first_checkpoint));

    // The tombstone identity survives in the baseline: a later live mutation
    // for the same object is still rejected as already deleted.
    let next_song = SongId::new();
    let next = MutationCandidate {
        origin_seq: 4,
        previous_mutation_id: Some(tombstone.mutation_id),
        payload: serde_json::json!({"song_uuid":next_song,"relative_path":"media/c.flac","title":"c","added_at":3}),
        ..candidate(&database, next_song)
    };
    let next_checkpoint = publish(&database, binding, &next);
    assert_eq!(next_checkpoint.sequence.as_u64(), 4);
    let resurrect = MutationCandidate {
        mutation_id: MutationId::new(),
        origin_seq: 5,
        previous_mutation_id: Some(next.mutation_id),
        object: ObjectKey::Song(song_b),
        payload: serde_json::json!({"song_uuid":song_b,"relative_path":"b.flac","title":"back","added_at":2}),
        ..candidate(&database, song_b)
    };
    let outcome = database.stage_confirmation(binding, &resurrect).unwrap();
    assert_eq!(outcome.checkpoint, None);
    assert!(
        outcome.outcome_json.contains("object_already_deleted"),
        "{}",
        outcome.outcome_json
    );
}

#[test]
fn failed_baseline_write_and_delete_roll_back_together() {
    let (_directory, database, binding) = host();
    let root = active_root(&database);
    let chain = publish_chain(&database, binding, 2);
    let (peer, generation) = authorize(&database, binding, "peer");
    report(&database, root, peer, generation, chain[1].1);
    database.set_host_log_truncation(true).unwrap();
    let expected = database
        .with_reader(|connection| {
            connection
                .query_row(
                    "SELECT value FROM sync_state WHERE key LIKE 'host_published_seq:%'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(storage)
        })
        .unwrap();

    database
        .writer
        .run(|connection| {
            connection
                .execute_batch(
                    "CREATE TRIGGER fail_truncation_delete
                     BEFORE DELETE ON sync_commits
                     BEGIN SELECT RAISE(ABORT, 'injected truncation failure'); END;",
                )
                .map_err(storage)?;
            Ok(())
        })
        .unwrap();
    assert!(database.truncate_host_log(binding).is_err());
    assert_eq!(baseline_sequence(&database), None);
    assert_eq!(count_rows(&database, "sync_snapshot_baseline_records"), 0);
    assert_eq!(published_rows(&database), 2);
    let unchanged = database
        .with_reader(|connection| {
            connection
                .query_row(
                    "SELECT value FROM sync_state WHERE key LIKE 'host_published_seq:%'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(storage)
        })
        .unwrap();
    assert_eq!(unchanged, expected);

    database
        .writer
        .run(|connection| {
            connection
                .execute_batch("DROP TRIGGER fail_truncation_delete;")
                .map_err(storage)?;
            Ok(())
        })
        .unwrap();
    let checkpoint = database.truncate_host_log(binding).unwrap().unwrap();
    assert_eq!(checkpoint, chain[1].1);
    assert_eq!(baseline_sequence(&database), Some(2));
    assert_eq!(published_rows(&database), 0);
}

#[path = "sync_host_log_truncation_recovery.rs"]
mod recovery;
