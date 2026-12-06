//! HTTP boundary contracts using ports rather than a database or real library.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::http::Request;
use echo_core::application::ports::StagedConfirmation;
use echo_core::domain::ids::SongId;
use echo_core::domain::sync::{
    confirm_candidate_at, AuthorityId, CommitCheckpoint, CommitSeq, ConfirmedObject, Epoch,
    LibraryId, MutationCandidate, MutationId, ObjectKey, ObjectVersion,
};
use echo_core::error::Error;
use hyper::service::Service;

use super::*;

use crate::protocol::{
    commit_digest, CommitPageDto, MutationAck, MAX_MUTATION_BATCH, MAX_MUTATION_BATCH_BYTES,
};

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

#[derive(Default)]
struct Ledger {
    reads: AtomicUsize,
    staged: Mutex<Option<(MutationCandidate, StagedConfirmation)>>,
    published: AtomicUsize,
    commits: Mutex<Vec<PublishedCommit>>,
    /// Arbitration times the server handed to the ledger, in order.
    changed_at: Mutex<Vec<Option<u64>>>,
    reject: Mutex<Option<MutationId>>,
}

impl HostCommitLedgerPort for Ledger {
    fn stage_confirmation(
        &self,
        binding: SyncBinding,
        candidate: &MutationCandidate,
    ) -> Result<StagedConfirmation, Error> {
        let mut staged = self.staged.lock().unwrap();
        if let Some((prior, receipt)) = staged.as_ref() {
            if prior != candidate {
                return Err(Error::conflict("mutation identity reused"));
            }
            return Ok(receipt.clone());
        }
        let receipt = StagedConfirmation {
            mutation_id: candidate.mutation_id,
            outcome_json: "{\"accepted\":true}".to_owned(),
            checkpoint: Some(CommitCheckpoint {
                binding,
                sequence: CommitSeq::from_u64(4),
                digest: [4; 32],
            }),
        };
        *staged = Some((candidate.clone(), receipt.clone()));
        drop(staged);
        Ok(receipt)
    }

    fn stage_confirmation_at(
        &self,
        binding: SyncBinding,
        candidate: &MutationCandidate,
        changed_at_ms: Option<u64>,
    ) -> Result<StagedConfirmation, Error> {
        self.changed_at.lock().unwrap().push(changed_at_ms);
        if *self.reject.lock().unwrap() == Some(candidate.mutation_id) {
            return Ok(StagedConfirmation {
                mutation_id: candidate.mutation_id,
                outcome_json: r#"{"accepted":false,"reason":"InvalidPayload"}"#.to_owned(),
                checkpoint: None,
            });
        }
        self.stage_confirmation(binding, candidate)
    }

    fn mark_published(&self, _checkpoint: CommitCheckpoint) -> Result<(), Error> {
        self.published.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn pending_publications(&self, _limit: usize) -> Result<Vec<StagedConfirmation>, Error> {
        Ok(Vec::new())
    }

    fn published_commits_after(
        &self,
        _binding: SyncBinding,
        after: CommitSeq,
        expected_digest: [u8; 32],
        _limit: usize,
    ) -> Result<Vec<PublishedCommit>, Error> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        if after != CommitSeq::from_u64(3) || expected_digest != [3; 32] {
            return Err(Error::conflict("anchor checkpoint mismatch"));
        }
        Ok(self.commits.lock().unwrap().clone())
    }
}

#[derive(Default)]
struct Checkpoint {
    fail_once: AtomicBool,
}

impl PublicationCheckpointPort for Checkpoint {
    fn advance(&self, _checkpoint: CommitCheckpoint) -> Result<(), Error> {
        if self.fail_once.swap(false, Ordering::Relaxed) {
            return Err(Error::unavailable("checkpoint", "injected failure"));
        }
        Ok(())
    }
}

struct Authorization(AtomicBool);

impl HostPeerAuthorizationPort for Authorization {
    fn peer_is_authorized(&self, _binding: SyncBinding, _device: DeviceId) -> Result<bool, Error> {
        Ok(self.0.load(Ordering::Relaxed))
    }
}

