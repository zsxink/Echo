//! Public value types shared by the native sync runtime and its adapters.

use echo_core::domain::sync::SyncBinding;
use echo_desktop::ipc::sync::SyncStatus;
use echo_sync::server::HostApiState;

/// Only values proven by the native queue and transfer checkpoints are present.
#[derive(Clone, Debug, Default)]
pub struct SyncProgress {
    pub pending_changes: Option<u64>,
    pub pending_uploads: Option<u64>,
    pub pending_downloads: Option<u64>,
    pub uploaded_bytes: Option<u64>,
    pub total_upload_bytes: Option<u64>,
    pub downloaded_bytes: Option<u64>,
    pub total_download_bytes: Option<u64>,
    pub media_ready: Option<bool>,
}

impl SyncProgress {
    pub(crate) const fn apply(self, status: &mut SyncStatus) {
        status.pending_changes = self.pending_changes;
        status.pending_uploads = self.pending_uploads;
        status.pending_downloads = self.pending_downloads;
        status.uploaded_bytes = self.uploaded_bytes;
        status.total_upload_bytes = self.total_upload_bytes;
        status.downloaded_bytes = self.downloaded_bytes;
        status.total_download_bytes = self.total_download_bytes;
        status.media_ready = self.media_ready;
    }
}

/// Why a peer's wait for host changes ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WatchOutcome {
    /// The host published at least one new commit.
    Advanced,
    /// A local write queued work for the next cycle.
    LocalWrite,
    /// The wait budget elapsed without remote or local work.
    BudgetElapsed,
    /// This provisioner or host cannot watch; the caller keeps plain polling.
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyncRuntimeError {
    Unconfigured,
    InvalidAddress,
    LibraryUnavailable,
    LibraryConflict,
    /// Host commits could not be applied to the local catalog.
    SyncRemoteApplyFailed,
    /// The local sync ledger itself failed to read or write.
    SyncLocalStateFailed,
    Busy,
    SyncPredecessorPending,
    ResourcePublicationPending,
    BindFailed,
    DiscoveryFailed,
    PairingFailed,
    PairingRequestRejected,
    PairingRateLimited,
    PairingHostUnavailable,
    PairingConnectionFailed,
    PairingProtocolFailed,
    SyncConnectionFailed,
    SyncHostUnavailable,
    SyncAuthorizationFailed,
    SyncHostRejected,
    SyncBindingMismatch,
    SyncResourceMismatch,
    SyncResourceUnavailable,
    SyncMutationRejected,
    SyncRateLimited,
    SyncCheckpointMismatch,
    /// The host reclaimed the peer's pull anchor; a fresh snapshot is required.
    SyncSnapshotRequired,
    SyncProtocolFailed,
    WorkerFailed,
}

impl SyncRuntimeError {
    pub const fn message_key(self) -> &'static str {
        match self {
            Self::Unconfigured => "sync.unconfigured",
            Self::InvalidAddress => "sync.invalidAddress",
            Self::LibraryUnavailable => "sync.libraryUnavailable",
            Self::LibraryConflict => "sync.libraryConflict",
            Self::SyncRemoteApplyFailed => "sync.remoteApplyFailed",
            Self::SyncLocalStateFailed => "sync.localStateFailed",
            Self::Busy => "sync.busy",
            Self::SyncPredecessorPending => "sync.predecessorPending",
            Self::ResourcePublicationPending => "sync.resourcePublicationPending",
            Self::BindFailed => "sync.bindFailed",
            Self::DiscoveryFailed => "sync.discoveryFailed",
            Self::PairingFailed => "sync.pairingCodeInvalid",
            Self::PairingRequestRejected => "sync.pairingRequestRejected",
            Self::PairingRateLimited => "sync.pairingRateLimited",
            Self::PairingHostUnavailable => "sync.pairingHostUnavailable",
            Self::PairingConnectionFailed => "sync.pairingConnectionFailed",
            Self::PairingProtocolFailed => "sync.pairingProtocolFailed",
            Self::SyncConnectionFailed => "sync.connectionFailed",
            Self::SyncHostUnavailable => "sync.hostUnavailable",
            Self::SyncAuthorizationFailed => "sync.authorizationFailed",
            Self::SyncHostRejected => "sync.hostRejected",
            Self::SyncBindingMismatch => "sync.bindingMismatch",
            Self::SyncResourceMismatch => "sync.resourceMismatch",
            Self::SyncResourceUnavailable => "sync.resourceUnavailable",
            Self::SyncMutationRejected => "sync.mutationRejected",
            Self::SyncRateLimited => "sync.rateLimited",
            Self::SyncCheckpointMismatch => "sync.checkpointMismatch",
            Self::SyncSnapshotRequired => "sync.snapshotRequired",
            Self::SyncProtocolFailed => "sync.protocolFailed",
            Self::WorkerFailed => "sync.workerFailed",
        }
    }
}

/// Returned only by trusted native provisioning after recovering the library,
/// baseline and independent publication checkpoint and loading TLS from the OS
/// secure store. API state must include live authorization and snapshot ports.
pub struct ProvisionedHost {
    pub binding: SyncBinding,
    pub api: HostApiState,
    pub tls: rustls::ServerConfig,
    pub certificate_der: Vec<u8>,
    pub advertisement_name: String,
    pub device_id: String,
}

pub struct ProvisionedPeer {
    pub binding: SyncBinding,
    pub address: String,
    pub host_device_id: echo_core::domain::sync::DeviceId,
}
