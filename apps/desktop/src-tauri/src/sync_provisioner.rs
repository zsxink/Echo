//! Trusted native composition for opt-in library synchronization.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use echo_core::application::ports::{
    AppliedRemoteCursor, BatchConfirmationEntry, DeviceIdProvider, HostCommitLedgerPort,
    LibraryRepository, LocalSyncQueuePort, RemoteApplyPort, RemoteCommit, RemoteResourceTarget,
    ReplicaSnapshotApplyPort,
};
use echo_core::application::remote_resources::RemoteResourcePublishDeps;
use echo_core::application::scan::{ScanDeps, ScanSupervisor, StartScan};
use echo_core::application::sync::ConfirmHostMutationBatch;
use echo_core::domain::entities::{LibraryRoot, RootAvailability};
use echo_core::domain::ids::LibraryRootId;
use echo_core::domain::sync::{
    AuthorityId, CommitCheckpoint, DeviceId, Epoch, LibraryId, MutationCandidate, MutationId,
    ObjectKey, SharedResourceKind, SharedResourceManifest, SyncBinding,
};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_desktop::platform::sync_security::{
    OsSecureStore, SecretBytes, SecretHandle, SecurePublicationCheckpoint,
};
use echo_sync::client::{ClientError, LanClient};
use echo_sync::pairing::{
    PairingError, PairingGrantDto, PairingHostDescriptor, PairingPort, PairingRegistry,
    PendingPairingRequest,
};
#[cfg(test)]
use echo_sync::protocol::CommitPageDto;
use echo_sync::protocol::ResourceRefDto;
use echo_sync::protocol::MAX_RESOURCE_CHUNK_BYTES;
use echo_sync::resource_transfer::{FileResourceStore, PrepareResource, ResourceTransferPort};
use echo_sync::server::{tls13_server_config, HostApiState, PeerCredential};
use reqwest::Url;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};

#[path = "sync_provisioner/host_recovery.rs"]
mod host_recovery;
#[path = "sync_provisioner/pairing_store.rs"]
mod pairing_store;
#[path = "sync_provisioner/publication_notification.rs"]
pub mod publication_notification;
pub use publication_notification::PublicationNotification;
#[path = "sync_provisioner/saved_state.rs"]
mod saved_state;
use pairing_store::DurableHostPairing;
#[path = "sync_provisioner/remote_apply.rs"]
mod remote_apply;
#[allow(clippy::wildcard_imports)]
use remote_apply::*;
#[path = "sync_provisioner/enrollment.rs"]
mod enrollment;
use enrollment::prepare_enrollment_root;
#[cfg(test)]
use enrollment::{
    is_empty_enrollment_root, prepare_empty_enrollment_root, EMPTY_LIBRARY_STAGING_MARKER,
};
#[path = "sync_provisioner/publication_maintenance.rs"]
mod publication_maintenance;
#[path = "sync_provisioner/resource_publication.rs"]
mod resource_publication;
use resource_publication::{publish_remote_resource_batch, publish_remote_resource_set};
#[path = "sync_provisioner/host_lifecycle.rs"]
mod host_lifecycle;
#[path = "sync_provisioner/lazy_host_resources.rs"]
mod lazy_host_resources;
#[path = "sync_provisioner/peer_publication.rs"]
mod peer_publication;
#[path = "sync_provisioner/peer_sync.rs"]
mod peer_sync;
#[path = "sync_provisioner/progress.rs"]
mod progress;
use progress::{observe_transfer, TrackedDownloadStore, TransferTelemetry};
#[path = "sync_provisioner/provisioner_trait.rs"]
mod provisioner_trait;
#[path = "sync_provisioner/resource_candidates.rs"]
mod resource_candidates;

#[allow(clippy::redundant_pub_crate)]
pub(crate) use resource_candidates::{
    local_resource_candidates, verified_local_resource, wait_for_sync_cancel,
};

