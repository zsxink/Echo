//! Application service behind typed object-store sync commands.
//!
//! Lifecycle/config operations run over the existing desktop runtime and
//! secure vault. Advanced preview/repair/inventory operations are delegated to
//! [`ObjectStoreSyncBackend`]; the default binding reports an explicit
//! `unsupported` error instead of pretending success.

use super::backend::{
    ObjectStoreBackendCommand, ObjectStoreBackendResponse, ObjectStoreSyncBackend,
    ObjectStoreSyncContext, ObjectStoreSyncError,
};
use super::config::{
    CredentialScope, ObjectStoreAddressing, ObjectStoreConfig, ObjectStoreCredential,
    ObjectStoreEndpoint,
};
use super::error::{FailureKind, ObjectStoreFailure};
use super::presentation::{config_summary, map_status};
use super::runtime::ObjectStoreRuntime;
use super::status::{EventOutcome, IgnoreReason};
use super::vault::ObjectStoreVault;
use crate::ipc::object_store_sync::{
    ObjectStoreActionOutcomeDto, ObjectStoreCleanupReportDto, ObjectStoreCleanupRequest,
    ObjectStoreCleanupSelectionDto, ObjectStoreConfigureRequest, ObjectStoreDeletionDecisionDto,
    ObjectStoreDeletionResolveDto, ObjectStoreDeletionResolveRequest,
    ObjectStoreDeletionReviewsDto, ObjectStoreIdentityConflictsDto, ObjectStoreIdentityResolveDto,
    ObjectStoreIdentityResolveRequest, ObjectStoreInitialScopeConfirmDto,
    ObjectStoreInitialScopeDto, ObjectStoreInventoryDto, ObjectStoreMergeConfirmDto,
    ObjectStoreMergePreviewDto, ObjectStorePlaylistConflictsDto, ObjectStorePlaylistRenameRequest,
    ObjectStorePlaylistResolveDto, ObjectStorePreviewRequest, ObjectStorePriorWriterResolveDto,
    ObjectStorePriorWriterResolveRequest, ObjectStorePriorWritersDto,
    ObjectStoreRepairConfirmRequest, ObjectStoreRepairInspectionDto, ObjectStoreRepairOutcomeDto,
    ObjectStoreRepairTargetDto, ObjectStoreSyncStatusDto,
};
use echo_core::application::ports::LibraryRepository;
use echo_core::LibraryRootId;
use std::sync::Arc;
use std::time::Duration;

/// Typed object-store sync command service.
pub struct ObjectStoreSyncService {
    runtime: ObjectStoreRuntime,
    libraries: Arc<dyn LibraryRepository>,
    vault: ObjectStoreVault,
    backend: Arc<dyn ObjectStoreSyncBackend>,
}

impl ObjectStoreSyncService {
    /// Assemble the service over the runtime, active library repository and an
    /// advanced-operation backend.
    #[must_use]
    pub fn new(
        runtime: ObjectStoreRuntime,
        libraries: Arc<dyn LibraryRepository>,
        backend: Arc<dyn ObjectStoreSyncBackend>,
    ) -> Self {
        let vault = runtime.vault().clone();
        Self {
            runtime,
            libraries,
            vault,
            backend,
        }
    }

    /// Current redacted status. Never fails: missing config is represented as
    /// `configured = false`, and no credential bytes enter the DTO.
    #[must_use]
    pub fn status(&self) -> ObjectStoreSyncStatusDto {
        let runtime_status = self.runtime.refresh_status();
        let config = self
            .active_config()
            .ok()
            .flatten()
            .map(|(_, config)| config_summary(&config, &self.vault));
        map_status(&runtime_status, config, self.backend.capabilities())
    }

