# Design

## 架构概览

自动维护功能在现有的 `maintenance` 子系统中实现，作为定期执行的后台任务。核心设计原则：

1. **非侵入式**: 不修改数据格式或同步协议，只清理过期数据
2. **安全优先**: 清理前验证同步状态，确保不影响多设备协同
3. **可配置**: 所有策略参数可配置，支持禁用
4. **可观测**: 生成详细日志和报告，支持审计

**注意**: 本设计不涉及 operations 数据管理，operations 通过配置开关（`lan_sync_enabled`）和临时脚本解决。

## 模块结构

```
crates/echo-core/src/
├── domain/
│   ├── library/
│   │   ├── mod.rs                    # 添加配置参数
│   │   └── maintenance_config.rs     # 新增：维护配置
│   └── object_store/
│       ├── maintenance.rs            # 扩展：添加维护入口
│       ├── cleanup/                  # 新增：清理逻辑模块
│       │   ├── mod.rs
│       │   ├── checkpoints.rs        # Checkpoint 管理
│       │   ├── tombstones.rs         # Tombstones 清理
│       │   ├── pending.rs            # Pending 诊断
│       │   ├── records.rs            # Records 优化
│       │   └── verify.rs             # 同步状态验证
│       └── diagnostics/              # 新增：诊断工具
│           ├── mod.rs
│           ├── orphan_detector.rs    # 孤立记录检测
│           └── health_check.rs       # 数据健康检查
├── application/
│   └── object_store/
│       └── maintenance_service.rs    # 扩展：调度维护任务
└── infrastructure/
    └── filesystem/
        └── maintenance_logger.rs     # 新增：维护日志

crates/echo-desktop/src/
└── runtime/
    └── services/
        └── maintenance_diagnostics.rs # 新增：桌面端诊断接口
```

## 核心组件设计

### 1. Maintenance Configuration

```rust
// crates/echo-core/src/domain/library/maintenance_config.rs

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaintenanceConfig {
    /// 是否启用自动维护（默认 true）
    pub auto_maintenance_enabled: bool,
    
    /// Checkpoint 保留数量（默认 10 个）
    pub checkpoint_retention_count: u32,
    
    /// Tombstone 保留天数（默认 30 天）
    pub tombstone_retention_days: u32,
    
    /// Pending 超时天数（默认 30 天）
    pub pending_timeout_days: u32,
    
    /// 是否优化 records 数据质量（默认 true）
    pub optimize_records_quality: bool,
}

impl Default for MaintenanceConfig {
    fn default() -> Self {
        Self {
            auto_maintenance_enabled: true,
            checkpoint_retention_count: 10,
            tombstone_retention_days: 30,
            pending_timeout_days: 30,
            optimize_records_quality: true,
        }
    }
}

impl MaintenanceConfig {
    /// 验证配置有效性
    pub fn validate(&self) -> Result<(), Error> {
        if self.checkpoint_retention_count < 3 {
            return Err(Error::validation(
                "checkpoint_retention_count must be at least 3"
            ));
        }
        
        if self.tombstone_retention_days < 7 {
            return Err(Error::validation(
                "tombstone_retention_days must be at least 7"
            ));
        }
        
        if self.pending_timeout_days < 7 {
            return Err(Error::validation(
                "pending_timeout_days must be at least 7"
            ));
        }
        
        Ok(())
    }
}
```

### 2. Checkpoint Manager

