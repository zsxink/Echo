//! Pinned TLS tests for a replica consuming the optional batch ACK page.

use super::*;
use crate::client::{apply::hex_digest, PushAnchor};
use crate::protocol::{commit_digest, BatchAckDto, CommitDto, CommittedEntryDto, MutationDto};
use crate::replica::{synchronize_once, ReplicaSyncError};
use echo_core::application::ports::{
    AppliedRemoteCursor, LocalSyncQueuePort, QueuedMutation, RemoteApplyPort, RemoteCommit,
    SnapshotMutationReceipt,
};
use echo_core::domain::sync::{
    CommitCheckpoint, CommitSeq, DeviceId, MutationCandidate, MutationId, SyncBinding,
};
use echo_core::error::Error;
use std::sync::Mutex;

struct ReplicaState {
    checkpoint: CommitCheckpoint,
    pending: Option<QueuedMutation>,
    applied: Vec<CommitSeq>,
    rejected: Vec<MutationId>,
}

struct Replica(Mutex<ReplicaState>);

impl Replica {
    fn new(mutation: &MutationDto) -> Self {
        Self(Mutex::new(ReplicaState {
            checkpoint: genesis(mutation.binding),
            pending: Some(QueuedMutation {
                candidate: MutationCandidate {
                    mutation_id: mutation.mutation_id,
                    origin_device_id: mutation.origin_device_id,
                    origin_seq: mutation.origin_seq,
                    previous_mutation_id: mutation.previous_mutation_id,
                    object: mutation.object,
                    base_object_version: mutation.base_object_version,
                    payload: mutation.payload.clone(),
                    resource_refs: Vec::new(),
                },
                changed_at_ms: mutation.changed_at_ms,
            }),
            applied: Vec::new(),
            rejected: Vec::new(),
        }))
    }
}

impl LocalSyncQueuePort for Replica {
    fn advance_rejected_local_mutations(&self) -> Result<usize, Error> {
        Ok(0)
    }

    fn pending_local_mutations(&self, _limit: usize) -> Result<Vec<MutationCandidate>, Error> {
        unreachable!("replica must select pending events with their frozen edit times")
    }

    fn pending_local_mutations_with_change_time(
        &self,
        _limit: usize,
    ) -> Result<Vec<QueuedMutation>, Error> {
        Ok(self.0.lock().unwrap().pending.iter().cloned().collect())
    }

    fn reject_local_mutation(&self, mutation: MutationId, _outcome: String) -> Result<(), Error> {
        self.0.lock().unwrap().rejected.push(mutation);
        Ok(())
    }

    fn replica_checkpoint(&self, _host: DeviceId) -> Result<CommitCheckpoint, Error> {
        Ok(self.0.lock().unwrap().checkpoint)
    }
}

impl RemoteApplyPort for Replica {
    fn confirm_snapshot_receipts(
        &self,
        _host: DeviceId,
        anchor: CommitCheckpoint,
        receipts: Vec<SnapshotMutationReceipt>,
    ) -> Result<usize, Error> {
        let mut state = self.0.lock().unwrap();
        assert_eq!(anchor, state.checkpoint);
        assert_eq!(receipts.len(), 1);
        let receipt = &receipts[0];
        assert_eq!(Some(&receipt.submitted), state.pending.as_ref());
        assert_eq!(
            receipt.confirmation.mutation_id,
            receipt.submitted.candidate.mutation_id
        );
        assert!(receipt.confirmation.checkpoint.unwrap().sequence <= anchor.sequence);
        state.pending = None;
        drop(state);
        Ok(1)
    }

    fn apply_remote_batch(
        &self,
        binding: SyncBinding,
        _host: DeviceId,
        anchor: CommitCheckpoint,
        commits: &[RemoteCommit],
    ) -> Result<AppliedRemoteCursor, Error> {
        let mut state = self.0.lock().unwrap();
        assert_eq!(state.checkpoint, anchor);
        assert_eq!(binding, anchor.binding);
        for entry in commits {
            state.applied.push(entry.sequence);
            if state
                .pending
                .as_ref()
                .is_some_and(|mutation| mutation.candidate.mutation_id == entry.mutation_id)
            {
                state.pending = None;
            }
            state.checkpoint.sequence = entry.sequence;
            state.checkpoint.digest = entry.digest;
        }
        Ok(AppliedRemoteCursor {
            sequence: state.checkpoint.sequence,
            digest: state.checkpoint.digest,
            applied: commits.len(),
        })
    }
}

fn genesis(binding: SyncBinding) -> CommitCheckpoint {
    CommitCheckpoint {
        binding,
        sequence: CommitSeq::from_u64(0),
        digest: [0; 32],
    }
}

