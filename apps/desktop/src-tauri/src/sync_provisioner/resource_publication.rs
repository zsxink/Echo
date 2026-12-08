//! Publishes peer-uploaded resource bytes into the host library.
//!
//! One media file travels the following path; each step is tagged with what it
//! actually holds — a SQLite writer transaction, a directory reliable commit,
//! or media IO. The use case itself lives in
//! `echo_core::application::remote_resources`.
//!
//! 1. `prepare` → journal `prepare`: **SQLite writer transaction** recording
//!    the immutable declaration, target claims and planned items. The same
//!    transaction performs a **directory reliable commit** first
//!    (`durability::commit_resource_projection` → `durability.commit` with
//!    `ChangeOrigin::Remote`), so the directory journal is durable before SQL
//!    exposes the rows.
//! 2. `stage` → **media IO**: the blob is streamed into the staging path and
//!    the full length plus BLAKE3 are verified. Only afterwards does
//!    `journal.save` take a **SQLite writer transaction** (with the same
//!    directory-first commit) to record the validated stage. The writer is not
//!    held while bytes are copied.
//! 3. `resume` / `publish_item` → **media IO** per item: the staging file is
//!    verified, renamed onto its immutable local path, then hashed again.
//!    `journal.save` records `Published` in a **SQLite writer transaction**
//!    with the directory-first commit. Once every item is published, all
//!    target and previous-version hashes are re-verified.
//! 4. `journal.finish` → **SQLite writer transaction**: writes completed
//!    locations, marks resources available and releases claims, again preceded
//!    by the **directory reliable commit**. `cleanup_completed_staging` then
//!    hashes and removes redundant staging copies.
//!
//! The directory commit currently runs *inside* the caller's IMMEDIATE SQLite
//! transaction in `SqliteWriteActor::run` (see
//! `crates/echo-core/src/infrastructure/sqlite/sync/durability/commit.rs`),
//! i.e. while the single SQLite writer is held. Any second writer request waits
//! for the whole directory commit, not just for the SQL statements.
//! `PUBLICATION_LOCK` additionally serializes these transitions across callers.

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

pub(super) fn publish_remote_resource_set(
    deps: RemoteResourcePublishDeps,
    database: &SqliteDatabase,
    store: &Arc<FileResourceStore>,
    binding: SyncBinding,
    root: LibraryRootId,
    object: ObjectKey,
    targets: &[RemoteResourceTarget],
) -> Result<(), SyncRuntimeError> {
    let operation = prepare_remote_resource_set(&deps, root, object, targets)?;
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
        let operation = prepare_remote_resource_set(&deps, root, *object, targets)?;
        match stage_remote_resource_set(&deps, database, store, binding, root, operation, targets) {
            Ok(()) => {
                operations.push(operation);
                admitted.push(*object);
            }
            Err(SyncRuntimeError::ResourcePublicationPending) => report.pending.push(*object),
            Err(error) => return Err(error),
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
    root: LibraryRootId,
    object: ObjectKey,
    targets: &[RemoteResourceTarget],
) -> Result<OperationId, SyncRuntimeError> {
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
    let operation = OperationId::new();
    PublishRemoteResources::new(deps.clone())
        .prepare(root, operation, object, targets.to_vec())
        .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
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
) -> Result<(), SyncRuntimeError> {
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
            Err(_) => return Err(SyncRuntimeError::LibraryUnavailable),
        };
        publisher
            .stage(root, operation, index, reader.as_mut())
            .map_err(|_| SyncRuntimeError::LibraryUnavailable)?;
    }
    Ok(())
}