struct Fixture {
    state: HostApiState,
    device: DeviceId,
    ledger: Arc<Ledger>,
    checkpoint: Arc<Checkpoint>,
    authorization: Arc<Authorization>,
    mutation: MutationDto,
}

impl Fixture {
    fn new() -> Self {
        let binding = SyncBinding {
            library_id: LibraryId::new(),
            authority_id: AuthorityId::new(),
            epoch: Epoch::INITIAL,
        };
        let device = DeviceId::new();
        let ledger = Arc::new(Ledger::default());
        let checkpoint = Arc::new(Checkpoint::default());
        let authorization = Arc::new(Authorization(AtomicBool::new(true)));
        let state = HostApiState::new(
            binding,
            vec![PeerCredential {
                device_id: device,
                bearer_token: TOKEN.as_bytes().to_vec(),
            }],
            ledger.clone(),
            checkpoint.clone(),
        )
        .unwrap()
        .with_authorization(authorization.clone());
        let mutation = MutationDto {
            protocol_version: PROTOCOL_VERSION,
            binding,
            origin_device_id: device,
            mutation_id: MutationId::new(),
            origin_seq: 1,
            previous_mutation_id: None,
            object: ObjectKey::Favorite(SongId::new()),
            base_object_version: None,
            changed_at_ms: None,
            payload: serde_json::json!({"favorite": true}),
            resource_refs: Vec::new(),
        };
        Self {
            state,
            device,
            ledger,
            checkpoint,
            authorization,
            mutation,
        }
    }

    async fn request(
        &self,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: String,
    ) -> Response {
        self.request_headers(method, uri, token, body, &[]).await
    }

    async fn request_headers(
        &self,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: String,
        headers: &[(&str, &str)],
    ) -> Response {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        for (key, value) in headers {
            request = request.header(*key, *value);
        }
        let request = request
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        TowerToHyperService::new(host_router(self.state.clone()))
            .call(request)
            .await
            .unwrap()
    }

    async fn submit(&self, mutation: &MutationDto) -> Response {
        self.request(
            "POST",
            "/v1/mutations",
            Some(TOKEN),
            serde_json::to_string(mutation).unwrap(),
        )
        .await
    }
}

fn commits_uri(after: u64, digest: u8, limit: usize) -> String {
    format!(
        "/v1/commits?after={after}&previous_digest={}&limit={limit}",
        format!("{digest:02x}").repeat(32)
    )
}

/// One valid published commit following the fixture's `(3, [3;32])` anchor.
fn published_commit(mutation: &MutationDto) -> PublishedCommit {
    let commit = CommitDto {
        protocol_version: PROTOCOL_VERSION,
        binding: mutation.binding,
        commit_seq: CommitSeq::from_u64(4),
        previous_digest: [3; 32],
        mutation: mutation.clone(),
        aliases: Vec::new(),
        resource_refs: Vec::new(),
    };
    let digest = commit_digest(&commit).unwrap();
    PublishedCommit {
        sequence: CommitSeq::from_u64(4),
        previous_digest: [3; 32],
        digest,
        canonical_json: serde_json::to_string(&commit).unwrap(),
    }
}