fn successor(anchor: CommitCheckpoint, mutation: MutationDto) -> CommittedEntryDto {
    let commit = CommitDto {
        binding: mutation.binding,
        protocol_version: mutation.protocol_version,
        commit_seq: CommitSeq::from_u64(anchor.sequence.as_u64() + 1),
        previous_digest: anchor.digest,
        mutation,
        aliases: Vec::new(),
        resource_refs: Vec::new(),
    };
    let digest = commit_digest(&commit).unwrap();
    CommittedEntryDto { commit, digest }
}

fn page(anchor: CommitCheckpoint, entries: Vec<CommittedEntryDto>) -> CommitPageDto {
    CommitPageDto {
        binding: anchor.binding,
        anchor_sequence: anchor.sequence,
        anchor_digest: anchor.digest,
        entries,
    }
}

fn post(mutation: &MutationDto, anchor: Option<CommitCheckpoint>, reply: Vec<u8>) -> Exchange {
    let mut method_path = "POST /v1/mutations/batch".to_owned();
    if let Some(anchor) = anchor {
        method_path.push_str(&query(anchor));
    }
    Exchange {
        method_path,
        binding: None,
        body: serde_json::to_vec(&[mutation]).unwrap(),
        response: Some(reply),
    }
}

fn query(anchor: CommitCheckpoint) -> String {
    format!(
        "?after={}&previous_digest={}&limit=1",
        anchor.sequence.as_u64(),
        hex_digest(&anchor.digest)
    )
}

fn pull(anchor: CommitCheckpoint, page: &CommitPageDto) -> Exchange {
    let mut response = json_response(page);
    let header = format!("{}: 0\r\n", crate::protocol::MORE_COMMITS_HEADER);
    let status_end = b"HTTP/1.1 200 OK\r\n".len();
    response.splice(status_end..status_end, header.bytes());
    Exchange {
        method_path: format!("GET /v1/commits{}", query(anchor)),
        binding: None,
        body: Vec::new(),
        response: Some(response),
    }
}

fn client() -> LanClient {
    LanClient::new(&decode_hex(CERTIFICATE), "paired-test-token".into()).unwrap()
}

#[tokio::test]
async fn piggyback_applies_before_any_get_and_continues_from_the_applied_digest() {
    // A host omitting more must also leave the replica willing to continue.
    for marker in [Some(true), None] {
        let first = mutation();
        let anchor = genesis(first.binding);
        let first_entry = successor(anchor, first.clone());
        let applied = CommitCheckpoint {
            sequence: first_entry.commit.commit_seq,
            digest: first_entry.digest,
            ..anchor
        };
        let mut second = mutation();
        second.binding = first.binding;
        let final_entry = successor(applied, second);
        let final_digest = final_entry.digest;
        let mut reply = serde_json::json!({
            "acks": [accepted_ack(&first)],
            "page": page(anchor, vec![first_entry]),
        });
        if let Some(more) = marker {
            reply["more"] = more.into();
        }
        let (endpoint, worker) = scripted_host(vec![
            post(&first, Some(anchor), json_response(&reply)),
            pull(applied, &page(applied, vec![final_entry])),
        ]);
        let replica = Replica::new(&first);
        let host = DeviceId::new();
        let client = client();
        let report = synchronize_once(
            &client,
            &endpoint,
            first.binding,
            host,
            &replica,
            &replica,
            1,
        )
        .await
        .unwrap();
        assert_eq!(report.mutations_confirmed, 1);
        assert_eq!(report.commits_applied, 1);
        assert_eq!(
            (report.checkpoint, report.digest),
            (applied.sequence, applied.digest)
        );
        assert!(report.pull_may_continue);
        let report = synchronize_once(
            &client,
            &endpoint,
            first.binding,
            host,
            &replica,
            &replica,
            1,
        )
        .await
        .unwrap();
        assert_eq!(report.mutations_confirmed, 0);
        assert_eq!(report.commits_applied, 1);
        assert_eq!(report.digest, final_digest);
        assert!(!report.pull_may_continue);
        assert_eq!(
            replica.0.lock().unwrap().applied,
            [CommitSeq::from_u64(1), CommitSeq::from_u64(2)]
        );
        worker.join().unwrap();
    }
}

