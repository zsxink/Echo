# Tasks

## Phase 1: Checkpoint 自动管理（优先级：P0）

### 1.1 配置和基础设施
- [x] **Task 1.1.1**: 实现 `MaintenanceConfig` 结构体和默认值
  - 文件: `crates/echo-core/src/domain/library/maintenance_config.rs`
  - 包含: checkpoint_retention_count, tombstone_retention_days, pending_timeout_days 等字段
  - 测试: 配置解析、默认值、验证逻辑
  - 预计: 0.5 天

- [x] **Task 1.1.2**: 扩展 `LibraryManifest` 以支持维护配置
  - 文件: `crates/echo-core/src/domain/library/mod.rs`
  - 添加: `maintenance_config` 字段，配置加载逻辑
  - 测试: 配置序列化/反序列化，向后兼容
  - 预计: 0.5 天

- [x] **Task 1.1.3**: 实现维护日志记录器
  - 文件: `crates/echo-core/src/infrastructure/filesystem/maintenance_logger.rs`
  - 功能: 结构化日志、JSON 报告生成
  - 测试: 日志格式、并发写入
  - 预计: 0.5 天

### 1.2 Checkpoint 扫描和识别
- [x] **Task 1.2.1**: 实现 Checkpoint 数据结构
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: Checkpoint 结构体，包含 id、时间、chunks、完整性等
  - 测试: 结构完整性、序列化
  - 预计: 0.5 天

- [x] **Task 1.2.2**: 实现 checkpoint 文件扫描
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 遍历 checkpoint-chunks 目录，识别所有 checkpoints
  - 测试: 扫描准确性、性能
  - 预计: 1 天

- [x] **Task 1.2.3**: 实现 checkpoint 完整性验证
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 验证 checkpoint 的所有 chunks 是否都存在
  - 测试: 完整/不完整/损坏的 checkpoint
  - 预计: 1 天

- [x] **Task 1.2.4**: 实现 checkpoint 时间排序
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 按创建时间排序，识别最新的 N 个
  - 测试: 排序正确性
  - 预计: 0.5 天

### 1.3 Checkpoint 清理计划
- [x] **Task 1.3.1**: 实现清理计划生成
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 根据配置生成清理计划，标记要删除的 checkpoints
  - 测试: 多种保留策略、边界条件
  - 预计: 1 天

- [x] **Task 1.3.2**: 实现清理计划验证
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 验证清理计划的安全性（至少保留 N 个完整 checkpoint；不完整 checkpoint 一律保留）
  - 测试: 安全性检查、边界情况
  - 预计: 0.5 天

### 1.4 Checkpoint 清理执行
- [x] **Task 1.4.1**: 实现 checkpoint 删除逻辑
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 删除 checkpoint 的所有 chunks，处理错误
  - 测试: 部分失败、权限错误、并发安全
  - 预计: 1 天

- [x] **Task 1.4.2**: 实现清理报告生成
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 统计删除结果、错误、节省空间
  - 测试: 报告准确性
  - 预计: 0.5 天

### 1.5 Maintenance 集成
- [x] **Task 1.5.1**: 扩展 `Maintenance` 添加 checkpoint 清理入口
  - 文件: `crates/echo-core/src/application/maintenance.rs`
  - 功能: `cleanup_checkpoints()` 方法，周期调度
  - 测试: 集成测试、周期触发
  - 预计: 1 天

- [x] **Task 1.5.2**: 实现维护报告持久化
  - 文件: `crates/echo-core/src/application/maintenance.rs`
  - 功能: 保存维护报告到文件
  - 测试: 目录创建、文件权限
  - 预计: 0.5 天

### 1.6 测试和验证
- [x] **Task 1.6.1**: 单元测试覆盖
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 覆盖: 所有清理逻辑、边界条件、错误路径
  - 目标: >90% 覆盖率
  - 预计: 1.5 天

- [x] **Task 1.6.2**: 集成测试
  - 文件: `crates/echo-core/tests/checkpoint_cleanup_integration.rs`
  - 场景: 清理后功能正常、多设备场景
  - 预计: 1 天

- [x] **Task 1.6.3**: 性能测试
  - 文件: `crates/echo-core/tests/checkpoint_performance.rs`
  - 测试: 1000+ checkpoints 的清理性能
  - 预计: 0.5 天

**Phase 1 预计总时间**: ~12 天（约 2.5 周）

---

## Phase 2: Tombstone 自动清理（优先级：P1）

### 2.1 同步状态验证
- [x] **Task 2.1.1**: 实现 `SyncStateVerifier`
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/tombstones.rs`
  - 功能: 检查 tombstone 是否被所有设备同步；缺少确认版本或设备水位时保留（2026-12-29 用户确认）
  - 测试: 单设备/多设备场景
  - 预计: 1 天

- [x] **Task 2.1.2**: 实现设备列表管理
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/tombstones.rs`
  - 功能: 基于已知设备及其确认同步水位判定，不再仅按时间窗口删除
  - 测试: 设备注册/注销
  - 预计: 0.5 天