    /// Persist endpoint metadata and opaque credential references, then
    /// optionally enable the runtime. The request is never serialized back.
    ///
    /// # Errors
    /// Rejects non-HTTPS origins, invalid credentials, missing active library
    /// or vault/runtime failures without echoing secret values.
    pub fn configure(
        &self,
        request: ObjectStoreConfigureRequest,
    ) -> Result<ObjectStoreSyncStatusDto, ObjectStoreSyncError> {
        let ObjectStoreConfigureRequest {
            origin,
            region,
            bucket,
            prefix,
            addressing,
            sync_access_key_id,
            sync_secret_access_key,
            maintenance_access_key_id,
            maintenance_secret_access_key,
            enable,
        } = request;
        validate_origin(&origin)?;
        let addressing = match addressing {
            crate::ipc::object_store_sync::ObjectStoreAddressingDto::Path => {
                ObjectStoreAddressing::Path
            }
            crate::ipc::object_store_sync::ObjectStoreAddressingDto::VirtualHosted => {
                ObjectStoreAddressing::VirtualHosted
            }
        };
        let endpoint = ObjectStoreEndpoint::new(origin, region, bucket, prefix, addressing);
        let sync_credential = ObjectStoreCredential::new(
            sync_access_key_id,
            sync_secret_access_key,
            CredentialScope::Sync,
        )
        .map_err(|_| ObjectStoreSyncError::Invalid {
            field: "syncCredential",
        })?;
        let maintenance = validate_maintenance(
            maintenance_access_key_id.as_deref(),
            maintenance_secret_access_key.as_deref(),
            &sync_credential,
        )?;
        let root = self
            .active_root()?
            .ok_or(ObjectStoreSyncError::NoActiveLibrary)?;
        let sync_handle = ObjectStoreVault::sync_credential_handle(root)?;
        let maintenance_handle = match maintenance {
            Some(_) => Some(ObjectStoreVault::maintenance_credential_handle(root)?),
            None => None,
        };
        let mut config = ObjectStoreConfig::new(endpoint, sync_handle, maintenance_handle);
        config.enabled = enable.unwrap_or(false);
        config
            .validate()
            .map_err(|_| ObjectStoreSyncError::Invalid {
                field: "configuration",
            })?;

        self.vault
            .save_credential(&config.sync_credential, &sync_credential)?;
        if let (Some(handle), Some(credential)) = (&config.maintenance_credential, maintenance) {
            self.vault.save_credential(handle, &credential)?;
        }
        self.runtime.configure(root, &config)?;
        if config.enabled {
            map_outcome(
                self.runtime
                    .notify(super::status::ObjectStoreEvent::Enabled),
            )?;
        }
        Ok(self.status())
    }

    /// Enable sync for the active configured library.
    ///
    /// # Errors
    /// Reports missing config, missing active library or runtime failures.
    pub fn enable(&self) -> Result<ObjectStoreSyncStatusDto, ObjectStoreSyncError> {
        self.require_configured()?;
        map_outcome(
            self.runtime
                .notify(super::status::ObjectStoreEvent::Enabled),
        )?;
        Ok(self.status())
    }

    /// Disable automatic rounds while keeping the configuration and pending
    /// local intentions. Use [`Self::unbind`] to detach the library binding.
    ///
    /// # Errors
    /// Reports missing config, missing active library or vault failures.
    pub fn disable(&self) -> Result<ObjectStoreSyncStatusDto, ObjectStoreSyncError> {
        let (root, _) = self.require_configured()?;
        let _ = self.runtime.cancel_round(Duration::from_secs(5));
        let updated = self
            .vault
            .set_enabled(root, false)?
            .ok_or(ObjectStoreSyncError::NotConfigured)?;
        self.runtime.configure(root, &updated)?;
        Ok(self.status())
    }

    /// Pause automatic rounds and stop the active round within the runtime
    /// budget. Pending work remains in the local directory.
    #[must_use]
    pub fn pause(&self) -> ObjectStoreSyncStatusDto {
        let _ = self.runtime.pause();
        self.status()
    }

    /// Resume from pause and start one round when configured/enabled.
    ///
    /// # Errors
    /// Reports missing config or a failed round start.
    pub fn resume(&self) -> Result<ObjectStoreSyncStatusDto, ObjectStoreSyncError> {
        self.require_configured()?;
        map_outcome(self.runtime.resume())?;
        Ok(self.status())
    }

