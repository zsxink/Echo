//! Host enrollment and upgrade with portable history from previous devices.

use super::*;
use crate::application::ports::{
    BatchConfirmationEntry, HostBatchConfirmationPort, HostCommitLedgerPort, HostSnapshotPort,
    RemoteApplyPort, RemoteCommit, ReplicaSnapshotApplyPort, ReplicaSnapshotPage,
};
use crate::domain::sync::{DeviceId, MutationCandidate, MutationId};
use uuid::Uuid;

fn set_bucket(db: &SqliteDatabase, song: SongId, device: Uuid, count: i64) {
    db.writer.run(move |tx| {
        tx.execute(
            "INSERT OR REPLACE INTO sync_device_play_counts(song_uuid,device_id,play_count) VALUES(?1,?2,?3)",
            params![song.to_string(),device.to_string(),count],
        ).map_err(storage)?;
        Ok(())
    }).unwrap();
}

fn baseline(
    db: &SqliteDatabase,
    root: LibraryRootId,
    binding: SyncBinding,
) -> (SongId, Uuid, Uuid) {
    let mut imported = song(root, "media/history.flac", "History", "Artist");
    imported.apply_scan_facts(
        "a".repeat(64),
        17,
        1,
        crate::domain::media::AudioFormat::Flac,
    );
    SongRepository::upsert(db, &imported).unwrap();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    set_bucket(db, imported.id(), first, 7);
    set_bucket(db, imported.id(), second, 12);
    db.bind_sync_library(binding, true, root).unwrap();
    assert_eq!(db.ensure_host_sync_baseline(binding, root).unwrap(), 3);
    (imported.id(), first, second)
}

fn publish(db: &SqliteDatabase, binding: SyncBinding, candidate: &MutationCandidate) {
    let staged = db.stage_confirmation(binding, candidate).unwrap();
    db.mark_published(staged.checkpoint.unwrap()).unwrap();
}

#[test]
fn batch_confirms_portable_history_without_reattribution_or_peer_privileges() {
    let (_dir, db, root) = database();
    let binding = binding();
    let (id, first, second) = baseline(&db, root, binding);
    let entries: Vec<_> = db
        .pending_local_mutations(8)
        .unwrap()
        .into_iter()
        .map(|candidate| BatchConfirmationEntry {
            candidate,
            changed_at_ms: None,
        })
        .collect();
    let mut forged = entries[2].candidate.clone();
    let peer = DeviceId::new();
    db.authorize_sync_peer(binding, peer, "peer".into(), "credential".into())
        .unwrap();
    forged.origin_device_id = peer;
    forged.origin_seq = 1;
    forged.previous_mutation_id = None;
    forged.mutation_id = MutationId::new();
    forged.payload["updated_by_device_id"] = peer.as_uuid().to_string().into();
    let refusal = db.stage_confirmation(binding, &forged).unwrap();
    assert!(refusal.outcome_json.contains("UnauthorizedPlayStatsBucket"));
    let staged = db.stage_confirmation_batch(binding, &entries).unwrap();
    let checkpoints: Vec<_> = staged.iter().map(|s| s.checkpoint.unwrap()).collect();
    db.mark_published_batch(&checkpoints).unwrap();
    assert_eq!(
        db.device_play_counts(id).unwrap(),
        [(first, 7), (second, 12)].into()
    );
    assert_eq!(db.ensure_host_sync_baseline(binding, root).unwrap(), 0);
    assert!(db.pending_local_mutations(8).unwrap().is_empty());
}

fn reject_legacy_baseline(
    db: &SqliteDatabase,
    binding: SyncBinding,
    song: SongId,
    first: Uuid,
) -> MutationCandidate {
    let pending = db.pending_local_mutations(8).unwrap();
    for candidate in &pending[..2] {
        publish(db, binding, candidate);
    }
    let stats = pending[2].clone();
    // Simulate the old refusal without disabling production authorization:
    // the frozen snapshot exceeds the evidence available at confirmation.
    set_bucket(db, song, first, 6);
    let staged = db.stage_confirmation(binding, &stats).unwrap();
    assert!(staged.outcome_json.contains("UnauthorizedPlayStatsBucket"));
    db.reject_local_mutation(stats.mutation_id, staged.outcome_json)
        .unwrap();
    set_bucket(db, song, first, 7);
    stats
}

