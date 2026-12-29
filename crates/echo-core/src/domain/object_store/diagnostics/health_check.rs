//! Format and referential-integrity checks for portable library records.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::orphan_detector::{OrphanDetectionReport, OrphanDetector};
use crate::domain::library::{PortableRecordDocument, RecordKind};
use crate::error::Error;

/// A structural problem found in one portable record.
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FormatIssue {
    /// JSON could not be decoded as a supported v1 or v2 record.
    MalformedRecord {
        /// Record kind implied by the directory.
        expected: RecordKind,
        /// Record path relative to the storage root.
        record_path: PathBuf,
        /// Decoder error without the original record payload.
        error: String,
    },
    /// A record was stored under another kind's directory.
    RecordKindMismatch {
        /// Record kind implied by the directory.
        expected: RecordKind,
        /// Actual decoded record kind.
        actual: RecordKind,
        /// Record path relative to the storage root.
        record_path: PathBuf,
    },
    /// The file name does not match the UUID carried by the record.
    RecordIdentityMismatch {
        /// Record kind implied by the directory.
        record_kind: RecordKind,
        /// UUID carried by the record.
        record_id: Uuid,
        /// Record path relative to the storage root.
        record_path: PathBuf,
    },
}

/// Result of one complete health-check attempt.
#[derive(Debug, Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct HealthReport {
    /// Number of JSON record files inspected.
    pub checked_records: usize,
    /// Structural problems found during the format pass.
    pub format_issues: Vec<FormatIssue>,
    /// Reference results, present only when every record passed format checks.
    pub orphan_diagnostics: Option<OrphanDetectionReport>,
}

impl HealthReport {
    /// Whether both format and reference checks completed without findings.
    #[must_use]
    pub fn is_healthy(&self) -> bool {
        self.format_issues.is_empty()
            && self
                .orphan_diagnostics
                .as_ref()
                .is_some_and(|report| !report.has_orphans())
    }
}

/// Performs read-only health checks on a local record tree.
pub struct HealthChecker<'a> {
    storage_root: &'a Path,
}

impl<'a> HealthChecker<'a> {
    /// Create a checker rooted at the directory containing `records/`.
    #[must_use]
    pub const fn new(storage_root: &'a Path) -> Self {
        Self { storage_root }
    }

    /// Validate record formats and, when every format passes, orphan references.
    ///
    /// # Errors
    ///
    /// Returns an error when directory traversal or metadata access prevents a
    /// complete scan. Malformed records are returned in the report.
    pub fn check(&self) -> Result<HealthReport, Error> {
        let mut report = HealthReport::default();
        for kind in RecordKind::ALL {
            let directory = self.storage_root.join("records").join(kind.dir_name());
            self.scan_formats(&directory, *kind, &mut report)?;
        }
        if report.format_issues.is_empty() {
            report.orphan_diagnostics = Some(OrphanDetector::new(self.storage_root).detect()?);
        }
        Ok(report)
    }

    fn scan_formats(
        &self,
        dir: &Path,
        expected: RecordKind,
        report: &mut HealthReport,
    ) -> Result<(), Error> {
        if !directory_present(dir)? {
            return Ok(());
        }
        let entries = fs::read_dir(dir)
            .map_err(|error| Error::io("read health-check directory", error, dir))?;
        for entry in entries {
            let entry = entry.map_err(|error| Error::io("read health-check entry", error, dir))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| Error::io("read health-check file type", error, &path))?;
            if file_type.is_dir() {
                self.scan_formats(&path, expected, report)?;
            } else if file_type.is_file() && is_json_file(&path) {
                report.checked_records += 1;
                self.check_record(&path, expected, report);
            }
        }
        Ok(())
    }

    fn check_record(&self, path: &Path, expected: RecordKind, report: &mut HealthReport) {
        let record_path = self.relative_record_path(path);
        let content = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(error) => {
                report.format_issues.push(FormatIssue::MalformedRecord {
                    expected,
                    record_path,
                    error: error.to_string(),
                });
                return;
            }
        };
        let document: PortableRecordDocument = match serde_json::from_str(&content) {
            Ok(document) => document,
            Err(error) => {
                report.format_issues.push(FormatIssue::MalformedRecord {
                    expected,
                    record_path,
                    error: error.to_string(),
                });
                return;
            }
        };
        let actual = document.record().kind();
        if actual != expected {
            report.format_issues.push(FormatIssue::RecordKindMismatch {
                expected,
                actual,
                record_path,
            });
            return;
        }

        let record_id = document.record().object_uuid();
        let expected_file_name = format!("{record_id}.json");
        if path.file_name().and_then(|name| name.to_str()) != Some(expected_file_name.as_str()) {
            report
                .format_issues
                .push(FormatIssue::RecordIdentityMismatch {
                    record_kind: expected,
                    record_id,
                    record_path,
                });
        }
    }

    fn relative_record_path(&self, path: &Path) -> PathBuf {
        path.strip_prefix(self.storage_root)
            .map_or_else(|_| path.to_path_buf(), Path::to_path_buf)
    }
}

