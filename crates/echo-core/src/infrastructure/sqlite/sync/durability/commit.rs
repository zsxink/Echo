//! One directory-first commit/retry/error path for full and focused LAN capture.
use super::{
    capture_host_confirmation_delta, enrich_recovery_batch, page::RemotePage, publication,
    resource, HostConfirmationCapture,
};
use crate::application::ports::{
    ControlPlanePort, LibraryDurabilityPort, LibraryWriteSession, ProjectionReplayMode,
    RemoteResourcePublication,
};
use crate::domain::{
    ids::{LibraryRootId, OperationId},
    library::durability::{
        ChangeOrigin, CommitOutcome, CommitStatus, DurableResource, DurableStateChange,
        LibraryBatch, LibraryReplay, StateKey, StateNamespace, StateTarget,
    },
    library::LibraryId,
    sync::CommitCheckpoint,
};
use crate::error::Error;
use crate::infrastructure::sqlite::support::storage;
use crate::infrastructure::sqlite::{durability_backfill, durability_projection};
use crate::logging::SyncPhaseTimer;
use rusqlite::{Connection, Transaction};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Default)]
struct PreparedCapture<'a> {
    publication: Option<CommitCheckpoint>,
    publication_batch: Option<Vec<(CommitCheckpoint, Option<Uuid>)>>,
    resource_publication: Option<RemoteResourcePublication>,
    remote_page: Option<RemotePage<'a>>,
    host_confirmation: Option<HostConfirmationCapture<'a>>,
    /// Batch size for captures whose rows live only in SQL (generic
    /// projections). Set by [`commit_projection_batch`].
    batch_size: Option<usize>,
}

impl PreparedCapture<'_> {
    /// Static labels for the directory-commit timing event: which sync path,
    /// whether it carries media or metadata, and how many objects it covers.
    fn timing(&self, origin: ChangeOrigin) -> (&'static str, &'static str, usize) {
        if let Some(page) = self.remote_page.as_ref() {
            return ("remote_page_apply", "metadata", page.commits.len());
        }
        if let Some(checkpoints) = self.publication_batch.as_deref() {
            return (
                "host_confirmation_publish_batch",
                "metadata",
                checkpoints.len(),
            );
        }
        if self.publication.is_some() {
            return ("host_confirmation_publish", "metadata", 1);
        }
        if self.resource_publication.is_some() {
            return ("resource_publication", "media", 1);
        }
        if origin == ChangeOrigin::HostConfirmation {
            return (
                "host_confirmation_stage",
                "metadata",
                self.batch_size.unwrap_or(1),
            );
        }
        (
            "remote_projection",
            "metadata",
            self.batch_size.unwrap_or(1),
        )
    }

    fn build(
        self,
        durability: &dyn LibraryDurabilityPort,
        connection: &Connection,
        root: LibraryRootId,
        session: Option<&dyn LibraryWriteSession>,
        mut batch: LibraryBatch,
    ) -> Result<LibraryBatch, Error> {
        let Self {
            publication,
            publication_batch,
            resource_publication,
            remote_page,
            host_confirmation,
            ..
        } = self;
        let focused_batch = publication_batch
            .as_deref()
            .map(|checkpoints| {
                publication::capture_batch(
                    durability,
                    connection,
                    root,
                    batch.library_id,
                    checkpoints,
                )
            })
            .transpose()?
            .flatten();
        let focused = publication
            .map(|checkpoint| {
                publication::capture(durability, connection, root, batch.library_id, checkpoint)
            })
            .transpose()?
            .flatten();
        let focused_resource = match (resource_publication.as_ref(), session) {
            (Some(publication), Some(session)) => {
                resource::owner_is_covered(session.replay(), publication)?.then_some(publication)
            }
            _ => None,
        };
        let focused_page = match (remote_page.as_ref(), session) {
            (Some(page), Some(session)) => page.capture(
                connection,
                root,
                batch.library_id,
                batch.operation_id,
                session.replay(),
            )?,
            _ => None,
        };
        let focused_host = match host_confirmation.as_ref() {
            Some(capture) => capture_host_confirmation_delta(connection, root, capture)?,
            None => None,
        };
        if let Some(states) = focused_batch {
            batch.state.extend(states);
        } else if let Some(ledger) = focused {
            batch.state.push(ledger);
        } else if let Some(publication) = focused_resource {
            batch
                .state
                .push(resource::capture(connection, root, publication.operation)?);
        } else if let Some(page) = focused_page {
            batch = page;
        } else if let Some(delta) = focused_host {
            batch.records = delta.records;
            batch.state.extend(delta.state);
        } else {
            batch.records = durability_backfill::export_library_records(connection, root)?;
            enrich_recovery_batch(connection, root, &mut batch)?;
        }
        if let Some(location) = resource_publication.filter(|publication| publication.completed) {
            capture_resource_location(&mut batch, &location)?;
        }
        Ok(batch)
    }
}

