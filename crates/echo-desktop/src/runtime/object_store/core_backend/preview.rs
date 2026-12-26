//! Merge preview creation and confirmation over the shared join flow.

use super::super::backend::{ObjectStoreSyncContext, ObjectStoreSyncError};
use super::errors::{map_join_error, map_store_error};
use super::support::{
    amount, completed, insert_capped, require_content, require_download, require_originals,
    stale_action,
};
use super::{CoreBackend, StoredPreview};
use crate::ipc::object_store_sync::{
    ObjectStoreMergeConfirmDto, ObjectStoreMergePreviewDto, ObjectStorePreviewRequest,
    ObjectStoreProvenanceDto,
};
use echo_core::application::object_store::join::{
    active_scope as read_active_scope, Amount, Join, JoinError, JoinOptions, LocalManifest,
    Provenance,
};
use echo_core::application::object_store::Catalog;
use echo_core::domain::object_store::journal::Scope;
use uuid::Uuid;

impl CoreBackend {
    pub(super) fn handle_preview(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        request: &ObjectStorePreviewRequest,
    ) -> Result<ObjectStoreMergePreviewDto, ObjectStoreSyncError> {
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
        let session = self.connect_read(context, &round)?;
        let evidence = self.evidence(root, &replay)?;
        let manifest = LocalManifest::read(&replay, &evidence).map_err(map_join_error)?;
        let catalog = Catalog::load(session.version.as_ref()).map_err(map_store_error)?;
        let content_store = require_content(&session)?;
        let originals = require_originals(&session)?;
        let files = require_download(&session)?;
        let options = JoinOptions {
            provenance: match request
                .provenance
                .unwrap_or(ObjectStoreProvenanceDto::LocalLibrary)
            {
                ObjectStoreProvenanceDto::LocalLibrary => Provenance::LocalLibrary,
                ObjectStoreProvenanceDto::UnverifiedBackup => Provenance::UnverifiedBackup,
            },
            available_bytes: request.available_bytes,
        };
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
        let preview = join.preview(&evidence, &options).map_err(map_join_error)?;
        let preview_id = Uuid::new_v4().to_string();
        let dto = Self::preview_dto(&preview_id, &preview, &manifest, &catalog);
        insert_capped(
            &mut self.lock().previews,
            preview_id,
            StoredPreview {
                root,
                epoch: self.runtime.inner.current_epoch(),
                binding: active,
                preview,
                evidence,
                options,
            },
        );
        Ok(dto)
    }

    pub(super) fn confirm_preview(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        preview_id: &str,
    ) -> Result<ObjectStoreMergeConfirmDto, ObjectStoreSyncError> {
        let Some(stored) = self.lock().previews.remove(preview_id) else {
            return Err(ObjectStoreSyncError::Stale);
        };
        let root = context.root;
        if stored.root != root || stored.epoch != self.runtime.inner.current_epoch() {
            return Ok(stale_merge_confirm());
        }
        let replay = self.replay(root)?;
        let active = read_active_scope(&replay).map_err(map_join_error)?;
        if active != stored.binding {
            return Ok(stale_merge_confirm());
        }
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
        if evidence != stored.evidence {
            return Ok(stale_merge_confirm());
        }
        let content_store = require_content(&session)?;
        let originals = require_originals(&session)?;
        let files = require_download(&session)?;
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
        match join.confirm(&stored.preview, &evidence, &stored.options) {
            Ok(outcome) => Ok(ObjectStoreMergeConfirmDto {
                outcome: completed("objectStoreSync.merge.completed"),
                version: Some(outcome.remote_version),
                reused: amount(outcome.reused),
                uploaded: amount(outcome.uploaded),
                downloaded: amount(outcome.downloaded),
                links: outcome.links,
                mapped: outcome.mapped,
                missing_count: outcome.missing.len(),
                pending_count: outcome.pending.len(),
                complete: outcome.complete,
            }),
            Err(JoinError::Stale(_)) => Ok(stale_merge_confirm()),
            Err(error) => {
                insert_capped(&mut self.lock().previews, preview_id.to_owned(), stored);
                Err(map_join_error(error))
            }
        }
    }
}

fn stale_merge_confirm() -> ObjectStoreMergeConfirmDto {
    ObjectStoreMergeConfirmDto {
        outcome: stale_action("objectStoreSync.merge.stale"),
        version: None,
        reused: amount(Amount::default()),
        uploaded: amount(Amount::default()),
        downloaded: amount(Amount::default()),
        links: 0,
        mapped: 0,
        missing_count: 0,
        pending_count: 0,
        complete: false,
    }
}
