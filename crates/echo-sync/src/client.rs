//! HTTPS-only client for submitting host mutations.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::pairing::{
    PairedHost, PairingBootstrapResponse, PairingCodeRequest, PairingConfirmationDto,
    PairingGrantDto, PairingHostDescriptor,
};

use crate::protocol::{
    commit_digest, validate_mutation, validate_resource, validate_snapshot_page, BatchAckDto,
    CommitPageDto, MutationAck, MutationDto, ProtocolError, SnapshotPageDto, MAX_COMMIT_BYTES,
    MAX_COMMIT_WAIT_MS, MAX_MUTATION_BATCH, MAX_PAGE_SIZE, MAX_SYNC_PAGE_BYTES, PROTOCOL_VERSION,
};
use crate::resource_transfer::{
    PrepareResource, ResourceBatchSize, TransferProgress, MAX_RESOURCE_BYTES,
};
use echo_core::application::ports::{
    AppliedRemoteCursor, AppliedSnapshotPage, HostSnapshotRecord, RemoteApplyPort, RemoteCommit,
    ReplicaSnapshotApplyPort, ReplicaSnapshotPage,
};
use echo_core::domain::sync::{
    CommitCheckpoint, DeviceId, MutationCandidate, PlaylistMemberAlias, ResourceDigest,
    SharedResourceManifest, SyncBinding,
};
use reqwest::{Client, StatusCode, Url};
use serde::de::DeserializeOwned;

mod applied_checkpoints;
mod apply;
mod cycle_io;
#[path = "client_pairing.rs"]
mod pairing;
mod resource_batches;

pub use cycle_io::{drain_cycle_io, spawn_cycle_io};

pub use apply::{apply_commit_page, apply_snapshot_page};

#[allow(unused_imports, clippy::wildcard_imports)]
use apply::*;
#[cfg(test)]
#[path = "client_tests.rs"]
pub(crate) mod tests;
#[path = "client_tls.rs"]
mod tls;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct LanClient {
    http: Client,
    bearer_token: String,
    legacy_mutation_url: Arc<OnceLock<Url>>,
    applied_reports: Arc<Mutex<applied_checkpoints::AppliedReports>>,
    resource_batch_size: ResourceBatchSize,
}

#[derive(Debug)]
pub enum ClientError {
    InvalidEndpoint,
    InvalidTlsConfiguration(rustls::Error),
    InvalidMutation(ProtocolError),
    InvalidSnapshot(ProtocolError),
    Transport(reqwest::Error),
    HostRejected(StatusCode),
    /// A host rejection with its bounded, structured API error code.
    HostRejectedCode(StatusCode, String),
    InvalidResponse(reqwest::Error),
    InvalidResponseBody,
    /// The local side of the pairing handshake could not start or complete.
    PairingHandshake,
    InvalidCommitChain,
    RemoteApply(echo_core::error::Error),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidEndpoint => f.write_str("sync endpoint must use HTTPS"),
            Self::InvalidTlsConfiguration(_) => f.write_str("invalid pinned sync host certificate"),
            Self::InvalidMutation(error) => write!(f, "invalid sync mutation: {error}"),
            Self::InvalidSnapshot(error) => write!(f, "invalid sync snapshot page: {error}"),
            Self::Transport(_) => f.write_str("sync host is unavailable"),
            Self::HostRejected(status) => write!(f, "sync host rejected request ({status})"),
            Self::HostRejectedCode(status, code) => {
                write!(f, "sync host rejected request ({status}: {code})")
            }
            Self::InvalidResponse(_) => f.write_str("sync host returned an invalid response"),
            Self::InvalidResponseBody => {
                f.write_str("sync host returned an invalid or oversized response body")
            }
            Self::PairingHandshake => f.write_str("the pairing handshake could not be completed"),
            Self::InvalidCommitChain => {
                f.write_str("sync host returned a forked or invalid commit chain")
            }
            Self::RemoteApply(_) => f.write_str("could not apply confirmed sync commits"),
        }
    }
}
impl std::error::Error for ClientError {}

