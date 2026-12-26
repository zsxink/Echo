//! Portable control-plane filesystem adapter with bounded, root-constrained
//! record IO. Read access never creates or acquires a write lock.

#[cfg(test)]
use crate::application::ports::ControlPlaneInventoryPort as _;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

struct AccessGuard<'a> {
    process: std::fs::File,
    // Rust drops fields in declaration order. Even if explicit unlock fails,
    // close the file before allowing another thread through the adapter gate.
    _thread: MutexGuard<'a, ()>,
}

impl Drop for AccessGuard<'_> {
    fn drop(&mut self) {
        // Release the permit while the adapter mutex is still held. Closing
        // just this handle can leave flock alive in a concurrently spawned
        // child's inherited file description until its close-on-exec runs.
        // Drop cannot report cleanup errors; closing the file remains the
        // fallback and a failed unlock can only keep future writers excluded.
        let _ = fs2::FileExt::unlock(&self.process);
    }
}

use super::portable_migration as migration;
use super::registry::RootRegistry;
use crate::application::ports::{ControlPlanePort, LibraryWriteSession, ManifestState};
use crate::domain::ids::LibraryRootId;
use crate::domain::library::{
    LibraryManifest, PortableRecord, PortableRecordDocument, PortableRecordEnvelope, RecordKind,
};
use crate::error::Error;

struct DirectoryWriteSession<'a> {
    plane: &'a RootControlPlane,
    root: LibraryRootId,
    state: super::durability::WriteSessionState,
    _guard: AccessGuard<'a>,
}

#[derive(Clone, Debug)]
struct ReplayCacheEntry {
    /// The whole-library replay, shared with every reader and with the write
    /// session that extends it. A cache hit hands out a reference instead of
    /// copying the library.
    replay: Arc<crate::domain::library::durability::LibraryReplay>,
    /// The materialization index a write session extends. Only a path that
    /// owns the durable state may supply one: a read path has no proof that
    /// its file map is the materialized tree.
    files: Option<Arc<std::collections::BTreeMap<String, String>>>,
    transactions: Option<super::durability::TransactionsFingerprint>,
    /// The identity of the published coverage anchor. Compaction republishes
    /// the anchor before it removes the covered transactions, so the journal
    /// fingerprint alone cannot detect that the replay baseline changed.
    coverage: Option<String>,
}

type CachedReplay = (
    Arc<crate::domain::library::durability::LibraryReplay>,
    Option<Arc<std::collections::BTreeMap<String, String>>>,
);

/// The single-flight gate for one root's cold replay build.
///
/// The first cold reader builds the replay; the others wait for that result
/// and reuse it instead of building a second copy of the whole library.
#[derive(Debug, Default)]
struct ReplayFlight {
    /// `true` while a build is in flight.
    building: Mutex<bool>,
    /// Signalled when the in-flight build finishes, successfully or not.
    finished: Condvar,
}

/// Releases the single-flight gate even when the build fails, so a follower
/// never waits for a builder that will never publish a result.
struct ReplayFlightGuard {
    flight: Arc<ReplayFlight>,
}

impl Drop for ReplayFlightGuard {
    fn drop(&mut self) {
        let mut building = self
            .flight
            .building
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *building = false;
        drop(building);
        self.flight.finished.notify_all();
    }
}

/// The persisted facts that decide whether a cached replay is still current.
type JournalIdentity = (
    Option<super::durability::TransactionsFingerprint>,
    Option<String>,
);

impl Drop for DirectoryWriteSession<'_> {
    fn drop(&mut self) {
        // A session that never reached a commit leaves the journal exactly as
        // it found it, and the writer guard is still held here, so the replay
        // it owns is still current. Republishing it keeps the cache warm
        // instead of forcing the next reader to rebuild the whole library.
        // A session that did attempt a commit published its own result, or
        // failed with journal evidence that may have moved: it never
        // republishes a replay it cannot prove.
        if self.state.commit_started() {
            return;
        }
        let _ = self.plane.remember_replay(
            self.root,
            Arc::clone(self.state.replay_handle()),
            Some(Arc::clone(self.state.files_handle())),
        );
    }
}

