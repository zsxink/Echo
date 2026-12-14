//! Bounded completed-journal cleanup and declaration-scoped publication retry.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use echo_core::application::ports::RemoteResourceTarget;
use echo_core::application::remote_resources::{PublishRemoteResources, RemoteResourcePublishDeps};
use echo_core::domain::ids::{LibraryRootId, OperationId};
use echo_core::domain::sync::{ObjectKey, SyncBinding};
use echo_core::error::Error;
use echo_core::infrastructure::sqlite::SqliteDatabase;
use echo_sync::resource_transfer::FileResourceStore;

use super::NativeSyncProvisioner;
use crate::sync_runtime::SyncRuntimeError;

struct Retry {
    declaration: [u8; 32],
    failures: u32,
    next: Instant,
}

#[derive(Clone, Copy)]
struct Scan {
    root: LibraryRootId,
    selection: u64,
    cursor: Option<OperationId>,
}

#[derive(Default)]
enum ScanPhase {
    #[default]
    Ready,
    Running,
    RetryAt(Instant),
}

#[derive(Default)]
struct Sweep {
    cursor: Option<OperationId>,
    phase: ScanPhase,
    rescan: bool,
    transient_error: bool,
}

#[derive(Default)]
pub(super) struct Maintenance {
    root: Option<LibraryRootId>,
    binding: Option<SyncBinding>,
    selection: u64,
    retries: HashMap<ObjectKey, Retry>,
    sweep: Option<Sweep>,
}

impl Maintenance {
    fn select_root(&mut self, root: LibraryRootId) {
        if self.root != Some(root) {
            *self = Self {
                root: Some(root),
                selection: self.selection.wrapping_add(1),
                sweep: Some(Sweep::default()),
                ..Self::default()
            };
        }
    }

    pub(super) fn dirty(&mut self, root: LibraryRootId) {
        if self.root != Some(root) {
            // A detached worker may finish for an old root. Selecting that
            // root again starts a fresh scan.
            return;
        }
        if let Some(sweep) = self.sweep.as_mut() {
            sweep.rescan = true;
            if matches!(sweep.phase, ScanPhase::RetryAt(_)) {
                sweep.phase = ScanPhase::Ready;
            }
        } else {
            self.sweep = Some(Sweep::default());
        }
    }

    pub(super) fn retain_pending(
        &mut self,
        root: LibraryRootId,
        binding: SyncBinding,
        pending: &HashSet<ObjectKey>,
    ) {
        self.select_root(root);
        if self.binding != Some(binding) {
            self.binding = Some(binding);
            self.retries.clear();
        }
        self.retries.retain(|object, _| pending.contains(object));
    }

    pub(super) fn ready(&mut self, object: ObjectKey, declaration: [u8; 32], now: Instant) -> bool {
        if self
            .retries
            .get(&object)
            .is_some_and(|retry| retry.declaration != declaration)
        {
            self.retries.remove(&object);
        }
        self.retries
            .get(&object)
            .is_none_or(|retry| now >= retry.next)
    }

    pub(super) fn failed(&mut self, object: ObjectKey, declaration: [u8; 32], now: Instant) {
        let retry = self.retries.entry(object).or_insert(Retry {
            declaration,
            failures: 0,
            next: now,
        });
        retry.declaration = declaration;
        retry.failures = retry.failures.saturating_add(1);
        let seconds = (5_u64 << retry.failures.saturating_sub(1).min(4)).min(60);
        retry.next = now + Duration::from_secs(seconds);
    }

    pub(super) fn clear_retry(&mut self, object: ObjectKey) {
        self.retries.remove(&object);
    }

    pub(super) fn matches(&self, root: LibraryRootId, binding: SyncBinding) -> bool {
        self.root == Some(root) && self.binding == Some(binding)
    }

    pub(super) fn retry_delay(&self, now: Instant) -> Option<Duration> {
        self.retries
            .values()
            .map(|retry| retry.next.saturating_duration_since(now))
            .min()
    }