async fn commit_page_body(response: Response) -> CommitPageDto {
    let bytes = axum::body::to_bytes(response.into_body(), MAX_SYNC_PAGE_BYTES)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn resource_chunks_do_not_spend_the_control_budget() {
    let fixture = Fixture::new();
    // A bulk upload is sized in chunks, not in requests: one chunk is 4 MiB, so
    // spending the long-poll's allowance on transfers stops change discovery
    // for the rest of the window. The two classes must not share a counter.
    for _ in 0..CONTROL_REQUESTS_PER_WINDOW {
        assert!(allow_request(&fixture.state, fixture.device));
    }
    assert!(!allow_request(&fixture.state, fixture.device));
    assert!(
        allow_resource_request(&fixture.state, fixture.device),
        "a saturated control window must not throttle resource chunks"
    );
    for _ in 1..RESOURCE_REQUESTS_PER_WINDOW {
        assert!(allow_resource_request(&fixture.state, fixture.device));
    }
    assert!(!allow_resource_request(&fixture.state, fixture.device));
    assert!(
        !allow_request(&fixture.state, fixture.device),
        "resource pressure must not reopen the control window"
    );
}

#[tokio::test]
async fn held_commit_page_returns_as_soon_as_the_host_publishes() {
    let fixture = Fixture::new();
    let ledger = Arc::clone(&fixture.ledger);
    let commit = published_commit(&fixture.mutation);
    // The host publishes while the peer's page is being held open.
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        ledger.commits.lock().unwrap().push(commit);
    });
    let started = Instant::now();
    let response = fixture
        .request(
            "GET",
            &format!("{}&wait_ms=8000", commits_uri(3, 3, 10)),
            Some(TOKEN),
            String::new(),
        )
        .await;
    let elapsed = started.elapsed();
    assert_eq!(response.status(), StatusCode::OK);
    let page = commit_page_body(response).await;
    assert_eq!(
        page.entries.len(),
        1,
        "a held page must deliver a commit published during the hold"
    );
    assert!(
        elapsed < Duration::from_secs(4),
        "the hold must end when the host publishes, not when the budget elapses: {elapsed:?}"
    );
    assert!(
        fixture.ledger.reads.load(Ordering::Relaxed) >= 2,
        "the hold must re-read the published watermark instead of returning at once"
    );
}

#[tokio::test]
async fn held_commit_page_returns_empty_after_the_wait_budget() {
    let fixture = Fixture::new();
    let started = Instant::now();
    let response = fixture
        .request(
            "GET",
            &format!("{}&wait_ms=700", commits_uri(3, 3, 10)),
            Some(TOKEN),
            String::new(),
        )
        .await;
    let elapsed = started.elapsed();
    assert_eq!(response.status(), StatusCode::OK);
    let page = commit_page_body(response).await;
    assert!(page.entries.is_empty());
    assert!(
        elapsed >= Duration::from_millis(650),
        "the requested wait budget must be honored before an empty page returns: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "unexpected overrun: {elapsed:?}"
    );
    assert!(
        fixture.ledger.reads.load(Ordering::Relaxed) >= 2,
        "an idle hold must still recheck the watermark"
    );
}

#[tokio::test]
async fn held_commit_page_rejects_a_wait_above_the_bound_but_keeps_zero_immediate() {
    let fixture = Fixture::new();
    assert_error(
        fixture
            .request(
                "GET",
                &format!(
                    "{}&wait_ms={}",
                    commits_uri(3, 3, 10),
                    MAX_COMMIT_WAIT_MS + 1
                ),
                Some(TOKEN),
                String::new(),
            )
            .await,
        StatusCode::BAD_REQUEST,
        "invalid_wait",
    )
    .await;
    assert_eq!(
        fixture.ledger.reads.load(Ordering::Relaxed),
        0,
        "a rejected wait must not touch the ledger"
    );
    let started = Instant::now();
    let response = fixture
        .request(
            "GET",
            &format!("{}&wait_ms=0", commits_uri(3, 3, 10)),
            Some(TOKEN),
            String::new(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(commit_page_body(response).await.entries.is_empty());
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "wait_ms=0 must keep the immediate response"
    );
}

#[tokio::test]
async fn stopping_the_host_ends_a_held_commit_page() {
    let fixture = Fixture::new();
    let state = fixture.state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        state.active.store(false, Ordering::Release);
    });
    let started = Instant::now();
    let response = fixture
        .request(
            "GET",
            &format!("{}&wait_ms=8000", commits_uri(3, 3, 10)),
            Some(TOKEN),
            String::new(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        started.elapsed() >= Duration::from_millis(400),
        "the request must actually be held before the stop ends it"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "stopping the host must end the hold instead of serving the full budget"
    );
    assert_error(response, StatusCode::UNAUTHORIZED, "unauthorized").await;
}

async fn assert_error(response: Response, status: StatusCode, error: &str) {
    assert_eq!(response.status(), status);
    if status == StatusCode::UNAUTHORIZED {
        assert_eq!(response.headers()[axum::http::header::CONNECTION], "close");
    }
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        serde_json::json!({"error": error})
    );
}

