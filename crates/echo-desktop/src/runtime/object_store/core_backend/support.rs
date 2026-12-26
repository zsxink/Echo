//! Shared runtime plumbing for `CoreBackend`: durable bindings, credentials,
//! fenced transport sessions, evidence collection, journal handles and small
//! state/DTO helpers used across command domains.

use super::super::backend::{ObjectStoreSyncContext, ObjectStoreSyncError};
use super::super::config::ObjectStoreCredential;
use super::super::error::ObjectStoreRuntimeError;
use super::super::fence::RoundFence;
use super::super::transport::{ObjectStoreRoundContext, ObjectStoreSession};
use super::super::vault::ObjectStoreVault;
use super::errors::{
    backend_unavailable, map_core_error, map_incremental_error, map_join_error, map_runtime_error,
    unbound_error,
};
use super::{CoreBackend, MAX_HANDLES};
use crate::ipc::object_store_sync::{
    ObjectStoreActionOutcomeDto, ObjectStoreActionOutcomeKind, ObjectStoreAmountDto,
};
use echo_core::application::object_store::identity::Evidence;
use echo_core::application::object_store::incremental::Incremental;
use echo_core::application::object_store::join::{active_scope as read_active_scope, Amount};
use echo_core::application::object_store::recovery::Journal;
use echo_core::application::ports::object_store::download::DownloadFiles;
use echo_core::application::ports::object_store::maintenance::MaintenanceStore;
use echo_core::application::ports::object_store::{
    ContentStore, LocalOriginalSource, VersionStore,
};
use echo_core::domain::library::durability::LibraryReplay;
use echo_core::domain::library::LibraryId;
use echo_core::domain::object_store::journal::Scope;
use echo_core::domain::object_store::writer::Installation;
use echo_core::LibraryRootId;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

impl CoreBackend {
    pub(super) fn replay(
        &self,
        root: LibraryRootId,
    ) -> Result<Arc<LibraryReplay>, ObjectStoreSyncError> {
        let durability = self
            .deps
            .control
            .durability()
            .ok_or_else(backend_unavailable)?;
        durability.recover(root).map_err(map_core_error)
    }

    pub(super) fn local_library(
        &self,
        root: LibraryRootId,
    ) -> Result<LibraryId, ObjectStoreSyncError> {
        self.deps
            .control
            .read_manifest(root)
            .map_err(map_core_error)?
            .map(|manifest| manifest.library_id)
            .ok_or(ObjectStoreSyncError::NotFound)
    }

    pub(super) fn binding(
        &self,
        root: LibraryRootId,
    ) -> Result<(Scope, Arc<LibraryReplay>), ObjectStoreSyncError> {
        let replay = self.replay(root)?;
        let scope = read_active_scope(&replay)
            .map_err(map_join_error)?
            .ok_or_else(unbound_error)?;
        Ok((scope, replay))
    }

    pub(super) fn round_context(
        &self,
        root: LibraryRootId,
        local: LibraryId,
        scope: Scope,
    ) -> ObjectStoreRoundContext {
        let epoch = self.runtime.inner.current_epoch();
        let fence = RoundFence::new(
            Arc::downgrade(&self.runtime.inner),
            epoch,
            root,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        );
        ObjectStoreRoundContext::new(fence, root, local, scope)
    }

    fn sync_credential(
        context: &ObjectStoreSyncContext<'_>,
    ) -> Result<ObjectStoreCredential, ObjectStoreSyncError> {
        context
            .vault
            .load_credential(&context.config.sync_credential)
            .map_err(|error| match error {
                ObjectStoreRuntimeError::Credential(_) => {
                    ObjectStoreSyncError::AuthorizationRequired
                }
                other => map_runtime_error(other),
            })
    }

    fn maintenance_credential(
        context: &ObjectStoreSyncContext<'_>,
    ) -> Result<ObjectStoreCredential, ObjectStoreSyncError> {
        if context.config.maintenance_credential.is_none() {
            return Err(ObjectStoreSyncError::AuthorizationRequired);
        }
        context
            .vault
            .load_maintenance_credential(context.config)
            .map_err(|error| match error {
                ObjectStoreRuntimeError::Credential(_) => {
                    ObjectStoreSyncError::AuthorizationRequired
                }
                other => map_runtime_error(other),
            })
    }

