# Proposal

## Why

Echo 音乐库缺少自动维护机制，导致 checkpoints、tombstones、pending 等数据无限堆积。

**核心问题**：除 operations 外的其他数据类型缺乏生命周期管理，会持续累积。

**当前状态**（2024-12-29 实测）：
- `state/checkpoint-chunks/`: 78MB, 968 个文件
  - 累积了所有历史 checkpoints
  - 只需要保留最近 10 个即可
- `state/pending/`: 25MB, 6313 个文件
  - 可能包含长期卡住的 mutations
  - 缺少超时诊断机制
- `records/tombstones/`: 260KB, 65 个（全部 30 天内）
  - 会随时间累积
  - 缺少自动清理
- `records/favorites/`: 1.9MB, 439/484 是 `is_favorite: false`
  - 90.7% 是从未收藏过的记录
  - 数据冗余

**预期增长**（如不实施自动维护）：
- Checkpoint-chunks: 每 90 天 +78MB
- Tombstones: 持续累积
- Pending: 可能堆积异常状态

**影响**：
1. **空间持续增长**：checkpoints 永不清理，以每 90 天 78MB 的速度增长
2. **性能下降**：文件数量持续增加，目录遍历变慢
3. **问题难发现**：长期 pending 的 mutations 无诊断机制
4. **数据冗余**：大量无用的 favorite 记录占用空间

**注意**：Operations 数据的问题通过配置开关（`lan_sync_enabled`）和临时脚本解决，不在本变更范围内。

## What Changes

本变更实现**自动维护机制**，防止非 operations 数据无限堆积。

### Phase 1: Checkpoint 自动管理

**核心改动**:
- 实现 checkpoint 自动管理策略
- 添加配置参数 `checkpoint_retention_count`（默认 10 个）
- 在 checkpoint 创建或 maintenance 周期中自动清理旧 checkpoints
- 确保保留的 checkpoints 完整性

**维护策略**:
1. 识别完整的 checkpoint（所有 chunks 都存在）
2. 按创建时间排序，保留最近 N 个完整 checkpoint（默认 10 个）
3. 自动删除更早的 checkpoint 的所有 chunks
4. 保守策略：只删除确认完整的 checkpoint 之前的数据

**预期效果**:
- **稳定数据大小**: checkpoint-chunks 保持在约 10-15MB（10 个 checkpoints）
- **文件数稳定**: 从 968 个降至约 100-200 个
- **预防堆积**: 每次创建新 checkpoint 时自动清理旧的

### Phase 2: Tombstone 自动清理

**核心改动**:
- 实现 tombstone 自动清理机制
- 添加配置参数 `tombstone_retention_days`（默认 30 天）
- 在 maintenance 周期中自动清理已同步的旧 tombstones
- 确保同步语义正确性

**维护策略**:
1. 保留最近 N 天的所有 tombstones（默认 30 天）
2. 对于更早的 tombstones：
   - 检查所有已知设备是否都已同步
   - 只删除所有设备都已确认的 tombstones
   - 保守策略：宁可多保留，不能误删
3. 自动在后台运行，不需要用户干预

**预期效果**:
- **稳定数据大小**: tombstones 保持在合理范围（约 30 天窗口）
- **预防堆积**: 每天自动清理过期数据
- **保证同步**: 只清理所有设备都已同步的 tombstones

### Phase 3: Pending 超时诊断

**核心改动**:
- 实现 pending mutations 超时检测
- 添加配置参数 `pending_timeout_days`（默认 30 天）
- 在 maintenance 周期中自动扫描并报告异常
- 提供诊断报告和建议

**诊断策略**:
1. 定期扫描 pending 状态超过 N 天的 mutations（默认 30 天）
2. 生成诊断报告：
   - 列出异常的 pending 项
   - 分析可能原因（网络失败、冲突未解决、设备离线等）
   - 提供处理建议
3. 在日志中记录，必要时通知用户

**预期效果**:
- **及时发现问题**: 识别卡住的同步操作
- **防止堆积**: 避免 pending 数据无限累积
- **提升可靠性**: 帮助用户解决同步问题

### Phase 4: Records 数据质量优化（可选）

**核心改动**:
- 优化 favorite 记录：清理从未收藏过的记录
- 修复 playlist-items：推断缺失的 `added_at` 时间戳
- 检测并报告孤立记录

**优化策略**:
1. **Favorite 优化**:
   - 检查 `revision = 0` 且 `is_favorite = false` 的记录
   - 这些记录从未被收藏，可以删除
   - 保留 `revision > 0` 的记录（曾经收藏但后来取消）
   
2. **Playlist-items 时间戳修复**:
   - 对于 `added_at = 0` 的记录
   - 从 `hlc.wall_secs` 推断添加时间
   - 提升数据质量

3. **孤立记录检测**:
   - 检测没有对应 song 的 play-stats、favorites
   - 检测没有对应 playlist 的 playlist-items
   - 生成报告供用户确认

**预期效果**:
- **减少冗余**: 删除约 1.5MB 从未收藏的 favorite 记录
- **数据质量**: 修复时间戳，提升数据一致性
- **清理孤立**: 识别并清理引用不完整的记录

## Capabilities

### New Capabilities

- **Library Auto-Maintenance**: 添加自动维护能力
  - Checkpoint 自动管理
  - Tombstone 自动清理
  - Pending 超时诊断
  - Records 数据质量优化