    /// Cancel only the current round, retaining enabled/paused settings.
    #[must_use]
    pub fn cancel(&self) -> ObjectStoreSyncStatusDto {
        let _ = self.runtime.cancel_round(Duration::from_secs(5));
        self.status()
    }

    /// Request one manual sync round.
    ///
    /// # Errors
    /// Reports unconfigured/disabled/paused/authorization or start failures.
    pub fn sync_now(&self) -> Result<ObjectStoreSyncStatusDto, ObjectStoreSyncError> {
        self.require_configured()?;
        map_outcome(
            self.runtime
                .notify(super::status::ObjectStoreEvent::ManualSync),
        )?;
        Ok(self.status())
    }

    /// Retry after credentials were restored/changed. Pending/frozen
    /// checkpoints are retained by the runtime.
    ///
    /// # Errors
    /// Reports unconfigured/disabled/paused/authorization or start failures.
    pub fn retry(&self) -> Result<ObjectStoreSyncStatusDto, ObjectStoreSyncError> {
        self.require_configured()?;
        map_outcome(self.runtime.retry_after_credentials_changed())?;
        Ok(self.status())
    }

    /// Detach the active library binding without deleting files or pending
    /// intentions.
    ///
    /// # Errors
    /// Reports runtime/vault failures after the round fence is invalidated.
    pub fn unbind(&self) -> Result<ObjectStoreSyncStatusDto, ObjectStoreSyncError> {
        self.runtime.unbind(Duration::from_secs(5))?;
        Ok(self.status())
    }

    /// Notify the runtime that the active library root changed, fencing late
    /// callbacks from the previous root.
    #[must_use]
    pub fn active_library_changed(&self) -> ObjectStoreSyncStatusDto {
        self.runtime.active_library_changed();
        self.status()
    }

    /// Request a merge preview without changing local songs or remote data.
    ///
    /// # Errors
    /// Reports validation, configuration, unsupported or backend failures.
    pub fn preview(
        &self,
        request: ObjectStorePreviewRequest,
    ) -> Result<ObjectStoreMergePreviewDto, ObjectStoreSyncError> {
        expect_preview(self.execute_backend(ObjectStoreBackendCommand::Preview(request))?)
    }

    /// Confirm a previously computed merge preview.
    ///
    /// # Errors
    /// Reports stale preview, validation, unsupported or backend failures.
    pub fn preview_confirm(
        &self,
        preview_id: String,
    ) -> Result<ObjectStoreMergeConfirmDto, ObjectStoreSyncError> {
        validate_id(&preview_id, "previewId")?;
        expect_preview_confirm(
            self.execute_backend(ObjectStoreBackendCommand::PreviewConfirm(preview_id))?,
        )
    }

    /// Cancel a merge preview, leaving the local library untouched.
    ///
    /// # Errors
    /// Reports validation, unsupported or backend failures.
    pub fn preview_cancel(
        &self,
        preview_id: String,
    ) -> Result<ObjectStoreActionOutcomeDto, ObjectStoreSyncError> {
        validate_id(&preview_id, "previewId")?;
        expect_preview_cancel(
            self.execute_backend(ObjectStoreBackendCommand::PreviewCancel(preview_id))?,
        )
    }

    /// Inspect initial publication scope changes and original-device recovery.
    ///
    /// # Errors
    /// Reports configuration, unsupported or backend failures.
    pub fn initial_scope(&self) -> Result<ObjectStoreInitialScopeDto, ObjectStoreSyncError> {
        expect_initial_scope(self.execute_backend(ObjectStoreBackendCommand::InitialScope)?)
    }

