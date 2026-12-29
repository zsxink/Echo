//! Checkpoint orphan cleanup for automatic maintenance.
//!
//! Echo's checkpoint system uses sharded storage where each shard's content hash
//! becomes the filename. When shard content changes, a new hash file is created
//! and the old one becomes orphaned. This module provides tools for identifying
//! and cleaning up these orphaned chunk files.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Deserialize;

use crate::domain::library::{CleanupError, CleanupResult};
use crate::error::Error;

/// Checkpoint metadata from materialized-checkpoint.json
#[derive(Debug, Deserialize)]
struct MaterializedCheckpoint {
    version: u32,
    seq: u64,
    head: String,
    #[serde(default)]
    files: HashMap<String, serde_json::Value>,
    files_snapshot: Option<FilesSnapshot>,
}

/// Files snapshot containing shards
#[derive(Debug, Deserialize)]
struct FilesSnapshot {
    shards: HashMap<String, String>,  // shard_id -> hash
}

/// Coverage checkpoint metadata from coverage-checkpoint.json
#[derive(Debug, Deserialize)]
struct CoverageCheckpoint {
    version: u32,
    #[allow(dead_code)]
    image: serde_json::Value,
    #[allow(dead_code)]
    digest: String,
    record_snapshot: ShardSnapshot,
    state_snapshot: ShardSnapshot,
    resource_snapshot: ShardSnapshot,
}

/// Shard snapshot containing shards
#[derive(Debug, Deserialize)]
struct ShardSnapshot {
    shards: HashMap<String, String>,  // shard_id -> hash
}

/// Information about a checkpoint chunk file
#[derive(Debug, Clone)]
pub struct ChunkFile {
    /// The SHA256 hash (also the filename without extension)
    pub hash: String,
    
    /// Full path to the file
    pub path: PathBuf,
    
    /// File size in bytes
    pub size: u64,
    
    /// Last modified time
    pub modified_time: SystemTime,
}

/// Result of scanning checkpoint chunks
#[derive(Debug)]
pub struct CheckpointScanResult {
    /// Number of active shards referenced in metadata
    pub active_count: usize,
    
    /// Orphaned chunk files (not referenced in any metadata)
    pub orphaned: Vec<ChunkFile>,
}

/// Plan for cleaning up orphaned checkpoint chunks
#[derive(Debug)]
pub struct CheckpointCleanupPlan {
    /// Total number of orphaned files found
    pub total_orphaned: usize,
    
    /// Files to delete (filtered by age)
    pub to_delete: Vec<ChunkFile>,
    
    /// Estimated space that will be freed (bytes)
    pub estimated_space_saved: u64,
}

impl CheckpointCleanupPlan {
    /// Create an empty cleanup plan
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            total_orphaned: 0,
            to_delete: Vec::new(),
            estimated_space_saved: 0,
        }
    }
    
    /// Check if there is any work to do
    #[must_use]
    pub const fn has_work(&self) -> bool {
        !self.to_delete.is_empty()
    }
}

/// Manages identification and cleanup of orphaned checkpoint chunks
pub struct CheckpointManager {
    storage_root: PathBuf,
}

impl CheckpointManager {
    /// Create a new checkpoint manager
    #[must_use]
    pub fn new(storage_root: &Path) -> Self {
        Self {
            storage_root: storage_root.to_path_buf(),
        }
    }
    
    /// Scan and identify active and orphaned checkpoint chunks
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - Metadata files cannot be read or parsed
    /// - Checkpoint chunks directory cannot be scanned
    pub fn scan_checkpoints(&self) -> Result<CheckpointScanResult, Error> {
        // 1. Collect all active shard hashes from metadata files
        let active_shards = self.collect_active_shards()?;
        
        // 2. Scan all chunk files
        let chunks_dir = self.storage_root.join("state/checkpoint-chunks");
        if !chunks_dir.exists() {
            return Ok(CheckpointScanResult {
                active_count: active_shards.len(),
                orphaned: Vec::new(),
            });
        }
        
        // 3. Identify orphaned files
        let mut orphaned = Vec::new();
        for entry in fs::read_dir(&chunks_dir)
            .map_err(|e| Error::io("read_checkpoint_chunks_dir", e, &chunks_dir))? {
            let entry = entry
                .map_err(|e| Error::io("read_dir_entry", e, &chunks_dir))?;
            let path = entry.path();
            
            if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            
            let filename = path.file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(|| Error::invariant("Invalid chunk filename"))?;
            
            // If file hash is not in active shards, it's orphaned
            if !active_shards.contains(filename) {
                let metadata = entry.metadata()
                    .map_err(|e| Error::io("get_chunk_metadata", e, &path))?;
                orphaned.push(ChunkFile {
                    hash: filename.to_string(),
                    path: path.clone(),
                    size: metadata.len(),
                    modified_time: metadata.modified()
                        .map_err(|e| Error::io("get_modified_time", e, &path))?,
                });
            }
        }
        
        Ok(CheckpointScanResult {
            active_count: active_shards.len(),
            orphaned,
        })
    }
    
