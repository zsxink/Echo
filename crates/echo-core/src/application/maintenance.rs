//! Local library maintenance service.
//!
//! Domain planners are pure. All destructive maintenance changes are durable
//! `LibraryBatch` removals published through the control plane and verified
//! projection path; diagnostics are read-only.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::application::library_commit::commit_then_project;
use crate::application::ports::{
    ControlPlanePort, LibraryProjectionPort, MaintenanceCleanupPort, MaintenanceReportSink,
    ProjectionReplayMode,
};
use crate::domain::ids::LibraryRootId;
use crate::domain::library::durability::{
    fold_replay_states, ChangeOrigin, DurableStateChange, LibraryBatch, RecordRemoval, StateRemoval,
};
use crate::domain::library::maintenance_config::MaintenanceConfig;
use crate::domain::library::{
    CleanupResult, MaintenanceReport, PendingDiagnosticsResult, PortableRecord, RecordKind,
    SnapshotOrphanCollection, CURRENT_FORMAT_VERSION,
};
use crate::domain::object_store::cleanup::{
    inspect_records_quality, plan_pending_pair_removals, plan_tombstone_removals,
    PendingDiagnostics, PendingPairRemoval, SyncStateVerifier, TombstoneRetentionPlan,
};
use crate::domain::object_store::diagnostics::detect_orphans;
use crate::error::Error;

const MAX_TOMBSTONE_REMOVALS_PER_BATCH: usize = 200;
const MAX_PENDING_PAIRS_PER_BATCH: usize = 100;

/// Executes one automatic library maintenance cycle.
pub struct MaintenanceService<'a> {
    root: LibraryRootId,
    config: &'a MaintenanceConfig,
    control: &'a dyn ControlPlanePort,
    cleanup_port: &'a dyn MaintenanceCleanupPort,
    projection: &'a dyn LibraryProjectionPort,
    logger: Option<&'a dyn MaintenanceReportSink>,
    sync_state: SyncStateVerifier,
}

impl<'a> MaintenanceService<'a> {
    /// Create a service that retains synchronized tombstones unless evidence is supplied.
    #[must_use]
    pub fn new(
        root: LibraryRootId,
        config: &'a MaintenanceConfig,
        control: &'a dyn ControlPlanePort,
        cleanup_port: &'a dyn MaintenanceCleanupPort,
        projection: &'a dyn LibraryProjectionPort,
        logger: Option<&'a dyn MaintenanceReportSink>,
    ) -> Self {
        Self::with_sync_state(
            root,
            config,
            control,
            cleanup_port,
            projection,
            logger,
            SyncStateVerifier::unknown(),
        )
    }

    /// Create a maintenance service with explicit device-confirmation evidence.
    #[must_use]
    pub fn with_sync_state(
        root: LibraryRootId,
        config: &'a MaintenanceConfig,
        control: &'a dyn ControlPlanePort,
        cleanup_port: &'a dyn MaintenanceCleanupPort,
        projection: &'a dyn LibraryProjectionPort,
        logger: Option<&'a dyn MaintenanceReportSink>,
        sync_state: SyncStateVerifier,
    ) -> Self {
        Self {
            root,
            config,
            control,
            cleanup_port,
            projection,
            logger,
            sync_state,
        }
    }

