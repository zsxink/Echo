//! Production Core-backed implementation of advanced object-store operations.
//!
//! The desktop layer owns credentials, transport sessions, short-lived
//! preview handles and redacted DTO mapping. Business rules stay in
//! `echo-core`; S3 details stay in `echo-object-store`. No credential, signed
//! URL or absolute local path is ever placed in a DTO or error.
//!
//! The implementation is split by command domain; this module keeps the
//! shared backend state, public capabilities and backend dispatch. Runtime
//! plumbing lives in `support`, error mapping in `errors`, and each command
//! family owns its handlers and DTO projection helpers.

mod deletion;
mod errors;
mod identity;
mod initial;
mod inventory;
mod playlist;
mod preview;
mod preview_dto;
mod prior;
mod records;
mod repair;
mod repair_dto;
mod support;

use super::backend::{
    ObjectStoreBackendCommand, ObjectStoreBackendResponse, ObjectStoreSyncBackend,
    ObjectStoreSyncContext, ObjectStoreSyncError,
};
use super::runtime::ObjectStoreRuntime;
use super::transport::ObjectStoreTransport;
use super::vault::ObjectStoreVault;
use crate::ipc::object_store_sync::{
    ObjectStoreActionOutcomeDto, ObjectStoreActionOutcomeKind, ObjectStoreCapabilitiesDto,
};
use echo_core::application::object_store::identity::{Evidence, IdentityPreview};
use echo_core::application::object_store::incremental::DeletionReview;
use echo_core::application::object_store::join::{
    InitialStatus, JoinOptions, JoinPreview, ScopePreview,
};
use echo_core::application::object_store::maintenance::{
    CleanupOptions, RepairInspection, RepairSource, SpacePreview,
};
use echo_core::application::ports::LibraryRepository;
use echo_core::application::scan::ScanDeps;
use echo_core::domain::object_store::journal::Scope;
use echo_core::LibraryRootId;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use uuid::Uuid;

const MAX_HANDLES: usize = 64;
const INITIAL_BATCH_SIZE: usize = 64;

/// Production backend over Core object-store orchestration.
#[derive(Clone)]
pub struct CoreBackend {
    runtime: ObjectStoreRuntime,
    deps: Arc<ScanDeps>,
    transport: Arc<dyn ObjectStoreTransport>,
    state: Arc<Mutex<BackendState>>,
}

#[derive(Default)]
struct BackendState {
    previews: BTreeMap<String, StoredPreview>,
    initial_scopes: BTreeMap<String, StoredInitialScope>,
    identities: BTreeMap<String, StoredIdentityPreview>,
    deletions: BTreeMap<String, StoredDeletionReview>,
    repairs: BTreeMap<String, StoredRepairInspection>,
    inventories: BTreeMap<String, StoredInventory>,
}

struct StoredPreview {
    root: LibraryRootId,
    epoch: u64,
    binding: Option<Scope>,
    preview: JoinPreview,
    evidence: Evidence,
    options: JoinOptions,
}

struct StoredInitialScope {
    root: LibraryRootId,
    epoch: u64,
    binding: Option<Scope>,
    writer_id: Uuid,
    preview: ScopePreview,
    status: InitialStatus,
    evidence: Evidence,
}

struct StoredIdentityPreview {
    root: LibraryRootId,
    epoch: u64,
    binding: Scope,
    preview: IdentityPreview,
    evidence: Evidence,
}

struct StoredDeletionReview {
    root: LibraryRootId,
    epoch: u64,
    binding: Scope,
    review: DeletionReview,
    shared: Uuid,
}

struct StoredRepairInspection {
    root: LibraryRootId,
    epoch: u64,
    inspection: RepairInspection,
    source: Option<RepairSource>,
    can_repair: bool,
}

struct StoredInventory {
    root: LibraryRootId,
    epoch: u64,
    preview: SpacePreview,
    options: CleanupOptions,
}

impl CoreBackend {
    /// Assemble the production backend over the shared runtime, Core ports and
    /// transport adapter.
    #[must_use]
    pub fn new(
        runtime: ObjectStoreRuntime,
        deps: Arc<ScanDeps>,
        transport: Arc<dyn ObjectStoreTransport>,
    ) -> Self {
        Self {
            runtime,
            deps,
            transport,
            state: Arc::new(Mutex::new(BackendState::default())),
        }
    }

    fn lock(&self) -> MutexGuard<'_, BackendState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ObjectStoreSyncBackend for CoreBackend {
    fn capabilities(&self) -> ObjectStoreCapabilitiesDto {
        capabilities_for(self.runtime.inner.libraries.as_ref(), self.runtime.vault())
    }