#[test]
fn rejected_history_reaches_an_enrolled_replica_once_after_new_playback() {
    let (dir, db, root) = database();
    let binding = binding();
    let (id, first, second) = baseline(&db, root, binding);
    let rejected = reject_legacy_baseline(&db, binding, id, first);
    let local = db.current_device_id().as_uuid();
    let host = DeviceId::from_uuid(local);
    let mut playback = rejected.payload.clone();
    playback["by_device"] = serde_json::json!({local.to_string(): 1});
    playback["revision"] = 2.into();
    db.writer
        .run(move |tx| {
            statements::enqueue_object_snapshot(
                tx,
                "play-stats",
                &id.to_string(),
                &playback,
                "upsert",
            )?;
            Ok(())
        })
        .unwrap();
    publish(&db, binding, &db.pending_local_mutations(8).unwrap()[0]);
    let (_replica_dir, replica, replica_root) = database();
    replica
        .bind_sync_library(binding, false, replica_root)
        .unwrap();
    let session = db.create_host_snapshot(binding, 16, 60_000).unwrap();
    let page = db.host_snapshot_page(binding, &session.token, 0).unwrap();
    replica
        .apply_snapshot_page(
            host,
            &ReplicaSnapshotPage {
                snapshot_token: session.token,
                checkpoint: session.checkpoint,
                page_index: 0,
                next_page_index: None,
                records: page.records,
            },
        )
        .unwrap();
    assert_eq!(replica.device_play_counts(id).unwrap(), [(local, 1)].into());
    assert_eq!(db.ensure_host_sync_baseline(binding, root).unwrap(), 1);
    let pending = db.pending_local_mutations(8).unwrap();
    assert_eq!(pending.len(), 1);
    let repair = &pending[0];
    assert_ne!(repair.mutation_id, rejected.mutation_id);
    drop(db);
    let db = SqliteDatabase::open(dir.path().join("echo.db")).unwrap();
    assert_eq!(db.ensure_host_sync_baseline(binding, root).unwrap(), 0);
    assert_eq!(db.pending_local_mutations(8).unwrap(), pending);
    publish(&db, binding, repair);
    assert_eq!(db.ensure_host_sync_baseline(binding, root).unwrap(), 0);
    assert!(db
        .stage_confirmation(binding, &rejected)
        .unwrap()
        .checkpoint
        .is_none());
    let anchor = session.checkpoint;
    let commits = db
        .published_commits_after(binding, anchor.sequence, anchor.digest, 8)
        .unwrap();
    assert_eq!(commits.len(), 1);
    let published = &commits[0];
    let body: serde_json::Value = serde_json::from_str(&published.canonical_json).unwrap();
    let commit = RemoteCommit {
        sequence: published.sequence,
        previous_digest: published.previous_digest,
        digest: published.digest,
        origin_device_id: host,
        mutation_id: repair.mutation_id,
        object: repair.object,
        payload_json: body["mutation"]["payload"].to_string(),
        canonical_json: published.canonical_json.clone(),
        is_tombstone: false,
    };
    for expected in [1, 0] {
        let applied = replica
            .apply_remote_batch(binding, host, anchor, std::slice::from_ref(&commit))
            .unwrap();
        assert_eq!(applied.applied, expected);
        assert_eq!(
            replica.device_play_counts(id).unwrap(),
            [(first, 7), (second, 12), (local, 1)].into()
        );
        assert_eq!(
            SongRepository::by_id(&replica, id)
                .unwrap()
                .unwrap()
                .play_count()
                .as_u64(),
            20
        );
    }
}

