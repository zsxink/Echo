//! Confirmed cleanup execution, interrupted-task recovery and generation
//! recheck. Preflight is recomputed under the lock; every batch re-verifies the
//! lock and candidate protection before issuing a conditional delete.
use super::inventory::inspect;
use super::lock::{acquire_lock, publish_exit, LockCheck, MaintenanceLock};
use super::types::{
    ensure_snapshot_matches, CleanupOptions, CleanupReport, CleanupSelection, DeleteResult,
    IssuedDelete, Rechecked, SpacePreview, StopReason,
};
use super::{checked_keys, recheck_catalog, require_normal, MaintenanceError};
use crate::application::object_store::Catalog;
use crate::application::ports::object_store::maintenance::MaintenanceStore;
use crate::application::ports::object_store::{Snapshot, StoreError, VersionStore};
use crate::domain::object_store::maintenance::{CleanupCandidate, PreflightFailure};
use crate::domain::object_store::{MaintenancePurpose, Mode, ProtocolError};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub struct Cleanup<'a> {
    pub version: &'a dyn VersionStore,
    pub store: &'a dyn MaintenanceStore,
    pub options: &'a CleanupOptions,
}

impl Cleanup<'_> {
    /// Read-only inventory. Failures are reported inside the preview with
    /// unknown usage and no deletable candidates.
    ///
    /// # Errors
    /// Reports a missing or unreadable root; object-level failures stay in
    /// `SpacePreview::failure`.
    pub fn preview(&self) -> Result<SpacePreview, MaintenanceError> {
        let snapshot = self
            .version
            .head(None)?
            .ok_or(MaintenanceError::MissingRoot)?;
        Ok(inspect(self.version, self.store, &snapshot, self.options))
    }

    /// Execute one explicitly confirmed cleanup. The preview is validated
    /// against the current root, then the exclusive lock is taken and the full
    /// inventory is recomputed before any delete request.
    ///
    /// # Errors
    /// Refuses incomplete previews, stale roots, stale selections, active
    /// maintenance tasks and invalid batch sizes.
    pub fn confirm(
        &self,
        preview: &SpacePreview,
        selection: &CleanupSelection,
    ) -> Result<CleanupReport, MaintenanceError> {
        if !preview.complete {
            let failure = preview
                .failure
                .clone()
                .unwrap_or(PreflightFailure::ProtectionIncomplete);
            return Err(MaintenanceError::Preflight {
                failure,
                lock_released: true,
            });
        }
        if !(1..=1024).contains(&self.options.batch_size) {
            return Err(MaintenanceError::invalid(
                "cleanup batch size must be between 1 and 1024",
            ));
        }
        let confirmed = checked_keys(selection, preview);
        let preview_candidates: BTreeMap<&str, &CleanupCandidate> = preview
            .candidates
            .iter()
            .map(|candidate| (candidate.key.as_str(), candidate))
            .collect();
        for key in &confirmed {
            if !preview_candidates.contains_key(key.as_str()) {
                return Err(MaintenanceError::StaleSelection);
            }
        }
        let current = self
            .version
            .head(None)?
            .ok_or(MaintenanceError::MissingRoot)?;
        require_normal(&current.head)?;
        ensure_snapshot_matches(&preview.root, &current)?;
        let task_id = Uuid::new_v4();
        let lock = acquire_lock(self.version, &current, task_id, MaintenancePurpose::Cleanup)?;
        let fresh = inspect(self.version, self.store, &lock.snapshot(), self.options);
        if !fresh.complete {
            let failure = fresh
                .failure
                .unwrap_or(PreflightFailure::ProtectionIncomplete);
            let released = release_lock(self.version, &lock);
            return Err(MaintenanceError::Preflight {
                failure,
                lock_released: released,
            });
        }
        let fresh_candidates: BTreeMap<&str, &CleanupCandidate> = fresh
            .candidates
            .iter()
            .map(|candidate| (candidate.key.as_str(), candidate))
            .collect();
        let mut selected = Vec::with_capacity(confirmed.len());
        for key in &confirmed {
            let Some(current) = fresh_candidates.get(key.as_str()) else {
                let _ = release_lock(self.version, &lock);
                return Err(MaintenanceError::StaleSelection);
            };
            let preview_candidate = preview_candidates[key.as_str()];
            if current.token != preview_candidate.token
                || current.byte_len != preview_candidate.byte_len
                || current.kind != preview_candidate.kind
            {
                let _ = release_lock(self.version, &lock);
                return Err(MaintenanceError::StaleSelection);
            }
            selected.push((*current).clone());
        }
        selected.sort_by(|left, right| left.key.cmp(&right.key));
        Ok(self.execute(&lock, selected))
    }

    fn execute(&self, lock: &MaintenanceLock, selected: Vec<CleanupCandidate>) -> CleanupReport {
        let mut report = CleanupReport {
            task_id: lock.task_id,
            issued: Vec::new(),
            pending: Vec::new(),
            remaining: Vec::new(),
            stop: StopReason::Completed,
            released: false,
            recovery_required: false,
            root_changed: false,
            generation_changed: false,
            exit: None,
        };
        let mut remaining = selected.into_iter();
        loop {
            let mut batch = Vec::new();
            while batch.len() < self.options.batch_size {
                let Some(candidate) = remaining.next() else {
                    break;
                };
                batch.push(candidate);
            }
            if batch.is_empty() {
                break;
            }
            if let Err(stop) = self.verify_root(lock) {
                Self::stop_before_batch(&mut report, stop, &batch, remaining);
                return report;
            }
            if let Err(stop) = self.verify_protection(&batch) {
                Self::stop_before_batch(&mut report, stop, &batch, remaining);
                return report;
            }
            let mut index = 0;
            while index < batch.len() {
                let candidate = &batch[index];
                match self.store.delete_object(&candidate.key, &candidate.token) {
                    Ok(()) => {
                        report.issued.push(IssuedDelete {
                            key: candidate.key.clone(),
                            token: candidate.token.clone(),
                            result: DeleteResult::Deleted,
                        });
                        index += 1;
                    }
                    Err(error) => {
                        let result = delete_result(error);
                        let issued = IssuedDelete {
                            key: candidate.key.clone(),
                            token: candidate.token.clone(),
                            result,
                        };
                        if result == DeleteResult::Unknown {
                            report.pending.push(issued.clone());
                        }
                        report.issued.push(issued);
                        report.remaining.extend(batch[index + 1..].iter().cloned());
                        report.remaining.extend(remaining);
                        report.stop = stop_from_delete(result);
                        report.recovery_required = true;
                        return report;
                    }
                }
            }
        }
        match publish_exit(
            self.version,
            &lock.head,
            &lock.token,
            lock.task_id,
            lock.purpose,
        ) {
            Ok(exit) => {
                report.released = true;
                report.exit = Some(exit);
            }
            Err(MaintenanceError::GenerationChanged) => {
                report.stop = StopReason::GenerationChanged;
                report.generation_changed = true;
            }
            Err(MaintenanceError::StaleRoot) => {
                report.stop = StopReason::RootChanged;
                report.root_changed = true;
            }
            Err(MaintenanceError::Store(error)) => {
                report.stop = stop_from_store(error);
                report.recovery_required = true;
            }
            Err(_) => {
                report.stop = StopReason::ExitFailed;
                report.recovery_required = true;
            }
        }
        report
    }

    fn verify_root(&self, lock: &MaintenanceLock) -> Result<(), StopReason> {
        let current = self
            .version
            .head(None)
            .map_err(stop_from_store)?
            .ok_or(StopReason::RootChanged)?;
        lock.verify(&current).map_err(|check| match check {
            LockCheck::GenerationChanged => StopReason::GenerationChanged,
            LockCheck::RootChanged => StopReason::RootChanged,
        })
    }

    fn verify_protection(&self, batch: &[CleanupCandidate]) -> Result<(), StopReason> {
        let uploads = self
            .store
            .list_multipart_uploads("")
            .map_err(stop_from_store)?;
        let active: BTreeSet<&str> = uploads.iter().map(|upload| upload.key.as_str()).collect();
        for candidate in batch {
            if active.contains(candidate.key.as_str()) {
                return Err(StopReason::ProtectionChanged);
            }
            match self.store.head_object(&candidate.key) {
                Ok(meta)
                    if meta.token == candidate.token && meta.byte_len == candidate.byte_len => {}
                Ok(_) => return Err(StopReason::ProtectionChanged),
                Err(StoreError::Missing) => return Err(StopReason::Missing),
                Err(error) => return Err(stop_from_store(error)),
            }
        }
        Ok(())
    }

    fn stop_before_batch(
        report: &mut CleanupReport,
        stop: StopReason,
        batch: &[CleanupCandidate],
        remaining: impl Iterator<Item = CleanupCandidate>,
    ) {
        report.stop = stop;
        report.root_changed = stop == StopReason::RootChanged;
        report.generation_changed = stop == StopReason::GenerationChanged;
        report.recovery_required = !matches!(
            stop,
            StopReason::RootChanged | StopReason::GenerationChanged
        );
        report.remaining.extend(batch.iter().cloned());
        report.remaining.extend(remaining);
    }
}