```rust
// crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs

pub struct CheckpointManager<'a> {
    storage_root: &'a Path,
    config: &'a MaintenanceConfig,
}

#[derive(Debug)]
pub struct Checkpoint {
    /// Checkpoint 标识符（通常是时间戳或序列号）
    pub id: String,
    
    /// 创建时间
    pub created_at: SystemTime,
    
    /// 包含的 chunk 文件列表
    pub chunks: Vec<PathBuf>,
    
    /// 是否完整（所有 chunks 都存在）
    pub is_complete: bool,
    
    /// 总大小
    pub total_size: u64,
}

impl<'a> CheckpointManager<'a> {
    /// 扫描并识别所有 checkpoints
    pub fn scan_checkpoints(&self) -> Result<Vec<Checkpoint>> {
        let chunks_dir = self.storage_root.join("state/checkpoint-chunks");
        
        // 扫描目录，按 checkpoint ID 分组
        let mut checkpoints_map: HashMap<String, Vec<PathBuf>> = HashMap::new();
        
        for entry in WalkDir::new(&chunks_dir) {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            
            let path = entry.path();
            if let Some(checkpoint_id) = self.extract_checkpoint_id(path) {
                checkpoints_map
                    .entry(checkpoint_id)
                    .or_insert_with(Vec::new)
                    .push(path.to_path_buf());
            }
        }
        
        // 构建 Checkpoint 对象
        let mut checkpoints = Vec::new();
        for (id, chunks) in checkpoints_map {
            let created_at = self.get_checkpoint_time(&chunks)?;
            let is_complete = self.verify_completeness(&chunks)?;
            let total_size = self.calculate_size(&chunks)?;
            
            checkpoints.push(Checkpoint {
                id,
                created_at,
                chunks,
                is_complete,
                total_size,
            });
        }
        
        // 按创建时间排序（最新的在前）
        checkpoints.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        
        Ok(checkpoints)
    }
    
    /// 生成清理计划
    pub fn plan_cleanup(&self) -> Result<CheckpointCleanupPlan> {
        let checkpoints = self.scan_checkpoints()?;
        
        let retention_count = self.config.checkpoint_retention_count as usize;
        
        // 只保留前 N 个完整的 checkpoints
        let mut to_retain = Vec::new();
        let mut to_delete = Vec::new();
        
        let mut complete_count = 0;
        
        for checkpoint in checkpoints {
            if checkpoint.is_complete {
                if complete_count < retention_count {
                    to_retain.push(checkpoint);
                    complete_count += 1;
                } else {
                    to_delete.push(checkpoint);
                }
            } else {
                // 不完整的 checkpoint 无法证明可安全删除，必须保留
                to_retain.push(checkpoint);
            }
        }
        
        let space_to_free: u64 = to_delete.iter()
            .map(|c| c.total_size)
            .sum();
        
        Ok(CheckpointCleanupPlan {
            total_checkpoints: to_retain.len() + to_delete.len(),
            to_retain,
            to_delete,
            estimated_space_saved: space_to_free,
        })
    }
    
    /// 执行清理
    pub fn execute_cleanup(&self, plan: &CheckpointCleanupPlan) -> Result<CleanupReport> {
        let mut deleted_count = 0;
        let mut deleted_size = 0u64;
        let mut errors = Vec::new();
        
        for checkpoint in &plan.to_delete {
            match self.delete_checkpoint(checkpoint) {
                Ok(size) => {
                    deleted_count += 1;
                    deleted_size += size;
                }
                Err(e) => {
                    errors.push((checkpoint.id.clone(), e.to_string()));
                }
            }
        }
        
        Ok(CleanupReport {
            operation: "checkpoint_cleanup".to_string(),
            deleted_count,
            deleted_size,
            errors,
        })
    }
    
    /// 删除一个 checkpoint 的所有 chunks
    fn delete_checkpoint(&self, checkpoint: &Checkpoint) -> Result<u64> {
        let mut total_size = 0u64;
        
        for chunk_path in &checkpoint.chunks {
            if chunk_path.exists() {
                let size = chunk_path.metadata()?.len();
                std::fs::remove_file(chunk_path)?;
                total_size += size;
            }
        }
        
        Ok(total_size)
    }
    
    /// 从文件名提取 checkpoint ID
    fn extract_checkpoint_id(&self, path: &Path) -> Option<String> {
        // 实现根据实际 checkpoint 文件命名规则
        // 例如：checkpoint-123456-chunk-01.bin -> "checkpoint-123456"
        path.file_name()
            .and_then(|n| n.to_str())
            .and_then(|s| {
                s.split('-')
                    .take(2)
                    .collect::<Vec<_>>()
                    .join("-")
                    .into()
            })
    }
    
    /// 验证 checkpoint 完整性
    fn verify_completeness(&self, chunks: &[PathBuf]) -> Result<bool> {
        // 检查所有必需的 chunks 是否都存在
        // 实现取决于 checkpoint 的具体格式
        Ok(chunks.iter().all(|p| p.exists()))
    }
    
    /// 获取 checkpoint 创建时间
    fn get_checkpoint_time(&self, chunks: &[PathBuf]) -> Result<SystemTime> {
        // 使用第一个 chunk 的修改时间
        if let Some(first_chunk) = chunks.first() {
            Ok(first_chunk.metadata()?.modified()?)
        } else {
            Err(Error::validation("Empty checkpoint"))
        }
    }
    
    /// 计算总大小
    fn calculate_size(&self, chunks: &[PathBuf]) -> Result<u64> {
        let mut total = 0u64;
        for chunk in chunks {
            if chunk.exists() {
                total += chunk.metadata()?.len();
            }
        }
        Ok(total)
    }
}

#[derive(Debug)]
pub struct CheckpointCleanupPlan {
    pub total_checkpoints: usize,
    pub to_retain: Vec<Checkpoint>,
    pub to_delete: Vec<Checkpoint>,
    pub estimated_space_saved: u64,
}
```