/// The checkpoint a peer offers with a batch submission so the host can answer
/// with the commit page that follows it instead of making the peer pull it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PushAnchor {
    pub(crate) checkpoint: CommitCheckpoint,
    limit: usize,
}

impl PushAnchor {
    /// The anchor a peer at `checkpoint` offers, bounded by `limit`.
    #[must_use]
    pub const fn new(checkpoint: &CommitCheckpoint, limit: usize) -> Self {
        Self {
            checkpoint: *checkpoint,
            limit,
        }
    }
}

impl LanClient {
    /// Build a TLS 1.3 client pinned to the provisioned certificate's SPKI.
    /// The peer proves ownership of that key through the TLS handshake; DNS,
    /// public CAs, and system proxies cannot replace the paired identity. A
    /// renewed certificate using the same key remains valid for this pin.
    /// The token is kept only in this in-memory client and is never put in errors.
    ///
    /// # Errors
    /// Returns a TLS configuration error for malformed certificates, or a
    /// transport error if the HTTP client cannot be built.
    pub fn new(pinned_certificate_der: &[u8], bearer_token: String) -> Result<Self, ClientError> {
        let tls = tls::pinned_config(pinned_certificate_der)
            .map_err(ClientError::InvalidTlsConfiguration)?;
        let http = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(10))
            .no_proxy()
            .use_preconfigured_tls(tls)
            .build()
            .map_err(ClientError::Transport)?;
        Ok(Self {
            http,
            bearer_token,
            legacy_mutation_url: Arc::default(),
            applied_reports: Arc::default(),
            resource_batch_size: ResourceBatchSize::default(),
        })
    }

    /// Submit a validated mutation to the HTTPS host endpoint.
    ///
    /// # Errors
    /// Rejects unsafe endpoints or invalid mutations and reports transport,
    /// host rejection, and response decoding failures.
    pub async fn submit_mutation(
        &self,
        endpoint: &Url,
        mutation: &MutationDto,
    ) -> Result<MutationAck, ClientError> {
        let url = sync_url(endpoint, "/v1/mutations")?;
        validate_mutation(mutation).map_err(ClientError::InvalidMutation)?;
        let response = send_replayable_request(
            self.http
                .post(url)
                .bearer_auth(&self.bearer_token)
                .json(mutation),
        )
        .await?;
        if !response.status().is_success() {
            return Err(host_rejected(response).await);
        }
        let ack: MutationAck = read_bounded_json(response).await?;
        validate_mutation_ack(&ack, mutation)?;
        Ok(ack)
    }

    /// Submit a bounded, ordered batch to the host in one HTTPS request.
    ///
    /// The returned acknowledgements stop at the first rejection, if any.
    /// Older hosts use the single-mutation route in the same order.
    ///
    /// # Errors
    /// Rejects invalid batch sizes, mutations, endpoints, or acknowledgements
    /// and propagates transport and host failures. A failed response may follow
    /// durable partial progress; retry with the same mutation identities.
    pub async fn submit_mutation_batch(
        &self,
        endpoint: &Url,
        mutations: &[MutationDto],
    ) -> Result<Vec<MutationAck>, ClientError> {
        self.submit_mutation_batch_at(endpoint, mutations, None)
            .await
            .map(|(acks, _)| acks)
    }

    /// Submit a batch and, when `anchor` is given, ask for the commit page the
    /// host published while confirming it.
    ///
    /// The anchor is the peer's current checkpoint: the host answers with the
    /// page that follows it, so the peer applies its own confirmations without
    /// a second request. `None` for the page means "pull it yourself" — a host
    /// that does not support the piggyback ignores the query and answers with
    /// the bare acknowledgement array, and a host that could not read a page
    /// omits it. A piggybacked page is held to the same digest-chain check as a
    /// pulled one, so a fork stops the session instead of being ignored.
    ///
    /// # Errors
    /// Returns the same failures as [`Self::submit_mutation_batch`], plus
    /// [`ClientError::InvalidCommitChain`] for an anchor outside the mutation
    /// binding or a response page outside the requested binding, anchor, or limit.
    pub async fn submit_mutation_batch_at(
        &self,
        endpoint: &Url,
        mutations: &[MutationDto],
        anchor: Option<PushAnchor>,
    ) -> Result<(Vec<MutationAck>, Option<(CommitPageDto, bool)>), ClientError> {
        let url = sync_url(endpoint, "/v1/mutations/batch")?;
        if !(1..=MAX_MUTATION_BATCH).contains(&mutations.len()) {
            return Err(ClientError::InvalidMutation(
                ProtocolError::InvalidMutationBatchSize(mutations.len()),
            ));
        }
        for mutation in mutations {
            validate_mutation(mutation).map_err(ClientError::InvalidMutation)?;
        }
        // An anchor outside the page-size bound is never sent: the host would
        // ignore it, and the peer is better off pulling than asking for a page
        // it cannot bound.
        let anchor = anchor.filter(|anchor| (1..=MAX_PAGE_SIZE).contains(&anchor.limit));
        if anchor.is_some_and(|anchor| {
            mutations
                .iter()
                .any(|mutation| mutation.binding != anchor.checkpoint.binding)
        }) {
            return Err(ClientError::InvalidCommitChain);
        }
        if self.legacy_mutation_url.get() != Some(&url) {
            let mut request_url = url.clone();
            if let Some(anchor) = anchor {
                request_url
                    .query_pairs_mut()
                    .append_pair("after", &anchor.checkpoint.sequence.as_u64().to_string())
                    .append_pair("previous_digest", &hex_digest(&anchor.checkpoint.digest))
                    .append_pair("limit", &anchor.limit.to_string());
            }
            let response = send_replayable_request(
                self.http
                    .post(request_url)
                    .bearer_auth(&self.bearer_token)
                    // Each confirmation may still need to persist its own checkpoint.
                    .timeout(REQUEST_TIMEOUT * u32::try_from(mutations.len()).unwrap_or(u32::MAX))
                    .json(mutations),
            )
            .await?;
            match response.status() {
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => {
                    let _ = self.legacy_mutation_url.set(url);
                }
                status if status.is_success() => {
                    let body = read_bounded_body(response).await?;
                    let BatchAckDto { acks, page, more } =
                        decode_batch_ack(&body, mutations, anchor)?;
                    let page = page
                        .filter(|page| !page.entries.is_empty())
                        .map(|page| (page, more));
                    return Ok((acks, page));
                }
                _ => return Err(host_rejected(response).await),
            }
        }
        let mut acks = Vec::with_capacity(mutations.len());
        for mutation in mutations {
            let ack = self.submit_mutation(endpoint, mutation).await?;
            let rejected = ack.confirmation.checkpoint.is_none();
            acks.push(ack);
            if rejected {
                break;
            }
        }
        Ok((acks, None))
    }

    /// Fetch and validate a page following the supplied commit checkpoint.
    ///
    /// `wait` asks the host to hold an empty page open until it publishes or
    /// the budget elapses; `Duration::ZERO` keeps the immediate response. The
    /// request timeout is extended past the wait so a held page is never cut
    /// off by the client default.
    ///
    /// # Errors
    /// Rejects invalid endpoints, limits, or commit chains and reports
    /// transport, host rejection, and response decoding failures.
    pub async fn pull_commits(
        &self,
        endpoint: &Url,
        after: u64,
        previous_digest: [u8; 32],
        limit: usize,
        wait: Duration,
    ) -> Result<CommitPageDto, ClientError> {
        self.pull_commits_with_more(endpoint, after, previous_digest, limit, wait)
            .await
            .map(|(page, _)| page)
    }

    /// Fetch a validated page and report whether another immediate pull may find entries.
    /// Older hosts omit the continuation hint, so drain them until an empty page.
    ///
    /// # Errors
    /// Returns the same endpoint, transport and validation failures as [`Self::pull_commits`].
    pub async fn pull_commits_with_more(
        &self,
        endpoint: &Url,
        after: u64,
        previous_digest: [u8; 32],
        limit: usize,
        wait: Duration,
    ) -> Result<(CommitPageDto, bool), ClientError> {
        if endpoint.scheme() != "https"
            || endpoint.username() != ""
            || endpoint.password().is_some()
            || limit == 0
            || limit > MAX_PAGE_SIZE
            || wait > Duration::from_millis(u64::from(MAX_COMMIT_WAIT_MS))
        {
            return Err(ClientError::InvalidCommitChain);
        }
        let mut url = endpoint.clone();
        let path = format!("{}/v1/commits", endpoint.path().trim_end_matches('/'));
        url.set_path(&path);
        url.set_query(None);
        url.set_fragment(None);
        url.query_pairs_mut()
            .append_pair("after", &after.to_string())
            .append_pair("previous_digest", &hex_digest(&previous_digest))
            .append_pair("limit", &limit.to_string());
        if !wait.is_zero() {
            url.query_pairs_mut()
                .append_pair("wait_ms", &wait.as_millis().to_string());
        }
        let mut request = self.http.get(url).bearer_auth(&self.bearer_token);
        if !wait.is_zero() {
            // A held page outlives the client's default request timeout; the
            // margin covers the host's final recheck and response encoding.
            request = request.timeout(wait + Duration::from_secs(5));
        }
        let response = send_replayable_request(request).await?;
        if !response.status().is_success() {
            return Err(host_rejected(response).await);
        }
        let at_head = response
            .headers()
            .get(crate::protocol::MORE_COMMITS_HEADER)
            .is_some_and(|value| value == "0");
        let applied_reports = applied_checkpoints::advertised(&response);
        let page: CommitPageDto = read_bounded_json(response).await?;
        validate_commit_page(&page, after, previous_digest)?;
        self.observe_applied_reports(endpoint, applied_reports);
        let more = !page.entries.is_empty() && !at_head;
        Ok((page, more))
    }

    /// Create a fixed host snapshot and fetch its first page.
    ///
    /// # Errors
    /// Rejects unsafe endpoints and page sizes, then reports transport,
    /// response-bound, or snapshot validation failures.
    pub async fn begin_snapshot(
        &self,
        endpoint: &Url,
        page_size: usize,
    ) -> Result<SnapshotPageDto, ClientError> {
        if !valid_endpoint(endpoint) || page_size == 0 || page_size > MAX_PAGE_SIZE {
            return Err(ClientError::InvalidEndpoint);
        }
        let mut url = endpoint.clone();
        url.set_path(&format!(
            "{}/v1/snapshots",
            endpoint.path().trim_end_matches('/')
        ));
        url.set_query(None);
        url.set_fragment(None);
        url.query_pairs_mut()
            .append_pair("limit", &page_size.to_string());
        let response =
            send_sync_request(self.http.post(url).bearer_auth(&self.bearer_token)).await?;
        if !response.status().is_success() {
            return Err(host_rejected(response).await);
        }
        let applied_reports = applied_checkpoints::advertised(&response);
        let page: SnapshotPageDto = read_bounded_json(response).await?;
        validate_snapshot_page(&page).map_err(ClientError::InvalidSnapshot)?;
        self.observe_applied_reports(endpoint, applied_reports);
        Ok(page)
    }

    /// Fetch a later page from the same immutable host snapshot session.
    ///
    /// # Errors
    /// Rejects invalid handles/endpoints and reports transport, response-bound,
    /// expiration, or snapshot validation failures.
    pub async fn pull_snapshot_page(
        &self,
        endpoint: &Url,
        snapshot_token: &str,
        page_index: u32,
    ) -> Result<SnapshotPageDto, ClientError> {
        if !valid_endpoint(endpoint)
            || snapshot_token.len() != 32
            || !snapshot_token
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(ClientError::InvalidEndpoint);
        }
        let mut url = endpoint.clone();
        url.set_path(&format!(
            "{}/v1/snapshots",
            endpoint.path().trim_end_matches('/')
        ));
        url.set_query(None);
        url.set_fragment(None);
        url.query_pairs_mut()
            .append_pair("token", snapshot_token)
            .append_pair("page", &page_index.to_string());
        let response =
            send_sync_request(self.http.get(url).bearer_auth(&self.bearer_token)).await?;
        if !response.status().is_success() {
            return Err(host_rejected(response).await);
        }
        let applied_reports = applied_checkpoints::advertised(&response);
        let page: SnapshotPageDto = read_bounded_json(response).await?;
        validate_snapshot_page(&page).map_err(ClientError::InvalidSnapshot)?;
        if page.snapshot_token != snapshot_token || page.page_index != page_index {
            return Err(ClientError::InvalidCommitChain);
        }
        self.observe_applied_reports(endpoint, applied_reports);
        Ok(page)
    }

    /// Declare an immutable resource, or resume its owner-scoped upload.
    ///
    /// # Errors
    /// Rejects invalid metadata, endpoint, host response or transport failures.
    pub async fn prepare_resource(
        &self,
        endpoint: &Url,
        request: &PrepareResource,
    ) -> Result<TransferProgress, ClientError> {
        validate_resource(&request.resource).map_err(ClientError::InvalidMutation)?;
        if request.resource.length > MAX_RESOURCE_BYTES {
            return Err(ClientError::InvalidResponseBody);
        }
        let url = sync_url(endpoint, "/v1/resources/prepare")?;
        let response = send_sync_request(
            self.http
                .post(url)
                .bearer_auth(&self.bearer_token)
                .header("x-echo-binding", binding_header(request.binding)?)
                .json(request),
        )
        .await?;
        let progress = resource_progress(response).await?;
        validate_transfer_progress(&progress, &request.resource)?;
        Ok(progress)
    }

    /// Upload one fixed-size chunk with an independent BLAKE3 digest.
    ///
    /// # Errors
    /// Rejects invalid chunks and mismatching upload acknowledgements.
    pub async fn upload_resource_chunk(
        &self,
        endpoint: &Url,
        binding: echo_core::domain::sync::SyncBinding,
        progress: &TransferProgress,
        index: u32,
        bytes: Vec<u8>,
    ) -> Result<TransferProgress, ClientError> {
        validate_transfer_progress(progress, &progress.resource)?;
        let offset = u64::from(index) * crate::protocol::MAX_RESOURCE_CHUNK_BYTES as u64;
        let expected = progress
            .resource
            .length
            .saturating_sub(offset)
            .min(crate::protocol::MAX_RESOURCE_CHUNK_BYTES as u64);
        if bytes.is_empty() || offset >= progress.resource.length || bytes.len() as u64 != expected
        {
            return Err(ClientError::InvalidResponseBody);
        }
        let hash = blake3::hash(&bytes).to_hex().to_string();
        let url = sync_url(
            endpoint,
            &format!("/v1/resources/{}/chunks/{index}", progress.upload_id),
        )?;
        let response = send_sync_request(
            self.http
                .put(url)
                .bearer_auth(&self.bearer_token)
                .header("x-echo-binding", binding_header(binding)?)
                .header("x-echo-chunk-hash", hash)
                .body(bytes),
        )
        .await?;
        let updated = resource_progress(response).await?;
        validate_transfer_progress(&updated, &progress.resource)?;
        if updated.upload_id != progress.upload_id
            || (!updated.complete && !updated.confirmed_chunks.contains(&index))
        {
            return Err(ClientError::InvalidResponseBody);
        }
        Ok(updated)
    }

    /// Publish an upload only after the host verifies the full content digest.
    ///
    /// # Errors
    /// Reports rejected incomplete uploads or malformed acknowledgements.
    pub async fn complete_resource(
        &self,
        endpoint: &Url,
        binding: echo_core::domain::sync::SyncBinding,
        progress: &TransferProgress,
    ) -> Result<TransferProgress, ClientError> {
        validate_transfer_progress(progress, &progress.resource)?;
        let url = sync_url(
            endpoint,
            &format!("/v1/resources/{}/complete", progress.upload_id),
        )?;
        let response = send_sync_request(
            self.http
                .post(url)
                .bearer_auth(&self.bearer_token)
                .header("x-echo-binding", binding_header(binding)?),
        )
        .await?;
        let updated = resource_progress(response).await?;
        validate_transfer_progress(&updated, &progress.resource)?;
        if updated.upload_id != progress.upload_id || !updated.complete {
            return Err(ClientError::InvalidResponseBody);
        }
        Ok(updated)
    }

    /// Fetch a bounded byte range, verifying its content version and chunk hash.
    ///
    /// # Errors
    /// Rejects inconsistent ranges, oversized bodies or digest mismatches.
    pub async fn download_resource_chunk(
        &self,
        endpoint: &Url,
        binding: echo_core::domain::sync::SyncBinding,
        resource: &crate::protocol::ResourceRefDto,
        index: u32,
    ) -> Result<Vec<u8>, ClientError> {
        validate_resource(resource).map_err(ClientError::InvalidMutation)?;
        if resource.length > MAX_RESOURCE_BYTES {
            return Err(ClientError::InvalidResponseBody);
        }
        let offset = u64::from(index) * crate::protocol::MAX_RESOURCE_CHUNK_BYTES as u64;
        let length = resource
            .length
            .saturating_sub(offset)
            .min(crate::protocol::MAX_RESOURCE_CHUNK_BYTES as u64);
        if length == 0 {
            return Err(ClientError::InvalidResponseBody);
        }
        let url = sync_url(
            endpoint,
            &format!("/v1/resources/{}", resource.content_hash),
        )?;
        let mut response = send_sync_request(
            self.http
                .get(url)
                .bearer_auth(&self.bearer_token)
                .header("x-echo-binding", binding_header(binding)?)
                .header("if-match", format!("\"{}\"", resource.content_hash))
                .header("range", format!("bytes={offset}-{}", offset + length - 1)),
        )
        .await?;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(host_rejected(response).await);
        }
        let expected_range = format!("bytes {offset}-{}/{}", offset + length - 1, resource.length);
        let expected_etag = format!("\"{}\"", resource.content_hash);
        if response
            .headers()
            .get("content-range")
            .and_then(|value| value.to_str().ok())
            != Some(expected_range.as_str())
            || response
                .headers()
                .get("etag")
                .and_then(|value| value.to_str().ok())
                != Some(expected_etag.as_str())
            || response.content_length().is_some_and(|size| size != length)
        {
            return Err(ClientError::InvalidResponseBody);
        }
        let chunk_hash = response
            .headers()
            .get("x-echo-chunk-hash")
            .and_then(|value| value.to_str().ok())
            .ok_or(ClientError::InvalidResponseBody)?
            .to_owned();
        let bounded_length =
            usize::try_from(length).map_err(|_| ClientError::InvalidResponseBody)?;
        let mut bytes = Vec::with_capacity(bounded_length);
        while let Some(chunk) = response.chunk().await.map_err(ClientError::Transport)? {
            if bytes.len().saturating_add(chunk.len()) > bounded_length {
                return Err(ClientError::InvalidResponseBody);
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() != bounded_length || blake3::hash(&bytes).to_hex().as_str() != chunk_hash {
            return Err(ClientError::InvalidResponseBody);
        }
        Ok(bytes)
    }

    /// Apply a verified host page through Core's no-outbox replica boundary.
    ///
    /// The supplied peer identity must be the already authenticated host for
    /// this binding; Core atomically persists the page and its cursor.
    ///
    /// # Errors
    /// Rejects invalid commit pages or propagates failures from local apply.
    pub fn apply_commit_page(
        page: &CommitPageDto,
        peer_device_id: DeviceId,
        local_apply: &dyn RemoteApplyPort,
    ) -> Result<AppliedRemoteCursor, ClientError> {
        apply_commit_page(page, peer_device_id, local_apply)
    }

    /// Apply one verified immutable snapshot page to an empty replica.
    ///
    /// Pages are durably staged by Core and become visible only with the final
    /// page, which advances the peer cursor to the frozen checkpoint.
    ///
    /// # Errors
    /// Rejects malformed pages or propagates an atomic Core staging failure.
    pub fn apply_snapshot_page(
        page: &SnapshotPageDto,
        peer_device_id: DeviceId,
        local_apply: &dyn ReplicaSnapshotApplyPort,
    ) -> Result<AppliedSnapshotPage, ClientError> {
        apply_snapshot_page(page, peer_device_id, local_apply)
    }
}

