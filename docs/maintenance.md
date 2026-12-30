# 音乐库自动维护

Echo 的自动维护用于限制本地音乐库控制面数据增长，并提供只读的数据质量诊断。维护只处理当前活动音乐库的 `echo/` 目录，不扫描或删除 `media/` 中的音频，也不管理 operations 数据。

## 运行时机与范围

桌面端在启动恢复通过后执行一次维护，之后每小时执行一次。每次维护都会重新读取活动音乐库及其配置，因此切换音乐库后不会继续沿用上一个库的路径或配置。

以下情况不执行清理：

- 没有活动音乐库，或音乐库缺少可读取的 `echo/manifest.json`；
- 启动恢复处于只读状态，或本地活动 admission 已关闭；
- `auto_maintenance_enabled` 为 `false`；
- 配置值未通过校验；
- 前置严格恢复 `recover()` 失败（例如物化索引已损坏）。

维护在独立阻塞线程中运行，退出时停止接收新周期并等待当前周期结束。破坏性阶段（checkpoint 分片回收、tombstone 退休、pending 成对清理）开始前会先做一次严格恢复审计；任一破坏性阶段失败后，后续破坏性阶段立即停止，但仍会执行只读诊断并尝试保存报告。

## 各类数据的处理规则

### 所有物理删除都经 durable commit

维护允许执行的删除（typed tombstone 退休、满足条件的 pending/disposition 成对回收）都会构造 `LibraryBatch`（`origin = recovery`、确定性 `operation_id`），通过 `LibraryDurabilityPort::commit` 和 `commit_then_project` 提交。由 durable 层原子更新磁盘文件、物化索引 `materialized-checkpoint.json` 与 SQLite 投影。Domain 维护模块是纯规则与纯计划，不直接使用 `std::fs`。未列入物化索引的历史文件、legacy 无类型路径 tombstone 不会被删除。

### Checkpoints

Checkpoint 使用内容寻址的分片存储，`echo/state/checkpoint-chunks/` 中的孤儿回收只有一套实现：

- 保护引用来自当前实际存在的两个持久根：`materialized-checkpoint.json`（`files_snapshot`）与 `coverage-checkpoint.json`（`record_snapshot`/`state_snapshot`/`resource_snapshot`）所引用的全部叶分片。
- 只有既不被任一持久根引用、文件名是合法 64 位 blake3 摘要、且文件内容 blake3 等于文件名摘要的 `.json` 分片才会被删除。
- 删除前完成根与受保护叶子的刷盘/校验；遇到未知文件（非本系统临时命名）或摘要损坏的未引用分片时，不删除任何分片并以可诊断错误失败。本系统 `.tmp-<uuid>` 临时文件被跳过保留。
- 登记为合法的非引用分片按实际文件数与字节数计入报告的 `checkpoint_cleanup` 与 `total_space_saved`。
- `checkpoint_orphan_min_age_hours` 仅作为 manifest 配置兼容字段保留（默认 24、`< 1` 仍被校验拒绝），不再控制删除规则或作为第二套规则；`checkpoint_retention_count` 同样仅兼容保留。

### Tombstones

只有同时满足以下条件的 typed tombstone 才会退休：

- tombstone 位于物化索引中且索引摘要等于磁盘文件 blake3 摘要；
- 文件修改时间早于 `tombstone_retention_days`；
- `SyncStateVerifier` 证明同步安全：
  - 无 LAN/对象存储同步：按单机库处理；
  - LAN host：每个当前授权 peer 的 durable applied checkpoint 均覆盖 tombstone 的 `object_version`；
  - LAN replica：持久化 host cursor 覆盖目标版本；
  - 对象存储配置存在、v1 缺少确认元数据、设备水位缺失、绑定不一致或任一设备未覆盖时保留。

计划后磁盘或索引摘要变化时 durable 提交前置条件会拒绝整批，原字节保留并把冲突作为阶段错误暴露。

### Pending mutations

- 默认 `auto_cleanup_timeout_pending = false`：只基于有效状态视图诊断 pending 数量、超时数量与建议，不删除任何文件。
- 年龄只取有效 `FrozenMutation.frozen_at_ms`；`frozen_at_ms == 0`、未来时间或无法证明年龄的 pending 计入总数但不判定超时。
- 显式启用 `auto_cleanup_timeout_pending = true` 时，只有同时满足以下条件的 `Pending` + `PendingDisposition` 配对才会在同一 `LibraryBatch` 中原子移除：两侧具有有效 `StateKey` 且 `namespace`/`author`/`mutation_id`/`body_digest` 精确配对；状态已 `Confirmed` 或 `Rejected`；`frozen_at_ms` 非零且距今超过 `pending_auto_cleanup_days`；存在同 `namespace`/`author`/`mutation_id` 的 `Receipt` 或 `SyncLedger` 结果证明；两侧路径都在物化索引中且摘要匹配。
- 单侧缺失、非终态、无类型键（`key: None`）、`LegacyEvidence` 命名空间、无匹配证明的配对一律保留并报告。每批最多 100 对（200 个状态文件），同一对永不拆批；`pending_cleanup.deleted_count` 按被移除的状态文件个数计（每对计 2）。清理执行后不会遗留半对持久状态。

