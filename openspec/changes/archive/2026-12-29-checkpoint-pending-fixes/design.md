# Design: Checkpoint and Pending Maintenance Fixes

## 概述

修复自动维护中 Checkpoint 和 Pending 的问题：

1. **Checkpoint 清理未生效**：当前清理逻辑假设 checkpoint 文件使用 `checkpoint-{id}-chunk-{n}` 命名，但实际使用哈希命名的分片存储
2. **Pending 堆积严重**：6,371 个 pending（25MB），只有诊断没有清理机制

## 核心发现

### Checkpoint 实际结构

Echo 的 checkpoint 系统使用**分片存储**（sharded storage），不是按 ID 分组的快照：

1. **元数据文件**指向当前活跃的 shards：
   - `state/materialized-checkpoint.json`: `files_snapshot.shards`
   - `state/coverage-checkpoint.json`: `record_snapshot.shards`, `state_snapshot.shards`, `resource_snapshot.shards`

2. **Chunk 文件**存储实际数据：
   - 位置：`state/checkpoint-chunks/`
   - 命名：`{sha256-hash}.json`
   - 内容：shard 的实际数据

3. **版本管理**：
   - 当 shard 内容变化时，生成新哈希，创建新文件
   - 元数据更新引用新哈希
   - 旧文件成为**孤立文件**（orphaned chunks）

**示例**：
```
materialized-checkpoint.json:
  files_snapshot.shards:
    "00": "c5ac0a1ac...059eb0"  # 当前引用
    
checkpoint-chunks/:
  c5ac0a1ac...059eb0.json  # 活跃文件
  f5f79a36d...197a.json    # 孤立文件（旧版本）
```

**当前状态**（2024-12-29）：
- 活跃 shards: 813 个
- 总文件: 947 个
- 孤立文件: 134 个（2MB）
- 总大小: 78MB（正常范围）

## Phase 1: Checkpoint 孤立文件清理

### 1.1 数据结构

```rust
// crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs

/// Checkpoint 元数据（materialized-checkpoint.json）
#[derive(Debug, Deserialize)]
struct MaterializedCheckpoint {
    version: u32,
    seq: u64,
    head: String,
    files: HashMap<String, serde_json::Value>,
    files_snapshot: Option<FilesSnapshot>,
}

#[derive(Debug, Deserialize)]
struct FilesSnapshot {
    shards: HashMap<String, String>,  // shard_id -> hash
}

/// Coverage checkpoint 元数据（coverage-checkpoint.json）
#[derive(Debug, Deserialize)]
struct CoverageCheckpoint {
    version: u32,
    image: serde_json::Value,
    digest: String,
    record_snapshot: ShardSnapshot,
    state_snapshot: ShardSnapshot,
    resource_snapshot: ShardSnapshot,
}

#[derive(Debug, Deserialize)]
struct ShardSnapshot {
    shards: HashMap<String, String>,  // shard_id -> hash
}

/// Chunk 文件信息
#[derive(Debug, Clone)]
pub struct ChunkFile {
    /// 文件的 SHA256 哈希（也是文件名）
    pub hash: String,
    
    /// 文件路径
    pub path: PathBuf,
    
    /// 文件大小
    pub size: u64,
    
    /// 修改时间
    pub modified_time: SystemTime,
}

/// 扫描结果
#[derive(Debug)]
pub struct CheckpointScanResult {
    /// 活跃 shard 数量
    pub active_count: usize,
    
    /// 孤立的 chunk 文件
    pub orphaned: Vec<ChunkFile>,
}
```

### 1.2 核心逻辑