    /// Confirm the currently displayed initial scope version.
    ///
    /// # Errors
    /// Reports stale scope, validation, unsupported or backend failures.
    pub fn initial_scope_confirm(
        &self,
        preview_id: String,
        scope_version: u64,
    ) -> Result<ObjectStoreInitialScopeConfirmDto, ObjectStoreSyncError> {
        validate_id(&preview_id, "previewId")?;
        expect_initial_scope_confirm(self.execute_backend(
            ObjectStoreBackendCommand::InitialScopeConfirm {
                preview_id,
                scope_version,
            },
        )?)
    }

    /// List mapping ambiguity/conflict candidates.
    ///
    /// # Errors
    /// Reports configuration, unsupported or backend failures.
    pub fn identity_conflicts(
        &self,
    ) -> Result<ObjectStoreIdentityConflictsDto, ObjectStoreSyncError> {
        expect_identity_conflicts(
            self.execute_backend(ObjectStoreBackendCommand::IdentityConflicts)?,
        )
    }

    /// Submit explicit identity choices. No choice is applied by a preview.
    ///
    /// # Errors
    /// Reports validation, stale preview, unsupported or backend failures.
    pub fn identity_resolve(
        &self,
        request: ObjectStoreIdentityResolveRequest,
    ) -> Result<ObjectStoreIdentityResolveDto, ObjectStoreSyncError> {
        validate_id(&request.preview_id, "previewId")?;
        if request.choices.is_empty() {
            return Err(ObjectStoreSyncError::Invalid { field: "choices" });
        }
        for choice in &request.choices {
            validate_id(&choice.local_song_id, "localSongId")?;
            validate_identity_kind(choice)?;
        }
        expect_identity_resolve(
            self.execute_backend(ObjectStoreBackendCommand::IdentityResolve(request))?,
        )
    }

    /// List duplicate playlist names with both definitions and cover/member
    /// evidence. Never overwrites or merges automatically.
    ///
    /// # Errors
    /// Reports configuration, unsupported or backend failures.
    pub fn playlist_conflicts(
        &self,
    ) -> Result<ObjectStorePlaylistConflictsDto, ObjectStoreSyncError> {
        expect_playlist_conflicts(
            self.execute_backend(ObjectStoreBackendCommand::PlaylistConflicts)?,
        )
    }

    /// Rename a conflicting local playlist to a user-chosen name.
    ///
    /// # Errors
    /// Reports validation, conflict, unsupported or backend failures.
    pub fn playlist_rename(
        &self,
        request: ObjectStorePlaylistRenameRequest,
    ) -> Result<ObjectStorePlaylistResolveDto, ObjectStoreSyncError> {
        validate_id(&request.playlist_id, "playlistId")?;
        validate_name(&request.name, "name")?;
        expect_playlist_rename(
            self.execute_backend(ObjectStoreBackendCommand::PlaylistRename(request))?,
        )
    }

    /// List deletion reviews whose affected scope changed.
    ///
    /// # Errors
    /// Reports configuration, unsupported or backend failures.
    pub fn deletion_reviews(&self) -> Result<ObjectStoreDeletionReviewsDto, ObjectStoreSyncError> {
        expect_deletion_reviews(self.execute_backend(ObjectStoreBackendCommand::DeletionReviews)?)
    }

    /// Resolve one deletion review by publishing the latest whole group, keeping
    /// remote content, undoing, or re-confirming after scope changes.
    ///
    /// # Errors
    /// Reports validation, stale/conflict, unsupported or backend failures.
    pub fn deletion_resolve(
        &self,
        request: ObjectStoreDeletionResolveRequest,
    ) -> Result<ObjectStoreDeletionResolveDto, ObjectStoreSyncError> {
        validate_id(&request.review_id, "reviewId")?;
        match request.decision {
            ObjectStoreDeletionDecisionDto::PublishDelete
            | ObjectStoreDeletionDecisionDto::KeepRemote
            | ObjectStoreDeletionDecisionDto::Undo
            | ObjectStoreDeletionDecisionDto::Reconfirm => {}
        }
        expect_deletion_resolve(
            self.execute_backend(ObjectStoreBackendCommand::DeletionResolve(request))?,
        )
    }

