//! Exercise ACK pages over the production HTTPS mutation routes.

use super::*;
use crate::client::tests::{decode_hex, CERTIFICATE, PRIVATE_KEY};
use crate::client::{ClientError, LanClient, PushAnchor};
use echo_core::application::ports::{BatchConfirmationEntry, HostBatchConfirmationPort};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

struct PublishingLedger {
    commit: PublishedCommit,
    receipt: StagedConfirmation,
    published: AtomicBool,
    batch_calls: AtomicUsize,
    receipt_replays: AtomicUsize,
    page_reads: AtomicUsize,
    revoke_on_read: AtomicBool,
    authorization: Arc<Authorization>,
}

impl PublishingLedger {
    fn new(fixture: &Fixture) -> Self {
        let commit = published_commit(&fixture.mutation);
        Self {
            receipt: StagedConfirmation {
                mutation_id: fixture.mutation.mutation_id,
                outcome_json: r#"{"accepted":true,"batch_operation":"private"}"#.into(),
                checkpoint: Some(CommitCheckpoint {
                    binding: fixture.mutation.binding,
                    sequence: commit.sequence,
                    digest: commit.digest,
                }),
            },
            commit,
            published: AtomicBool::new(false),
            batch_calls: AtomicUsize::new(0),
            receipt_replays: AtomicUsize::new(0),
            page_reads: AtomicUsize::new(0),
            revoke_on_read: AtomicBool::new(false),
            authorization: Arc::clone(&fixture.authorization),
        }
    }

    fn assert_candidate(&self, binding: SyncBinding, candidate: &MutationCandidate) {
        assert_eq!(self.receipt.checkpoint.unwrap().binding, binding);
        assert_eq!(self.receipt.mutation_id, candidate.mutation_id);
    }
}

impl HostCommitLedgerPort for PublishingLedger {
    fn stage_confirmation(
        &self,
        binding: SyncBinding,
        candidate: &MutationCandidate,
    ) -> Result<StagedConfirmation, Error> {
        self.assert_candidate(binding, candidate);
        Ok(self.receipt.clone())
    }

    fn published_confirmation(
        &self,
        binding: SyncBinding,
        candidate: &MutationCandidate,
    ) -> Result<Option<StagedConfirmation>, Error> {
        self.assert_candidate(binding, candidate);
        Ok(self.published.load(Ordering::Acquire).then(|| {
            self.receipt_replays.fetch_add(1, Ordering::Relaxed);
            self.receipt.clone()
        }))
    }

    fn mark_published(&self, checkpoint: CommitCheckpoint) -> Result<(), Error> {
        assert_eq!(self.receipt.checkpoint, Some(checkpoint));
        assert!(!self.published.swap(true, Ordering::AcqRel));
        Ok(())
    }

    fn pending_publications(&self, _limit: usize) -> Result<Vec<StagedConfirmation>, Error> {
        Ok(Vec::new())
    }

    fn published_commits_after(
        &self,
        binding: SyncBinding,
        after: CommitSeq,
        expected_digest: [u8; 32],
        _limit: usize,
    ) -> Result<Vec<PublishedCommit>, Error> {
        assert_eq!(self.receipt.checkpoint.unwrap().binding, binding);
        self.page_reads.fetch_add(1, Ordering::Relaxed);
        if after != CommitSeq::from_u64(3) || expected_digest != [3; 32] {
            return Err(Error::conflict("anchor checkpoint mismatch"));
        }
        assert!(self.published.load(Ordering::Acquire));
        if self.revoke_on_read.load(Ordering::Relaxed) {
            self.authorization.0.store(false, Ordering::Relaxed);
        }
        Ok(vec![self.commit.clone()])
    }
}

impl HostBatchConfirmationPort for PublishingLedger {
    fn stage_fresh_peer_batch(
        &self,
        binding: SyncBinding,
        entries: &[BatchConfirmationEntry],
    ) -> Result<Option<Vec<StagedConfirmation>>, Error> {
        assert_eq!(entries.len(), 1);
        self.assert_candidate(binding, &entries[0].candidate);
        self.batch_calls.fetch_add(1, Ordering::Relaxed);
        Ok((!self.published.load(Ordering::Acquire)).then(|| vec![self.receipt.clone()]))
    }

    fn stage_confirmation_batch(
        &self,
        _binding: SyncBinding,
        _entries: &[BatchConfirmationEntry],
    ) -> Result<Vec<StagedConfirmation>, Error> {
        unreachable!("the host must stage incoming peers through the peer batch port")
    }

    fn mark_published_batch(&self, checkpoints: &[CommitCheckpoint]) -> Result<(), Error> {
        assert_eq!(checkpoints.len(), 1);
        self.mark_published(checkpoints[0])
    }
}