pub(crate) fn commit_projection(
    control: Option<Arc<dyn ControlPlanePort>>,
    tx: Transaction<'_>,
    root: LibraryRootId,
    origin: ChangeOrigin,
    operation: Uuid,
) -> Result<(), Error> {
    commit_prepared_projection(
        control,
        tx,
        root,
        origin,
        operation,
        PreparedCapture::default(),
    )
}

pub(crate) fn commit_remote_page_projection(
    control: Option<Arc<dyn ControlPlanePort>>,
    tx: Transaction<'_>,
    root: LibraryRootId,
    operation: Uuid,
    page: RemotePage<'_>,
) -> Result<(), Error> {
    commit_prepared_projection(
        control,
        tx,
        root,
        ChangeOrigin::Remote,
        operation,
        PreparedCapture {
            remote_page: Some(page),
            ..PreparedCapture::default()
        },
    )
}

/// Persist one complete resource-publication transition before SQL exposes its
/// claims, stage, or completed physical association.
pub(crate) fn commit_resource_projection(
    control: Option<Arc<dyn ControlPlanePort>>,
    tx: Transaction<'_>,
    root: LibraryRootId,
    operation: Uuid,
    publication: RemoteResourcePublication,
) -> Result<(), Error> {
    commit_prepared_projection(
        control,
        tx,
        root,
        ChangeOrigin::Remote,
        operation,
        PreparedCapture {
            resource_publication: Some(publication),
            ..PreparedCapture::default()
        },
    )
}

pub(crate) fn commit_publication_projection(
    control: Option<Arc<dyn ControlPlanePort>>,
    tx: Transaction<'_>,
    root: LibraryRootId,
    operation: Uuid,
    checkpoint: CommitCheckpoint,
) -> Result<(), Error> {
    commit_prepared_projection(
        control,
        tx,
        root,
        ChangeOrigin::HostConfirmation,
        operation,
        PreparedCapture {
            publication: Some(checkpoint),
            ..PreparedCapture::default()
        },
    )
}

pub(crate) fn commit_publication_batch_projection(
    control: Option<Arc<dyn ControlPlanePort>>,
    tx: Transaction<'_>,
    root: LibraryRootId,
    operation: Uuid,
    checkpoints: Vec<(CommitCheckpoint, Option<Uuid>)>,
) -> Result<(), Error> {
    commit_prepared_projection(
        control,
        tx,
        root,
        ChangeOrigin::HostConfirmation,
        operation,
        PreparedCapture {
            publication_batch: Some(checkpoints),
            ..PreparedCapture::default()
        },
    )
}

/// Persist one host-confirmation stage using only the batch's incremental
/// after-image; the full capture remains the fallback inside `build`.
pub(crate) fn commit_host_confirmation_projection(
    control: Option<Arc<dyn ControlPlanePort>>,
    tx: Transaction<'_>,
    root: LibraryRootId,
    operation: Uuid,
    capture: HostConfirmationCapture<'_>,
) -> Result<(), Error> {
    commit_prepared_projection(
        control,
        tx,
        root,
        ChangeOrigin::HostConfirmation,
        operation,
        PreparedCapture {
            host_confirmation: Some(capture),
            ..PreparedCapture::default()
        },
    )
}

/// Batch variant of [`commit_host_confirmation_projection`].
pub(crate) fn commit_host_confirmation_batch_projection(
    control: Option<Arc<dyn ControlPlanePort>>,
    tx: Transaction<'_>,
    root: LibraryRootId,
    operation: Uuid,
    capture: HostConfirmationCapture<'_>,
) -> Result<(), Error> {
    let batch_size = capture.entries.len();
    commit_prepared_projection(
        control,
        tx,
        root,
        ChangeOrigin::HostConfirmation,
        operation,
        PreparedCapture {
            host_confirmation: Some(capture),
            batch_size: Some(batch_size),
            ..PreparedCapture::default()
        },
    )
}

