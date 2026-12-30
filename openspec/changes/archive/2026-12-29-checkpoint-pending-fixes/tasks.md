# Tasks

## Phase 1: Checkpoint 孤立文件清理

### 1.1 数据结构和类型定义

- [x] **Task 1.1.1**: 定义 Checkpoint 元数据结构
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 添加: `MaterializedCheckpoint`, `CoverageCheckpoint`, `FilesSnapshot`, `ShardSnapshot`
  - 测试: 反序列化测试，使用实际的元数据文件
  - 预计: 0.5 天

- [x] **Task 1.1.2**: 定义 `ChunkFile` 和 `CheckpointScanResult`
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 添加: `ChunkFile`, `CheckpointScanResult` 结构体
  - 测试: 结构完整性
  - 预计: 0.25 天

- [x] **Task 1.1.3**: 定义 `CheckpointCleanupPlan`
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 添加: `CheckpointCleanupPlan` 结构体和 `has_work()` 方法
  - 测试: 计划验证
  - 预计: 0.25 天

### 1.2 Checkpoint 扫描和识别

- [x] **Task 1.2.1**: 实现 `CheckpointManager::new()`
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 构造函数，存储 `storage_root`
  - 测试: 基本构造
  - 预计: 0.1 天

- [x] **Task 1.2.2**: 实现 `collect_active_shards()`
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 读取 `materialized-checkpoint.json` 和 `coverage-checkpoint.json`，收集所有活跃 shard 哈希
  - 测试: 使用测试数据验证正确性，处理文件不存在的情况
  - 预计: 1 天

- [x] **Task 1.2.3**: 实现 `scan_checkpoints()`
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 扫描 `checkpoint-chunks` 目录，识别所有文件，对比活跃 shards，生成 `CheckpointScanResult`
  - 测试: 多种场景（空目录、全活跃、全孤立、混合）
  - 预计: 1 天

### 1.3 清理计划生成

- [x] **Task 1.3.1**: 实现 `plan_cleanup()`
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 根据 `min_age_hours` 参数，过滤孤立文件，生成清理计划
  - 测试: 验证时间过滤逻辑，边界条件
  - 预计: 0.5 天

- [x] **Task 1.3.2**: 实现 `execute_cleanup()`
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 功能: 执行清理计划，删除文件，收集错误，生成 `CleanupResult`
  - 测试: 成功删除、部分失败、权限错误
  - 预计: 0.5 天

### 1.4 配置更新

- [x] **Task 1.4.1**: 添加 `checkpoint_orphan_min_age_hours` 配置
  - 文件: `crates/echo-core/src/domain/library/maintenance_config.rs`
  - 添加: 新字段，默认值函数，验证逻辑
  - 测试: 配置解析、验证、默认值
  - 预计: 0.25 天

### 1.5 MaintenanceService 集成

- [x] **Task 1.5.1**: 更新 `cleanup_checkpoints()` 方法
  - 文件: `crates/echo-core/src/application/maintenance.rs`
  - 功能: 替换现有逻辑，使用新的 `CheckpointManager`
  - 测试: 集成测试，验证完整流程
  - 预计: 0.5 天

### 1.6 测试

- [x] **Task 1.6.1**: 单元测试
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/checkpoints.rs`
  - 覆盖: 所有方法，边界条件，错误路径
  - 目标: >90% 覆盖率
  - 预计: 1 天

- [x] **Task 1.6.2**: 集成测试
  - 文件: `crates/echo-core/tests/checkpoint_orphan_cleanup_integration.rs`
  - 场景: 完整清理周期，验证功能正常，真实元数据文件测试
  - 预计: 0.5 天

**Phase 1 预计总时间**: ~6.5 天

---

## Phase 2: Pending 自动清理（可选）

### 2.1 配置更新

- [x] **Task 2.1.1**: 添加 Pending 清理配置
  - 文件: `crates/echo-core/src/domain/library/maintenance_config.rs`
  - 添加: `auto_cleanup_timeout_pending`, `pending_auto_cleanup_days`
  - 测试: 配置验证（启用时必须 >= 60 天）
  - 预计: 0.25 天

### 2.2 PendingCleaner 实现

- [x] **Task 2.2.1**: 实现 `PendingCleaner` 结构和构造函数
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/pending.rs`
  - 添加: `PendingCleaner`, `PendingCleanupPlan` 结构
  - 测试: 基本构造
  - 预计: 0.25 天

- [x] **Task 2.2.2**: 实现 `plan_cleanup()`
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/pending.rs`
  - 功能: 扫描 pending 目录，识别超时文件，生成清理计划
  - 测试: 时间过滤，边界条件
  - 预计: 0.5 天

- [x] **Task 2.2.3**: 实现 `execute_cleanup()`
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/pending.rs`
  - 功能: 删除文件，清理空目录，生成 `CleanupResult`
  - 测试: 成功删除、错误处理
  - 预计: 0.5 天

### 2.3 MaintenanceService 集成

- [x] **Task 2.3.1**: 实现 `diagnose_and_cleanup_pending()`
  - 文件: `crates/echo-core/src/application/maintenance.rs`
  - 功能: 先诊断，再根据配置决定是否清理
  - 测试: 配置开关，完整流程
  - 预计: 0.5 天

