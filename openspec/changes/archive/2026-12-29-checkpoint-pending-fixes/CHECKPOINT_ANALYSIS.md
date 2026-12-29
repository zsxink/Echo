# Checkpoint 结构分析结果

## 实际结构

### Checkpoint 数据模型

Echo 的 checkpoint 系统使用**分片存储**（sharded storage）：

1. **元数据文件**（指向当前活跃的 shards）：
   - `materialized-checkpoint.json`: 包含 `files_snapshot.shards`（256 个 shards）
   - `coverage-checkpoint.json`: 包含 `record_snapshot.shards`, `state_snapshot.shards`, `resource_snapshot.shards`

2. **Chunk 文件**（实际数据）：
   - 存储在 `state/checkpoint-chunks/`
   - 文件名 = shard 的内容哈希（SHA256）
   - 格式：`{hash}.json`
   - 每个文件包含该 shard 的实际数据

### 分片结构

```
materialized-checkpoint.json:
  files_snapshot:
    shards:
      "00": "c5ac0a1ac53bbda3e0b50aa6ed6a1692035616c918c0d76e7efa004154059eb0"
      "01": "5599b4c3e58f50d6ad43f14c776073921881f7162a174369a9087924326dceee"
      ...
      "ff": "..."

对应文件：
  checkpoint-chunks/c5ac0a1ac53bbda3e0b50aa6ed6a1692035616c918c0d76e7efa004154059eb0.json
  checkpoint-chunks/5599b4c3e58f50d6ad43f14c776073921881f7162a174369a9087924326dceee.json
  ...
```

### 版本管理

当数据更新时：
1. Shard 内容变化
2. 生成新的哈希
3. 创建新的 chunk 文件
4. 更新元数据文件中的哈希引用
5. **旧的 chunk 文件变成孤立文件**（orphaned）

## 当前状态（2024-12-29）

| 项目 | 数量/大小 |
|------|----------|
| 活跃 shards | 813 个 |
| 总 chunk 文件 | 947 个 |
| 孤立文件 | 134 个 |
| 孤立文件大小 | 2 MB |
| 总大小 | 78 MB |

**孤立文件年龄分布**：
- 最近 24 小时：116 个
- 1-7 天：4 个
- 7-30 天：0 个
- 30+ 天：0 个

## 清理策略

### 安全清理规则

**可以删除**：
- 不在 `materialized-checkpoint.json` 的任何 `shards` 中
- 不在 `coverage-checkpoint.json` 的任何 `shards` 中
- 文件年龄 > 24 小时（给予缓冲时间）

**必须保留**：
- 在任何元数据文件的 `shards` 中引用的文件
- 最近 24 小时内创建的文件（可能正在使用）

### 实现方案

```rust
// crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs

pub struct CheckpointManager<'a> {
    storage_root: &'a Path,
}

impl<'a> CheckpointManager<'a> {
    /// 扫描并识别活跃和孤立的 checkpoint chunks
    pub fn scan_checkpoints(&self) -> Result<CheckpointScanResult> {
        // 1. 读取所有元数据文件中的 shard 引用
        let active_shards = self.collect_active_shards()?;
        
        // 2. 扫描 checkpoint-chunks 目录
        let all_chunks = self.scan_chunk_files()?;
        
        // 3. 识别孤立文件
        let orphaned = all_chunks
            .into_iter()
            .filter(|chunk| !active_shards.contains(&chunk.hash))
            .collect();
        
        Ok(CheckpointScanResult {
            active_count: active_shards.len(),
            orphaned,
        })
    }
    
    /// 收集所有元数据文件中引用的 shard 哈希
    fn collect_active_shards(&self) -> Result<HashSet<String>> {
        let mut active = HashSet::new();
        
        // materialized-checkpoint.json
        let mat_path = self.storage_root.join("state/materialized-checkpoint.json");
        if mat_path.exists() {
            let mat: MaterializedCheckpoint = serde_json::from_reader(
                fs::File::open(mat_path)?
            )?;
            if let Some(files_snapshot) = mat.files_snapshot {
                active.extend(files_snapshot.shards.values().cloned());
            }
        }
        
        // coverage-checkpoint.json
        let cov_path = self.storage_root.join("state/coverage-checkpoint.json");
        if cov_path.exists() {
            let cov: CoverageCheckpoint = serde_json::from_reader(
                fs::File::open(cov_path)?
            )?;
            active.extend(cov.record_snapshot.shards.values().cloned());
            active.extend(cov.state_snapshot.shards.values().cloned());
            active.extend(cov.resource_snapshot.shards.values().cloned());
        }
        
        Ok(active)
    }
    
    /// 生成清理计划
    pub fn plan_cleanup(&self, min_age_hours: u64) -> Result<CheckpointCleanupPlan> {
        let scan = self.scan_checkpoints()?;
        
        let cutoff_time = SystemTime::now()
            .checked_sub(Duration::from_secs(min_age_hours * 3600))
            .unwrap();
        
        // 只删除超过最小年龄的孤立文件
        let to_delete: Vec<_> = scan.orphaned
            .into_iter()
            .filter(|chunk| chunk.modified_time < cutoff_time)
            .collect();
        
        let space_to_free = to_delete.iter()
            .map(|c| c.size)
            .sum();
        
        Ok(CheckpointCleanupPlan {
            to_delete,
            estimated_space_saved: space_to_free,
        })
    }
}
```

### 配置参数

```rust
pub struct MaintenanceConfig {
    // 现有字段...
    
    /// 孤立 checkpoint chunks 保留的最小小时数（默认 24）
    /// 低于此年龄的孤立文件不会被删除
    pub checkpoint_orphan_min_age_hours: u32,
}
```

## 预期效果

**立即清理**：
- 当前可清理：134 个文件，2 MB
- 实际清理：约 18 个文件（排除最近 24 小时的）

**长期效果**：
- 每次维护清理 24 小时前的孤立文件
- Checkpoint chunks 保持在合理大小（活跃 shards + 24h 缓冲）
- 预期稳定在：活跃数据 + 10-20% 缓冲 ≈ 60-80 MB

**对比原预期**：
- 原预期：从 78MB 清理到 10-15MB（保留 10 个 checkpoints）
- 实际情况：从 78MB 清理到约 76MB（清理孤立文件）
- **原因**：checkpoint 不是按"个数"保留的，而是持续的分片数据

## 修复任务

1. ✅ **理解 checkpoint 结构** - 完成
2. ⏭️ **实现正确的扫描逻辑**
   - 读取元数据文件
   - 收集活跃 shard 哈希
   - 识别孤立文件
3. ⏭️ **实现安全的清理逻辑**
   - 验证文件不在活跃 shards 中
   - 检查文件年龄
   - 执行删除
4. ⏭️ **添加测试**
5. ⏭️ **更新文档**

## 重要发现

**为什么原设计不正确**：
- 原设计假设：checkpoint 是按"ID"分组的完整快照，可以保留 N 个
- 实际情况：checkpoint 是持续的分片数据，只能清理不再引用的孤立文件
- 预期节省：从 60-65MB 下降到 2-5MB（但这是正常的）

**新的理解**：
- Checkpoint chunks 的 78MB 是**正常大小**，不是堆积
- 清理目标：删除孤立的旧版本文件（2-5MB）
- 长期维护：防止孤立文件堆积（每天清理）