fn decode_batch_ack(
    body: &[u8],
    mutations: &[MutationDto],
    anchor: Option<PushAnchor>,
) -> Result<BatchAckDto, ClientError> {
    let response = match serde_json::from_slice::<BatchAckDto>(body) {
        Ok(envelope) => envelope,
        Err(_) => BatchAckDto {
            acks: serde_json::from_slice(body).map_err(|_| ClientError::InvalidResponseBody)?,
            page: None,
            more: false,
        },
    };
    if let Some(page) = &response.page {
        if let Some(anchor) = anchor {
            let checkpoint = anchor.checkpoint;
            if page.binding != checkpoint.binding || page.entries.len() > anchor.limit {
                return Err(ClientError::InvalidCommitChain);
            }
            validate_commit_page(page, checkpoint.sequence.as_u64(), checkpoint.digest)?;
        } else if !page.entries.is_empty() {
            return Err(ClientError::InvalidCommitChain);
        }
    }
    validate_batch_acks(&response.acks, mutations)?;
    Ok(response)
}

fn validate_batch_acks(acks: &[MutationAck], mutations: &[MutationDto]) -> Result<(), ClientError> {
    let Some((last, preceding)) = acks.split_last() else {
        return Err(ClientError::InvalidResponseBody);
    };
    if acks.len() > mutations.len()
        || (acks.len() < mutations.len() && last.confirmation.checkpoint.is_some())
        || preceding
            .iter()
            .any(|ack| ack.confirmation.checkpoint.is_none())
    {
        return Err(ClientError::InvalidResponseBody);
    }
    for (ack, mutation) in acks.iter().zip(mutations) {
        validate_mutation_ack(ack, mutation)?;
    }
    Ok(())
}