fn directory_present(dir: &Path) -> Result<bool, Error> {
    match fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(true),
        Ok(_) => Err(Error::invariant(
            "health-check record directory is not a real directory",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::io("inspect health-check directory", error, dir)),
    }
}

fn is_json_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension == "json")
}

/// File count and byte size for one analyzed storage category.
#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct StorageUsage {
    /// Number of regular files, including non-JSON files.
    pub file_count: u64,
    /// Sum of regular-file sizes in bytes.
    pub total_bytes: u64,
}

impl StorageUsage {
    fn merge(&mut self, other: Self) -> Result<(), Error> {
        self.file_count = self
            .file_count
            .checked_add(other.file_count)
            .ok_or_else(|| Error::invariant("storage file count overflow"))?;
        self.total_bytes = self
            .total_bytes
            .checked_add(other.total_bytes)
            .ok_or_else(|| Error::invariant("storage byte count overflow"))?;
        Ok(())
    }
}

/// Disk usage for records and maintenance state under one storage root.
#[derive(Debug, Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct StorageAnalysisReport {
    /// Usage for every portable record kind, including empty directories.
    pub records: BTreeMap<RecordKind, StorageUsage>,
    /// Usage of `state/checkpoint-chunks/`.
    pub checkpoint_chunks: StorageUsage,
    /// Usage of `state/pending/`.
    pub pending: StorageUsage,
    /// Sum of all categories in this report; unrelated files are excluded.
    pub total: StorageUsage,
}

/// Measures managed record and maintenance-state storage without modifying it.
pub struct StorageAnalyzer<'a> {
    storage_root: &'a Path,
}

impl<'a> StorageAnalyzer<'a> {
    /// Create an analyzer rooted at the directory containing `records/` and `state/`.
    #[must_use]
    pub const fn new(storage_root: &'a Path) -> Self {
        Self { storage_root }
    }

    /// Measure file counts and bytes for every managed storage category.
    ///
    /// # Errors
    ///
    /// Returns an error when traversal or metadata access fails, or when an
    /// aggregate counter would overflow.
    pub fn analyze(&self) -> Result<StorageAnalysisReport, Error> {
        let mut report = StorageAnalysisReport::default();
        for kind in RecordKind::ALL {
            let directory = self.storage_root.join("records").join(kind.dir_name());
            let mut usage = StorageUsage::default();
            scan_storage(&directory, &mut usage)?;
            report.total.merge(usage)?;
            report.records.insert(*kind, usage);
        }
        scan_storage(
            &self.storage_root.join("state/checkpoint-chunks"),
            &mut report.checkpoint_chunks,
        )?;
        report.total.merge(report.checkpoint_chunks)?;
        scan_storage(
            &self.storage_root.join("state/pending"),
            &mut report.pending,
        )?;
        report.total.merge(report.pending)?;
        Ok(report)
    }
}