    /// List prior-writer batches whose result cannot be proven and their latest
    /// differences. Old intentions are never replayed automatically.
    ///
    /// # Errors
    /// Reports configuration, unsupported or backend failures.
    pub fn prior_writers(&self) -> Result<ObjectStorePriorWritersDto, ObjectStoreSyncError> {
        expect_prior_writers(self.execute_backend(ObjectStoreBackendCommand::PriorWriters)?)
    }

    /// Accept current remote values or explicitly submit a new edit for a
    /// prior writer. Never replays the old batch automatically.
    ///
    /// # Errors
    /// Reports validation, conflict, unsupported or backend failures.
    pub fn prior_writer_resolve(
        &self,
        request: ObjectStorePriorWriterResolveRequest,
    ) -> Result<ObjectStorePriorWriterResolveDto, ObjectStoreSyncError> {
        validate_id(&request.writer_id, "writerId")?;
        expect_prior_writer_resolve(
            self.execute_backend(ObjectStoreBackendCommand::PriorWriterResolve(request))?,
        )
    }

    /// Inspect a targeted repair by same-library song or full digest. Never
    /// exposes a delete permission.
    ///
    /// # Errors
    /// Reports validation, configuration, unavailable/permission or backend failures.
    pub fn repair_inspect(
        &self,
        target: ObjectStoreRepairTargetDto,
    ) -> Result<ObjectStoreRepairInspectionDto, ObjectStoreSyncError> {
        validate_repair_target(&target)?;
        expect_repair_inspect(
            self.execute_backend(ObjectStoreBackendCommand::RepairInspect(target))?,
        )
    }

    /// Confirm a previously inspected targeted repair.
    ///
    /// # Errors
    /// Reports validation, permission loss, disk full, unavailable or backend failures.
    pub fn repair_confirm(
        &self,
        request: ObjectStoreRepairConfirmRequest,
    ) -> Result<ObjectStoreRepairOutcomeDto, ObjectStoreSyncError> {
        validate_id(&request.inspection_id, "inspectionId")?;
        if !request.confirm {
            return Err(ObjectStoreSyncError::Invalid { field: "confirm" });
        }
        expect_repair_confirm(
            self.execute_backend(ObjectStoreBackendCommand::RepairConfirm(request))?,
        )
    }

    /// Inspect effective/protected/reclaimable/unknown space plus incomplete
    /// multipart, claims and history-version limitations.
    ///
    /// # Errors
    /// Reports configuration, unsupported or backend failures.
    pub fn inventory(&self) -> Result<ObjectStoreInventoryDto, ObjectStoreSyncError> {
        expect_inventory(self.execute_backend(ObjectStoreBackendCommand::Inventory)?)
    }

    /// Confirm scope and execute safe cleanup when a cleanup binding exists.
    ///
    /// # Errors
    /// Reports validation, confirmation, stale, permission or backend failures.
    pub fn inventory_cleanup(
        &self,
        request: ObjectStoreCleanupRequest,
    ) -> Result<ObjectStoreCleanupReportDto, ObjectStoreSyncError> {
        validate_id(&request.preview_id, "previewId")?;
        if !request.confirm {
            return Err(ObjectStoreSyncError::Invalid { field: "confirm" });
        }
        if let ObjectStoreCleanupSelectionDto::Keys { keys } = &request.selection {
            if keys.is_empty() {
                return Err(ObjectStoreSyncError::Invalid { field: "selection" });
            }
            for key in keys {
                validate_id(key, "selection")?;
            }
        }
        expect_cleanup(self.execute_backend(ObjectStoreBackendCommand::InventoryCleanup(request))?)
    }

    fn active_root(&self) -> Result<Option<LibraryRootId>, ObjectStoreSyncError> {
        Ok(self
            .libraries
            .active_root()
            .map_err(|_| ObjectStoreSyncError::NoActiveLibrary)?
            .map(|root| root.id()))
    }

