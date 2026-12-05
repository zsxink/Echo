//! Bounded HTTP API for host mutation confirmation.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use echo_core::application::ports::{
    HostCommitLedgerPort, HostPeerAuthorizationPort, HostSnapshotPort, HostSnapshotRecord,
    PublicationCheckpointPort, PublishedCommit,
};
use echo_core::domain::sync::{DeviceId, SyncBinding};
use hyper_util::rt::TokioIo;
use hyper_util::rt::TokioTimer;
use hyper_util::service::TowerToHyperService;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_rustls::TlsAcceptor;

mod commit_routes;
use commit_routes::pull_commits;

mod mutation_routes;
use mutation_routes::{submit_mutation, submit_mutation_batch};

mod resource_routes;
use resource_routes::{complete_resource, download_resource, prepare_resource, upload_chunk};

use crate::pairing::{
    PairingBootstrapResponse, PairingClaimDto, PairingCodeRequest, PairingConfirmationDto,
    PairingError, PairingGrantDto, PairingInvitation, PairingPort, PairingRegistry,
    PendingPairingRequest,
};

use crate::protocol::{
    validate_resource, validate_snapshot_page, CheckpointDto, CommitDto, MemberAliasDto,
    MutationDto, ProtocolError, ResourceRefDto, SnapshotObjectDto, SnapshotPageDto, SongAliasDto,
    TypedAliasDto, MAX_COMMIT_BYTES, MAX_COMMIT_WAIT_MS, MAX_MUTATION_BYTES, MAX_PAGE_SIZE,
    MAX_SYNC_PAGE_BYTES, PROTOCOL_VERSION,
};
use crate::resource_transfer::{
    PrepareResource, ResourceTransferPort, TransferError, MAX_RESOURCE_BYTES,
};

type PeerCredentialHashes = Arc<Mutex<Vec<(DeviceId, [u8; 32])>>>;

#[derive(Clone)]
pub struct HostApiState {
    binding: SyncBinding,
    active: Arc<AtomicBool>,
    peer_credentials: PeerCredentialHashes,
    pairing: Option<(Arc<PairingRegistry>, Arc<dyn PairingPort>)>,
    pairing_window: Arc<Mutex<(Instant, u16)>>,
    pairing_approvals: Arc<Mutex<()>>,
    request_windows: Arc<Mutex<HashMap<DeviceId, (Instant, u16)>>>,
    mutation_batch_windows: Arc<Mutex<HashMap<DeviceId, (Instant, u16)>>>,
    /// Resource chunks are sized in bytes, not requests, so they are budgeted
    /// apart from the control traffic. Sharing one window meant a bulk upload
    /// could spend the whole allowance and answer the peer's long-poll with
    /// 429 for the rest of the minute.
    resource_windows: Arc<Mutex<HashMap<DeviceId, (Instant, u16)>>>,
    page_reader: Option<Arc<dyn echo_core::application::ports::HostCommitPageReader>>,
    batch_ledger: Option<Arc<dyn echo_core::application::ports::HostBatchConfirmationPort>>,
    ledger: Arc<dyn HostCommitLedgerPort>,
    checkpoint: Arc<dyn PublicationCheckpointPort>,
    authorization: Option<Arc<dyn HostPeerAuthorizationPort>>,
    snapshots: Option<Arc<dyn HostSnapshotPort>>,
    resources: Option<Arc<dyn ResourceTransferPort>>,
    /// Host wall clock in Unix milliseconds. Injected so tests can pin `now`
    /// and assert the `changed_at_ms` clamp exactly.
    now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// Broadcast after a publication transaction commits and after any change
    /// that must end a held page (revocation, unbind, epoch change, stop).
    /// `None` keeps the legacy periodic recheck.
    change_signal: Option<Arc<tokio::sync::watch::Sender<u64>>>,
}

/// Event-driven wake-up for held commit pages.
///
/// The counter is never read; only "it changed" matters. A subscriber created
/// before a read observes every publication that commits after it, so no
/// notification can be lost between a recheck and the wait.
pub type HostChangeSignal = tokio::sync::watch::Sender<u64>;

/// Create a change signal and its first subscriber value.
#[must_use]
pub fn host_change_signal() -> Arc<HostChangeSignal> {
    let (sender, _receiver) = tokio::sync::watch::channel(0u64);
    Arc::new(sender)
}

