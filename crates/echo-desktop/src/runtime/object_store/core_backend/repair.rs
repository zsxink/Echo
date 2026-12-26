//! Repair inspection and confirmed repair over Core maintenance ports.

use super::super::backend::{ObjectStoreSyncContext, ObjectStoreSyncError};
use super::errors::{map_join_error, map_protocol_error, map_repair_error, map_store_error};
use super::repair_dto::{
    join_local_state_string, reference_state_string, remote_state_string, repair_action_string,
    repair_failure_dto, repair_status_string, source_state_string,
};
use super::support::{
    completed, conflict_action, insert_capped, pending_action, require_content, require_download,
    require_originals,
};
use super::{CoreBackend, StoredRepairInspection};
use crate::ipc::object_store_sync::{
    ObjectStoreActionOutcomeDto, ObjectStoreActionOutcomeKind, ObjectStoreRepairConfirmRequest,
    ObjectStoreRepairInspectionDto, ObjectStoreRepairOutcomeDto, ObjectStoreRepairReasonDto,
    ObjectStoreRepairTargetDto,
};
use echo_core::application::object_store::join::{
    active_scope as read_active_scope, Join, LocalManifest, RemoteOriginalState,
};
use echo_core::application::object_store::maintenance::{
    RemoteObjectState, Repair, RepairAction, RepairFailure, RepairPause, RepairPending,
    RepairReason, RepairSource, RepairStatus,
};
use echo_core::application::object_store::Catalog;
use echo_core::domain::object_store::journal::Scope;
use echo_core::domain::object_store::{blob_key, Digest, ObjectKey, Record, Resource};
use uuid::Uuid;

impl CoreBackend {
    #[allow(clippy::too_many_lines)] // One ordered repair inspection for song and digest targets.
    pub(super) fn repair_inspect(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        target: &ObjectStoreRepairTargetDto,
    ) -> Result<ObjectStoreRepairInspectionDto, ObjectStoreSyncError> {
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
            None => Self::preview_installation(root, local, context.vault)?,
        };
        let scope = active.unwrap_or(Scope {
            local,
            shared: Uuid::nil(),
            generation: 0,
            writer: writer_id,
        });
        let round = self.round_context(root, local, scope);
        let session = self.connect_repair_read(context, &round)?;
        let evidence = self.evidence(root, &replay)?;
        let manifest = LocalManifest::read(&replay, &evidence).map_err(map_join_error)?;
        let catalog = Catalog::load(session.version.as_ref()).map_err(map_store_error)?;
        let snapshot = session
            .version
            .head(None)
            .map_err(map_store_error)?
            .ok_or(ObjectStoreSyncError::NotFound)?;
        let head = snapshot.head;
        let content_store = require_content(&session)?;
        let originals = require_originals(&session)?;
        let files = require_download(&session)?;