/// SQL has only planned the result; directory persistence precedes its commit.
fn commit_prepared_projection(
    control: Option<Arc<dyn ControlPlanePort>>,
    tx: Transaction<'_>,
    root: LibraryRootId,
    origin: ChangeOrigin,
    operation: Uuid,
    capture: PreparedCapture<'_>,
) -> Result<(), Error> {
    let Some(control) = control else {
        // Isolated repository contracts only. Production always installs this.
        #[cfg(test)]
        return tx.commit().map_err(storage);
        #[cfg(not(test))]
        return Err(Error::unavailable(
            "library durability",
            "directory commit adapter is not configured",
        ));
    };
    let (operation_label, path_kind, batch_size) = capture.timing(origin);
    let manifest = control
        .read_manifest(root)?
        .ok_or_else(|| Error::conflict("LAN write requires a portable library manifest"))?;
    let durability = control.durability().ok_or_else(|| {
        Error::unavailable(
            "library durability",
            "directory commit adapter is not configured",
        )
    })?;
    // Keep the authenticated base protected through capture and publication.
    // In particular, a focused resource transition must not race a later owner
    // after-image while deciding that no business record needs to be exported.
    // Host confirmations use the same exclusive session as remote applies: the
    // authenticated journal is advanced without re-auditing every materialized
    // byte, and `project_directory_head` materializes the new commit in the SQL
    // transaction that publishes it.
    let directory = SyncPhaseTimer::new("directory_commit", operation_label, path_kind, batch_size);
    let mut session = durability.begin_write(root)?;
    // Query uncertain operations before capture. A saved immutable batch always
    // wins over fresh clocks, later SQL facts, or a newly available optimization.
    // A prepared-only operation is *not* saved: its marker was never published,
    // so it still has to be planned and committed, and `commit` enforces that the
    // frozen prepared body matches this attempt.
    let saved = durability.operation_status(root, operation)?;
    let batch = if saved.is_some_and(|outcome| outcome.status != CommitStatus::NotSaved) {
        let saved = durability
            .read_operation(root, operation)?
            .ok_or_else(|| {
                Error::conflict("saved LAN operation is absent from the verified directory chain")
            })?
            .batch;
        if let Some(checkpoint) = capture.publication {
            if !publication::matches_saved(&tx, manifest.library_id, checkpoint, &saved)? {
                return Err(Error::conflict(
                    "saved publication operation belongs to another ledger",
                ));
            }
        }
        if let Some(checkpoints) = capture.publication_batch.as_deref() {
            if !publication::matches_saved_batch(&tx, manifest.library_id, checkpoints, &saved)? {
                return Err(Error::conflict(
                    "saved publication batch belongs to another ledger",
                ));
            }
        }
        saved
    } else {
        capture.build(
            durability,
            &tx,
            root,
            session.as_deref(),
            LibraryBatch::new(operation, manifest.library_id, origin, vec![]),
        )?
    };
    batch.validate()?;
    let outcome = match session.as_mut() {
        Some(session) => session.commit(&batch)?,
        None => durability.commit(root, &batch)?,
    };
    // SQL projection may acquire other write capabilities. Its file writer
    // permit must be released before the callback, including on saved retries.
    drop(session);
    drop(directory);
    let authority = control.clone();
    let (outcome, projected) = crate::application::library_commit::project_committed(
        control.as_ref(),
        root,
        &batch,
        outcome,
        move |_| {
            project_directory_head(tx, authority.as_ref(), root, origin == ChangeOrigin::Remote)
        },
    )?;
    if projected.is_none() {
        let operation = OperationId::from_uuid(operation);
        let reason = Error::unavailable(
            "LAN projection",
            outcome
                .reason
                .unwrap_or_else(|| "saved directory operation requires recovery".to_owned()),
        );
        return Err(if outcome.status == CommitStatus::SavedPendingRecovery {
            Error::saved_pending_recovery(operation, reason)
        } else {
            Error::saved_pending_projection(operation, reason)
        });
    }
    Ok(())
}

