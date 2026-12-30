//! Maintenance operation logging and reporting.
//!
//! Provides structured logging for automatic maintenance operations including
//! checkpoint cleanup, tombstone removal, and pending mutation diagnostics.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::SystemTime;

use crate::domain::library::MaintenanceReport;
use crate::error::Error;

static REPORT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Writes structured JSON maintenance reports with serialized file creation.
#[derive(Debug)]
pub struct MaintenanceLogger {
    /// Directory where maintenance logs are stored.
    log_dir: PathBuf,

    /// Mutex to ensure thread-safe file writes.
    write_lock: Mutex<()>,
}

impl MaintenanceLogger {
    /// Create a logger and its report directory.
    ///
    /// # Errors
    ///
    /// Returns an error when the report directory cannot be created.
    pub fn new(log_dir: impl AsRef<Path>) -> Result<Self, Error> {
        let log_dir = log_dir.as_ref().to_path_buf();

        if !log_dir.exists() {
            fs::create_dir_all(&log_dir).map_err(|e| {
                Error::invariant(format!("Failed to create maintenance log directory: {e}"))
            })?;
        }

        Ok(Self {
            log_dir,
            write_lock: Mutex::new(()),
        })
    }

    /// Serialize one report into the logger directory.
    ///
    /// # Errors
    ///
    /// Returns an error when the report cannot be serialized or written.
    pub fn log_report(&self, report: &MaintenanceReport) -> Result<PathBuf, Error> {
        // Generate filename based on timestamp (use nanos for uniqueness)
        let duration = report
            .timestamp
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|e| Error::invariant(format!("Invalid timestamp: {e}")))?;

        // Acquire write lock before assigning a sequence so report order matches write order.
        let _guard = self
            .write_lock
            .lock()
            .map_err(|e| Error::invariant(format!("Lock poisoned: {e}")))?;
        let sequence = REPORT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let filename = format!(
            "maintenance-{}-{}-{sequence:020}.json",
            duration.as_secs(),
            duration.subsec_nanos()
        );
        let filepath = self.log_dir.join(filename);

        // Write report as pretty-printed JSON without ever replacing an older report.
        let file = File::create_new(&filepath)
            .map_err(|e| Error::invariant(format!("Failed to create log file: {e}")))?;

        let mut writer = BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, report)
            .map_err(|e| Error::invariant(format!("Failed to serialize report: {e}")))?;

        writer
            .flush()
            .map_err(|e| Error::invariant(format!("Failed to flush log file: {e}")))?;

        Ok(filepath)
    }

    /// Read the most recently written report.
    ///
    /// # Errors
    ///
    /// Returns an error when the report directory cannot be read or the newest
    /// report cannot be parsed.
    pub fn latest_report(&self) -> Result<Option<MaintenanceReport>, Error> {
        let entries = fs::read_dir(&self.log_dir)
            .map_err(|e| Error::invariant(format!("Failed to read log directory: {e}")))?;

        let mut log_files: Vec<PathBuf> = entries
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext == "json")
            })
            .collect();

        // Sort by filename (which includes timestamp) to get most recent
        log_files.sort();
        let Some(latest) = log_files.last() else {
            return Ok(None);
        };

        let content = fs::read_to_string(latest)
            .map_err(|e| Error::invariant(format!("Failed to read log file: {e}")))?;

        let report: MaintenanceReport = serde_json::from_str(&content)
            .map_err(|e| Error::invariant(format!("Failed to parse log file: {e}")))?;

        Ok(Some(report))
    }

    /// Delete the oldest reports until only `keep_count` remain.
    ///
    /// # Errors
    ///
    /// Returns an error when the report directory or a log file cannot be removed.
    pub fn cleanup_old_logs(&self, keep_count: usize) -> Result<usize, Error> {
        let entries = fs::read_dir(&self.log_dir)
            .map_err(|e| Error::invariant(format!("Failed to read log directory: {e}")))?;

        let mut log_files: Vec<PathBuf> = entries
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext == "json")
            })
            .collect();

        if log_files.len() <= keep_count {
            return Ok(0);
        }

        // Sort by filename (timestamp) and delete oldest
        log_files.sort();
        let to_delete = log_files.len() - keep_count;
        let mut deleted = 0;

        for path in log_files.iter().take(to_delete) {
            if fs::remove_file(path).is_ok() {
                deleted += 1;
            }
        }

        Ok(deleted)
    }
}

