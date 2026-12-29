//! Pending mutation diagnostics and optional cleanup for automatic maintenance.
//!
//! Provides tools for detecting stuck pending mutations and, when explicitly
//! enabled, deleting pending mutation files older than the configured
//! retention window.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::domain::library::maintenance_config::MaintenanceConfig;
use crate::domain::library::{CleanupError, CleanupResult};
use crate::error::Error;

/// Scans pending mutation files and reports age-based timeout diagnostics.
pub struct PendingDiagnostics<'a> {
    /// Root directory of the library.
    storage_root: &'a Path,

    /// Maintenance configuration.
    config: &'a MaintenanceConfig,
}

/// A pending mutation that may be stuck.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingItem {
    /// ID of the pending mutation.
    pub id: String,

    /// Age in days.
    pub age_days: u64,

    /// File size in bytes.
    pub size_bytes: u64,

    /// Possible cause of being stuck.
    pub possible_cause: PendingCause,
}

/// Possible reasons why a mutation is stuck in pending state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PendingCause {
    /// Network issues preventing sync.
    NetworkIssue,

    /// Unresolved conflict with another device.
    ConflictUnresolved,

    /// Target device is offline.
    DeviceOffline,

    /// Unknown reason.
    Unknown,
}

/// Report from pending mutation diagnostics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingDiagnosticReport {
    /// Total number of pending mutations found.
    pub total_pending: usize,

    /// Number of pending mutations that exceeded timeout threshold.
    pub timeout_count: usize,

    /// Details of timed-out pending items.
    pub timeout_items: Vec<PendingItem>,

    /// Recommendations for addressing stuck items.
    pub recommendations: Vec<String>,
}

impl PendingDiagnosticReport {
    /// Create an empty report.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            total_pending: 0,
            timeout_count: 0,
            timeout_items: Vec::new(),
            recommendations: Vec::new(),
        }
    }

    /// Check if there are any timeout issues.
    #[must_use]
    pub const fn has_issues(&self) -> bool {
        self.timeout_count > 0
    }
}

impl<'a> PendingDiagnostics<'a> {
    /// Create a diagnostics scanner rooted at the directory containing `state/`.
    #[must_use]
    pub const fn new(storage_root: &'a Path, config: &'a MaintenanceConfig) -> Self {
        Self {
            storage_root,
            config,
        }
    }

    /// Scan pending mutations and report items older than the configured timeout.
    ///
    /// # Errors
    ///
    /// Returns an error when the pending directory cannot be traversed.
    pub fn scan(&self) -> Result<PendingDiagnosticReport, Error> {
        let pending_dir = self.storage_root.join("state/pending");

        if !pending_dir.exists() {
            return Ok(PendingDiagnosticReport::empty());
        }

        let timeout_secs = u64::from(self.config.pending_timeout_days) * 86400;
        let cutoff_time = SystemTime::now()
            .checked_sub(Duration::from_secs(timeout_secs))
            .ok_or_else(|| Error::invariant("Invalid timeout days"))?;

        let mut total_count = 0;
        let mut timeout_items = Vec::new();

        // Scan pending directory recursively
        Self::scan_pending_dir(
            &pending_dir,
            cutoff_time,
            &mut total_count,
            &mut timeout_items,
        )?;

        let recommendations = self.generate_recommendations(&timeout_items);

        Ok(PendingDiagnosticReport {
            total_pending: total_count,
            timeout_count: timeout_items.len(),
            timeout_items,
            recommendations,
        })
    }

