# Proposal

## Why

从设备首次同步大资料库时，媒体资源无法可靠落地：当前实现先将整页待发布资源全部暂存后才发布任何对象，且每条同步循环无论成功、失败还是取消都会清空该绑定的传输缓存；正常退出又会把 `enabled` 会话意图改写为 `stopped`，导致重启后不自动恢复。实测一台从设备已同步 482 首歌、12 个歌单的元数据（约 15.47 GB 媒体），但 `sync_remote_publications = 0`、全部歌曲 `availability = 'missing'`，进程退出后意图变为 `stopped`，重启不再续传，因此用户只能看到歌单而无法播放歌曲。

## What Changes

- **失败/取消保留传输缓存**：`synchronize_peer` 仅在合并成功时清理该绑定的传输缓存；合并返回错误、资源缺失或用户取消时保留 `.part`、已校验 `.blob` 与 checkpoint，使下一次循环可按既有协议续传。host 同步在启动前已取消时的同类 `clear_binding` 一并移除，避免丢弃对端已上传的分块。成功后的 `cleanup_completed` 与既有 24 小时陈旧缓存清理不变；解除绑定、换绑和资料库切换仍按既有语义清理或隔离缓存。
- **媒体发布改为有界批量**：`publish_remote_resources` 按固定大小的对象批次（初定 16 个对象/批）暂存并发布，每批完成后才进入下一批，不再整页 all-or-nothing。这样首批资源尽早变为可用，失败或退出只回退当前批，已完成批次保持已发布状态。
- **正常退出保留会话意图**：移除 `SyncRuntime::shutdown()` 中持久化 `SyncSessionIntent::Stopped` 的行为；正常进程退出只停止进程内 worker，保留退出前的 `enabled` 意图，使下次启动按既有恢复流程自动续同步。显式停止、暂停和解除同步仍分别持久化 `stopped` / `paused` 并取消恢复。
- **回归测试**：补充缓存保留/成功清理、分批发布推进、退出保留 `enabled` 且重启恢复、显式停止仍为 `stopped` 的覆盖；更新现有断言退出后意图为 `stopped` 的测试。

**非目标**：

- 不改变资源传输协议、哈希/校验算法、publication journal 格式或数据库 schema。
- 不调整同步冲突裁决、快照分页大小、主机端发布策略或 UI 交互。
- 不引入后台断点续传守护进程；续传仍由下一次正常同步循环驱动。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

（无。本 change 不新增或修改规格级行为：`lan-library-sync` 的「显式启用与可信设备加入」已要求正常退出保留原意图并按 `enabled` 恢复，「校验传输与故障恢复」已要求大文件断点续传、正常退出保留发布 journal 与安全检查点、缓存清理按绑定与引用范围执行。本变更只是让实现对齐这些既有要求，故 `.openspec.yaml` 设置 `skip_specs: true`，不虚构 delta 需求。）

## Impact

- **Rust（desktop 同步编排）**：`apps/desktop/src-tauri/src/sync_provisioner/peer_sync.rs`（缓存生命周期）、`peer_publication.rs`（发布批次）、`provisioner_trait.rs`（host 取消路径）、`sync_runtime/shutdown.rs`（退出路径）、对应测试模块与 `sync_runtime/tests/handoff.rs` 的意图断言。
- **不改动**：`crates/echo-core` 查询/存储契约、`crates/echo-sync` 传输协议与 `FileResourceStore` 语义、SQLite schema、Tauri IPC、前端与公开 API。
- **兼容性**：无协议或数据格式变化；已存在的未完成传输缓存与 publication journal 可直接被新逻辑复用。
- **流程**：单一 GitHub issue 跟踪；单一分支 `fix/lan-media-resume-and-exit-intent`、单一 PR；实施完成并通过治理门禁后先归档本 change 再创建 PR。
