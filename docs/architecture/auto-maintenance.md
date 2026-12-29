# 自动维护架构

本文说明 Echo 自动维护的分层、数据流、安全规则、扩展点和验证方式。产品级架构仍以 [DESIGN.md](../DESIGN.md) 为准；本文只展开自动维护子系统。

## 设计边界

自动维护遵守现有依赖方向：

```text
echo-app（组合根）
  → echo-desktop MaintenanceWorker / MaintenanceDiagnostics
    → echo-core application::maintenance
      → echo-core domain::object_store::cleanup
      → echo-core domain::object_store::diagnostics
    → echo-core infrastructure::filesystem::MaintenanceLogger
```

- **Core Domain** 负责 checkpoint 分片识别与孤立清理、tombstone 确认规则、pending 年龄分析与可选清理、records 优化和孤立引用检测，不依赖 Tauri、SQLite、mpv 或 UI。
- **Core Application** 的 `MaintenanceService` 组织单次维护周期，不直接打开数据库或拥有后台线程；`MaintenanceReportSink` 是报告持久化的应用端口。
- **Core Infrastructure** 的 `MaintenanceLogger` 实现 `MaintenanceReportSink` 并负责 JSON 报告持久化；SQLite sync ledger 提供设备确认事实。
- **Desktop Runtime** 的 `MaintenanceWorker` 只负责生命周期、活动库解析、依赖装配和阻塞调度，不复制清理规则。
- **Tauri Shell** 只暴露类型化、只读的诊断 command；本 change 不增加 React 维护界面。

## 配置与组合根

`LibraryManifest` 在 `echo/manifest.json` 中持有 `MaintenanceConfig`。桌面组合根每轮维护都会：

1. 从 `LibraryRepository` 重新读取活动 `LibraryRootId`；
2. 通过 `ControlPlanePort` 读取 manifest；
3. 验证并复制 `MaintenanceConfig`；
4. 用活动库绝对路径解析库内 `echo/` storage root。

因此 root switch 不会使线程持有旧绝对路径。配置缺失时使用 manifest 的 serde 默认值；校验失败发生在任何清理动作之前。

## 调度与生命周期

`MaintenanceWorker` 复用 `TrashFinalizationWorker` 的生命周期模式：

- 启动恢复通过后立即运行一次；
- 之后默认每小时运行；
- 使用独立阻塞线程，不占用 Tauri event loop；
- 每轮持有 `ActivityKind::Maintenance` admission；
- 关闭流程先停止新周期，再等待当前线程；
- `LocalActivity::close()` 后不再开始清理。

调度器在只读 gate 下跳过维护。每轮通过依赖引用访问 `SqliteDatabase` 与 `ObjectStoreVault`，不保存跨周期可变配置。

## 单次维护流程

`MaintenanceService::run_maintenance()` 按固定顺序执行：

1. checkpoint cleanup；
2. tombstone cleanup；
3. pending diagnostics 与可选 pending cleanup；
4. 可选 records optimization：
   - favorites 分析；
   - playlist-item 时间戳修复；
   - 孤立记录诊断；
5. 计算空间回收与耗时；
6. 通过 `MaintenanceReportSink` 由 `MaintenanceLogger` 写入 `echo/state/cleanup-reports/`。

各子步骤使用计划结构表达“分析结果”和“执行结果”，避免执行器重新猜测安全条件。单项分析失败会在该周期停止；报告只记录实际完成的动作。

## Checkpoint 安全

Checkpoint 使用内容寻址的分片存储。`CheckpointManager` 读取 `materialized-checkpoint.json` 的 `files_snapshot.shards` 以及 `coverage-checkpoint.json` 的 `record_snapshot`、`state_snapshot`、`resource_snapshot` 分片哈希，再扫描 `state/checkpoint-chunks/*.json`：

- 被任一 checkpoint 元数据引用的分片是活跃分片，永不删除；
- 未被引用的 `.json` 分片只有修改时间早于 `checkpoint_orphan_min_age_hours`（默认 24 小时）时才进入清理计划；
- 非 `.json` 文件与最近修改的孤立分片保留。

`checkpoint_retention_count` 仅为兼容旧配置保留，当前分片清理不按 checkpoint 数量删除。

## Tombstone 设备确认

`SyncStateVerifier` 有三种显式状态：

- `Standalone`：没有 LAN 或对象存储配置；
- `Unknown`：无法证明安全删除，所有同步 tombstone 保留；
- `Synchronized`：携带 `SyncBinding` 与已知设备的 `DeviceSyncProgress`。

