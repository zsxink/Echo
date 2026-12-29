//! Records data quality optimization for automatic maintenance.
//!
//! Provides tools for cleaning up redundant records and fixing data quality issues.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::domain::library::{
    CleanupError, CleanupResult, FavoriteRecord, PlaylistItemRecord, PortableRecord,
    PortableRecordDocument, PortableRecordEnvelope,
};
use crate::error::Error;

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Analyzes and repairs portable record quality issues.
pub struct RecordsOptimizer<'a> {
    /// Root directory of the library.
    storage_root: &'a Path,
}

/// A favorite record that is redundant (never favorited).
#[derive(Debug, Clone)]
pub struct RedundantFavorite {
    /// Path to the favorite record file.
    pub path: PathBuf,

    /// Song UUID.
    pub song_id: String,

    /// File size in bytes.
    pub size: u64,
}

/// Plan for optimizing records data.
#[derive(Debug, Clone)]
pub struct RecordsOptimizationPlan {
    /// Total number of favorite records found.
    pub total_favorites: usize,

    /// Redundant favorites to delete (revision=0, `is_favorite=false`).
    pub redundant_favorites: Vec<RedundantFavorite>,

    /// Estimated space that will be saved (bytes).
    pub estimated_space_saved: u64,
}

impl RecordsOptimizationPlan {
    /// Create an empty plan.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            total_favorites: 0,
            redundant_favorites: Vec::new(),
            estimated_space_saved: 0,
        }
    }

    /// Check if there are any records to optimize.
    #[must_use]
    pub const fn has_work(&self) -> bool {
        !self.redundant_favorites.is_empty()
    }
}

/// A playlist member whose missing timestamp can be repaired safely.
#[derive(Debug, Clone)]
pub struct PlaylistItemTimestampRepair {
    /// Path to the playlist-item record.
    pub path: PathBuf,
    /// Stable playlist-member UUID.
    pub item_id: String,
    /// Inferred timestamp in Unix milliseconds.
    pub added_at: u64,
    expected: PlaylistItemRecord,
}

/// Batch plan for repairing missing playlist-item timestamps.
#[derive(Debug, Clone, Default)]
pub struct TimestampRepairPlan {
    /// Total playlist-item records inspected.
    pub total_playlist_items: usize,
    /// Records with a missing or zero `added_at` value.
    pub repairs: Vec<PlaylistItemTimestampRepair>,
}

impl TimestampRepairPlan {
    /// Whether this plan contains any timestamp updates.
    #[must_use]
    pub const fn has_work(&self) -> bool {
        !self.repairs.is_empty()
    }
}

/// Result of a batch playlist-item timestamp repair.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimestampRepairResult {
    /// Number of records atomically updated.
    pub updated_count: usize,
    /// Records skipped because they changed or could not be written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<CleanupError>,
}

/// Infer a missing playlist-membership timestamp in Unix milliseconds.
/// Existing non-zero timestamps are authoritative and never replaced.
fn infer_added_at(record: &PlaylistItemRecord, modified: SystemTime) -> Option<u64> {
    if record.added_at.is_some_and(|added_at| added_at > 0) {
        return None;
    }

    if let Some(added_at) = record.hlc.wall_secs.checked_mul(1000) {
        if added_at > 0 {
            return Some(added_at);
        }
    }

    modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| u64::try_from(duration.as_millis()).ok())
        .filter(|added_at| *added_at > 0)
}

fn write_document_atomically(path: &Path, document: &PortableRecordDocument) -> Result<(), Error> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::invariant("playlist-item path has no parent directory"))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Error::invariant("playlist-item path has no UTF-8 file name"))?;
    let sequence = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temporary = parent.join(format!(
        ".{file_name}.maintenance-{}-{sequence}.tmp",
        std::process::id()
    ));
    let bytes = serde_json::to_vec(document).map_err(|source| Error::Storage {
        what: "playlist-item record serialization".to_owned(),
        source: Box::new(source),
    })?;

    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|error| Error::io("create playlist-item temporary file", error, &temporary))?;
        file.write_all(&bytes)
            .map_err(|error| Error::io("write playlist-item temporary file", error, &temporary))?;
        file.sync_all()
            .map_err(|error| Error::io("sync playlist-item temporary file", error, &temporary))?;
        drop(file);
        fs::rename(&temporary, path)
            .map_err(|error| Error::io("replace playlist-item record", error, path))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