fn release_lock(version: &dyn VersionStore, lock: &MaintenanceLock) -> bool {
    publish_exit(version, &lock.head, &lock.token, lock.task_id, lock.purpose).is_ok()
}

const fn delete_result(error: StoreError) -> DeleteResult {
    match error {
        StoreError::Denied => DeleteResult::Denied,
        StoreError::Changed => DeleteResult::Changed,
        StoreError::Missing => DeleteResult::Missing,
        StoreError::Incompatible | StoreError::Invalid => DeleteResult::Unsupported,
        StoreError::Protocol(_)
        | StoreError::Unknown
        | StoreError::Unavailable
        | StoreError::Cancelled => DeleteResult::Unknown,
    }
}

const fn stop_from_delete(result: DeleteResult) -> StopReason {
    match result {
        DeleteResult::Deleted => StopReason::Completed,
        DeleteResult::Denied => StopReason::Denied,
        DeleteResult::Changed => StopReason::Changed,
        DeleteResult::Missing => StopReason::Missing,
        DeleteResult::Unsupported => StopReason::Unsupported,
        DeleteResult::Unknown => StopReason::Unknown,
    }
}

const fn stop_from_store(error: StoreError) -> StopReason {
    match error {
        StoreError::Denied => StopReason::Denied,
        StoreError::Changed => StopReason::Changed,
        StoreError::Missing => StopReason::Missing,
        StoreError::Incompatible | StoreError::Invalid | StoreError::Protocol(_) => {
            StopReason::Unsupported
        }
        StoreError::Unknown | StoreError::Unavailable | StoreError::Cancelled => {
            StopReason::Unknown
        }
    }
}