/// Directory-first half of a resource-publication transition.
///
/// Runs on the caller's thread, deliberately outside the SQLite writer
/// transaction: the directory journal write and its `sync_all` may take as long
/// as the filesystem needs without holding the single SQL writer. The caller
/// applies the SQL rows and projects the returned batch in a short IMMEDIATE
/// transaction afterwards, re-checking the binding and declaration there.
///
/// A saved operation is returned unchanged so a retry never publishes a second
/// directory commit; `commit` itself rejects a prepared body that differs.
pub(crate) fn commit_resource_transition(
    control: &Arc<dyn ControlPlanePort>,
    connection: &Connection,
    root: LibraryRootId,
    operation: Uuid,
    publication: &RemoteResourcePublication,
) -> Result<(LibraryBatch, CommitOutcome), Error> {
    let manifest = control
        .read_manifest(root)?
        .ok_or_else(|| Error::conflict("LAN write requires a portable library manifest"))?;
    let durability = control.durability().ok_or_else(|| {
        Error::unavailable(
            "library durability",
            "directory commit adapter is not configured",
        )
    })?;
    if let Some(outcome) = durability.operation_status(root, operation)? {
        if outcome.status != CommitStatus::NotSaved {
            if outcome.status == CommitStatus::SavedPendingRecovery {
                // A previous attempt published this directory operation but
                // stopped before coverage or SQL. Catch the materialization up
                // from the authenticated journal, without the SQL writer, so
                // the retry can project the same batch instead of failing
                // forever on an uncovered saved operation.
                durability.replay_projection(root, ProjectionReplayMode::Materialize)?;
            }
            let outcome = durability
                .operation_status(root, operation)?
                .ok_or_else(|| {
                    Error::conflict("saved LAN operation disappeared from the directory chain")
                })?;
            let batch = durability
                .read_operation(root, operation)?
                .ok_or_else(|| {
                    Error::conflict(
                        "saved LAN operation is absent from the verified directory chain",
                    )
                })?
                .batch;
            return Ok((batch, outcome));
        }
    }
    let directory = SyncPhaseTimer::new("directory_commit", "resource_publication", "media", 1);
    let mut session = durability.begin_write(root)?;
    let batch = resource_transition_batch(
        connection,
        root,
        manifest.library_id,
        operation,
        publication,
        session.as_ref().map(|session| session.replay().as_ref()),
    )?;
    batch.validate()?;
    let outcome = match session.as_mut() {
        Some(session) => session.commit(&batch)?,
        None => durability.commit(root, &batch)?,
    };
    // Release the directory writer guard before the caller enqueues the SQL
    // writer request: the two serial boundaries must never wait on each other.
    drop(session);
    drop(directory);
    Ok((batch, outcome))
}

fn resource_transition_batch(
    connection: &Connection,
    root: LibraryRootId,
    library_id: LibraryId,
    operation: Uuid,
    publication: &RemoteResourcePublication,
    replay: Option<&LibraryReplay>,
) -> Result<LibraryBatch, Error> {
    let mut batch = LibraryBatch::new(operation, library_id, ChangeOrigin::Remote, vec![]);
    // The transition evidence is built from the in-memory publication: the SQL
    // row does not exist yet, so it cannot be read back from this connection.
    let evidence = resource::from_publication(root, publication.operation, publication)?;
    let covered = match replay {
        Some(replay) => resource::owner_is_covered(replay, publication)?,
        None => false,
    };
    if !covered {
        // The owner's logical value is not in the authenticated journal yet;
        // keep the compatibility capture so a rebuilt database still has it.
        batch.records = durability_backfill::export_library_records(connection, root)?;
        enrich_recovery_batch(connection, root, &mut batch)?;
    }
    if !batch.state.iter().any(|state| state.id == evidence.id) {
        batch.state.push(evidence);
    }
    if publication.completed {
        capture_resource_location(&mut batch, publication)?;
    }
    Ok(batch)
}

/// SQL half of a resource-publication transition: the directory commit already
/// happened, so this transaction only applies rows and advances the projection.
pub(crate) fn apply_resource_projection(
    control: Option<Arc<dyn ControlPlanePort>>,
    tx: Transaction<'_>,
    root: LibraryRootId,
    operation: Uuid,
    committed: (LibraryBatch, CommitOutcome),
) -> Result<(), Error> {
    let Some(control) = control else {
        // Isolated repository contracts only. Production always installs this.
        #[cfg(test)]
        return tx.commit().map_err(storage);
        #[cfg(not(test))]
        return Err(Error::unavailable(
            "library durability",
            "directory commit adapter is not configured",
        ));
    };
    let (batch, outcome) = committed;
    let authority = control.clone();
    let (outcome, projected) = crate::application::library_commit::project_committed(
        control.as_ref(),
        root,
        &batch,
        outcome,
        move |_| project_directory_head(tx, authority.as_ref(), root, true),
    )?;
    if projected.is_none() {
        let operation = OperationId::from_uuid(operation);
        let reason = Error::unavailable(
            "LAN projection",
            outcome
                .reason
                .unwrap_or_else(|| "saved directory operation requires recovery".to_owned()),
        );
        return Err(if outcome.status == CommitStatus::SavedPendingRecovery {
            Error::saved_pending_recovery(operation, reason)
        } else {
            Error::saved_pending_projection(operation, reason)
        });
    }
    Ok(())
}