### 2.2 Tombstone 清理
- [x] **Task 2.2.1**: 实现 tombstone 年龄分析
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/tombstones.rs`
  - 功能: 扫描并分析 tombstone 年龄
  - 测试: 时间计算准确性
  - 预计: 0.5 天

- [x] **Task 2.2.2**: 实现清理计划生成
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/tombstones.rs`
  - 功能: 结合配置和同步状态生成清理计划
  - 测试: 多种场景、边界条件
  - 预计: 1 天

- [x] **Task 2.2.3**: 实现 tombstone 删除
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/tombstones.rs`
  - 功能: 批量删除、错误处理
  - 测试: 同步一致性
  - 预计: 0.5 天

- [x] **Task 2.2.4**: Maintenance 集成
  - 文件: `crates/echo-core/src/application/maintenance.rs`
  - 功能: 添加 `cleanup_tombstones()` 方法
  - 测试: 集成测试
  - 预计: 0.5 天

### 2.3 测试
- [x] **Task 2.3.1**: 单元测试
  - 预计: 1 天

- [x] **Task 2.3.2**: 集成测试
  - 场景: 清理不影响删除操作同步
  - 预计: 1 天

**Phase 2 预计总时间**: ~6 天（约 1 周）

---

## Phase 3: Pending 超时诊断（优先级：P1）

### 3.1 Pending 扫描
- [x] **Task 3.1.1**: 实现 pending 年龄分析
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/pending.rs`
  - 功能: 扫描并统计 pending 时长
  - 测试: 时间计算、统计准确性
  - 预计: 0.5 天

- [x] **Task 3.1.2**: 实现原因诊断
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/pending.rs`
  - 功能: 分析 pending 卡住的可能原因
  - 测试: 各种原因的识别
  - 预计: 1 天

### 3.2 诊断报告
- [x] **Task 3.2.1**: 实现报告生成
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/pending.rs`
  - 功能: 生成结构化诊断报告
  - 测试: 报告完整性
  - 预计: 0.5 天

- [x] **Task 3.2.2**: 实现建议生成
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/pending.rs`
  - 功能: 根据诊断结果生成处理建议
  - 测试: 建议准确性
  - 预计: 0.5 天

- [x] **Task 3.2.3**: Maintenance 集成
  - 文件: `crates/echo-core/src/application/maintenance.rs`
  - 功能: 添加 `diagnose_pending()` 方法
  - 测试: 集成测试
  - 预计: 0.5 天

### 3.3 测试
- [x] **Task 3.3.1**: 单元测试
  - 预计: 0.5 天

- [x] **Task 3.3.2**: 集成测试
  - 场景: 识别卡住的 pending、生成有效建议
  - 预计: 0.5 天

**Phase 3 预计总时间**: ~4 天（约 1 周）

---

## Phase 4: Records 数据质量优化（优先级：P2）

### 4.1 Favorites 优化
- [x] **Task 4.1.1**: 实现 favorites 分析
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/records.rs`
  - 功能: 识别 revision=0 且 is_favorite=false 的记录
  - 测试: 识别准确性
  - 预计: 0.5 天

- [x] **Task 4.1.2**: 实现 favorites 清理
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/records.rs`
  - 功能: 删除从未收藏过的记录
  - 测试: 同步语义正确性
  - 预计: 0.5 天

### 4.2 Playlist-items 时间戳修复
- [x] **Task 4.2.1**: 实现 added_at 推断逻辑
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/records.rs`
  - 功能: 从 HLC 或文件 mtime 推断时间
  - 测试: 推断准确性
  - 预计: 0.5 天