#[tokio::test]
async fn protected_routes_require_credentials_and_live_authorization() {
    let fixture = Fixture::new();
    let routes = [
        ("GET", commits_uri(3, 3, 10), String::new()),
        (
            "POST",
            "/v1/mutations".to_owned(),
            serde_json::to_string(&fixture.mutation).unwrap(),
        ),
        ("POST", "/v1/snapshots?limit=10".to_owned(), String::new()),
        (
            "GET",
            format!("/v1/snapshots?token={}&page=0", "a".repeat(32)),
            String::new(),
        ),
        (
            "GET",
            format!("/v1/resources/{}", "a".repeat(64)),
            String::new(),
        ),
    ];
    for (method, uri, body) in &routes {
        for token in [None, Some("invalid-token")] {
            assert_error(
                fixture.request(method, uri, token, body.clone()).await,
                StatusCode::UNAUTHORIZED,
                "unauthorized",
            )
            .await;
        }
    }
    fixture.authorization.0.store(false, Ordering::Relaxed);
    for (method, uri, body) in &routes {
        assert_error(
            fixture
                .request(method, uri, Some(TOKEN), body.clone())
                .await,
            StatusCode::UNAUTHORIZED,
            "unauthorized",
        )
        .await;
    }
    assert_eq!(fixture.ledger.reads.load(Ordering::Relaxed), 0);
    assert!(fixture.ledger.staged.lock().unwrap().is_none());
}

#[tokio::test]
async fn commit_anchor_forks_and_unknown_sequences_never_return_empty_success() {
    let fixture = Fixture::new();
    for (after, digest) in [(3, 4), (4, 3), (0, 0)] {
        assert_error(
            fixture
                .request(
                    "GET",
                    &commits_uri(after, digest, 10),
                    Some(TOKEN),
                    String::new(),
                )
                .await,
            StatusCode::CONFLICT,
            "commit_anchor_or_log_mismatch",
        )
        .await;
    }
    let response = fixture
        .request("GET", &commits_uri(3, 3, 10), Some(TOKEN), String::new())
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let page: CommitPageDto = serde_json::from_slice(&bytes).unwrap();
    assert!(page.entries.is_empty());
    assert_eq!(page.anchor_sequence, CommitSeq::from_u64(3));
    assert_eq!(page.anchor_digest, [3; 32]);
}

#[tokio::test]
async fn corrupt_published_commit_is_conflict() {
    let fixture = Fixture::new();
    fixture
        .ledger
        .commits
        .lock()
        .unwrap()
        .push(PublishedCommit {
            sequence: CommitSeq::from_u64(4),
            previous_digest: [3; 32],
            digest: [4; 32],
            canonical_json: "{}".to_owned(),
        });
    assert_error(
        fixture
            .request("GET", &commits_uri(3, 3, 10), Some(TOKEN), String::new())
            .await,
        StatusCode::CONFLICT,
        "commit_anchor_or_log_mismatch",
    )
    .await;
}

#[tokio::test]
async fn mutation_rejects_foreign_origin_binding_version_and_deep_json_before_write() {
    let fixture = Fixture::new();
    let mut mutation = fixture.mutation.clone();
    mutation.origin_device_id = DeviceId::new();
    assert_error(
        fixture.submit(&mutation).await,
        StatusCode::FORBIDDEN,
        "origin_device_mismatch",
    )
    .await;
    mutation = fixture.mutation.clone();
    mutation.binding.library_id = LibraryId::new();
    assert_error(
        fixture.submit(&mutation).await,
        StatusCode::CONFLICT,
        "library_binding_mismatch",
    )
    .await;
    mutation = fixture.mutation.clone();
    mutation.protocol_version = PROTOCOL_VERSION + 1;
    assert_error(
        fixture.submit(&mutation).await,
        StatusCode::BAD_REQUEST,
        "invalid_mutation",
    )
    .await;
    mutation = fixture.mutation.clone();
    for _ in 0..65 {
        mutation.payload = serde_json::json!([mutation.payload]);
    }
    assert_error(
        fixture.submit(&mutation).await,
        StatusCode::BAD_REQUEST,
        "invalid_mutation",
    )
    .await;
    assert!(fixture.ledger.staged.lock().unwrap().is_none());
}

