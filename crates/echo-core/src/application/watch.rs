//! File-event reconciliation (task 4.9, design §6.6).
//!
//! The watch coordinator turns normalized [`FileEvent`]s into library state:
//!
//! - **Full-scan buffering**: while a scan generation is in flight, events
//!   are buffered (not guessed at) and released afterwards — the scan's own
//!   reconcile already covers the tree.
//! - **Target-claim arbitration**: before reconciling a created/modified
//!   path, the coordinator consults the active operations' journal items. A
//!   path claimed by an in-flight import defers the event; a path whose file
//!   the import *already published* reconciles under the journal's
//!   **reserved** `SongId` — never a second UUID (the unique-hash constraint
//!   is a last line of defence, not an identity picker).
//! - **Degradation**: watcher overflow and unclassifiable renames arrive as
//!   `RescanNeeded` and are handed to the runtime's rescan request instead
//!   of being interpreted.
//!
//! Tests drive the coordinator with scripted (out-of-order, duplicated,
//! lost) events over the port fakes; the production feed is the notify
//! adapter, whose debounce/stability/overflow rules run upstream.

use std::sync::{Arc, Mutex};

use crate::application::local_activity::ActivityKind;
use crate::application::object_store::evidence::EvidenceState;
use crate::application::ports::{CoverAssetRef, FileEvent, FileEventKind, OperationItem, TxAccess};
use crate::application::read_accounting::ReadStage;
use crate::application::relink::{song_from_parsed, RelinkPlanner, Resolution};
use crate::application::scan::{
    evidence_state, parse_file_event_with_known, parse_single_file, rewrap, FileOutcome,
    ParsedOutcome, ScanDeps, ScanSupervisor,
};
use crate::domain::entities::{LyricsSource, SongAvailability as Availability};
use crate::domain::entities::{MediaDiagnostic, Song, SongAvailability};
use crate::domain::ids::{LibraryRootId, OperationId, RelativeMediaPath, Revision, SongId};
use crate::domain::object_store::evidence::{FileEvidence, FileStamp};
use crate::domain::object_store::Digest;
use crate::domain::state::OperationState;
use crate::error::Error;

#[cfg(test)]
#[path = "watch/durability_tests.rs"]
mod durability_tests;

fn wall_now_ms(clock: &dyn crate::application::ports::Clock) -> u64 {
    clock
        .now_wall()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

/// Why the coordinator requested a rescan instead of interpreting events.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RescanReason {
    /// The watcher degraded (overflow / error) — a full rescan is safest.
    WatcherOverflow,
    /// A rename could not be classified — an incremental rescan resolves it.
    UnclassifiableRename,
}

/// What handling one event did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventOutcome {
    /// Library state updated (record refreshed / restored / created).
    Applied { song: SongId, created: bool },
    /// The path belongs to an in-flight operation; the event is deferred.
    Deferred { operation: OperationId },
    /// A scan is in flight: the event was buffered.
    Buffered,
    /// Degraded: the runtime should run a rescan.
    RescanRequested(RescanReason),
    /// Nothing to do (file already gone, duplicate content, diagnostic only).
    Ignored,
}

/// The runtime callbacks the coordinator needs. Injected as boxed closures —
/// the runtime knows its in-flight operations and owns the rescan trigger.
pub struct WatchCallbacks {
    /// Operations with live target claims (import/delete in flight).
    pub active_operations: Box<dyn Fn() -> Vec<OperationId> + Send + Sync>,
    /// Called when events degrade to a rescan request.
    pub request_rescan: Box<dyn Fn(RescanReason) + Send + Sync>,
}

impl WatchCallbacks {
    #[must_use]
    pub fn noop() -> Self {
        Self {
            active_operations: Box::new(Vec::new),
            request_rescan: Box::new(|_| {}),
        }
    }
}

/// The file-event reconciler. One instance serves one active root; the
/// runtime owns it for the lifetime of the binding.
pub struct WatchCoordinator {
    deps: Arc<ScanDeps>,
    supervisor: Arc<ScanSupervisor>,
    callbacks: WatchCallbacks,
    buffer: Mutex<Vec<FileEvent>>,
}

