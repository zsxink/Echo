//! Initial first-publication scope preview, confirmation and DTO mapping.

use super::super::backend::{ObjectStoreSyncContext, ObjectStoreSyncError};
use super::errors::{map_join_error, map_store_error};
use super::support::{completed, insert_capped, require_content, require_originals, stale_action};
use super::{CoreBackend, StoredInitialScope, INITIAL_BATCH_SIZE};
use crate::ipc::object_store_sync::{
    ObjectStoreInitialDependencyDto, ObjectStoreInitialScopeChangeDto,
    ObjectStoreInitialScopeConfirmDto, ObjectStoreInitialScopeDto, ObjectStoreInitialStatusDto,
    ObjectStoreOriginalRecoveryDto, ObjectStoreRecoveryModeDto, ObjectStoreStaleReasonDto,
};
use echo_core::application::object_store::join::{
    active_scope as read_active_scope, Initial, InitialDependency, InitialStatus, JoinError,
    ScopeChange,
};
use echo_core::domain::object_store::journal::Scope;
use echo_core::domain::object_store::{Head, Mode};
use uuid::Uuid;

impl CoreBackend {
    pub(super) fn initial_scope(
        &self,
        context: &ObjectStoreSyncContext<'_>,
    ) -> Result<ObjectStoreInitialScopeDto, ObjectStoreSyncError> {
        let root = context.root;
        let replay = self.replay(root)?;
        let active = read_active_scope(&replay).map_err(map_join_error)?;
        let local = match active {
            Some(scope) => scope.local,
            None => self.local_library(root)?,
        };
        let (installation, writer_id) = match active {
            Some(scope) => (
                Self::installation_for_binding(root, scope, context.vault)?,
                scope.writer,
            ),
            None => Self::ensure_installation(root, local, context.vault)?,
        };
        let scope = active.unwrap_or(Scope {
            local,
            shared: Uuid::nil(),
            generation: 0,
            writer: writer_id,
        });
        let round = self.round_context(root, local, scope);
        let session = self.connect_write(context, &round)?;
        let evidence = self.evidence(root, &replay)?;
        let content_store = require_content(&session)?;
        let originals = require_originals(&session)?;
        let initial = Initial {
            control: self.deps.control.as_ref(),
            projection: self.runtime.inner.projection.as_ref(),
            store: session.version.as_ref(),
            content: content_store,
            originals,
            root,
            installation,
            writer_id,
            batch_size: INITIAL_BATCH_SIZE,
        };
        let status = match initial.start(&evidence) {
            Ok(status) => status,
            Err(JoinError::NotInitialOwner) => {
                let head = session
                    .version
                    .head(None)
                    .map_err(map_store_error)?
                    .map(|snapshot| snapshot.head);
                return Ok(Self::initial_scope_unowned(head.as_ref(), writer_id));
            }
            Err(error) => return Err(map_join_error(error)),
        };
        let preview = initial.scope_preview(&evidence).map_err(map_join_error)?;
        let preview_id = Uuid::new_v4().to_string();
        let dto = initial_scope_dto(
            Some(preview_id.clone()),
            &status,
            &preview.changes,
            &preview.dependents,
            preview.deferred_new,
            &preview.unreadable,
            owner_recovery(),
            false,
            None,
            "objectStoreSync.scope.ready",
        );
        insert_capped(
            &mut self.lock().initial_scopes,
            preview_id,
            StoredInitialScope {
                root,
                epoch: self.runtime.inner.current_epoch(),
                binding: active,
                writer_id,
                preview,
                status,
                evidence,
            },
        );
        Ok(dto)
    }