impl LibraryWriteSession for DirectoryWriteSession<'_> {
    fn replay(&self) -> &Arc<crate::domain::library::durability::LibraryReplay> {
        self.state.replay_handle()
    }

    fn commit(
        &mut self,
        batch: &crate::domain::library::durability::LibraryBatch,
    ) -> Result<crate::domain::library::durability::CommitOutcome, Error> {
        #[cfg(any(test, feature = "testkit"))]
        let outcome = if let Some(hook) = &self.plane.commit_hook {
            super::durability::commit_edit(
                &self.plane.registry,
                &self.plane.validation_cache,
                self.root,
                &mut self.state,
                batch,
                &mut |phase, index| (hook.0)(phase, index),
            )?
        } else {
            super::durability::commit_edit(
                &self.plane.registry,
                &self.plane.validation_cache,
                self.root,
                &mut self.state,
                batch,
                &mut |_, _| Ok(()),
            )?
        };
        #[cfg(not(any(test, feature = "testkit")))]
        let outcome = super::durability::commit_edit(
            &self.plane.registry,
            &self.plane.validation_cache,
            self.root,
            &mut self.state,
            batch,
            &mut |_, _| Ok(()),
        )?;
        // The commit published new journal evidence, so the cached replay is
        // refreshed against the facts that are now on disk.
        let _ = self.plane.remember_replay(
            self.root,
            Arc::clone(self.state.replay_handle()),
            Some(Arc::clone(self.state.files_handle())),
        );
        Ok(outcome)
    }
}

/// Filesystem adapter for the portable `echo/` control surface.
#[derive(Clone, Debug)]
pub struct RootControlPlane {
    registry: RootRegistry,
    access: Arc<Mutex<()>>,
    replay_cache: Arc<Mutex<std::collections::BTreeMap<LibraryRootId, ReplayCacheEntry>>>,
    /// One single-flight gate per root. A cold read builds the replay once;
    /// concurrent cold reads wait for that build and reuse its result.
    replay_flights: Arc<Mutex<std::collections::BTreeMap<LibraryRootId, Arc<ReplayFlight>>>>,
    /// The cold replay builds this plane performed.
    ///
    /// Test-only: it makes the single-flight gate observable from a test.
    #[cfg(any(test, feature = "testkit"))]
    replay_builds: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(any(test, feature = "testkit"))]
    commit_hook: Option<CommitTestHook>,
    pub(super) validation_cache: Arc<super::durability::ValidationCache>,
}

#[cfg(any(test, feature = "testkit"))]
type CommitHookCallback = dyn Fn(&str, usize) -> Result<(), Error> + Send + Sync;
#[cfg(any(test, feature = "testkit"))]
#[derive(Clone)]
struct CommitTestHook(Arc<CommitHookCallback>);
#[cfg(any(test, feature = "testkit"))]
impl std::fmt::Debug for CommitTestHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CommitTestHook")
    }
}

pub use super::durability::receipt_maintenance::{ReceiptMode, ReceiptReport};

impl RootControlPlane {
    /// Inspect or convert operation evidence on an offline library. This does
    /// not perform ordinary recovery, change the journal or contact peers.
    ///
    /// # Errors
    /// Rejects incompatible roots, busy writers and unverifiable evidence.
    pub fn maintain_receipts(
        &self,
        root: LibraryRootId,
        mode: ReceiptMode,
    ) -> Result<ReceiptReport, Error> {
        self.prepare_read(root, false)?;
        if self.manifest_unlocked(root)?.is_none() {
            return Err(Error::conflict(
                "receipt maintenance requires an existing library",
            ));
        }
        let _guard = if mode == ReceiptMode::Preview {
            None
        } else {
            Some(self.prepare_write(root, false)?)
        };
        super::durability::receipt_maintenance::maintain(
            &self.registry,
            &self.validation_cache,
            root,
            mode,
            &mut |_, _| Ok(()),
        )
    }

