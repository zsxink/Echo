//! Prior-writer listing and accept-current / submit-new-edit resolution.

use super::super::backend::{ObjectStoreSyncContext, ObjectStoreSyncError};
use super::errors::{map_incremental_error, map_store_error};
use super::records::{kind_name, record_object_id, record_value};
use super::support::completed;
use super::CoreBackend;
use crate::ipc::object_store_sync::{
    ObjectStorePriorWriterDecisionDto, ObjectStorePriorWriterDifferenceDto,
    ObjectStorePriorWriterDto, ObjectStorePriorWriterResolveDto,
    ObjectStorePriorWriterResolveRequest, ObjectStorePriorWriterTerminalDto,
    ObjectStorePriorWritersDto,
};
use echo_core::application::object_store::incremental::PriorWriter;
use echo_core::application::object_store::publication::Publisher;
use echo_core::application::object_store::Catalog;
use echo_core::domain::object_store::{ObjectKey, Outcome};
use uuid::Uuid;

impl CoreBackend {
    pub(super) fn prior_writers(
        &self,
        context: &ObjectStoreSyncContext<'_>,
    ) -> Result<ObjectStorePriorWritersDto, ObjectStoreSyncError> {
        let root = context.root;
        let (scope, _replay) = self.binding(root)?;
        let installation = Self::installation_for_binding(root, scope, context.vault)?;
        let round = self.round_context(root, scope.local, scope);
        let session = self.connect_read(context, &round)?;
        let (journal, pass) =
            self.open_incremental(root, scope, installation, session.version.as_ref())?;
        let _ = journal;
        let catalog = Catalog::load(session.version.as_ref()).map_err(map_store_error)?;
        let writers = pass
            .prior_writers()
            .iter()
            .map(|prior| prior_writer_dto(prior, &catalog))
            .collect();
        Ok(ObjectStorePriorWritersDto {
            writers,
            message_key: "objectStoreSync.prior.ready".into(),
        })
    }

    pub(super) fn resolve_prior_writer(
        &self,
        context: &ObjectStoreSyncContext<'_>,
        request: ObjectStorePriorWriterResolveRequest,
    ) -> Result<ObjectStorePriorWriterResolveDto, ObjectStoreSyncError> {
        let writer = Uuid::parse_str(&request.writer_id)
            .map_err(|_| ObjectStoreSyncError::Invalid { field: "writerId" })?;
        let root = context.root;
        let (scope, _replay) = self.binding(root)?;
        let installation = Self::installation_for_binding(root, scope, context.vault)?;
        let round = self.round_context(root, scope.local, scope);
        match request.decision {
            ObjectStorePriorWriterDecisionDto::AcceptCurrent => {
                let session = self.connect_read(context, &round)?;
                let (journal, mut pass) =
                    self.open_incremental(root, scope, installation, session.version.as_ref())?;
                pass.accept_current(&journal, session.version.as_ref(), writer)
                    .map_err(map_incremental_error)?;
                Ok(ObjectStorePriorWriterResolveDto {
                    outcome: completed("objectStoreSync.prior.accepted"),
                    writer_id: request.writer_id,
                    accepted: true,
                    message_key: "objectStoreSync.prior.accepted".into(),
                })
            }
            ObjectStorePriorWriterDecisionDto::SubmitNewEdit => {
                let session = self.connect_write(context, &round)?;
                let (journal, pass) =
                    self.open_incremental(root, scope, installation, session.version.as_ref())?;
                let publisher = Publisher {
                    store: session.version.as_ref(),
                    writer_id: pass.state().scope.writer,
                    installation,
                };
                let (_pass, _count) = pass
                    .submit_new_edit(&journal, session.version.as_ref(), writer, &publisher)
                    .map_err(map_incremental_error)?;
                Ok(ObjectStorePriorWriterResolveDto {
                    outcome: completed("objectStoreSync.prior.submitted"),
                    writer_id: request.writer_id,
                    accepted: true,
                    message_key: "objectStoreSync.prior.submitted".into(),
                })
            }
        }
    }
}

fn prior_writer_dto(prior: &PriorWriter, catalog: &Catalog) -> ObjectStorePriorWriterDto {
    let pending = prior.pending();
    let retained_pending_operations = prior.retained.writer.pending().len()
        + prior
            .retained
            .writer
            .frozen()
            .map_or(0, |frozen| frozen.operations.len());
    let frozen_batch_id = prior.retained.writer.frozen().map(|frozen| frozen.batch_id);
    let terminal = prior
        .terminal
        .map(|receipt| ObjectStorePriorWriterTerminalDto {
            result: match receipt.result {
                Outcome::Applied => "applied".into(),
                Outcome::NotApplied => "not_applied".into(),
            },
            batch_id: receipt.batch_id,
            result_version: receipt.result_version,
        });
    let accepted = prior.accepted.is_some();
    let message_key = if pending {
        "objectStoreSync.prior.pending"
    } else if accepted {
        "objectStoreSync.prior.accepted"
    } else {
        "objectStoreSync.prior.ready"
    };
    ObjectStorePriorWriterDto {
        writer_id: prior.retained.scope.writer.to_string(),
        pending,
        retained_pending_operations,
        frozen_batch_id,
        terminal,
        accepted,
        differences: prior_differences(prior, catalog),
        message_key: message_key.into(),
    }
}

fn prior_differences(
    prior: &PriorWriter,
    catalog: &Catalog,
) -> Vec<ObjectStorePriorWriterDifferenceDto> {
    let covered = |id: Uuid| {
        prior.terminal.is_some_and(|receipt| {
            receipt.result == Outcome::Applied
                && prior.retained.writer.frozen().is_some_and(|frozen| {
                    frozen
                        .operations
                        .iter()
                        .any(|operation| operation.operation_id == id)
                })
        })
    };
    let mut operations: Vec<_> = prior
        .retained
        .writer
        .pending()
        .iter()
        .chain(
            prior
                .retained
                .writer
                .frozen()
                .into_iter()
                .flat_map(|frozen| &frozen.operations),
        )
        .filter(|operation| !covered(operation.operation_id))
        .collect();
    operations.sort_by_key(|operation| operation.operation_id);
    let mut differences = Vec::new();
    for operation in operations {
        let key = ObjectKey::of(&operation.local);
        let remote = catalog.get(key);
        if remote == Some(&operation.local) {
            continue;
        }
        let local_value = record_value(Some(&operation.local));
        let remote_value = record_value(remote);
        differences.push(ObjectStorePriorWriterDifferenceDto {
            kind: kind_name(operation.local.kind()).to_owned(),
            object_id: Some(record_object_id(&operation.local)),
            summary: format!("{} 与远端当前值不同", kind_name(operation.local.kind())),
            detail: None,
            local_value,
            remote_value,
        });
    }
    differences
}
