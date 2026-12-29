//! Local library maintenance service.
//!
//! Coordinates automatic cleanup operations including checkpoint management,
//! tombstone removal, and pending mutation diagnostics.

use std::path::Path;

use crate::application::ports::MaintenanceReportSink;
use crate::domain::library::maintenance_config::MaintenanceConfig;
use crate::domain::library::{CleanupResult, MaintenanceReport, PendingDiagnosticsResult};
use crate::domain::object_store::cleanup::{
    CheckpointManager, PendingCleaner, PendingDiagnostics, RecordsOptimizer, SyncStateVerifier,
    TimestampRepairResult, TombstoneCleaner,
};
use crate::domain::object_store::diagnostics::{OrphanDetectionReport, OrphanDetector};
use crate::error::Error;

/// Executes one automatic library maintenance cycle.
///
/// The service coordinates checkpoint cleanup, tombstone cleanup, pending
/// diagnostics, records optimization and report generation. It does not own a
/// background scheduler or database connection.
pub struct MaintenanceService<'a> {
    /// Root directory of the library.
    storage_root: &'a Path,

    /// Maintenance configuration.
    config: &'a MaintenanceConfig,

    /// Logger for maintenance reports.
    logger: Option<&'a dyn MaintenanceReportSink>,

    sync_state: SyncStateVerifier,
}

impl<'a> MaintenanceService<'a> {
    /// Create a service that retains synchronized tombstones unless evidence is supplied.
    #[must_use]
    pub const fn new(
        storage_root: &'a Path,
        config: &'a MaintenanceConfig,
        logger: Option<&'a dyn MaintenanceReportSink>,
    ) -> Self {
        Self::with_sync_state(storage_root, config, logger, SyncStateVerifier::unknown())
    }

    /// Create a maintenance service with explicit device-confirmation evidence.
    #[must_use]
    pub const fn with_sync_state(
        storage_root: &'a Path,
        config: &'a MaintenanceConfig,
        logger: Option<&'a dyn MaintenanceReportSink>,
        sync_state: SyncStateVerifier,
    ) -> Self {
        Self {
            storage_root,
            config,
            logger,
            sync_state,
        }
    }