/// Explicitly recover an interrupted maintenance task from an observed root.
/// The condition is the observed `ETag`, so a newer lock cannot be stolen. The
/// successor rotates to a fresh resource space and publication ID.
///
/// # Errors
/// Rejects non-maintenance roots, stale observations and ambiguous results.
pub fn recover_interrupted(
    version: &dyn VersionStore,
    expected: &Snapshot,
) -> Result<super::MaintenanceExit, MaintenanceError> {
    let task = expected
        .head
        .maintenance
        .ok_or_else(|| MaintenanceError::invalid("root is not in maintenance"))?;
    if expected.head.mode != Mode::Maintenance {
        return Err(MaintenanceError::invalid("root is not in maintenance"));
    }
    publish_exit(
        version,
        &expected.head,
        &expected.token,
        task.task_id,
        task.purpose,
    )
}

/// Convenience for an explicit recovery action after reading the current root.
///
/// # Errors
/// Same as [`recover_interrupted`]; refuses a normal root.
pub fn recover_latest(
    version: &dyn VersionStore,
) -> Result<super::MaintenanceExit, MaintenanceError> {
    let snapshot = version.head(None)?.ok_or(MaintenanceError::MissingRoot)?;
    recover_interrupted(version, &snapshot)
}

/// Fully reload a catalog after reconnecting or observing a generation
/// change. Previously tombstoned identities reappearing as live records are
/// reported for review instead of being treated as new.
///
/// # Errors
/// Rejects rollback within the same generation and corrupt roots.
pub fn recheck_after_generation(
    version: &dyn VersionStore,
    previous: &Catalog,
) -> Result<Rechecked, MaintenanceError> {
    let snapshot = version.head(None)?.ok_or(MaintenanceError::MissingRoot)?;
    let before = &previous.snapshot().head;
    if before.library_id == snapshot.head.library_id
        && before.generation == snapshot.head.generation
        && (snapshot.head.version < before.version
            || (snapshot.head.version == before.version && snapshot.head != *before))
    {
        return Err(MaintenanceError::Protocol(ProtocolError::Transition));
    }
    let catalog = Catalog::read(version, snapshot.clone())?;
    Ok(recheck_catalog(previous, snapshot, catalog))
}