impl HostApiState {
    /// Build host state from the binding, authorized peers, and commit ports.
    ///
    /// # Errors
    /// Rejects short tokens, duplicate devices or tokens, and more than 32 peers.
    pub fn new(
        binding: SyncBinding,
        peer_credentials: Vec<PeerCredential>,
        ledger: Arc<dyn HostCommitLedgerPort>,
        checkpoint: Arc<dyn PublicationCheckpointPort>,
    ) -> Result<Self, CredentialConfigError> {
        let mut credentials = Vec::with_capacity(peer_credentials.len());
        for credential in peer_credentials {
            if credential.bearer_token.len() < 32 {
                return Err(CredentialConfigError::TokenTooShort);
            }
            credentials.push((
                credential.device_id,
                *blake3::hash(&credential.bearer_token).as_bytes(),
            ));
        }
        if credentials.len() > 32 {
            return Err(CredentialConfigError::TooManyDevices);
        }
        if credentials
            .iter()
            .enumerate()
            .any(|(index, (device, token_hash))| {
                credentials[..index]
                    .iter()
                    .any(|(prior_device, prior_hash)| {
                        prior_device == device || prior_hash == token_hash
                    })
            })
        {
            return Err(CredentialConfigError::DuplicateDeviceOrToken);
        }
        Ok(Self {
            binding,
            active: Arc::new(AtomicBool::new(true)),
            peer_credentials: Arc::new(Mutex::new(credentials)),
            pairing: None,
            pairing_window: Arc::new(Mutex::new((Instant::now(), 0))),
            pairing_approvals: Arc::new(Mutex::new(())),
            request_windows: Arc::new(Mutex::new(HashMap::new())),
            mutation_batch_windows: Arc::new(Mutex::new(HashMap::new())),
            resource_windows: Arc::new(Mutex::new(HashMap::new())),
            page_reader: None,
            batch_ledger: None,
            ledger,
            checkpoint,
            authorization: None,
            snapshots: None,
            resources: None,
            now_ms: Arc::new(system_now_ms),
            change_signal: None,
        })
    }

    /// Deliver held commit pages by event instead of by periodic recheck.
    ///
    /// The caller MUST broadcast only after the publication transaction has
    /// committed: an early broadcast wakes a hold that then reads the old page
    /// and returns it empty, which a peer reads as "this host does not hold".
    #[must_use]
    pub fn with_change_signal(mut self, signal: Arc<HostChangeSignal>) -> Self {
        self.change_signal = Some(signal);
        self
    }

    /// Broadcast a change. Callers: both publication paths, and every state
    /// change that must terminate a held page.
    pub fn notify_change(&self) {
        if let Some(signal) = self.change_signal.as_ref() {
            signal.send_modify(|version| *version = version.wrapping_add(1));
        }
    }

    /// Subscribe before reading a page so a publication that commits during the
    /// read is still observed.
    #[must_use]
    pub fn subscribe_change(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.change_signal.as_ref().map(|signal| signal.subscribe())
    }

    /// Bound persisted commit reads by the wire page budget.
    #[must_use]
    pub fn with_page_reader(
        mut self,
        reader: Arc<dyn echo_core::application::ports::HostCommitPageReader>,
    ) -> Self {
        self.page_reader = Some(reader);
        self
    }

    /// Enable transactional confirmation of fresh peer mutations.
    #[must_use]
    pub fn with_batch_ledger(
        mut self,
        ledger: Arc<dyn echo_core::application::ports::HostBatchConfirmationPort>,
    ) -> Self {
        self.batch_ledger = Some(ledger);
        self
    }

    /// Replace the host wall clock. Only tests need this; the default reads
    /// `SystemTime::now`.
    #[must_use]
    pub fn with_clock(mut self, now_ms: Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        self.now_ms = now_ms;
        self
    }

    /// Upper bound on how far ahead of the host a peer's edit time may claim
    /// to be. Five minutes is far beyond ordinary NTP drift; a larger claim is
    /// clamped so a device with a broken clock cannot outrank every later edit.
    pub const MAX_CLOCK_SKEW_MS: u64 = 300_000;

    /// The edit time used for arbitration: the peer's claim, clamped to
    /// `now + MAX_CLOCK_SKEW_MS`. `None` stays `None`.
    fn arbitrated_changed_at_ms(&self, changed_at_ms: Option<u64>) -> Option<u64> {
        let ceiling = (self.now_ms)().saturating_add(Self::MAX_CLOCK_SKEW_MS);
        changed_at_ms.map(|value| value.min(ceiling))
    }