#[cfg(test)]
#[path = "sync_provisioner/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "sync_provisioner/error_tests.rs"]
mod error_tests;

use crate::sync_runtime::{
    ProgressNotifier, ProvisionedHost, ProvisionedPeer, SyncProgress, SyncRole, SyncRuntimeError,
    WatchOutcome,
};

/// Upper bound on how many catalog objects one publication batch stages before
/// publishing any of them. A batch is the failure/recovery unit: a missing
/// resource rolls back only that batch, while earlier batches stay published
/// and later ones are untouched. Object order inside and across batches is the
/// Core query's `object_type, object_uuid` order.
const RESOURCE_PUBLICATION_BATCH_OBJECTS: usize = 16;

/// No construction side effects: credentials and listening are opt-in.
pub struct NativeSyncProvisioner {
    database: Arc<SqliteDatabase>,
    private_resources: PathBuf,
    publication: RemoteResourcePublishDeps,
    scan_deps: Arc<ScanDeps>,
    scan_supervisor: ScanSupervisor,
    gate: Mutex<()>,
    // Retain applied work across a failed/cancelled cycle until a successful
    // completion can notify the UI. Empty polls leave this flag unset.
    pending_catalog_changed: Arc<AtomicBool>,
    publication_notifier: Option<PublicationNotification>,
    #[cfg(test)]
    publication_notifications: tests::host_publication::PublicationNotifications,
    host_seen_checkpoint: Mutex<Option<CommitCheckpoint>>,
    /// Event-driven wake-up for held peer commit pages. Shared with the running
    /// `HostApiState` so both publication paths — the HTTP batch route and this
    /// provisioner's own `confirm_local` — broadcast on the same signal.
    host_change_signal: Mutex<Option<Arc<echo_sync::server::HostChangeSignal>>>,
    // The watch's own wake-up channel. The writer actor fans sync wakeups out
    // to every registered listener, so this channel is independent of the
    // runtime loop's: watching never steals the loop's local-write hints.
    local_wakes: Mutex<Option<LocalWakeChannel>>,
    // The peer transport shared by every watch and every cycle of the current
    // peer identity. Rebuilt whenever anything about that identity changes.
    peer_transport: Mutex<Option<Arc<PeerTransport>>>,
    /// The page a held watch already fetched. The next cycle applies it instead
    /// of asking the host for the same commits again.
    watched_host_page: Mutex<Option<WatchedHostPage>>,
    /// How many transports this provisioner built. Test-only observation point:
    /// a steady-state peer must build exactly one.
    #[cfg(test)]
    peer_transport_builds: std::sync::atomic::AtomicUsize,
    // Resources this process has verified locally and that the peer has already
    // acknowledged: `prepare` reported the transfer complete, or
    // `complete_resource` succeeded. Every pending mutation re-declares its
    // resources on every cycle, so without this cache a 512-deep backlog
    // re-sends `prepare` for the whole queue each round (a guaranteed 429) and
    // re-reads each blob twice to re-derive BLAKE3.
    uploaded_resources: Mutex<HashMap<SyncBinding, HashSet<SharedResourceManifest>>>,
    // The HTTP host and the sync worker must share one store instance: its
    // mutex serializes cleanup against in-flight prepare/write/complete calls.
    resource_stores: Mutex<HashMap<SyncBinding, Weak<FileResourceStore>>>,
    publication_maintenance: Arc<Mutex<publication_maintenance::Maintenance>>,
    transfer_telemetry: Mutex<Arc<Mutex<TransferTelemetry>>>,
    // Test-only observation point: the rejected-row scan reads the whole
    // rejected table, so its per-cycle count must track confirmation pages,
    // never pending mutations.
    #[cfg(test)]
    rejected_scans: std::sync::atomic::AtomicUsize,
}