```rust
// crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs

pub struct CheckpointManager {
    storage_root: PathBuf,
}

impl CheckpointManager {
    pub fn new(storage_root: &Path) -> Self {
        Self {
            storage_root: storage_root.to_path_buf(),
        }
    }
    
    /// 扫描并识别活跃和孤立的 checkpoint chunks
    pub fn scan_checkpoints(&self) -> Result<CheckpointScanResult, Error> {
        // 1. 收集所有活跃 shard 哈希
        let active_shards = self.collect_active_shards()?;
        
        // 2. 扫描所有 chunk 文件
        let chunks_dir = self.storage_root.join("state/checkpoint-chunks");
        if !chunks_dir.exists() {
            return Ok(CheckpointScanResult {
                active_count: active_shards.len(),
                orphaned: Vec::new(),
            });
        }
        
        // 3. 识别孤立文件
        let mut orphaned = Vec::new();
        for entry in fs::read_dir(&chunks_dir)? {
            let entry = entry?;
            let path = entry.path();
            
            if !path.is_file() || !path.extension().map_or(false, |e| e == "json") {
                continue;
            }
            
            let filename = path.file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(|| Error::invariant("Invalid chunk filename"))?;
            
            // 如果文件哈希不在活跃 shards 中，就是孤立文件
            if !active_shards.contains(filename) {
                let metadata = entry.metadata()?;
                orphaned.push(ChunkFile {
                    hash: filename.to_string(),
                    path: path.clone(),
                    size: metadata.len(),
                    modified_time: metadata.modified()?,
                });
            }
        }
        
        Ok(CheckpointScanResult {
            active_count: active_shards.len(),
            orphaned,
        })
    }
    
    /// 收集所有元数据文件中引用的 shard 哈希
    fn collect_active_shards(&self) -> Result<HashSet<String>, Error> {
        let mut active = HashSet::new();
        
        // 读取 materialized-checkpoint.json
        let mat_path = self.storage_root.join("state/materialized-checkpoint.json");
        if mat_path.exists() {
            let file = fs::File::open(&mat_path)?;
            let mat: MaterializedCheckpoint = serde_json::from_reader(file)
                .map_err(|e| Error::invariant(format!("Failed to parse materialized checkpoint: {}", e)))?;
            
            if let Some(files_snapshot) = mat.files_snapshot {
                active.extend(files_snapshot.shards.into_values());
            }
        }
        
        // 读取 coverage-checkpoint.json
        let cov_path = self.storage_root.join("state/coverage-checkpoint.json");
        if cov_path.exists() {
            let file = fs::File::open(&cov_path)?;
            let cov: CoverageCheckpoint = serde_json::from_reader(file)
                .map_err(|e| Error::invariant(format!("Failed to parse coverage checkpoint: {}", e)))?;
            
            active.extend(cov.record_snapshot.shards.into_values());
            active.extend(cov.state_snapshot.shards.into_values());
            active.extend(cov.resource_snapshot.shards.into_values());
        }
        
        Ok(active)
    }
    
    /// 生成清理计划
    pub fn plan_cleanup(&self, min_age_hours: u64) -> Result<CheckpointCleanupPlan, Error> {
        let scan = self.scan_checkpoints()?;
        
        let cutoff_time = SystemTime::now()
            .checked_sub(Duration::from_secs(min_age_hours * 3600))
            .ok_or_else(|| Error::invariant("Invalid min_age_hours"))?;
        
        // 只删除超过最小年龄的孤立文件
        let to_delete: Vec<_> = scan.orphaned
            .into_iter()
            .filter(|chunk| chunk.modified_time < cutoff_time)
            .collect();
        
        let space_to_free: u64 = to_delete.iter().map(|c| c.size).sum();
        
        Ok(CheckpointCleanupPlan {
            total_orphaned: scan.orphaned.len(),
            to_delete,
            estimated_space_saved: space_to_free,
        })
    }
    
    /// 执行清理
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
                        path: chunk.path.to_string_lossy().to_string(),
                        error: e.to_string(),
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

#[derive(Debug)]
pub struct CheckpointCleanupPlan {
    pub total_orphaned: usize,
    pub to_delete: Vec<ChunkFile>,
    pub estimated_space_saved: u64,
}

impl CheckpointCleanupPlan {
    pub fn has_work(&self) -> bool {
        !self.to_delete.is_empty()
    }
}
```

### 1.3 配置

```rust
// crates/echo-core/src/domain/library/maintenance_config.rs

pub struct MaintenanceConfig {
    // 现有字段...
    
    /// 孤立 checkpoint chunks 保留的最小小时数（默认 24）
    /// 低于此年龄的孤立文件不会被删除，以防止误删正在创建的文件
    #[serde(default = "default_checkpoint_orphan_min_age_hours")]
    pub checkpoint_orphan_min_age_hours: u32,
}

fn default_checkpoint_orphan_min_age_hours() -> u32 {
    24
}

impl MaintenanceConfig {
    pub fn validate(&self) -> Result<(), Error> {
        // 现有验证...
        
        if self.checkpoint_orphan_min_age_hours < 1 {
            return Err(Error::validation(
                ValidationSubject::Other,
                "checkpoint_orphan_min_age_hours",
                "must be at least 1",
            ));
        }
        
        Ok(())
    }
}
```

### 1.4 集成到 MaintenanceService

