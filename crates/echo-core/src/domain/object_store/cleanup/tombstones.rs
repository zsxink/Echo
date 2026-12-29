//! Tombstone cleanup for automatic maintenance.
//!
//! Provides tools for cleaning up old tombstones that have been synced
//! across all devices.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::domain::library::maintenance_config::MaintenanceConfig;
use crate::domain::library::{CleanupError, CleanupResult};
use crate::domain::library::{PortableRecord, PortableRecordDocument};
use crate::domain::sync::{DeviceSyncProgress, SyncBinding};
use crate::error::Error;

/// Device-confirmation evidence used to decide whether a tombstone is reclaimable.
#[derive(Debug, Clone, Default)]
pub struct SyncStateVerifier {
    mode: VerificationMode,
}

#[derive(Debug, Clone, Default)]
enum VerificationMode {
    #[default]
    Unknown,
    Standalone,
    Synchronized {
        binding: SyncBinding,
        devices: Vec<DeviceSyncProgress>,
    },
}

impl SyncStateVerifier {
    /// No sync target is configured for this library.
    #[must_use]
    pub const fn standalone() -> Self {
        Self {
            mode: VerificationMode::Standalone,
        }
    }

    /// Evidence is unavailable, so every synchronized tombstone is retained.
    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            mode: VerificationMode::Unknown,
        }
    }

    /// Use the active binding and every known device's durable applied cursor.
    #[must_use]
    pub const fn synchronized(binding: SyncBinding, devices: Vec<DeviceSyncProgress>) -> Self {
        Self {
            mode: VerificationMode::Synchronized { binding, devices },
        }
    }

    /// Whether the document is proven applied by every relevant device.
    #[must_use]
    pub fn is_synced(&self, document: &PortableRecordDocument) -> bool {
        match &self.mode {
            VerificationMode::Unknown => false,
            VerificationMode::Standalone => true,
            VerificationMode::Synchronized { binding, devices } => {
                let Some(metadata) = document.sync_metadata() else {
                    return false;
                };
                if metadata.binding != *binding {
                    return false;
                }
                let required = metadata.object_version.commit_seq();
                if required.as_u64() == 0 {
                    return false;
                }
                devices.iter().all(|device| {
                    device.checkpoint.binding == *binding && device.checkpoint.sequence >= required
                })
            }
        }
    }
}

/// Plans and executes deletion of old tombstones using explicit device-confirmation evidence.
pub struct TombstoneCleaner<'a> {
    /// Root directory of the library.
    storage_root: &'a Path,

    /// Maintenance configuration.
    config: &'a MaintenanceConfig,

    sync_state: SyncStateVerifier,
}

impl<'a> TombstoneCleaner<'a> {
    /// Create a cleaner that retains synchronized tombstones unless evidence is supplied.
    #[must_use]
    pub const fn new(storage_root: &'a Path, config: &'a MaintenanceConfig) -> Self {
        Self::with_sync_state(storage_root, config, SyncStateVerifier::unknown())
    }

    /// Create a cleaner with explicit standalone or device-confirmation evidence.
    #[must_use]
    pub const fn with_sync_state(
        storage_root: &'a Path,
        config: &'a MaintenanceConfig,
        sync_state: SyncStateVerifier,
    ) -> Self {
        Self {
            storage_root,
            config,
            sync_state,
        }
    }

    /// Scan old tombstones and retain every record not proven applied by every relevant device.
    ///
    /// # Errors
    ///
    /// Returns an error when tombstone metadata or records cannot be inspected.
    pub fn plan_cleanup(&self) -> Result<TombstoneCleanupPlan, Error> {
        let tombstones_dir = self.storage_root.join("records/tombstones");

        if !tombstones_dir.exists() {
            return Ok(TombstoneCleanupPlan::empty());
        }

        let cutoff_time = SystemTime::now()
            .checked_sub(Duration::from_secs(
                u64::from(self.config.tombstone_retention_days) * 86400,
            ))
            .ok_or_else(|| Error::invariant("Invalid retention days"))?;

        let mut total_count = 0;
        let mut to_delete = Vec::new();
        let mut total_size = 0u64;

        // Scan tombstones directory recursively
        self.scan_tombstones(
            &tombstones_dir,
            cutoff_time,
            &mut total_count,
            &mut to_delete,
            &mut total_size,
        )?;

        Ok(TombstoneCleanupPlan {
            total_count,
            delete_count: to_delete.len(),
            to_delete,
            estimated_space_saved: total_size,
        })
    }