#[tokio::test]
async fn legacy_array_and_legal_empty_page_use_an_independent_pull() {
    let mutation = mutation();
    let anchor = genesis(mutation.binding);
    let entry = successor(anchor, mutation.clone());
    let digest = entry.digest;
    let confirmation_page = page(anchor, vec![entry]);
    for reply in [
        json_response(&[accepted_ack(&mutation)]),
        json_response(&BatchAckDto {
            acks: vec![accepted_ack(&mutation)],
            page: Some(page(anchor, Vec::new())),
            more: false,
        }),
    ] {
        let (endpoint, worker) = scripted_host(vec![
            post(&mutation, Some(anchor), reply),
            pull(anchor, &confirmation_page),
        ]);
        let replica = Replica::new(&mutation);
        let report = synchronize_once(
            &client(),
            &endpoint,
            mutation.binding,
            DeviceId::new(),
            &replica,
            &replica,
            1,
        )
        .await
        .unwrap();
        assert_eq!(report.mutations_confirmed, 1);
        assert_eq!(report.commits_applied, 1);
        assert_eq!(report.digest, digest);
        assert!(!report.pull_may_continue);
        worker.join().unwrap();
    }
}

#[tokio::test]
async fn replay_below_snapshot_cursor_reaches_the_queue_even_with_an_empty_pull() {
    let mutation = mutation();
    let anchor = CommitCheckpoint {
        binding: mutation.binding,
        sequence: CommitSeq::from_u64(2),
        digest: [2; 32],
    };
    let replica = Replica::new(&mutation);
    replica.0.lock().unwrap().checkpoint = anchor;
    let (endpoint, worker) = scripted_host(vec![
        post(
            &mutation,
            Some(anchor),
            json_response(&[accepted_ack(&mutation)]),
        ),
        pull(anchor, &page(anchor, vec![])),
    ]);
    let report = synchronize_once(
        &client(),
        &endpoint,
        mutation.binding,
        DeviceId::new(),
        &replica,
        &replica,
        1,
    )
    .await
    .unwrap();
    assert_eq!(report.commits_applied, 0);
    assert_eq!(report.checkpoint, anchor.sequence);
    assert!(replica.0.lock().unwrap().pending.is_none());
    worker.join().unwrap();
}

#[tokio::test]
async fn invalid_piggyback_is_rejected_before_ack_changes_the_queue() {
    let mutation = mutation();
    let anchor = genesis(mutation.binding);
    let first = successor(anchor, mutation.clone());
    let valid_page = page(anchor, vec![first.clone()]);
    let mut foreign = super::mutation();
    let foreign_anchor = genesis(foreign.binding);
    let foreign_page = page(
        foreign_anchor,
        vec![successor(foreign_anchor, foreign.clone())],
    );
    foreign.binding = mutation.binding;
    let following = CommitCheckpoint {
        sequence: first.commit.commit_seq,
        digest: first.digest,
        ..anchor
    };
    let oversized = page(anchor, vec![first, successor(following, foreign)]);
    let mut bad_digest = valid_page.clone();
    bad_digest.entries[0].digest[0] ^= 1;
    let mut bad_anchor = valid_page;
    bad_anchor.anchor_digest[0] ^= 1;
    for invalid_page in [foreign_page, oversized, bad_digest, bad_anchor] {
        let mut rejected = accepted_ack(&mutation);
        rejected.confirmation.checkpoint = None;
        rejected.confirmation.outcome_json =
            r#"{"accepted":false,"reason":"InvalidPayload"}"#.into();
        let reply = json_response(&BatchAckDto {
            acks: vec![rejected],
            page: Some(invalid_page),
            more: false,
        });
        let (endpoint, worker) = scripted_host(vec![post(&mutation, Some(anchor), reply)]);
        let replica = Replica::new(&mutation);
        let result = synchronize_once(
            &client(),
            &endpoint,
            mutation.binding,
            DeviceId::new(),
            &replica,
            &replica,
            1,
        )
        .await;
        assert!(
            matches!(
                result,
                Err(ReplicaSyncError::Client(ClientError::InvalidCommitChain))
            ),
            "{result:?}"
        );
        let state = replica.0.lock().unwrap();
        assert_eq!(state.checkpoint, anchor);
        assert!(state.pending.is_some());
        assert!(state.rejected.is_empty());
        assert!(state.applied.is_empty());
        drop(state);
        worker.join().unwrap();
    }
}

#[tokio::test]
async fn unsolicited_nonempty_page_is_rejected_even_with_an_unusable_anchor() {
    let mutation = mutation();
    let initial = genesis(mutation.binding);
    let reply = json_response(&BatchAckDto {
        acks: vec![accepted_ack(&mutation)],
        page: Some(page(initial, vec![successor(initial, mutation.clone())])),
        more: false,
    });
    for anchor in [None, Some(PushAnchor::new(&initial, 0))] {
        let (endpoint, worker) = scripted_host(vec![post(&mutation, None, reply.clone())]);
        assert!(matches!(
            client()
                .submit_mutation_batch_at(&endpoint, std::slice::from_ref(&mutation), anchor)
                .await,
            Err(ClientError::InvalidCommitChain)
        ));
        worker.join().unwrap();
    }
}