    /// Require a live authorization lookup so revocation applies to an
    /// already-running server and its existing authenticated connections.
    #[must_use]
    pub fn with_authorization(mut self, authorization: Arc<dyn HostPeerAuthorizationPort>) -> Self {
        self.authorization = Some(authorization);
        self
    }

    /// Enable short-code pairing backed by durable peer provisioning.
    #[must_use]
    pub fn with_pairing(
        mut self,
        registry: Arc<PairingRegistry>,
        port: Arc<dyn PairingPort>,
    ) -> Self {
        self.pairing = Some((registry, port));
        self
    }

    /// Create public pin material and a one-use invitation for trusted transfer.
    ///
    /// # Errors
    /// Rejects unavailable pairing, invalid lifetimes, or capacity.
    pub fn create_pairing_invitation(
        &self,
        host_device_id: DeviceId,
        certificate_der: Vec<u8>,
        ttl: Duration,
    ) -> Result<PairingInvitation, PairingError> {
        if !self.active.load(Ordering::Acquire) {
            return Err(PairingError::Unavailable);
        }
        let (registry, port) = self.pairing.as_ref().ok_or(PairingError::Unavailable)?;
        registry.cleanup_expired(port.as_ref())?;
        registry.create_invitation(host_device_id, certificate_der, ttl)
    }

    /// Answer the first PAKE round of a short-code pairing.
    ///
    /// Returns the host's handshake message, its confirmation MAC, and the
    /// certificate proof — but no credential. The device must prove possession
    /// of the code in [`Self::confirm_pairing`] before anything is granted.
    ///
    /// # Errors
    /// Rejects an incompatible wire protocol version, unavailable pairing, an
    /// absent or expired invitation, malformed handshake messages, the peer
    /// credential capacity limit, and unusable OS entropy.
    pub fn begin_pairing(
        &self,
        request: &PairingCodeRequest,
    ) -> Result<PairingBootstrapResponse, PairingError> {
        if request.protocol_version != PROTOCOL_VERSION {
            return Err(PairingError::UnsupportedVersion);
        }
        let (registry, _port) = self.pairing.as_ref().ok_or(PairingError::Unavailable)?;
        registry.request_with_pake(request)
    }

    /// Verify the device's confirmation MAC, then provision the peer and
    /// return its certificate pin and bearer.
    ///
    /// # Errors
    /// Rejects an incompatible wire protocol version, a confirmation that does
    /// not prove possession of the code, an expired or already-spent
    /// invitation, the peer credential capacity limit, and any provisioning
    /// failure.
    pub fn confirm_pairing(
        &self,
        confirmation: &PairingConfirmationDto,
    ) -> Result<PairingGrantDto, PairingError> {
        if confirmation.protocol_version != PROTOCOL_VERSION {
            return Err(PairingError::UnsupportedVersion);
        }
        let (registry, port) = self.pairing.as_ref().ok_or(PairingError::Unavailable)?;
        registry.confirm(confirmation)?;
        self.approve_pairing_request(&confirmation.request_id)?;
        registry.claim(
            &PairingClaimDto {
                binding: confirmation.binding,
                request_id: confirmation.request_id.clone(),
                device_id: confirmation.device_id,
                claim_secret: confirmation.claim_secret.clone(),
            },
            port.as_ref(),
        )
    }

    /// Return metadata for requests awaiting explicit host approval.
    ///
    /// # Errors
    /// Rejects unavailable pairing or registry failures.
    pub fn pending_pairing_requests(&self) -> Result<Vec<PendingPairingRequest>, PairingError> {
        if !self.active.load(Ordering::Acquire) {
            return Err(PairingError::Unavailable);
        }
        let (registry, port) = self.pairing.as_ref().ok_or(PairingError::Unavailable)?;
        registry.cleanup_expired(port.as_ref())?;
        registry.pending_requests()
    }