    /// Install an instance-local filesystem boundary hook for lifecycle tests.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_commit_hook(
        mut self,
        hook: impl Fn(&str, usize) -> Result<(), Error> + Send + Sync + 'static,
    ) -> Self {
        self.commit_hook = Some(CommitTestHook(Arc::new(hook)));
        self
    }

    #[must_use]
    pub fn new(registry: RootRegistry) -> Self {
        Self {
            registry,
            #[cfg(any(test, feature = "testkit"))]
            commit_hook: None,
            access: Arc::new(Mutex::new(())),
            replay_cache: Arc::default(),
            replay_flights: Arc::default(),
            #[cfg(any(test, feature = "testkit"))]
            replay_builds: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            validation_cache: Arc::default(),
        }
    }

    /// The cold replay builds this plane performed.
    ///
    /// Test-only: it makes the single-flight gate observable from a test.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn replay_build_count(&self) -> usize {
        self.replay_builds
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The persisted facts that decide whether a cached replay is still current.
    fn journal_identity(&self, root: LibraryRootId) -> Result<JournalIdentity, Error> {
        Ok((
            super::durability::transactions_fingerprint(&self.registry, root)?,
            super::durability::coverage_digest(&self.registry, root)?,
        ))
    }

    /// The cached replay for `root`, if the journal facts still match.
    ///
    /// The result shares the cached contents: handing it out never copies the
    /// whole library.
    fn cached_replay(&self, root: LibraryRootId) -> Result<Option<CachedReplay>, Error> {
        self.cached_replay_inner(root, false)
    }

    /// Take the cached replay for `root` out of the cache and own it outright.
    ///
    /// Only the writer path may call this: it holds the exclusive writer
    /// guard, so no other reader can observe the missing entry. Owning the
    /// shared handles keeps their reference count at one, so extending the
    /// replay or the file index never has to copy it.
    fn take_cached_replay(&self, root: LibraryRootId) -> Result<Option<CachedReplay>, Error> {
        self.cached_replay_inner(root, true)
    }

    fn cached_replay_inner(
        &self,
        root: LibraryRootId,
        take: bool,
    ) -> Result<Option<CachedReplay>, Error> {
        let started = std::time::Instant::now();
        let (current, coverage) = self.journal_identity(root)?;
        let mut cache = self
            .replay_cache
            .lock()
            .map_err(|_| Error::InvariantViolation {
                why: "journal replay cache poisoned".to_owned(),
            })?;
        let usable = cache
            .get(&root)
            .is_some_and(|entry| entry.transactions == current && entry.coverage == coverage);
        if !usable {
            cache.remove(&root);
            drop(cache);
            super::durability::trace_phase("replay_cache_miss", started);
            return Ok(None);
        }
        if take {
            let entry = cache
                .remove(&root)
                .expect("the usable entry was just found");
            drop(cache);
            super::durability::trace_phase("replay_cache_hit", started);
            return Ok(Some((entry.replay, entry.files)));
        }
        let entry = cache.get(&root).expect("the usable entry was just found");
        let cached = (Arc::clone(&entry.replay), entry.files.clone());
        drop(cache);
        super::durability::trace_phase("replay_cache_hit", started);
        Ok(Some(cached))
    }

    fn remember_replay(
        &self,
        root: LibraryRootId,
        replay: Arc<crate::domain::library::durability::LibraryReplay>,
        files: Option<Arc<std::collections::BTreeMap<String, String>>>,
    ) -> Result<(), Error> {
        let (transactions, coverage) = self.journal_identity(root)?;
        self.replay_cache
            .lock()
            .map_err(|_| Error::InvariantViolation {
                why: "journal replay cache poisoned".to_owned(),
            })?
            .insert(
                root,
                ReplayCacheEntry {
                    replay,
                    files,
                    transactions,
                    coverage,
                },
            );
        Ok(())
    }

    /// The single-flight gate for `root`.
    fn replay_flight(&self, root: LibraryRootId) -> Arc<ReplayFlight> {
        let mut flights = self
            .replay_flights
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            flights
                .entry(root)
                .or_insert_with(|| Arc::new(ReplayFlight::default())),
        )
    }

    /// Build the cold replay for `root` once, however many readers ask.
    ///
    /// The first caller builds; the others wait for that build and reuse its
    /// published result instead of building a second copy of the library.
    fn single_flight_replay(
        &self,
        root: LibraryRootId,
        build: impl FnOnce(
            &Self,
        )
            -> Result<Arc<crate::domain::library::durability::LibraryReplay>, Error>,
    ) -> Result<Arc<crate::domain::library::durability::LibraryReplay>, Error> {
        let flight = self.replay_flight(root);
        let mut building = flight
            .building
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *building {
            building = flight
                .finished
                .wait(building)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // The builder published its result into the cache; a follower
            // reuses it. A failed build leaves nothing to reuse, so the
            // follower simply builds the replay itself.
            if let Some((replay, _)) = self.cached_replay(root)? {
                return Ok(replay);
            }
        }
        *building = true;
        drop(building);
        // The guard releases the gate even when the build fails, so a follower
        // never waits for a builder that will never publish a result.
        let _guard = ReplayFlightGuard {
            flight: Arc::clone(&flight),
        };
        build(self)
    }

    /// The verified replay result for `root`.
    ///
    /// The cached result is reused while the journal directory and the
    /// published coverage anchor stay unchanged. A cold or invalidated cache
    /// is filled by a full journal read, which is only kept when the journal
    /// did not move while it was read.
    fn replay_for_read(
        &self,
        root: LibraryRootId,
    ) -> Result<Arc<crate::domain::library::durability::LibraryReplay>, Error> {
        if let Some((replay, _)) = self.cached_replay(root)? {
            return Ok(replay);
        }
        self.single_flight_replay(root, |plane| {
            // A follower that waited for another build reuses its result.
            if let Some((replay, _)) = plane.cached_replay(root)? {
                return Ok(replay);
            }
            let before = plane.journal_identity(root)?;
            #[cfg(any(test, feature = "testkit"))]
            plane
                .replay_builds
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let replay = Arc::new(super::durability::projection_replay(
                &plane.registry,
                &plane.validation_cache,
                root,
            )?);
            if before == plane.journal_identity(root)? {
                // A read path owns no materialization index. It only publishes the
                // replay result it verified.
                let _ = plane.remember_replay(root, Arc::clone(&replay), None);
            }
            Ok(replay)
        })
    }

    fn prepare(
        &self,
        root: LibraryRootId,
        allow_incompatible: bool,
    ) -> Result<AccessGuard<'_>, Error> {
        let guard = self.prepare_write(root, allow_incompatible)?;
        if !allow_incompatible {
            super::durability::recover(&self.registry, &self.validation_cache, root)?;
        }
        Ok(guard)
    }

    // Commits perform their own recovery under this guard. Legacy writes use
    // prepare(), which also recovers before modifying any materialized files.
    fn prepare_write(
        &self,
        root: LibraryRootId,
        allow_incompatible: bool,
    ) -> Result<AccessGuard<'_>, Error> {
        let guard = self.acquire_write(root)?;
        self.prepare_locked_write(root, allow_incompatible, guard)
    }

    fn acquire_write(&self, root: LibraryRootId) -> Result<AccessGuard<'_>, Error> {
        let guard = self
            .access
            .lock()
            .map_err(|_| Error::unavailable("portable control plane", "access lock poisoned"))?;
        let lock_path = migration::path(&self.registry, root, "echo/write.lock")?;
        let parent = lock_path
            .parent()
            .ok_or_else(|| Error::conflict("missing library lock parent"))?;
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::io("create library lock directory", e, parent))?;
        let lock_path = migration::path(&self.registry, root, "echo/write.lock")?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| Error::io("open library write lock", e, &lock_path))?;
        fs2::FileExt::try_lock_exclusive(&file)
            .map_err(|e| Error::io("acquire library write lock", e, &lock_path))?;
        // The guard must own the acquired lock before any fallible recovery or
        // validation, so every early return explicitly unlocks as well.
        Ok(AccessGuard {
            process: file,
            _thread: guard,
        })
    }

    fn prepare_locked_write<'a>(
        &self,
        root: LibraryRootId,
        allow_incompatible: bool,
        guard: AccessGuard<'a>,
    ) -> Result<AccessGuard<'a>, Error> {
        if !allow_incompatible {
            let manifest = self.manifest_unlocked(root)?;
            if let Some(manifest) = manifest {
                if !manifest.is_compatible() {
                    return Err(Error::UnsupportedMedia {
                        operation: "access portable library".to_owned(),
                        reason: format!("unsupported portable format {}", manifest.format_version),
                    });
                }
            }
        }
        Ok(guard)
    }

    fn prepare_read(&self, root: LibraryRootId, allow_incompatible: bool) -> Result<(), Error> {
        // A read-only mount need not contain write.lock. Recovery is an explicit
        // writer capability; readers overlay verified committed after-images.
        if !allow_incompatible
            && self
                .manifest_unlocked(root)?
                .is_some_and(|m| !m.is_compatible())
        {
            return Err(Error::UnsupportedMedia {
                operation: "read portable library".to_owned(),
                reason: "unsupported portable format".to_owned(),
            });
        }
        Ok(())
    }

    fn manifest_unlocked(&self, root: LibraryRootId) -> Result<Option<LibraryManifest>, Error> {
        migration::read(
            &self.registry,
            root,
            "echo/manifest.json",
            migration::MAX_RECORD_BYTES,
        )?
        .map(|raw| {
            serde_json::from_str(&raw).map_err(|error| Error::Storage {
                what: "manifest parse".to_owned(),
                source: Box::new(error),
            })
        })
        .transpose()
    }

    fn document_unlocked(
        &self,
        root: LibraryRootId,
        relative: &str,
    ) -> Result<Option<PortableRecordDocument>, Error> {
        let replay = super::durability::chain(&self.registry, &self.validation_cache, root)?;
        let records = replay
            .checkpoint
            .iter()
            .flat_map(|c| &c.records)
            .chain(replay.commits.iter().flat_map(|c| &c.batch.records));
        let mut latest = None;
        for record in records {
            if migration::record_relative(record.record())? == relative {
                latest = Some(PortableRecordDocument::V2(record.clone()));
            }
        }
        if latest.is_some() {
            return Ok(latest);
        }
        let Some(raw) =
            migration::read(&self.registry, root, relative, migration::MAX_RECORD_BYTES)?
        else {
            return Ok(None);
        };
        Ok(serde_json::from_str(&raw).ok())
    }

    fn matching_paths(
        &self,
        root: LibraryRootId,
        kind: RecordKind,
        object_uuid: &str,
    ) -> Result<Vec<String>, Error> {
        let uuid = uuid::Uuid::parse_str(object_uuid)
            .map_err(|_| Error::conflict("invalid portable object UUID"))?;
        if kind != RecordKind::Tombstone {
            return Ok(vec![migration::original_relative(kind, uuid, None)]);
        }
        let mut result = Vec::new();
        for relative in migration::record_files(&self.registry, root, kind)? {
            if self
                .document_unlocked(root, &relative)?
                .is_some_and(|document| {
                    document.record().kind() == kind && document.record().object_uuid() == uuid
                })
            {
                result.push(relative);
            }
        }
        if result.len() > 1 {
            return Err(Error::conflict(
                "portable tombstone UUID is ambiguous; specify its deleted kind",
            ));
        }
        Ok(result)
    }

    fn read_unlocked(
        &self,
        root: LibraryRootId,
        kind: RecordKind,
        object_uuid: &str,
    ) -> Result<Option<PortableRecordDocument>, Error> {
        for relative in self.matching_paths(root, kind, object_uuid)? {
            if let Some(document) = self.document_unlocked(root, &relative)? {
                if document.record().kind() == kind
                    && document.record().object_uuid().to_string() == object_uuid
                {
                    return Ok(Some(document));
                }
            }
        }
        Ok(None)
    }

    fn list_unlocked(&self, root: LibraryRootId, kind: RecordKind) -> Result<Vec<String>, Error> {
        let mut result = std::collections::BTreeMap::new();
        for relative in migration::record_files(&self.registry, root, kind)? {
            let Some(raw) =
                migration::read(&self.registry, root, &relative, migration::MAX_RECORD_BYTES)?
            else {
                continue;
            };
            if serde_json::from_str::<PortableRecordDocument>(&raw)
                .is_ok_and(|d| d.record().kind() == kind)
            {
                result.insert(relative, raw);
            }
        }
        let replay = super::durability::chain(&self.registry, &self.validation_cache, root)?;
        for record in replay
            .checkpoint
            .iter()
            .flat_map(|c| &c.records)
            .chain(replay.commits.iter().flat_map(|c| &c.batch.records))
            .filter(|r| r.record().kind() == kind)
        {
            let raw = String::from_utf8(migration::encode(record, migration::MAX_RECORD_BYTES)?)
                .map_err(|_| Error::conflict("portable encoding is not UTF-8"))?;
            result.insert(migration::record_relative(record.record())?, raw);
        }
        Ok(result.into_values().collect())
    }

    fn existing_record_for_write(
        &self,
        root: LibraryRootId,
        relative: &str,
    ) -> Result<Option<PortableRecordDocument>, Error> {
        migration::read(&self.registry, root, relative, migration::MAX_RECORD_BYTES)?
            .map(|raw| {
                serde_json::from_str::<PortableRecordDocument>(&raw).map_err(|error| {
                    Error::Storage {
                        what: "validate existing portable record before replacement".to_owned(),
                        source: Box::new(error),
                    }
                })
            })
            .transpose()
    }

    fn write_json<T: serde::Serialize>(
        &self,
        root: LibraryRootId,
        relative: &str,
        value: &T,
    ) -> Result<(), Error> {
        let bytes = migration::encode(value, migration::MAX_RECORD_BYTES)?;
        migration::write(&self.registry, root, relative, &bytes)
    }
}

