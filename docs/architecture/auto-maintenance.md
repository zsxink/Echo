# 自动维护架构

本文说明 Echo 自动维护的分层、数据流、安全规则与验证方式。产品级架构以 [DESIGN.md](../DESIGN.md) 为准。

## 设计边界

自动维护遵守依赖方向：

```text
echo-app（组合根）
  → echo-desktop MaintenanceWorker
    → echo-core application::maintenance
      → echo-core domain::object_store::cleanup（纯 planner）
      → echo-core domain::object_store::diagnostics（纯分析）
    → echo-core application::ports::{ControlPlanePort, MaintenanceCleanupPort, LibraryProjectionPort}
      → echo-core infrastructure::filesystem / sqlite
    → echo-core infrastructure::filesystem::MaintenanceLogger
```

- **Core Domain** 是纯规则：pending/tombstone 纯 planner、记录质量计数、孤立引用分析，不依赖 `std::fs`、Tauri、SQLite、mpv 或 UI。
- **Core Application** 的 `MaintenanceService` 组织单次维护周期，不直接打开文件或数据库；`MaintenanceReportSink` 负责报告持久化，`MaintenanceCleanupPort`（2 方法：`collect_checkpoint_orphans`、`removal_inventory`）提供受控的 Infrastructure 能力，不扩张已有的 `ControlPlanePort`（15 方法）与 `LibraryDurabilityPort`（6 方法）。
- **Core Infrastructure** 的 `RootControlPlane` 实现 `MaintenanceCleanupPort`；所有物理删除均走 `LibraryBatch` durable commit（`record_removals`/`state_removals`）与物化索引原子发布，SQLite 投影在同一事务中同步移除 `library_recovery_records`。`snapshot::collect` 是 checkpoint 分片孤儿回收唯一实现。
- **Desktop Runtime** 的 `MaintenanceWorker` 只负责生命周期、活动库解析、依赖装配和阻塞调度。
- **Tauri Shell** 不暴露维护诊断 command；死接口按代码规范已移除。

## 配置与组合根

`LibraryManifest` 在 `echo/manifest.json` 中持有 `MaintenanceConfig`。桌面组合根每轮维护都会：

1. 从 `LibraryRepository` 重新读取活动 `LibraryRootId`；
2. 通过 `ControlPlanePort` 读取 manifest；
3. 验证并复制 `MaintenanceConfig`；
4. 将 `root.id()`、`ControlPlanePort`、`MaintenanceCleanupPort`、`LibraryProjectionPort` 与 logger 传入 `MaintenanceService`；路径解析只用于 logger 报告目录。

因此 root switch 不会使线程持有旧绝对路径。配置缺失时使用 serde 默认值；校验失败发生在任何清理动作之前。

## 调度与生命周期

`MaintenanceWorker` 启动恢复通过后立即运行一次，之后默认每小时运行；使用独立阻塞线程，不占用 Tauri event loop。每轮持有 `ActivityKind::Maintenance` admission，关闭流程先停止新周期再等待当前线程。调度器在只读 gate 下跳过维护。

## 单次维护流程

`MaintenanceService::run_maintenance()`：

1. 校验配置与 manifest；`!auto_maintenance_enabled` 直接返回 skipped；
2. 前置严格 `durable.recover(root)`：失败则跳过全部破坏性阶段，仅尝试只读诊断；
3. `manifest.format_version < CURRENT_FORMAT_VERSION`（旧未 journaled 原因）跳过删除与 GC，只出只读报告；
4. 破坏性阶段：
   - Phase 1 `collect_checkpoint_orphans`（排他写锁内严格追平后双根引用图 GC）；
   - Phase 2 tombstone 退休：`removal_inventory` → `plan_tombstone_removals` → 每批 ≤200 项构造 `LibraryBatch` 并 `commit_then_project`；
   - Phase 3 pending 诊断与可选成对回收：`replay_projection(ReadOnly)` → `fold_replay_states` → `PendingDiagnostics::analyze`；启用时 `plan_pending_pair_removals` 每批 ≤100 对（200 个 `StateRemoval`）同一 `LibraryBatch` 提交；
   - 任一破坏性阶段返回错误后停止后续破坏性阶段，但继续只读诊断；
5. Phase 4 只读记录质量与孤立引用审计（`optimize_records_quality`）；
6. 计算耗时/空间回收，通过 `MaintenanceLogger` 写入 `echo/state/cleanup-reports/`；有首个错误时返回该错误。

维护批次 `operation_id` 由稳定哈希（kind + 链头 + 排序后的目标声明）派生，保证同一计划重试复用相同操作身份；`LibraryBatch::validate` 在发布前拒绝重复/重叠移除路径和非法声明。

## Durable 移除协议