    #[cfg(test)]
    pub(super) fn set_retry_deadlines(&mut self, deadline: Instant) {
        for retry in self.retries.values_mut() {
            retry.next = deadline;
        }
    }

    fn start_scan(&mut self, root: LibraryRootId) -> Option<Scan> {
        self.select_root(root);
        let sweep = self.sweep.as_mut()?;
        if matches!(sweep.phase, ScanPhase::Running)
            || matches!(sweep.phase, ScanPhase::RetryAt(at) if at > Instant::now())
        {
            return None;
        }
        sweep.phase = ScanPhase::Running;
        Some(Scan {
            root,
            selection: self.selection,
            cursor: sweep.cursor,
        })
    }

    fn advance(&mut self, next: Option<OperationId>, transient_error: bool) {
        let Some(sweep) = self.sweep.as_mut() else {
            return;
        };
        sweep.transient_error |= transient_error;
        sweep.cursor = next;
        sweep.phase = ScanPhase::Ready;
        if next.is_some() {
            return;
        }
        self.sweep = if sweep.rescan {
            Some(Sweep::default())
        } else if sweep.transient_error {
            Some(Sweep {
                phase: ScanPhase::RetryAt(Instant::now() + Duration::from_secs(5)),
                ..Sweep::default()
            })
        } else {
            None
        };
    }
}

pub(super) fn declaration(
    binding: SyncBinding,
    targets: &[RemoteResourceTarget],
    generation: Option<u64>,
) -> Result<[u8; 32], SyncRuntimeError> {
    serde_json::to_vec(&(binding, targets, generation))
        .map(|bytes| *blake3::hash(&bytes).as_bytes())
        .map_err(|_| SyncRuntimeError::LibraryUnavailable)
}

impl NativeSyncProvisioner {
    pub(super) fn publish_cached_object(
        &self,
        root: LibraryRootId,
        binding: SyncBinding,
        resources: &Arc<FileResourceStore>,
        object: ObjectKey,
        targets: &[RemoteResourceTarget],
    ) -> Result<bool, SyncRuntimeError> {
        let declaration = declaration(binding, targets, Some(resources.completion_generation()))?;
        {
            let mut state = self
                .publication_maintenance
                .lock()
                .expect("publication maintenance lock poisoned");
            if !state.matches(root, binding) {
                return Ok(false);
            }
            if !state.ready(object, declaration, Instant::now()) {
                return Ok(false);
            }
        }
        let result = super::publish_remote_resource_set(
            self.publication.clone(),
            self.database.as_ref(),
            resources,
            binding,
            root,
            object,
            targets,
        );
        let mut state = self
            .publication_maintenance
            .lock()
            .expect("publication maintenance lock poisoned");
        if state.matches(root, binding) {
            match result {
                Err(SyncRuntimeError::ResourcePublicationPending) => {
                    state.failed(object, declaration, Instant::now());
                }
                // Other failures use the host cycle's existing retry cadence.
                _ => state.clear_retry(object),
            }
        }
        drop(state);
        result.map(|()| true)
    }

    pub(super) fn cleanup_staging(&self, root: LibraryRootId) {
        let scan = self
            .publication_maintenance
            .lock()
            .expect("publication maintenance lock poisoned")
            .start_scan(root);
        if let Some(scan) = scan {
            cleanup(
                &self.database,
                &self.publication,
                &self.publication_maintenance,
                scan,
            );
        }
    }

    pub(super) async fn cleanup_staging_in_background(&self, root: LibraryRootId) {
        let scan = self
            .publication_maintenance
            .lock()
            .expect("publication maintenance lock poisoned")
            .start_scan(root);
        let Some(scan) = scan else { return };
        let database = Arc::clone(&self.database);
        let publication = self.publication.clone();
        let state = Arc::clone(&self.publication_maintenance);
        if echo_sync::client::spawn_cycle_io(move || cleanup(&database, &publication, &state, scan))
            .await
            .is_err()
        {
            tracing::warn!(target: "echo_desktop::sync", error_code = "worker_failed", "staging maintenance task failed");
            abort_scan(&self.publication_maintenance, scan);
        }
    }
}