    /// Recursively scan tombstones directory.
    fn scan_tombstones(
        &self,
        dir: &Path,
        cutoff_time: SystemTime,
        total_count: &mut usize,
        to_delete: &mut Vec<PathBuf>,
        total_size: &mut u64,
    ) -> Result<(), Error> {
        if !dir.is_dir() {
            return Ok(());
        }

        let entries = fs::read_dir(dir)
            .map_err(|e| Error::invariant(format!("Failed to read tombstones directory: {e}")))?;

        for entry in entries.flatten() {
            let path = entry.path();

            if path.is_dir() {
                // Recurse into subdirectory
                self.scan_tombstones(&path, cutoff_time, total_count, to_delete, total_size)?;
            } else if path.is_file() && Self::is_tombstone_file(&path) {
                *total_count += 1;

                // Check if tombstone is old enough to delete
                let metadata = fs::metadata(&path)
                    .map_err(|error| Error::io("read tombstone metadata", error, &path))?;
                let modified = metadata
                    .modified()
                    .map_err(|error| Error::io("read tombstone modification time", error, &path))?;
                if modified < cutoff_time {
                    let document = Self::read_tombstone(&path)?;
                    if self.sync_state.is_synced(&document) {
                        to_delete.push(path);
                        *total_size += metadata.len();
                    }
                }
            }
        }

        Ok(())
    }

    fn read_tombstone(path: &Path) -> Result<PortableRecordDocument, Error> {
        let content = fs::read_to_string(path)
            .map_err(|error| Error::io("read tombstone record", error, path))?;
        let document: PortableRecordDocument =
            serde_json::from_str(&content).map_err(|source| Error::Storage {
                what: "tombstone record parse".to_owned(),
                source: Box::new(source),
            })?;
        if !matches!(document.record(), PortableRecord::Tombstone(_)) {
            return Err(Error::invariant(
                "tombstones directory contains another record kind",
            ));
        }
        Ok(document)
    }

    /// Check if a file is a tombstone (JSON file in tombstones directory).
    fn is_tombstone_file(path: &Path) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext == "json")
    }

    /// Execute a tombstone cleanup plan.
    ///
    /// Individual deletion errors are collected without preventing other planned deletions.
    ///
    /// # Errors
    ///
    /// Returns an error only when the result itself cannot be constructed.
    pub fn execute_cleanup(&self, plan: &TombstoneCleanupPlan) -> Result<CleanupResult, Error> {
        let mut deleted_count = 0;
        let mut deleted_size = 0u64;
        let mut errors = Vec::new();

        for path in &plan.to_delete {
            match Self::delete_tombstone(path) {
                Ok(size) => {
                    deleted_count += 1;
                    deleted_size += size;
                }
                Err(e) => {
                    errors.push(CleanupError {
                        item: path.to_string_lossy().to_string(),
                        error: e.to_string(),
                    });
                }
            }
        }

        Ok(CleanupResult {
            operation: "tombstone_cleanup".to_string(),
            deleted_count,
            space_saved: deleted_size,
            errors,
        })
    }

    /// Delete a single tombstone file.
    fn delete_tombstone(path: &Path) -> Result<u64, Error> {
        let size = fs::metadata(path)
            .map_err(|e| Error::invariant(format!("Failed to read tombstone metadata: {e}")))?
            .len();

        fs::remove_file(path)
            .map_err(|e| Error::invariant(format!("Failed to delete tombstone: {e}")))?;

        Ok(size)
    }
}

/// A plan for cleaning up old tombstones.
#[derive(Debug, Clone)]
pub struct TombstoneCleanupPlan {
    /// Total number of tombstones found.
    pub total_count: usize,

    /// Number of tombstones to delete.
    pub delete_count: usize,