    /// Collect all shard hashes referenced in metadata files
    fn collect_active_shards(&self) -> Result<HashSet<String>, Error> {
        let mut active = HashSet::new();
        
        // Read materialized-checkpoint.json
        let mat_path = self.storage_root.join("state/materialized-checkpoint.json");
        if mat_path.exists() {
            let file = fs::File::open(&mat_path)
                .map_err(|e| Error::io("read_materialized_checkpoint", e, &mat_path))?;
            let mat: MaterializedCheckpoint = serde_json::from_reader(file)
                .map_err(|e| Error::invariant(format!("Failed to parse materialized checkpoint: {}", e)))?;
            
            if let Some(files_snapshot) = mat.files_snapshot {
                active.extend(files_snapshot.shards.into_values());
            }
        }
        
        // Read coverage-checkpoint.json
        let cov_path = self.storage_root.join("state/coverage-checkpoint.json");
        if cov_path.exists() {
            let file = fs::File::open(&cov_path)
                .map_err(|e| Error::io("read_coverage_checkpoint", e, &cov_path))?;
            let cov: CoverageCheckpoint = serde_json::from_reader(file)
                .map_err(|e| Error::invariant(format!("Failed to parse coverage checkpoint: {}", e)))?;
            
            active.extend(cov.record_snapshot.shards.into_values());
            active.extend(cov.state_snapshot.shards.into_values());
            active.extend(cov.resource_snapshot.shards.into_values());
        }
        
        Ok(active)
    }
    
    /// Generate a cleanup plan for orphaned chunks
    ///
    /// Only orphaned files older than `min_age_hours` will be included in the plan.
    ///
    /// # Arguments
    ///
    /// * `min_age_hours` - Minimum age in hours for a file to be eligible for cleanup
    ///
    /// # Errors
    ///
    /// Returns an error if scanning fails
    pub fn plan_cleanup(&self, min_age_hours: usize) -> Result<CheckpointCleanupPlan, Error> {
        let scan = self.scan_checkpoints()?;
        
        let cutoff_time = SystemTime::now()
            .checked_sub(Duration::from_secs((min_age_hours as u64) * 3600))
            .ok_or_else(|| Error::invariant("Invalid min_age_hours"))?;
        
        // Only delete orphaned files older than the cutoff time
        let to_delete: Vec<_> = scan.orphaned
            .into_iter()
            .filter(|chunk| chunk.modified_time < cutoff_time)
            .collect();
        
        let space_to_free: u64 = to_delete.iter().map(|c| c.size).sum();
        
        Ok(CheckpointCleanupPlan {
            total_orphaned: to_delete.len(),
            to_delete,
            estimated_space_saved: space_to_free,
        })
    }
    