/// A registered sync wake-up signal kept alive for the watch.
///
/// The counter is the source of truth for "local work is pending"; the notifier
/// only wakes an async waiter. A long-poll therefore waits on the notifier
/// instead of polling a channel on a timer, and a wake-up that arrives while
/// no waiter exists is still counted, so nothing is lost.
/// One host commit page a held watch already received, kept for the next
/// cycle's catch-up so the same commits are never fetched twice.
pub struct WatchedHostPage {
    pub binding: SyncBinding,
    pub page: echo_sync::protocol::CommitPageDto,
    pub more: bool,
}

struct LocalWakeChannel {
    pending: Arc<std::sync::atomic::AtomicUsize>,
    notify: Arc<tokio::sync::Notify>,
    /// The writer actor only keeps a weak reference; this one keeps it alive for
    /// as long as the channel is registered.
    _callback: Arc<dyn Fn() + Send + Sync>,
}

/// The peer side's reusable HTTPS transport: one tokio runtime plus the pinned
/// client whose connection pool that runtime drives.
///
/// A pooled idle connection is owned by the runtime that created it, so a
/// client is reusable only together with its runtime. Both are therefore kept
/// for as long as the stored peer identity is unchanged, which lets a steady
/// watch and cycle reuse one TLS session instead of paying a handshake per
/// round.
///
/// The runtime is multi-threaded on purpose: the sync loop's held watch and a
/// manual cycle can overlap, and a `current_thread` runtime would serialize
/// their `block_on` calls — a manual "sync now" would then wait out a 25 s
/// long-poll budget.
pub struct PeerTransport {
    /// Digest of the identity this transport was built from. A change in
    /// binding, endpoint, pinned certificate or bearer token changes it, and
    /// the transport is rebuilt rather than reused.
    fingerprint: [u8; 32],
    runtime: tokio::runtime::Runtime,
    client: Arc<LanClient>,
}

/// Digest the whole stored peer identity, credentials included.
///
/// The digest is the cache key, so it must never become a second copy of the
/// bearer token: hashing keeps the comparison exact without retaining the
/// secret beyond the client that already holds it.
fn peer_transport_fingerprint(identity: &PeerIdentity) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    // A plain struct of strings, byte vectors and ids cannot fail to encode.
    let _ = serde_json::to_writer(&mut hasher, identity);
    *hasher.finalize().as_bytes()
}

/// Drop a retired transport off the calling thread.
///
/// A tokio runtime cannot be dropped from inside an asynchronous context, and
/// the invalidation points (detach, re-pair) can run from a command handler
/// that happens to be inside one.
fn discard_peer_transport(transport: Arc<PeerTransport>) {
    if std::thread::Builder::new()
        .name("echo-lan-sync-transport-drop".into())
        .spawn(move || drop(transport))
        .is_err()
    {
        tracing::warn!(
            target: "echo_desktop::sync",
            "retired peer transport could not be discarded off-thread"
        );
    }
}

// This document is stored only inside the operating system credential store.
// Never derive Debug or expose it through IPC.
#[derive(Serialize, Deserialize)]
struct HostIdentity {
    binding: SyncBinding,
    local_root: LibraryRootId,
    certificate_der: Vec<u8>,
    private_key_der: Vec<u8>,
}

// This document is stored only inside the operating system credential store.
// Never derive Debug or expose it through IPC. `pub(super)` keeps the transport
// cache's signature expressible; nothing outside this module reads the struct.
#[derive(Clone, Serialize, Deserialize)]
pub struct PeerIdentity {
    binding: SyncBinding,
    local_root: LibraryRootId,
    local_device: DeviceId,
    host_device: DeviceId,
    generation: String,
    endpoint: String,
    host_certificate_der: Vec<u8>,
    bearer_token: String,
}