#[tokio::test]
async fn publication_failure_can_retry_same_mutation_and_only_ack_after_publication() {
    let fixture = Fixture::new();
    fixture.checkpoint.fail_once.store(true, Ordering::Relaxed);
    assert_error(
        fixture.submit(&fixture.mutation).await,
        StatusCode::CONFLICT,
        "mutation_rejected",
    )
    .await;
    assert_eq!(fixture.ledger.published.load(Ordering::Relaxed), 0);
    let staged = fixture
        .ledger
        .staged
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .1
        .clone();
    for _ in 0..2 {
        let response = fixture.submit(&fixture.mutation).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let ack: MutationAck = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(ack.confirmation, staged);
    }
    assert_eq!(fixture.ledger.published.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn batch_accepts_a_large_ordered_prefix_and_stops_on_rejection() {
    let fixture = Fixture::new();
    let mut first = fixture.mutation.clone();
    first.payload =
        serde_json::json!({"favorite": true, "padding": "x".repeat(MAX_MUTATION_BYTES / 2)});
    let mut rejected = first.clone();
    rejected.mutation_id = MutationId::new();
    rejected.origin_seq = 2;
    rejected.previous_mutation_id = Some(first.mutation_id);
    let mut skipped = fixture.mutation.clone();
    skipped.mutation_id = MutationId::new();
    skipped.origin_seq = 3;
    skipped.previous_mutation_id = Some(rejected.mutation_id);
    *fixture.ledger.reject.lock().unwrap() = Some(rejected.mutation_id);
    let expected_ids = [first.mutation_id, rejected.mutation_id];
    let body = serde_json::to_string(&[first, rejected, skipped]).unwrap();
    assert!(body.len() > MAX_MUTATION_BYTES);
    for _ in 0..2 {
        let response = fixture
            .request("POST", "/v1/mutations/batch", Some(TOKEN), body.clone())
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let acks: Vec<MutationAck> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            acks.iter()
                .map(|ack| ack.confirmation.mutation_id)
                .collect::<Vec<_>>(),
            expected_ids,
        );
        assert!(acks[0].confirmation.checkpoint.is_some());
        assert!(acks[1].confirmation.checkpoint.is_none());
    }
    assert_eq!(fixture.ledger.changed_at.lock().unwrap().len(), 4);
    assert_eq!(fixture.ledger.published.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn batch_enforces_authentication_count_and_size_limits() {
    let fixture = Fixture::new();
    let mut wrong_device = fixture.mutation.clone();
    wrong_device.origin_device_id = DeviceId::new();
    assert_error(
        fixture
            .request(
                "POST",
                "/v1/mutations/batch",
                Some(TOKEN),
                serde_json::to_string(&[wrong_device]).unwrap(),
            )
            .await,
        StatusCode::FORBIDDEN,
        "origin_device_mismatch",
    )
    .await;
    let oversized = " ".repeat(MAX_MUTATION_BATCH_BYTES + 1);
    for (token, status) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some(TOKEN), StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        assert_eq!(
            fixture
                .request("POST", "/v1/mutations/batch", token, oversized.clone())
                .await
                .status(),
            status,
        );
    }
    let too_many = vec![fixture.mutation.clone(); MAX_MUTATION_BATCH + 1];
    for entries in [&[][..], too_many.as_slice()] {
        assert_error(
            fixture
                .request(
                    "POST",
                    "/v1/mutations/batch",
                    Some(TOKEN),
                    serde_json::to_string(entries).unwrap(),
                )
                .await,
            StatusCode::BAD_REQUEST,
            "invalid_mutation_batch_size",
        )
        .await;
    }
}

#[tokio::test]
async fn mutation_batches_and_control_requests_use_separate_rate_limits() {
    let fixture = Fixture::new();
    for _ in 1..MUTATION_BATCH_REQUESTS_PER_WINDOW {
        assert!(allow_mutation_batch_request(&fixture.state, fixture.device));
    }
    let body = serde_json::to_string(&[&fixture.mutation, &fixture.mutation]).unwrap();
    let response = fixture
        .request("POST", "/v1/mutations/batch", Some(TOKEN), body.clone())
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_error(
        fixture
            .request("POST", "/v1/mutations/batch", Some(TOKEN), body)
            .await,
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
    )
    .await;
    assert_eq!(
        fixture.submit(&fixture.mutation).await.status(),
        StatusCode::OK
    );
    for _ in 1..CONTROL_REQUESTS_PER_WINDOW {
        assert!(allow_request(&fixture.state, fixture.device));
    }
    assert!(!allow_request(&fixture.state, fixture.device));
    assert!(allow_resource_request(&fixture.state, fixture.device));
}

#[tokio::test]
async fn pagination_body_size_and_rate_limits_are_enforced() {
    let fixture = Fixture::new();
    for limit in [0, MAX_PAGE_SIZE + 1] {
        assert_error(
            fixture
                .request("GET", &commits_uri(3, 3, limit), Some(TOKEN), String::new())
                .await,
            StatusCode::BAD_REQUEST,
            "invalid_page_size",
        )
        .await;
    }
    let invalid_digest = "/v1/commits?after=3&previous_digest=xyz&limit=10";
    assert_error(
        fixture
            .request("GET", invalid_digest, Some(TOKEN), String::new())
            .await,
        StatusCode::BAD_REQUEST,
        "invalid_anchor_digest",
    )
    .await;
    let response = fixture
        .request(
            "POST",
            "/v1/mutations",
            Some(TOKEN),
            " ".repeat(MAX_MUTATION_BYTES + 1),
        )
        .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let response = fixture
        .request("POST", "/v1/mutations", Some(TOKEN), "{invalid".to_owned())
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(fixture.ledger.reads.load(Ordering::Relaxed), 0);
    for _ in 3..120 {
        assert_eq!(
            fixture
                .request("GET", &commits_uri(3, 3, 10), Some(TOKEN), String::new())
                .await
                .status(),
            StatusCode::OK
        );
    }
    assert_error(
        fixture
            .request("GET", &commits_uri(3, 3, 10), Some(TOKEN), String::new())
            .await,
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
    )
    .await;
}

struct Resources {
    calls: AtomicUsize,
}

impl ResourceTransferPort for Resources {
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
        hash: &str,
        offset: u64,
        length: usize,
    ) -> Result<crate::resource_transfer::DownloadChunk, TransferError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if hash != blake3::hash(b"audio").to_hex().as_str() || offset != 1 || length != 3 {
            return Err(TransferError::Invalid);
        }
        Ok(crate::resource_transfer::DownloadChunk {
            bytes: b"udi".to_vec(),
            total_length: 5,
            content_hash: hash.to_owned(),
            chunk_hash: blake3::hash(b"udi").to_hex().to_string(),
        })
    }
}

