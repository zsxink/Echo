# Proposal

## Why

局域网同步一旦启用，就成了启动、打开设置和本地交互的阻塞源：本机作为主机时，每次启动都会在应用就绪路径上同步执行整套会话恢复（内含一次全库物化字节校验）；打开设置时，恢复状态查询又触发一次全库严格恢复，而该命令是同步执行的 Tauri 命令；Windows 从设备端为每个媒体文件产生多个写事务，并在持有本地数据库写锁期间做文件 IO，本地写入因此排队。同步是后台能力，不应成为让界面卡顿的操作。

## What Changes

- **启动不再承载同步会话恢复**：恢复已保存的主机/从设备会话（身份与凭据装载、基线建立、待确认变更确认、资源发布准备）改在后台执行；应用就绪不再等待同步完成，恢复失败以可诊断状态呈现而不是延迟首屏。
- **状态查询不再触发全库校验**：恢复状态与同步状态查询只读已持久化的投影水位与既有索引；承担磁盘 IO 的命令改为不占用界面处理线程的方式执行。
- **同步周期只做增量追赶**：每轮同步不再重复执行与本轮增量无关的整库物化字节校验；同一轮内对已终结集合的检查不再随批次规模重复执行。
- **同步发布不再独占本地写锁**：媒体发布的目录可靠提交不在持有本地数据库写锁期间执行；写事务与目录提交的数量由有界批次决定，而不是由媒体文件数量逐个决定。
- **设置界面只挂载已激活面板**：未激活的设置面板不再被挂载，避免无关面板的查询拖累打开设置的速度。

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
- `library-durability`: 新增「恢复与投影代价按增量计」一条要求。

## Impact

- **Rust / 桌面编排**：`apps/desktop/src-tauri/src/main.rs`（`wire_composition` / `run_recovery` / `restore_saved_session`）、`src/sync_runtime/pairing.rs`、`src/sync_runtime/session.rs`、`src/sync_provisioner/provisioner_trait.rs`、`src/sync_provisioner.rs`、`src/sync_provisioner/saved_state.rs`。
- **Rust / IPC 与运行时服务**：`apps/desktop/src-tauri/src/commands.rs`（`library_recovery_status`）、`src/sync_commands.rs`（`sync_conflicts`）、`crates/echo-desktop/src/runtime/services/recovery.rs`。
- **Rust / Core**：`crates/echo-core/src/application/library_recovery.rs`（`catch_up`）、`src/infrastructure/filesystem/durability.rs`（`recover` / `catch_up_projection` / `begin_edit`）、`src/infrastructure/sqlite/sync/sync_queue.rs`（`advance_rejected_local_mutations`）、SQLite 提交路径中跨文件 IO 的写事务。
- **前端**：`apps/desktop/src/features/settings/SettingsView.tsx`（面板挂载）、`src/features/settings/LibraryRecoveryStatus.tsx`、`src/features/sync/SyncConflictsPanel.tsx`。
- **协议与兼容性**：不改线格式、协议版本、数据库 schema 与迁移；既有绑定、检查点与账本继续复用。
- **依赖**：不引入新依赖。
- **交付流程**：按 `AGENT.md` 先建 GitHub Issue 并关联，独立分支实施，delta 规格同步后归档，再开 PR；不直接推送 `main`。
