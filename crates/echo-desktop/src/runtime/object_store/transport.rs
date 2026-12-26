//! Transport boundary between the desktop runtime and the S3 adapter.
//! The desktop owns credentials and lifecycle; adapters own network details.

use super::config::{ObjectStoreConfig, ObjectStoreCredential};
use super::error::ObjectStoreRuntimeError;
use super::fence::RoundFence;
use echo_core::application::ports::object_store::claims::{
    ClaimStore, LocalOriginalTransferSource,
};
use echo_core::application::ports::object_store::download::DownloadFiles;
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::{
    ContentStore, LocalOriginalSource, StoreResult, VersionStore,
};
use echo_core::domain::library::LibraryId;
use echo_core::domain::object_store::journal::Scope;
use echo_core::LibraryRootId;
use std::sync::Arc;

/// Capabilities produced for one fenced round. Only `version` is required for
/// the incremental round; transfer ports remain optional until needed.
pub struct ObjectStoreSession {
    pub version: Arc<dyn VersionStore>,
    pub content: Option<Arc<dyn ContentStore>>,
    pub originals: Option<Arc<dyn LocalOriginalSource>>,
    pub download: Option<Arc<dyn DownloadFiles>>,
    pub maintenance: Option<Arc<dyn MaintenanceStore>>,
    pub claims: Option<Arc<dyn ClaimStore>>,
    pub upload: Option<Arc<dyn LocalOriginalTransferSource>>,
}

/// Per-round identity supplied to the adapter so late callbacks and blocking
/// operations can check whether their binding is still current.
#[derive(Clone)]
pub struct ObjectStoreRoundContext {
    fence: RoundFence,
    root: LibraryRootId,
    local_library_id: LibraryId,
    scope: Scope,
}

impl ObjectStoreRoundContext {
    pub(crate) const fn new(
        fence: RoundFence,
        root: LibraryRootId,
        local_library_id: LibraryId,
        scope: Scope,
    ) -> Self {
        Self {
            fence,
            root,
            local_library_id,
            scope,
        }
    }

    #[must_use]
    pub const fn root(&self) -> LibraryRootId {
        self.root
    }

    #[must_use]
    pub const fn local_library_id(&self) -> LibraryId {
        self.local_library_id
    }

    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    #[must_use]
    pub fn is_current(&self) -> bool {
        self.fence.is_current()
    }

    /// Cheap guard for late transport/download/upload callbacks.
    ///
    /// # Errors
    /// Returns [`StoreError::Cancelled`] once pause, cancel, unbind or a
    /// library switch has invalidated this round.
    pub fn check(&self) -> StoreResult<()> {
        self.fence.check()
    }

    /// Wrap all ports in one transport session with this round's fence.
    #[must_use]
    pub(crate) fn fenced(&self, session: ObjectStoreSession) -> ObjectStoreSession {
        super::fence::fenced_session(session, &self.fence)
    }
}

/// Factory for a round-scoped transport session. The runtime calls this only
/// after a local binding/ownership check and only with the sync credential.
pub trait ObjectStoreTransport: Send + Sync {
    /// Connect using the normal sync authorization and verify the adapter's
    /// conditional-write contract before exposing a write-capable session.
    ///
    /// # Errors
    /// Returns a redacted transport/configuration failure.
    fn connect(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError>;

    /// Connect without issuing conditional-write probes. Read-only previews,
    /// inventories and inspection use this path so a cancelled preview leaves
    /// no library data or probe writes behind.
    ///
    /// # Errors
    /// Returns a redacted transport/configuration failure.
    fn connect_read_only(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect(config, credential, context)
    }

    /// Connect for targeted repair using a credential without delete grants.
    ///
    /// # Errors
    /// Returns a redacted transport/configuration failure.
    fn connect_repair(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect(config, credential, context)
    }

    /// Connect for targeted repair inspection without probes or writes.
    ///
    /// # Errors
    /// Returns a redacted transport/configuration failure.
    fn connect_repair_read_only(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect_repair(config, credential, context)
    }

    /// Connect a maintenance-scoped read-only session (inventory/preflight).
    ///
    /// # Errors
    /// Returns a redacted transport/configuration failure.
    fn connect_maintenance_read_only(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect(config, credential, context)
    }

    /// Connect a cleanup-authorized maintenance session after explicit
    /// confirmation.
    ///
    /// # Errors
    /// Returns a redacted transport/configuration failure.
    fn connect_maintenance(
        &self,
        config: &ObjectStoreConfig,
        credential: &ObjectStoreCredential,
        context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        self.connect(config, credential, context)
    }
}

/// Explicit transport placeholder used until the production S3 adapter is
/// composed. It never reports a successful session.
#[derive(Clone, Copy, Debug, Default)]
pub struct UnavailableTransport;

impl ObjectStoreTransport for UnavailableTransport {
    fn connect(
        &self,
        _config: &ObjectStoreConfig,
        _credential: &ObjectStoreCredential,
        _context: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreRuntimeError> {
        Err(ObjectStoreRuntimeError::Transport(
            "object-store transport binding is unavailable".into(),
        ))
    }
}