- **Configuration**: 新增配置项
  - `library.checkpoint_retention_count`（默认 10）
  - `library.tombstone_retention_days`（默认 30）
  - `library.pending_timeout_days`（默认 30）
  - `library.auto_maintenance_enabled`（默认 true）

- **Diagnostics**: 数据健康检查工具
  - Pending 状态诊断
  - 孤立记录检测
  - 存储使用分析

### Modified Capabilities

- **Library Maintenance**: 扩展现有的 maintenance 功能，添加自动维护流程
- **Data Lifecycle**: 为 checkpoints、tombstones、pending 添加生命周期管理

## Impact

### 存储优化

预期节省空间：**约 60-80MB**（主要来自 checkpoint 管理）

| Phase | 目标 | 当前大小 | 预期节省 | 文件数变化 |
|------|------|---------|---------|-----------|
| Phase 1 | Checkpoint 管理 | 78MB | 60-65MB | 968 → ~150 |
| Phase 2 | Tombstone 清理 | 260KB | 持平（防止增长）| 稳定在约 30-50 |
| Phase 3 | Pending 诊断 | 25MB | 识别异常（不直接清理）| - |
| Phase 4 | Records 优化 | 7.8MB | ~1.5MB | -439 (favorites) |

**主要收益**：
- Checkpoint: 60-65MB（立即）
- 防止未来堆积：避免每 90 天 +78MB 的增长
- 数据质量：修复时间戳，清理冗余

### 性能提升

- **文件数减少**: Checkpoint 文件数从 968 降至约 150
- **目录遍历**: 减少 85% 的 checkpoint 文件，提升遍历性能
- **问题发现**: Pending 诊断帮助及时发现同步问题

### 代码改动

**核心模块**:
1. `crates/echo-core/src/domain/library/mod.rs`
   - 添加维护配置参数
   
2. `crates/echo-core/src/domain/object_store/maintenance.rs`
   - 添加 checkpoint 管理逻辑
   - 添加 tombstone 清理逻辑
   - 添加 pending 诊断逻辑
   
3. `crates/echo-core/src/domain/object_store/cleanup/` (新目录)
   - `checkpoints.rs` - Checkpoint 管理
   - `tombstones.rs` - Tombstone 清理
   - `pending.rs` - Pending 诊断
   - `records.rs` - Records 优化
   
4. `crates/echo-core/src/domain/object_store/diagnostics/` (新目录)
   - `orphan_detector.rs` - 孤立记录检测
   - `health_check.rs` - 数据健康检查

**配置文件**:
- 添加新的配置节 `[library.maintenance]`
- 支持 JSON 配置和环境变量

**测试**:
- 单元测试覆盖所有维护逻辑
- 集成测试验证多设备场景下的清理安全性
- 确保清理不影响同步语义

### 风险与缓解

**风险**:
1. **Checkpoint 删除错误**: 删除不完整的 checkpoint 导致无法恢复
2. **Tombstone 过早删除**: 未同步的设备无法收到删除操作
3. **Pending 误判**: 正常的长时间操作被标记为异常

**缓解措施**:
1. **保守策略**: 
   - 只删除确认完整的旧 checkpoints
   - 只删除所有设备都已同步的 tombstones
   - Pending 诊断只报告，不自动删除
2. **配置灵活**: 所有策略都可以通过配置调整或禁用
3. **渐进实施**: 每个 phase 独立验证后再进入下一阶段
4. **详细日志**: 所有维护操作记录到日志，可审计

### 兼容性

- **向后兼容**: 不改变数据格式，只删除过期数据
- **多设备协同**: 维护逻辑考虑所有已知设备的同步状态
- **配置可选**: 所有维护策略都可以通过配置禁用
- **迁移平滑**: 首次启用时生成分析报告，不立即清理

## Non-Goals

本 change 明确**不包含**以下内容：

1. **Operations 管理**: Operations 数据通过配置开关（`lan_sync_enabled`）和临时脚本解决，不在本变更范围
2. **数据库迁移**: 不将文件系统存储迁移到 SQLite
3. **同步协议改进**: 不修改同步协议本身
4. **UI 功能**: 不添加用户可见的维护管理界面（可在后续 change 中添加）
5. **实时清理**: 维护操作在 maintenance 周期中执行，不是实时的

## 实施计划

### Phase 1: Checkpoint 自动管理（优先级最高）
- **预期时间**: 1-2 周
- **预期节省**: 60-65MB
- **验证标准**: 清理后 checkpoints 功能正常，可以正常创建和使用

### Phase 2: Tombstone 自动清理
- **预期时间**: 1 周
- **预期节省**: 防止未来堆积
- **依赖**: Phase 1 完成并验证

### Phase 3: Pending 超时诊断
- **预期时间**: 1 周
- **预期节省**: 识别异常（不直接节省空间）
- **依赖**: 诊断工具框架完成

### Phase 4: Records 数据质量优化
- **预期时间**: 1 周
- **预期节省**: ~1.5MB
- **依赖**: Phase 1-3 验证通过

**总预计时间**: 4-5 周

---

## 参考

- 分析报告: `/tmp/echo-cleanup-20261229/总结报告.md`
- 清理测试: `/tmp/echo-cleanup-20261229/清理执行结果.md`
- 架构讨论: `/tmp/echo-cleanup-20261229/局域网同步架构重新设计.md`