    /// Durably approve then activate a peer in every clone of this running host.
    ///
    /// # Errors
    /// Fails closed for unavailable provisioning, expired requests, or conflicts.
    pub fn approve_pairing_request(&self, request_id: &str) -> Result<(), PairingError> {
        if !self.active.load(Ordering::Acquire) {
            return Err(PairingError::Unavailable);
        }
        let (registry, port) = self.pairing.as_ref().ok_or(PairingError::Unavailable)?;
        let _approval = self
            .pairing_approvals
            .lock()
            .map_err(|_| PairingError::Unavailable)?;
        let authorization = self
            .authorization
            .as_ref()
            .ok_or_else(|| pairing_provisioning_failure("authorization_port_missing"))?;
        registry.cleanup_expired(port.as_ref())?;
        {
            let mut credentials = self
                .peer_credentials
                .lock()
                .map_err(|_| PairingError::Unavailable)?;
            let mut active = Vec::new();
            for credential in credentials.iter().copied() {
                if authorization
                    .peer_is_authorized(self.binding, credential.0)
                    .map_err(|_| pairing_provisioning_failure("authorization_lookup"))?
                {
                    active.push(credential);
                }
            }
            *credentials = active;
        }
        let request = registry
            .pending_requests()?
            .into_iter()
            .find(|request| request.request_id == request_id)
            .ok_or(PairingError::Unavailable)?;
        let had_active_credential = {
            let credentials = self
                .peer_credentials
                .lock()
                .map_err(|_| PairingError::Unavailable)?;
            let device_already_active = credentials
                .iter()
                .any(|(device, _)| *device == request.device_id);
            if !device_already_active && credentials.len() >= 32 {
                return Err(PairingError::Capacity);
            }
            drop(credentials);
            device_already_active
        };
        let result = registry.approve(request_id, port.as_ref(), |grant| {
            if !self.active.load(Ordering::Acquire) {
                return Err(PairingError::Unavailable);
            }
            if grant.binding != self.binding {
                return Err(PairingError::InvalidRequest);
            }
            if !authorization
                .peer_is_authorized(self.binding, grant.device_id)
                .map_err(|_| pairing_provisioning_failure("authorization_activation_lookup"))?
            {
                return Err(pairing_provisioning_failure(
                    "authorization_activation_rejected",
                ));
            }
            let hash = *blake3::hash(grant.bearer_token.as_bytes()).as_bytes();
            let mut credentials = self
                .peer_credentials
                .lock()
                .map_err(|_| PairingError::Unavailable)?;
            if let Some((_, active_hash)) = credentials
                .iter()
                .find(|(device, _)| *device == grant.device_id)
            {
                if *active_hash == hash {
                    // Retried pairing reuses the same durable grant and is
                    // idempotent for the live authentication set.
                    return Ok(());
                }
                return Err(pairing_provisioning_failure("duplicate_active_credential"));
            }
            if credentials.iter().any(|(_, token)| *token == hash) {
                return Err(pairing_provisioning_failure("duplicate_active_credential"));
            }
            if credentials.len() >= 32 {
                return Err(PairingError::Capacity);
            }
            credentials.push((grant.device_id, hash));
            drop(credentials);
            Ok(())
        });
        if result.is_err() && !had_active_credential {
            self.peer_credentials
                .lock()
                .map_err(|_| PairingError::Unavailable)?
                .retain(|(device, _)| *device != request.device_id);
        }
        result
    }

    /// Reject a request through the local host UI.
    ///
    /// # Errors
    /// Rejects unavailable pairing or non-pending requests.
    pub fn deny_pairing_request(&self, request_id: &str) -> Result<(), PairingError> {
        self.pairing
            .as_ref()
            .ok_or(PairingError::Unavailable)?
            .0
            .deny(request_id)
    }

    /// Invalidate unfinished enrollments before stopping this host/root.
    ///
    /// # Errors
    /// Reports a failure to remove the exact unclaimed approval generation.
    pub fn cancel_pairing_requests(&self) -> Result<(), PairingError> {
        self.active.store(false, Ordering::Release);
        self.notify_change();
        let Some((registry, port)) = self.pairing.as_ref() else {
            return Ok(());
        };
        registry.cancel_all(port.as_ref())
    }

    fn authenticated_device(&self, headers: &HeaderMap) -> Option<DeviceId> {
        let credentials = self.peer_credentials.lock().ok()?;
        authenticated_device(headers, &credentials)
    }

    /// Enable immutable snapshot enrollment endpoints.
    #[must_use]
    pub fn with_snapshots(mut self, snapshots: Arc<dyn HostSnapshotPort>) -> Self {
        self.snapshots = Some(snapshots);
        self
    }
    /// Enable durable immutable resource upload and download endpoints.
    #[must_use]
    pub fn with_resources(mut self, resources: Arc<dyn ResourceTransferPort>) -> Self {
        self.resources = Some(resources);
        self
    }
}

fn pairing_provisioning_failure(stage: &'static str) -> PairingError {
    tracing::warn!(target: "echo_sync::pairing", stage, "LAN pairing provisioning failed");
    PairingError::ProvisioningUnavailable
}