    /// Tombstones to delete.
    pub to_delete: Vec<PathBuf>,

    /// Estimated space that will be saved (bytes).
    pub estimated_space_saved: u64,
}

impl TombstoneCleanupPlan {
    /// Create an empty cleanup plan.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            total_count: 0,
            delete_count: 0,
            to_delete: Vec::new(),
            estimated_space_saved: 0,
        }
    }

    /// Check if there are any tombstones to delete.
    #[must_use]
    pub const fn has_work(&self) -> bool {
        !self.to_delete.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::Revision;
    use crate::domain::library::{
        DeviceId, HybridLogicalClock, PortableRecordEnvelope, PortableSyncMetadata, RecordKind,
        TombstoneRecord,
    };
    use crate::domain::sync::{
        AuthorityId, CommitCheckpoint, CommitSeq, DeviceId as SyncDeviceId, DeviceSyncProgress,
        Epoch, LibraryId as SyncLibraryId, ObjectVersion,
    };
    use std::thread;
    use uuid::Uuid;

    fn tombstone_record() -> TombstoneRecord {
        TombstoneRecord {
            object_uuid: Uuid::from_u128(1),
            deleted_kind: RecordKind::Song,
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::from_uuid(Uuid::from_u128(100)),
            hlc: HybridLogicalClock::default(),
        }
    }

    fn write_tombstone(path: &Path) {
        fs::write(
            path,
            serde_json::to_vec(&PortableRecord::Tombstone(tombstone_record())).unwrap(),
        )
        .unwrap();
    }

    fn binding() -> SyncBinding {
        SyncBinding {
            library_id: SyncLibraryId::from_uuid(Uuid::from_u128(10)),
            authority_id: AuthorityId::from_uuid(Uuid::from_u128(11)),
            epoch: Epoch::INITIAL,
        }
    }

    fn confirmed_tombstone(sequence: u64, binding: SyncBinding) -> PortableRecordDocument {
        let metadata = PortableSyncMetadata {
            binding,
            object_version: ObjectVersion::from_commit_seq(CommitSeq::from_u64(sequence)),
            aliases: Vec::new(),
        };
        PortableRecordDocument::V2(
            PortableRecordEnvelope::new(
                PortableRecord::Tombstone(tombstone_record()),
                Some(metadata),
            )
            .unwrap(),
        )
    }

    fn progress(device: u128, sequence: u64, binding: SyncBinding) -> DeviceSyncProgress {
        DeviceSyncProgress {
            device: SyncDeviceId::from_uuid(Uuid::from_u128(device)),
            checkpoint: CommitCheckpoint {
                binding,
                sequence: CommitSeq::from_u64(sequence),
                digest: [0; 32],
            },
        }
    }

    #[test]
    fn verifier_requires_confirmation_from_every_device() {
        let binding = binding();
        let document = confirmed_tombstone(5, binding);
        let verifier = SyncStateVerifier::synchronized(
            binding,
            vec![progress(1, 5, binding), progress(2, 4, binding)],
        );
        assert!(!verifier.is_synced(&document));

        let verifier = SyncStateVerifier::synchronized(
            binding,
            vec![progress(1, 5, binding), progress(2, 5, binding)],
        );
        assert!(verifier.is_synced(&document));
        let legacy: PortableRecordDocument = serde_json::from_str(
            &serde_json::to_string(&PortableRecord::Tombstone(tombstone_record())).unwrap(),
        )
        .unwrap();
        assert!(!verifier.is_synced(&legacy));
        assert!(SyncStateVerifier::standalone().is_synced(&legacy));
        assert!(!SyncStateVerifier::unknown().is_synced(&document));
    }

    #[test]
    fn tombstone_cleaner_scans_empty_directory() {
        let temp_dir = std::env::temp_dir().join("echo-test-tombstone-empty");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let config = MaintenanceConfig::default();
        let cleaner =
            TombstoneCleaner::with_sync_state(&temp_dir, &config, SyncStateVerifier::standalone());
        let plan = cleaner.plan_cleanup().unwrap();

        assert_eq!(plan.total_count, 0);
        assert!(!plan.has_work());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn tombstone_cleaner_identifies_old_tombstones() {
        let temp_dir = std::env::temp_dir().join("echo-test-tombstone-old");
        let _ = fs::remove_dir_all(&temp_dir);
        let tombstones_dir = temp_dir.join("records/tombstones/ab");
        fs::create_dir_all(&tombstones_dir).unwrap();

        // Create tombstones
        write_tombstone(&tombstones_dir.join("old1.json"));
        thread::sleep(std::time::Duration::from_millis(50));
        write_tombstone(&tombstones_dir.join("old2.json"));

        // Wait a bit and change modified time to make them "old"
        // In real scenario, we'd use a very short retention for testing
        let config = MaintenanceConfig {
            tombstone_retention_days: 0,
            ..MaintenanceConfig::default()
        };

        let cleaner =
            TombstoneCleaner::with_sync_state(&temp_dir, &config, SyncStateVerifier::standalone());
        let plan = cleaner.plan_cleanup().unwrap();

        assert_eq!(plan.total_count, 2);
        assert_eq!(plan.delete_count, 2);
        assert!(plan.has_work());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn tombstone_cleaner_respects_retention_period() {
        let temp_dir = std::env::temp_dir().join("echo-test-tombstone-retention");
        let _ = fs::remove_dir_all(&temp_dir);
        let tombstones_dir = temp_dir.join("records/tombstones/cd");
        fs::create_dir_all(&tombstones_dir).unwrap();

        // Create recent tombstones
        write_tombstone(&tombstones_dir.join("recent.json"));

        // Use very long retention (100 days)
        let config = MaintenanceConfig {
            tombstone_retention_days: 100,
            ..MaintenanceConfig::default()
        };

        let cleaner =
            TombstoneCleaner::with_sync_state(&temp_dir, &config, SyncStateVerifier::standalone());
        let plan = cleaner.plan_cleanup().unwrap();

        assert_eq!(plan.total_count, 1);
        assert_eq!(plan.delete_count, 0); // Should not delete recent tombstones
        assert!(!plan.has_work());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn tombstone_cleaner_executes_cleanup() {
        let temp_dir = std::env::temp_dir().join("echo-test-tombstone-execute");
        let _ = fs::remove_dir_all(&temp_dir);
        let tombstones_dir = temp_dir.join("records/tombstones/ef");
        fs::create_dir_all(&tombstones_dir).unwrap();

        // Create tombstones
        let path1 = tombstones_dir.join("delete1.json");
        let path2 = tombstones_dir.join("delete2.json");
        write_tombstone(&path1);
        write_tombstone(&path2);

        let config = MaintenanceConfig {
            tombstone_retention_days: 0,
            ..MaintenanceConfig::default()
        };

        let cleaner =
            TombstoneCleaner::with_sync_state(&temp_dir, &config, SyncStateVerifier::standalone());
        let plan = cleaner.plan_cleanup().unwrap();
        let result = cleaner.execute_cleanup(&plan).unwrap();

        assert_eq!(result.deleted_count, 2);
        assert!(result.space_saved > 0);
        assert!(result.errors.is_empty());

        // Verify files were deleted
        assert!(!path1.exists());
        assert!(!path2.exists());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn tombstone_cleaner_handles_nested_directories() {
        let temp_dir = std::env::temp_dir().join("echo-test-tombstone-nested");
        let _ = fs::remove_dir_all(&temp_dir);

        // Create nested structure
        let dir1 = temp_dir.join("records/tombstones/ab");
        let dir2 = temp_dir.join("records/tombstones/cd");
        fs::create_dir_all(&dir1).unwrap();
        fs::create_dir_all(&dir2).unwrap();

        write_tombstone(&dir1.join("tomb1.json"));
        write_tombstone(&dir2.join("tomb2.json"));

        let config = MaintenanceConfig {
            tombstone_retention_days: 0,
            ..MaintenanceConfig::default()
        };

        let cleaner =
            TombstoneCleaner::with_sync_state(&temp_dir, &config, SyncStateVerifier::standalone());
        let plan = cleaner.plan_cleanup().unwrap();

        assert_eq!(plan.total_count, 2);
        assert_eq!(plan.delete_count, 2);

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
