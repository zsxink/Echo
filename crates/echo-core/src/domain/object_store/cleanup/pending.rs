//! Pending mutation diagnostics for automatic maintenance.
//!
//! Provides tools for detecting and diagnosing stuck pending mutations.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::domain::library::maintenance_config::MaintenanceConfig;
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
            } else if path.is_file() && Self::is_pending_file(&path) {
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

    /// Check if a file is a pending mutation file.
    fn is_pending_file(path: &Path) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext == "json" || ext == "bin")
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

use crate::domain::library::CleanupResult;
use walkdir::WalkDir;

/// Plan for cleaning up timeout pending mutations
#[derive(Debug)]
pub struct PendingCleanupPlan {
    pub to_delete: Vec<std::path::PathBuf>,
    pub estimated_space_saved: u64,
}

impl PendingCleanupPlan {
    pub const fn empty() -> Self {
        Self {
            to_delete: Vec::new(),
            estimated_space_saved: 0,
        }
    }
    
    pub const fn has_work(&self) -> bool {
        !self.to_delete.is_empty()
    }
}

/// Manages cleanup of timeout pending mutations
pub struct PendingCleaner {
    storage_root: std::path::PathBuf,
    config: MaintenanceConfig,
}

impl PendingCleaner {
    #[must_use]
    pub fn new(storage_root: &Path, config: &MaintenanceConfig) -> Self {
        Self {
            storage_root: storage_root.to_path_buf(),
            config: config.clone(),
        }
    }
    
    /// Generate cleanup plan for timeout pending mutations
    pub fn plan_cleanup(&self) -> Result<PendingCleanupPlan, Error> {
        if !self.config.auto_cleanup_timeout_pending {
            return Ok(PendingCleanupPlan::empty());
        }
        
        let cutoff_time = SystemTime::now()
            .checked_sub(Duration::from_secs(
                u64::from(self.config.pending_auto_cleanup_days) * 86400
            ))
            .ok_or_else(|| Error::invariant("Invalid pending_auto_cleanup_days"))?;
        
        let pending_dir = self.storage_root.join("state/pending");
        if !pending_dir.exists() {
            return Ok(PendingCleanupPlan::empty());
        }
        
        let mut to_delete = Vec::new();
        let mut total_size = 0u64;
        
        for entry in WalkDir::new(&pending_dir).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            
            let path = entry.path();
            if let Ok(metadata) = entry.metadata() {
                if let Ok(modified_time) = metadata.modified() {
                    if modified_time < cutoff_time {
                        to_delete.push(path.to_path_buf());
                        total_size += metadata.len();
                    }
                }
            }
        }
        
        Ok(PendingCleanupPlan {
            to_delete,
            estimated_space_saved: total_size,
        })
    }
    
    /// Execute cleanup plan
    pub fn execute_cleanup(&self, plan: &PendingCleanupPlan) -> Result<CleanupResult, Error> {
        let mut deleted_count = 0;
        let mut deleted_size = 0u64;
        let mut errors = Vec::new();
        
        for path in &plan.to_delete {
            match fs::remove_file(path) {
                Ok(()) => {
                    deleted_count += 1;
                    if let Ok(metadata) = fs::metadata(path) {
                        deleted_size += metadata.len();
                    }
                }
                Err(e) => {
                    errors.push(crate::domain::library::CleanupError {
                        item: path.to_string_lossy().to_string(),
                        error: format!("Failed to remove file: {}", e),
                    });
                }
            }
        }
        
        // Clean up empty directories
        let _ = self.cleanup_empty_directories(&self.storage_root.join("state/pending"));
        
        Ok(CleanupResult {
            operation: "pending_timeout_cleanup".to_string(),
            deleted_count,
            space_saved: deleted_size,
            errors,
        })
    }
    
    fn cleanup_empty_directories(&self, dir: &Path) -> Result<(), Error> {
        if !dir.exists() {
            return Ok(());
        }
        
        for entry in fs::read_dir(dir)
            .map_err(|e| Error::io("read_pending_dir", e, dir))? {
            let entry = entry
                .map_err(|e| Error::io("read_dir_entry", e, dir))?;
            let path = entry.path();
            if path.is_dir() {
                self.cleanup_empty_directories(&path)?;
                let _ = fs::remove_dir(&path);
            }
        }
        Ok(())
    }
}