### Records 数据质量与记录质量审计

当 `optimize_records_quality` 为 `true` 时，维护只做只读审计，不生成任何记录删除或改写提交：

- `is_favorite: false`（包括 `revision == 0`）是真实的未收藏/取消收藏状态，维护不会删除这些 favorite 记录，只在 `records_quality` 中统计总数与显式 false 数量。
- playlist-item 缺失或为 0 的 `added_at` 不会以 HLC 墙钟、文件 mtime 或 `1000` 推断/回填；维护不改写记录字节，只在 `records_quality.missing_added_at` 中报告数量，已有非零值保持不变。
- 孤立引用（缺 song 的 favorites/play-stats、缺 playlist 的 playlist-items）按纯内存有效记录视图检测，只报告不删除；记录路径为库内相对路径，不含本机绝对路径。

## 配置

配置位于音乐库的 `echo/manifest.json` 顶层 `maintenance_config` 字段。旧 manifest 缺少该字段时使用默认值。

```json
{
  "maintenance_config": {
    "auto_maintenance_enabled": true,
    "checkpoint_retention_count": 10,
    "checkpoint_orphan_min_age_hours": 24,
    "tombstone_retention_days": 30,
    "pending_timeout_days": 30,
    "auto_cleanup_timeout_pending": false,
    "pending_auto_cleanup_days": 90,
    "optimize_records_quality": true
  }
}
```

建议先备份 manifest，并在 Echo 退出后编辑。详细约束见 [配置参考](configuration.md)。当前不支持 `ECHO_MAINTENANCE_*` 环境变量覆盖这些值。

## 报告

每次自动维护的报告写入：

```text
<音乐库>/echo/state/cleanup-reports/maintenance-<秒>-<纳秒>.json
```

报告包含各类清理数量、释放字节数、`records_quality`（总数与只读审计计数）、`pending_diagnostics`、`orphan_diagnostics`、各清理结果（如执行）与总耗时。旧报告中的 `records_optimization`/`playlist_timestamp_repairs` 字段已被移除；读取旧报告时忽略未知字段，`records_quality` 缺省为 `None`。日志不写入完整用户文件路径或同步凭据。

原先的只读 `maintenance_diagnostics` Tauri command 与前端桥接类型无消费者，已按代码规范清理；维护报告仍在 `echo/state/cleanup-reports/`。不提供用户可见的维护管理界面，也不提供自动修复孤立记录或手动删除 pending 的入口。

## 一次性索引修复工具

对于已损坏的历史音乐库，提供不进产品运行路径的离线修复 example：

```bash
# 只读预览（默认 dry-run，不写目标库，不创建 write.lock 或备份）
cargo run -p echo-core --example repair_maintenance_index -- --root "<真实音乐库路径>"

# 执行修复（写入前在库外备份；默认真实音乐库路径需要显式确认）
cargo run -p echo-core --example repair_maintenance_index -- \
  --root "<真实音乐库路径>" --apply --allow-real-library [--backup-dir <库外目录>]

# 从备份回滚（重复执行幂等）
cargo run -p echo-core --example repair_maintenance_index -- \
  --root "<真实音乐库路径>" --rollback "<备份目录>" --apply
```

修复工具基于权威 `LibraryReplay`（coverage + 已提交 journal）与旧物化索引重新生成 `materialized-checkpoint.json` 及所需 `files_snapshot` 叶分片：以 replay 规范字节补回缺失物化文件并恢复被原地改写的已提交记录；剔除磁盘缺失且 replay 无来源的悬空索引项；保留未被 replay 覆盖但仍存在的旧索引文件字节并重算摘要；不删除磁盘现存业务/状态文件，不改动 `coverage-checkpoint.json` 或提交链。写前在库外生成含原始 checkpoint、原引用叶分片与待替换文件原始字节的备份并验证摘要后才写入；写入失败或最终严格 `recover()` 验收失败会自动回滚。对 `echo/write.lock` 采用分时串行排他锁，默认拒绝未传 `--allow-real-library` 的真实音乐库路径与缺失 manifest/checkpoint 的目标，dry-run 不创建任何文件。

## 常见问题

### 如何完全停用自动维护？

将 `auto_maintenance_enabled` 改为 `false`。维护线程仍存在，但不会扫描清理，也不会创建新的维护报告。

### 为什么 checkpoints 没有降到保留数量？

Checkpoint 分片不按数量保留，也不按年龄删除。只回收不被任一持久根引用且内容摘要匹配的孤儿分片；遇到未知或损坏证据会全部保留并失败。

### 为什么多设备 tombstones 一直保留？

确认每个在线 peer 已同步，并检查设备授权是否更新。缺少水位、绑定改变、使用对象存储同步、记录缺少确认元数据或不是 typed 路径时，无法证明删除安全，会继续保留。

### 孤立记录会自动清理吗？

不会。孤立记录需要用户确认业务关系后再处理，自动维护只生成诊断。

### 可以直接删除 pending 文件吗？

不建议手动删除。pending 可能代表尚未确认的用户修改。默认维护只诊断不删除；启用 `auto_cleanup_timeout_pending` 后也只回收有终态处置、独立回执/账本证明且配对完整的 pending/disposition 对，其余保留。