impl ControlPlanePort for RootControlPlane {
    fn durability(&self) -> Option<&dyn crate::application::ports::LibraryDurabilityPort> {
        Some(self)
    }
    fn write_manifest(&self, root: LibraryRootId, manifest: &LibraryManifest) -> Result<(), Error> {
        let _guard = self.prepare(root, false)?;
        if !manifest.is_compatible() {
            return Err(Error::conflict("cannot write unsupported portable format"));
        }
        if let Some(current) = self.manifest_unlocked(root)? {
            if current.format_version != manifest.format_version {
                return Err(Error::conflict(
                    "portable format changes require the recoverable migration",
                ));
            }
        }
        self.write_json(root, "echo/manifest.json", manifest)
    }

    fn read_manifest(&self, root: LibraryRootId) -> Result<Option<LibraryManifest>, Error> {
        self.prepare_read(root, true)?;
        Ok(self
            .manifest_unlocked(root)?
            .filter(LibraryManifest::is_compatible))
    }

    fn write_record(&self, root: LibraryRootId, record: &PortableRecord) -> Result<(), Error> {
        let _guard = self.prepare(root, false)?;
        record.object_key()?;
        let relative = migration::record_relative(record)?;
        let existing = self.existing_record_for_write(root, &relative)?;
        if existing.as_ref().is_some_and(|document| {
            document.sync_metadata().is_some() && document.record() != record
        }) {
            return Err(Error::conflict(
                "changing a confirmed record requires a durable batch preserving its baseline",
            ));
        }
        if self
            .manifest_unlocked(root)?
            .is_some_and(|manifest| manifest.format_version >= 2 && manifest.is_compatible())
        {
            let relative = migration::record_relative(record)?;
            let sync = self
                .document_unlocked(root, &relative)?
                .and_then(|document| document.sync_metadata().cloned());
            self.write_json(
                root,
                &relative,
                &PortableRecordEnvelope::new(record.clone(), sync)?,
            )
        } else {
            let relative = migration::original_relative(record.kind(), record.object_uuid(), None);
            self.write_json(root, &relative, record)
        }
    }