    fn active_config(
        &self,
    ) -> Result<Option<(LibraryRootId, ObjectStoreConfig)>, ObjectStoreSyncError> {
        let Some(root) = self.active_root()? else {
            return Ok(None);
        };
        let config = self.vault.load_config(root)?;
        Ok(config.map(|config| (root, config)))
    }

    fn require_configured(
        &self,
    ) -> Result<(LibraryRootId, ObjectStoreConfig), ObjectStoreSyncError> {
        self.active_config()?
            .ok_or(ObjectStoreSyncError::NotConfigured)
    }

    fn execute_backend(
        &self,
        command: ObjectStoreBackendCommand,
    ) -> Result<ObjectStoreBackendResponse, ObjectStoreSyncError> {
        let (root, config) = self.require_configured()?;
        let context = ObjectStoreSyncContext {
            root,
            config: &config,
            vault: &self.vault,
        };
        self.backend.execute(&context, command)
    }
}

fn validate_origin(origin: &str) -> Result<(), ObjectStoreSyncError> {
    if !origin.starts_with("https://")
        || origin.len() <= "https://".len()
        || origin.chars().any(|c| c.is_control() || c.is_whitespace())
        || origin.contains('@')
        || origin.contains('?')
        || origin.contains('#')
    {
        return Err(ObjectStoreSyncError::Invalid { field: "origin" });
    }
    Ok(())
}

fn validate_maintenance(
    access_key_id: Option<&str>,
    secret_access_key: Option<&str>,
    sync: &ObjectStoreCredential,
) -> Result<Option<ObjectStoreCredential>, ObjectStoreSyncError> {
    match (access_key_id, secret_access_key) {
        (None, None) => Ok(None),
        (Some(access), Some(secret)) => {
            if access == sync.access_key_id() {
                return Err(ObjectStoreSyncError::Invalid {
                    field: "maintenanceCredential",
                });
            }
            let credential =
                ObjectStoreCredential::new(access, secret, CredentialScope::Maintenance).map_err(
                    |_| ObjectStoreSyncError::Invalid {
                        field: "maintenanceCredential",
                    },
                )?;
            Ok(Some(credential))
        }
        _ => Err(ObjectStoreSyncError::Invalid {
            field: "maintenanceCredential",
        }),
    }
}

fn validate_id(value: &str, field: &'static str) -> Result<(), ObjectStoreSyncError> {
    if value.is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
        return Err(ObjectStoreSyncError::Invalid { field });
    }
    Ok(())
}

fn validate_name(value: &str, field: &'static str) -> Result<(), ObjectStoreSyncError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 200 || trimmed.chars().any(char::is_control) {
        return Err(ObjectStoreSyncError::Invalid { field });
    }
    Ok(())
}

fn validate_identity_kind(
    choice: &crate::ipc::object_store_sync::ObjectStoreIdentityChoiceDto,
) -> Result<(), ObjectStoreSyncError> {
    match choice.kind.as_str() {
        "accept" | "acknowledge" | "retire" => Ok(()),
        "select" | "propose" | "restore" => {
            let Some(shared) = &choice.shared_song_id else {
                return Err(ObjectStoreSyncError::Invalid {
                    field: "sharedSongId",
                });
            };
            validate_id(shared, "sharedSongId")
        }
        _ => Err(ObjectStoreSyncError::Invalid { field: "kind" }),
    }
}

fn validate_repair_target(target: &ObjectStoreRepairTargetDto) -> Result<(), ObjectStoreSyncError> {
    match target {
        ObjectStoreRepairTargetDto::Song { song_id } => validate_id(song_id, "songId"),
        ObjectStoreRepairTargetDto::Digest {
            digest, byte_len, ..
        } => {
            if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(ObjectStoreSyncError::Invalid { field: "digest" });
            }
            if *byte_len == Some(0) {
                return Err(ObjectStoreSyncError::Invalid { field: "byteLen" });
            }
            Ok(())
        }
    }
}

