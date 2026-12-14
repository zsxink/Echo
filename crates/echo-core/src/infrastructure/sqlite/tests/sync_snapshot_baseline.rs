use super::super::super::support::storage;
use super::*;
use crate::application::ports::HostEpochRecoveryPort;
use crate::domain::sync::PROTOCOL_VERSION;

#[path = "sync_snapshot_baseline_equivalence.rs"]
mod equivalence;
#[path = "sync_host_log_truncation.rs"]
mod truncation;

fn seed_baseline(database: &SqliteDatabase, binding: SyncBinding) -> MutationCandidate {
    let checkpoint = with_resource(database, binding, "media/snapshot.flac");
    let session = database.create_host_snapshot(binding, 16, 60_000).unwrap();
    let records = database
        .host_snapshot_page(binding, &session.token, 0)
        .unwrap()
        .records;
    let [HostSnapshotRecord::Object { candidate, .. }] = records.as_slice() else {
        panic!("expected one object to seed the baseline");
    };
    let candidate = candidate.clone();
    replace_baseline(database, checkpoint, &records);
    database
        .writer
        .run(move |connection| {
            connection
                .execute(
                    "DELETE FROM sync_snapshot_sessions WHERE token=?1",
                    [session.token],
                )
                .map_err(storage)?;
            Ok(())
        })
        .unwrap();
    candidate
}

fn replace_baseline(
    database: &SqliteDatabase,
    checkpoint: CommitCheckpoint,
    records: &[HostSnapshotRecord],
) {
    let objects: Vec<_> = records
        .iter()
        .filter_map(|record| match record {
            HostSnapshotRecord::Object { candidate, .. } => Some((
                serde_json::to_string(&candidate.object).unwrap(),
                serde_json::to_string(record).unwrap(),
            )),
            HostSnapshotRecord::SongAlias { .. } | HostSnapshotRecord::PlaylistMemberAlias(_) => {
                None
            }
        })
        .collect();
    let binding = checkpoint.binding;
    database
        .writer
        .run(move |connection| {
            let library = binding.library_id.as_uuid().to_string();
            let authority = binding.authority_id.as_uuid().to_string();
            let epoch = binding.epoch.as_u64();
            let tx = connection.transaction().map_err(storage)?;
            tx.execute(
                "DELETE FROM sync_snapshot_baselines WHERE library_id=?1 AND authority_id=?2 AND epoch=?3",
                params![library, authority, epoch],
            )
            .map_err(storage)?;
            tx.execute(
                "INSERT INTO sync_snapshot_baselines
                 (library_id,authority_id,epoch,evidence_version,commit_seq,commit_digest,record_count)
                 VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    library,
                    authority,
                    epoch,
                    PROTOCOL_VERSION,
                    checkpoint.sequence.as_u64(),
                    checkpoint.digest,
                    objects.len()
                ],
            )
            .map_err(storage)?;
            for (key, record) in objects {
                tx.execute(
                    "INSERT INTO sync_snapshot_baseline_records
                     (library_id,authority_id,epoch,object_key,record_json) VALUES(?1,?2,?3,?4,?5)",
                    params![library, authority, epoch, key, record],
                )
                .map_err(storage)?;
            }
            tx.commit().map_err(storage)
        })
        .unwrap();
}

fn count_rows(database: &SqliteDatabase, table: &str) -> u64 {
    database
        .with_reader(|connection| {
            connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .map_err(storage)
        })
        .unwrap()
}

#[test]
fn snapshot_replays_only_the_published_suffix_and_keeps_baseline_refs_out_of_sessions() {
    let (_directory, database, binding) = host();
    let first = seed_baseline(&database, binding);
    assert_eq!(count_rows(&database, "sync_snapshot_resource_refs"), 0);
    let second = MutationCandidate {
        origin_seq: 2,
        previous_mutation_id: Some(first.mutation_id),
        ..candidate(&database, SongId::new())
    };
    let checkpoint = publish(&database, binding, &second);
    database
        .writer
        .run(|connection| {
            // A folded prefix is not read again while creating another session.
            connection
                .execute(
                    "UPDATE sync_commits SET canonical_json='{}' WHERE commit_seq=1",
                    [],
                )
                .map_err(storage)?;
            Ok(())
        })
        .unwrap();
    let session = database.create_host_snapshot(binding, 16, 60_000).unwrap();
    assert_eq!(session.checkpoint, checkpoint);
    assert_eq!(session.record_count, 2);
    let page = database
        .host_snapshot_page(binding, &session.token, 0)
        .unwrap();
    assert!(page.records.iter().any(|record| {
        matches!(record, HostSnapshotRecord::Object { candidate, resources, .. }
            if candidate == &first && resources.len() == 1)
    }));
    // Only the expiring session pins the resource.
    assert_eq!(count_rows(&database, "sync_snapshot_resource_refs"), 1);
    database
        .writer
        .run(|connection| {
            connection
                .execute(
                    "UPDATE sync_commits SET previous_digest=zeroblob(32) WHERE commit_seq=2",
                    [],
                )
                .map_err(storage)?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        database.create_host_snapshot(binding, 16, 60_000),
        Err(Error::Conflict { what, .. }) if what.contains("sequence gap or fork")
    ));
    assert_eq!(count_rows(&database, "sync_snapshot_sessions"), 1);
}

#[test]
fn root_switch_and_epoch_recovery_keep_the_baseline_with_its_lineage() {
    let (directory, database, binding) = host();
    seed_baseline(&database, binding);
    let root = LibraryRepository::active_root(&database)
        .unwrap()
        .unwrap()
        .id();
    let other = LibraryRootId::new();
    LibraryRepository::upsert(
        &database,
        &LibraryRoot::new(other, directory.path().join("other"), false, true),
    )
    .unwrap();
    database.select_sync_context(other).unwrap();
    assert_eq!(count_rows(&database, "sync_snapshot_baseline_records"), 0);
    assert_eq!(
        count_rows(&database, "archived_sync_snapshot_baseline_records"),
        1
    );
    database.select_sync_context(root).unwrap();
    assert_eq!(count_rows(&database, "archived_sync_snapshot_baselines"), 0);
    let restored = database.create_host_snapshot(binding, 16, 60_000).unwrap();
    assert_eq!(restored.record_count, 1);
    assert_eq!(restored.checkpoint.sequence.as_u64(), 1);
    let new_binding = SyncBinding {
        epoch: Epoch::from_u64(2),
        authority_id: AuthorityId::new(),
        ..binding
    };
    database
        .rotate_host_epoch(root, binding, new_binding)
        .unwrap();
    assert_eq!(count_rows(&database, "sync_snapshot_baseline_records"), 0);
    assert_eq!(
        count_rows(&database, "recovery_sync_snapshot_baseline_records"),
        1
    );
    let snapshot = database
        .create_host_snapshot(new_binding, 16, 60_000)
        .unwrap();
    assert_eq!(snapshot.record_count, 0);
    assert_eq!(snapshot.checkpoint.sequence.as_u64(), 0);
    database.detach_lan_sync_context(root).unwrap();
    assert_eq!(count_rows(&database, "recovery_sync_snapshot_baselines"), 0);
    assert_eq!(
        count_rows(&database, "recovery_sync_snapshot_baseline_records"),
        0
    );
}