    pub(super) fn confirm_initial_scope(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        preview_id: &str,
        scope_version: u64,
    ) -> Result<ObjectStoreInitialScopeConfirmDto, ObjectStoreSyncError> {
        let Some(stored) = self.lock().initial_scopes.remove(preview_id) else {
            return Err(ObjectStoreSyncError::Stale);
        };
        let root = context.root;
        if stored.root != root
            || stored.epoch != self.runtime.inner.current_epoch()
            || stored.preview.scope_version != scope_version
        {
            return Ok(stale_initial_confirm(&stored));
        }
        let replay = self.replay(root)?;
        let active = read_active_scope(&replay).map_err(map_join_error)?;
        let local = match active {
            Some(scope) => scope.local,
            None => self.local_library(root)?,
        };
        let binding_matches = active == stored.binding
            || (stored.binding.is_none()
                && active
                    .is_some_and(|scope| scope.local == local && scope.writer == stored.writer_id));
        if !binding_matches {
            return Ok(stale_initial_confirm(&stored));
        }
        let (installation, writer_id) = match active {
            Some(scope) => (
                Self::installation_for_binding(root, scope, context.vault)?,
                scope.writer,
            ),
            None => Self::ensure_installation(root, local, context.vault)?,
        };
        if writer_id != stored.writer_id {
            return Err(ObjectStoreSyncError::AuthorizationRequired);
        }
        let scope = active.unwrap_or(Scope {
            local,
            shared: Uuid::nil(),
            generation: 0,
            writer: writer_id,
        });
        let round = self.round_context(root, local, scope);
        let session = self.connect_write(context, &round)?;
        let evidence = self.evidence(root, &replay)?;
        if evidence != stored.evidence {
            return Ok(stale_initial_confirm(&stored));
        }
        let content_store = require_content(&session)?;
        let originals = require_originals(&session)?;
        let initial = Initial {
            control: self.deps.control.as_ref(),
            projection: self.runtime.inner.projection.as_ref(),
            store: session.version.as_ref(),
            content: content_store,
            originals,
            root,
            installation,
            writer_id,
            batch_size: INITIAL_BATCH_SIZE,
        };
        match initial.confirm_scope(&stored.preview, &evidence) {
            Ok(status) => Ok(ObjectStoreInitialScopeConfirmDto {
                outcome: completed("objectStoreSync.scope.confirmed"),
                status: initial_status_dto(&status),
                scope_version: status.scope_version,
                complete: status.complete,
            }),
            Err(JoinError::Stale(_)) => Ok(stale_initial_confirm(&stored)),
            Err(JoinError::NotInitialOwner) => Err(ObjectStoreSyncError::AuthorizationRequired),
            Err(error) => {
                insert_capped(
                    &mut self.lock().initial_scopes,
                    preview_id.to_owned(),
                    stored,
                );
                Err(map_join_error(error))
            }
        }
    }

    fn initial_scope_unowned(head: Option<&Head>, writer_id: Uuid) -> ObjectStoreInitialScopeDto {
        let recovery = match head {
            Some(head) if head.mode == Mode::Initializing && !head.initial_publish.complete => {
                if head.initial_publish.writer_id == writer_id {
                    unavailable_recovery()
                } else {
                    other_device_recovery()
                }
            }
            Some(_) => not_initializing_recovery(),
            None => unavailable_recovery(),
        };
        let status = head.map_or_else(empty_initial_status, initial_status_from_head);
        initial_scope_dto(
            None,
            &status,
            &[],
            &[],
            0,
            &[],
            recovery,
            false,
            None,
            "objectStoreSync.scope.ready",
        )
    }
}

pub(super) const fn mode_string(mode: Mode) -> &'static str {
    match mode {
        Mode::Initializing => "initial",
        Mode::Normal => "normal",
        Mode::Maintenance => "maintenance",
    }
}

fn stale_initial_confirm(stored: &StoredInitialScope) -> ObjectStoreInitialScopeConfirmDto {
    ObjectStoreInitialScopeConfirmDto {
        outcome: stale_action("objectStoreSync.scope.stale"),
        status: initial_status_dto(&stored.status),
        scope_version: stored.status.scope_version,
        complete: stored.status.complete,
    }
}

fn initial_status_dto(status: &InitialStatus) -> ObjectStoreInitialStatusDto {
    ObjectStoreInitialStatusDto {
        scope_version: status.scope_version,
        covered_through: status.covered_through,
        published_songs: status.published_songs,
        pending_songs: status.pending_songs,
        paused_songs: status.paused_songs,
        deferred_new: status.deferred_new,
        pending_dependents: status.pending_dependents,
        complete: status.complete,
        remote_version: status.remote_version,
        mode: mode_string(status.mode).to_owned(),
        confirmed_batches: status.confirmed_batches,
    }
}

const fn empty_initial_status() -> InitialStatus {
    InitialStatus {
        scope_version: 0,
        covered_through: 0,
        published_songs: 0,
        pending_songs: 0,
        paused_songs: 0,
        deferred_new: 0,
        pending_dependents: 0,
        complete: false,
        remote_version: 0,
        mode: Mode::Initializing,
        confirmed_batches: 0,
    }
}