### 3. Tombstone Cleaner

```rust
// crates/echo-core/src/domain/object_store/cleanup/tombstones.rs

pub struct TombstoneCleaner<'a> {
    storage_root: &'a Path,
    config: &'a MaintenanceConfig,
    verifier: SyncStateVerifier<'a>,
}

impl<'a> TombstoneCleaner<'a> {
    /// 生成 tombstones 清理计划
    pub fn plan(&self) -> Result<TombstoneCleanupPlan> {
        let cutoff_time = SystemTime::now()
            .checked_sub(Duration::from_secs(
                self.config.tombstone_retention_days as u64 * 86400
            ))
            .ok_or_else(|| Error::validation("Invalid retention days"))?;
        
        let tombstones_dir = self.storage_root.join("records/tombstones");
        
        let mut total_count = 0;
        let mut to_delete = Vec::new();
        let mut total_size = 0u64;
        
        for entry in WalkDir::new(&tombstones_dir) {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            
            total_count += 1;
            
            let path = entry.path();
            let modified = entry.metadata()?.modified()?;
            
            // 只删除超过保留期且所有设备都已同步的
            if modified < cutoff_time 
                && self.verifier.is_synced_by_all_devices(path)? 
            {
                to_delete.push(path.to_path_buf());
                total_size += entry.metadata()?.len();
            }
        }
        
        Ok(TombstoneCleanupPlan {
            total_count,
            delete_count: to_delete.len(),
            to_delete,
            estimated_space_saved: total_size,
        })
    }
    
    /// 执行清理
    pub fn execute(&self, plan: &TombstoneCleanupPlan) -> Result<CleanupReport> {
        let mut deleted_count = 0;
        let mut deleted_size = 0u64;
        let mut errors = Vec::new();
        
        for path in &plan.to_delete {
            match self.delete_tombstone(path) {
                Ok(size) => {
                    deleted_count += 1;
                    deleted_size += size;
                }
                Err(e) => {
                    errors.push((
                        path.to_string_lossy().to_string(),
                        e.to_string()
                    ));
                }
            }
        }
        
        Ok(CleanupReport {
            operation: "tombstone_cleanup".to_string(),
            deleted_count,
            deleted_size,
            errors,
        })
    }
    
    fn delete_tombstone(&self, path: &Path) -> Result<u64> {
        let size = path.metadata()?.len();
        std::fs::remove_file(path)?;
        Ok(size)
    }
}

#[derive(Debug)]
pub struct TombstoneCleanupPlan {
    pub total_count: usize,
    pub delete_count: usize,
    pub to_delete: Vec<PathBuf>,
    pub estimated_space_saved: u64,
}
```

### 4. Pending Diagnostics

