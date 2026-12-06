//! Batch staging and resource completion contracts.

use super::*;

#[tokio::test]
async fn invalid_wire_outcome_does_not_hold_back_a_durable_publication() {
    let mut fixture = Fixture::new();
    let batch = Arc::new(BatchLedger {
        invalid_outcome: true,
        ..BatchLedger::default()
    });
    let signal = host_change_signal();
    let mut notifications = signal.subscribe();
    fixture.state = fixture
        .state
        .with_batch_ledger(batch.clone())
        .with_change_signal(signal);
    let response = fixture
        .request(
            "POST",
            "/v1/mutations/batch",
            Some(TOKEN),
            serde_json::to_string(&vec![fixture.mutation.clone()]).unwrap(),
        )
        .await;
    assert_error(
        response,
        StatusCode::INTERNAL_SERVER_ERROR,
        "invalid_confirmation_outcome",
    )
    .await;
    assert_eq!(batch.publish_calls.load(Ordering::Relaxed), 1);
    assert!(notifications.has_changed().unwrap());
    notifications.borrow_and_update();
}

#[tokio::test]
async fn retrying_a_batch_receipt_via_either_endpoint_preserves_its_private_evidence() {
    let fixture = Fixture::new();
    assert_eq!(
        fixture.submit(&fixture.mutation).await.status(),
        StatusCode::OK
    );
    let stored = {
        let mut receipt = fixture.ledger.staged.lock().unwrap();
        let (_, staged) = receipt.as_mut().unwrap();
        staged.outcome_json = r#"{"accepted":true,"batch_operation":"private-recovery-id"}"#.into();
        let stored = staged.clone();
        drop(receipt);
        stored
    };
    for batch in [false, true] {
        let (uri, body) = if batch {
            (
                "/v1/mutations/batch",
                serde_json::to_string(&vec![fixture.mutation.clone()]).unwrap(),
            )
        } else {
            (
                "/v1/mutations",
                serde_json::to_string(&fixture.mutation).unwrap(),
            )
        };
        let response = fixture.request("POST", uri, Some(TOKEN), body).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let ack: MutationAck = if batch {
            serde_json::from_slice::<Vec<MutationAck>>(&bytes)
                .unwrap()
                .remove(0)
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        assert_eq!(ack.confirmation.mutation_id, stored.mutation_id);
        assert_eq!(ack.confirmation.checkpoint, stored.checkpoint);
        assert_eq!(ack.confirmation.outcome_json, r#"{"accepted":true}"#);
        assert_eq!(
            &fixture.ledger.staged.lock().unwrap().as_ref().unwrap().1,
            &stored
        );
    }
}

/// Records how a batch reached the ledger: how many staging calls, how many
/// entries, and how many publication transactions.
#[derive(Default)]
struct BatchLedger {
    stage_calls: AtomicUsize,
    staged_entries: AtomicUsize,
    publish_calls: AtomicUsize,
    published_checkpoints: AtomicUsize,
    invalid_outcome: bool,
}

impl echo_core::application::ports::HostBatchConfirmationPort for BatchLedger {
    fn stage_fresh_peer_batch(
        &self,
        binding: SyncBinding,
        entries: &[echo_core::application::ports::BatchConfirmationEntry],
    ) -> Result<Option<Vec<StagedConfirmation>>, Error> {
        self.stage_calls.fetch_add(1, Ordering::Relaxed);
        self.staged_entries
            .fetch_add(entries.len(), Ordering::Relaxed);
        Ok(Some(
            entries
                .iter()
                .enumerate()
                .map(|(index, entry)| StagedConfirmation {
                    mutation_id: entry.candidate.mutation_id,
                    outcome_json: if self.invalid_outcome {
                        "not-json".into()
                    } else {
                        format!(
                            "{{\"accepted\":true,\"batch_operation\":\"private-{:?}\"}}",
                            entry.candidate.mutation_id
                        )
                    },
                    checkpoint: Some(CommitCheckpoint {
                        binding,
                        sequence: CommitSeq::from_u64(4 + u64::try_from(index).unwrap()),
                        digest: [4; 32],
                    }),
                })
                .collect(),
        ))
    }

    fn stage_confirmation_batch(
        &self,
        _binding: SyncBinding,
        _entries: &[echo_core::application::ports::BatchConfirmationEntry],
    ) -> Result<Vec<StagedConfirmation>, Error> {
        Err(Error::conflict("unused"))
    }

    fn mark_published_batch(&self, checkpoints: &[CommitCheckpoint]) -> Result<(), Error> {
        self.publish_calls.fetch_add(1, Ordering::Relaxed);
        self.published_checkpoints
            .fetch_add(checkpoints.len(), Ordering::Relaxed);
        Ok(())
    }
}

/// A resource store that only answers completeness checks.
struct CompleteResources {
    verified: AtomicUsize,
    complete: bool,
}

impl ResourceTransferPort for CompleteResources {
    fn prepare(
        &self,
        _owner: DeviceId,
        _request: &PrepareResource,
    ) -> Result<crate::resource_transfer::TransferProgress, TransferError> {
        Err(TransferError::Unknown)
    }

    fn write_chunk(
        &self,
        _binding: SyncBinding,
        _owner: DeviceId,
        _upload: &str,
        _index: u32,
        _hash: &str,
        _bytes: &[u8],
    ) -> Result<crate::resource_transfer::TransferProgress, TransferError> {
        Err(TransferError::Unknown)
    }

    fn complete(
        &self,
        _binding: SyncBinding,
        _owner: DeviceId,
        _upload: &str,
    ) -> Result<crate::resource_transfer::TransferProgress, TransferError> {
        Err(TransferError::Unknown)
    }

    fn download(
        &self,
        _binding: SyncBinding,
        _hash: &str,
        _offset: u64,
        _length: usize,
    ) -> Result<crate::resource_transfer::DownloadChunk, TransferError> {
        Err(TransferError::Unknown)
    }

    fn verify_complete(
        &self,
        _binding: SyncBinding,
        _resource: &crate::protocol::ResourceRefDto,
    ) -> Result<(), TransferError> {
        self.verified.fetch_add(1, Ordering::Relaxed);
        if self.complete {
            Ok(())
        } else {
            Err(TransferError::Unknown)
        }
    }
}

fn media_mutation(
    base: &MutationDto,
    seq: u64,
    previous: Option<MutationId>,
    name: &str,
) -> MutationDto {
    let mut mutation = base.clone();
    mutation.mutation_id = MutationId::new();
    mutation.origin_seq = seq;
    mutation.previous_mutation_id = previous;
    mutation.resource_refs = vec![crate::protocol::ResourceRefDto {
        kind: echo_core::domain::sync::SharedResourceKind::Audio,
        content_hash: blake3::hash(name.as_bytes()).to_hex().to_string(),
        length: u64::try_from(name.len()).unwrap(),
        media_type: "audio/flac".to_owned(),
        relative_path: format!("media/{name}.flac"),
    }];
    mutation
}

#[tokio::test]
async fn a_batch_carrying_media_references_is_staged_once_after_one_verification_pass() {
    let mut fixture = Fixture::new();
    let batch = Arc::new(BatchLedger::default());
    let resources = Arc::new(CompleteResources {
        verified: AtomicUsize::new(0),
        complete: true,
    });
    fixture.state = fixture
        .state
        .with_batch_ledger(batch.clone())
        .with_resources(resources.clone());
    let first = media_mutation(&fixture.mutation, 1, None, "a");
    let second = media_mutation(&fixture.mutation, 2, Some(first.mutation_id), "b");
    let third = media_mutation(&fixture.mutation, 3, Some(second.mutation_id), "c");
    let expected = vec![first.mutation_id, second.mutation_id, third.mutation_id];
    let body = serde_json::to_string(&[first, second, third]).unwrap();
    let response = fixture
        .request("POST", "/v1/mutations/batch", Some(TOKEN), body)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let acks: Vec<MutationAck> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        acks.iter()
            .map(|ack| ack.confirmation.mutation_id)
            .collect::<Vec<_>>(),
        expected,
        "acknowledgements keep the request order"
    );
    // One staging transaction and one publication for the whole batch, even
    // though every entry names a media file: no per-mutation fallback.
    assert_eq!(batch.stage_calls.load(Ordering::Relaxed), 1);
    assert_eq!(batch.staged_entries.load(Ordering::Relaxed), 3);
    assert_eq!(batch.publish_calls.load(Ordering::Relaxed), 1);
    assert_eq!(batch.published_checkpoints.load(Ordering::Relaxed), 3);
    assert_eq!(resources.verified.load(Ordering::Relaxed), 3);
    assert!(
        fixture.ledger.changed_at.lock().unwrap().is_empty(),
        "the one-by-one path must not run"
    );
}

#[tokio::test]
async fn an_incomplete_resource_rejects_the_whole_batch_before_anything_is_staged() {
    let mut fixture = Fixture::new();
    let batch = Arc::new(BatchLedger::default());
    let resources = Arc::new(CompleteResources {
        verified: AtomicUsize::new(0),
        complete: false,
    });
    fixture.state = fixture
        .state
        .with_batch_ledger(batch.clone())
        .with_resources(resources);
    let first = media_mutation(&fixture.mutation, 1, None, "a");
    let second = media_mutation(&fixture.mutation, 2, Some(first.mutation_id), "b");
    assert_error(
        fixture
            .request(
                "POST",
                "/v1/mutations/batch",
                Some(TOKEN),
                serde_json::to_string(&[first, second]).unwrap(),
            )
            .await,
        StatusCode::CONFLICT,
        "resource_not_complete",
    )
    .await;
    assert_eq!(batch.stage_calls.load(Ordering::Relaxed), 0);
    assert_eq!(batch.publish_calls.load(Ordering::Relaxed), 0);
    assert!(fixture.ledger.changed_at.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_full_count_batch_is_staged_in_one_call() {
    let mut fixture = Fixture::new();
    let batch = Arc::new(BatchLedger::default());
    fixture.state = fixture.state.with_batch_ledger(batch.clone());
    let mut mutations = Vec::new();
    let mut previous = None;
    for seq in 1..=64_u64 {
        let mut mutation = fixture.mutation.clone();
        mutation.mutation_id = MutationId::new();
        mutation.origin_seq = seq;
        mutation.previous_mutation_id = previous;
        previous = Some(mutation.mutation_id);
        mutations.push(mutation);
    }
    assert_eq!(mutations.len(), MAX_MUTATION_BATCH);
    let response = fixture
        .request(
            "POST",
            "/v1/mutations/batch",
            Some(TOKEN),
            serde_json::to_string(&mutations).unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let acks: Vec<MutationAck> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(acks.len(), MAX_MUTATION_BATCH);
    assert!(acks.iter().all(|ack| {
        let outcome: serde_json::Value =
            serde_json::from_str(&ack.confirmation.outcome_json).unwrap();
        outcome["accepted"] == true && outcome.get("batch_operation").is_none()
    }));
    assert_eq!(batch.stage_calls.load(Ordering::Relaxed), 1);
    assert_eq!(batch.staged_entries.load(Ordering::Relaxed), 64);
    assert_eq!(batch.publish_calls.load(Ordering::Relaxed), 1);
}