pub struct PeerCredential {
    pub device_id: DeviceId,
    pub bearer_token: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialConfigError {
    TokenTooShort,
    DuplicateDeviceOrToken,
    TooManyDevices,
}

impl std::fmt::Display for CredentialConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for CredentialConfigError {}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
struct ErrorBody {
    error: &'static str,
}

/// Build the host API. The router rejects unbounded request bodies and never
/// exposes transport or database implementation types in its responses.
pub fn host_router(state: HostApiState) -> Router {
    Router::new()
        .route("/v1/health", get(health))
        .route(
            "/v1/pairing/requests",
            post(request_pairing).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route(
            "/v1/pairing/confirmations",
            post(confirm_pairing).layer(DefaultBodyLimit::max(8 * 1024)),
        )
        .route("/v1/mutations", post(submit_mutation))
        .route(
            "/v1/mutations/batch",
            post(submit_mutation_batch).layer(DefaultBodyLimit::max(
                crate::protocol::MAX_MUTATION_BATCH_BYTES,
            )),
        )
        .route("/v1/commits", get(pull_commits))
        .route(
            "/v1/snapshots",
            get(pull_snapshot_page).post(begin_snapshot),
        )
        .route("/v1/resources/prepare", post(prepare_resource))
        .route("/v1/resources/{upload}/complete", post(complete_resource))
        .route(
            "/v1/resources/{upload}/chunks/{index}",
            axum::routing::put(upload_chunk).layer(DefaultBodyLimit::max(
                crate::protocol::MAX_RESOURCE_CHUNK_BYTES,
            )),
        )
        .route("/v1/resources/{hash}", get(download_resource))
        .layer(DefaultBodyLimit::max(MAX_MUTATION_BYTES))
        .with_state(state)
}

/// Build a TLS 1.3-only server configuration for the provisioned peer cert.
///
/// # Errors
/// Propagates invalid certificate chains, private keys, or key mismatches.
pub fn tls13_server_config(
    certificate_chain: Vec<CertificateDer<'static>>,
    private_key: PrivateKeyDer<'static>,
) -> Result<rustls::ServerConfig, rustls::Error> {
    let mut config =
        rustls::ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
            .with_no_client_auth()
            .with_single_cert(certificate_chain, private_key)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Upper bound on one TCP connection's whole lifetime.
///
/// This is a guard against leaked half-open sockets, **not** a request
/// deadline. HTTP/1.1 keep-alive lets a healthy replica reuse a single
/// connection across many sync rounds (watch, pull, ack, chunk transfer), so a
/// short value here disconnects an idle-but-healthy peer and surfaces to it as
/// a transport failure. Every individual request is bounded by its handler
/// (a watch is at most 30s, a resource chunk is at most 4 MiB), and slow or
/// silent peers are bounded by [`HEADER_READ_TIMEOUT`] instead.
const CONNECTION_LIFETIME: Duration = Duration::from_secs(3_300);

/// Reap peers that complete the TLS handshake and then stop sending request
/// bytes. This, not the connection lifetime, is the slowloris bound.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);

/// Serve the router over TLS 1.3. At most 64 TLS connections can be active;
/// excess sockets are dropped before a handshake allocates connection state.
///
/// # Errors
/// Propagates errors accepting connections from the listener.
pub async fn serve_tls(
    listener: TcpListener,
    config: rustls::ServerConfig,
    router: Router,
) -> std::io::Result<()> {
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let connections = Arc::new(Semaphore::new(64));
    loop {
        let (socket, _) = listener.accept().await?;
        let Ok(permit) = Arc::clone(&connections).try_acquire_owned() else {
            drop(socket);
            continue;
        };
        let acceptor = acceptor.clone();
        let router = router.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let Ok(Ok(stream)) =
                tokio::time::timeout(Duration::from_secs(5), acceptor.accept(socket)).await
            else {
                return;
            };
            let service = TowerToHyperService::new(router);
            let connection = hyper::server::conn::http1::Builder::new()
                .header_read_timeout(HEADER_READ_TIMEOUT)
                .timer(TokioTimer::new())
                .serve_connection(TokioIo::new(stream), service);
            let _ = tokio::time::timeout(CONNECTION_LIFETIME, connection).await;
        });
    }
}

async fn health() -> &'static str {
    "echo-lan-sync-v1"
}

fn allow_pairing_request(state: &HostApiState) -> bool {
    if !state.active.load(Ordering::Acquire) {
        return false;
    }
    let Ok(mut window) = state.pairing_window.lock() else {
        return false;
    };
    if window.0.elapsed() >= Duration::from_secs(60) {
        *window = (Instant::now(), 0);
    }
    if window.1 >= 12 {
        return false;
    }
    window.1 += 1;
    true
}

