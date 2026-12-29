# Proposal: Checkpoint and Pending Maintenance Fixes

## Why

在 `library-storage-optimization` change 实施后，自动维护功能部分生效，但存在两个关键问题：

### 1. Checkpoint 清理未生效

**问题**：
- 预期清理 60-65MB 的旧 checkpoint 数据
- 实际运行时删除了 0 个文件
- 当前有 941 个 checkpoint 文件，占用 78MB

**根本原因**：
- 实际的 checkpoint chunks 使用**哈希命名**（如 `f5f79a36d60c35d8897e5f81ec0c408a10bcb31d7c8e62974b07380291ef197a.json`）
- 每个文件是独立的**媒体清单 chunk**，包含单个音频文件的元数据
- 现有的 `CheckpointManager::extract_checkpoint_id` 假设文件名格式为 `checkpoint-{id}-chunk-{n}.bin`
- 文件命名方式与代码假设不匹配，导致识别失败

**实际文件结构**：
```json
// f5f79a36d60c35d8897e5f81ec0c408a10bcb31d7c8e62974b07380291ef197a.json
{
  "media/黄霄雲/黄霄雲 - 星辰大海.flac": {
    "relative_path": "media/黄霄雲/黄霄雲 - 星辰大海.flac",
    "content_hash": "74a74c40b636cb3cc6275193840a97875c2355e0a0fbc71e6a7c64fc069f65a0",
    "byte_length": 44235828
  }
}
```

**文件年龄分布**（2024-12-29 分析）：
- 最老文件：2024-11-09（50 天前）
- 超过 30 天：43 个文件
- 文件都在 11-09 12:00 批量创建（可能是数据迁移）

### 2. Pending 堆积严重

**问题**：
- 当前有 **6,371 个 pending mutations**，占用 25MB
- 其中 **94 个超过 30 天**（timeout）
- 只有诊断，没有清理机制

**影响**：
- 每次启动都要扫描 6,371 个文件
- 占用不必要的磁盘空间
- 可能影响同步性能
- 超时 pending 可能代表已经失败的操作

**当前行为**：
- `PendingDiagnostics` 只生成报告和建议
- 不会自动删除任何 pending 数据
- 用户无法手动触发清理

## What Changes

### Phase 1: 修复 Checkpoint 识别和清理

#### 1.1 理解实际 Checkpoint 结构

需要先调查：
- Checkpoint chunks 的实际生成逻辑
- 文件命名规则（哈希是如何生成的）
- Checkpoints 的分组方式（如何判断哪些文件属于同一个 checkpoint）
- 完整性验证方式（如何判断 checkpoint 是否完整）

**可能的方案**：
1. **按时间戳分组**：所有在同一时间窗口（如 1 分钟内）创建的文件属于一个 checkpoint
2. **使用元数据文件**：checkpoint 可能有对应的元数据文件（如 `state/materialized-checkpoint.json`）
3. **基于文件数量**：保留最新的 N 个文件，删除更老的
4. **完全不清理**：如果 checkpoint chunks 是增量的，可能不应该删除

#### 1.2 实现正确的识别逻辑

```rust
// crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs

impl CheckpointManager {
    /// 扫描并识别 checkpoint chunks
    /// 
    /// 实际文件使用哈希命名，需要根据以下策略识别：
    /// - 方案 1: 按修改时间分组（同一小时内的文件为一组）
    /// - 方案 2: 读取 materialized-checkpoint.json 确定当前活跃的 chunks
    /// - 方案 3: 保留最新的 N 个文件（按 mtime 排序）
    pub fn scan_checkpoints(&self) -> Result<Vec<Checkpoint>> {
        // 需要根据实际调查结果实现
    }
    
    /// 生成清理计划
    /// 
    /// 策略：
    /// - 如果能识别 checkpoint 分组，保留最近 N 组
    /// - 如果不能分组，保留最新的 N*M 个文件（N=10组，M=平均每组文件数）
    /// - 确保不删除当前正在使用的 chunks
    pub fn plan_cleanup(&self, retention_count: usize) -> Result<CheckpointCleanupPlan> {
        // 需要根据实际调查结果实现
    }
}
```

#### 1.3 添加安全检查

```rust
/// 在删除前验证：
/// 1. 文件不在 materialized-checkpoint.json 或 coverage-checkpoint.json 中引用
/// 2. 文件修改时间确实超过保留期
/// 3. 至少保留最近 24 小时的所有文件（即使超过配置数量）
pub fn is_safe_to_delete(&self, file: &Path) -> Result<bool> {
    // 实现安全检查
}
```

### Phase 2: Pending 自动清理（可选）

#### 2.1 添加配置选项