// The mapper only inspects the variant; taking the error by reference would
// force every `map_err` call site into a closure for no gain.
#[allow(clippy::needless_pass_by_value)]
#[allow(clippy::too_many_lines)] // One arm per distinguishable host/protocol failure class.
fn map_sync_client_error(error: ClientError) -> SyncRuntimeError {
    match error {
        ClientError::Transport(error) => {
            // reqwest's Display/Debug includes the endpoint URL. Keep useful
            // transport classification without recording hosts or credentials.
            tracing::warn!(target: "echo_desktop::sync",
                timeout = error.is_timeout(), connect = error.is_connect(),
                request = error.is_request(), body = error.is_body(),
                "sync transport request failed");
            #[cfg(test)]
            eprintln!(
                "sync transport request failed: timeout={} connect={} request={} body={}",
                error.is_timeout(),
                error.is_connect(),
                error.is_request(),
                error.is_body()
            );
            SyncRuntimeError::SyncConnectionFailed
        }
        ClientError::HostRejected(status) if status == reqwest::StatusCode::SERVICE_UNAVAILABLE => {
            SyncRuntimeError::SyncHostUnavailable
        }
        ClientError::HostRejectedCode(status, code)
            if status == reqwest::StatusCode::SERVICE_UNAVAILABLE =>
        {
            tracing::warn!(target: "echo_desktop::sync", %status, %code, "sync host unavailable");
            SyncRuntimeError::SyncHostUnavailable
        }
        ClientError::HostRejected(status)
            if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN =>
        {
            SyncRuntimeError::SyncAuthorizationFailed
        }
        ClientError::HostRejectedCode(status, code)
            if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN =>
        {
            tracing::warn!(target: "echo_desktop::sync", %status, %code, "sync host authorization rejected");
            SyncRuntimeError::SyncAuthorizationFailed
        }
        ClientError::HostRejectedCode(_, code) if code == "unsupported_session_protocol" => {
            tracing::warn!(target: "echo_desktop::sync", %code, "sync host requires a compatible protocol version");
            SyncRuntimeError::SyncProtocolFailed
        }
        ClientError::HostRejectedCode(_, code) if code == "library_binding_mismatch" => {
            tracing::warn!(target: "echo_desktop::sync", %code, "sync host rejected a mismatched library binding");
            SyncRuntimeError::SyncBindingMismatch
        }
        ClientError::HostRejectedCode(_, code) if code == "resource_not_found" => {
            tracing::warn!(target: "echo_desktop::sync", %code, "sync media resource is unavailable");
            SyncRuntimeError::SyncResourceUnavailable
        }
        ClientError::HostRejectedCode(_, code) if code == "resource_content_mismatch" => {
            tracing::warn!(target: "echo_desktop::sync", %code, "sync resource content does not match the host declaration");
            SyncRuntimeError::SyncResourceMismatch
        }
        ClientError::HostRejectedCode(_, code)
            if matches!(
                code.as_str(),
                "resource_not_complete"
                    | "invalid_resource_reference"
                    | "resource_version_mismatch"
            ) =>
        {
            tracing::warn!(target: "echo_desktop::sync", %code, "sync host could not verify the referenced media resource");
            SyncRuntimeError::SyncResourceMismatch
        }
        ClientError::HostRejectedCode(_, code) if code == "mutation_rejected" => {
            tracing::warn!(target: "echo_desktop::sync", %code, "sync host rejected the submitted mutation");
            SyncRuntimeError::SyncMutationRejected
        }
        ClientError::HostRejectedCode(_, code) if code == "rate_limited" => {
            tracing::warn!(target: "echo_desktop::sync", %code, "sync host rate limited this device");
            SyncRuntimeError::SyncRateLimited
        }
        ClientError::HostRejectedCode(_, code) if code == "commit_anchor_or_log_mismatch" => {
            tracing::warn!(target: "echo_desktop::sync", %code, "peer and host sync checkpoints do not match");
            SyncRuntimeError::SyncCheckpointMismatch
        }
        ClientError::HostRejectedCode(_, code) if code == "snapshot_required" => {
            tracing::warn!(
                target: "echo_desktop::sync",
                %code,
                "host reclaimed the peer checkpoint; a snapshot re-bootstrap is required"
            );
            SyncRuntimeError::SyncSnapshotRequired
        }
        ClientError::HostRejected(_) => SyncRuntimeError::SyncHostRejected,
        ClientError::HostRejectedCode(_, code) => {
            tracing::warn!(target: "echo_desktop::sync", %code, "sync host rejected request");
            SyncRuntimeError::SyncHostRejected
        }
        ClientError::InvalidEndpoint => SyncRuntimeError::InvalidAddress,
        ClientError::InvalidTlsConfiguration(_)
        | ClientError::InvalidMutation(_)
        | ClientError::InvalidSnapshot(_)
        | ClientError::InvalidResponse(_)
        | ClientError::InvalidResponseBody
        | ClientError::PairingHandshake
        | ClientError::InvalidCommitChain => SyncRuntimeError::SyncProtocolFailed,
        ClientError::RemoteApply(error) => {
            // Applying host commits is a local write against the catalog. It
            // says nothing about whether the music root is reachable, so
            // reporting "library unavailable" here sends the user to the wrong
            // place and drops the only evidence of what actually failed.
            tracing::warn!(
                target: "echo_desktop::sync",
                %error,
                "host commits could not be applied to the local catalog"
            );
            SyncRuntimeError::SyncRemoteApplyFailed
        }
    }
}