    /// Execute a cleanup plan
    ///
    /// # Errors
    ///
    /// Returns an error only if the cleanup cannot proceed at all.
    /// Individual file deletion errors are collected in the result.
    pub fn execute_cleanup(&self, plan: &CheckpointCleanupPlan) -> Result<CleanupResult, Error> {
        let mut deleted_count = 0;
        let mut deleted_size = 0u64;
        let mut errors = Vec::new();
        
        for chunk in &plan.to_delete {
            match fs::remove_file(&chunk.path) {
                Ok(()) => {
                    deleted_count += 1;
                    deleted_size += chunk.size;
                }
                Err(e) => {
                    errors.push(CleanupError {
                        item: chunk.path.to_string_lossy().to_string(),
                        error: format!("Failed to remove file: {}", e),
                    });
                }
            }
        }
        
        Ok(CleanupResult {
            operation: "checkpoint_orphan_cleanup".to_string(),
            deleted_count,
            space_saved: deleted_size,
            errors,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    
    fn create_test_dir() -> PathBuf {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("echo-test-checkpoint-{}", timestamp));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }
    
    fn create_metadata_file(dir: &Path, name: &str, shards: &[(&str, &str)]) {
        let path = dir.join(name);
        let mut file = fs::File::create(path).unwrap();
        
        if name == "materialized-checkpoint.json" {
            write!(file, r#"{{
                "version": 2,
                "seq": 100,
                "head": "test",
                "files": {{}},
                "files_snapshot": {{
                    "shards": {{"#).unwrap();
            
            for (i, (shard_id, hash)) in shards.iter().enumerate() {
                if i > 0 {
                    write!(file, ",").unwrap();
                }
                write!(file, r#""{}": "{}""#, shard_id, hash).unwrap();
            }
            
            write!(file, "}}}}}}").unwrap();
        } else if name == "coverage-checkpoint.json" {
            let shards_json: Vec<String> = shards.iter()
                .map(|(id, hash)| format!(r#""{}": "{}""#, id, hash))
                .collect();
            let shards_str = shards_json.join(",");
            
            write!(file, r#"{{
                "version": 2,
                "image": {{}},
                "digest": "test",
                "record_snapshot": {{ "shards": {{{}}} }},
                "state_snapshot": {{ "shards": {{}} }},
                "resource_snapshot": {{ "shards": {{}} }}
            }}"#, shards_str).unwrap();
        }
    }
    
    fn create_chunk_file(dir: &Path, hash: &str) {
        let chunks_dir = dir.join("state/checkpoint-chunks");
        fs::create_dir_all(&chunks_dir).unwrap();
        let path = chunks_dir.join(format!("{}.json", hash));
        fs::write(path, "{}").unwrap();
    }
    
    #[test]
    fn test_checkpoint_manager_new() {
        let dir = create_test_dir();
        let manager = CheckpointManager::new(&dir);
        assert_eq!(manager.storage_root, dir);
        let _ = fs::remove_dir_all(&dir);
    }
    
    #[test]
    fn test_scan_checkpoints_empty_directory() {
        let dir = create_test_dir();
        let manager = CheckpointManager::new(&dir);
        
        let result = manager.scan_checkpoints().unwrap();
        assert_eq!(result.active_count, 0);
        assert_eq!(result.orphaned.len(), 0);
        
        let _ = fs::remove_dir_all(&dir);
    }
    
    #[test]
    fn test_scan_checkpoints_all_active() {
        let dir = create_test_dir();
        fs::create_dir_all(dir.join("state")).unwrap();
        
        // Only create materialized checkpoint
        create_metadata_file(&dir.join("state"), "materialized-checkpoint.json", &[
            ("00", "hash1"),
            ("01", "hash2"),
        ]);
        
        create_chunk_file(&dir, "hash1");
        create_chunk_file(&dir, "hash2");
        
        let manager = CheckpointManager::new(&dir);
        let result = manager.scan_checkpoints().unwrap();
        
        // Should have 2 active shards from materialized checkpoint
        assert_eq!(result.active_count, 2);
        // Both chunks are active, so no orphans
        assert_eq!(result.orphaned.len(), 0);
        
        let _ = fs::remove_dir_all(&dir);
    }
    
    #[test]
    fn test_scan_checkpoints_with_orphaned() {
        let dir = create_test_dir();
        fs::create_dir_all(dir.join("state")).unwrap();
        
        // Only create materialized checkpoint with one active hash
        create_metadata_file(&dir.join("state"), "materialized-checkpoint.json", &[
            ("00", "active_hash"),
        ]);
        
        create_chunk_file(&dir, "active_hash");
        create_chunk_file(&dir, "orphan_hash");
        
        let manager = CheckpointManager::new(&dir);
        let result = manager.scan_checkpoints().unwrap();
        
        assert_eq!(result.active_count, 1);
        assert_eq!(result.orphaned.len(), 1);
        assert_eq!(result.orphaned[0].hash, "orphan_hash");
        
        let _ = fs::remove_dir_all(&dir);
    }
    
    #[test]
    fn test_plan_cleanup_respects_age() {
        let dir = create_test_dir();
        fs::create_dir_all(dir.join("state")).unwrap();
        
        // Create empty metadata (no active shards)
        create_metadata_file(&dir.join("state"), "materialized-checkpoint.json", &[]);
        
        // Create an orphaned chunk
        create_chunk_file(&dir, "old_orphan");
        
        // Sleep to ensure file age
        std::thread::sleep(Duration::from_secs(2));
        
        let manager = CheckpointManager::new(&dir);
        
        // Plan with min_age_hours = 0 (should include the file since it's > 0 hours old)
        let plan = manager.plan_cleanup(0).unwrap();
        assert_eq!(plan.to_delete.len(), 1);
        
        // Plan with min_age_hours = 1000 (should exclude the file since it's not that old)
        let plan = manager.plan_cleanup(1000).unwrap();
        assert_eq!(plan.to_delete.len(), 0);
        
        let _ = fs::remove_dir_all(&dir);
    }
}