impl<'a> RecordsOptimizer<'a> {
    /// Create an analyzer rooted at the directory containing `records/`.
    #[must_use]
    pub const fn new(storage_root: &'a Path) -> Self {
        Self { storage_root }
    }

    /// Analyze favorite records and identify redundant ones.
    ///
    /// A favorite record is redundant if:
    /// - revision = 0 (never modified)
    /// - `is_favorite` = false (never favorited)
    ///
    /// # Errors
    ///
    /// Returns an error if the favorites directory cannot be read.
    pub fn analyze_favorites(&self) -> Result<RecordsOptimizationPlan, Error> {
        let favorites_dir = self.storage_root.join("records/favorites");

        if !favorites_dir.exists() {
            return Ok(RecordsOptimizationPlan::empty());
        }

        let mut total_favorites = 0;
        let mut redundant_favorites = Vec::new();

        Self::scan_favorites_dir(
            &favorites_dir,
            &mut total_favorites,
            &mut redundant_favorites,
        )?;
        redundant_favorites.sort_by(|left, right| left.path.cmp(&right.path));
        let estimated_space_saved = redundant_favorites.iter().map(|record| record.size).sum();

        Ok(RecordsOptimizationPlan {
            total_favorites,
            redundant_favorites,
            estimated_space_saved,
        })
    }

    /// Analyze playlist items and infer missing membership timestamps.
    ///
    /// # Errors
    /// Returns an error when a playlist-item record cannot be read or parsed.
    pub fn analyze_playlist_item_timestamps(&self) -> Result<TimestampRepairPlan, Error> {
        let items_dir = self.storage_root.join("records/playlist-items");
        let mut plan = TimestampRepairPlan::default();
        if items_dir.exists() {
            Self::scan_playlist_items_dir(&items_dir, &mut plan)?;
            plan.repairs
                .sort_by(|left, right| left.path.cmp(&right.path));
        }
        Ok(plan)
    }

    /// Apply a timestamp repair batch without changing record revisions or formats.
    ///
    /// Each record is compared with the analyzed value before replacement. A
    /// concurrent edit is reported and preserved instead of being overwritten.
    #[must_use]
    pub fn execute_timestamp_repairs(&self, plan: &TimestampRepairPlan) -> TimestampRepairResult {
        let mut updated_count = 0;
        let mut errors = Vec::new();
        for repair in &plan.repairs {
            match Self::update_playlist_item_timestamp(repair) {
                Ok(()) => updated_count += 1,
                Err(error) => errors.push(CleanupError {
                    item: repair.item_id.clone(),
                    error: error.to_string(),
                }),
            }
        }
        TimestampRepairResult {
            updated_count,
            errors,
        }
    }

