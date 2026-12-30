//! Host progress reports are earned by a validated published checkpoint.

use super::*;
use crate::application::ports::{
    AppliedCheckpointOutcome as Outcome, HostAppliedCheckpointPort, HostCommitLedgerPort,
};
use crate::domain::sync::{
    AuthorityId, CommitCheckpoint, CommitSeq, DeviceId, Epoch, LibraryId, MutationCandidate,
    MutationId, ObjectKey, SyncBinding,
};

struct Host {
    directory: tempfile::TempDir,
    database: SqliteDatabase,
    root: LibraryRootId,
    peer: DeviceId,
    first: CommitCheckpoint,
    second: CommitCheckpoint,
    pending: CommitCheckpoint,
}

impl Host {
    fn new() -> Self {
        let (directory, database, root) = database();
        let binding = SyncBinding {
            authority_id: AuthorityId::new(),
            library_id: LibraryId::new(),
            epoch: Epoch::INITIAL,
        };
        database.bind_sync_library(binding, true, root).unwrap();
        let peer = DeviceId::new();
        database
            .authorize_sync_peer(binding, peer, "peer".into(), "vault".into())
            .unwrap();
        let mut last = None;
        let mut staged = (1..=3).map(|sequence| {
            let id = SongId::new();
            let candidate = MutationCandidate {
                mutation_id: MutationId::new(),
                origin_device_id: DeviceId::from_uuid(database.current_device_id().as_uuid()),
                origin_seq: sequence,
                previous_mutation_id: last,
                base_object_version: None,
                object: ObjectKey::Song(id),
                payload: serde_json::json!({
                    "song_uuid": id, "relative_path": format!("{id}.flac"), "title": "track", "added_at": 1
                }),
                resource_refs: vec![],
            };
            let checkpoint = database.stage_confirmation(binding, &candidate).unwrap().checkpoint.unwrap();
            if sequence < 3 {
                database.mark_published(checkpoint).unwrap();
            }
            last = Some(candidate.mutation_id);
            checkpoint
        });
        let first = staged.next().unwrap();
        let second = staged.next().unwrap();
        let pending = staged.next().unwrap();
        Self {
            directory,
            database,
            root,
            peer,
            first,
            second,
            pending,
        }
    }

    fn generation(&self) -> [u8; 16] {
        self.database.authorized_sync_peer_credentials().unwrap()[0].generation
    }

    fn report(&self, generation: [u8; 16], checkpoint: CommitCheckpoint) -> Outcome {
        self.database
            .report_applied_checkpoint(self.root, self.peer, generation, checkpoint)
            .unwrap()
    }

    fn stored(&self) -> (i64, [u8; 16]) {
        self.database.writer.run(|connection| {
            connection.query_row(
                "SELECT applied_commit_seq, authorization_generation FROM sync_host_applied_checkpoints",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).map_err(super::super::support::storage)
        }).unwrap()
    }
}

#[test]
fn sync_host_applied_checkpoint_validates_binding_prefix_and_digest_then_advances_once() {
    let host = Host::new();
    let generation = host.generation();
    let wrong_binding = CommitCheckpoint {
        binding: SyncBinding {
            library_id: LibraryId::new(),
            ..host.first.binding
        },
        ..host.first
    };
    assert_eq!(
        host.report(generation, wrong_binding),
        Outcome::Unauthorized
    );
    for rejected in [
        host.pending,
        CommitCheckpoint {
            digest: [42; 32],
            ..host.first
        },
        CommitCheckpoint {
            sequence: CommitSeq::from_u64(3),
            ..host.first
        },
    ] {
        assert_eq!(
            host.report(generation, rejected),
            Outcome::InvalidCheckpoint
        );
    }
    assert_eq!(host.report(generation, host.first), Outcome::Accepted);
    assert_eq!(host.report(generation, host.second), Outcome::Accepted);
    let changes = || {
        host.database
            .writer
            .run(|connection| Ok(connection.total_changes()))
            .unwrap()
    };
    let before = changes();
    assert_eq!(host.report(generation, host.second), Outcome::Accepted);
    assert_eq!(host.report(generation, host.first), Outcome::Accepted);
    assert_eq!(changes(), before);
    assert_eq!(host.stored(), (2, generation));
    let progress = host
        .database
        .host_applied_sync_progress(host.first.binding)
        .unwrap();
    assert_eq!(progress.len(), 1);
    assert_eq!(progress[0].checkpoint, host.second);
    host.database
        .writer
        .run(|connection| {
            connection
                .execute(
                    "UPDATE sync_host_applied_checkpoints SET applied_digest=zeroblob(32)",
                    [],
                )
                .map_err(super::super::support::storage)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        host.report(generation, host.second),
        Outcome::InvalidCheckpoint
    );
    let progress = host
        .database
        .host_applied_sync_progress(host.first.binding)
        .unwrap();
    assert_eq!(progress[0].checkpoint.sequence, CommitSeq::GENESIS);
}

#[test]
fn sync_host_applied_checkpoint_survives_restart_and_root_switch_but_not_new_authorization() {
    let mut host = Host::new();
    let old_generation = host.generation();
    assert_eq!(host.report(old_generation, host.second), Outcome::Accepted);
    host.database = SqliteDatabase::open(host.directory.path().join("echo.db")).unwrap();
    assert_eq!(host.stored(), (2, old_generation));
    let other_root = LibraryRootId::new();
    LibraryRepository::upsert(
        &host.database,
        &LibraryRoot::new(other_root, host.directory.path().join("other"), false, true),
    )
    .unwrap();
    host.database.select_sync_context(other_root).unwrap();
    assert_eq!(
        host.report(old_generation, host.second),
        Outcome::Unauthorized
    );
    host.database.select_sync_context(host.root).unwrap();
    assert_eq!(host.stored(), (2, old_generation));
    let binding = host.first.binding;
    host.database.revoke_sync_peer(host.peer).unwrap();
    assert_eq!(
        host.report(old_generation, host.second),
        Outcome::Unauthorized
    );
    host.database
        .reauthorize_sync_peer(binding, host.peer, "peer".into(), "vault".into())
        .unwrap();
    let new_generation = host.generation();
    assert_ne!(old_generation, new_generation);
    assert_eq!(
        host.report(old_generation, host.second),
        Outcome::Unauthorized
    );
    assert_eq!(host.report(new_generation, host.first), Outcome::Accepted);
    assert_eq!(host.stored(), (1, new_generation));
    host.database.detach_lan_sync_context(host.root).unwrap();
    assert_eq!(
        host.report(new_generation, host.first),
        Outcome::Unauthorized
    );
}