#[tokio::test]
async fn resource_range_requires_matching_library_and_bounded_explicit_offsets() {
    let mut fixture = Fixture::new();
    let resources = Arc::new(Resources {
        calls: AtomicUsize::new(0),
    });
    fixture.state = fixture.state.with_resources(resources.clone());
    let hash = blake3::hash(b"audio").to_hex().to_string();
    let uri = format!("/v1/resources/{hash}");
    let binding = serde_json::to_string(&fixture.state.binding).unwrap();
    assert_error(
        fixture
            .request("GET", &uri, Some(TOKEN), String::new())
            .await,
        StatusCode::CONFLICT,
        "library_binding_mismatch",
    )
    .await;
    for range in [
        None,
        Some("bytes=1-"),
        Some("bytes=-3"),
        Some("bytes=2-1"),
        Some("bytes=0-4194304"),
        Some("bytes=0-1,3-4"),
    ] {
        let mut headers = vec![("x-echo-binding", binding.as_str())];
        if let Some(range) = range {
            headers.push(("range", range));
        }
        let response = fixture
            .request_headers("GET", &uri, Some(TOKEN), String::new(), &headers)
            .await;
        assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    }
    assert_error(
        fixture
            .request_headers(
                "GET",
                &uri,
                Some(TOKEN),
                String::new(),
                &[
                    ("x-echo-binding", &binding),
                    ("range", "bytes=1-3"),
                    ("if-match", "\"wrong\""),
                ],
            )
            .await,
        StatusCode::PRECONDITION_FAILED,
        "resource_version_mismatch",
    )
    .await;
    assert_eq!(resources.calls.load(Ordering::Relaxed), 0);
    let response = fixture
        .request_headers(
            "GET",
            &uri,
            Some(TOKEN),
            String::new(),
            &[("x-echo-binding", &binding), ("range", "bytes=1-3")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()["content-range"], "bytes 1-3/5");
    assert_eq!(response.headers()["etag"], format!("\"{hash}\""));
    assert_eq!(
        response.headers()["x-echo-chunk-hash"],
        blake3::hash(b"udi").to_hex().to_string()
    );
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 10)
            .await
            .unwrap()
            .as_ref(),
        b"udi"
    );
    assert_eq!(resources.calls.load(Ordering::Relaxed), 1);
}