桌面 worker 的证据来源：

| 当前状态 | Verifier | 删除条件 |
| --- | --- | --- |
| 无对象存储配置、无 LAN 配置 | `Standalone` | 超过保留期的 v1/v2 tombstone 可删除 |
| LAN host | `Synchronized` | 每个当前授权 peer 的已验证 applied checkpoint 均覆盖对象版本 |
| LAN replica | `Synchronized` | replica 对 host 的持久化 cursor 覆盖对象版本 |
| 存在对象存储配置 | `Unknown` | 不自动删除 |

主机水位不直接相信数据库中的 sequence。`sync_host_applied_checkpoints` 的报告必须同时满足：

- peer 未撤销且 authorization generation 一致；
- checkpoint digest 与 published commit 或 folded baseline 完全相同；
- checkpoint 位于已验证 contiguous published prefix。

任一设备缺水位、绑定不一致、使用旧 generation、digest 不可验证或对象存储配置存在时，结果折叠为 `Unknown` 或 GENESIS，tombstone 保留。

## Pending 诊断与可选清理

`PendingDiagnostics` 按文件年龄识别超过 `pending_timeout_days` 的 `.json`/`.bin` pending 项目，生成数量、年龄、大小和当前可证明的原因。当前内容诊断无法证明网络、冲突或离线根因时，固定返回 `Unknown`，不会从文件名猜测。

默认只诊断，不删除 pending 数据。当 `auto_cleanup_timeout_pending` 为 `true` 时，`PendingCleaner` 在诊断完成后删除修改时间早于 `pending_auto_cleanup_days`（默认 90 天，启用时最小 60 天）的 pending 文件，并移除因此变空的子目录；最近的文件和非 pending 文件保留。清理结果写入报告的 `pending_cleanup` 字段。

## Records 优化

### Favorites

只有 `revision == 0 && !is_favorite` 的 portable favorite 是冗余记录。执行删除前重新解析文件，确认条件仍成立；已收藏或存在取消收藏历史的记录不会删除。

### Playlist-item 时间戳

缺失 `added_at` 或值为 0 时，优先使用 `hlc.wall_secs * 1000`，溢出时回退文件 mtime。更新前比较完整分析快照；并发修改会中止该条替换。v1/v2 外层格式和 sync metadata 原样保留，写入使用同目录临时文件和 rename。

### 孤立引用

`OrphanDetector` 读取 JSON 中的 UUID 引用，而不使用文件名作为身份：

- favorites → songs；
- play stats → songs；
- playlist items → playlists。

检测结果只报告，不自动删除。

## 健康检查与 IPC

`HealthChecker` 先验证所有 managed record kinds：

- JSON 可解析为 v1 或 v2 document；
- record kind 与目录一致；
- record UUID 与规范文件名一致；
- 格式全部有效时才运行孤立引用分析，避免基于不完整集合误报。

`StorageAnalyzer` 统计 records 各类型、checkpoint chunks 和 pending 的文件数与字节数。`echo-desktop` 把 Core 结果转换为 camelCase DTO；只返回逻辑 root ID 和库内相对路径，不返回绝对路径、sync 凭据或数据库内容。

## 扩展点

新增维护能力应遵守以下边界：

- 新增 Domain 规则放入 `domain/object_store/cleanup/` 或 `diagnostics/`，保持可单测的纯输入输出；
- 新增用例编排由 `application::maintenance::MaintenanceService` 协调；
- 新报告字段使用可选类型，保证旧 JSON 可反序列化；
- 新同步确认必须来自可验证、版本化的持久事实，不以 mtime 猜测；
- 新配置字段加入 `MaintenanceConfig` 并设置保守默认值，不引入环境变量旁路；
- 新 IPC 返回独立 DTO，不直接暴露 Core 记录树或绝对路径；
- 删除动作必须有计划、安全验证和执行前重读，无法证明安全时保留。

## 验证层次

- 单元测试：配置、checkpoint 分片识别与清理、tombstone verifier、pending 诊断与清理、records、健康检查和存储统计；
- 集成测试：临时目录中的完整维护周期、报告持久化、有效数据重复运行不变；
- SQLite 测试：host applied checkpoint 的 binding、digest、prefix、authorization generation 与缺失水位行为；
- IPC 测试：Rust DTO、生成 TypeScript 契约、Tauri command 注册和 root scope；
- 静态门禁：`cargo fmt`、`cargo clippy`、`cargo test` 与 Core/Desktop architecture tests。