        let (failure, source, join_trusted, join_local_state) = match target {
            ObjectStoreRepairTargetDto::Song { song_id } => {
                let shared = Uuid::parse_str(song_id)
                    .map_err(|_| ObjectStoreSyncError::Invalid { field: "songId" })?;
                let join = Join {
                    control: self.deps.control.as_ref(),
                    projection: self.runtime.inner.projection.as_ref(),
                    libraries: self.runtime.inner.libraries.as_ref(),
                    files,
                    version: session.version.as_ref(),
                    content: content_store,
                    originals,
                    root,
                    installation,
                    writer_id,
                    device: self.deps.device_id.current_device_id(),
                };
                let joined = join
                    .inspect_repair(shared, &evidence)
                    .map_err(map_join_error)?;
                let Some(Record::Resource { resource }) =
                    catalog.get(ObjectKey::resource(joined.audio.digest))
                else {
                    return Err(ObjectStoreSyncError::NotFound);
                };
                let reason = match joined.remote_state {
                    RemoteOriginalState::Missing => RepairReason::Missing,
                    RemoteOriginalState::Corrupt
                    | RemoteOriginalState::Present
                    | RemoteOriginalState::Unknown => RepairReason::Corrupt,
                };
                let failure = RepairFailure::for_resource(
                    head.library_id,
                    head.generation,
                    head.version,
                    resource,
                    reason,
                )
                .map_err(map_protocol_error)?;
                let source = joined
                    .local
                    .and_then(|local| manifest.songs.get(&local))
                    .map(|song| RepairSource {
                        path: song.record.media_path.clone(),
                    });
                (failure, source, joined.trusted, Some(joined.local_state))
            }
            ObjectStoreRepairTargetDto::Digest {
                digest,
                byte_len,
                reason,
            } => {
                let digest = digest
                    .parse::<Digest>()
                    .map_err(|_| ObjectStoreSyncError::Invalid { field: "digest" })?;
                let resource =
                    catalog
                        .get(ObjectKey::resource(digest))
                        .and_then(|record| match record {
                            Record::Resource { resource } => Some(resource.clone()),
                            _ => None,
                        });
                let byte_len = resource
                    .as_ref()
                    .map(|resource| resource.byte_len)
                    .or(*byte_len)
                    .filter(|len| *len > 0)
                    .ok_or(ObjectStoreSyncError::Invalid { field: "byteLen" })?;
                let physical_key = resource
                    .as_ref()
                    .map_or_else(|| blob_key(head.resource_space_id, digest), Resource::key);
                let reason = match reason.unwrap_or(ObjectStoreRepairReasonDto::Corrupt) {
                    ObjectStoreRepairReasonDto::Missing => RepairReason::Missing,
                    ObjectStoreRepairReasonDto::Corrupt => RepairReason::Corrupt,
                };
                let failure = RepairFailure {
                    library_id: head.library_id,
                    generation: head.generation,
                    root_version: head.version,
                    digest,
                    byte_len,
                    physical_key,
                    reason,
                };
                failure.validate().map_err(map_protocol_error)?;
                let verified = manifest.songs.values().find(|song| {
                    song.digest == digest
                        && song.evidence
                            == echo_core::application::object_store::join::EvidenceState::Verified
                });
                let source_song =
                    verified.or_else(|| manifest.songs.values().find(|song| song.digest == digest));
                let trusted = verified.is_some();
                let source = source_song.map(|song| RepairSource {
                    path: song.record.media_path.clone(),
                });
                (failure, source, trusted, None)
            }
        };