    fn read_record(
        &self,
        root: LibraryRootId,
        kind: RecordKind,
        object_uuid: &str,
    ) -> Result<Option<PortableRecord>, Error> {
        self.prepare_read(root, false)?;
        Ok(self
            .read_unlocked(root, kind, object_uuid)?
            .map(PortableRecordDocument::into_record))
    }

    fn delete_record(
        &self,
        root: LibraryRootId,
        kind: RecordKind,
        object_uuid: &str,
    ) -> Result<(), Error> {
        let _guard = self.prepare(root, false)?;
        for relative in self.matching_paths(root, kind, object_uuid)? {
            migration::remove(&self.registry, root, &relative)?;
        }
        Ok(())
    }

    fn list_records(&self, root: LibraryRootId, kind: RecordKind) -> Result<Vec<String>, Error> {
        self.prepare_read(root, false)?;
        self.list_unlocked(root, kind)
    }

    fn manifest_state(&self, root: LibraryRootId) -> Result<ManifestState, Error> {
        self.prepare_read(root, true)?;
        let Some(raw) = migration::read(
            &self.registry,
            root,
            "echo/manifest.json",
            migration::MAX_RECORD_BYTES,
        )?
        else {
            return Ok(ManifestState::Absent);
        };
        let Ok(manifest) = serde_json::from_str::<LibraryManifest>(&raw) else {
            return Ok(ManifestState::Malformed);
        };
        if !manifest.is_compatible() {
            return Ok(ManifestState::Incompatible {
                format_version: manifest.format_version,
            });
        }
        Ok(ManifestState::Compatible(manifest))
    }