```rust
// crates/echo-core/src/domain/library/maintenance_config.rs

pub struct MaintenanceConfig {
    // 现有字段...
    
    /// 是否自动删除超时的 pending mutations（默认 false，只诊断）
    pub auto_cleanup_timeout_pending: bool,
    
    /// Pending 超时后自动删除的天数（默认 90，必须 >= 60）
    pub pending_auto_cleanup_days: u32,
}
```

#### 2.2 实现安全清理

```rust
// crates/echo-core/src/domain/object_store/cleanup/pending.rs

impl PendingCleaner {
    /// 生成超时 pending 的清理计划
    /// 
    /// 只清理满足以下条件的 pending：
    /// 1. 超过 auto_cleanup_days（默认 90 天）
    /// 2. 不在最近 24 小时内修改过
    /// 3. 文件可以正常读取（损坏的文件也清理）
    pub fn plan_cleanup(&self) -> Result<PendingCleanupPlan> {
        let cutoff_time = SystemTime::now()
            .checked_sub(Duration::from_secs(
                self.config.pending_auto_cleanup_days as u64 * 86400
            ))?;
        
        // 扫描并标记可清理的文件
    }
    
    /// 执行清理
    pub fn execute_cleanup(&self, plan: &PendingCleanupPlan) -> Result<CleanupReport> {
        // 删除标记的文件
    }
}
```

#### 2.3 Integration

```rust
// crates/echo-core/src/application/maintenance.rs

impl MaintenanceService {
    fn diagnose_and_cleanup_pending(&self) -> Result<(PendingDiagnosticsResult, Option<CleanupReport>)> {
        // 1. 先运行诊断
        let diagnostics = self.diagnose_pending()?;
        
        // 2. 如果启用了自动清理且有超时 pending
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

### Phase 3: 调查和文档

#### 3.1 调查 Checkpoint 实际实现

需要阅读以下代码：
- `crates/echo-core/src/application/object_store/` - checkpoint 生成逻辑
- `crates/echo-core/src/domain/object_store/` - checkpoint 数据结构
- 搜索 "checkpoint-chunks" 和 "materialized-checkpoint" 的所有引用

#### 3.2 更新文档

更新 `docs/maintenance.md`：
- 解释实际的 checkpoint 结构
- 说明清理策略
- 添加 pending 自动清理的配置说明

## Capabilities

### Modified Capabilities

- **Checkpoint Management**: 修复识别逻辑，使其能正确处理哈希命名的文件
- **Pending Management**: 从"只诊断"升级为"可选自动清理"

### New Capabilities

- **Pending Auto-Cleanup**: 新增自动清理超时 pending 的能力（默认关闭）

## Impact

### 预期效果

#### Checkpoint 清理
- **立即收益**：清理 40-60MB 旧 checkpoint 文件
- **长期收益**：checkpoint 数据保持稳定（约 10-20MB）

#### Pending 清理（如果启用）
- **立即收益**：可清理约 20MB 超时 pending（94 个超过 30 天）
- **长期收益**：pending 数量保持在合理范围（< 1000 个）

### 风险与缓解

#### 风险 1: 删除正在使用的 Checkpoint

**缓解**：
- 检查 materialized-checkpoint.json 和 coverage-checkpoint.json
- 保留最近 24 小时的所有文件
- 只删除确认不再使用的文件

#### 风险 2: Pending 误删

**缓解**：
- 默认关闭自动清理
- 超时阈值设为 90 天（远超诊断的 30 天）
- 只在维护周期运行，不是实时删除

### 兼容性

- **向后兼容**：新配置项有默认值，不影响现有行为
- **数据安全**：所有清理都有完整的日志和报告

## Non-Goals

1. **Operations 管理**：继续使用临时脚本处理（不在自动维护范围）
2. **实时清理**：维护在周期中执行，不是实时的
3. **UI 界面**：不添加用户可见的管理界面

## 实施计划

### Milestone 1: Checkpoint 调查（1-2 天）
- 阅读相关代码
- 理解 checkpoint 实际结构
- 确定正确的识别和清理策略

### Milestone 2: Checkpoint 修复（2-3 天）
- 实现正确的识别逻辑
- 实现安全的清理逻辑
- 添加测试

### Milestone 3: Pending 清理（2-3 天，可选）
- 实现自动清理逻辑
- 添加配置选项
- 添加测试

### Milestone 4: 验证和文档（1 天）
- 在实际音乐库测试
- 更新文档
- 准备发布

**总预计时间**：5-9 天

## 参考

- 原始实现：`openspec/changes/archive/2026-12-29-library-storage-optimization/`
- 音乐库路径：`~/Music/音乐库/echo`
- 维护报告：`echo/state/cleanup-reports/maintenance-*.json`
