# Proposal

## Why

首次把本地音乐库启动为局域网主机时，`ensure_host_sync_baseline` 会为每首歌曲生成 song/favorite/play-stats 三条本地快照、每个歌单一条，用户实测约 1458 条待确认变更。`confirm_local` 当前逐条调用 `stage_confirmation_at`，而每条确认都会执行：

- `commit_confirmation` 的完整导出：全部曲库记录（约 1851 条）与全部同步状态事实（约 5668 条），单次 `prepared.json` 约 6.9 MB；
- 一次严格 `durability.commit`（全链与物料文件审计）及 `project_directory_head` 的严格 `durability.recover`；
- `mark_published` 再执行一次严格提交/恢复。

实测每条约 5 秒，界面因此长时间停留在“正在启动”。这是归档 change `2026-10-31-enforce-library-first-durability` 中 task 4.2 尚未完成的性能收敛，归档证据已记录 host 32/64/96 基线为 19.117/66.583/145.383 秒。

## What Changes

- 新增局域网主机“批量确认”能力：同一 SQL 事务内按序确认一批本地 mutation，写入连续 `sync_commits`，只做一次完整耐久导出。
- 新增“批量发布”能力：最多 512 个 pending checkpoint 在同一 SQL 事务内统一校验前驱链并置为 `published`，只做一次聚焦 ledger 增量的耐久提交；仍先推进独立安全发布检查点，再提交 SQL 发布状态。
- `confirm_local` 改为按批次消费本地 mutation；保留拒绝、`already_deleted`、`OutOfOrderPredecessor` 重锚行为，并让启动恢复 `recover_checkpoint` 一次发布全部 pending checkpoint。
- 批量 stage 的 operation 身份与每批候选内容确定性绑定；批量发布的 operation 身份与 binding/首尾序列绑定，保证崩溃重试幂等。
- 完整导出仍作为聚焦捕获不可证明时的保底路径；不删除全量导出能力，不改变单条 HTTP 确认路径。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

（无 delta spec：本 change 只收敛既有确认流程的性能实现，不改变 `lan-library-sync` 已规定的确认、发布检查点、恢复与对外可见行为。）

## Impact

- `crates/echo-core/src/application/ports/sync.rs`：新增 `HostBatchConfirmationPort`（2 个方法）。
- `crates/echo-core/src/application/sync.rs`：新增 `ConfirmHostMutationBatch` 用例。
- `crates/echo-core/src/infrastructure/sqlite/sync/sync_ledger/`：批量 staging 与批量发布。
- `crates/echo-core/src/infrastructure/sqlite/sync/durability/`：批量 publication 的聚焦捕获与保存操作校验。
- `apps/desktop/src-tauri/src/sync_provisioner.rs`：`confirm_local` 与 `recover_checkpoint` 接入批量路径。
- 不改变数据库 schema、不改变 IPC、不改变局域网协议正文；单条确认路径继续服务 HTTP 入站 mutation。
- 遵循 `openspec/CODE_STANDARDS.md`：新端口保持 2 个方法，Core 不依赖桌面层。