impl crate::application::ports::MaintenanceReportSink for MaintenanceLogger {
    fn save_report(&self, report: &MaintenanceReport) -> Result<(), Error> {
        self.log_report(report).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::library::CleanupResult;
    use std::thread;

    #[test]
    fn maintenance_report_calculates_total_space_saved() {
        let report = MaintenanceReport::new()
            .with_checkpoint_cleanup(CleanupResult {
                operation: "checkpoint".into(),
                deleted_count: 5,
                space_saved: 1000,
                errors: vec![],
            })
            .with_tombstone_cleanup(CleanupResult {
                operation: "tombstone".into(),
                deleted_count: 10,
                space_saved: 500,
                errors: vec![],
            });

        assert_eq!(report.total_space_saved, 1500);
    }

    #[test]
    fn cleanup_result_empty_has_no_errors() {
        let result = CleanupResult::empty("test");
        assert!(!result.has_errors());
        assert_eq!(result.deleted_count, 0);
        assert_eq!(result.space_saved, 0);
    }

    #[test]
    fn maintenance_logger_creates_directory() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-logs");
        let _ = fs::remove_dir_all(&temp_dir); // Clean up if exists

        let _logger = MaintenanceLogger::new(&temp_dir).unwrap();
        assert!(temp_dir.exists());

        // Cleanup
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_logger_writes_and_reads_report() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-logs-rw");
        let _ = fs::remove_dir_all(&temp_dir);

        let logger = MaintenanceLogger::new(&temp_dir).unwrap();

        let report = MaintenanceReport::new()
            .with_checkpoint_cleanup(CleanupResult {
                operation: "checkpoint".into(),
                deleted_count: 5,
                space_saved: 1000,
                errors: vec![],
            })
            .with_duration(123);

        let path = logger.log_report(&report).unwrap();
        assert!(path.exists());

        let latest = logger.latest_report().unwrap();
        assert!(latest.is_some());
        let latest = latest.unwrap();
        assert_eq!(latest.total_space_saved, 1000);
        assert_eq!(latest.duration_ms, 123);

        // Cleanup
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_logger_cleans_old_logs() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-logs-cleanup");
        let _ = fs::remove_dir_all(&temp_dir);

        let logger = MaintenanceLogger::new(&temp_dir).unwrap();

        // Write 5 reports
        for _ in 0..5 {
            let report = MaintenanceReport::new();
            logger.log_report(&report).unwrap();
            thread::sleep(std::time::Duration::from_millis(100)); // Ensure different timestamps
        }

        // Keep only 2 most recent
        let deleted = logger.cleanup_old_logs(2).unwrap();
        assert_eq!(deleted, 3);

        // Verify only 2 remain
        let entries: Vec<_> = fs::read_dir(&temp_dir)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .collect();
        assert_eq!(entries.len(), 2);

        // Cleanup
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn maintenance_logger_is_thread_safe() {
        let temp_dir = std::env::temp_dir().join("echo-test-maintenance-logs-concurrent");
        let _ = fs::remove_dir_all(&temp_dir);

        let logger = std::sync::Arc::new(MaintenanceLogger::new(&temp_dir).unwrap());

        let mut handles = vec![];

        // Spawn multiple threads writing reports concurrently
        for i in 0..5 {
            let logger_clone = std::sync::Arc::clone(&logger);
            let handle = thread::spawn(move || {
                let report = MaintenanceReport::new().with_duration(i);
                logger_clone.log_report(&report).unwrap();
            });
            handles.push(handle);
        }

        // Wait for all threads
        for handle in handles {
            handle.join().unwrap();
        }

        // Verify all reports were written
        let entries: Vec<_> = fs::read_dir(&temp_dir)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .collect();
        assert_eq!(entries.len(), 5);

        // Cleanup
        let _ = fs::remove_dir_all(&temp_dir);
    }
}
