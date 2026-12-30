# Changelog

本项目按版本记录用户可见变更、重要改进和已知限制。

## 未发布

### 音乐库自动维护

- 新增每份音乐库可配置的自动维护周期：启动恢复后立即执行一次，之后每小时执行一次；所有物理删除（typed tombstone 退休、符合条件的 pending/disposition 成对回收）改为经 `LibraryBatch` durable commit 与物化索引原子发布，不再绕过目录协议直接删除文件。
- 维护 Domain 模块改为零 `std::fs` 的纯 planner/分析器；启动严格恢复失败时维护不会执行任何删除或 GC。
- Checkpoint 分片孤儿回收统一为双根引用图（`materialized-checkpoint.json` + `coverage-checkpoint.json`）与删前 blake3 校验的唯一实现；遇未知文件或损坏分片保留全部并报错；`checkpoint_orphan_min_age_hours` 仅兼容保留，不再驱动删除。
- Tombstone 退休要求超过保留期、位于物化索引且索引与磁盘摘要一致，并由 `SyncStateVerifier` 证明同步安全（保留原 30 天与全设备确认策略）。
- Pending 默认只诊断不删除；显式启用 `auto_cleanup_timeout_pending` 后仅回收终态、配对完整、同 namespace 有独立回执/账本证明且按 `frozen_at_ms` 超过阈值的 `Pending`/`PendingDisposition` 对，并在同一 durable 批次中成对移除。
- 取消 favorite 自动删除与 playlist-item `added_at` 推断回填：`is_favorite: false`（含 `revision == 0`）是真实状态，缺失/0 `added_at` 保持缺省，仅通过只读 `records_quality` 审计计数。
- 维护报告移除 `records_optimization` 与 `playlist_timestamp_repairs` 字段，新增可选 `records_quality`；`total_space_saved` 只累加实际清理阶段。
- 新增离线一次性修复 example `repair_maintenance_index`（默认 dry-run、库外备份、自动回滚、`--allow-real-library` 保护、重复执行字节幂等），用于修复已被旧维护破坏的物化索引；详见 [自动维护指南](docs/maintenance.md)。
- 新增覆盖崩溃恢复矩阵、SQLite 投影删除与墓碑保留、pending 成对回收、checkpoint 双根 GC、continuation 幂等与修复工具回滚的集成测试。
- 移除无消费者的 `maintenance_diagnostics` Tauri command、前端桥接声明、IPC DTO 与生成条目；维护报告仍在 `echo/state/cleanup-reports/`。配置与完整使用说明见 [配置参考](docs/configuration.md)。
