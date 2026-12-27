//! One process, two real ledgers and control planes. The restored replica has
//! not pulled A before the host folds it into a snapshot.
use super::*;
use crate::application::ports::{
    DeviceIdProvider, HostAppliedCheckpointPort, HostCommitLedgerPort, HostSnapshotPort,
    LocalSyncQueuePort, PlaylistRepository, RemoteApplyPort, SnapshotMutationReceipt,
};
use crate::domain::sync::{ResourceDigest, SharedResourceKind, SharedResourceManifest};

fn enroll(host: &Replica, peer: &Replica) -> CommitCheckpoint {
    let session = host
        .db
        .create_host_snapshot(host.binding, 100, 60_000)
        .unwrap();
    let page = host
        .db
        .host_snapshot_page(host.binding, &session.token, 0)
        .unwrap();
    peer.db
        .apply_snapshot_page(
            peer.peer,
            &ReplicaSnapshotPage {
                snapshot_token: session.token,
                checkpoint: session.checkpoint,
                page_index: 0,
                next_page_index: page.next_page_index,
                records: page.records,
            },
        )
        .unwrap();
    session.checkpoint
}

fn replay_fixture(overwrite: bool) -> (Replica, CommitCheckpoint, SnapshotMutationReceipt) {
    let mut peer = replica();
    let binding = peer.binding;
    let host = configured(binding, true);
    peer.peer = DeviceId::from_uuid(host.db.current_device_id().as_uuid());
    let author = DeviceId::from_uuid(peer.db.current_device_id().as_uuid());
    host.db
        .authorize_sync_peer(binding, author, "peer".into(), "peer-key".into())
        .unwrap();
    let generation = host.db.authorized_sync_peer_credentials().unwrap()[0].generation;
    enroll(&host, &peer);

    let first = PlaylistId::new();
    peer.db
        .set_local_sync_resources(ObjectKey::Playlist(first), vec![cover(4)])
        .unwrap();
    PlaylistRepository::create(&peer.db, first, peer.root, "A").unwrap();
    PlaylistRepository::create(&peer.db, PlaylistId::new(), peer.root, "C").unwrap();
    let submitted = peer
        .db
        .pending_local_mutations_with_change_time(2)
        .unwrap()
        .remove(0);
    let original = host
        .db
        .stage_confirmation(binding, &submitted.candidate)
        .unwrap();
    let mut head = original.checkpoint.unwrap();
    host.db.mark_published(head).unwrap();
    if overwrite {
        let mut second = submitted.candidate.clone();
        second.mutation_id = MutationId::new();
        second.origin_device_id = peer.peer;
        second.base_object_version = Some(ObjectVersion::from_commit_seq(head.sequence));
        second.payload["display_name"] = "B".into();
        second.resource_refs = vec![cover(7)];
        let staged = host
            .db
            .stage_confirmation_at(binding, &second, Some(1))
            .unwrap();
        head = staged.checkpoint.unwrap();
        host.db.mark_published(head).unwrap();
    }
    host.db
        .report_applied_checkpoint(host.root, author, generation, head)
        .unwrap();
    host.db.set_host_log_truncation(true).unwrap();
    assert_eq!(host.db.truncate_host_log(binding).unwrap(), Some(head));
    peer.db
        .prepare_replica_rebootstrap(peer.peer, peer.root, binding)
        .unwrap();
    assert_eq!(enroll(&host, &peer), head);
    let confirmation = host
        .db
        .published_confirmation(binding, &submitted.candidate)
        .unwrap()
        .unwrap();
    assert_eq!(confirmation, original);
    assert!(host
        .db
        .published_commits_after(binding, head.sequence, head.digest, 100)
        .unwrap()
        .is_empty());
    (
        peer,
        head,
        SnapshotMutationReceipt {
            submitted,
            confirmation,
        },
    )
}

fn cover(byte: u8) -> SharedResourceManifest {
    SharedResourceManifest::new(
        SharedResourceKind::PlaylistCover,
        ResourceDigest::from_bytes([byte; 32]),
        20,
        "image/jpeg".into(),
        "covers/new.jpg",
    )
    .unwrap()
}

#[test]
fn snapshot_receipts_release_only_the_replayed_head_and_reveal_the_latest_version() {
    for overwrite in [false, true] {
        let (peer, head, receipt) = replay_fixture(overwrite);
        let db = &peer.db;
        let before = db.pending_local_mutations_with_change_time(2).unwrap();
        assert_eq!(before.len(), 2);
        assert_eq!(before[0], receipt.submitted);
        assert_eq!(before[0].candidate.resource_refs, vec![cover(4)]);
        let ObjectKey::Playlist(id) = before[0].candidate.object else {
            panic!()
        };
        let commits = peer.directory_commits();
        assert_eq!(
            db.confirm_snapshot_receipts(peer.peer, head, vec![receipt.clone()])
                .unwrap(),
            1
        );
        assert_eq!(
            db.confirm_snapshot_receipts(peer.peer, head, vec![receipt])
                .unwrap(),
            0
        );
        assert_eq!(peer.directory_commits(), commits + 1);
        assert_eq!(db.replica_checkpoint(peer.peer).unwrap(), head);
        assert_eq!(
            db.pending_local_mutations_with_change_time(2).unwrap(),
            before[1..]
        );
        let (name, resources, outstanding, allocated) = db.with_reader(|c| {
            let (name, outstanding, allocated): (String, u64, String) = c.query_row(
                "SELECT display_name,(SELECT COUNT(*) FROM sync_outbox WHERE pushed_at IS NULL),
                (SELECT last_mutation_id FROM sync_local_origin_cursors WHERE local_root_uuid=?2)
                FROM playlists WHERE uuid=?1",
                rusqlite::params![id.to_string(),peer.root.to_string()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))
            ).map_err(storage)?;
            let resources = crate::infrastructure::sqlite::sync::manifests::load(c,"playlist",&id.to_string())?;
            Ok((name, resources, outstanding, allocated))
        }).unwrap();
        assert_eq!(name, if overwrite { "B" } else { "A" });
        assert_eq!(resources, vec![cover(if overwrite { 7 } else { 4 })]);
        assert_eq!(outstanding, 1);
        assert_eq!(
            allocated,
            before[1].candidate.mutation_id.as_uuid().to_string()
        );
        let replay = peer.plane.durability().unwrap().recover(peer.root).unwrap();
        let last = replay.commits.last().unwrap();
        assert!(last.batch.state.iter().any(|state| {
            let disposition = &state.payload.try_value().expect("payload")["disposition"];
            disposition["status"] == "confirmed"
                && disposition["mutation_id"] == serde_json::json!(before[0].candidate.mutation_id)
        }));
    }
}