fn scan_storage(dir: &Path, usage: &mut StorageUsage) -> Result<(), Error> {
    if !directory_present(dir)? {
        return Ok(());
    }
    let entries = fs::read_dir(dir)
        .map_err(|error| Error::io("read storage-analysis directory", error, dir))?;
    for entry in entries {
        let entry = entry.map_err(|error| Error::io("read storage-analysis entry", error, dir))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| Error::io("read storage-analysis file type", error, &path))?;
        if file_type.is_dir() {
            scan_storage(&path, usage)?;
        } else if file_type.is_file() {
            let bytes = entry
                .metadata()
                .map_err(|error| Error::io("read storage-analysis metadata", error, &path))?
                .len();
            usage.merge(StorageUsage {
                file_count: 1,
                total_bytes: bytes,
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn song(song_id: Uuid) -> serde_json::Value {
        json!({
            "type": "song",
            "song_uuid": song_id,
            "revision": 0,
            "updated_by_device_id": Uuid::from_u128(100),
            "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
            "media_path": {"normalized": "media/song.flac"},
            "content_hash": "hash",
            "added_at": 1,
            "title": null,
            "artist": null,
            "album": null
        })
    }

    fn favorite(song_id: Uuid) -> serde_json::Value {
        json!({
            "type": "favorite",
            "song_uuid": song_id,
            "revision": 0,
            "updated_by_device_id": Uuid::from_u128(100),
            "hlc": {"wall_secs": 1_700_000_000_u64, "counter": 0},
            "is_favorite": true,
            "favorited_at": null
        })
    }

    fn write_record(root: &Path, kind: RecordKind, file_name: &str, value: &serde_json::Value) {
        let directory = root.join("records").join(kind.dir_name()).join("ab");
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join(file_name),
            serde_json::to_vec(value).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn valid_records_pass_health_check() {
        let directory = tempfile::tempdir().unwrap();
        let song_id = Uuid::from_u128(1);
        write_record(
            directory.path(),
            RecordKind::Song,
            &format!("{song_id}.json"),
            &song(song_id),
        );
        write_record(
            directory.path(),
            RecordKind::Favorite,
            &format!("{song_id}.json"),
            &favorite(song_id),
        );

        let report = HealthChecker::new(directory.path()).check().unwrap();

        assert_eq!(report.checked_records, 2);
        assert!(report.format_issues.is_empty());
        assert!(!report.orphan_diagnostics.as_ref().unwrap().has_orphans());
        assert!(report.is_healthy());
    }

    #[test]
    fn malformed_record_skips_incomplete_reference_analysis() {
        let directory = tempfile::tempdir().unwrap();
        let song_id = Uuid::from_u128(1);
        write_record(
            directory.path(),
            RecordKind::Favorite,
            &format!("{song_id}.json"),
            &favorite(song_id),
        );
        fs::write(
            directory.path().join("records/favorites/ab/broken.json"),
            "{not-json",
        )
        .unwrap();

        let report = HealthChecker::new(directory.path()).check().unwrap();

        assert_eq!(report.checked_records, 2);
        assert_eq!(report.format_issues.len(), 1);
        assert!(matches!(
            &report.format_issues[0],
            FormatIssue::MalformedRecord {
                expected: RecordKind::Favorite,
                ..
            }
        ));
        assert!(report.orphan_diagnostics.is_none());
        assert!(!report.is_healthy());
    }

    #[test]
    fn wrong_kind_and_file_identity_are_reported() {
        let directory = tempfile::tempdir().unwrap();
        let song_id = Uuid::from_u128(1);
        write_record(
            directory.path(),
            RecordKind::Favorite,
            "wrong-kind.json",
            &song(song_id),
        );
        write_record(
            directory.path(),
            RecordKind::Favorite,
            "wrong-identity.json",
            &favorite(song_id),
        );

        let report = HealthChecker::new(directory.path()).check().unwrap();

        assert_eq!(report.checked_records, 2);
        assert_eq!(report.format_issues.len(), 2);
        assert!(report.format_issues.iter().any(|issue| matches!(
            issue,
            FormatIssue::RecordKindMismatch {
                expected: RecordKind::Favorite,
                actual: RecordKind::Song,
                ..
            }
        )));
        assert!(report.format_issues.iter().any(|issue| matches!(
            issue,
            FormatIssue::RecordIdentityMismatch { record_id, .. } if *record_id == song_id
        )));
        assert!(report.orphan_diagnostics.is_none());
    }

    #[test]
    fn storage_analysis_counts_all_files_by_managed_category() {
        let directory = tempfile::tempdir().unwrap();
        let files = [
            ("records/songs/ab/a.json", 3_u64),
            ("records/songs/ab/asset.bin", 2),
            ("records/favorites/favorite.json", 4),
            ("records/tombstones/tombstone.json", 1),
            ("state/checkpoint-chunks/chunk.bin", 5),
            ("state/pending/pending.json", 6),
        ];
        for (relative, size) in files {
            let path = directory.path().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![0_u8; usize::try_from(size).unwrap()]).unwrap();
        }
        fs::write(directory.path().join("unrelated.bin"), [0_u8; 100]).unwrap();

        let report = StorageAnalyzer::new(directory.path()).analyze().unwrap();

        assert_eq!(
            report.records.get(&RecordKind::Song),
            Some(&StorageUsage {
                file_count: 2,
                total_bytes: 5,
            })
        );
        assert_eq!(
            report.records.get(&RecordKind::Favorite),
            Some(&StorageUsage {
                file_count: 1,
                total_bytes: 4,
            })
        );
        assert_eq!(report.records.len(), RecordKind::ALL.len());
        assert_eq!(
            report.checkpoint_chunks,
            StorageUsage {
                file_count: 1,
                total_bytes: 5,
            }
        );
        assert_eq!(
            report.pending,
            StorageUsage {
                file_count: 1,
                total_bytes: 6,
            }
        );
        assert_eq!(
            report.total,
            StorageUsage {
                file_count: 6,
                total_bytes: 21,
            }
        );
    }

    #[test]
    fn valid_formats_still_report_orphan_references() {
        let directory = tempfile::tempdir().unwrap();
        let song_id = Uuid::from_u128(1);
        let missing_song = Uuid::from_u128(2);
        write_record(
            directory.path(),
            RecordKind::Song,
            &format!("{song_id}.json"),
            &song(song_id),
        );
        write_record(
            directory.path(),
            RecordKind::Favorite,
            &format!("{missing_song}.json"),
            &favorite(missing_song),
        );

        let report = HealthChecker::new(directory.path()).check().unwrap();

        assert!(report.format_issues.is_empty());
        assert_eq!(report.orphan_diagnostics.as_ref().unwrap().orphans.len(), 1);
        assert!(!report.is_healthy());
    }
}