```rust
// crates/echo-core/src/domain/object_store/cleanup/pending.rs

pub struct PendingDiagnostics<'a> {
    storage_root: &'a Path,
    config: &'a MaintenanceConfig,
}

#[derive(Debug, Serialize)]
pub struct PendingItem {
    pub id: String,
    pub age_days: u64,
    pub payload_summary: String,
    pub possible_cause: PendingCause,
}

#[derive(Debug, Serialize)]
pub enum PendingCause {
    NetworkIssue,
    ConflictUnresolved,
    DeviceOffline,
    Unknown,
}

impl<'a> PendingDiagnostics<'a> {
    /// 扫描并诊断 pending 状态
    pub fn scan(&self) -> Result<PendingDiagnosticReport> {
        let timeout_secs = self.config.pending_timeout_days as u64 * 86400;
        let cutoff_time = SystemTime::now()
            .checked_sub(Duration::from_secs(timeout_secs))
            .unwrap();
        
        let pending_dir = self.storage_root.join("state/pending");
        
        let mut total_count = 0;
        let mut timeout_items = Vec::new();
        
        for entry in WalkDir::new(&pending_dir) {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            
            total_count += 1;
            
            let modified = entry.metadata()?.modified()?;
            
            if modified < cutoff_time {
                // 读取 pending 内容进行诊断
                let content = std::fs::read_to_string(entry.path())?;
                let pending_data: serde_json::Value = 
                    serde_json::from_str(&content)?;
                
                let age_days = SystemTime::now()
                    .duration_since(modified)?
                    .as_secs() / 86400;
                
                timeout_items.push(PendingItem {
                    id: entry.file_name().to_string_lossy().to_string(),
                    age_days,
                    payload_summary: self.summarize_pending(&pending_data),
                    possible_cause: self.diagnose_cause(&pending_data),
                });
            }
        }
        
        Ok(PendingDiagnosticReport {
            total_pending: total_count,
            timeout_count: timeout_items.len(),
            timeout_items,
            recommendations: self.generate_recommendations(&timeout_items),
        })
    }
    
    fn summarize_pending(&self, data: &serde_json::Value) -> String {
        // 提取关键信息摘要
        format!("Pending mutation: {}", 
            data.get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown"))
    }
    
    fn diagnose_cause(&self, data: &serde_json::Value) -> PendingCause {
        // 根据 pending 数据分析可能原因
        // 这里简化处理，实际可以更复杂
        PendingCause::Unknown
    }
    
    fn generate_recommendations(&self, items: &[PendingItem]) -> Vec<String> {
        let mut recs = Vec::new();
        
        if !items.is_empty() {
            recs.push(format!(
                "Found {} pending items older than {} days",
                items.len(),
                self.config.pending_timeout_days
            ));
            
            recs.push(
                "Check network connectivity and sync status".to_string()
            );
            
            if items.len() > 100 {
                recs.push(
                    "Consider manual cleanup of stuck pending items".to_string()
                );
            }
        }
        
        recs
    }
}

#[derive(Debug, Serialize)]
pub struct PendingDiagnosticReport {
    pub total_pending: usize,
    pub timeout_count: usize,
    pub timeout_items: Vec<PendingItem>,
    pub recommendations: Vec<String>,
}
```

### 5. Maintenance Integration