fn cleanup(
    database: &SqliteDatabase,
    publication: &RemoteResourcePublishDeps,
    state: &Mutex<Maintenance>,
    scan: Scan,
) {
    let page = match database.completed_remote_publications(scan.root, scan.cursor) {
        Ok(page) => page,
        Err(error) => {
            tracing::warn!(target: "echo_desktop::sync", error_code = error.code(), "completed staging selection failed");
            abort_scan(state, scan);
            return;
        }
    };
    let publisher = PublishRemoteResources::new(publication.clone());
    let mut transient_error = false;
    for operation in page.operations {
        if let Err(error) = publisher.cleanup_completed(scan.root, operation, database) {
            transient_error |= matches!(error, Error::Io { .. } | Error::Storage { .. });
            tracing::warn!(target: "echo_desktop::sync", %operation, error_code = error.code(), "completed staging cleanup deferred");
        }
    }
    let mut state = state.lock().expect("publication maintenance lock poisoned");
    if state.selection == scan.selection {
        state.advance(page.next, transient_error);
    }
}

fn abort_scan(state: &Mutex<Maintenance>, scan: Scan) {
    let mut state = state.lock().expect("publication maintenance lock poisoned");
    if state.selection != scan.selection {
        return;
    }
    if let Some(sweep) = state.sweep.as_mut() {
        sweep.phase = ScanPhase::RetryAt(Instant::now() + Duration::from_secs(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use echo_core::domain::ids::SongId;
    use echo_core::domain::sync::{AuthorityId, Epoch, LibraryId};

    #[test]
    fn failed_declarations_back_off_but_new_content_and_other_objects_progress() {
        let root = LibraryRootId::new();
        let binding = SyncBinding {
            library_id: LibraryId::new(),
            authority_id: AuthorityId::new(),
            epoch: Epoch::INITIAL,
        };
        let first = ObjectKey::Song(SongId::new());
        let other = ObjectKey::Song(SongId::new());
        let mut state = Maintenance::default();
        state.select_root(root);
        let mut now = Instant::now();
        for expected in [5, 10, 20, 40, 60, 60] {
            assert!(state.ready(first, [1; 32], now));
            state.failed(first, [1; 32], now);
            assert_eq!(state.retry_delay(now), Some(Duration::from_secs(expected)));
            assert!(!state.ready(first, [1; 32], now + Duration::from_secs(expected - 1)));
            assert!(state.ready(other, [1; 32], now));
            now += Duration::from_secs(expected);
        }
        assert!(state.ready(first, [2; 32], now));
        state.failed(first, [2; 32], now);
        state.retain_pending(root, binding, &HashSet::new());
        assert!(state.retries.is_empty());
        assert_eq!(state.retry_delay(now), None);
        state.select_root(LibraryRootId::new());
        assert!(state.retries.is_empty());
        assert!(state.sweep.is_some());
    }

    #[test]
    fn a_publication_restarts_the_sweep_even_when_it_finishes_during_a_scan() {
        let root = LibraryRootId::new();
        let cursor = OperationId::new();
        let mut state = Maintenance::default();
        assert!(state.start_scan(root).unwrap().cursor.is_none());
        assert!(state.start_scan(root).is_none());
        state.advance(Some(cursor), false);
        assert_eq!(state.start_scan(root).unwrap().cursor, Some(cursor));

        state.dirty(root);
        state.advance(None, false);
        assert!(state.start_scan(root).unwrap().cursor.is_none());
        state.advance(None, false);
        assert!(state.start_scan(root).is_none());

        state.dirty(root);
        assert!(state.start_scan(root).unwrap().cursor.is_none());
    }
}