struct BoundHost {
    endpoint: reqwest::Url,
    client: LanClient,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Drop for BoundHost {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_host(state: HostApiState) -> BoundHost {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint =
        reqwest::Url::parse(&format!("https://{}/", listener.local_addr().unwrap())).unwrap();
    let certificate = decode_hex(CERTIFICATE);
    let client = LanClient::new(&certificate, TOKEN.into()).unwrap();
    let tls = tls13_server_config(
        vec![CertificateDer::from(certificate)],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(decode_hex(PRIVATE_KEY))),
    )
    .unwrap();
    let task = tokio::spawn(serve_tls(listener, tls, host_router(state)));
    BoundHost {
        endpoint,
        client,
        task,
    }
}

fn anchor(mutation: &MutationDto, digest: [u8; 32]) -> PushAnchor {
    PushAnchor::new(
        &CommitCheckpoint {
            binding: mutation.binding,
            sequence: CommitSeq::from_u64(3),
            digest,
        },
        2,
    )
}

#[tokio::test]
async fn fresh_confirmation_and_receipt_replay_both_include_the_published_page() {
    let fixture = Fixture::new();
    let ledger = Arc::new(PublishingLedger::new(&fixture));
    let mut state = fixture.state;
    state.ledger = ledger.clone();
    let host = start_host(state.with_batch_ledger(ledger.clone())).await;
    let mutations = std::slice::from_ref(&fixture.mutation);
    for expected_replays in 0..=1 {
        let (acks, page) = host
            .client
            .submit_mutation_batch_at(
                &host.endpoint,
                mutations,
                Some(anchor(&fixture.mutation, [3; 32])),
            )
            .await
            .unwrap();
        assert_eq!(acks[0].confirmation.checkpoint, ledger.receipt.checkpoint);
        assert_eq!(acks[0].confirmation.outcome_json, r#"{"accepted":true}"#);
        let (page, more) = page.unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].digest, ledger.commit.digest);
        assert_eq!(page.entries[0].commit.mutation, fixture.mutation);
        assert!(!more);
        assert_eq!(
            ledger.receipt_replays.load(Ordering::Relaxed),
            expected_replays
        );
    }
    assert_eq!(ledger.batch_calls.load(Ordering::Relaxed), 2);
    assert_eq!(ledger.page_reads.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn failed_optional_page_read_preserves_the_durable_receipt_and_legacy_array() {
    let mut fixture = Fixture::new();
    let ledger = Arc::new(PublishingLedger::new(&fixture));
    // Without the batch port, the server confirms each mutation separately.
    fixture.state.ledger = ledger.clone();
    let host = start_host(fixture.state.clone()).await;
    let mutations = std::slice::from_ref(&fixture.mutation);
    let (acks, page) = host
        .client
        .submit_mutation_batch_at(
            &host.endpoint,
            mutations,
            Some(anchor(&fixture.mutation, [9; 32])),
        )
        .await
        .unwrap();
    assert!(page.is_none());
    assert_eq!(acks[0].confirmation.checkpoint, ledger.receipt.checkpoint);
    assert!(ledger.published.load(Ordering::Acquire));

    let legacy = fixture
        .request(
            "POST",
            "/v1/mutations/batch",
            Some(TOKEN),
            serde_json::to_string(mutations).unwrap(),
        )
        .await
        .into_body();
    let bytes = axum::body::to_bytes(legacy, 4096).await.unwrap();
    let legacy_acks: Vec<MutationAck> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(acks, legacy_acks);
    assert_eq!(ledger.page_reads.load(Ordering::Relaxed), 1);

    let (compat_acks, page) = host
        .client
        .submit_mutation_batch_at(
            &host.endpoint,
            mutations,
            Some(anchor(&fixture.mutation, [3; 32])),
        )
        .await
        .unwrap();
    assert_eq!(acks, compat_acks);
    assert_eq!(page.unwrap().0.entries[0].digest, ledger.commit.digest);
}

#[tokio::test]
async fn authorization_is_rechecked_after_the_piggyback_page_read() {
    let fixture = Fixture::new();
    let ledger = Arc::new(PublishingLedger::new(&fixture));
    ledger.revoke_on_read.store(true, Ordering::Relaxed);
    let mut state = fixture.state;
    state.ledger = ledger.clone();
    let host = start_host(state.with_batch_ledger(ledger.clone())).await;
    let response = host
        .client
        .submit_mutation_batch_at(
            &host.endpoint,
            std::slice::from_ref(&fixture.mutation),
            Some(anchor(&fixture.mutation, [3; 32])),
        )
        .await;
    assert!(
        matches!(response, Err(ClientError::HostRejectedCode(StatusCode::UNAUTHORIZED, ref code)) if code == "unauthorized")
    );
    assert!(ledger.published.load(Ordering::Acquire));
    assert_eq!(ledger.page_reads.load(Ordering::Relaxed), 1);
}