```rust
// crates/echo-core/src/domain/object_store/maintenance.rs

impl Maintenance {
    /// 执行自动维护（在 maintenance 周期中调用）
    pub async fn run_auto_maintenance(&self) -> Result<MaintenanceReport> {
        if !self.config.auto_maintenance_enabled {
            return Ok(MaintenanceReport::skipped());
        }
        
        let mut report = MaintenanceReport::new();
        
        // Phase 1: Checkpoint 管理
        if let Ok(checkpoint_report) = self.cleanup_checkpoints().await {
            report.add_checkpoint_report(checkpoint_report);
        }
        
        // Phase 2: Tombstone 清理
        if let Ok(tombstone_report) = self.cleanup_tombstones().await {
            report.add_tombstone_report(tombstone_report);
        }
        
        // Phase 3: Pending 诊断
        if let Ok(pending_report) = self.diagnose_pending().await {
            report.add_pending_report(pending_report);
        }
        
        // Phase 4: Records 优化（可选）
        if self.config.optimize_records_quality {
            if let Ok(records_report) = self.optimize_records().await {
                report.add_records_report(records_report);
            }
        }
        
        // 保存报告
        self.save_maintenance_report(&report)?;
        
        Ok(report)
    }
    
    async fn cleanup_checkpoints(&self) -> Result<CleanupReport> {
        let manager = CheckpointManager {
            storage_root: &self.storage_root,
            config: &self.config,
        };
        
        let plan = manager.plan_cleanup()?;
        
        if plan.to_delete.is_empty() {
            return Ok(CleanupReport::empty("checkpoint_cleanup"));
        }
        
        manager.execute_cleanup(&plan)
    }
    
    async fn cleanup_tombstones(&self) -> Result<CleanupReport> {
        let cleaner = TombstoneCleaner {
            storage_root: &self.storage_root,
            config: &self.config,
            verifier: SyncStateVerifier::new(&self.storage_root),
        };
        
        let plan = cleaner.plan()?;
        
        if plan.to_delete.is_empty() {
            return Ok(CleanupReport::empty("tombstone_cleanup"));
        }
        
        cleaner.execute(&plan)
    }
    
    async fn diagnose_pending(&self) -> Result<PendingDiagnosticReport> {
        let diagnostics = PendingDiagnostics {
            storage_root: &self.storage_root,
            config: &self.config,
        };
        
        diagnostics.scan()
    }
}

#[derive(Debug)]
pub struct MaintenanceReport {
    pub timestamp: SystemTime,
    pub checkpoint_report: Option<CleanupReport>,
    pub tombstone_report: Option<CleanupReport>,
    pub pending_report: Option<PendingDiagnosticReport>,
    pub records_report: Option<CleanupReport>,
    pub total_space_saved: u64,
}
```

## 配置方式

### 1. JSON 配置文件

```json
{
  "library": {
    "maintenance": {
      "auto_maintenance_enabled": true,
      "checkpoint_retention_count": 10,
      "tombstone_retention_days": 30,
      "pending_timeout_days": 30,
      "optimize_records_quality": true
    }
  }
}
```

### 2. 环境变量

```bash
ECHO_MAINTENANCE_ENABLED=true
ECHO_CHECKPOINT_RETENTION_COUNT=10
ECHO_TOMBSTONE_RETENTION_DAYS=30
ECHO_PENDING_TIMEOUT_DAYS=30
```

## 测试策略

### 单元测试

```rust
#[cfg(test)]
mod tests {
    use super::*;
    
    #[test]
    fn test_checkpoint_scan() {
        // 创建测试 checkpoint 文件
        // 验证扫描正确识别 checkpoints
    }
    
    #[test]
    fn test_checkpoint_cleanup_plan() {
        // 创建 15 个 checkpoints
        // 验证只保留最近 10 个
    }
    
    #[test]
    fn test_tombstone_retention() {
        // 创建不同年龄的 tombstones
        // 验证只删除超过保留期的
    }
    
    #[test]
    fn test_pending_timeout_detection() {
        // 创建不同年龄的 pending 项
        // 验证正确识别超时项
    }
}
```

### 集成测试

```rust
#[tokio::test]
async fn test_maintenance_full_cycle() {
    // 创建测试 library
    // 生成测试数据
    // 运行 maintenance
    // 验证清理结果
    // 验证数据完整性
}

#[tokio::test]
async fn test_multi_device_checkpoint_cleanup() {
    // 多设备场景测试
    // 确保清理不影响其他设备
}
```

## 监控和日志

### 日志格式

```json
{
  "timestamp": "2024-12-29T12:00:00Z",
  "operation": "auto_maintenance",
  "duration_ms": 1234,
  "checkpoint_cleanup": {
    "deleted": 5,
    "space_saved": 50000000
  },
  "tombstone_cleanup": {
    "deleted": 10,
    "space_saved": 50000
  },
  "pending_diagnostics": {
    "total": 100,
    "timeout": 2
  },
  "total_space_saved": 50050000
}
```

### Metrics

- `echo.maintenance.last_run` - 上次维护时间
- `echo.checkpoint.count` - 当前 checkpoint 数量
- `echo.checkpoint.size_bytes` - Checkpoints 总大小
- `echo.tombstone.count` - 当前 tombstone 数量
- `echo.pending.timeout_count` - 超时 pending 数量
- `echo.maintenance.space_saved` - 累计节省空间