async fn request_pairing(
    State(state): State<HostApiState>,
    Json(request): Json<PairingCodeRequest>,
) -> Response<Body> {
    if !allow_pairing_request(&state) {
        return api_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    if state.pairing.is_none() {
        return api_error(StatusCode::NOT_FOUND, "pairing_unavailable");
    }
    let result = tokio::task::spawn_blocking(move || state.begin_pairing(&request)).await;
    match result {
        Ok(Ok(pairing)) => (
            StatusCode::OK,
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(pairing),
        )
            .into_response(),
        Ok(Err(error)) => pairing_error(error),
        Err(_) => api_error(StatusCode::SERVICE_UNAVAILABLE, "pairing_unavailable"),
    }
}

async fn confirm_pairing(
    State(state): State<HostApiState>,
    Json(request): Json<PairingConfirmationDto>,
) -> Response<Body> {
    if !allow_pairing_request(&state) {
        return api_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    if state.pairing.is_none() {
        return api_error(StatusCode::NOT_FOUND, "pairing_unavailable");
    }
    let result = tokio::task::spawn_blocking(move || state.confirm_pairing(&request)).await;
    match result {
        Ok(Ok(grant)) => (
            StatusCode::OK,
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(grant),
        )
            .into_response(),
        Ok(Err(error)) => pairing_error(error),
        Err(_) => api_error(StatusCode::SERVICE_UNAVAILABLE, "pairing_unavailable"),
    }
}

fn pairing_error(error: PairingError) -> Response<Body> {
    match error {
        PairingError::InvalidRequest => {
            api_error(StatusCode::BAD_REQUEST, "invalid_pairing_request")
        }
        PairingError::Pending => api_error(StatusCode::CONFLICT, "approval_pending"),
        PairingError::Capacity => api_error(StatusCode::TOO_MANY_REQUESTS, "pairing_capacity"),
        PairingError::Unavailable => api_error(StatusCode::NOT_FOUND, "pairing_unavailable"),
        PairingError::ProtocolMismatch => {
            api_error(StatusCode::BAD_REQUEST, "pairing_protocol_mismatch")
        }
        PairingError::UnsupportedVersion => {
            api_error(StatusCode::BAD_REQUEST, "pairing_protocol_version")
        }
        PairingError::ProvisioningUnavailable => api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "pairing_provisioning_unavailable",
        ),
    }
}

#[derive(Deserialize)]
struct BeginSnapshotQuery {
    limit: usize,
}

async fn begin_snapshot(
    State(state): State<HostApiState>,
    headers: HeaderMap,
    Query(query): Query<BeginSnapshotQuery>,
) -> Response<Body> {
    let Some(device) = state.authenticated_device(&headers) else {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if !peer_is_currently_authorized(&state, device).await {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if !allow_request(&state, device) {
        return api_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    if query.limit == 0 || query.limit > MAX_PAGE_SIZE {
        return api_error(StatusCode::BAD_REQUEST, "invalid_page_size");
    }
    let Some(snapshots) = state.snapshots.as_ref().map(Arc::clone) else {
        return api_error(StatusCode::NOT_IMPLEMENTED, "snapshots_unavailable");
    };
    let binding = state.binding;
    match tokio::task::spawn_blocking(move || {
        snapshots.create_host_snapshot(binding, query.limit, 15 * 60 * 1000)
    })
    .await
    {
        Ok(Ok(session)) => {
            let response =
                snapshot_page_response(state.binding, session.token, 0, state.snapshots.clone())
                    .await;
            authorized_response(&state, device, response).await
        }
        Ok(Err(_)) => api_error(StatusCode::CONFLICT, "snapshot_unavailable"),
        Err(_) => api_error(StatusCode::SERVICE_UNAVAILABLE, "host_unavailable"),
    }
}

#[derive(Deserialize)]
struct SnapshotQuery {
    token: String,
    page: u32,
}

async fn pull_snapshot_page(
    State(state): State<HostApiState>,
    headers: HeaderMap,
    Query(query): Query<SnapshotQuery>,
) -> Response<Body> {
    let Some(device) = state.authenticated_device(&headers) else {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    };
    if !peer_is_currently_authorized(&state, device).await {
        return api_error(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if !allow_request(&state, device) {
        return api_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
    }
    if !valid_snapshot_token(&query.token) {
        return api_error(StatusCode::BAD_REQUEST, "invalid_snapshot_token");
    }
    let response = snapshot_page_response(
        state.binding,
        query.token,
        query.page,
        state.snapshots.clone(),
    )
    .await;
    authorized_response(&state, device, response).await
}

/// Recheck after blocking work before disclosing a bounded response. Bytes
/// already delivered cannot be recalled; accepted mutations remain durable.
async fn authorized_response(
    state: &HostApiState,
    device: DeviceId,
    response: Response<Body>,
) -> Response<Body> {
    if peer_is_currently_authorized(state, device).await {
        response
    } else {
        api_error(StatusCode::UNAUTHORIZED, "unauthorized")
    }
}

async fn peer_is_currently_authorized(state: &HostApiState, device: DeviceId) -> bool {
    if !state.active.load(Ordering::Acquire) {
        return false;
    }
    let Some(authorization) = state.authorization.as_ref().map(Arc::clone) else {
        return false;
    };
    let binding = state.binding;
    tokio::task::spawn_blocking(move || authorization.peer_is_authorized(binding, device))
        .await
        .is_ok_and(|result| result.unwrap_or(false))
}

async fn snapshot_page_response(
    binding: echo_core::domain::sync::SyncBinding,
    token: String,
    page_index: u32,
    snapshots: Option<Arc<dyn HostSnapshotPort>>,
) -> Response<Body> {
    let Some(snapshots) = snapshots else {
        return api_error(StatusCode::NOT_IMPLEMENTED, "snapshots_unavailable");
    };
    if !valid_snapshot_token(&token) {
        return api_error(StatusCode::CONFLICT, "snapshot_unavailable");
    }
    let result = tokio::task::spawn_blocking(move || {
        snapshots.host_snapshot_page(binding, &token, page_index)
    })
    .await;
    match result {
        Ok(Ok(page)) => {
            let mut objects = Vec::new();
            let mut aliases = Vec::new();
            for record in page.records {
                match record {
                    HostSnapshotRecord::Object {
                        candidate,
                        version,
                        resources: manifests,
                    } => {
                        objects.push(SnapshotObjectDto {
                            mutation: MutationDto {
                                resource_refs: candidate
                                    .resource_refs
                                    .iter()
                                    .map(crate::protocol::ResourceRefDto::from)
                                    .collect(),
                                protocol_version: PROTOCOL_VERSION,
                                binding,
                                origin_device_id: candidate.origin_device_id,
                                mutation_id: candidate.mutation_id,
                                origin_seq: candidate.origin_seq,
                                previous_mutation_id: candidate.previous_mutation_id,
                                object: candidate.object,
                                base_object_version: candidate.base_object_version,
                                changed_at_ms: None,
                                payload: candidate.payload,
                            },
                            version,
                            resources: manifests
                                .into_iter()
                                .map(|resource| ResourceRefDto {
                                    kind: resource.kind,
                                    content_hash: resource.digest.to_hex(),
                                    length: resource.length,
                                    media_type: resource.media_type,
                                    relative_path: resource.relative_path.as_str().to_owned(),
                                })
                                .collect(),
                        });
                    }
                    HostSnapshotRecord::SongAlias { alias, canonical } => {
                        aliases.push(TypedAliasDto::Song(SongAliasDto { alias, canonical }));
                    }
                    HostSnapshotRecord::PlaylistMemberAlias(alias) => {
                        aliases.push(TypedAliasDto::PlaylistMember(MemberAliasDto {
                            playlist_id: alias.playlist_id,
                            alias: alias.alias_member_id,
                            canonical: alias.canonical_member_id,
                        }));
                    }
                }
            }
            let dto = SnapshotPageDto {
                snapshot_token: page.session.token,
                checkpoint: CheckpointDto {
                    binding,
                    commit_seq: page.session.checkpoint.sequence,
                    digest: page.session.checkpoint.digest,
                },
                page_index: page.page_index,
                next_page_index: page.next_page_index,
                objects,
                aliases,
            };
            if validate_snapshot_page(&dto).is_err()
                || serde_json::to_vec(&dto).map_or(true, |body| body.len() > MAX_SYNC_PAGE_BYTES)
            {
                api_error(StatusCode::CONFLICT, "invalid_snapshot_page")
            } else {
                (StatusCode::OK, Json(dto)).into_response()
            }
        }
        Ok(Err(_)) => api_error(StatusCode::GONE, "snapshot_expired_or_unknown"),
        Err(_) => api_error(StatusCode::SERVICE_UNAVAILABLE, "host_unavailable"),
    }
}

fn valid_snapshot_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn parse_digest(value: &str) -> Result<[u8; 32], ProtocolError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(ProtocolError::InvalidResource);
    }
    let mut digest = [0; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
            .map_err(|_| ProtocolError::InvalidResource)?;
    }
    Ok(digest)
}

fn authenticated_device(headers: &HeaderMap, peers: &[(DeviceId, [u8; 32])]) -> Option<DeviceId> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|header| header.to_str().ok())?;
    let provided = value.strip_prefix("Bearer ")?;
    let digest = blake3::hash(provided.as_bytes());
    peers.iter().find_map(|(device, expected)| {
        constant_time_eq(digest.as_bytes(), expected).then_some(*device)
    })
}

/// Per-device request budgets, one window per traffic class.
///
/// Control traffic is timing-sensitive: a peer holds a long-poll and re-issues
/// it every budget (~25 s), so a minute of `429` there reads as an outage and
/// stops change discovery entirely. Resource traffic is throughput-bound: one
/// chunk carries `MAX_RESOURCE_CHUNK_BYTES`, so a request-counted allowance is
/// really a bandwidth cap and belongs in its own window.
const CONTROL_REQUESTS_PER_WINDOW: u16 = 120;
/// Each batch is capped at eight mutations. A full local outbox can drain
/// without consuming the slots needed for pulling updates or long-polling.
const MUTATION_BATCH_REQUESTS_PER_WINDOW: u16 = 120;
/// `900 * 4 MiB / 60 s` ≈ 60 MiB/s, above what the Wi-Fi links this feature
/// targets sustain, so the transport — not the limiter — is the constraint.
const RESOURCE_REQUESTS_PER_WINDOW: u16 = 900;
const REQUEST_WINDOW: Duration = Duration::from_secs(60);

fn allow_request(state: &HostApiState, device: DeviceId) -> bool {
    allow_request_in(&state.request_windows, device, CONTROL_REQUESTS_PER_WINDOW)
}

fn allow_mutation_batch_request(state: &HostApiState, device: DeviceId) -> bool {
    allow_request_in(
        &state.mutation_batch_windows,
        device,
        MUTATION_BATCH_REQUESTS_PER_WINDOW,
    )
}

fn allow_resource_request(state: &HostApiState, device: DeviceId) -> bool {
    allow_request_in(
        &state.resource_windows,
        device,
        RESOURCE_REQUESTS_PER_WINDOW,
    )
}

fn allow_request_in(
    windows: &Mutex<HashMap<DeviceId, (Instant, u16)>>,
    device: DeviceId,
    budget: u16,
) -> bool {
    let now = Instant::now();
    let Ok(mut windows) = windows.lock() else {
        return false;
    };
    let (started, count) = windows.entry(device).or_insert((now, 0));
    if now.duration_since(*started) >= REQUEST_WINDOW {
        *started = now;
        *count = 0;
    }
    if *count >= budget {
        return false;
    }
    *count += 1;
    true
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        difference |= usize::from(
            left.get(index).copied().unwrap_or(0) ^ right.get(index).copied().unwrap_or(0),
        );
    }
    difference == 0
}

/// Host wall clock in Unix milliseconds, saturating at `u64::MAX`.
fn system_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

fn api_error(status: StatusCode, error: &'static str) -> Response<Body> {
    let mut response = (status, Json(ErrorBody { error })).into_response();
    if status == StatusCode::UNAUTHORIZED {
        // The server uses HTTP/1.1: Hyper closes this connection after the
        // rejection, so revoked peers cannot retain an authenticated session.
        response.headers_mut().insert(
            axum::http::header::CONNECTION,
            axum::http::HeaderValue::from_static("close"),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_comparison_rejects_prefix_length_and_content_mismatches() {
        let token = b"0123456789abcdef0123456789abcdef";
        let device = DeviceId::new();
        let peers = [(device, *blake3::hash(token).as_bytes())];
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            "Bearer 0123456789abcdef0123456789abcdef".parse().unwrap(),
        );
        assert_eq!(authenticated_device(&headers, &peers), Some(device));
        headers.insert(
            "authorization",
            "Bearer 0123456789abcdef0123456789abcdeg".parse().unwrap(),
        );
        assert_eq!(authenticated_device(&headers, &peers), None);
        headers.insert(
            "authorization",
            "Basic 0123456789abcdef0123456789abcdef".parse().unwrap(),
        );
        assert_eq!(authenticated_device(&headers, &peers), None);
    }
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod contract_tests;