- [x] **Task 4.2.2**: 实现批量时间戳更新
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/records.rs`
  - 功能: 更新 added_at 字段
  - 测试: 更新正确性
  - 预计: 0.5 天

### 4.3 孤立记录检测
- [x] **Task 4.3.1**: 实现孤立记录检测器
  - 文件: `crates/echo-core/src/domain/object_store/diagnostics/orphan_detector.rs`
  - 功能: 检测孤立的 play-stats、favorites、playlist-items
  - 测试: 检测准确性
  - 预计: 1 天

- [x] **Task 4.3.2**: Maintenance 集成
  - 文件: `crates/echo-core/src/domain/object_store/maintenance.rs`
  - 功能: 添加 `optimize_records()` 方法
  - 测试: 集成测试
  - 预计: 0.5 天

### 4.4 测试
- [x] **Task 4.4.1**: 单元测试
  - 预计: 0.5 天

- [x] **Task 4.4.2**: 集成测试
  - 场景: 优化后应用功能正常
  - 预计: 0.5 天

**Phase 4 预计总时间**: ~5 天（约 1 周）

---

## Phase 5: 诊断工具和 UI（优先级：P2）

### 5.1 健康检查工具
- [x] **Task 5.1.1**: 实现数据一致性检查
  - 文件: `crates/echo-core/src/domain/object_store/diagnostics/health_check.rs`
  - 功能: 引用完整性、格式验证
  - 测试: 各种问题的检测
  - 预计: 1 天

- [x] **Task 5.1.2**: 实现存储分析报告
  - 文件: `crates/echo-core/src/domain/object_store/diagnostics/health_check.rs`
  - 功能: 生成存储使用分析报告
  - 测试: 报告准确性
  - 预计: 0.5 天

### 5.2 桌面端集成（可选）
- [x] **Task 5.2.1**: 实现诊断 IPC 接口
  - 文件: `crates/echo-desktop/src/runtime/services/maintenance_diagnostics.rs`
  - 功能: 暴露诊断功能到前端
  - 测试: IPC 通信
  - 预计: 1 天

- [x] **Task 5.2.2**: (可选) 实现前端诊断界面
  - 决策: 遵循 proposal Non-Goal，本 change 不实施；用户已于 2026-12-29 确认。
  - 文件: `apps/desktop/src/features/settings/MaintenanceDiagnostics.tsx`
  - 功能: 显示维护状态、执行手动维护
  - 预计: 2 天（非必需）

**Phase 5 预计总时间**: ~2.5 天（不含前端）

---

## Phase 6: 文档和发布（优先级：P0）

### 6.1 用户文档
- [x] **Task 6.1.1**: 编写自动维护用户指南
  - 文件: `docs/maintenance.md`
  - 内容: 功能说明、配置方法、常见问题
  - 预计: 0.5 天

- [x] **Task 6.1.2**: 更新配置文档
  - 文件: `docs/configuration.md`
  - 内容: 维护配置参数详细说明
  - 预计: 0.5 天

### 6.2 开发者文档
- [x] **Task 6.2.1**: 编写架构文档
  - 文件: `docs/architecture/auto-maintenance.md`
  - 内容: 设计决策、模块结构、扩展点
  - 预计: 1 天

- [x] **Task 6.2.2**: 更新 API 文档
  - 文件: Rust doc comments
  - 内容: 所有公开 API 的文档注释
  - 预计: 0.5 天

### 6.3 发布准备
- [x] **Task 6.3.1**: 更新 CHANGELOG
  - 文件: `CHANGELOG.md`
  - 内容: 新增功能、改进
  - 预计: 0.5 天

- [x] **Task 6.3.2**: 准备发布说明
  - 文件: GitHub Release Notes
  - 内容: 功能亮点、使用说明
  - 预计: 0.5 天

**Phase 6 预计总时间**: ~3.5 天

---

## 总计

| Phase | 描述 | 预计时间 | 优先级 | 预期节省 |
|-------|------|---------|--------|---------|
| Phase 1 | Checkpoint 自动管理 | 2.5 周 | P0 | 60-65MB |
| Phase 2 | Tombstone 自动清理 | 1 周 | P1 | 防止堆积 |
| Phase 3 | Pending 超时诊断 | 1 周 | P1 | 识别异常 |
| Phase 4 | Records 数据质量 | 1 周 | P2 | ~1.5MB |
| Phase 5 | 诊断工具 | 0.5 周 | P2 | - |
| Phase 6 | 文档发布 | 0.5 周 | P0 | - |

**总预计时间**: 6.5 周（约 1.5 个月）

**节省空间总计**: 60-80MB（主要来自 checkpoint 管理）

---

## 里程碑

### Milestone 1: Checkpoint 管理可用 (Phase 1 完成)
- 时间: Week 2.5
- 交付: Checkpoint 自动管理功能，有完整测试和文档
- 验证: 在测试环境清理成功，功能正常

### Milestone 2: 完整自动维护 (Phase 1-3 完成)
- 时间: Week 4.5
- 交付: Checkpoint、Tombstone、Pending 自动维护集成到 maintenance
- 验证: 自动维护在后台运行，不影响主流程

### Milestone 3: 数据质量优化 (Phase 1-4 完成)
- 时间: Week 5.5
- 交付: 所有维护功能完成，数据质量提升
- 验证: 长期运行稳定，存储不再无限增长

### Milestone 4: 正式发布 (Phase 1-6 完成)
- 时间: Week 6.5
- 交付: 包含完整文档的版本发布
- 验证: 用户可自行配置和使用自动维护功能

---

## 依赖关系

```
Phase 1 (Checkpoint)
  ↓
Phase 2 (Tombstone) ← Phase 3 (Pending)
  ↓                       ↓
Phase 4 (Records)
  ↓
Phase 5 (Diagnostics)
  ↓
Phase 6 (Documentation)
```

- Phase 1 是基础，必须先完成
- Phase 2 和 Phase 3 可以并行
- Phase 4 依赖 Phase 1-3 的验证
- Phase 5 可以在任何时候开始
- Phase 6 在所有功能完成后进行

---

## 风险和缓解

### 风险 1: Checkpoint 识别错误导致删除有用数据
- **缓解**: 保守策略，只删除确认完整的旧 checkpoints
- **后备**: 完整的单元测试和集成测试

### 风险 2: Tombstone 过早删除影响同步
- **缓解**: 只删除所有设备都已同步的 tombstones
- **后备**: 配置可调整保留期

### 风险 3: 时间估计不足
- **缓解**: 分阶段交付，每个 phase 可独立发布
- **后备**: 优先完成 Phase 1（最大收益）

### 风险 4: 性能影响用户体验
- **缓解**: 维护在后台低优先级执行
- **后备**: 提供配置禁用自动维护