#[test]
fn snapshot_receipts_require_matching_identity_frozen_body_and_coverage() {
    let (peer, head, receipt) = replay_fixture(false);
    let db = &peer.db;
    let before = db.pending_local_mutations_with_change_time(2).unwrap();
    let commits = peer.directory_commits();
    let mut wrong_id = receipt.clone();
    wrong_id.confirmation.mutation_id = MutationId::new();
    let mut missing = receipt.clone();
    missing.confirmation.checkpoint = None;
    let mut rejected = receipt.clone();
    rejected.confirmation.outcome_json = r#"{"accepted":false}"#.into();
    let mut fork = receipt.clone();
    fork.confirmation.checkpoint.as_mut().unwrap().digest = [99; 32];
    let mut foreign = receipt.clone();
    foreign
        .confirmation
        .checkpoint
        .as_mut()
        .unwrap()
        .binding
        .authority_id = AuthorityId::new();
    let mut uncovered = receipt.clone();
    uncovered.submitted = before[1].clone();
    uncovered.confirmation.mutation_id = before[1].candidate.mutation_id;
    assert_eq!(
        db.confirm_snapshot_receipts(
            peer.peer,
            head,
            vec![wrong_id, missing, rejected, fork, foreign, uncovered]
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.confirm_snapshot_receipts(DeviceId::new(), head, vec![receipt.clone()])
            .unwrap(),
        0
    );
    let mut changed = receipt.clone();
    changed.submitted.candidate.payload["display_name"] = "forged".into();
    assert!(db
        .confirm_snapshot_receipts(peer.peer, head, vec![changed])
        .is_err());
    assert!(db
        .confirm_snapshot_receipts_for_root(
            LibraryRootId::new(),
            peer.peer,
            head,
            vec![receipt.clone()]
        )
        .is_err());
    db.prepare_replica_rebootstrap(peer.peer, peer.root, peer.binding)
        .unwrap();
    assert_eq!(
        db.confirm_snapshot_receipts(peer.peer, head, vec![receipt])
            .unwrap(),
        0
    );
    assert_eq!(
        db.pending_local_mutations_with_change_time(2).unwrap(),
        before
    );
    assert_eq!(peer.directory_commits(), commits);
}

#[test]
fn snapshot_receipts_retry_a_saved_directory_operation_without_retiring_the_successor() {
    let (peer, head, receipt) = replay_fixture(true);
    let db = &peer.db;
    let before = db.pending_local_mutations_with_change_time(2).unwrap();
    let commits = peer.directory_commits();
    db.configure_library_control(Arc::new(peer.plane.as_ref().clone().with_commit_hook(
        |phase, _| {
            if phase == "committed" {
                return Err(Error::unavailable(
                    "snapshot receipts",
                    "injected publication fault",
                ));
            }
            Ok(())
        },
    )));
    let failure = db
        .confirm_snapshot_receipts(peer.peer, head, vec![receipt.clone()])
        .unwrap_err();
    assert_eq!(failure.code(), "library_saved_pending_recovery");
    assert_eq!(
        db.pending_local_mutations_with_change_time(2).unwrap(),
        before
    );
    db.configure_library_control(peer.plane.clone());
    assert_eq!(
        db.confirm_snapshot_receipts(peer.peer, head, vec![receipt])
            .unwrap(),
        1
    );
    assert_eq!(
        db.pending_local_mutations_with_change_time(2).unwrap(),
        before[1..]
    );
    assert_eq!(peer.directory_commits(), commits + 1);
}

#[test]
fn snapshot_receipts_keep_a_newer_local_overlay_on_the_same_object() {
    let (peer, head, receipt) = replay_fixture(true);
    let db = &peer.db;
    let ObjectKey::Playlist(id) = receipt.submitted.candidate.object else {
        panic!("fixture must queue a playlist");
    };
    db.set_local_sync_resources(ObjectKey::Playlist(id), vec![cover(9)])
        .unwrap();
    PlaylistRepository::rename(db, id, "new local edit").unwrap();
    let before = db.pending_local_mutations_with_change_time(3).unwrap();
    assert_eq!(before.len(), 3);
    assert_eq!(
        db.confirm_snapshot_receipts(peer.peer, head, vec![receipt])
            .unwrap(),
        1
    );
    assert_eq!(
        db.pending_local_mutations_with_change_time(3).unwrap(),
        before[1..]
    );
    let resources = db
        .with_reader(|c| {
            crate::infrastructure::sqlite::sync::manifests::load(c, "playlist", &id.to_string())
        })
        .unwrap();
    assert_eq!(resources, vec![cover(9)]);
}