    fn control_plane_usable(&self, root: LibraryRootId) -> Result<bool, Error> {
        let _guard = self.prepare(root, true)?;
        let relative = format!("echo/.probe-{}", uuid::Uuid::new_v4());
        let writable = migration::write(&self.registry, root, &relative, b"e").is_ok();
        let _ = migration::remove(&self.registry, root, &relative);
        Ok(writable)
    }

    fn write_record_envelope(
        &self,
        root: LibraryRootId,
        record: &PortableRecordEnvelope,
    ) -> Result<(), Error> {
        let _guard = self.prepare(root, false)?;
        let manifest = self.manifest_unlocked(root)?;
        let Some(_) = manifest.filter(|value| value.format_version >= 2 && value.is_compatible())
        else {
            return Err(Error::conflict(
                "portable v2 writes require a completed format upgrade",
            ));
        };
        record.validate()?;
        // The local directory identity and the host's sync library identity
        // are independent. Envelope validation checks the binding itself;
        // trusted-session authorization belongs to the sync application layer.
        let relative = migration::record_relative(record.record())?;
        self.existing_record_for_write(root, &relative)?;
        self.write_json(root, &relative, record)
    }

    fn read_record_document(
        &self,
        root: LibraryRootId,
        kind: RecordKind,
        object_uuid: &str,
    ) -> Result<Option<PortableRecordDocument>, Error> {
        self.prepare_read(root, false)?;
        self.read_unlocked(root, kind, object_uuid)
    }