`LibraryBatch` 新增可选 `record_removals` 与 `state_removals`（空时省略序列化，无移除批次字节与 digest 不变；旧二进制读取含移除的提交会因 `deny_unknown_fields` 失败关闭）。`RecordRemoval` 与 `StateRemoval` 只携带 typed 身份与期望 blake3 摘要，不携带任意路径；路径由 Domain 纯函数派生。提交前 `durability/removal::verify_preconditions` 核对索引与磁盘现状：索引或磁盘任一方存在时必须等于期望摘要，且至少一方存在。`materialize` 先写 upsert 再幂等 unlink 移除目标并同步目录，然后才发布新物化索引；`changed_paths` 包含移除路径，崩溃后严格恢复跳过旧索引字节检查并按提交顺序重放收敛。覆盖快照 `Contents::merge` 与 SQLite `retained::save` 共用 `prefer_incoming_record` 墓碑优先规则，并用 `fold_replay_records`/`fold_replay_states` 实现路径精确移除。

## Checkpoint 双根 GC

`snapshot::collect` 接收当前实际存在的持久根引用（`materialized-checkpoint.json` 的 `files_snapshot` 与 `coverage-checkpoint.json` 的三个 snapshot 根），先刷盘根与受保护叶，再扫描 `echo/state/checkpoint-chunks/`：

- 被任一持久根引用 → 保护；
- 未引用的合法 `.json`（文件名 = 内容 blake3）→ 删除并统计实际文件数与字节数；
- 损坏未引用分片或未知文件名 → 在删除任何文件前失败；本系统 `<64hex>.tmp-<uuid>` 临时文件跳过保留；
- 仅操作 `checkpoint-chunks/`，不扫描 `state/pending` 或 `records/`。

`checkpoint_orphan_min_age_hours` 仅兼容保留，不驱动删除规则。

## Tombstone 设备确认

`SyncStateVerifier` 有三种状态：`Standalone`（无 LAN/对象存储配置）、`Unknown`（证据不足保留）、`Synchronized`（`SyncBinding` + 已知设备 `DeviceSyncProgress`）。host 水位通过 `sync_host_applied_checkpoints` 验证 peer 授权代次、checkpoint digest（published commit 或 folded baseline）与 contiguous published prefix；任一设备缺水位、绑定不一致、旧 generation 或对象存储存在时保留。Retiring 仅针对物化索引中摘要与磁盘一致的 typed tombstone，且超过保留期。

## Pending 诊断与成对回收

`PendingDiagnostics::analyze` 只从有效状态视图读取 `Pending` 状态，年龄只取有效 `FrozenMutation.frozen_at_ms`；`frozen_at_ms == 0`、未来时间或不可验证状态不判超时。`plan_pending_pair_removals` 要求两侧有效 `StateKey` 的 `namespace`/`author`/`mutation_id`/`body_digest` 精确配对、处置已 `Confirmed`/`Rejected`、冻结时间超过 `pending_auto_cleanup_days`、同 namespace 的 `Receipt`/`SyncLedger` 结果证明，以及两侧物化索引摘要匹配。单侧、非终态、无类型键、`LegacyEvidence`、无证明的配对一律保留。成对状态在同一 `LibraryBatch` 内提交，批次按对切片不拆对。

## Records 质量审计

`inspect_records_quality` 只统计 favorite 总数与 `is_favorite == false` 数量、playlist-item 总数与 `added_at` 为 `None`/`Some(0)` 数量；不删除显式 false 状态，不推断或改写 `added_at`。`detect_orphans` 是纯内存扫描，输出库内相对路径；favorites/play-stats 缺少 song、playlist-items 缺少 playlist 只报告不删除。旧健康检查/存储统计模块已删除。

## 扩展点

- 新 Domain 规则放入 `domain/object_store/cleanup/` 或 `diagnostics/`，保持纯输入输出且不引用 `std::fs`（`tests/arch.rs` 守卫并带注入自证）；
- 新用例编排由 `MaintenanceService` 协调，通过既有 Port 访问外部能力，不扩张 15/6 方法上限；
- 新删除能力必须表达为 `LibraryBatch` removal 并通过 durable commit；
- 新同步确认必须来自可验证、版本化的持久事实，不以 mtime 猜测；
- 新配置字段使用保守默认值，不引入环境变量旁路。

## 验证层次

- 单元测试：配置、tombstone/pending planner、记录质量与孤立引用、durability removal/merge、snapshot GC；
- 集成测试：真实 `RootControlPlane` + `SqliteDatabase` + 临时目录覆盖 durable 移除、崩溃恢复矩阵、报告持久化与重复运行稳定；
- 修复工具测试：临时损坏库上的 dry-run/apply/rollback、真实库保护、故障注入回滚与重复执行字节幂等；
- 静态门禁：`cargo fmt --all --check`、`cargo clippy`、`cargo test`、`tests/arch.rs`、`pnpm verify:governance` 与 `openspec validate --all --strict`。