    /// Recursively scan playlist-item records.
    fn scan_playlist_items_dir(dir: &Path, plan: &mut TimestampRepairPlan) -> Result<(), Error> {
        let entries = fs::read_dir(dir)
            .map_err(|error| Error::io("read playlist-items directory", error, dir))?;
        for entry in entries {
            let entry = entry.map_err(|error| Error::io("read playlist-item entry", error, dir))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| Error::io("read playlist-item file type", error, &path))?;
            if file_type.is_dir() {
                Self::scan_playlist_items_dir(&path, plan)?;
            } else if file_type.is_file() && Self::is_json_file(&path) {
                plan.total_playlist_items += 1;
                let (document, modified) = Self::read_playlist_item(&path)?;
                let PortableRecord::PlaylistItem(item) = document.record() else {
                    return Err(Error::invariant(
                        "playlist-items directory contains another record kind",
                    ));
                };
                if let Some(added_at) = infer_added_at(item, modified) {
                    plan.repairs.push(PlaylistItemTimestampRepair {
                        path,
                        item_id: item.item_uuid.to_string(),
                        added_at,
                        expected: item.clone(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Recursively scan favorites directory.
    fn scan_favorites_dir(
        dir: &Path,
        total_count: &mut usize,
        redundant: &mut Vec<RedundantFavorite>,
    ) -> Result<(), Error> {
        let entries =
            fs::read_dir(dir).map_err(|error| Error::io("read favorites directory", error, dir))?;

        for entry in entries {
            let entry = entry.map_err(|error| Error::io("read favorites entry", error, dir))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|error| Error::io("read favorite file type", error, &path))?;

            if file_type.is_dir() {
                Self::scan_favorites_dir(&path, total_count, redundant)?;
            } else if file_type.is_file() && Self::is_json_file(&path) {
                *total_count += 1;
                let (favorite, size) = Self::read_favorite(&path)?;
                if favorite.revision.as_u64() == 0 && !favorite.is_favorite {
                    redundant.push(RedundantFavorite {
                        path,
                        song_id: favorite.song_uuid.to_string(),
                        size,
                    });
                }
            }
        }

        Ok(())
    }

    /// Check if a file is a JSON file.
    fn is_json_file(path: &Path) -> bool {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext == "json")
    }

    fn read_playlist_item(path: &Path) -> Result<(PortableRecordDocument, SystemTime), Error> {
        let modified = fs::metadata(path)
            .map_err(|error| Error::io("read playlist-item metadata", error, path))?
            .modified()
            .map_err(|error| Error::io("read playlist-item modification time", error, path))?;
        let content = fs::read_to_string(path)
            .map_err(|error| Error::io("read playlist-item record", error, path))?;
        let document: PortableRecordDocument =
            serde_json::from_str(&content).map_err(|source| Error::Storage {
                what: "playlist-item record parse".to_owned(),
                source: Box::new(source),
            })?;
        if !matches!(document.record(), PortableRecord::PlaylistItem(_)) {
            return Err(Error::invariant(
                "playlist-items directory contains another record kind",
            ));
        }
        Ok((document, modified))
    }

    fn update_playlist_item_timestamp(repair: &PlaylistItemTimestampRepair) -> Result<(), Error> {
        let (document, _) = Self::read_playlist_item(&repair.path)?;
        let PortableRecord::PlaylistItem(current) = document.record() else {
            return Err(Error::invariant(
                "playlist-items directory contains another record kind",
            ));
        };
        if current != &repair.expected {
            return Err(Error::invariant(
                "playlist-item record changed after cleanup planning",
            ));
        }

        let updated = match document {
            PortableRecordDocument::V1(PortableRecord::PlaylistItem(mut item)) => {
                item.added_at = Some(repair.added_at);
                PortableRecordDocument::V1(PortableRecord::PlaylistItem(item))
            }
            PortableRecordDocument::V2(envelope) => {
                let sync = envelope.sync_metadata().cloned();
                let PortableRecord::PlaylistItem(mut item) = envelope.into_record() else {
                    return Err(Error::invariant(
                        "playlist-items directory contains another record kind",
                    ));
                };
                item.added_at = Some(repair.added_at);
                let envelope =
                    PortableRecordEnvelope::new(PortableRecord::PlaylistItem(item), sync)?;
                PortableRecordDocument::V2(envelope)
            }
            PortableRecordDocument::V1(_) => {
                return Err(Error::invariant(
                    "playlist-items directory contains another record kind",
                ));
            }
        };
        write_document_atomically(&repair.path, &updated)
    }

    fn read_favorite(path: &Path) -> Result<(FavoriteRecord, u64), Error> {
        let size = fs::metadata(path)
            .map_err(|error| Error::io("read favorite metadata", error, path))?
            .len();
        let content = fs::read_to_string(path)
            .map_err(|error| Error::io("read favorite record", error, path))?;
        let document: PortableRecordDocument =
            serde_json::from_str(&content).map_err(|source| Error::Storage {
                what: "favorite record parse".to_owned(),
                source: Box::new(source),
            })?;
        let PortableRecord::Favorite(favorite) = document.into_record() else {
            return Err(Error::invariant(
                "favorites directory contains a non-favorite record",
            ));
        };
        Ok((favorite, size))
    }

    /// Execute a records optimization plan.
    ///
    /// # Errors
    ///
    /// Returns an error when deletion cannot proceed; individual file failures
    /// are collected in the result.
    pub fn execute_optimization(
        &self,
        plan: &RecordsOptimizationPlan,
    ) -> Result<CleanupResult, Error> {
        let mut deleted_count = 0;
        let mut deleted_size = 0u64;
        let mut errors = Vec::new();

        for favorite in &plan.redundant_favorites {
            match Self::delete_favorite(&favorite.path) {
                Ok(size) => {
                    deleted_count += 1;
                    deleted_size += size;
                }
                Err(e) => {
                    errors.push(CleanupError {
                        item: favorite.song_id.clone(),
                        error: e.to_string(),
                    });
                }
            }
        }

        Ok(CleanupResult {
            operation: "records_optimization".to_string(),
            deleted_count,
            space_saved: deleted_size,
            errors,
        })
    }

    /// Delete a single favorite record file.
    fn delete_favorite(path: &Path) -> Result<u64, Error> {
        let (favorite, size) = Self::read_favorite(path)?;
        if favorite.revision.as_u64() != 0 || favorite.is_favorite {
            return Err(Error::invariant(
                "favorite record changed after cleanup planning",
            ));
        }

        fs::remove_file(path).map_err(|error| Error::io("delete favorite record", error, path))?;

        Ok(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ids::Revision;
    use crate::domain::library::{
        DeviceId, FavoriteRecord, HybridLogicalClock, PlaylistItemRecord, PortableRecordEnvelope,
    };
    use std::time::Duration;
    use uuid::Uuid;

    fn favorite(song_uuid: Uuid, revision: u64, is_favorite: bool) -> PortableRecord {
        PortableRecord::Favorite(FavoriteRecord {
            song_uuid,
            revision: Revision::from_u64(revision),
            updated_by_device_id: DeviceId::from_uuid(Uuid::from_u128(100)),
            hlc: HybridLogicalClock::new(1_700_000_000, 0),
            is_favorite,
            favorited_at: None,
        })
    }

    fn favorite_json(song_uuid: Uuid, revision: u64, is_favorite: bool) -> String {
        serde_json::to_string(&favorite(song_uuid, revision, is_favorite)).unwrap()
    }

    fn favorite_envelope_json(song_uuid: Uuid, revision: u64, is_favorite: bool) -> String {
        let envelope =
            PortableRecordEnvelope::new(favorite(song_uuid, revision, is_favorite), None).unwrap();
        serde_json::to_string(&envelope).unwrap()
    }

    fn playlist_item(added_at: Option<u64>, wall_secs: u64) -> PlaylistItemRecord {
        PlaylistItemRecord {
            item_uuid: Uuid::from_u128(30),
            revision: Revision::INITIAL,
            updated_by_device_id: DeviceId::from_uuid(Uuid::from_u128(100)),
            hlc: HybridLogicalClock::new(wall_secs, 0),
            playlist_uuid: Uuid::from_u128(31),
            song_uuid: Uuid::from_u128(32),
            position: 0,
            added_at,
        }
    }

    fn playlist_item_json(item: PlaylistItemRecord) -> String {
        serde_json::to_string(&PortableRecord::PlaylistItem(item)).unwrap()
    }

    fn playlist_item_envelope_json(item: PlaylistItemRecord) -> String {
        let envelope =
            PortableRecordEnvelope::new(PortableRecord::PlaylistItem(item), None).unwrap();
        serde_json::to_string(&envelope).unwrap()
    }

    #[test]
    fn records_optimizer_repairs_v1_and_v2_playlist_item_timestamps() {
        let temp_dir = std::env::temp_dir().join("echo-test-records-timestamp-repair");
        let _ = fs::remove_dir_all(&temp_dir);
        let items_dir = temp_dir.join("records/playlist-items/ab");
        fs::create_dir_all(&items_dir).unwrap();
        let mut v1 = playlist_item(None, 1_700_000_000);
        v1.item_uuid = Uuid::from_u128(40);
        let mut v2 = playlist_item(Some(0), 1_700_000_100);
        v2.item_uuid = Uuid::from_u128(41);
        let mut existing = playlist_item(Some(42), 1_700_000_200);
        existing.item_uuid = Uuid::from_u128(42);
        let v1_path = items_dir.join(format!("{}.json", v1.item_uuid));
        let v2_path = items_dir.join(format!("{}.json", v2.item_uuid));
        let existing_path = items_dir.join(format!("{}.json", existing.item_uuid));
        fs::write(&v1_path, playlist_item_json(v1)).unwrap();
        fs::write(&v2_path, playlist_item_envelope_json(v2)).unwrap();
        fs::write(&existing_path, playlist_item_json(existing)).unwrap();

        let optimizer = RecordsOptimizer::new(&temp_dir);
        let plan = optimizer.analyze_playlist_item_timestamps().unwrap();
        assert_eq!(plan.total_playlist_items, 3);
        assert_eq!(plan.repairs.len(), 2);
        let result = optimizer.execute_timestamp_repairs(&plan);
        assert_eq!(result.updated_count, 2);
        assert!(result.errors.is_empty());

        for (path, expected, v2) in [
            (&v1_path, 1_700_000_000_000, false),
            (&v2_path, 1_700_000_100_000, true),
            (&existing_path, 42, false),
        ] {
            let content = fs::read_to_string(path).unwrap();
            let document: PortableRecordDocument = serde_json::from_str(&content).unwrap();
            assert_eq!(matches!(document, PortableRecordDocument::V2(_)), v2);
            let PortableRecord::PlaylistItem(item) = document.record() else {
                panic!("expected playlist item");
            };
            assert_eq!(item.added_at, Some(expected));
        }
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn records_optimizer_preserves_playlist_items_changed_after_planning() {
        let temp_dir = std::env::temp_dir().join("echo-test-records-timestamp-changed");
        let _ = fs::remove_dir_all(&temp_dir);
        let items_dir = temp_dir.join("records/playlist-items/ab");
        fs::create_dir_all(&items_dir).unwrap();
        let item = playlist_item(None, 1_700_000_000);
        let path = items_dir.join(format!("{}.json", item.item_uuid));
        fs::write(&path, playlist_item_json(item.clone())).unwrap();
        let optimizer = RecordsOptimizer::new(&temp_dir);
        let plan = optimizer.analyze_playlist_item_timestamps().unwrap();
        let mut changed = item;
        changed.position = 9;
        fs::write(&path, playlist_item_json(changed)).unwrap();

        let result = optimizer.execute_timestamp_repairs(&plan);

        assert_eq!(result.updated_count, 0);
        assert_eq!(result.errors.len(), 1);
        let content = fs::read_to_string(path).unwrap();
        let document: PortableRecordDocument = serde_json::from_str(&content).unwrap();
        let PortableRecord::PlaylistItem(item) = document.record() else {
            panic!("expected playlist item");
        };
        assert_eq!(item.position, 9);
        assert_eq!(item.added_at, None);
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn added_at_inference_uses_hlc_without_replacing_existing_time() {
        let mut item = playlist_item(None, 1_700_000_000);
        assert_eq!(infer_added_at(&item, UNIX_EPOCH), Some(1_700_000_000_000));

        item.added_at = Some(42);
        assert_eq!(infer_added_at(&item, UNIX_EPOCH), None);
    }

    #[test]
    fn added_at_inference_falls_back_to_file_mtime() {
        let item = playlist_item(Some(0), 0);
        let modified = UNIX_EPOCH + Duration::from_millis(1_234);
        assert_eq!(infer_added_at(&item, modified), Some(1_234));

        let overflowing_hlc = playlist_item(None, u64::MAX);
        assert_eq!(infer_added_at(&overflowing_hlc, modified), Some(1_234));
        assert_eq!(infer_added_at(&item, UNIX_EPOCH), None);
    }

    #[test]
    fn records_optimizer_handles_empty_directory() {
        let temp_dir = std::env::temp_dir().join("echo-test-records-empty");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let optimizer = RecordsOptimizer::new(&temp_dir);
        let plan = optimizer.analyze_favorites().unwrap();

        assert_eq!(plan.total_favorites, 0);
        assert!(!plan.has_work());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn records_optimizer_identifies_redundant_favorites() {
        let temp_dir = std::env::temp_dir().join("echo-test-records-redundant");
        let _ = fs::remove_dir_all(&temp_dir);
        let favorites_dir = temp_dir.join("records/favorites/ab");
        fs::create_dir_all(&favorites_dir).unwrap();

        let redundant_id = Uuid::from_u128(1);
        let revised_id = Uuid::from_u128(2);
        let active_id = Uuid::from_u128(3);
        fs::write(
            favorites_dir.join(format!("{redundant_id}.json")),
            favorite_json(redundant_id, 0, false),
        )
        .unwrap();
        fs::write(
            favorites_dir.join(format!("{revised_id}.json")),
            favorite_envelope_json(revised_id, 1, false),
        )
        .unwrap();
        fs::write(
            favorites_dir.join(format!("{active_id}.json")),
            favorite_json(active_id, 0, true),
        )
        .unwrap();

        let optimizer = RecordsOptimizer::new(&temp_dir);
        let plan = optimizer.analyze_favorites().unwrap();

        assert_eq!(plan.total_favorites, 3);
        assert_eq!(plan.redundant_favorites.len(), 1);
        assert!(plan.has_work());
        assert_eq!(
            plan.redundant_favorites[0].song_id,
            redundant_id.to_string()
        );

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn records_optimizer_executes_optimization() {
        let temp_dir = std::env::temp_dir().join("echo-test-records-execute");
        let _ = fs::remove_dir_all(&temp_dir);
        let favorites_dir = temp_dir.join("records/favorites/cd");
        fs::create_dir_all(&favorites_dir).unwrap();

        for i in 0..3 {
            let song_id = Uuid::from_u128(i + 10);
            fs::write(
                favorites_dir.join(format!("{song_id}.json")),
                favorite_envelope_json(song_id, 0, false),
            )
            .unwrap();
        }

        let optimizer = RecordsOptimizer::new(&temp_dir);
        let plan = optimizer.analyze_favorites().unwrap();
        assert_eq!(plan.redundant_favorites.len(), 3);

        let result = optimizer.execute_optimization(&plan).unwrap();

        assert_eq!(result.deleted_count, 3);
        assert!(result.space_saved > 0);
        assert!(result.errors.is_empty());

        // Verify files were deleted
        let remaining = fs::read_dir(&favorites_dir)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .count();
        assert_eq!(remaining, 0);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn records_optimizer_preserves_favorites_changed_after_planning() {
        let temp_dir = std::env::temp_dir().join("echo-test-records-changed");
        let _ = fs::remove_dir_all(&temp_dir);
        let favorites_dir = temp_dir.join("records/favorites/cd");
        fs::create_dir_all(&favorites_dir).unwrap();
        let deleted_id = Uuid::from_u128(20);
        let changed_id = Uuid::from_u128(21);
        let deleted_path = favorites_dir.join(format!("{deleted_id}.json"));
        let changed_path = favorites_dir.join(format!("{changed_id}.json"));
        fs::write(&deleted_path, favorite_json(deleted_id, 0, false)).unwrap();
        fs::write(&changed_path, favorite_envelope_json(changed_id, 0, false)).unwrap();

        let optimizer = RecordsOptimizer::new(&temp_dir);
        let plan = optimizer.analyze_favorites().unwrap();
        fs::write(&changed_path, favorite_envelope_json(changed_id, 1, false)).unwrap();
        let result = optimizer.execute_optimization(&plan).unwrap();

        assert_eq!(result.deleted_count, 1);
        assert_eq!(result.errors.len(), 1);
        assert!(!deleted_path.exists());
        let content = fs::read_to_string(changed_path).unwrap();
        let document: PortableRecordDocument = serde_json::from_str(&content).unwrap();
        let PortableRecord::Favorite(preserved) = document.record() else {
            panic!("expected favorite");
        };
        assert_eq!(preserved.revision.as_u64(), 1);
        assert!(!preserved.is_favorite);
        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn records_optimizer_rejects_malformed_favorites() {
        let temp_dir = std::env::temp_dir().join("echo-test-records-malformed");
        let _ = fs::remove_dir_all(&temp_dir);
        let favorites_dir = temp_dir.join("records/favorites/ab");
        fs::create_dir_all(&favorites_dir).unwrap();
        fs::write(favorites_dir.join("broken.json"), "{not-json").unwrap();

        let optimizer = RecordsOptimizer::new(&temp_dir);
        let result = optimizer.analyze_favorites();

        assert!(matches!(result, Err(Error::Storage { .. })));
        let _ = fs::remove_dir_all(&temp_dir);
    }
}