    fn list_record_documents(
        &self,
        root: LibraryRootId,
        kind: RecordKind,
    ) -> Result<Vec<PortableRecordDocument>, Error> {
        self.prepare_read(root, false)?;
        self.list_unlocked(root, kind)?
            .into_iter()
            .map(|raw| {
                serde_json::from_str(&raw).map_err(|error| Error::Storage {
                    what: "portable record parse".to_owned(),
                    source: Box::new(error),
                })
            })
            .collect()
    }

    fn read_tombstone_document(
        &self,
        root: LibraryRootId,
        deleted_kind: RecordKind,
        object_uuid: &str,
    ) -> Result<Option<PortableRecordDocument>, Error> {
        self.prepare_read(root, false)?;
        if deleted_kind == RecordKind::Tombstone {
            return Err(Error::conflict("invalid deleted kind"));
        }
        let uuid =
            uuid::Uuid::parse_str(object_uuid).map_err(|_| Error::conflict("invalid UUID"))?;
        for typed in [Some(deleted_kind), None] {
            let relative = migration::original_relative(RecordKind::Tombstone, uuid, typed);
            if let Some(document) = self.document_unlocked(root, &relative)? {
                if matches!(document.record(), PortableRecord::Tombstone(record) if record.deleted_kind == deleted_kind && record.object_uuid == uuid)
                {
                    return Ok(Some(document));
                }
            }
        }
        Ok(None)
    }

    fn delete_tombstone(
        &self,
        root: LibraryRootId,
        deleted_kind: RecordKind,
        object_uuid: &str,
    ) -> Result<(), Error> {
        let _guard = self.prepare(root, false)?;
        if deleted_kind == RecordKind::Tombstone {
            return Err(Error::conflict("invalid deleted kind"));
        }
        let uuid =
            uuid::Uuid::parse_str(object_uuid).map_err(|_| Error::conflict("invalid UUID"))?;
        migration::remove(
            &self.registry,
            root,
            &migration::original_relative(RecordKind::Tombstone, uuid, Some(deleted_kind)),
        )?;
        let legacy = migration::original_relative(RecordKind::Tombstone, uuid, None);
        if self.document_unlocked(root, &legacy)?.is_some_and(|document| matches!(document.record(), PortableRecord::Tombstone(record) if record.deleted_kind == deleted_kind)) {
            migration::remove(&self.registry, root, &legacy)?;
        }
        Ok(())
    }
}

impl crate::application::ports::LibraryAssetPort for RootControlPlane {
    fn write_asset(&self, root: LibraryRootId, bytes: &[u8]) -> Result<String, Error> {
        let _guard = self.prepare(root, false)?;
        super::durability::write_asset(&self.registry, root, bytes)
    }
    fn read_asset(&self, root: LibraryRootId, hash: &str) -> Result<Option<Vec<u8>>, Error> {
        self.prepare_read(root, false)?;
        super::durability::read_asset(&self.registry, root, hash)
    }
}