fn sync_url(endpoint: &Url, path: &str) -> Result<Url, ClientError> {
    if !valid_endpoint(endpoint) {
        return Err(ClientError::InvalidEndpoint);
    }
    let mut url = endpoint.clone();
    url.set_path(&format!("{}{path}", endpoint.path().trim_end_matches('/')));
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

fn binding_header(binding: SyncBinding) -> Result<String, ClientError> {
    serde_json::to_string(&binding).map_err(|_| ClientError::InvalidResponseBody)
}

// Sync operations carry stable mutation IDs, snapshot tokens or chunk identities.
// Retry explicit throttling only; pairing and transport failures are not replayed.
async fn send_replayable_request(
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, ClientError> {
    let retry = request
        .try_clone()
        .ok_or(ClientError::InvalidResponseBody)?;
    match send_sync_request(request).await {
        Err(ClientError::Transport(error))
            if error.is_request() && !error.is_connect() && !error.is_timeout() =>
        {
            // A stale pooled connection can close just as a peer resumes from
            // local disk work. GETs and identity-keyed mutations can be replayed.
            send_sync_request(retry).await
        }
        result => result,
    }
}

async fn send_sync_request(
    request: reqwest::RequestBuilder,
) -> Result<reqwest::Response, ClientError> {
    send_sync_request_with_delay(request, Duration::from_secs(60)).await
}

async fn send_sync_request_with_delay(
    request: reqwest::RequestBuilder,
    delay: Duration,
) -> Result<reqwest::Response, ClientError> {
    let request = request.header(crate::protocol::SESSION_PROTOCOL_HEADER, PROTOCOL_VERSION);
    for attempt in 0..=2 {
        let next = request
            .try_clone()
            .ok_or(ClientError::InvalidResponseBody)?;
        let response = next.send().await.map_err(ClientError::Transport)?;
        if response.status() != reqwest::StatusCode::TOO_MANY_REQUESTS || attempt == 2 {
            return Ok(response);
        }
        // The host uses a fixed 60-second device window. Dropping the enclosing
        // sync future on pause/stop also cancels this asynchronous wait.
        drop(response);
        tokio::time::sleep(delay).await;
    }
    unreachable!("bounded request retries always return a response")
}

#[cfg(all(test, feature = "server"))]
mod throttling_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[tokio::test]
    async fn throttled_sync_replays_identical_body_and_bounds_retries() {
        for (failures, failure_status, expected_attempts, final_status) in [
            (1, StatusCode::TOO_MANY_REQUESTS, 2, StatusCode::OK),
            (
                5,
                StatusCode::TOO_MANY_REQUESTS,
                3,
                StatusCode::TOO_MANY_REQUESTS,
            ),
            (1, StatusCode::FORBIDDEN, 1, StatusCode::FORBIDDEN),
        ] {
            let bodies = Arc::new(Mutex::new(Vec::new()));
            let received = Arc::clone(&bodies);
            let app = axum::Router::new().route(
                "/",
                axum::routing::post(move |body: String| {
                    let received = Arc::clone(&received);
                    async move {
                        let mut bodies = received.lock().unwrap();
                        bodies.push(body);
                        if bodies.len() <= failures {
                            failure_status
                        } else {
                            StatusCode::OK
                        }
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let response = send_sync_request_with_delay(
                Client::new()
                    .post(format!("http://{address}/"))
                    .body("frozen-mutation-and-chunk"),
                Duration::from_millis(1),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), final_status);
            assert_eq!(
                *bodies.lock().unwrap(),
                vec!["frozen-mutation-and-chunk"; expected_attempts]
            );
            server.abort();
        }
    }
}

async fn resource_progress(response: reqwest::Response) -> Result<TransferProgress, ClientError> {
    if !response.status().is_success() {
        return Err(host_rejected(response).await);
    }
    read_bounded_json(response).await
}

pub(super) async fn host_rejected(response: reqwest::Response) -> ClientError {
    read_host_rejection(response).await.0
}

async fn read_host_rejection(response: reqwest::Response) -> (ClientError, bool) {
    #[derive(serde::Deserialize)]
    struct ErrorBody {
        error: String,
    }
    let status = response.status();
    let bytes = read_bounded_body(response).await;
    let empty = bytes.as_ref().is_ok_and(Vec::is_empty);
    let error = match bytes
        .ok()
        .and_then(|body| serde_json::from_slice::<ErrorBody>(&body).ok())
    {
        Some(body)
            if !body.error.is_empty()
                && body.error.len() <= 96
                && body.error.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                }) =>
        {
            ClientError::HostRejectedCode(status, body.error)
        }
        _ => ClientError::HostRejected(status),
    };
    (error, empty)
}
