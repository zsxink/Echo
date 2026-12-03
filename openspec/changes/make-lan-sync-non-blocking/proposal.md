# Proposal

## Why

局域网同步一旦启用，就成了启动、打开设置和本地交互的阻塞源：本机作为主机时，每次启动都会在应用就绪路径上同步执行整套会话恢复（内含一次全库物化字节校验）；打开设置时，恢复状态查询又触发一次全库严格恢复，而该命令是同步执行的 Tauri 命令；Windows 从设备端为每个媒体文件产生多个写事务，并在持有本地数据库写锁期间做文件 IO，本地写入因此排队。同步是后台能力，不应成为让界面卡顿的操作。

2026-12-03 在 Windows 从设备（482 首）实测：`91304e46` 构建下媒体每个文件 12–20 秒，每批 16 个之后空转约 3.5 分钟；每次目录提交后的投影都重新读取并校验覆盖快照与材料化检查点的全部分片（当时共 860 个）。项目已有的重放缓存只覆盖写会话路径，只读重放与增量追赶两条路径未使用它。

## What Changes

- **启动不再承载同步会话恢复**：恢复已保存的主机/从设备会话（身份与凭据装载、基线建立、待确认变更确认、资源发布准备）改在后台执行；应用就绪不再等待同步完成，恢复失败以可诊断状态呈现而不是延迟首屏。
- **状态查询不再触发全库校验**：恢复状态与同步状态查询只读已持久化的投影水位与既有索引；承担磁盘 IO 的命令改为不占用界面处理线程的方式执行。
- **同步周期只做增量追赶**：每轮同步不再重复执行与本轮增量无关的整库物化字节校验；同一轮内对已终结集合的检查不再随批次规模重复执行。
- **主机确认不再在事务内审计全库字节**：主机确认远端变更与推进发布时使用增量追赶推进投影水位，不在同一写事务内重复执行整库物化字节校验；确认路径的严格性由启动与用户显式恢复承担。
- **播放计数上报不再触发严格恢复**：播放计数上报改走增量追赶路径确认事件是否已保存，不再对全库做逐字节校验；尚未投影的事件按既有重试与退避收敛，不产生重复计数。
- **Windows 物化文件校验复用已验证的祖先目录**：按排序后的路径复用同一校验调用内已验证过的祖先目录结果，不再逐文件重新解析全部路径层级，向 Unix 分支的目录句柄复用做法看齐。
- **缩短同步对本地写者的占用**：媒体目录提交在 SQLite 写事务及单写者执行队列之外完成，发布结果按有界批次落库，目录保留逐对象恢复粒度。远端元数据提交页的纯链校验在进入写队列前完成，事务内复核当前绑定、游标与重放记录，并原子提交数据和游标。
- **验证同步吞吐与前台响应**：以相同负载对比打包版变更前后的同步耗时、写者排队及占用，并测量同步期间的收藏、曲库查询与播放表现。
- **设置界面只挂载已激活面板**：未激活的设置面板不再被挂载，避免无关面板的查询拖累打开设置的速度。
- **只读重放、增量追赶与操作状态查询复用已有重放缓存**：目录提交前的状态查询、目录提交后的投影与同步周期的增量追赶不再每次重新读取覆盖快照与材料化检查点的全部分片；复用既有重放缓存及其 `transactions_fingerprint` 失效条件，不新增信任假设，复用的重放结果与重新完整重读等价。快照压缩（`WINDOW=32`）的耗时作为关联调查项先计时证实，再按判定规则决定纳入本 change 还是单独提案。

**非目标**：

- 不改变同步协议语义、配对与授权规则、冲突裁决、墓碑与别名语义。
- 不改变「正常退出保留 `enabled` 意图、显式停止/暂停才写 `stopped`/`paused`」的既有契约。
- 不处理与同步无关的数据库打开基线成本（每次打开整库备份与 `PRAGMA quick_check`）。
- 不处理已覆盖操作回执的磁盘回收；回执同时是操作幂等凭证，回收需要独立的保留策略与崩溃一致性设计。
- 不处理本机播放统计被主机以 `UnauthorizedPlayStatsBucket` 拒绝的语义问题；本 change 只保证这类已终结记录不被反复扫描。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `lan-library-sync`: 新增「同步工作不得阻塞用户界面」与「同步本地写入不得独占数据库写锁」两条要求。
- `library-durability`: 新增「恢复与投影代价按增量计」一条要求，范围覆盖同步周期（含主机确认与从设备应用两侧）、高频状态上报（如播放计数）与目录提交路径上的操作状态查询。

## Impact

- **Rust / 桌面编排**：`apps/desktop/src-tauri/src/main.rs`（`wire_composition` / `run_recovery` / `restore_saved_session`）、`src/sync_runtime/pairing.rs`、`src/sync_runtime/session.rs`、`src/sync_provisioner/provisioner_trait.rs`、`src/sync_provisioner.rs`、`src/sync_provisioner/saved_state.rs`。
- **Rust / IPC 与运行时服务**：`apps/desktop/src-tauri/src/commands.rs`（`library_recovery_status`）、`src/sync_commands.rs`（`sync_conflicts`）、`crates/echo-desktop/src/runtime/services/recovery.rs`。
- **Rust / Core**：`crates/echo-core/src/application/library_recovery.rs`（`catch_up`）、`src/infrastructure/filesystem/durability.rs`（`recover` / `catch_up_projection` / `begin_edit`）、`src/infrastructure/filesystem/durability/verified_files.rs`（Windows 分支的祖先目录复用）、`src/infrastructure/sqlite/sync/sync_queue.rs`（`advance_rejected_local_mutations`）、SQLite 的媒体发布、目录持久化边界、单写者计时与远端页应用（`sync_apply.rs`）、主机确认路径（`sqlite/sync/durability/commit.rs` 的 `project_directory_head`、`sqlite/sync/sync_ledger/host_ledger.rs`）。
- **Rust / 播放统计**：`crates/echo-desktop/src/runtime/player/recorder.rs`（`CorePlaybackRecorder::attempt` 的两处 `directory.recover` 改为增量追赶）。
- **前端**：`apps/desktop/src/features/settings/SettingsView.tsx`（面板挂载）、`src/features/settings/LibraryRecoveryStatus.tsx`、`src/features/sync/SyncConflictsPanel.tsx`。
- **协议与兼容性**：不改线格式、协议版本、数据库 schema 与迁移；既有绑定、检查点与账本继续复用。
- **依赖**：不引入新依赖。
- **交付流程**：按 `AGENT.md` 先建 GitHub Issue 并关联，独立分支实施，delta 规格同步后归档，再开 PR；不直接推送 `main`。