#[path = "server_tests/pairing.rs"]
mod pairing;

#[tokio::test]
async fn host_clamps_a_far_future_changed_at_ms() {
    const NOW_MS: u64 = 1_000_000;
    let mut fixture = Fixture::new();
    fixture.state = fixture.state.clone().with_clock(Arc::new(|| NOW_MS));
    let mut mutation = fixture.mutation.clone();
    mutation.changed_at_ms = Some(u64::MAX);
    assert_eq!(fixture.submit(&mutation).await.status(), StatusCode::OK);

    // Arbitration receives `now + MAX_CLOCK_SKEW_MS`, not the claimed value.
    let ceiling = NOW_MS + HostApiState::MAX_CLOCK_SKEW_MS;
    assert_eq!(
        *fixture.ledger.changed_at.lock().unwrap(),
        vec![Some(ceiling)]
    );

    // The clamp is not permanent: a local edit made even one millisecond past
    // the ceiling still outranks the stored value, so a device with a broken
    // clock cannot freeze the object.
    let current = ConfirmedObject {
        object: mutation.object,
        version: ObjectVersion::from_commit_seq(CommitSeq::from_u64(4)),
        origin_device_id: mutation.origin_device_id,
        payload: mutation.payload.clone(),
    };
    let local = MutationCandidate {
        mutation_id: MutationId::new(),
        origin_device_id: DeviceId::new(),
        origin_seq: 1,
        previous_mutation_id: None,
        object: mutation.object,
        base_object_version: Some(current.version),
        payload: serde_json::json!({"favorite": false}),
        resource_refs: Vec::new(),
    };
    let decision = confirm_candidate_at(
        Some(&current),
        None,
        &local,
        CommitSeq::from_u64(5),
        ceiling + 1,
        ceiling,
    )
    .unwrap();
    assert!(decision.candidate_wins);
}

#[path = "server_security_tests.rs"]
mod security;

/// The page body must stay byte-identical to the `CommitPageDto` encoding peers
/// already parse. The host now embeds the ledger's verified `canonical_json`
/// instead of re-encoding a decoded commit, so this pins the wire shape.
#[tokio::test]
async fn a_page_embeds_the_verified_commit_bytes_without_re_encoding() {
    let fixture = Fixture::new();
    fixture
        .ledger
        .commits
        .lock()
        .unwrap()
        .push(published_commit(&fixture.mutation));
    let response = fixture
        .request("GET", &commits_uri(3, 3, 10), Some(TOKEN), String::new())
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), MAX_SYNC_PAGE_BYTES)
        .await
        .unwrap();
    let page: CommitPageDto = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(page.entries.len(), 1);
    let expected = serde_json::to_vec(&page).unwrap();
    assert_eq!(
        bytes.as_ref(),
        expected.as_slice(),
        "embedding the verified bytes must not change the page on the wire"
    );
    // The single authoritative check is the ledger read; the host must not
    // reject a commit whose stored digest already matches its own bytes.
    assert_eq!(
        page.entries[0].digest,
        commit_digest(&page.entries[0].commit).unwrap(),
        "the ledger-verified digest must equal the decoded commit's digest"
    );
}