    /// Execute every enabled maintenance phase and return its combined report.
    ///
    /// # Errors
    ///
    /// Returns the first phase or report-persistence error after read-only
    /// diagnostics have still been attempted.
    #[allow(clippy::too_many_lines)]
    pub fn run_maintenance(&self) -> Result<MaintenanceReport, Error> {
        if !self.config.auto_maintenance_enabled {
            return Ok(MaintenanceReport::skipped());
        }
        self.config.validate()?;
        let manifest = self
            .control
            .read_manifest(self.root)?
            .ok_or_else(|| Error::conflict("maintenance requires an existing library manifest"))?;
        let durable = self.control.durability().ok_or_else(|| {
            Error::unavailable(
                "library durability",
                "directory commit adapter is not configured",
            )
        })?;
        let journaled = manifest.format_version >= CURRENT_FORMAT_VERSION;
        let start = SystemTime::now();
        let mut report = MaintenanceReport::new();
        let mut first_error = None;
        let mut destructive_allowed = journaled;
        let mut base_head = None;

        // Strict recovery is the precondition for every destructive phase.
        match durable.recover(self.root) {
            Ok(replay) => {
                base_head = replay.head().map(|(seq, digest)| (seq, digest.to_owned()));
            }
            Err(error) => {
                first_error = Some(error);
                destructive_allowed = false;
            }
        }

        // Phase 1: checkpoint orphan collection.
        if destructive_allowed {
            match self.cleanup_port.collect_checkpoint_orphans(self.root) {
                Ok(summary) => {
                    report = report.with_checkpoint_cleanup(cleanup_from_summary(
                        "checkpoint_orphan_cleanup",
                        summary,
                    ));
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                    destructive_allowed = false;
                }
            }
        }

        // Phase 2: tombstone retirement.
        if destructive_allowed {
            match self.retire_tombstones(manifest.library_id, base_head.as_ref()) {
                Ok(result) => report = report.with_tombstone_cleanup(result),
                Err(error) => {
                    first_error.get_or_insert(error);
                    destructive_allowed = false;
                }
            }
        }

        // Phase 3: pending diagnostics (read-only) and optional paired cleanup.
        match durable.replay_projection(self.root, ProjectionReplayMode::ReadOnly) {
            Ok(replay) => {
                base_head = replay.head().map(|(seq, digest)| (seq, digest.to_owned()));
                match fold_replay_states(&replay, None) {
                    Ok(map) => {
                        let state_refs: Vec<&DurableStateChange> = map.into_values().collect();
                        let now_ms = now_ms();
                        match PendingDiagnostics::analyze(
                            &state_refs,
                            self.config.pending_timeout_days,
                            now_ms,
                        ) {
                            Ok(diagnostics) => {
                                report =
                                    report.with_pending_diagnostics(PendingDiagnosticsResult {
                                        total_pending: diagnostics.total_pending,
                                        timeout_count: diagnostics.timeout_count,
                                        recommendations: diagnostics.recommendations,
                                    });
                            }
                            Err(error) => {
                                first_error.get_or_insert(error);
                            }
                        }
                        if destructive_allowed && self.config.auto_cleanup_timeout_pending {
                            match self.cleanup_pending_pairs(
                                manifest.library_id,
                                base_head.as_ref(),
                                &state_refs,
                                now_ms,
                            ) {
                                Ok(result) => report = report.with_pending_cleanup(result),
                                Err(error) => {
                                    first_error.get_or_insert(error);
                                }
                            }
                        }
                    }
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                }
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }

        // Phase 4: read-only records quality and orphan diagnostics.
        if self.config.optimize_records_quality {
            match self.read_all_records() {
                Ok(records) => {
                    let refs: Vec<&PortableRecord> =
                        records.iter().map(|(_, record)| record).collect();
                    report =
                        report.with_records_quality(inspect_records_quality(refs.iter().copied()));
                    report = report.with_orphan_diagnostics(detect_orphans(refs));
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }

        let duration_ms = start.elapsed().map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        });
        report = report.with_duration(duration_ms);
        if let Some(logger) = self.logger {
            logger.save_report(&report)?;
        }
        first_error.map_or(Ok(report), Err)
    }

    fn retire_tombstones(
        &self,
        library_id: crate::domain::library::LibraryId,
        base_head: Option<&(u64, String)>,
    ) -> Result<CleanupResult, Error> {
        let inventory = self.cleanup_port.removal_inventory(self.root)?;
        let plan: TombstoneRetentionPlan = plan_tombstone_removals(
            &inventory.tombstones,
            self.config.tombstone_retention_days,
            SystemTime::now(),
            &self.sync_state,
        );
        let mut deleted_count = 0;
        let mut space_saved = 0_u64;
        for chunk in plan.items.chunks(MAX_TOMBSTONE_REMOVALS_PER_BATCH) {
            let removals: Vec<RecordRemoval> =
                chunk.iter().map(|item| item.removal.clone()).collect();
            let operation_id = maintenance_operation_id("tombstone_cleanup", base_head, &removals)?;
            let mut batch =
                LibraryBatch::new(operation_id, library_id, ChangeOrigin::Recovery, Vec::new());
            batch.record_removals = removals;
            commit_then_project(self.control, self.root, &batch, |commit| {
                self.projection
                    .project_verified_library_commit(self.root, commit)
                    .map(|_| ())
            })?;
            deleted_count += chunk.len();
            space_saved += chunk.iter().map(|item| item.byte_length).sum::<u64>();
        }
        Ok(CleanupResult {
            operation: "tombstone_cleanup".to_owned(),
            deleted_count,
            space_saved,
            errors: Vec::new(),
        })
    }

    fn cleanup_pending_pairs(
        &self,
        library_id: crate::domain::library::LibraryId,
        base_head: Option<&(u64, String)>,
        state_refs: &[&DurableStateChange],
        now_ms: u64,
    ) -> Result<CleanupResult, Error> {
        let inventory = self.cleanup_port.removal_inventory(self.root)?;
        let pairs: Vec<PendingPairRemoval> =
            plan_pending_pair_removals(state_refs, &inventory.indexed_files, self.config, now_ms)?;
        let mut deleted_count = 0;
        let mut space_saved = 0_u64;
        for chunk in pairs.chunks(MAX_PENDING_PAIRS_PER_BATCH) {
            let mut removals: Vec<StateRemoval> = Vec::with_capacity(chunk.len() * 2);
            for pair in chunk {
                removals.push(pair.pending.clone());
                removals.push(pair.disposition.clone());
                space_saved += pair.byte_length;
            }
            let operation_id =
                maintenance_operation_id("pending_timeout_cleanup", base_head, &removals)?;
            let mut batch =
                LibraryBatch::new(operation_id, library_id, ChangeOrigin::Recovery, Vec::new());
            batch.state_removals = removals;
            commit_then_project(self.control, self.root, &batch, |commit| {
                self.projection
                    .project_verified_library_commit(self.root, commit)
                    .map(|_| ())
            })?;
            deleted_count += chunk.len() * 2;
        }
        Ok(CleanupResult {
            operation: "pending_timeout_cleanup".to_owned(),
            deleted_count,
            space_saved,
            errors: Vec::new(),
        })
    }

    fn read_all_records(&self) -> Result<Vec<(RecordKind, PortableRecord)>, Error> {
        let mut records = Vec::new();
        for kind in RecordKind::ALL {
            for document in self.control.list_record_documents(self.root, *kind)? {
                records.push((*kind, document.into_record()));
            }
        }
        Ok(records)
    }
}

fn cleanup_from_summary(operation: &str, summary: SnapshotOrphanCollection) -> CleanupResult {
    CleanupResult {
        operation: operation.to_owned(),
        deleted_count: summary.deleted_count,
        space_saved: summary.space_saved,
        errors: Vec::new(),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

fn maintenance_operation_id<T: Serialize>(
    kind_tag: &str,
    base_head: Option<&(u64, String)>,
    items: &T,
) -> Result<uuid::Uuid, Error> {
    let encoded = serde_json::to_vec(items).map_err(|error| {
        Error::unavailable_with_source(
            "maintenance operation",
            "cannot encode planned maintenance items",
            error,
        )
    })?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"echo.maintenance-operation.v1\0");
    hasher.update(kind_tag.as_bytes());
    if let Some((seq, digest)) = base_head {
        hasher.update(&seq.to_be_bytes());
        hasher.update(digest.as_bytes());
    }
    hasher.update(&encoded);
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest.as_bytes()[..16]);
    let id = uuid::Uuid::from_bytes(bytes);
    if id.is_nil() {
        Ok(uuid::Uuid::from_u128(1))
    } else {
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::ports::{
        ControlPlanePort, LibraryDurabilityPort, LibraryProjectionVerifiedPort, LibraryRepository,
        MaintenanceCleanupPort,
    };
    use crate::domain::entities::LibraryRoot;
    use crate::domain::ids::Revision;
    use crate::domain::library::durability::{
        FrozenMutation, LibraryBatch, MutationDisposition, MutationOperation, MutationStatus,
        StateKey, StateNamespace, StateTarget,
    };
    use crate::domain::library::{
        DeviceId, FavoriteRecord, HybridLogicalClock, LibraryId, LibraryManifest, PortableRecord,
        PortableRecordEnvelope, PortableSerialize,
    };
    use crate::domain::object_store::cleanup::RemovalInventory;
    use crate::domain::sync::{
        AuthorityId, DeviceId as SyncDeviceId, Epoch, LibraryId as SyncLibraryId,
        MutationCandidate, MutationId, ObjectKey, SyncBinding,
    };
    use crate::infrastructure::filesystem::{MaintenanceLogger, RootControlPlane, RootRegistry};
    use crate::infrastructure::sqlite::SqliteDatabase;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use uuid::Uuid;

    struct FakeCleanup {
        collect_calls: AtomicUsize,
        inventory_calls: AtomicUsize,
        fail_collect: bool,
        fail_inventory: bool,
        summary: SnapshotOrphanCollection,
        inventory: RemovalInventory,
    }

    impl MaintenanceCleanupPort for FakeCleanup {
        fn collect_checkpoint_orphans(
            &self,
            _root: LibraryRootId,
        ) -> Result<SnapshotOrphanCollection, Error> {
            self.collect_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_collect {
                Err(Error::unavailable("checkpoint cleanup", "injected failure"))
            } else {
                Ok(self.summary)
            }
        }

        fn removal_inventory(&self, _root: LibraryRootId) -> Result<RemovalInventory, Error> {
            self.inventory_calls.fetch_add(1, Ordering::SeqCst);
            if self.fail_inventory {
                Err(Error::unavailable("removal inventory", "injected failure"))
            } else {
                Ok(self.inventory.clone())
            }
        }
    }

    struct Fixture {
        dir: tempfile::TempDir,
        registry: RootRegistry,
        root: LibraryRootId,
        library: LibraryId,
        plane: RootControlPlane,
        database: SqliteDatabase,
    }

    fn fixture(manifest_version: u64) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let registry = RootRegistry::new();
        let root = LibraryRootId::new();
        registry.register(root, dir.path());
        let library = LibraryId::from_uuid(Uuid::from_u128(0x9001));
        let plane = RootControlPlane::new(registry.clone());
        let mut manifest = LibraryManifest::new(library, "maintenance-test");
        manifest.format_version = manifest_version;
        plane.write_manifest(root, &manifest).unwrap();
        let database = SqliteDatabase::open(dir.path().join("state.sqlite")).unwrap();
        LibraryRepository::upsert(
            &database,
            &LibraryRoot::new(root, dir.path().to_path_buf(), true, true),
        )
        .unwrap();
        Fixture {
            dir,
            registry,
            root,
            library,
            plane,
            database,
        }
    }

    impl Fixture {
        fn cleanup_with(inventory: RemovalInventory) -> FakeCleanup {
            FakeCleanup {
                collect_calls: AtomicUsize::new(0),
                inventory_calls: AtomicUsize::new(0),
                fail_collect: false,
                fail_inventory: false,
                summary: SnapshotOrphanCollection::default(),
                inventory,
            }
        }
    }

    fn favorite_batch(library: LibraryId, operation: u128, id: Uuid) -> LibraryBatch {
        LibraryBatch::new(
            Uuid::from_u128(operation),
            library,
            ChangeOrigin::LocalEdit,
            vec![PortableRecordEnvelope::new(
                PortableRecord::Favorite(FavoriteRecord {
                    song_uuid: id,
                    revision: Revision::INITIAL,
                    updated_by_device_id: DeviceId::new(),
                    hlc: HybridLogicalClock::default(),
                    is_favorite: true,
                    favorited_at: None,
                }),
                None,
            )
            .unwrap()],
        )
    }

    fn project_commit(fixture: &Fixture, batch: &LibraryBatch) {
        commit_then_project(&fixture.plane, fixture.root, batch, |commit| {
            fixture
                .database
                .project_verified_library_commit(fixture.root, commit)
                .map(|_| ())
        })
        .unwrap();
    }

    fn binding() -> SyncBinding {
        SyncBinding {
            library_id: SyncLibraryId::from_uuid(Uuid::from_u128(9010)),
            authority_id: AuthorityId::from_uuid(Uuid::from_u128(9011)),
            epoch: Epoch::INITIAL,
        }
    }

    fn namespace() -> StateNamespace {
        StateNamespace::Bound { binding: binding() }
    }

    fn scoped(
        namespace: StateNamespace,
        target: StateTarget,
        payload: serde_json::Value,
    ) -> DurableStateChange {
        DurableStateChange::scoped(StateKey { namespace, target }, payload).unwrap()
    }

    fn pair_states(index: u128) -> Vec<DurableStateChange> {
        let author = SyncDeviceId::from_uuid(Uuid::from_u128(9020));
        let mutation_id = MutationId::from_uuid(Uuid::from_u128(1000 + index));
        let candidate = MutationCandidate {
            mutation_id,
            origin_device_id: author,
            origin_seq: 1,
            previous_mutation_id: None,
            object: ObjectKey::Song(crate::domain::ids::SongId::from_uuid(Uuid::from_u128(
                9030 + index,
            ))),
            base_object_version: None,
            payload: json!({"title": format!("value-{index}")}),
            resource_refs: vec![],
        };
        let original_body = serde_json::to_string(&candidate.payload).unwrap();
        let frozen = FrozenMutation {
            candidate,
            operation: MutationOperation::Upsert,
            local_revision: Revision::from_u64(1),
            frozen_at_ms: 1,
            original_body,
            original_resources_body: "[]".into(),
            payload_digest: "a".repeat(64),
        };
        let body_digest = frozen.content_hash().unwrap();
        let pending = scoped(
            namespace(),
            StateTarget::Mutation {
                author,
                mutation_id,
                body_digest: body_digest.clone(),
            },
            json!({"frozen": frozen}),
        );
        let disposition = scoped(
            namespace(),
            StateTarget::MutationDisposition {
                author,
                mutation_id,
                body_digest: body_digest.clone(),
            },
            json!({
                "disposition": MutationDisposition {
                    author,
                    mutation_id,
                    frozen_body_digest: body_digest,
                    status: MutationStatus::Confirmed,
                    outcome: None,
                }
            }),
        );
        let proof = scoped(
            namespace(),
            StateTarget::Receipt {
                author,
                mutation_id,
            },
            json!({
                "author": author.as_uuid().to_string(),
                "mutation_id": mutation_id.as_uuid().to_string()
            }),
        );
        vec![pending, disposition, proof]
    }

    #[test]
    fn maintenance_service_respects_disabled_config() {
        let fixture = fixture(3);
        let config = MaintenanceConfig {
            auto_maintenance_enabled: false,
            ..MaintenanceConfig::default()
        };
        let cleanup = Fixture::cleanup_with(RemovalInventory::default());
        let report = MaintenanceService::new(
            fixture.root,
            &config,
            &fixture.plane,
            &cleanup,
            &fixture.database,
            None,
        )
        .run_maintenance()
        .unwrap();
        assert!(report.checkpoint_cleanup.is_none());
        assert_eq!(report.total_space_saved, 0);
        assert_eq!(cleanup.collect_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn maintenance_pre_recover_failure_never_calls_cleanup_or_commits() {
        let fixture = fixture(3);
        let batch = favorite_batch(fixture.library, 1, Uuid::from_u128(9100));
        LibraryDurabilityPort::commit(&fixture.plane, fixture.root, &batch).unwrap();
        let relative = {
            let id = Uuid::from_u128(9100).to_string();
            format!("echo/records/favorites/{}/{id}.json", &id[..2])
        };
        std::fs::remove_file(fixture.dir.path().join(relative)).unwrap();
        let config = MaintenanceConfig::default();
        let cleanup = Fixture::cleanup_with(RemovalInventory::default());
        let error = MaintenanceService::new(
            fixture.root,
            &config,
            &fixture.plane,
            &cleanup,
            &fixture.database,
            None,
        )
        .run_maintenance()
        .unwrap_err();
        let _ = error;
        assert_eq!(cleanup.collect_calls.load(Ordering::SeqCst), 0);
        assert_eq!(cleanup.inventory_calls.load(Ordering::SeqCst), 0);
        let replay = LibraryDurabilityPort::replay_projection(
            &fixture.plane,
            fixture.root,
            ProjectionReplayMode::ReadOnly,
        )
        .unwrap();
        assert_eq!(replay.commits.len(), 1);
    }

    #[test]
    fn maintenance_unjournaled_manifest_skips_deletion_and_gc() {
        let fixture = fixture(2);
        let config = MaintenanceConfig {
            auto_cleanup_timeout_pending: true,
            ..MaintenanceConfig::default()
        };
        let cleanup = Fixture::cleanup_with(RemovalInventory::default());
        let report = MaintenanceService::new(
            fixture.root,
            &config,
            &fixture.plane,
            &cleanup,
            &fixture.database,
            None,
        )
        .run_maintenance()
        .unwrap();
        assert_eq!(cleanup.collect_calls.load(Ordering::SeqCst), 0);
        assert_eq!(cleanup.inventory_calls.load(Ordering::SeqCst), 0);
        assert!(report.checkpoint_cleanup.is_none());
        assert!(report.tombstone_cleanup.is_none());
        assert!(report.pending_cleanup.is_none());
        assert!(report.pending_diagnostics.is_some());
        assert!(report.records_quality.is_some());
    }

    #[test]
    fn maintenance_destructive_error_stops_later_phases_but_saves_report() {
        let fixture = fixture(3);
        let config = MaintenanceConfig {
            auto_cleanup_timeout_pending: true,
            ..MaintenanceConfig::default()
        };
        let cleanup = FakeCleanup {
            collect_calls: AtomicUsize::new(0),
            inventory_calls: AtomicUsize::new(0),
            fail_collect: false,
            fail_inventory: true,
            summary: SnapshotOrphanCollection {
                deleted_count: 2,
                space_saved: 10,
            },
            inventory: RemovalInventory::default(),
        };
        let logger = MaintenanceLogger::new(fixture.dir.path().join("reports")).unwrap();
        let error = MaintenanceService::new(
            fixture.root,
            &config,
            &fixture.plane,
            &cleanup,
            &fixture.database,
            Some(&logger),
        )
        .run_maintenance()
        .unwrap_err();
        assert_eq!(error.code(), "unavailable");
        assert_eq!(cleanup.collect_calls.load(Ordering::SeqCst), 1);
        assert_eq!(cleanup.inventory_calls.load(Ordering::SeqCst), 1);
        let persisted = logger.latest_report().unwrap().unwrap();
        assert_eq!(
            persisted.checkpoint_cleanup.as_ref().unwrap().deleted_count,
            2
        );
        assert!(persisted.tombstone_cleanup.is_none());
        assert!(persisted.pending_cleanup.is_none());
        assert!(persisted.pending_diagnostics.is_some());
        assert!(persisted.records_quality.is_some());
    }

    #[test]
    fn maintenance_default_pending_config_diagnoses_without_deleting() {
        let fixture = fixture(3);
        let config = MaintenanceConfig::default();
        let cleanup = Fixture::cleanup_with(RemovalInventory::default());
        let report = MaintenanceService::new(
            fixture.root,
            &config,
            &fixture.plane,
            &cleanup,
            &fixture.database,
            None,
        )
        .run_maintenance()
        .unwrap();
        assert!(report.pending_diagnostics.is_some());
        assert!(report.pending_cleanup.is_none());
        assert_eq!(cleanup.inventory_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn pending_pair_plans_are_never_split_across_maintenance_batches() {
        let fixture = fixture(3);
        let mut states = Vec::new();
        for index in 0..205_u128 {
            states.extend(pair_states(index));
        }
        let mut setup = LibraryBatch::new(
            Uuid::from_u128(9200),
            fixture.library,
            ChangeOrigin::Recovery,
            vec![],
        );
        setup.state = states.clone();
        setup.validate().unwrap();
        project_commit(&fixture, &setup);

        let indexed_files = states
            .iter()
            .map(|state| {
                (
                    crate::domain::library::durability::state_materialized_relative(
                        state.kind, state.id,
                    ),
                    blake3::hash(&serde_json::to_vec(state).unwrap())
                        .to_hex()
                        .to_string(),
                )
            })
            .collect();
        let cleanup = Fixture::cleanup_with(RemovalInventory {
            indexed_files,
            tombstones: vec![],
        });
        let config = MaintenanceConfig {
            auto_cleanup_timeout_pending: true,
            pending_auto_cleanup_days: 60,
            optimize_records_quality: false,
            ..MaintenanceConfig::default()
        };
        let report = MaintenanceService::new(
            fixture.root,
            &config,
            &fixture.plane,
            &cleanup,
            &fixture.database,
            None,
        )
        .run_maintenance()
        .unwrap();
        let pending = report.pending_cleanup.as_ref().unwrap();
        assert_eq!(pending.deleted_count, 410);

        let replay = LibraryDurabilityPort::recover(
            &RootControlPlane::new(fixture.registry.clone()),
            fixture.root,
        )
        .unwrap();
        assert_eq!(replay.commits.len(), 4);
        let lengths: Vec<usize> = replay.commits[1..]
            .iter()
            .map(|commit| commit.batch.state_removals.len())
            .collect();
        assert_eq!(lengths, vec![200, 200, 10]);
        let mut pair_sequences = std::collections::BTreeMap::new();
        for commit in &replay.commits[1..] {
            let removals = &commit.batch.state_removals;
            for [pending, disposition] in removals.as_chunks::<2>().0 {
                let pending_key = pending.key.as_ref().unwrap();
                let disposition_key = disposition.key.as_ref().unwrap();
                let (pending_author, pending_mutation, pending_digest) = match &pending_key.target {
                    StateTarget::Mutation {
                        author,
                        mutation_id,
                        body_digest,
                    } => (*author, *mutation_id, body_digest.clone()),
                    other => panic!("unexpected pending target {other:?}"),
                };
                let (disp_author, disp_mutation, disp_digest) = match &disposition_key.target {
                    StateTarget::MutationDisposition {
                        author,
                        mutation_id,
                        body_digest,
                    } => (*author, *mutation_id, body_digest.clone()),
                    other => panic!("unexpected disposition target {other:?}"),
                };
                assert_eq!(pending_author, disp_author);
                assert_eq!(pending_mutation, disp_mutation);
                assert_eq!(pending_digest, disp_digest);
                assert_eq!(pending_key.namespace, disposition_key.namespace);
                let key = (pending_author.as_uuid(), pending_mutation.as_uuid());
                assert_eq!(
                    pair_sequences.insert(key, commit.library_commit_seq),
                    None,
                    "a pair must not cross batches"
                );
            }
        }
        assert_eq!(pair_sequences.len(), 205);
    }
}