```rust
// crates/echo-core/src/application/maintenance.rs

impl MaintenanceService {
    fn cleanup_checkpoints(&self) -> Result<CleanupResult, Error> {
        let manager = CheckpointManager::new(self.storage_root);
        
        // 生成清理计划
        let min_age_hours = u64::from(self.config.checkpoint_orphan_min_age_hours);
        let plan = manager.plan_cleanup(min_age_hours)?;
        
        // 如果没有工作，返回空结果
        if !plan.has_work() {
            return Ok(CleanupResult::empty("checkpoint_orphan_cleanup"));
        }
        
        // 执行清理
        manager.execute_cleanup(&plan)
    }
}
```

## Phase 2: Pending 自动清理（可选）

### 2.1 配置

```rust
// crates/echo-core/src/domain/library/maintenance_config.rs

pub struct MaintenanceConfig {
    // 现有字段...
    
    /// 是否自动删除超时的 pending mutations（默认 false）
    #[serde(default)]
    pub auto_cleanup_timeout_pending: bool,
    
    /// Pending 超时后自动删除的天数（默认 90，必须 >= 60）
    #[serde(default = "default_pending_auto_cleanup_days")]
    pub pending_auto_cleanup_days: u32,
}

fn default_pending_auto_cleanup_days() -> u32 {
    90
}

impl MaintenanceConfig {
    pub fn validate(&self) -> Result<(), Error> {
        // 现有验证...
        
        if self.auto_cleanup_timeout_pending && self.pending_auto_cleanup_days < 60 {
            return Err(Error::validation(
                ValidationSubject::Other,
                "pending_auto_cleanup_days",
                "must be at least 60 when auto_cleanup_timeout_pending is enabled",
            ));
        }
        
        Ok(())
    }
}
```

### 2.2 Pending Cleaner

```rust
// crates/echo-core/src/domain/object_store/cleanup/pending.rs

pub struct PendingCleaner {
    storage_root: PathBuf,
    config: MaintenanceConfig,
}

impl PendingCleaner {
    pub fn new(storage_root: &Path, config: &MaintenanceConfig) -> Self {
        Self {
            storage_root: storage_root.to_path_buf(),
            config: config.clone(),
        }
    }
    
    /// 生成超时 pending 的清理计划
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
        
        // 递归扫描 pending 目录
        for entry in WalkDir::new(&pending_dir).into_iter().filter_map(|e| e.ok()) {
            if !entry.file_type().is_file() {
                continue;
            }
            
            let path = entry.path();
            let metadata = entry.metadata()?;
            let modified_time = metadata.modified()?;
            
            // 只删除超过保留期的文件
            if modified_time < cutoff_time {
                to_delete.push(path.to_path_buf());
                total_size += metadata.len();
            }
        }
        
        Ok(PendingCleanupPlan {
            to_delete,
            estimated_space_saved: total_size,
        })
    }
    
    /// 执行清理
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
                    errors.push(CleanupError {
                        path: path.to_string_lossy().to_string(),
                        error: e.to_string(),
                    });
                }
            }
        }
        
        // 清理空目录
        let _ = self.cleanup_empty_directories(&self.storage_root.join("state/pending"));
        
        Ok(CleanupResult {
            operation: "pending_timeout_cleanup".to_string(),
            deleted_count,
            space_saved: deleted_size,
            errors,
        })
    }
    
    fn cleanup_empty_directories(&self, dir: &Path) -> Result<(), Error> {
        // 递归删除空目录
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                self.cleanup_empty_directories(&path)?;
                // 尝试删除（如果为空）
                let _ = fs::remove_dir(&path);
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct PendingCleanupPlan {
    pub to_delete: Vec<PathBuf>,
    pub estimated_space_saved: u64,
}

impl PendingCleanupPlan {
    pub fn empty() -> Self {
        Self {
            to_delete: Vec::new(),
            estimated_space_saved: 0,
        }
    }
    
    pub fn has_work(&self) -> bool {
        !self.to_delete.is_empty()
    }
}
```

### 2.3 集成

```rust
// crates/echo-core/src/application/maintenance.rs

impl MaintenanceService {
    pub fn run_maintenance(&self) -> Result<MaintenanceReport, Error> {
        // 现有逻辑...
        
        // Phase 2: Tombstone cleanup
        // ...
        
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
        
        // 其余逻辑...
    }
    
    fn diagnose_and_cleanup_pending(&self) -> Result<(PendingDiagnosticsResult, Option<CleanupResult>), Error> {
        // 1. 先运行诊断
        let diagnostics = self.diagnose_pending()?;
        
        // 2. 如果启用了自动清理
        let cleanup = if self.config.auto_cleanup_timeout_pending {
            let cleaner = PendingCleaner::new(self.storage_root, self.config);
            let plan = cleaner.plan_cleanup()?;
            if plan.has_work() {
                Some(cleaner.execute_cleanup(&plan)?)
            } else {
                None
            }
        } else {
            None
        };
        
        Ok((diagnostics, cleanup))
    }
}
```