/// A host with the change signal wired: an idle hold must perform exactly one
/// ledger read and then wait, instead of rechecking every 500 ms.
fn event_driven_fixture() -> (Fixture, Arc<crate::server::HostChangeSignal>) {
    let fixture = Fixture::new();
    let signal = crate::server::host_change_signal();
    let state = fixture
        .state
        .clone()
        .with_change_signal(Arc::clone(&signal));
    (Fixture { state, ..fixture }, signal)
}

#[tokio::test]
async fn an_idle_event_driven_hold_reads_once_and_keeps_the_page_for_the_whole_budget() {
    let (fixture, _signal) = event_driven_fixture();
    let started = Instant::now();
    let response = fixture
        .request(
            "GET",
            &format!("{}&wait_ms=1200", commits_uri(3, 3, 10)),
            Some(TOKEN),
            String::new(),
        )
        .await;
    let elapsed = started.elapsed();
    assert_eq!(response.status(), StatusCode::OK);
    let page = commit_page_body(response).await;
    assert!(
        page.entries.is_empty(),
        "an idle hold must not invent a commit"
    );
    assert!(
        elapsed >= Duration::from_millis(1100),
        "an idle hold must keep the page for the whole budget: {elapsed:?}"
    );
    assert_eq!(
        fixture.ledger.reads.load(Ordering::Relaxed),
        1,
        "an idle event-driven hold must not recheck the ledger"
    );
}

#[tokio::test]
async fn a_publication_ends_an_event_driven_hold_without_waiting_for_the_budget() {
    let (fixture, signal) = event_driven_fixture();
    let commit = published_commit(&fixture.mutation);
    let ledger = Arc::clone(&fixture.ledger);
    let uri = format!("{}&wait_ms=20000", commits_uri(3, 3, 10));
    let started = Instant::now();
    let joined = tokio::join!(
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            ledger.commits.lock().unwrap().push(commit);
            // Only after the publication is durable.
            signal.send_modify(|version| *version = version.wrapping_add(1));
        },
        fixture.request("GET", &uri, Some(TOKEN), String::new()),
    );
    let ((), response) = joined;
    let elapsed = started.elapsed();
    assert_eq!(response.status(), StatusCode::OK);
    let page = commit_page_body(response).await;
    assert_eq!(
        page.entries.len(),
        1,
        "the hold must deliver the new commit"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "the hold must end on the publication, not on the budget: {elapsed:?}"
    );
}

#[tokio::test]
async fn revoking_a_peer_ends_its_event_driven_hold_as_unauthorized() {
    let (fixture, signal) = event_driven_fixture();
    let authorization = Arc::clone(&fixture.authorization);
    let uri = format!("{}&wait_ms=20000", commits_uri(3, 3, 10));
    let started = Instant::now();
    let joined = tokio::join!(
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            authorization.0.store(false, Ordering::Relaxed);
            signal.send_modify(|version| *version = version.wrapping_add(1));
        },
        fixture.request("GET", &uri, Some(TOKEN), String::new()),
    );
    let ((), response) = joined;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a revoked device must not keep its hold until the budget elapses"
    );
}

/// Records how a batch reached the ledger: how many staging calls, how many
/// entries, and how many publication transactions.
#[derive(Default)]
struct BatchLedger {
    stage_calls: AtomicUsize,
    staged_entries: AtomicUsize,
    publish_calls: AtomicUsize,
    published_checkpoints: AtomicUsize,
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
                    outcome_json: "{\"accepted\":true}".to_owned(),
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
    assert_eq!(batch.stage_calls.load(Ordering::Relaxed), 1);
    assert_eq!(batch.staged_entries.load(Ordering::Relaxed), 64);
    assert_eq!(batch.publish_calls.load(Ordering::Relaxed), 1);
}