    /// Recursively scan pending directory.
    fn scan_pending_dir(
        dir: &Path,
        cutoff_time: SystemTime,
        total_count: &mut usize,
        timeout_items: &mut Vec<PendingItem>,
    ) -> Result<(), Error> {
        if !dir.is_dir() {
            return Ok(());
        }

        let entries = fs::read_dir(dir)
            .map_err(|e| Error::invariant(format!("Failed to read pending directory: {e}")))?;

        for entry in entries.flatten() {
            let path = entry.path();

            if path.is_dir() {
                // Recurse into subdirectory
                Self::scan_pending_dir(&path, cutoff_time, total_count, timeout_items)?;
            } else if path.is_file() && is_pending_file(&path) {
                *total_count += 1;

                // Check if pending item is old enough to flag
                if let Ok(metadata) = fs::metadata(&path) {
                    if let Ok(modified) = metadata.modified() {
                        if modified < cutoff_time {
                            let age_days = SystemTime::now()
                                .duration_since(modified)
                                .map_or(0, |d| d.as_secs() / 86400);

                            timeout_items.push(PendingItem {
                                id: Self::extract_id(&path),
                                age_days,
                                size_bytes: metadata.len(),
                                possible_cause: Self::diagnose_cause(&path),
                            });
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Extract ID from pending file path.
    fn extract_id(path: &Path) -> String {
        path.file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("unknown")
            .to_string()
    }

    /// Diagnose the likely cause of a pending mutation being stuck.
    const fn diagnose_cause(_path: &Path) -> PendingCause {
        // In a real implementation, this would analyze the pending mutation
        // content to determine the cause. For now, we return Unknown.
        PendingCause::Unknown
    }

    /// Generate recommendations based on timeout items.
    fn generate_recommendations(&self, items: &[PendingItem]) -> Vec<String> {
        let mut recs = Vec::new();

        if items.is_empty() {
            return recs;
        }

        recs.push(format!(
            "Found {} pending mutations older than {} days",
            items.len(),
            self.config.pending_timeout_days
        ));

        // Check for very old items
        let very_old = items.iter().filter(|i| i.age_days > 60).count();
        if very_old > 0 {
            recs.push(format!(
                "{very_old} pending items are older than 60 days - consider manual cleanup"
            ));
        }

        // Check for large number of stuck items
        if items.len() > 100 {
            recs.push(
                "Large number of stuck pending items detected - check network connectivity and sync status".to_string()
            );
        }

        // General recommendation
        recs.push(
            "Review pending mutations and ensure all devices are online and syncing".to_string(),
        );

        recs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_diagnostics_scans_empty_directory() {
        let temp_dir = std::env::temp_dir().join("echo-test-pending-empty");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let config = MaintenanceConfig::default();
        let diagnostics = PendingDiagnostics::new(&temp_dir, &config);
        let report = diagnostics.scan().unwrap();

        assert_eq!(report.total_pending, 0);
        assert_eq!(report.timeout_count, 0);
        assert!(!report.has_issues());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn pending_diagnostics_identifies_old_items() {
        let temp_dir = std::env::temp_dir().join("echo-test-pending-old");
        let _ = fs::remove_dir_all(&temp_dir);
        let pending_dir = temp_dir.join("state/pending");
        fs::create_dir_all(&pending_dir).unwrap();

        // Create pending items
        fs::write(pending_dir.join("old1.json"), r#"{"pending": true}"#).unwrap();
        fs::write(pending_dir.join("old2.json"), r#"{"pending": true}"#).unwrap();

        // Use very short timeout for testing
        let config = MaintenanceConfig {
            pending_timeout_days: 0,
            ..MaintenanceConfig::default()
        };

        let diagnostics = PendingDiagnostics::new(&temp_dir, &config);
        let report = diagnostics.scan().unwrap();

        assert_eq!(report.total_pending, 2);
        assert_eq!(report.timeout_count, 2);
        assert!(report.has_issues());
        assert!(!report.recommendations.is_empty());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn pending_diagnostics_respects_timeout() {
        let temp_dir = std::env::temp_dir().join("echo-test-pending-timeout");
        let _ = fs::remove_dir_all(&temp_dir);
        let pending_dir = temp_dir.join("state/pending");
        fs::create_dir_all(&pending_dir).unwrap();

        // Create recent pending items
        fs::write(pending_dir.join("recent.json"), r#"{"pending": true}"#).unwrap();

        // Use long timeout (100 days)
        let config = MaintenanceConfig {
            pending_timeout_days: 100,
            ..MaintenanceConfig::default()
        };

        let diagnostics = PendingDiagnostics::new(&temp_dir, &config);
        let report = diagnostics.scan().unwrap();

        assert_eq!(report.total_pending, 1);
        assert_eq!(report.timeout_count, 0); // Should not flag recent items
        assert!(!report.has_issues());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn pending_diagnostics_handles_nested_directories() {
        let temp_dir = std::env::temp_dir().join("echo-test-pending-nested");
        let _ = fs::remove_dir_all(&temp_dir);

        let dir1 = temp_dir.join("state/pending/ab");
        let dir2 = temp_dir.join("state/pending/cd");
        fs::create_dir_all(&dir1).unwrap();
        fs::create_dir_all(&dir2).unwrap();

        fs::write(dir1.join("item1.json"), r"{}").unwrap();
        fs::write(dir2.join("item2.json"), r"{}").unwrap();

        let config = MaintenanceConfig {
            pending_timeout_days: 0,
            ..MaintenanceConfig::default()
        };

        let diagnostics = PendingDiagnostics::new(&temp_dir, &config);
        let report = diagnostics.scan().unwrap();

        assert_eq!(report.total_pending, 2);
        assert_eq!(report.timeout_count, 2);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn pending_diagnostics_generates_recommendations() {
        let temp_dir = std::env::temp_dir().join("echo-test-pending-recs");
        let _ = fs::remove_dir_all(&temp_dir);
        let pending_dir = temp_dir.join("state/pending");
        fs::create_dir_all(&pending_dir).unwrap();

        // Create many pending items
        for i in 0..150 {
            fs::write(pending_dir.join(format!("item{i}.json")), r"{}").unwrap();
        }

        let config = MaintenanceConfig {
            pending_timeout_days: 0,
            ..MaintenanceConfig::default()
        };

        let diagnostics = PendingDiagnostics::new(&temp_dir, &config);
        let report = diagnostics.scan().unwrap();

        assert_eq!(report.timeout_count, 150);
        assert!(!report.recommendations.is_empty());

        // Should have recommendation about large number
        let has_large_number_rec = report
            .recommendations
            .iter()
            .any(|r| r.contains("Large number"));
        assert!(has_large_number_rec);

        let _ = fs::remove_dir_all(&temp_dir);
    }
}

// ============================================================================
// Pending Cleaner (Optional Auto-cleanup)
// ============================================================================

/// Check whether a path names a pending mutation file.
fn is_pending_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext == "json" || ext == "bin")
}

/// Plan for deleting expired pending mutation files.
#[derive(Debug)]
pub struct PendingCleanupPlan {
    /// Pending mutation files older than the configured retention window.
    pub to_delete: Vec<PathBuf>,

    /// Total size in bytes of the files selected for deletion.
    pub estimated_space_saved: u64,
}

impl PendingCleanupPlan {
    /// Create an empty cleanup plan.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            to_delete: Vec::new(),
            estimated_space_saved: 0,
        }
    }

    /// Check whether the plan contains any files to delete.
    #[must_use]
    pub const fn has_work(&self) -> bool {
        !self.to_delete.is_empty()
    }
}

/// Plans and executes deletion of expired pending mutation files.
pub struct PendingCleaner<'a> {
    /// Root directory of the library.
    storage_root: &'a Path,

    /// Maintenance configuration.
    config: &'a MaintenanceConfig,
}

impl<'a> PendingCleaner<'a> {
    /// Create a cleaner rooted at the directory containing `state/`.
    #[must_use]
    pub const fn new(storage_root: &'a Path, config: &'a MaintenanceConfig) -> Self {
        Self {
            storage_root,
            config,
        }
    }

    /// Generate a cleanup plan for pending mutations older than the configured threshold.
    ///
    /// Returns an empty plan when automatic pending cleanup is disabled.
    ///
    /// # Errors
    ///
    /// Returns an error when the pending directory cannot be traversed or file
    /// metadata cannot be read.
    pub fn plan_cleanup(&self) -> Result<PendingCleanupPlan, Error> {
        if !self.config.auto_cleanup_timeout_pending {
            return Ok(PendingCleanupPlan::empty());
        }

        let cutoff_time = SystemTime::now()
            .checked_sub(Duration::from_secs(
                u64::from(self.config.pending_auto_cleanup_days) * 86_400,
            ))
            .ok_or_else(|| Error::invariant("Invalid pending_auto_cleanup_days"))?;

        let pending_dir = self.storage_root.join("state/pending");
        if !pending_dir.exists() {
            return Ok(PendingCleanupPlan::empty());
        }

        let mut to_delete = Vec::new();
        let mut estimated_space_saved = 0u64;
        Self::collect_expired(
            &pending_dir,
            cutoff_time,
            &mut to_delete,
            &mut estimated_space_saved,
        )?;

        Ok(PendingCleanupPlan {
            to_delete,
            estimated_space_saved,
        })
    }

    /// Recursively collect expired pending mutation files without following symlinks.
    fn collect_expired(
        dir: &Path,
        cutoff_time: SystemTime,
        to_delete: &mut Vec<PathBuf>,
        total_size: &mut u64,
    ) -> Result<(), Error> {
        let entries =
            fs::read_dir(dir).map_err(|error| Error::io("read pending directory", error, dir))?;

        for entry in entries {
            let entry =
                entry.map_err(|error| Error::io("read pending directory entry", error, dir))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| Error::io("read pending entry type", error, &path))?;

            if file_type.is_dir() {
                Self::collect_expired(&path, cutoff_time, to_delete, total_size)?;
            } else if file_type.is_file() && is_pending_file(&path) {
                let metadata = entry
                    .metadata()
                    .map_err(|error| Error::io("read pending file metadata", error, &path))?;
                let modified = metadata
                    .modified()
                    .map_err(|error| Error::io("read pending file modified time", error, &path))?;
                if modified < cutoff_time {
                    *total_size = total_size.saturating_add(metadata.len());
                    to_delete.push(path);
                }
            }
        }
        Ok(())
    }

    /// Delete the files in `plan` and remove subdirectories that become empty.
    ///
    /// # Errors
    ///
    /// Returns an error only when the cleanup cannot run at all. Individual file
    /// deletion and directory cleanup failures are collected in the result.
    pub fn execute_cleanup(&self, plan: &PendingCleanupPlan) -> Result<CleanupResult, Error> {
        let mut deleted_count = 0;
        let mut deleted_size = 0u64;
        let mut errors = Vec::new();

        for path in &plan.to_delete {
            let size = fs::metadata(path).map_or(0, |metadata| metadata.len());
            match fs::remove_file(path) {
                Ok(()) => {
                    deleted_count += 1;
                    deleted_size = deleted_size.saturating_add(size);
                }
                Err(error) => {
                    errors.push(CleanupError {
                        item: path.to_string_lossy().to_string(),
                        error: format!("Failed to remove file: {error}"),
                    });
                }
            }
        }

        let pending_dir = self.storage_root.join("state/pending");
        if let Err(error) = Self::cleanup_empty_directories(&pending_dir) {
            errors.push(CleanupError {
                item: pending_dir.to_string_lossy().to_string(),
                error: format!("Failed to clean empty pending directories: {error}"),
            });
        }

        Ok(CleanupResult {
            operation: "pending_timeout_cleanup".to_string(),
            deleted_count,
            space_saved: deleted_size,
            errors,
        })
    }

    /// Recursively remove empty subdirectories under `dir`.
    fn cleanup_empty_directories(dir: &Path) -> Result<(), Error> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(Error::io("read pending directory", error, dir)),
        };

        for entry in entries {
            let entry =
                entry.map_err(|error| Error::io("read pending directory entry", error, dir))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| Error::io("read pending entry type", error, &path))?;
            if !file_type.is_dir() {
                continue;
            }
            Self::cleanup_empty_directories(&path)?;
            match fs::remove_dir(&path) {
                Ok(()) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::DirectoryNotEmpty | ErrorKind::NotFound
                    ) => {}
                Err(error) => {
                    return Err(Error::io("remove empty pending directory", error, &path));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod cleaner_tests {
    use super::*;

    fn temp_root(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "echo-test-pending-{label}-{}",
            uuid::Uuid::new_v4()
        ))
    }

    fn set_age_days(path: &Path, days: u64) {
        let timestamp = SystemTime::now()
            .checked_sub(Duration::from_secs(days * 86_400))
            .unwrap()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap();
        let file_time = filetime::FileTime::from_unix_time(timestamp.as_secs().cast_signed(), 0);
        filetime::set_file_mtime(path, file_time).unwrap();
    }

    fn write_pending(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn enabled_config(days: u32) -> MaintenanceConfig {
        MaintenanceConfig {
            auto_cleanup_timeout_pending: true,
            pending_auto_cleanup_days: days,
            ..MaintenanceConfig::default()
        }
    }

    #[test]
    fn pending_cleaner_new_preserves_root_and_config() {
        let root = temp_root("cleaner-new");
        let config = enabled_config(60);
        let cleaner = PendingCleaner::new(&root, &config);

        assert_eq!(cleaner.storage_root, root.as_path());
        assert_eq!(cleaner.config, &config);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_cleaner_returns_empty_plan_when_disabled() {
        let root = temp_root("cleaner-disabled");
        let pending = root.join("state/pending/old.json");
        write_pending(&pending, "{}");
        set_age_days(&pending, 120);

        let config = MaintenanceConfig::default();
        let cleaner = PendingCleaner::new(&root, &config);
        let plan = cleaner.plan_cleanup().unwrap();

        assert!(!plan.has_work());
        assert!(plan.to_delete.is_empty());
        assert_eq!(plan.estimated_space_saved, 0);
        assert!(pending.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_cleaner_plans_only_expired_pending_files() {
        let root = temp_root("cleaner-plan");
        let old_json = root.join("state/pending/old.json");
        let old_bin = root.join("state/pending/old.bin");
        let nested_old = root.join("state/pending/ab/deep/old.json");
        let recent = root.join("state/pending/recent.json");
        let unrelated = root.join("state/pending/old.txt");
        write_pending(&old_json, "0123456789");
        write_pending(&old_bin, "12345");
        write_pending(&nested_old, "1234567");
        write_pending(&recent, "recent");
        write_pending(&unrelated, "keep");

        for path in [&old_json, &old_bin, &nested_old, &unrelated] {
            set_age_days(path, 61);
        }
        set_age_days(&recent, 1);

        let config = enabled_config(60);
        let cleaner = PendingCleaner::new(&root, &config);
        let plan = cleaner.plan_cleanup().unwrap();

        assert!(plan.has_work());
        assert_eq!(plan.to_delete.len(), 3);
        assert_eq!(plan.estimated_space_saved, 22);
        assert!(plan.to_delete.contains(&old_json));
        assert!(plan.to_delete.contains(&old_bin));
        assert!(plan.to_delete.contains(&nested_old));
        assert!(!plan.to_delete.contains(&recent));
        assert!(!plan.to_delete.contains(&unrelated));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_cleaner_execute_deletes_files_and_empty_directories() {
        let root = temp_root("cleaner-execute");
        let nested_old = root.join("state/pending/ab/old.json");
        let root_old = root.join("state/pending/root-old.bin");
        let kept = root.join("state/pending/keep/recent.json");
        write_pending(&nested_old, "old-nested");
        write_pending(&root_old, "old-root");
        write_pending(&kept, "recent");
        set_age_days(&nested_old, 61);
        set_age_days(&root_old, 61);
        set_age_days(&kept, 1);

        let config = enabled_config(60);
        let cleaner = PendingCleaner::new(&root, &config);
        let plan = cleaner.plan_cleanup().unwrap();
        let result = cleaner.execute_cleanup(&plan).unwrap();

        assert_eq!(result.operation, "pending_timeout_cleanup");
        assert_eq!(result.deleted_count, 2);
        assert_eq!(result.space_saved, plan.estimated_space_saved);
        assert!(result.errors.is_empty());
        assert!(!nested_old.exists());
        assert!(!root_old.exists());
        assert!(!root.join("state/pending/ab").exists());
        assert!(kept.exists());
        assert!(root.join("state/pending/keep").exists());
        assert!(root.join("state/pending").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_cleaner_reports_deletion_errors() {
        let root = temp_root("cleaner-errors");
        let missing = root.join("state/pending/old1.json");
        let present = root.join("state/pending/old2.json");
        write_pending(&missing, "old1");
        write_pending(&present, "old2");
        set_age_days(&missing, 61);
        set_age_days(&present, 61);

        let config = enabled_config(60);
        let cleaner = PendingCleaner::new(&root, &config);
        let plan = cleaner.plan_cleanup().unwrap();
        assert_eq!(plan.to_delete.len(), 2);

        fs::remove_file(&missing).unwrap();
        let result = cleaner.execute_cleanup(&plan).unwrap();

        assert_eq!(result.deleted_count, 1);
        assert_eq!(result.space_saved, 4);
        assert_eq!(result.errors.len(), 1);
        assert!(result.errors[0].item.ends_with("old1.json"));
        assert!(!present.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_cleaner_handles_missing_directory() {
        let root = temp_root("cleaner-missing");
        let config = enabled_config(60);
        let cleaner = PendingCleaner::new(&root, &config);

        let plan = cleaner.plan_cleanup().unwrap();
        assert!(!plan.has_work());
        let result = cleaner.execute_cleanup(&plan).unwrap();
        assert_eq!(result.deleted_count, 0);
        assert_eq!(result.space_saved, 0);
        assert!(result.errors.is_empty());

        let _ = fs::remove_dir_all(&root);
    }
}