    pub(super) fn connect_read(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        round: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreSyncError> {
        let credential = Self::sync_credential(context)?;
        let session = self
            .transport
            .connect_read_only(context.config, &credential, round)
            .map_err(map_runtime_error)?;
        drop(credential);
        Ok(round.fenced(session))
    }

    pub(super) fn connect_write(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        round: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreSyncError> {
        let credential = Self::sync_credential(context)?;
        let session = self
            .transport
            .connect(context.config, &credential, round)
            .map_err(map_runtime_error)?;
        drop(credential);
        Ok(round.fenced(session))
    }

    pub(super) fn connect_repair_read(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        round: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreSyncError> {
        let credential = Self::sync_credential(context)?;
        let session = self
            .transport
            .connect_repair_read_only(context.config, &credential, round)
            .map_err(map_runtime_error)?;
        drop(credential);
        Ok(round.fenced(session))
    }

    pub(super) fn connect_repair_write(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        round: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreSyncError> {
        let credential = Self::sync_credential(context)?;
        let session = self
            .transport
            .connect_repair(context.config, &credential, round)
            .map_err(map_runtime_error)?;
        drop(credential);
        Ok(round.fenced(session))
    }

    pub(super) fn connect_maintenance_read(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        round: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreSyncError> {
        let credential = Self::maintenance_credential(context)?;
        let session = self
            .transport
            .connect_maintenance_read_only(context.config, &credential, round)
            .map_err(map_runtime_error)?;
        drop(credential);
        Ok(round.fenced(session))
    }

    pub(super) fn connect_maintenance_write(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        round: &ObjectStoreRoundContext,
    ) -> Result<ObjectStoreSession, ObjectStoreSyncError> {
        let credential = Self::maintenance_credential(context)?;
        let session = self
            .transport
            .connect_maintenance(context.config, &credential, round)
            .map_err(map_runtime_error)?;
        drop(credential);
        Ok(round.fenced(session))
    }

    pub(super) fn installation_for_binding(
        root: LibraryRootId,
        scope: Scope,
        vault: &ObjectStoreVault,
    ) -> Result<Installation, ObjectStoreSyncError> {
        let secret = vault
            .load_installation_secret(root, scope.local)
            .map_err(map_runtime_error)?
            .ok_or(ObjectStoreSyncError::AuthorizationRequired)?;
        Installation::load(root, scope.local, secret)
            .map_err(|_| ObjectStoreSyncError::AuthorizationRequired)
    }

    pub(super) fn ensure_installation(
        root: LibraryRootId,
        local: LibraryId,
        vault: &ObjectStoreVault,
    ) -> Result<(Installation, Uuid), ObjectStoreSyncError> {
        let secret = vault
            .ensure_installation_secret(root, local)
            .map_err(map_runtime_error)?;
        let installation = Installation::load(root, local, secret)
            .map_err(|_| ObjectStoreSyncError::AuthorizationRequired)?;
        Ok((installation, derived_writer(secret)))
    }

    pub(super) fn preview_installation(
        root: LibraryRootId,
        local: LibraryId,
        vault: &ObjectStoreVault,
    ) -> Result<(Installation, Uuid), ObjectStoreSyncError> {
        let secret = vault
            .load_installation_secret(root, local)
            .map_err(map_runtime_error)?
            .unwrap_or_else(Uuid::new_v4);
        let installation = Installation::load(root, local, secret)
            .map_err(|_| ObjectStoreSyncError::AuthorizationRequired)?;
        Ok((installation, derived_writer(secret)))
    }

    pub(super) fn evidence(
        &self,
        root: LibraryRootId,
        replay: &LibraryReplay,
    ) -> Result<Evidence, ObjectStoreSyncError> {
        super::super::evidence::collect(&self.deps, root, replay).map_err(map_join_error)
    }

    pub(super) fn journal(
        &self,
        root: LibraryRootId,
        scope: Scope,
        installation: Installation,
    ) -> Journal<'_> {
        Journal {
            control: self.deps.control.as_ref(),
            projection: self.runtime.inner.projection.as_ref(),
            root,
            scope,
            installation,
        }
    }

    pub(super) fn open_incremental<'a>(
        &'a self,
        root: LibraryRootId,
        scope: Scope,
        installation: Installation,
        version: &dyn VersionStore,
    ) -> Result<(Journal<'a>, Incremental), ObjectStoreSyncError> {
        let journal = self.journal(root, scope, installation);
        let pass = Incremental::open(&journal, version).map_err(map_incremental_error)?;
        Ok((journal, pass))
    }
}

pub(super) fn require_content(
    session: &ObjectStoreSession,
) -> Result<&dyn ContentStore, ObjectStoreSyncError> {
    session
        .content
        .as_deref()
        .ok_or(ObjectStoreSyncError::Unsupported)
}

pub(super) fn require_originals(
    session: &ObjectStoreSession,
) -> Result<&dyn LocalOriginalSource, ObjectStoreSyncError> {
    session
        .originals
        .as_deref()
        .ok_or(ObjectStoreSyncError::Unsupported)
}

pub(super) fn require_download(
    session: &ObjectStoreSession,
) -> Result<&dyn DownloadFiles, ObjectStoreSyncError> {
    session
        .download
        .as_deref()
        .ok_or(ObjectStoreSyncError::Unsupported)
}

pub(super) fn require_maintenance(
    session: &ObjectStoreSession,
) -> Result<&dyn MaintenanceStore, ObjectStoreSyncError> {
    session
        .maintenance
        .as_deref()
        .ok_or(ObjectStoreSyncError::Unsupported)
}

pub(super) fn insert_capped<K, V>(map: &mut BTreeMap<K, V>, key: K, value: V)
where
    K: Ord + Clone,
{
    if map.len() >= MAX_HANDLES {
        if let Some(first) = map.keys().next().cloned() {
            map.remove(&first);
        }
    }
    map.insert(key, value);
}

pub(super) fn completed(message_key: &'static str) -> ObjectStoreActionOutcomeDto {
    ObjectStoreActionOutcomeDto::new(ObjectStoreActionOutcomeKind::Completed, message_key, false)
}

pub(super) fn stale_action(message_key: &'static str) -> ObjectStoreActionOutcomeDto {
    ObjectStoreActionOutcomeDto::new(ObjectStoreActionOutcomeKind::Stale, message_key, false)
}

pub(super) fn conflict_action(message_key: &'static str) -> ObjectStoreActionOutcomeDto {
    ObjectStoreActionOutcomeDto::new(ObjectStoreActionOutcomeKind::Conflict, message_key, false)
}

pub(super) fn pending_action(message_key: &'static str) -> ObjectStoreActionOutcomeDto {
    ObjectStoreActionOutcomeDto::new(ObjectStoreActionOutcomeKind::Pending, message_key, true)
}

pub(super) const fn amount(value: Amount) -> ObjectStoreAmountDto {
    ObjectStoreAmountDto {
        items: value.items,
        bytes: value.bytes,
    }
}

fn derived_writer(secret: Uuid) -> Uuid {
    Uuid::new_v5(&secret, b"echo.object-store.writer.v1")
}