const fn initial_status_from_head(head: &Head) -> InitialStatus {
    InitialStatus {
        scope_version: head.initial_publish.scope_version,
        covered_through: 0,
        published_songs: 0,
        pending_songs: 0,
        paused_songs: 0,
        deferred_new: 0,
        pending_dependents: 0,
        complete: head.initial_publish.complete,
        remote_version: head.version,
        mode: head.mode,
        confirmed_batches: head.initial_publish.confirmed_batches,
    }
}

#[allow(clippy::too_many_arguments)] // DTO carries the independent scope dimensions.
fn initial_scope_dto(
    preview_id: Option<String>,
    status: &InitialStatus,
    changes: &[ScopeChange],
    dependents: &[InitialDependency],
    deferred_new: usize,
    unreadable: &[Uuid],
    recovery: ObjectStoreOriginalRecoveryDto,
    stale: bool,
    stale_reason: Option<ObjectStoreStaleReasonDto>,
    message_key: &'static str,
) -> ObjectStoreInitialScopeDto {
    let changes = changes
        .iter()
        .map(|change| match change {
            ScopeChange::Replaced {
                local,
                old,
                new,
                published,
            } => ObjectStoreInitialScopeChangeDto {
                kind: "replaced".into(),
                local_song_id: local.to_string(),
                old_digest: old.digest.to_string(),
                new_digest: Some(new.digest.to_string()),
                published: *published,
            },
            ScopeChange::Deleted {
                local,
                audio,
                published,
            } => ObjectStoreInitialScopeChangeDto {
                kind: "deleted".into(),
                local_song_id: local.to_string(),
                old_digest: audio.digest.to_string(),
                new_digest: None,
                published: *published,
            },
        })
        .collect();
    let dependents = dependents
        .iter()
        .map(|dependency| ObjectStoreInitialDependencyDto {
            key: format!("{}:{}", dependency.key.kind.dir_name(), dependency.key.id),
            song_id: Some(dependency.song.to_string()),
            label: format!("{} {}", dependency.key.kind.dir_name(), dependency.key.id),
        })
        .collect();
    ObjectStoreInitialScopeDto {
        status: initial_status_dto(status),
        changes,
        dependents,
        deferred_new,
        unreadable: unreadable.iter().map(ToString::to_string).collect(),
        preview_id,
        scope_version: status.scope_version,
        stale,
        stale_reason,
        original_recovery: recovery,
        message_key: message_key.to_owned(),
    }
}

fn owner_recovery() -> ObjectStoreOriginalRecoveryDto {
    ObjectStoreOriginalRecoveryDto {
        original_device_available: true,
        can_take_over: true,
        mode: ObjectStoreRecoveryModeDto::OriginalOwner,
        title_key: "objectStoreSync.recovery.owner".into(),
        explanation_key: "objectStoreSync.recovery.ownerExplain".into(),
        recovery_hint_key: None,
    }
}

fn other_device_recovery() -> ObjectStoreOriginalRecoveryDto {
    ObjectStoreOriginalRecoveryDto {
        original_device_available: false,
        can_take_over: false,
        mode: ObjectStoreRecoveryModeDto::OtherDevice,
        title_key: "objectStoreSync.recovery.otherDevice".into(),
        explanation_key: "objectStoreSync.recovery.otherDeviceExplain".into(),
        recovery_hint_key: Some("objectStoreSync.recovery.hint".into()),
    }
}

fn not_initializing_recovery() -> ObjectStoreOriginalRecoveryDto {
    ObjectStoreOriginalRecoveryDto {
        original_device_available: false,
        can_take_over: false,
        mode: ObjectStoreRecoveryModeDto::NotInitializing,
        title_key: "objectStoreSync.recovery.notInitializing".into(),
        explanation_key: "objectStoreSync.recovery.notInitializingExplain".into(),
        recovery_hint_key: None,
    }
}

fn unavailable_recovery() -> ObjectStoreOriginalRecoveryDto {
    ObjectStoreOriginalRecoveryDto {
        original_device_available: false,
        can_take_over: false,
        mode: ObjectStoreRecoveryModeDto::Unavailable,
        title_key: "objectStoreSync.recovery.unavailable".into(),
        explanation_key: "objectStoreSync.recovery.unavailableExplain".into(),
        recovery_hint_key: Some("objectStoreSync.recovery.hint".into()),
    }
}