### 2.4 报告更新

```rust
// crates/echo-core/src/domain/library/maintenance_report.rs

pub struct MaintenanceReport {
    // 现有字段...
    
    pub pending_cleanup: Option<CleanupResult>,
}

impl MaintenanceReport {
    pub fn with_pending_cleanup(mut self, cleanup: CleanupResult) -> Self {
        self.pending_cleanup = Some(cleanup);
        self
    }
    
    // 更新 total_space_saved 计算
    pub fn with_duration(mut self, duration_ms: u64) -> Self {
        self.duration_ms = duration_ms;
        
        // 重新计算总节省空间
        self.total_space_saved = self.checkpoint_cleanup.as_ref().map(|c| c.space_saved).unwrap_or(0)
            + self.tombstone_cleanup.as_ref().map(|c| c.space_saved).unwrap_or(0)
            + self.records_optimization.as_ref().map(|c| c.space_saved).unwrap_or(0)
            + self.pending_cleanup.as_ref().map(|c| c.space_saved).unwrap_or(0);
        
        self
    }
}
```

## 测试策略

### Unit Tests

```rust
#[cfg(test)]
mod tests {
    use super::*;
    
    #[test]
    fn test_checkpoint_scan_identifies_orphaned_chunks() {
        // 创建测试目录结构
        // 验证孤立文件识别正确
    }
    
    #[test]
    fn test_checkpoint_cleanup_respects_min_age() {
        // 验证不会删除太新的文件
    }
    
    #[test]
    fn test_pending_cleanup_respects_timeout_threshold() {
        // 验证只删除超时的 pending
    }
}
```

### Integration Tests

```rust
// crates/echo-core/tests/checkpoint_orphan_cleanup_integration.rs

#[tokio::test]
async fn test_checkpoint_orphan_cleanup_full_cycle() {
    // 1. 创建测试音乐库
    // 2. 创建模拟的元数据文件和 chunks
    // 3. 运行维护
    // 4. 验证孤立文件被清理
    // 5. 验证活跃文件保留
}
```

## 文档更新

### docs/maintenance.md

更新 Checkpoints 部分，说明实际的清理逻辑：

```markdown
### Checkpoints

Checkpoint 使用分片存储，每个 shard 的内容哈希作为文件名。

- 当前活跃的 shards 记录在 `materialized-checkpoint.json` 和 `coverage-checkpoint.json`
- 当 shard 内容更新时，会生成新的哈希文件，旧文件成为孤立文件
- 自动维护会清理超过 `checkpoint_orphan_min_age_hours`（默认 24 小时）的孤立文件

**预期效果**：
- 每次清理约 2-5MB 孤立文件
- Checkpoint 总大小保持稳定（60-80MB）
```

### docs/configuration.md

添加新的配置说明：

```markdown
## 维护配置

### checkpoint_orphan_min_age_hours

- **类型**: u32
- **默认值**: 24
- **约束**: >= 1
- **说明**: 孤立 checkpoint chunks 保留的最小小时数。低于此年龄的孤立文件不会被删除。

### auto_cleanup_timeout_pending

- **类型**: bool
- **默认值**: false
- **说明**: 是否自动删除超时的 pending mutations。默认只诊断不删除。

### pending_auto_cleanup_days

- **类型**: u32
- **默认值**: 90
- **约束**: >= 60（当 auto_cleanup_timeout_pending 启用时）
- **说明**: Pending 超时后自动删除的天数。
```

## 预期效果

### Checkpoint 清理
- **立即清理**: 约 18 个文件（2MB），排除最近 24 小时的
- **长期维护**: 每次清理 2-5MB，保持总大小稳定在 60-80MB

### Pending 清理（如果启用）
- **立即清理**: 约 94 个超时文件（约 20MB）
- **长期维护**: 防止 pending 堆积

### 总节省
- Checkpoint: ~2-5MB（持续维护）
- Pending: ~20MB（如果启用自动清理）

## 风险评估

### 低风险
- Checkpoint 清理：只删除不再引用的孤立文件，经过 24 小时缓冲
- 验证：通过元数据文件验证，确保不删除活跃文件

### 中风险
- Pending 清理：默认关闭，需要显式启用
- 阈值：90 天（远超诊断的 30 天），确保只删除确实超时的项

### 缓解措施
- 完整的单元测试和集成测试
- 详细的日志记录
- 配置灵活，可以调整或禁用