fn map_outcome(outcome: EventOutcome) -> Result<(), ObjectStoreSyncError> {
    match outcome {
        EventOutcome::Started(_) | EventOutcome::Coalesced(_) => Ok(()),
        EventOutcome::Failed(failure) => Err(failure_error(&failure)),
        EventOutcome::Ignored(reason) => match reason {
            IgnoreReason::Unconfigured | IgnoreReason::Unbound => {
                Err(ObjectStoreSyncError::NotConfigured)
            }
            IgnoreReason::Disabled => Err(ObjectStoreSyncError::Disabled),
            IgnoreReason::Paused | IgnoreReason::AlreadyPaused => Err(ObjectStoreSyncError::Paused),
            IgnoreReason::CredentialRequired => Err(ObjectStoreSyncError::AuthorizationRequired),
            IgnoreReason::NoActiveLibrary => Err(ObjectStoreSyncError::NoActiveLibrary),
            IgnoreReason::ShuttingDown => Err(ObjectStoreSyncError::Backend {
                code: "unavailable",
                message_key: "objectStoreSync.shuttingDown",
                retryable: false,
            }),
            IgnoreReason::NoPendingWork
            | IgnoreReason::BelowThreshold
            | IgnoreReason::NotRunning => Ok(()),
        },
    }
}

const fn failure_error(failure: &ObjectStoreFailure) -> ObjectStoreSyncError {
    match failure.kind {
        FailureKind::Network => ObjectStoreSyncError::Offline,
        FailureKind::PermissionDenied => ObjectStoreSyncError::PermissionLost,
        FailureKind::Conflict | FailureKind::Repair => ObjectStoreSyncError::Conflict,
        FailureKind::AuthorizationRequired => ObjectStoreSyncError::AuthorizationRequired,
        FailureKind::Cancelled => ObjectStoreSyncError::Backend {
            code: "cancelled",
            message_key: "error.cancelled",
            retryable: false,
        },
        FailureKind::Invalid => ObjectStoreSyncError::Invalid {
            field: "configuration",
        },
        FailureKind::Incompatible => ObjectStoreSyncError::Unsupported,
        FailureKind::Vault | FailureKind::Local | FailureKind::Protocol => {
            ObjectStoreSyncError::Backend {
                code: "unavailable",
                message_key: "objectStoreSync.runtimeUnavailable",
                retryable: true,
            }
        }
    }
}

const fn backend_mismatch() -> ObjectStoreSyncError {
    ObjectStoreSyncError::Backend {
        code: "internal",
        message_key: "objectStoreSync.runtimeUnavailable",
        retryable: false,
    }
}

fn expect_preview(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreMergePreviewDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::Preview(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_preview_confirm(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreMergeConfirmDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::PreviewConfirm(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_preview_cancel(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreActionOutcomeDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::PreviewCancel(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_initial_scope(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreInitialScopeDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::InitialScope(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_initial_scope_confirm(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreInitialScopeConfirmDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::InitialScopeConfirm(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_identity_conflicts(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreIdentityConflictsDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::IdentityConflicts(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_identity_resolve(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreIdentityResolveDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::IdentityResolve(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_playlist_conflicts(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStorePlaylistConflictsDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::PlaylistConflicts(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_playlist_rename(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStorePlaylistResolveDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::PlaylistRename(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_deletion_reviews(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreDeletionReviewsDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::DeletionReviews(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_deletion_resolve(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreDeletionResolveDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::DeletionResolve(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_prior_writers(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStorePriorWritersDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::PriorWriters(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_prior_writer_resolve(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStorePriorWriterResolveDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::PriorWriterResolve(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_repair_inspect(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreRepairInspectionDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::RepairInspect(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_repair_confirm(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreRepairOutcomeDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::RepairConfirm(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_inventory(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreInventoryDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::Inventory(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}

fn expect_cleanup(
    response: ObjectStoreBackendResponse,
) -> Result<ObjectStoreCleanupReportDto, ObjectStoreSyncError> {
    match response {
        ObjectStoreBackendResponse::InventoryCleanup(dto) => Ok(dto),
        _ => Err(backend_mismatch()),
    }
}