impl WatchCoordinator {
    #[must_use]
    pub const fn new(
        deps: Arc<ScanDeps>,
        supervisor: Arc<ScanSupervisor>,
        callbacks: WatchCallbacks,
    ) -> Self {
        Self {
            deps,
            supervisor,
            callbacks,
            buffer: Mutex::new(Vec::new()),
        }
    }

    /// Events buffered while a scan was in flight.
    #[must_use]
    pub fn buffered(&self) -> Vec<FileEvent> {
        self.buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Release (and clear) the buffer: process each event in order. Called
    /// by the runtime after a scan completes.
    ///
    /// # Errors
    ///
    /// Propagates the first persistence failure; already-applied events stay
    /// applied (handling is idempotent by path identity).
    pub fn release_buffer(&self) -> Result<Vec<EventOutcome>, Error> {
        let events = std::mem::take(
            &mut *self
                .buffer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        events
            .iter()
            .map(|event| self.handle_event(event.clone()))
            .collect()
    }

    /// Handle one normalized event.
    ///
    /// # Errors
    ///
    /// Persistence failures propagate; event *semantics* never fail (a bad
    /// file is a diagnostic, exactly as in the scan pipeline).
    pub fn handle_event(&self, event: FileEvent) -> Result<EventOutcome, Error> {
        if self.deps.roots.replica_enrollment_pending(event.root)? {
            return Ok(EventOutcome::Ignored);
        }
        if event.kind == FileEventKind::RescanNeeded {
            let reason = if event.path.normalized() == crate::application::ports::RESCAN_SENTINEL {
                RescanReason::WatcherOverflow
            } else {
                RescanReason::UnclassifiableRename
            };
            (self.callbacks.request_rescan)(reason);
            return Ok(EventOutcome::RescanRequested(reason));
        }
        if event.path.normalized().starts_with("echo/")
            && self
                .deps
                .songs
                .published_logical_path(event.root, &event.path)?
                .is_none()
        {
            // Candidate events can mention historical versions or arbitrary
            // files under echo/media. Only an associated active song is editable.
            return Ok(EventOutcome::Ignored);
        }
        let _activity = self.deps.activity.enter(ActivityKind::WatchEvent)?;
        if self.deps.roots.replica_enrollment_pending(event.root)? {
            return Ok(EventOutcome::Ignored);
        }
        // A running scan owns the whole tree: buffer instead of guessing.
        if self.supervisor.is_scanning(event.root) {
            self.buffer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event);
            return Ok(EventOutcome::Buffered);
        }
        match event.kind {
            FileEventKind::Created | FileEventKind::Modified => {
                self.upsert_path(event.root, &event.path)
            }
            FileEventKind::Removed => self.remove_path(event.root, &event.path),
            FileEventKind::Renamed { from } => self.rename_path(event.root, &from, &event.path),
            FileEventKind::RescanNeeded => unreachable!("handled above"),
        }
    }

    /// Created/Modified: claim arbitration first, then normal reconciliation.
    #[allow(clippy::too_many_lines)]
    fn upsert_path(
        &self,
        root: LibraryRootId,
        path: &RelativeMediaPath,
    ) -> Result<EventOutcome, Error> {
        if self.deps.songs.by_path(root, path)?.is_none()
            && self
                .deps
                .songs
                .published_file_paths(root)?
                .iter()
                .any(|(local, logical)| local != logical && logical == path)
        {
            // Publication preserves the old logical file as a recovery copy.
            // It must not be rediscovered as a new song after an event.
            return Ok(EventOutcome::Ignored);
        }
        // The file vanished between the event and reconciliation (a Remove
        // will follow): nothing to do.
        if self.deps.fs.file_meta(root, path).is_err() {
            if let Some(store) = self.deps.fs.trusted_files() {
                store.invalidate(root, path);
            }
            return Ok(EventOutcome::Ignored);
        }
        let existing = self.deps.songs.by_path(root, path)?;
        let (evidence, stamp_before) = evidence_state(&self.deps, root, path);
        let (digest, known_stamp, stage) = match evidence {
            EvidenceState::Trusted(evidence) => {
                let digest = evidence.digest().to_string();
                if self
                    .deps
                    .sync
                    .remote_publication_matches(root, path, &digest)?
                {
                    return Ok(EventOutcome::Ignored);
                }
                if let Some(outcome) = self.claim_outcome(root, path)? {
                    return Ok(outcome);
                }
                if let Some(song) = existing
                    .as_ref()
                    .filter(|song| song.blake3_hash() == Some(digest.as_str()))
                {
                    return self.apply_existing_match(song);
                }
                (digest, Some(evidence.stamp()), ReadStage::WatchProjection)
            }
            EvidenceState::Stale | EvidenceState::Missing => {
                let read_stage = if matches!(evidence, EvidenceState::Stale) {
                    ReadStage::EvidenceInvalidation
                } else {
                    ReadStage::WatchProjection
                };
                let digest = self.deps.hasher.hash_stage(root, path, read_stage)?;
                let stamp_after = self.deps.fs.file_stamp(root, path).ok();
                let known_stamp = stamp_after.filter(|after| {
                    stamp_before
                        .is_some_and(|before| before.is_strong() && before.same_file(*after))
                });
                if self
                    .deps
                    .sync
                    .remote_publication_matches(root, path, &digest)?
                {
                    return Ok(EventOutcome::Ignored);
                }
                if let Some(outcome) = self.claim_outcome(root, path)? {
                    return Ok(outcome);
                }
                if let Some(song) = existing
                    .as_ref()
                    .filter(|song| song.blake3_hash() == Some(digest.as_str()))
                {
                    self.record_verified(root, path, known_stamp, &digest);
                    return self.apply_existing_match(song);
                }
                (digest, known_stamp, read_stage)
            }
        };
        self.upsert_parsed(root, path, existing, &digest, known_stamp, stage)
    }

    /// Re-establish trusted evidence after the watcher itself verified the
    /// bytes for a path whose previous evidence was stale or missing.
    fn record_verified(
        &self,
        root: LibraryRootId,
        path: &RelativeMediaPath,
        stamp: Option<FileStamp>,
        digest: &str,
    ) {
        let Some(stamp) = stamp.filter(|stamp| stamp.is_strong()) else {
            return;
        };
        let Ok(digest) = digest.parse::<Digest>() else {
            return;
        };
        let Some(store) = self.deps.fs.trusted_files() else {
            return;
        };
        let version = self
            .deps
            .control
            .durability()
            .and_then(|durable| {
                crate::application::ports::LibraryDurabilityPort::persisted_head_sequence(
                    durable, root,
                )
                .ok()
                .flatten()
            })
            .unwrap_or(0);
        store.record(FileEvidence::new(
            root,
            self.deps.ids.new_operation_id(),
            path.clone(),
            version,
            stamp,
            digest,
        ));
    }

    fn claim_outcome(
        &self,
        root: LibraryRootId,
        path: &RelativeMediaPath,
    ) -> Result<Option<EventOutcome>, Error> {
        // Durable claims arbitrate before the optional runtime snapshot. The
        // runtime callback can lag a worker that has already journaled its
        // reserved SongId, so it cannot be the identity authority here.
        for (operation, _, item) in self.deps.journal.incomplete_items(root)? {
            if item.claim_key == path.identity_key() {
                if let Some(outcome) = self.apply_claim(root, operation, &item, path)? {
                    return Ok(Some(outcome));
                }
            }
        }
        // Preserve support for adapters whose runtime operation set is newer
        // than their journal enumeration, while the durable journal remains
        // the first and authoritative source.
        for operation in (self.callbacks.active_operations)() {
            if let Some(item) = self.claim_for(operation, path)? {
                if let Some(outcome) = self.apply_claim(root, operation, &item, path)? {
                    return Ok(Some(outcome));
                }
            }
        }
        Ok(None)
    }

    fn apply_existing_match(&self, song: &Song) -> Result<EventOutcome, Error> {
        if song.availability() == SongAvailability::Missing {
            self.deps
                .songs
                .set_availability(song.id(), SongAvailability::Available)?;
            return Ok(EventOutcome::Applied {
                song: song.id(),
                created: false,
            });
        }
        // The event may only reflect a timestamp or filesystem notification
        // change. Do not enqueue a duplicate mutation when the bytes match.
        Ok(EventOutcome::Ignored)
    }

    fn upsert_parsed(
        &self,
        root: LibraryRootId,
        path: &RelativeMediaPath,
        existing: Option<Song>,
        digest: &str,
        known_stamp: Option<crate::domain::object_store::evidence::FileStamp>,
        stage: ReadStage,
    ) -> Result<EventOutcome, Error> {
        match parse_file_event_with_known(&self.deps, root, path, digest, known_stamp, stage) {
            FileOutcome::Parsed(parsed) => {
                if let Some(song) =
                    existing.filter(|song| song.blake3_hash() == Some(parsed.file.hash.as_str()))
                {
                    return self.apply_existing_match(&song);
                }
                let mut planner = RelinkPlanner::new(self.deps.songs.all_in_root(root)?);
                match planner.resolve(&parsed.file) {
                    Resolution::Keep { song } | Resolution::Relink { song } => {
                        let revived = planner.revived(song);
                        let entity = planner.song(song);
                        self.apply_outcome(root, entity, &parsed)?;
                        if revived {
                            self.deps
                                .songs
                                .set_availability(song, Availability::Available)?;
                        }
                        Ok(EventOutcome::Applied {
                            song,
                            created: false,
                        })
                    }
                    Resolution::Create => {
                        let id = self.deps.ids.new_song_id();
                        let entity = Some(song_from_parsed(
                            id,
                            root,
                            &parsed.file,
                            wall_now_ms(self.deps.clock.as_ref()),
                        ));
                        planner.register_created(entity.clone().expect("just built"));
                        self.apply_outcome(root, entity, &parsed)?;
                        Ok(EventOutcome::Applied {
                            song: id,
                            created: true,
                        })
                    }
                    Resolution::Duplicate { .. } => {
                        // Duplicate content through the watcher: report,
                        // never merge into a second UUID.
                        self.deps.runs.record_issue(
                            root,
                            self.deps.runs.latest_generation(root)?.unwrap_or(0),
                            &MediaDiagnostic::new(
                                path.clone(),
                                "duplicate_content",
                                format!(
                                    "content hash already owned by another path: {}",
                                    parsed.file.hash
                                ),
                                false,
                            ),
                        )?;
                        Ok(EventOutcome::Ignored)
                    }
                }
            }
            // Fast-skip through the watcher still restores a missing record.
            FileOutcome::FastSkip { restore, .. } => {
                if let Some(id) = restore {
                    self.deps
                        .songs
                        .set_availability(id, SongAvailability::Available)?;
                    return Ok(EventOutcome::Applied {
                        song: id,
                        created: false,
                    });
                }
                Ok(EventOutcome::Ignored)
            }
            // Unsupported/corrupt/IO problems are diagnostics, not failures.
            FileOutcome::Diagnostic(_) => Ok(EventOutcome::Ignored),
        }
    }

    /// Removed: the record collapses to `Missing`; identity stays (spec:
    /// 删除歌曲后关联可见 — UUID and associations are kept).
    fn remove_path(
        &self,
        root: LibraryRootId,
        path: &RelativeMediaPath,
    ) -> Result<EventOutcome, Error> {
        if let Some(store) = self.deps.fs.trusted_files() {
            store.invalidate(root, path);
        }
        let Some(song) = self.deps.songs.by_path(root, path)? else {
            return Ok(EventOutcome::Ignored);
        };
        if song.availability() == Availability::Available {
            self.deps
                .songs
                .set_availability(song.id(), Availability::Missing)?;
        }
        Ok(EventOutcome::Applied {
            song: song.id(),
            created: false,
        })
    }

    /// Renamed: keep the identity when the moved file matches the record's
    /// hash; otherwise treat as removal + normal addition.
    #[allow(clippy::too_many_lines)]
    fn rename_path(
        &self,
        root: LibraryRootId,
        from: &RelativeMediaPath,
        to: &RelativeMediaPath,
    ) -> Result<EventOutcome, Error> {
        let Some(song) = self.deps.songs.by_path(root, from)? else {
            // No record at the old path: the destination is a plain addition.
            return self.upsert_path(root, to);
        };
        let Some(meta) = self.deps.fs.file_meta(root, to).ok() else {
            // The destination is not there (yet): the source removal wins.
            if let Some(store) = self.deps.fs.trusted_files() {
                store.invalidate(root, from);
            }
            return self.remove_path(root, from);
        };
        let store = self.deps.fs.trusted_files();
        let old_evidence = store.as_ref().and_then(|store| store.lookup(root, from));
        let stamp = self.deps.fs.file_stamp(root, to).ok();
        let trusted = old_evidence.as_ref().and_then(|evidence| {
            let stamp = stamp?;
            let digest = evidence.digest().to_string();
            (evidence.matches_rename(root, to, stamp)
                && song.blake3_hash() == Some(digest.as_str()))
            .then_some((evidence.digest(), stamp))
        });
        if let Some((digest, stamp)) = trusted {
            // Same unchanged file at a new path: move the verified evidence
            // and keep the UUID without re-reading the bytes.
            let restore_availability = song.availability() != Availability::Available;
            let mut moved = song;
            moved.relink(to.clone());
            moved.restore_available();
            let operation = self.deps.ids.new_operation_id();
            let projected = moved.clone();
            crate::application::scan::durable::commit_song(
                &self.deps,
                &moved,
                operation,
                crate::domain::library::durability::ChangeOrigin::Scan,
                Vec::new(),
                || {
                    self.deps
                        .uow
                        .with_tx(Box::new(move |tx| tx.upsert_song(&projected)))
                },
            )?;
            if restore_availability {
                self.deps
                    .songs
                    .set_availability(moved.id(), Availability::Available)?;
            }
            let version = self
                .deps
                .control
                .durability()
                .and_then(|durable| {
                    crate::application::ports::LibraryDurabilityPort::persisted_head_sequence(
                        durable, root,
                    )
                    .ok()
                    .flatten()
                })
                .unwrap_or(0);
            if let Some(store) = store {
                if store.rename(root, from, to, stamp, version).is_none() {
                    store.record(crate::domain::object_store::evidence::FileEvidence::new(
                        root,
                        operation,
                        to.clone(),
                        version,
                        stamp,
                        digest,
                    ));
                }
            }
            return Ok(EventOutcome::Applied {
                song: moved.id(),
                created: false,
            });
        }
        if let Some(store) = &store {
            store.invalidate(root, from);
            store.invalidate(root, to);
        }
        let stage = if old_evidence.is_some() {
            ReadStage::EvidenceInvalidation
        } else {
            ReadStage::WatchProjection
        };
        let hash = self.deps.hasher.hash_stage(root, to, stage)?;
        if song.blake3_hash() == Some(hash.as_str()) {
            // Move/rename keeps the UUID and all associations.
            let restore_availability = song.availability() != Availability::Available;
            let mut moved = song;
            moved.relink(to.clone());
            moved.restore_available();
            let resources = vec![crate::domain::library::durability::DurableResource {
                relative_path: to.display().to_owned(),
                content_hash: hash,
                byte_length: meta.size,
            }];
            let projected = moved.clone();
            crate::application::scan::durable::commit_song(
                &self.deps,
                &moved,
                self.deps.ids.new_operation_id(),
                crate::domain::library::durability::ChangeOrigin::Scan,
                resources,
                || {
                    self.deps
                        .uow
                        .with_tx(Box::new(move |tx| tx.upsert_song(&projected)))
                },
            )?;
            if restore_availability {
                self.deps
                    .songs
                    .set_availability(moved.id(), Availability::Available)?;
            }
            return Ok(EventOutcome::Applied {
                song: moved.id(),
                created: false,
            });
        }
        // Content changed across the rename: old record goes missing, the
        // new file enters normal identity resolution.
        self.deps
            .songs
            .set_availability(song.id(), Availability::Missing)?;
        self.upsert_path(root, to)
    }

    fn claim_for(
        &self,
        operation: OperationId,
        path: &RelativeMediaPath,
    ) -> Result<Option<OperationItem>, Error> {
        let items = self.deps.journal.items(operation)?;
        Ok(items
            .into_iter()
            .find(|item| item.claim_key == path.identity_key()))
    }

    fn apply_claim(
        &self,
        root: LibraryRootId,
        operation: OperationId,
        item: &OperationItem,
        path: &RelativeMediaPath,
    ) -> Result<Option<EventOutcome>, Error> {
        let terminal = matches!(
            item.state,
            OperationState::Completed
                | OperationState::RolledBack
                | OperationState::DatabaseFinalized
        );
        if terminal {
            return Ok(None);
        }
        let published = matches!(
            item.state,
            OperationState::PublishApplied | OperationState::DatabaseCommitted
        );
        if published {
            // The file is fully published under a reserved identity: reconcile
            // with THAT id — never a second UUID.
            let Some(reserved) = item.song else {
                return Err(Error::InvariantViolation {
                    why: "published journal item without a reserved SongId".to_owned(),
                });
            };
            let created = self.deps.songs.by_id(reserved)?.is_none();
            self.apply_reserved(root, reserved, path)?;
            return Ok(Some(EventOutcome::Applied {
                song: reserved,
                created,
            }));
        }
        // Still copying/validating/publishing: the operation will finish the
        // record; the event is deferred to it.
        Ok(Some(EventOutcome::Deferred { operation }))
    }

    /// Reconcile a file under a **fixed**, journal-reserved identity.
    fn apply_reserved(
        &self,
        root: LibraryRootId,
        song_id: SongId,
        path: &RelativeMediaPath,
    ) -> Result<(), Error> {
        match parse_single_file(&self.deps, root, path) {
            FileOutcome::Parsed(parsed) => {
                let entity = Some(song_from_parsed(
                    song_id,
                    root,
                    &parsed.file,
                    wall_now_ms(self.deps.clock.as_ref()),
                ));
                self.apply_outcome(root, entity, &parsed)
            }
            FileOutcome::FastSkip { restore, .. } => {
                if let Some(id) = restore {
                    self.deps
                        .songs
                        .set_availability(id, Availability::Available)?;
                }
                Ok(())
            }
            FileOutcome::Diagnostic(_) => Ok(()),
        }
    }

    /// Shared persistence path with the scan pipeline: song + lyrics + cover
    /// in one transaction.
    fn apply_outcome(
        &self,
        root: LibraryRootId,
        entity: Option<Song>,
        parsed: &ParsedOutcome,
    ) -> Result<(), Error> {
        let song = entity.unwrap_or_else(|| {
            Song::new(
                self.deps.ids.new_song_id(),
                root,
                parsed.file.path.clone(),
                Revision::INITIAL,
            )
        });
        let embedded = parsed
            .embedded_lyrics
            .clone()
            .map(|candidate| rewrap(&candidate, LyricsSource::Embedded));
        let sidecar = parsed
            .sidecar_lyrics
            .clone()
            .map(|candidate| rewrap(&candidate, LyricsSource::Sidecar));
        let cover: Option<CoverAssetRef> = parsed.cover.clone();
        let resources = crate::application::scan_resources::verified_song_resources(
            &self.deps, root, parsed, true,
        )?;
        let durable_resources = vec![crate::domain::library::durability::DurableResource {
            relative_path: song.path().display().to_owned(),
            content_hash: parsed.file.hash.clone(),
            byte_length: parsed.file.size,
        }];
        let entity = song.clone();
        crate::application::scan::durable::commit_song(
            &self.deps,
            &entity,
            self.deps.ids.new_operation_id(),
            crate::domain::library::durability::ChangeOrigin::Scan,
            durable_resources,
            || {
                self.deps
                    .uow
                    .with_tx(Box::new(move |tx: &mut dyn TxAccess| {
                        tx.set_song_file_resources(&song, &resources)?;
                        tx.upsert_song(&song)?;
                        match embedded {
                            Some(candidate) => tx.set_lyrics_candidate(song.id(), &candidate)?,
                            None => tx.clear_lyrics_candidate(song.id(), LyricsSource::Embedded)?,
                        }
                        match sidecar {
                            Some(candidate) => tx.set_lyrics_candidate(song.id(), &candidate)?,
                            None => tx.clear_lyrics_candidate(song.id(), LyricsSource::Sidecar)?,
                        }
                        if let Some(cover) = cover {
                            tx.attach_cover(song.id(), &cover)?;
                        }
                        Ok(())
                    }))
            },
        )
    }
}

#[cfg(test)]
#[path = "watch/tests.rs"]
mod tests;