    fn execute(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        command: ObjectStoreBackendCommand,
    ) -> Result<ObjectStoreBackendResponse, ObjectStoreSyncError> {
        match command {
            ObjectStoreBackendCommand::Preview(request) => self
                .handle_preview(context, &request)
                .map(ObjectStoreBackendResponse::Preview),
            ObjectStoreBackendCommand::PreviewConfirm(preview_id) => self
                .confirm_preview(context, &preview_id)
                .map(ObjectStoreBackendResponse::PreviewConfirm),
            ObjectStoreBackendCommand::PreviewCancel(preview_id) => {
                let _ = self.lock().previews.remove(&preview_id);
                Ok(ObjectStoreBackendResponse::PreviewCancel(
                    ObjectStoreActionOutcomeDto::new(
                        ObjectStoreActionOutcomeKind::Cancelled,
                        "objectStoreSync.cancelled",
                        false,
                    ),
                ))
            }
            ObjectStoreBackendCommand::InitialScope => self
                .initial_scope(context)
                .map(ObjectStoreBackendResponse::InitialScope),
            ObjectStoreBackendCommand::InitialScopeConfirm {
                preview_id,
                scope_version,
            } => self
                .confirm_initial_scope(context, &preview_id, scope_version)
                .map(ObjectStoreBackendResponse::InitialScopeConfirm),
            ObjectStoreBackendCommand::IdentityConflicts => self
                .identity_conflicts(context)
                .map(ObjectStoreBackendResponse::IdentityConflicts),
            ObjectStoreBackendCommand::IdentityResolve(request) => self
                .resolve_identity(context, request)
                .map(ObjectStoreBackendResponse::IdentityResolve),
            ObjectStoreBackendCommand::PlaylistConflicts => self
                .playlist_conflicts(context)
                .map(ObjectStoreBackendResponse::PlaylistConflicts),
            ObjectStoreBackendCommand::PlaylistRename(request) => self
                .rename_playlist(context, request)
                .map(ObjectStoreBackendResponse::PlaylistRename),
            ObjectStoreBackendCommand::DeletionReviews => self
                .deletion_reviews(context)
                .map(ObjectStoreBackendResponse::DeletionReviews),
            ObjectStoreBackendCommand::DeletionResolve(request) => self
                .resolve_deletion(context, request)
                .map(ObjectStoreBackendResponse::DeletionResolve),
            ObjectStoreBackendCommand::PriorWriters => self
                .prior_writers(context)
                .map(ObjectStoreBackendResponse::PriorWriters),
            ObjectStoreBackendCommand::PriorWriterResolve(request) => self
                .resolve_prior_writer(context, request)
                .map(ObjectStoreBackendResponse::PriorWriterResolve),
            ObjectStoreBackendCommand::RepairInspect(target) => self
                .repair_inspect(context, &target)
                .map(ObjectStoreBackendResponse::RepairInspect),
            ObjectStoreBackendCommand::RepairConfirm(request) => self
                .repair_confirm(context, request)
                .map(ObjectStoreBackendResponse::RepairConfirm),
            ObjectStoreBackendCommand::Inventory => self
                .inventory(context)
                .map(ObjectStoreBackendResponse::Inventory),
            ObjectStoreBackendCommand::InventoryCleanup(request) => self
                .inventory_cleanup(context, request)
                .map(ObjectStoreBackendResponse::InventoryCleanup),
        }
    }
}

/// Capabilities computed from the active root's persisted configuration and
/// secure-store presence. Credential bytes are never loaded here.
#[must_use]
pub fn capabilities_for(
    libraries: &dyn LibraryRepository,
    vault: &ObjectStoreVault,
) -> ObjectStoreCapabilitiesDto {
    let root = libraries.active_root().ok().flatten().map(|root| root.id());
    capabilities_for_root(root, vault)
}

/// Capabilities for one explicit root. Used by the status observer before a
/// backend handle exists.
#[must_use]
pub fn capabilities_for_root(
    root: Option<LibraryRootId>,
    vault: &ObjectStoreVault,
) -> ObjectStoreCapabilitiesDto {
    let Some(root) = root else {
        return ObjectStoreCapabilitiesDto::unsupported("objectStoreSync.noActiveLibrary");
    };
    let config = match vault.load_config(root) {
        Ok(Some(config)) => config,
        Ok(None) => {
            return ObjectStoreCapabilitiesDto::unsupported("objectStoreSync.notConfigured")
        }
        Err(_) => {
            return ObjectStoreCapabilitiesDto::unsupported("objectStoreSync.runtimeUnavailable")
        }
    };
    if config.validate().is_err() {
        return ObjectStoreCapabilitiesDto::unsupported("objectStoreSync.notConfigured");
    }
    let sync = vault.has_secret(&config.sync_credential).unwrap_or(false);
    let maintenance = config
        .maintenance_credential
        .as_ref()
        .is_some_and(|handle| vault.has_secret(handle).unwrap_or(false));
    if !sync && !maintenance {
        return ObjectStoreCapabilitiesDto::unsupported("objectStoreSync.authorizationRequired");
    }
    let unsupported_reason = if sync && maintenance {
        None
    } else if sync {
        Some("objectStoreSync.unsupported".to_owned())
    } else {
        Some("objectStoreSync.authorizationRequired".to_owned())
    };
    ObjectStoreCapabilitiesDto {
        transport: true,
        preview: sync,
        initial_scope: sync,
        identity: sync,
        playlist_conflicts: sync,
        deletion_reviews: sync,
        prior_writers: sync,
        repair: sync,
        inventory: maintenance,
        cleanup: maintenance,
        unsupported_reason,
    }
}