- [x] **Task 2.3.2**: 更新 `run_maintenance()` 调用
  - 文件: `crates/echo-core/src/application/maintenance.rs`
  - 功能: 替换 `diagnose_pending()` 调用为 `diagnose_and_cleanup_pending()`
  - 测试: 集成测试
  - 预计: 0.25 天

### 2.4 报告更新

- [x] **Task 2.4.1**: 添加 `pending_cleanup` 字段到报告
  - 文件: `crates/echo-core/src/domain/library/maintenance_report.rs`
  - 添加: `pending_cleanup: Option<CleanupResult>` 字段
  - 更新: `with_pending_cleanup()`, `with_duration()` 方法
  - 测试: 报告序列化
  - 预计: 0.25 天

### 2.5 测试

- [x] **Task 2.5.1**: 单元测试
  - 文件: `crates/echo-core/src/domain/object_store/cleanup/pending.rs`
  - 覆盖: 所有方法，配置开关
  - 预计: 0.5 天

- [x] **Task 2.5.2**: 集成测试
  - 文件: `crates/echo-core/tests/pending_cleanup_integration.rs`
  - 场景: 配置启用/禁用，完整清理周期
  - 预计: 0.5 天

**Phase 2 预计总时间**: ~3.5 天

---

## Phase 3: 文档和验证

### 3.1 文档更新

- [x] **Task 3.1.1**: 更新 `docs/maintenance.md`
  - 添加: Checkpoint 实际清理逻辑说明
  - 添加: Pending 自动清理说明（如果 Phase 2 完成）
  - 预计: 0.5 天

- [x] **Task 3.1.2**: 更新 `docs/configuration.md`
  - 添加: 新配置项详细说明
  - 预计: 0.25 天

- [x] **Task 3.1.3**: 更新 API 文档注释
  - 文件: 所有新增和修改的公开 API
  - 确保: 完整的 Rust doc comments
  - 预计: 0.5 天

### 3.2 实际验证

- [x] **Task 3.2.1**: 在测试音乐库验证
  - 验证: Checkpoint 清理正常工作
  - 验证: 配置参数生效
  - 预计: 0.5 天

- [x] **Task 3.2.2**: 在实际音乐库验证（可选）
  - 验证: 功能正常，不影响现有数据
  - 预计: 0.5 天

**Phase 3 预计总时间**: ~2.25 天

---

## 验证命令

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo check --workspace --all-targets
cargo test -p echo-core --lib domain::object_store::cleanup::
cargo test -p echo-core --lib domain::library::maintenance_config::
cargo test -p echo-core --lib domain::library::maintenance_report::
cargo test -p echo-core --lib application::maintenance::
cargo test -p echo-core --lib infrastructure::filesystem::maintenance_logger::
cargo test -p echo-core --test checkpoint_orphan_cleanup_integration --test pending_cleanup_integration
cargo test -p echo-desktop --lib maintenance_worker
```

---

## 总计

| Phase | 描述 | 预计时间 | 优先级 |
|-------|------|---------|--------|
| Phase 1 | Checkpoint 孤立文件清理 | 6.5 天 | P0 |
| Phase 2 | Pending 自动清理 | 3.5 天 | P1（可选）|
| Phase 3 | 文档和验证 | 2.25 天 | P0 |

**总预计时间**: 
- 仅 Phase 1 + Phase 3: ~8.75 天（约 2 周）
- 包含 Phase 2: ~12.25 天（约 2.5 周）

---

## 里程碑

### Milestone 1: Checkpoint 清理可用（Phase 1 完成）
- 时间: 第 7 天
- 交付: Checkpoint 孤立文件自动清理功能
- 验证: 在测试环境清理成功，功能正常

### Milestone 2: Pending 清理可用（Phase 1-2 完成，可选）
- 时间: 第 11 天
- 交付: Pending 自动清理功能（需配置启用）
- 验证: 配置开关有效，清理安全

### Milestone 3: 完整验证和发布（Phase 1-3 完成）
- 时间: 第 13 天（或第 9 天，如果跳过 Phase 2）
- 交付: 完整功能，包含文档
- 验证: 在实际音乐库测试通过

---

## 依赖关系

```
Phase 1 (Checkpoint)
  ↓
Phase 2 (Pending, 可选)
  ↓
Phase 3 (文档和验证)
```

- Phase 1 必须先完成
- Phase 2 可以跳过（pending 清理是可选功能）
- Phase 3 在实现完成后进行

---

## 注意事项

1. **Checkpoint 清理的谨慎性**：
   - 必须验证元数据文件解析正确
   - 必须确保不删除活跃文件
   - 24 小时缓冲时间不能减少

2. **Pending 清理的可选性**：
   - 默认关闭，不影响现有行为
   - 90 天阈值是安全的，不要降低
   - 用户可以根据需要启用

3. **测试优先**：
   - 在修改 MaintenanceService 之前，确保单元测试通过
   - 集成测试使用真实的元数据文件格式
   - 验证清理不影响应用功能

4. **文档完整性**：
   - 解释实际的 checkpoint 结构（分片存储）
   - 明确说明清理逻辑和安全措施
   - 提供配置示例
