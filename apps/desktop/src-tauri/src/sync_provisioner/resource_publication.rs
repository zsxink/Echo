//! Prepare each object outside the SQLite writer, then recheck the claims
//! when projecting its directory journal. A batch shares the final SQL
//! transaction while retaining per-object recovery evidence.

use std::sync::Arc;

use echo_core::application::ports::{LibraryRepository, RemoteResourceTarget};
use echo_core::application::remote_resources::{PublishRemoteResources, RemoteResourcePublishDeps};
use echo_core::domain::ids::{LibraryRootId, OperationId};
use echo_core::domain::sync::{ObjectKey, SyncBinding};
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_sync::protocol::ResourceRefDto;
use echo_sync::resource_transfer::{FileResourceStore, ResourceTransferPort, TransferError};

use super::remote_apply::PrivateResourceReader;
use crate::sync_runtime::SyncRuntimeError;

enum AdmissionError {
    Object,
    Cycle(SyncRuntimeError),
}

impl From<SyncRuntimeError> for AdmissionError {
    fn from(error: SyncRuntimeError) -> Self {
        Self::Cycle(error)
    }
}

impl From<AdmissionError> for SyncRuntimeError {
    fn from(error: AdmissionError) -> Self {
        match error {
            AdmissionError::Object => Self::LibraryUnavailable,
            AdmissionError::Cycle(error) => error,
        }
    }
}

const fn publication_error(error: &echo_core::error::Error) -> AdmissionError {
    use echo_core::error::Error;
    match error {
        Error::Conflict { .. } | Error::Validation { .. } | Error::CorruptMedia { .. } => {
            AdmissionError::Object
        }
        _ => AdmissionError::Cycle(SyncRuntimeError::LibraryUnavailable),
    }
}

pub(super) fn publish_remote_resource_set(
    deps: RemoteResourcePublishDeps,
    database: &SqliteDatabase,
    store: &Arc<FileResourceStore>,
    binding: SyncBinding,
    root: LibraryRootId,
    object: ObjectKey,
    targets: &[RemoteResourceTarget],
) -> Result<(), SyncRuntimeError> {
    let operation = prepare_remote_resource_set(&deps, database, binding, root, object, targets)?;
    stage_remote_resource_set(&deps, database, store, binding, root, operation, targets)?;
    let publisher = PublishRemoteResources::new(deps);
    ensure_media_ready(
        publisher
            .resume(root, operation)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
            .media_ready,
    )
}

/// Publish one bounded batch of object resource sets.
///
/// Journals are prepared and resources staged per object, exactly like
/// [`publish_remote_resource_set`]. The completed associations then share one
/// persistence transaction (`finish_batch`) while every object keeps its own
/// directory commit, so recovery granularity and retry order do not change.
pub(super) fn publish_remote_resource_batch(
    deps: RemoteResourcePublishDeps,
    database: &SqliteDatabase,
    store: &Arc<FileResourceStore>,
    binding: SyncBinding,
    root: LibraryRootId,
    objects: &[(ObjectKey, Vec<RemoteResourceTarget>)],
) -> Result<PublicationBatch, SyncRuntimeError> {
    let mut operations = Vec::with_capacity(objects.len());
    let mut admitted = Vec::with_capacity(objects.len());
    let mut report = PublicationBatch::default();
    for (object, targets) in objects {
        let admission = prepare_remote_resource_set(
            &deps, database, binding, root, *object, targets,
        )
        .and_then(|operation| {
            stage_remote_resource_set(&deps, database, store, binding, root, operation, targets)?;
            Ok(operation)
        });
        match admission {
            Ok(operation) => {
                operations.push(operation);
                admitted.push(*object);
            }
            Err(AdmissionError::Cycle(SyncRuntimeError::ResourcePublicationPending)) => {
                report.pending.push(*object);
            }
            Err(AdmissionError::Object) => {
                report.pending.push(*object);
                report.failure = Some(SyncRuntimeError::LibraryUnavailable);
            }
            Err(AdmissionError::Cycle(error)) => return Err(error),
        }
    }
    let publisher = PublishRemoteResources::new(deps);
    let results = publisher
        .resume_batch(root, &operations)
        .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
    for (object, (_, result)) in admitted.into_iter().zip(results) {
        match result {
            Ok(outcome) if outcome.media_ready => report.completed += 1,
            Ok(_) => report.pending.push(object),
            Err(_) => {
                report.pending.push(object);
                report.failure = Some(SyncRuntimeError::LibraryUnavailable);
            }
        }
    }
    Ok(report)
}

#[derive(Default)]
pub(super) struct PublicationBatch {
    pub completed: usize,
    pub pending: Vec<ObjectKey>,
    pub failure: Option<SyncRuntimeError>,
}

const fn ensure_media_ready(media_ready: bool) -> Result<(), SyncRuntimeError> {
    if media_ready {
        Ok(())
    } else {
        Err(SyncRuntimeError::ResourcePublicationPending)
    }
}

fn prepare_remote_resource_set(
    deps: &RemoteResourcePublishDeps,
    database: &SqliteDatabase,
    binding: SyncBinding,
    root: LibraryRootId,
    object: ObjectKey,
    targets: &[RemoteResourceTarget],
) -> Result<OperationId, AdmissionError> {
    for operation in deps
        .journal
        .incomplete(root)
        .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
    {
        let publication = deps
            .journal
            .load(root, operation)
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
        if publication.object == object
            && publication.items.len() == targets.len()
            && publication
                .items
                .iter()
                .zip(targets)
                .all(|(item, target)| item.target.manifest == target.manifest)
        {
            return Ok(operation);
        }
    }
    let operation = database
        .planned_resource_operation(root, binding, object, targets)
        .map_err(|error| publication_error(&error))?;
    PublishRemoteResources::new(deps.clone())
        .prepare(root, operation, object, targets.to_vec())
        .map_err(|error| publication_error(&error))?;
    Ok(operation)
}

fn stage_remote_resource_set(
    deps: &RemoteResourcePublishDeps,
    database: &SqliteDatabase,
    store: &Arc<FileResourceStore>,
    binding: SyncBinding,
    root: LibraryRootId,
    operation: OperationId,
    targets: &[RemoteResourceTarget],
) -> Result<(), AdmissionError> {
    let publisher = PublishRemoteResources::new(deps.clone());
    let library = database
        .by_id(root)
        .map_err(|_| SyncRuntimeError::LibraryUnavailable)?
        .ok_or(SyncRuntimeError::LibraryUnavailable)?;
    for (index, target) in targets.iter().enumerate() {
        let resource = ResourceRefDto::from(&target.manifest);
        let mut reader: Box<dyn std::io::Read> = match store.verify_complete(binding, &resource) {
            Ok(()) => Box::new(PrivateResourceReader {
                store: store.clone(),
                binding,
                hash: target.manifest.digest.to_hex(),
                length: target.manifest.length,
                offset: 0,
            }),
            Err(TransferError::Unknown) => {
                let candidates =
                    super::local_resource_candidates(database, &library, &target.manifest)?;
                let file = super::verified_local_resource(
                    candidates,
                    &target.manifest.digest.to_hex(),
                    target.manifest.length,
                )?
                .ok_or(SyncRuntimeError::ResourcePublicationPending)?;
                Box::new(file)
            }
            Err(TransferError::Invalid | TransferError::Conflict) => {
                return Err(AdmissionError::Object)
            }
            Err(_) => return Err(SyncRuntimeError::LibraryUnavailable.into()),
        };
        publisher
            .stage(root, operation, index, reader.as_mut())
            .map_err(|error| publication_error(&error))?;
    }
    Ok(())
}