fn project_directory_head(
    tx: Transaction<'_>,
    authority: &dyn ControlPlanePort,
    root: LibraryRootId,
    authenticated_session: bool,
) -> Result<(), Error> {
    project_directory_head_tx(&tx, authority, root, authenticated_session)?;
    tx.commit().map_err(storage)
}

/// SQL half of several already directory-committed resource transitions.
///
/// Every transition has its own recoverable directory commit; sharing one
/// IMMEDIATE transaction here bounds the number of SQL commits per publication
/// batch without changing the recovery granularity. The caller has already
/// applied the per-object rows in `tx`.
pub(crate) fn apply_resource_projection_batch(
    control: Option<Arc<dyn ControlPlanePort>>,
    tx: Transaction<'_>,
    root: LibraryRootId,
    committed: &[(OperationId, LibraryBatch, CommitOutcome)],
) -> Result<(), Error> {
    let Some(control) = control else {
        // Isolated repository contracts only. Production always installs this.
        #[cfg(test)]
        return tx.commit().map_err(storage);
        #[cfg(not(test))]
        return Err(Error::unavailable(
            "library durability",
            "directory commit adapter is not configured",
        ));
    };
    let durability = control
        .durability()
        .ok_or_else(|| Error::unavailable("library durability", "adapter is unavailable"))?;
    for (operation, batch, outcome) in committed {
        if outcome.status == CommitStatus::SavedPendingRecovery {
            return Err(Error::saved_pending_recovery(
                *operation,
                Error::unavailable(
                    "library recovery",
                    "directory materialization remains pending",
                ),
            ));
        }
        // Planned rows are not yet visible; the operation must already exist in
        // the verified directory chain.
        durability
            .read_operation(root, batch.operation_id)?
            .ok_or_else(|| Error::conflict("committed operation missing from verified library"))?;
    }
    project_directory_head_tx(&tx, control.as_ref(), root, true)?;
    tx.commit().map_err(storage)
}

fn project_directory_head_tx(
    tx: &Transaction<'_>,
    authority: &dyn ControlPlanePort,
    root: LibraryRootId,
    authenticated_session: bool,
) -> Result<(), Error> {
    // Planned rows are not yet visible. Remote sync holds a verified session
    // through its commit, so an authenticated journal replay avoids another
    // full tree audit while keeping the watermark and visible set in this one
    // SQL commit. Host confirmations advance the same rebuildable projection
    // incrementally: materialization is still published here, but existing
    // materialized bytes are audited only by startup and explicit recovery.
    let durability = authority
        .durability()
        .ok_or_else(|| Error::unavailable("library durability", "adapter is unavailable"))?;
    let replay = if authenticated_session {
        durability.replay_projection(root, ProjectionReplayMode::ReadOnly)?
    } else {
        durability.replay_projection(root, ProjectionReplayMode::Materialize)?
    };
    durability_backfill::verify_covered_watermark(tx, root, &replay, Some(authority))?;
    durability_projection::project_commits_in_transaction(tx, root, &replay)?;
    Ok(())
}

fn capture_resource_location(
    batch: &mut LibraryBatch,
    location: &RemoteResourcePublication,
) -> Result<(), Error> {
    batch.resources = location
        .items
        .iter()
        .map(|item| DurableResource {
            relative_path: item.local_path.clone(),
            content_hash: item.target.manifest.digest.to_hex(),
            byte_length: item.target.manifest.length,
        })
        .collect();
    let raw = serde_json::to_string(&location).map_err(storage)?;
    batch.state.push(DurableStateChange::scoped(
        StateKey {
            namespace: StateNamespace::Library { library_id: batch.library_id },
            target: StateTarget::ResourceLocation { object: location.object },
        },
        serde_json::json!({"schema":"echo.library.resource-location.v1", "operation":location.operation,
            "publication":location,"original_body":raw,"completed":true}),
    )?);
    Ok(())
}