        let repair = Repair {
            version: session.version.as_ref(),
            content: content_store,
            originals,
            root,
        };
        let inspection = repair
            .inspect(&failure, source.as_ref())
            .map_err(map_repair_error)?;
        let trusted = join_trusted;
        let can_repair = matches!(inspection.action, RepairAction::Repair) && trusted;
        let permission_lost = matches!(inspection.remote, RemoteObjectState::Denied)
            || matches!(
                inspection.action,
                RepairAction::Pending(RepairPending::PermissionDenied)
            );
        let unavailable = matches!(
            inspection.action,
            RepairAction::Pending(
                RepairPending::RemoteUnavailable
                    | RepairPending::RemoteUnknown
                    | RepairPending::SourceUnavailable
            )
        );
        let message_key = if permission_lost {
            "objectStoreSync.repair.permissionLost"
        } else if unavailable {
            "objectStoreSync.repair.unavailable"
        } else if can_repair {
            "objectStoreSync.repair.ready"
        } else {
            "objectStoreSync.repair.pending"
        };
        let inspection_id = Uuid::new_v4().to_string();
        let dto = ObjectStoreRepairInspectionDto {
            inspection_id: inspection_id.clone(),
            target: target.clone(),
            failure: Some(repair_failure_dto(&failure)),
            reference_state: reference_state_string(inspection.reference).to_owned(),
            remote_state: remote_state_string(inspection.remote).to_owned(),
            local_state: match join_local_state {
                Some(state) => join_local_state_string(state).to_owned(),
                None => source_state_string(inspection.source).to_owned(),
            },
            trusted,
            can_repair,
            action: repair_action_string(inspection.action).to_owned(),
            required_space_bytes: inspection
                .resource
                .as_ref()
                .map(|resource| resource.byte_len)
                .or(Some(failure.byte_len)),
            permission_lost,
            unavailable,
            message_key: message_key.into(),
        };
        insert_capped(
            &mut self.lock().repairs,
            inspection_id,
            StoredRepairInspection {
                root,
                epoch: self.runtime.inner.current_epoch(),
                inspection,
                source,
                can_repair,
            },
        );
        Ok(dto)
    }

    pub(super) fn repair_confirm(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        request: ObjectStoreRepairConfirmRequest,
    ) -> Result<ObjectStoreRepairOutcomeDto, ObjectStoreSyncError> {
        let Some(stored) = self.lock().repairs.remove(&request.inspection_id) else {
            return Err(ObjectStoreSyncError::Stale);
        };
        let root = context.root;
        if stored.root != root || stored.epoch != self.runtime.inner.current_epoch() {
            return Err(ObjectStoreSyncError::Stale);
        }
        if !request.confirm {
            insert_capped(&mut self.lock().repairs, request.inspection_id, stored);
            return Err(ObjectStoreSyncError::Invalid { field: "confirm" });
        }
        if matches!(stored.inspection.action, RepairAction::Repair) && !stored.can_repair {
            insert_capped(&mut self.lock().repairs, request.inspection_id, stored);
            return Err(ObjectStoreSyncError::Conflict);
        }
        let (scope, _replay) = self.binding(root)?;
        let round = self.round_context(root, scope.local, scope);
        let session = self.connect_repair_write(context, &round)?;
        let content_store = require_content(&session)?;
        let originals = require_originals(&session)?;
        let repair = Repair {
            version: session.version.as_ref(),
            content: content_store,
            originals,
            root,
        };
        let outcome = repair
            .confirm(&stored.inspection, stored.source.as_ref())
            .map_err(map_repair_error)?;
        let permission_lost = matches!(
            outcome.status,
            RepairStatus::Paused(RepairPause::PermissionDenied | RepairPause::LostMaintenance)
                | RepairStatus::Pending(RepairPending::PermissionDenied)
        );
        let unavailable = matches!(
            outcome.status,
            RepairStatus::Paused(RepairPause::RemoteUnavailable)
                | RepairStatus::Pending(
                    RepairPending::RemoteUnavailable
                        | RepairPending::RemoteUnknown
                        | RepairPending::SourceUnavailable
                )
        );
        let (outcome_dto, message_key) = if permission_lost {
            (
                ObjectStoreActionOutcomeDto::new(
                    ObjectStoreActionOutcomeKind::PermissionLost,
                    "objectStoreSync.repair.permissionLost",
                    false,
                ),
                "objectStoreSync.repair.permissionLost",
            )
        } else if unavailable {
            (
                ObjectStoreActionOutcomeDto::new(
                    ObjectStoreActionOutcomeKind::Offline,
                    "objectStoreSync.repair.unavailable",
                    true,
                ),
                "objectStoreSync.repair.unavailable",
            )
        } else {
            match outcome.status {
                RepairStatus::ReusedExisting | RepairStatus::Repaired { .. } => (
                    completed("objectStoreSync.repair.completed"),
                    "objectStoreSync.repair.completed",
                ),
                RepairStatus::Pending(_) | RepairStatus::Paused(_) => (
                    pending_action("objectStoreSync.repair.pending"),
                    "objectStoreSync.repair.pending",
                ),
                RepairStatus::Stopped(_) => (
                    conflict_action("objectStoreSync.repair"),
                    "objectStoreSync.repair",
                ),
            }
        };
        let created = match outcome.status {
            RepairStatus::Repaired { created } => Some(created),
            RepairStatus::ReusedExisting => Some(false),
            RepairStatus::Pending(_) | RepairStatus::Stopped(_) | RepairStatus::Paused(_) => None,
        };
        Ok(ObjectStoreRepairOutcomeDto {
            outcome: outcome_dto,
            status: repair_status_string(outcome.status).to_owned(),
            created,
            message_key: message_key.into(),
            required_space_bytes: outcome
                .resource
                .as_ref()
                .map(|resource| resource.byte_len)
                .or(Some(outcome.failure.byte_len)),
            permission_lost,
            unavailable,
            root_version: Some(outcome.root.version),
            digest: outcome.failure.digest.to_string(),
        })
    }
}