impl crate::application::ports::LibraryDurabilityPort for RootControlPlane {
    fn commit(
        &self,
        root: LibraryRootId,
        batch: &crate::domain::library::durability::LibraryBatch,
    ) -> Result<crate::domain::library::durability::CommitOutcome, Error> {
        let _guard = self.prepare_write(root, false)?;
        #[cfg(any(test, feature = "testkit"))]
        if let Some(hook) = &self.commit_hook {
            return super::durability::commit_with_hook(
                &self.registry,
                &self.validation_cache,
                root,
                batch,
                &mut |phase, index| (hook.0)(phase, index),
            );
        }
        super::durability::commit(&self.registry, &self.validation_cache, root, batch)
    }
    fn recover(
        &self,
        root: LibraryRootId,
    ) -> Result<Arc<crate::domain::library::durability::LibraryReplay>, Error> {
        let _guard = self.prepare(root, true)?;
        let replay = super::durability::recover(&self.registry, &self.validation_cache, root)?;
        let files = super::durability::materialization_files(&self.registry, root)?;
        let _ = self.remember_replay(root, Arc::clone(&replay), Some(Arc::new(files)));
        Ok(replay)
    }
    fn replay_projection(
        &self,
        root: LibraryRootId,
        mode: crate::application::ports::ProjectionReplayMode,
    ) -> Result<Arc<crate::domain::library::durability::LibraryReplay>, Error> {
        match mode {
            crate::application::ports::ProjectionReplayMode::Materialize => {
                let _guard = self.prepare_write(root, false)?;
                let cached_replay = self.take_cached_replay(root)?.map(|(replay, _)| replay);
                let replay = super::durability::catch_up_projection(
                    &self.registry,
                    &self.validation_cache,
                    root,
                    cached_replay,
                    &mut |_, _| Ok(()),
                )?;
                let files = super::durability::materialization_files(&self.registry, root)?;
                let _ = self.remember_replay(root, Arc::clone(&replay), Some(Arc::new(files)));
                Ok(replay)
            }
            crate::application::ports::ProjectionReplayMode::ReadOnly => self.replay_for_read(root),
        }
    }
    fn persisted_head_sequence(&self, root: LibraryRootId) -> Result<Option<u64>, Error> {
        super::durability::persisted_head_sequence(&self.registry, &self.validation_cache, root)
    }
    fn read_operation(
        &self,
        root: LibraryRootId,
        id: uuid::Uuid,
    ) -> Result<Option<crate::domain::library::durability::LibraryCommit>, Error> {
        self.prepare_read(root, false)?;
        super::durability::read_operation(&self.registry, &self.validation_cache, root, id)
    }
    fn operation_status(
        &self,
        root: LibraryRootId,
        id: uuid::Uuid,
    ) -> Result<Option<crate::domain::library::durability::CommitOutcome>, Error> {
        self.prepare_read(root, false)?;
        let replay = self.replay_for_read(root)?;
        super::durability::operation_status(
            &self.registry,
            &self.validation_cache,
            root,
            id,
            &replay,
        )
    }
}

impl crate::application::ports::LibraryWriteSessionPort for RootControlPlane {
    fn begin_write(
        &self,
        root: LibraryRootId,
    ) -> Result<Option<Box<dyn LibraryWriteSession + '_>>, Error> {
        let guard = self.prepare_write(root, false)?;
        let (cached_replay, cached_files) = match self.take_cached_replay(root)? {
            Some((replay, files)) => (Some(replay), files),
            None => (None, None),
        };
        let state = super::durability::begin_edit(
            &self.registry,
            &self.validation_cache,
            root,
            cached_replay,
            cached_files,
            false,
            false,
            &mut |_, _| Ok(()),
        )?;
        // Opting into an ordered edit also publishes the journal format fence.
        // Legacy snapshot bytes remain intact and continuation can import them
        // alongside the new journal. Raw commits keep their strict v3 fence.
        super::durability::enable_journal(&self.registry, root, &mut |_, _| Ok(()))?;
        Ok(Some(Box::new(DirectoryWriteSession {
            plane: self,
            root,
            state,
            _guard: guard,
        })))
    }
}

impl crate::application::ports::ControlPlaneInventoryPort for RootControlPlane {
    fn records_present(&self, root: LibraryRootId) -> Result<bool, Error> {
        self.prepare_read(root, false)?;
        let replay = super::durability::chain(&self.registry, &self.validation_cache, root)?;
        if replay
            .checkpoint
            .as_ref()
            .is_some_and(|c| !c.records.is_empty())
            || replay.commits.iter().any(|c| !c.batch.records.is_empty())
        {
            return Ok(true);
        }
        for &kind in RecordKind::ALL {
            if !migration::record_files(&self.registry, root, kind)?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lifecycle_tests;