fn remove_peer_identity_if_generation(
    handle: &SecretHandle,
    identity: &PeerIdentity,
) -> Result<(), SyncRuntimeError> {
    let current = OsSecureStore
        .get(handle)
        .map_err(|_| SyncRuntimeError::Unconfigured)?;
    let current: PeerIdentity =
        serde_json::from_slice(current.expose()).map_err(|_| SyncRuntimeError::Unconfigured)?;
    if current.generation == identity.generation {
        OsSecureStore
            .delete(handle)
            .map_err(|_| SyncRuntimeError::Unconfigured)?;
    }
    Ok(())
}

impl NativeSyncProvisioner {
    pub fn new(
        database: Arc<SqliteDatabase>,
        private_resources: PathBuf,
        publication: RemoteResourcePublishDeps,
        scan_deps: Arc<ScanDeps>,
        scan_supervisor: ScanSupervisor,
    ) -> Self {
        Self {
            database,
            private_resources,
            publication,
            scan_deps,
            scan_supervisor,
            gate: Mutex::new(()),
            pending_catalog_changed: Arc::new(AtomicBool::new(false)),
            publication_notifier: None,
            #[cfg(test)]
            publication_notifications: tests::host_publication::PublicationNotifications::default(),
            host_seen_checkpoint: Mutex::new(None),
            host_change_signal: Mutex::new(None),
            local_wakes: Mutex::new(None),
            peer_transport: Mutex::new(None),
            watched_host_page: Mutex::new(None),
            #[cfg(test)]
            peer_transport_builds: std::sync::atomic::AtomicUsize::new(0),
            uploaded_resources: Mutex::new(HashMap::new()),
            transfer_telemetry: Mutex::new(Arc::new(Mutex::new(TransferTelemetry::default()))),
            resource_stores: Mutex::new(HashMap::new()),
            publication_maintenance: Arc::default(),
            #[cfg(test)]
            rejected_scans: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    pub fn with_publication_notifier(mut self, notifier: PublicationNotification) -> Self {
        self.publication_notifier = Some(notifier);
        self
    }

    pub(super) fn notify_publication_batch(&self, root: LibraryRootId) {
        self.publication_maintenance
            .lock()
            .expect("publication maintenance lock poisoned")
            .dirty(root);
        let batch_id = uuid::Uuid::new_v4().to_string();
        #[cfg(test)]
        tests::host_publication::record_publication_notification(
            &self.publication_notifications,
            root,
            &batch_id,
        );
        if let Some(notifier) = &self.publication_notifier {
            notifier(root, batch_id);
        }
    }

    /// Advance the origin cursor over terminally rejected rows. The scan reads
    /// every rejected row of this device, so it runs once per confirmation
    /// page; repeating it per mutation turns a 512-row page into 512 scans.
    fn advance_rejected_cursor(&self) -> Result<(), SyncRuntimeError> {
        #[cfg(test)]
        self.rejected_scans
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.database
            .advance_rejected_local_mutations()
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        Ok(())
    }

    #[cfg(test)]
    fn rejected_scan_count(&self) -> usize {
        self.rejected_scans
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn telemetry(&self) -> Arc<Mutex<TransferTelemetry>> {
        Arc::clone(
            &self
                .transfer_telemetry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// Mark a resource as uploaded for this session. A poisoned lock only means
    /// some other thread panicked; the cache is an optimization, so recovering
    /// the inner value is correct here.
    fn remember_uploaded(&self, binding: SyncBinding, resource: &SharedResourceManifest) {
        self.uploaded_resources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(binding)
            .or_default()
            .insert(resource.clone());
    }

    fn host_identity(&self, root: LibraryRootId) -> Result<HostIdentity, SyncRuntimeError> {
        self.database
            .select_sync_context(root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        let configuration = self
            .database
            .current_sync_configuration()
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        if let Some(configuration) = configuration {
            if configuration.local_root != root {
                return Err(SyncRuntimeError::LibraryUnavailable);
            }
            if configuration.host {
                let stored = OsSecureStore
                    .get(&identity_handle(configuration.binding)?)
                    .map_err(|_| SyncRuntimeError::Unconfigured)?;
                let identity: HostIdentity = serde_json::from_slice(stored.expose())
                    .map_err(|_| SyncRuntimeError::Unconfigured)?;
                if identity.binding != configuration.binding || identity.local_root != root {
                    return Err(SyncRuntimeError::Unconfigured);
                }
                return Ok(identity);
            }
            // Role switch: a replica-bound library becoming host mirrors the
            // automatic re-enrollment `complete_peer_pairing` performs when a
            // bound library joins another host. The old peer identity is
            // detached first — local catalog and media are kept — so switching
            // between host and replica roles needs no manual unbind. Without
            // this the switch failed with `LibraryUnavailable`, telling the
            // user to check a music directory that was never the problem.
            self.leave_sync_locked(root)?;
        }

        let binding = SyncBinding {
            library_id: LibraryId::new(),
            authority_id: AuthorityId::new(),
            epoch: Epoch::INITIAL,
        };
        let rcgen::CertifiedKey { cert, key_pair } =
            rcgen::generate_simple_self_signed(vec!["echo-host.local".to_owned()])
                .map_err(|_| SyncRuntimeError::WorkerFailed)?;
        let identity = HostIdentity {
            binding,
            local_root: root,
            certificate_der: cert.der().to_vec(),
            private_key_der: key_pair.serialize_der(),
        };
        let secret = SecretBytes::new(
            serde_json::to_vec(&identity).map_err(|_| SyncRuntimeError::WorkerFailed)?,
        );
        // Durable independent state precedes the binding transaction. A crash
        // here leaves an unreachable slot, never a bound host without a key.
        SecurePublicationCheckpoint::initialize_new(binding)
            .map_err(|_| SyncRuntimeError::Unconfigured)?;
        OsSecureStore
            .set(&identity_handle(binding)?, &secret)
            .map_err(|_| SyncRuntimeError::Unconfigured)?;
        self.database
            .bind_sync_library(binding, true, root)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        Ok(identity)
    }

    fn recover_checkpoint(
        &self,
        binding: SyncBinding,
    ) -> Result<Arc<SecurePublicationCheckpoint>, SyncRuntimeError> {
        let checkpoint = Arc::new(
            SecurePublicationCheckpoint::open_existing(binding)
                .map_err(|_| SyncRuntimeError::Unconfigured)?,
        );
        let independent = checkpoint
            .read()
            .map_err(|_| SyncRuntimeError::Unconfigured)?;
        let ledger = self
            .database
            .latest_published_sync_checkpoint(binding)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        let pending = self
            .database
            .pending_publications(512)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        let staged: Vec<_> = pending
            .iter()
            .filter_map(|entry| entry.checkpoint)
            .collect();
        validate_startup_head(independent, ledger, &staged)?;
        let confirm = ConfirmHostMutationBatch::new(self.database.as_ref(), checkpoint.as_ref());
        loop {
            let pending = self
                .database
                .pending_publications(512)
                .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
            if pending.is_empty() {
                break;
            }
            let published = confirm
                .publish_staged(&pending)
                .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
            // Pending rows always carry a checkpoint; the guard only prevents a
            // malformed ledger from spinning the startup repair forever.
            if published == 0 {
                break;
            }
        }
        let recovered = self
            .database
            .latest_published_sync_checkpoint(binding)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        if checkpoint
            .read()
            .map_err(|_| SyncRuntimeError::Unconfigured)?
            != recovered
        {
            return Err(SyncRuntimeError::LibraryUnavailable);
        }
        Ok(checkpoint)
    }

    fn confirm_local(&self, binding: SyncBinding) -> Result<(), SyncRuntimeError> {
        // Rejections left by an earlier cycle are settled once, before the
        // drain starts; the scan must not repeat inside the mutation loop.
        self.advance_rejected_cursor()?;
        let configuration = self
            .database
            .current_sync_configuration()
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
            .ok_or(SyncRuntimeError::Unconfigured)?;
        if !configuration.host || configuration.binding != binding {
            return Err(SyncRuntimeError::LibraryUnavailable);
        }
        let identity = self.host_identity(configuration.local_root)?;
        if identity.binding != binding {
            return Err(SyncRuntimeError::Unconfigured);
        }
        let checkpoint = self.recover_checkpoint(binding)?;
        self.recover_saved_sync_state(
            configuration.local_root,
            configuration.local_device,
            echo_core::domain::library::durability::RecoverySessionRole::Host,
            checkpoint
                .read()
                .map_err(|_| SyncRuntimeError::Unconfigured)?,
        )?;
        let confirm = ConfirmHostMutationBatch::new(self.database.as_ref(), checkpoint.as_ref());
        let mut reanchored = false;
        loop {
            // One statement returns the batch with each event's frozen edit
            // time; a per-event lookup here would be 512 queries per page.
            let queued = self
                .database
                .pending_local_mutations_with_change_time(512)
                .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
            let batch_size = queued.len();
            let mut entries = Vec::with_capacity(batch_size);
            for entry in queued {
                ensure_candidate_root(
                    self.database.as_ref(),
                    configuration.local_root,
                    &entry.candidate,
                )?;
                entries.push(BatchConfirmationEntry {
                    candidate: entry.candidate,
                    changed_at_ms: entry.changed_at_ms,
                });
            }
            let staged = confirm
                .execute_batch(binding, &entries)
                .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
            let mut rebase = false;
            for outcome in &staged {
                if outcome.checkpoint.is_some() {
                    continue;
                }
                if outcome.outcome_json.contains("OutOfOrderPredecessor") {
                    // The host owns this sequence space: its confirmed
                    // cursor is the authority, so the pending chain is
                    // re-anchored onto it instead of blocking the library's
                    // own writes forever.
                    if reanchored {
                        return Err(SyncRuntimeError::SyncPredecessorPending);
                    }
                    let anchor = self
                        .database
                        .local_origin_anchor()
                        .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
                    self.database
                        .rebase_local_chain(anchor)
                        .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
                    reanchored = true;
                    rebase = true;
                    break;
                }
                self.database
                    .reject_local_mutation(outcome.mutation_id, outcome.outcome_json.clone())
                    .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
            }
            if rebase {
                continue;
            }
            if batch_size < 512 {
                break;
            }
            // Another page follows. Rejections recorded for this page advance
            // the cursor as they are written; re-running the scan between
            // pages (never between mutations) keeps a non-contiguous
            // rejection from parking the next page behind the cursor.
            self.advance_rejected_cursor()?;
        }
        // After every publication transaction of this drain has committed:
        // an earlier broadcast would wake a held page onto the old log.
        self.notify_host_change();
        Ok(())
    }

    /// Wake every held peer commit page. Broadcast only after the change it
    /// announces is durable.
    pub(super) fn notify_host_change(&self) {
        if let Some(signal) = self
            .host_change_signal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            signal.send_modify(|version| *version = version.wrapping_add(1));
        }
    }

    /// Return the transport for exactly this peer identity, building it on
    /// first use and rebuilding it whenever anything about the identity
    /// changed.
    ///
    /// The identity is the whole reuse boundary: a rotated bearer token, a
    /// renewed pinned certificate, a new endpoint, a new binding or a re-pair
    /// all change the digest, so a client is never shared across bindings and a
    /// superseded credential never outlives the identity that replaced it.
    pub(super) fn peer_transport(
        &self,
        identity: &PeerIdentity,
    ) -> Result<Arc<PeerTransport>, SyncRuntimeError> {
        let fingerprint = peer_transport_fingerprint(identity);
        let mut cached = self
            .peer_transport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = cached.as_ref() {
            if existing.fingerprint == fingerprint {
                return Ok(Arc::clone(existing));
            }
        }
        let client = LanClient::new(
            &identity.host_certificate_der,
            identity.bearer_token.clone(),
        )
        .map_err(|_| SyncRuntimeError::Unconfigured)?
        .with_resource_batch_size(
            std::env::var("ECHO_LAN_RESOURCE_BATCH_CHUNKS")
                .ok()
                .and_then(|value| value.parse().ok())
                .and_then(echo_sync::resource_transfer::ResourceBatchSize::new)
                .unwrap_or_default(),
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?;
        #[cfg(test)]
        self.peer_transport_builds
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let transport = Arc::new(PeerTransport {
            fingerprint,
            runtime,
            client: Arc::new(client),
        });
        // Replace before discarding so the superseded token is released as soon
        // as its last in-flight request finishes, never held for a later round.
        let previous = cached.replace(Arc::clone(&transport));
        drop(cached);
        if let Some(previous) = previous {
            discard_peer_transport(previous);
        }
        Ok(transport)
    }

    /// Drop the cached peer transport. Called whenever the stored identity is
    /// discarded or replaced, so no connection and no token can outlive it.
    pub(super) fn invalidate_peer_transport(&self) {
        let previous = self
            .peer_transport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(previous) = previous {
            discard_peer_transport(previous);
        }
    }

    #[cfg(test)]
    pub(super) fn peer_transport_builds(&self) -> usize {
        self.peer_transport_builds
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(super) fn cached_peer_transport(&self) -> Option<Arc<PeerTransport>> {
        self.peer_transport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn local_resource_store(
        &self,
        binding: SyncBinding,
    ) -> Result<Arc<FileResourceStore>, SyncRuntimeError> {
        let mut stores = self
            .resource_stores
            .lock()
            .map_err(|_| SyncRuntimeError::WorkerFailed)?;
        stores.retain(|_, store| store.strong_count() > 0);
        if let Some(store) = stores.get(&binding).and_then(Weak::upgrade) {
            return Ok(store);
        }
        // Resolve the private root once: the store rejects symlinked path
        // components, and a canonical base keeps every binding partition
        // comparable no matter how the app data path was spelled.
        std::fs::create_dir_all(&self.private_resources)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        let base = std::fs::canonicalize(&self.private_resources)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        let directory = base.join(binding.library_id.as_uuid().to_string());
        std::fs::create_dir_all(&directory).map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        let store = FileResourceStore::new(directory)
            .map(Arc::new)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        stores.insert(binding, Arc::downgrade(&store));
        drop(stores);
        Ok(store)
    }
}