    /// Execute every enabled maintenance phase and return its combined report.
    ///
    /// # Errors
    ///
    /// Returns the first phase or report-persistence error after all phases
    /// have been attempted. Non-critical per-file errors stay in the report.
    pub fn run_maintenance(&self) -> Result<MaintenanceReport, Error> {
        if !self.config.auto_maintenance_enabled {
            return Ok(MaintenanceReport::skipped());
        }

        let start = std::time::SystemTime::now();
        let mut report = MaintenanceReport::new();
        let mut first_error = None;

        // Phase 1: Checkpoint cleanup
        match self.cleanup_checkpoints() {
            Ok(result) => report = report.with_checkpoint_cleanup(result),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }

        // Phase 2: Tombstone cleanup
        match self.cleanup_tombstones() {
            Ok(result) => report = report.with_tombstone_cleanup(result),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }

        // Phase 3: Pending diagnostics and cleanup
        match self.diagnose_and_cleanup_pending() {
            Ok((diagnostics, cleanup)) => {
                report = report.with_pending_diagnostics(diagnostics);
                if let Some(cleanup_result) = cleanup {
                    report = report.with_pending_cleanup(cleanup_result);
                }
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }

        // Phase 4: Records optimization (optional)
        if self.config.optimize_records_quality {
            match self.optimize_records() {
                Ok(result) => report = report.with_records_optimization(result),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
            match self.repair_playlist_item_timestamps() {
                Ok(result) => report = report.with_playlist_timestamp_repairs(result),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
            match self.detect_orphaned_records() {
                Ok(result) => report = report.with_orphan_diagnostics(result),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }

        // Calculate duration
        let duration_ms = start.elapsed().map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        });

        report = report.with_duration(duration_ms);

        // Log the report if logger is available
        if let Some(logger) = self.logger {
            logger.save_report(&report)?;
        }

        first_error.map_or_else(|| Ok(report), Err)
    }

    /// Clean up old checkpoints based on retention policy.
    fn cleanup_checkpoints(&self) -> Result<CleanupResult, Error> {
        let manager = CheckpointManager::new(self.storage_root);

        // Generate cleanup plan using min_age_hours from config
        let min_age_hours = self.config.checkpoint_orphan_min_age_hours as usize;
        let plan = manager.plan_cleanup(min_age_hours)?;

        // If no work to do, return empty result
        if !plan.has_work() {
            return Ok(CleanupResult::empty("checkpoint_orphan_cleanup"));
        }

        // Execute the cleanup
        manager.execute_cleanup(&plan)
    }

    /// Clean up old tombstones based on retention policy.
    fn cleanup_tombstones(&self) -> Result<CleanupResult, Error> {
        let cleaner = TombstoneCleaner::with_sync_state(
            self.storage_root,
            self.config,
            self.sync_state.clone(),
        );

        // Generate cleanup plan
        let plan = cleaner.plan_cleanup()?;

        // If no work to do, return empty result
        if !plan.has_work() {
            return Ok(CleanupResult::empty("tombstone_cleanup"));
        }

        // Execute the cleanup
        cleaner.execute_cleanup(&plan)
    }

    /// Diagnose pending mutations that may be stuck.
    fn diagnose_pending(&self) -> Result<PendingDiagnosticsResult, Error> {
        let diagnostics = PendingDiagnostics::new(self.storage_root, self.config);
        let report = diagnostics.scan()?;

        Ok(PendingDiagnosticsResult {
            total_pending: report.total_pending,
            timeout_count: report.timeout_count,
            recommendations: report.recommendations,
        })
    }

    /// Diagnose pending mutations and clean up expired files when explicitly enabled.
    fn diagnose_and_cleanup_pending(
        &self,
    ) -> Result<(PendingDiagnosticsResult, Option<CleanupResult>), Error> {
        // Diagnostics run first so the report describes the state before cleanup.
        let diagnostics = self.diagnose_pending()?;

        if !self.config.auto_cleanup_timeout_pending {
            return Ok((diagnostics, None));
        }

        let cleaner = PendingCleaner::new(self.storage_root, self.config);
        let plan = cleaner.plan_cleanup()?;
        let cleanup = if plan.has_work() {
            Some(cleaner.execute_cleanup(&plan)?)
        } else {
            None
        };

        Ok((diagnostics, cleanup))
    }

    /// Optimize records data quality.
    fn optimize_records(&self) -> Result<CleanupResult, Error> {
        let optimizer = RecordsOptimizer::new(self.storage_root);

        // Analyze favorites
        let plan = optimizer.analyze_favorites()?;

        // If no work to do, return empty result
        if !plan.has_work() {
            return Ok(CleanupResult::empty("records_optimization"));
        }

        // Execute the optimization
        optimizer.execute_optimization(&plan)
    }

    fn repair_playlist_item_timestamps(&self) -> Result<TimestampRepairResult, Error> {
        let optimizer = RecordsOptimizer::new(self.storage_root);
        let plan = optimizer.analyze_playlist_item_timestamps()?;
        if !plan.has_work() {
            return Ok(TimestampRepairResult {
                updated_count: 0,
                errors: Vec::new(),
            });
        }
        Ok(optimizer.execute_timestamp_repairs(&plan))
    }

    fn detect_orphaned_records(&self) -> Result<OrphanDetectionReport, Error> {
        OrphanDetector::new(self.storage_root).detect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::filesystem::MaintenanceLogger;
    use uuid::Uuid;

    fn set_file_age_days(path: &Path, days: u64) {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .cast_signed()
            - days.cast_signed() * 86_400;
        filetime::set_file_mtime(path, filetime::FileTime::from_unix_time(timestamp, 0)).unwrap();
    }

    fn write_tombstone(path: &Path) {
        std::fs::write(
            path,
            serde_json::to_vec(&serde_json::json!({
                "type": "tombstone",
                "object_uuid": Uuid::from_u128(1),
                "deleted_kind": "song",
                "revision": 0,
                "updated_by_device_id": Uuid::from_u128(100),
                "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0}
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn maintenance_service_runs_checkpoint_cleanup() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-service");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let state_dir = temp_dir.join("state");
        let chunks_dir = state_dir.join("checkpoint-chunks");
        std::fs::create_dir_all(&chunks_dir).unwrap();

        // Create empty metadata (no active shards)
        let metadata = r#"{
            "version": 2,
            "seq": 100,
            "head": "test",
            "files": {},
            "files_snapshot": { "shards": {} }
        }"#;
        std::fs::write(state_dir.join("materialized-checkpoint.json"), metadata).unwrap();

        // Create 5 orphaned chunks with old timestamps
        for i in 1..=5 {
            let hash = format!("orphan_hash_{i:032x}");
            let path = chunks_dir.join(format!("{hash}.json"));
            std::fs::write(&path, "{}").unwrap();

            // Set old timestamp (> 24 hours ago)
            let old_time = filetime::FileTime::from_unix_time(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    .cast_signed()
                    - 48 * 3600, // 48 hours ago
                0,
            );
            filetime::set_file_mtime(&path, old_time).unwrap();
        }

        // Configure with 1 hour min age
        let config = MaintenanceConfig {
            checkpoint_orphan_min_age_hours: 1,
            ..MaintenanceConfig::default()
        };

        let service = MaintenanceService::new(&temp_dir, &config, None);
        let report = service.run_maintenance().unwrap();

        // Should have cleaned up all 5 orphaned chunks
        assert!(report.checkpoint_cleanup.is_some());
        let cleanup = report.checkpoint_cleanup.as_ref().unwrap();
        assert_eq!(cleanup.deleted_count, 5);
        assert!(cleanup.space_saved > 0);

        // Verify all orphaned files are deleted
        let remaining = std::fs::read_dir(&chunks_dir)
            .unwrap()
            .filter_map(Result::ok)
            .count();
        assert_eq!(remaining, 0);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_service_respects_disabled_config() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-disabled");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let config = MaintenanceConfig {
            auto_maintenance_enabled: false,
            ..MaintenanceConfig::default()
        };

        let service = MaintenanceService::new(&temp_dir, &config, None);
        let report = service.run_maintenance().unwrap();

        // Should skip all maintenance
        assert!(report.checkpoint_cleanup.is_none());
        assert_eq!(report.total_space_saved, 0);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_service_logs_report() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-logging");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let log_dir = temp_dir.join("logs");
        std::fs::create_dir_all(&temp_dir).unwrap();

        let config = MaintenanceConfig::default();
        let logger = MaintenanceLogger::new(&log_dir).unwrap();

        let service = MaintenanceService::new(&temp_dir, &config, Some(&logger));
        let _ = service.run_maintenance().unwrap();

        // Should have written a log file
        let entries: Vec<_> = std::fs::read_dir(&log_dir)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .collect();

        assert_eq!(entries.len(), 1);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_service_handles_no_checkpoints() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-empty");
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();

        let config = MaintenanceConfig::default();
        let service = MaintenanceService::new(&temp_dir, &config, None);
        let report = service.run_maintenance().unwrap();

        // Should succeed with no work done
        assert!(report.checkpoint_cleanup.is_some());
        let cleanup = report.checkpoint_cleanup.as_ref().unwrap();
        assert_eq!(cleanup.deleted_count, 0);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_service_runs_tombstone_cleanup() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-tombstone");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let tombstones_dir = temp_dir.join("records/tombstones/ab");
        std::fs::create_dir_all(&tombstones_dir).unwrap();

        // Create old tombstones
        for i in 0..5 {
            write_tombstone(&tombstones_dir.join(format!("tomb{i}.json")));
        }

        // Configure to delete immediately (0 days retention)
        let config = MaintenanceConfig {
            tombstone_retention_days: 0,
            ..MaintenanceConfig::default()
        };

        let service = MaintenanceService::with_sync_state(
            &temp_dir,
            &config,
            None,
            SyncStateVerifier::standalone(),
        );
        let report = service.run_maintenance().unwrap();

        // Should have cleaned up tombstones
        assert!(report.tombstone_cleanup.is_some());
        let cleanup = report.tombstone_cleanup.as_ref().unwrap();
        assert_eq!(cleanup.deleted_count, 5);
        assert!(cleanup.space_saved > 0);

        // Verify files were deleted
        let remaining = std::fs::read_dir(&tombstones_dir)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .count();
        assert_eq!(remaining, 0);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_service_runs_both_checkpoint_and_tombstone_cleanup() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-both");
        let _ = std::fs::remove_dir_all(&temp_dir);

        // Create metadata and orphaned checkpoints
        let state_dir = temp_dir.join("state");
        let chunks_dir = state_dir.join("checkpoint-chunks");
        std::fs::create_dir_all(&chunks_dir).unwrap();

        let metadata = r#"{
            "version": 2,
            "seq": 100,
            "head": "test",
            "files": {},
            "files_snapshot": { "shards": {} }
        }"#;
        std::fs::write(state_dir.join("materialized-checkpoint.json"), metadata).unwrap();

        for i in 0..5 {
            let hash = format!("orphan_{i:032x}");
            let path = chunks_dir.join(format!("{hash}.json"));
            std::fs::write(&path, "{}").unwrap();
            let old_time = filetime::FileTime::from_unix_time(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    .cast_signed()
                    - 48 * 3600,
                0,
            );
            filetime::set_file_mtime(&path, old_time).unwrap();
        }

        // Create tombstones
        let tombstones_dir = temp_dir.join("records/tombstones/cd");
        std::fs::create_dir_all(&tombstones_dir).unwrap();
        for i in 0..3 {
            write_tombstone(&tombstones_dir.join(format!("tomb{i}.json")));
        }

        let config = MaintenanceConfig {
            checkpoint_orphan_min_age_hours: 1,
            tombstone_retention_days: 0,
            ..MaintenanceConfig::default()
        };

        let service = MaintenanceService::with_sync_state(
            &temp_dir,
            &config,
            None,
            SyncStateVerifier::standalone(),
        );
        let report = service.run_maintenance().unwrap();

        // Both cleanups should have run
        assert!(report.checkpoint_cleanup.is_some());
        assert!(report.tombstone_cleanup.is_some());

        let checkpoint_cleanup = report.checkpoint_cleanup.as_ref().unwrap();
        let tombstone_cleanup = report.tombstone_cleanup.as_ref().unwrap();

        assert_eq!(checkpoint_cleanup.deleted_count, 5);
        assert_eq!(tombstone_cleanup.deleted_count, 3);

        // Total space saved should be sum of both
        let expected_total = checkpoint_cleanup.space_saved + tombstone_cleanup.space_saved;
        assert_eq!(report.total_space_saved, expected_total);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_service_runs_pending_diagnostics() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-pending");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let pending_dir = temp_dir.join("state/pending");
        std::fs::create_dir_all(&pending_dir).unwrap();

        // Create old pending items
        for i in 0..10 {
            std::fs::write(
                pending_dir.join(format!("pending{i}.json")),
                r#"{"mutation": "test"}"#,
            )
            .unwrap();
        }

        // Configure to flag immediately
        let config = MaintenanceConfig {
            pending_timeout_days: 0,
            ..MaintenanceConfig::default()
        };

        let service = MaintenanceService::new(&temp_dir, &config, None);
        let report = service.run_maintenance().unwrap();

        // Should have diagnostic report
        assert!(report.pending_diagnostics.is_some());
        let diagnostics = report.pending_diagnostics.as_ref().unwrap();
        assert_eq!(diagnostics.total_pending, 10);
        assert_eq!(diagnostics.timeout_count, 10);
        assert!(!diagnostics.recommendations.is_empty());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_service_skips_pending_cleanup_by_default() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-pending-disabled");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let pending_dir = temp_dir.join("state/pending");
        std::fs::create_dir_all(&pending_dir).unwrap();
        let old_pending = pending_dir.join("old.json");
        std::fs::write(&old_pending, r#"{"mutation":"old"}"#).unwrap();
        set_file_age_days(&old_pending, 120);

        let config = MaintenanceConfig::default();
        let service = MaintenanceService::new(&temp_dir, &config, None);
        let report = service.run_maintenance().unwrap();

        assert!(report.pending_diagnostics.is_some());
        assert!(report.pending_cleanup.is_none());
        assert!(old_pending.exists());
        assert_eq!(report.total_space_saved, 0);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_service_cleans_expired_pending_when_enabled() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-pending-enabled");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let pending_dir = temp_dir.join("state/pending");
        std::fs::create_dir_all(&pending_dir).unwrap();
        let old_pending = pending_dir.join("old.json");
        let recent_pending = pending_dir.join("recent.json");
        std::fs::write(&old_pending, r#"{"mutation":"old"}"#).unwrap();
        std::fs::write(&recent_pending, r#"{"mutation":"recent"}"#).unwrap();
        set_file_age_days(&old_pending, 61);

        let config = MaintenanceConfig {
            auto_cleanup_timeout_pending: true,
            pending_auto_cleanup_days: 60,
            ..MaintenanceConfig::default()
        };
        let service = MaintenanceService::new(&temp_dir, &config, None);
        let report = service.run_maintenance().unwrap();

        let diagnostics = report.pending_diagnostics.as_ref().unwrap();
        assert_eq!(diagnostics.total_pending, 2);
        assert_eq!(diagnostics.timeout_count, 1);

        let cleanup = report.pending_cleanup.as_ref().unwrap();
        assert_eq!(cleanup.operation, "pending_timeout_cleanup");
        assert_eq!(cleanup.deleted_count, 1);
        assert!(cleanup.space_saved > 0);
        assert!(cleanup.errors.is_empty());
        assert_eq!(report.total_space_saved, cleanup.space_saved);
        assert!(!old_pending.exists());
        assert!(recent_pending.exists());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_service_reports_phase_error_after_completing_other_phases() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-phase-error");
        let _ = std::fs::remove_dir_all(&temp_dir);
        let favorites_dir = temp_dir.join("records/favorites/ab");
        let pending_dir = temp_dir.join("state/pending");
        std::fs::create_dir_all(&favorites_dir).unwrap();
        std::fs::create_dir_all(&pending_dir).unwrap();
        std::fs::write(favorites_dir.join("broken.json"), "{not-json").unwrap();
        std::fs::write(pending_dir.join("pending.json"), r#"{"mutation":"test"}"#).unwrap();
        let config = MaintenanceConfig {
            pending_timeout_days: 0,
            ..MaintenanceConfig::default()
        };
        let logger = MaintenanceLogger::new(temp_dir.join("logs")).unwrap();

        let result = MaintenanceService::new(&temp_dir, &config, Some(&logger)).run_maintenance();

        assert!(result.is_err());
        let persisted = logger.latest_report().unwrap().unwrap();
        assert_eq!(
            persisted
                .pending_diagnostics
                .as_ref()
                .unwrap()
                .timeout_count,
            1
        );
        assert!(persisted.records_optimization.is_none());
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_service_runs_all_phases() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-all");
        let _ = std::fs::remove_dir_all(&temp_dir);

        // Create metadata and orphaned checkpoints
        let state_dir = temp_dir.join("state");
        let chunks_dir = state_dir.join("checkpoint-chunks");
        std::fs::create_dir_all(&chunks_dir).unwrap();

        let metadata = r#"{
            "version": 2,
            "seq": 100,
            "head": "test",
            "files": {},
            "files_snapshot": { "shards": {} }
        }"#;
        std::fs::write(state_dir.join("materialized-checkpoint.json"), metadata).unwrap();

        for i in 0..3 {
            let hash = format!("orphan_{i:032x}");
            let path = chunks_dir.join(format!("{hash}.json"));
            std::fs::write(&path, "{}").unwrap();
            let old_time = filetime::FileTime::from_unix_time(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
                    .cast_signed()
                    - 48 * 3600,
                0,
            );
            filetime::set_file_mtime(&path, old_time).unwrap();
        }

        // Create tombstones
        let tombstones_dir = temp_dir.join("records/tombstones/ef");
        std::fs::create_dir_all(&tombstones_dir).unwrap();
        for i in 0..2 {
            write_tombstone(&tombstones_dir.join(format!("tomb{i}.json")));
        }

        // Create pending items
        let pending_dir = temp_dir.join("state/pending");
        std::fs::create_dir_all(&pending_dir).unwrap();
        std::fs::write(pending_dir.join("pending1.json"), r#"{"mutation": "test"}"#).unwrap();

        let config = MaintenanceConfig {
            checkpoint_orphan_min_age_hours: 1,
            tombstone_retention_days: 0,
            pending_timeout_days: 0,
            ..MaintenanceConfig::default()
        };

        let service = MaintenanceService::with_sync_state(
            &temp_dir,
            &config,
            None,
            SyncStateVerifier::standalone(),
        );
        let report = service.run_maintenance().unwrap();

        // All three phases should have run
        assert!(report.checkpoint_cleanup.is_some());
        assert!(report.tombstone_cleanup.is_some());
        assert!(report.pending_diagnostics.is_some());

        let checkpoint = report.checkpoint_cleanup.as_ref().unwrap();
        let tombstone = report.tombstone_cleanup.as_ref().unwrap();
        let pending = report.pending_diagnostics.as_ref().unwrap();

        assert_eq!(checkpoint.deleted_count, 3);
        assert_eq!(tombstone.deleted_count, 2);
        assert_eq!(pending.timeout_count, 1);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