#[test]
fn repaired_event_rolls_back_on_failure_and_excludes_deleted_songs() {
    let (_dir, db, root) = database();
    let binding = binding();
    let (id, first, _) = baseline(&db, root, binding);
    reject_legacy_baseline(&db, binding, id, first);
    db.writer.run(|tx| tx.execute_batch(
        "CREATE TRIGGER fail_repair BEFORE INSERT ON sync_outbox BEGIN SELECT RAISE(ABORT,'injected'); END;"
    ).map_err(storage)).unwrap();
    assert!(db.ensure_host_sync_baseline(binding, root).is_err());
    assert!(db.pending_local_mutations(8).unwrap().is_empty());
    db.writer.run(move |tx| {
        tx.execute_batch("DROP TRIGGER fail_repair").map_err(storage)?;
        tx.execute("UPDATE sync_object_versions SET is_tombstone=1 WHERE object_type='song' AND object_uuid=?1",[id.to_string()]).map_err(storage)?;
        Ok(())
    }).unwrap();
    assert_eq!(db.ensure_host_sync_baseline(binding, root).unwrap(), 0);
}

#[test]
fn alias_history_is_verified_before_normalization_and_repaired_on_the_live_song() {
    for interrupt in [false, true] {
        let (_dir, db, root) = database();
        let binding = binding();
        let mut ids = Vec::new();
        for path in ["media/a.flac", "media/b.flac"] {
            let mut track = song(root, path, "same audio", "artist");
            track.apply_scan_facts(
                "a".repeat(64),
                17,
                1,
                crate::domain::media::AudioFormat::Flac,
            );
            // Missing copies keep their hash without violating the unique
            // index for available audio in a single library.
            track.mark_missing();
            SongRepository::upsert(&db, &track).unwrap();
            ids.push(track.id());
        }
        ids.sort_by_key(ToString::to_string);
        let device = Uuid::new_v4();
        set_bucket(&db, ids[1], device, 12);
        db.bind_sync_library(binding, true, root).unwrap();
        assert_eq!(db.ensure_host_sync_baseline(binding, root).unwrap(), 6);
        let pending = db.pending_local_mutations(8).unwrap();
        for entry in &pending[..5] {
            publish(&db, binding, entry);
        }
        let alias_event = &pending[5];
        assert_eq!(alias_event.object, ObjectKey::PlayStats(ids[1]));
        if interrupt {
            // Simulate the old host stopping after its inbox commit but before
            // reject_local_mutation. The alias projection already copied 12.
            set_bucket(&db, ids[1], device, 11);
            let refusal = db.stage_confirmation(binding, alias_event).unwrap();
            assert!(refusal.outcome_json.contains("UnauthorizedPlayStatsBucket"));
            set_bucket(&db, ids[1], device, 12);
            assert_eq!(db.ensure_host_sync_baseline(binding, root).unwrap(), 1);
            assert_eq!(db.ensure_host_sync_baseline(binding, root).unwrap(), 0);
            let queue = db.pending_local_mutations(8).unwrap();
            assert_eq!(queue.len(), 2);
            assert_eq!(queue[1].object, ObjectKey::PlayStats(ids[0]));
            db.reject_local_mutation(alias_event.mutation_id, refusal.outcome_json)
                .unwrap();
            publish(&db, binding, &queue[1]);
        } else {
            publish(&db, binding, alias_event);
        }
        let snapshot = db.create_host_snapshot(binding, 16, 60_000).unwrap();
        let page = db.host_snapshot_page(binding, &snapshot.token, 0).unwrap();
        assert!(page.records.iter().any(|record| matches!(
            record, crate::application::ports::HostSnapshotRecord::Object { candidate, .. }
            if candidate.object == ObjectKey::PlayStats(ids[0]) && candidate.payload["by_device"][device.to_string()] == 12
        )));
        assert_eq!(db.ensure_host_sync_baseline(binding, root).unwrap(), 0);
    }
}
