# Design

## Context

动机见 `proposal.md` 的 Why；行为契约见 `specs/`。本节只记录决定方案的现状事实与约束。

### 启动路径

`apps/desktop/src-tauri/src/main.rs` 的 `wire_composition` 顺序固定：

1. `assemble(&db_path, &cover_dir)`（:374）— 打开 SQLite：整库备份到 `echo.pre-migration.bak` + `PRAGMA quick_check`（`db_inherent.rs:71,74`）。
2. `supervisor.run_recovery(...)`（:391）— **严格恢复**，逐字节校验全部已物化文件。
3. `NativeSyncProvisioner::new`（:444）、`SyncRuntime::new`（:457）。
4. `sync_runtime.restore_saved_session()`（:466）— **同步**调用，位于 Tauri `.setup()` 线程。
5. `player::PlayerController::spawn_mpv_with_loudness(...)`（:512）。

第 4 步展开为 `restore_locked`（`sync_runtime/pairing.rs:28`）→ `start_host_locked`（`sync_runtime/session.rs:13`）→ `provisioner.host(root)`（`sync_provisioner/provisioner_trait.rs:8-89`）：主机身份、checkpoint 恢复、基线建立、凭据装载、资源存储打开、**`confirm_local`**、缓存资源发布。其中 `confirm_local`（`sync_provisioner.rs:457`）内部又调用一次完整严格恢复。

因此同步会话恢复的每一毫秒都直接加在首屏可交互之前；只有它失败时才会退到后台重试 worker（`main.rs:473` → `retry_saved_sync_restore`），成功路径没有后台化。

### 严格恢复的成本结构

`durable.recover` → `begin_edit(..., verify_materialized_files = true, ...)`（`durability.rs:280`）→ `verified_files::verify`（`durability.rs:402-404`）对每个已物化文件做 open + read + blake3；`chain()`（`durability.rs:181`）另外解析全部活动事务的 redo 正文。

本机实测（482 首 / 15,648 个物化文件；**注意当时进程是 `tauri dev` 的 debug 构建**，Rust 侧解析与哈希在 debug 下比 release 慢约 5–20 倍）：

| 段 | 实测 |
|---|---|
| `verified_files::verify`（11,304 个已检查点文件 / 16.1 MB） | 1,528 ms（热缓存） |
| `chain()` 读 `transactions/*/prepared.json`（32 个 / 155.6 MB） | 26 ms 原始字节（之上还有 JSON 解析，debug 下放大明显） |
| `PRAGMA quick_check`（47 MB 库） | 382 ms（**与同步无关的基线成本**） |

启动日志（`bootstrap.rs:210` 的状态行 → 下一条 mpv 日志）显示，同步启用前的间隔为 0.20–0.78 s，启用后为 2.91–4.86 s，其中一次为 31.43 s。**「31.43 s 由同步恢复造成」属推断，目前没有 span 证据**——本 change 的第一批任务就是补这段计时（见 D8）。

### 快照分片的重读

覆盖检查点（`echo/state/coverage-checkpoint.json`）与材料化检查点（`echo/state/materialized-checkpoint.json`）的正文都以内容寻址的分片存放在 `echo/state/checkpoint-chunks/`，由 `snapshot::load`（`durability/snapshot.rs:145-199`）经 `verified_files::read_verified` 逐个读取完整字节并校验 BLAKE3。读链 `chain()`（`durability.rs:181-264`）每次都经 `checkpoint::load`（`durability/checkpoint.rs:30-107`）加载覆盖检查点，`begin_edit` 在需要物化时再加载材料化检查点。

2026-12-03 在 Windows 从设备（482 首）实测，`91304e46` 构建、`target/debug`：

| 项 | 值 |
| --- | --- |
| 覆盖检查点分片 | 记录 256 + 状态 256 + 资源 92 = **604 个** |
| 材料化检查点分片 | **256 个**（3,375 条） |
| `checkpoint-chunks/` 文件数 | 885 |
| 一次目录提交耗时（按事务时间戳间隔） | 2–3.4 s |
| 一个媒体文件（prepare → 发布） | 12–20 s |
| 每批 16 个之后的空转 | 约 3.5 分钟 |
| 进程累计读操作（运行 20 分钟） | 2,386 万次，读取 14 GB，平均每次不到 600 字节 |

`RootControlPlane` 已有重放缓存 `replay_cache`（`control_plane.rs:97,139-178`），以 `echo/transactions` 目录指纹 `transactions_fingerprint` 为失效条件。写会话路径（`begin_write` → `DirectoryWriteSession::commit`，`control_plane.rs:54-90,716-744`）命中后跳过 `chain()` 与材料化检查点加载，并在提交后刷新缓存。但以下两条路径既不读也不写该缓存，每次都完整重读分片：

| 路径 | 位置 | 调用方 |
| --- | --- | --- |
| `replay_projection(ReadOnly)` → `projection_replay` → `chain()` | `durability.rs:304-312` | `project_directory_head_tx`（`sqlite/sync/durability/commit.rs:512-535`），每次目录提交后的投影 |
| `replay_projection(Materialize)` → `catch_up_projection` → `begin_edit(None, None, …)` | `durability.rs:283-302` | 同步周期的 `catch_up_incremental`、主机确认的投影 |
| `operation_status` → `chain()` | `durability.rs:631-668` | `commit_resource_transition`（`sqlite/sync/durability/commit.rs:335`）与 `commit_prepared_projection`（`:242`），每次目录提交前查询该操作是否已保存 |

一次媒体发布包含 prepare、每个暂存项的 save、每个发布项的 save 与 finish 共 4 次以上目录提交。每次提交触发**两次**整链重读：提交前的操作状态查询走上表第三条路径，提交后的投影走上表第一条路径；finish 的投影由整批共享（`apply_resource_projection_batch`）。因此单个媒体对象至少触发 7 次整链重读（3 次提交 × 2 + finish 的 1 次），一批 16 个对象再加一次共享的批量投影。表内三条路径都不读也不写重放缓存——**唯一复用缓存的是写会话路径**，D3 / D12 只是把部分调用方换到了增量路径，而增量路径同样要整链重读。

**「快照重读是每次提交 2–3.4 s 的主体」由代码路径与外部耗时推出，尚无 `snapshot::load` 的直接计时**，任务 12.1 先补计时，并同时统计重放缓存的命中与未命中次数。

### 四条热路径共用同一份严格恢复

| 触发点 | 调用链 |
|---|---|
| 每次启动 | `main.rs:391` `supervisor.run_recovery` |
| 每次同步周期（主机与从设备两侧） | `confirm_local` / `merge_peer_library` → `recover_saved_sync_state`（`sync_provisioner/saved_state.rs:23-25`）→ `RetryLibraryOperation::catch_up`（`application/library_recovery.rs:64-70`）→ `durable.recover` |
| 每次打开设置 | `library_recovery_status`（`commands.rs:117`，**同步 `pub fn`**）→ `runtime/services/recovery.rs:47` `durable.recover(root)?.head()` |
| 每次主机确认远端变更 | `stage_confirmation_at` / `mark_published`（`sqlite/sync/sync_ledger/host_ledger.rs:18-33,268-292,295-339`）→ `commit_prepared_projection`（`sqlite/sync/durability/commit.rs:200-307`）→ `durability.commit` 与 `project_directory_head`（`:326`）各触发一次 `durable.recover`，每批两次 |

第三条尤其不合理：它只是为了取一个头部序号，却付了全库逐字节校验的代价；而且 `recover` 会走 `begin_edit(..., materialize_commits = true, ...)`，**只读查询也可能把滞后提交物化进目录**。

`SettingsView.tsx` 用 `hidden={activeModule !== ...}` 切换面板（:313-314, :467-468, :522-523, :540-541），React 仍会挂载被隐藏的面板，于是通用面板里的 `LibraryRecoveryStatus`（:370）随任意设置模块一起挂载并触发上面那条同步命令。

### 已经存在、可以直接复用的增量路径

Core 早已把严格与非严格分开：

- `catch_up_projection`（`durability.rs:283-293`）以 `verify_materialized_files = false` 走 `begin_edit`。
- 端口上已暴露 `catch_up_projection` / `projection_replay`（`application/ports/durability.rs:41-48`），注释明确写着「`recover` remains the strict verification boundary」。
- 交互式写入早已改走非严格路径，`durability.rs:397-401` 的注释记录了原因：「hashing every checkpointed file here made one favorite operation scale with the full library size」。

本 change 不新造机制，只把状态查询、同步周期与主机确认接到已有路径上。

### 同步周期的写放大

- `confirm_local`（`sync_provisioner.rs:457`）在**每条待确认 mutation 的循环体内**调用 `advance_rejected_local_mutations()`（:492-494，函数入口处还额外调一次 :459）。该函数每次扫描全部 `status='rejected'` 的本机记录（本机实测 408 行 → 16.9 ms）。一批 512 条待确认变更 ⇒ 单轮最多 513 次全表扫描。
- 从设备侧每个媒体对象产生一组写事务与多次目录持久化提交，且目录刷盘发生在 SQLite 写锁持有期间（详见 D5）。

### 退出流程的关闭顺序

退出由 `shutdown::request`（`apps/desktop/src-tauri/src/shutdown.rs`）发起：先 `api.prevent_exit()`，再在后台线程执行 `AppServices::shutdown`（`crates/echo-desktop/src/runtime/services/mod.rs`），顺序为

1. `activity.close()` — 关闭本地库准入，之后新的本地写入一律返回 `resource unavailable: local activity`。
2. `stop_producers()` — `SyncRuntime::shutdown()`（置退出栅栏、`stop_inner`、join 同步循环与恢复 worker）与回收站 worker 停止。
3. `closure.drain()` — 等待所有已准入的操作释放 `ActivityLease`。**没有超时。**

`drain()` 等待的是 `LocalActivity` 的持有者集合（`crates/echo-core/src/application/local_activity.rs`）。持有者共 16 处，分为三类：界面命令的写入（`AppServices::guard_writes` 及 Core 用例，多数是同步的 Tauri 命令，在界面处理线程上持有）、恢复命令（`services/recovery.rs` 三处）、后台 worker（回收站清理、播放记录上报、目录监听）。`root_switch.rs` 的 `activate` 用的是同一套 `close → cancel_all → drain` 顺序。

2026-12-03 在 Windows 从设备上两次观察到退出停在步骤 3：退出开始后日志每秒出现一条 `resource unavailable: local activity`，最长一次持续 4 小时以上，直到进程被重新编译替换。现场还观察到两点：退出线程停在条件变量等待且不消耗 CPU；退出期间进程线程数从 39 增长到 198。

**尚未证实的部分**：具体是哪一处持有者未释放。两次抓取的线程栈中 `Echo` 自身的帧没有解析出符号，静态核对 16 处持有者也都无法指认；同步周期本身不直接持有 `ActivityLease`。因此 D14 的两项措施针对的是「等待没有上限」与「先关准入再停生产者」这两个机制，不依赖持有者的身份；持有者的身份由 D14 的诊断日志在下次复现时确定。

退出路径上没有任何 `tracing` 调用（日志默认级别是 `echo=info,echo_desktop=info`），事后只能从被拒绝的操作反推。准入关闭后，回收站清理每秒重试一次并各记一条 `WARN`，一次卡住的退出产生了 3700 多条相同告警。

### 约束

- Core 保持跨平台、与 UI/播放器无关；平台能力通过既有端口接入。
- `PRAGMA synchronous = FULL` 与单写者 actor 是既有持久化保证，不得为性能牺牲。
- 恢复的严格性边界（启动 + 用户显式恢复）不得放宽；`library-durability` 的 LD-02/LD-06 语义不变。
- 同步协议版本、线格式、数据库 schema 与迁移均不变。

## Goals / Non-Goals

**Goals:**

- 应用就绪不等待同步会话恢复；恢复过程通过既有状态事件向界面报告。
- 恢复状态与同步状态查询只读持久化水位与既有索引，且不占用界面处理线程。
- 同步周期只做自当前投影水位起的增量追赶。
- 主机确认路径与同步周期一致，使用增量追赶推进投影水位，不在写事务内审计整库字节。
- 媒体发布的目录刷盘移出 SQLite 写事务与单写者队列，发布结果按有界批次落库。远端提交页的纯校验在进入写队列前完成。
- 打开设置只挂载已激活面板。
- 播放计数上报使用增量追赶确认保存状态，不触发严格恢复。
- Windows 的物化文件校验复用同一调用内已验证的祖先目录，不逐文件重新解析全部路径层级。
- 只读重放、增量追赶与目录提交路径上的操作状态查询在事务目录未变化时复用已有的重放缓存，不重复读取覆盖快照与材料化检查点的全部分片；复用的重放结果与重新完整重读等价。
- 每批已提交的媒体立即使界面可感知，批级资料库失效与同步周期最终状态解耦；吞吐优化以安装版分段计时为依据分阶段推进。
- 退出的等待有上限：已准入的本地操作未释放时，进程仍在有界时间内退出，并留下可定位的日志。
- 退出与资料库切换先停止生产者再关闭准入，使排在同步后面的本地命令有机会正常结束。

**Non-Goals:**

- 不放宽恢复的严格性边界，不改变 LD-02/LD-06 的恢复语义。
- 不改变同步协议、配对与授权、冲突裁决、墓碑与别名语义。
- 不处理与同步无关的数据库打开基线成本（每次打开整库备份 + `PRAGMA quick_check`）；那是独立议题。
- 不回收已覆盖的操作回执。回执同时是操作幂等凭证（`read_operation` / `operation_status` 依赖它回答「同一操作身份是否已提交」），回收需要独立的保留窗口与崩溃一致性设计，不能顺手加一次 `unlink`。
- 不修 `UnauthorizedPlayStatsBucket` 的**生产者**缺陷。域层的判定本身是正确的安全边界（提交者只能声明高于主机已确认值的**别的设备**的桶，见 `domain/sync.rs:502-534` 与 `tests/sync_domain.rs:528-572`）；可疑之处在 baseline 用本机身份把所有设备的桶入队（`sqlite/sync/sync_baseline.rs:237-275`），以及解绑/换 epoch 时未清 `sync_device_play_counts`（`sync_ledger.rs:30-51,147-184`）——那是数据正确性问题，应单独开 change。本 change 只保证这类已终结记录不被反复扫描。

## Decisions

### D1. 启动恢复移到后台线程，`setup()` 只报告状态

**选择**：删除 `main.rs:466` 的同步 `restore_saved_session()` 调用，改为派发一个后台线程执行同一条恢复路径；界面通过既有 `SYNC_STATUS_EVENT` 看到「恢复中 → 已连接 / 失败」。恢复失败仍退到现有的有界重试 worker。

**理由**：`.setup()` 线程是 Tauri 的启动路径，其阻塞直接等于首屏延迟。恢复逻辑本身（`restore_locked` → `start_host_locked` → `provisioner.host`）已经是幂等且带生命周期栅栏的，搬到一个后台线程即可，不需要改写语义。

**备选**：
- *把 `host()` 拆成「快速准备身份 + 延后确认」两段*：能让监听更早上线，但会把一次原子操作拆成两个阶段，跨阶段的一致性边界要重新论证；在没有实测证明「监听上线的延迟」是用户可感知问题之前不取。
- *只把 `confirm_local` 里的严格恢复降级为增量*：治标不治本，`host()` 里还有凭据装载、资源存储打开与缓存资源发布。

**约束**：后台线程必须沿用现有 `running_transition()` 与恢复代际 token。显式 stop / pause / leave / 切换资料库仍会推进代际并使旧尝试失效；`restore_locked` 仍然先检查会话意图为 `enabled`，因此未启用同步时不会产生任何发现、监听或连接流量（`lan-library-sync` 的「同步关闭时离线运行」不受影响）。

**任务**：13.1–13.4。本决策此前没有任务承载——proposal 的第一条 What Changes 与本决策都指向启动路径，但任务清单里没有对应条目，是本 change 最大的缺口。

### D2. 恢复状态查询只读持久化水位

**选择**：在 `LibraryDurabilityPort` 上新增一个只读方法返回资料库的持久化头部序号；文件系统实现只读取覆盖检查点（anchor）与各活动事务的 `committed.json` 标记，取二者最大值，**不解析 redo 正文、不校验物化字节**。`library_recovery_status` 改用它。

**理由**：`head()` 的语义是「最后一个已提交提交的序号」，等价于 `max(检查点序号, 活动事务标记序号)`；而标记是 4 KB 级小文件，redo 正文才是 155 MB 级。检查点与标记都是已认证的持久化事实，足以支撑「投影落后多少」的展示语义。

**备选**：
- *直接用 `projection_replay`（即 `chain()`）*：仍要解析全部活动事务的 redo 正文，正是要避免的成本。
- *只读检查点序号，忽略活动事务*：会低估头部序号，可能把「有待投影的提交」显示成「已同步」。不取。
- *缓存启动时算出的头部序号*：状态会随新提交变旧，需要失效策略，收益不如直接读标记。

**附带**：`library_recovery_status` 改为异步命令（`pub async fn` + `spawn_blocking`），使磁盘 IO 不占用界面处理线程；`library_recovery_status` 的 DTO 语义不变。

**注意**：状态面板的语义是「投影落后多少」，不是完整性证明。真正需要审计既有字节的路径（启动、用户显式恢复）保持严格恢复不变。

### D3. 同步周期改走增量追赶

**选择**：`recover_saved_sync_state` / `catch_up` 在同步周期内使用 `catch_up_projection`（`verify_materialized_files = false`），只在启动与用户显式请求恢复时使用严格 `recover`。

**理由**：增量路径已经存在且已被交互式写入使用；把「谁可以触发严格恢复」收敛到启动与显式恢复两点，符合 `library-durability` 既有语义（严格恢复审计既有字节，增量路径只推进可重建的投影）。

**备选**：
- *给严格恢复加缓存（首次严格、后续增量）*：需要定义缓存失效条件，收益与直接走增量路径相同但多一层状态。
- *在同步周期里也做严格校验，但放到后台线程*：仍然浪费 IO，且后台线程与本地写入争用磁盘，收益更差。

### D4. 已终结记录的检查移出逐条确认循环

**选择**：`confirm_local` 在进入逐条确认循环**之前**做一次 `advance_rejected_local_mutations()`，循环内不再重复调用；必要时在批与批之间（而非条目之间）重做。

**理由**：`advance_rejected_local_mutations` 不改变记录状态，只把来源游标推进过连续的、已终结的拒绝行，使后续 pending 能继续上传。同一批内这个结论不会因为处理了别的 mutation 而失效，因此逐条重复是纯浪费。

**备选**：
- *给拒绝记录建索引并把扫描变成 O(命中行)*：索引确实有帮助，但重复调用本身才是主因；先消除重复，再按实测决定是否需要索引。

**边界**：本决定不改变拒绝语义，也不把 `rejected` 复活为 `pending`；被拒绝的记录仍然只由新的 mutation 取代。

### D5. 客户端媒体发布有界批量，目录提交移出写事务

**现状（已核对代码）**：从设备侧发布一个媒体文件的路径是
`resource_publication.rs:16-91` → `publisher.prepare`（写声明）→ `publisher.stage`（流式写临时文件并边写边 blake3）→ `publisher.resume` → `publish_item`（校验暂存哈希、排他创建目标 + rename）→ `journal.finish`（写 SQLite 关联/可用性/歌曲行）。

三处边界要分清：

- **媒体字节的 IO 已经在写事务之外**（`stage` / `publish` / 哈希都在 `PUB:145,318,309,329` 一侧）。
- **真正跨过写锁的是目录可靠提交**：`sqlite/sync/remote_resources.rs` 的 `commit_resource_projection`（:138/167/204）在 SQLite 的 IMMEDIATE 事务**内部**调用 `commit_edit`（`sqlite/sync/durability/commit.rs:231-234`），后者经 `begin_write`（:193-199）执行目录 journal 写入与 `sync_all`。也就是说**持有 SQLite 写锁期间在做目录刷盘**。
- **每个媒体对象一组事务**：SQL 侧 `prepare` / `save` / `finish` 各开一次 IMMEDIATE 事务（`remote_resources.rs:111/160/175`），外加一次早退提交（:119）；目录侧每个对象一次 `begin_write` + `session.commit`。

**选择**：

1. 在后台发布路径执行目录可靠提交，覆盖整个目录提交过程及其刷盘，期间不持有 SQLite 写事务，也不占用单写者执行线程。目录提交前在既有目录串行边界内复核提交依据，落库时在短事务内复核当前绑定、发布声明与状态。遇到解绑、声明被替换或并发编辑时使用既有幂等重试或投影追赶，不覆盖更新的状态。规划与提交之间的目录基线须有校验，目录锁与写队列不得彼此等待。顺序遵循 LD-01，目录提交成功而 SQLite 滞后时，由投影追赶补齐。
2. 初始批次上限沿用既有边界（`RESOURCE_PUBLICATION_BATCH_OBJECTS = 16`，`peer_publication.rs:143`）作为发布批次：目录提交仍按对象保留（恢复粒度不变），但结果落库由**每批一次**事务承载，而不是每个对象一次。既有 `apply_remote_page`（`sync/sync_apply.rs:14-157`）已经示范了「一个 IMMEDIATE 事务内应用多个远端提交」的写法，可作为实现范式。
3. 收敛同一份媒体字节的整文件哈希次数：目前 `verify_complete`、`stage_stream`、`publish_item` 的两次比对、`resume` 终验与 `cleanup_completed_staging` 各自整文件哈希一次，同一份字节在一轮发布里被整体哈希六次以上。

**理由**：Windows 从设备端的「很多事务」与「界面卡」是同一机制的两种观感——目录刷盘发生在写锁内，本地用户的收藏、播放统计与播放进度写入全部排队；而 `FlushFileBuffers` 与 Defender 实时扫描会把每次刷盘成本放大。同时缩短事务和写者任务占用时间，才能给本地写入留下执行机会。批量落库减少提交次数，批次之间允许已排队的本地写入推进。

**备选**：
- *只把目录提交移出写事务，不改批大小*：解决排队，但写事务数量仍随对象数量线性增长，事务固定开销仍在。
- *把目录提交与哈希都挪到一个后台线程，事务内只留纯 SQL*：与上者同效，且额外引入线程间结果传递；不取。
- *把对象级目录提交合并成一次多对象提交*：可进一步减少刷盘次数，但资源发布 journal 目前是「一 operation 一对象」，改为多对象需要新的恢复语义与迁移路径；本 change 不做。

**约束**：批次有界，因此单个事务体积有上限；每个媒体文件仍保留独立的目录提交与可恢复 journal，断点续传语义不变；崩溃时未落库的那部分由目录事实补齐，不产生第二份资源。

### D6. 设置面板只挂载已激活面板

**选择**：把 `SettingsView.tsx` 的 `hidden` 切换改为条件渲染，只挂载当前激活的面板。

**理由**：React 的 `hidden` 属性只隐藏 DOM，不阻止挂载与副作用；被隐藏面板里的查询（`LibraryRecoveryStatus` 的 `library_recovery_status`、`SyncConflictsPanel` 的 `sync_conflicts`）照常发起。这是「打开设置也卡」的直接原因之一。

**备选**：
- *保留挂载但让组件懒加载数据*：需要每个面板各自实现可见性判断，容易漏；条件渲染是更彻底的修法，且与「只渲染当前视图」的一般做法一致。

**注意**：条件渲染会改变面板的挂载/卸载生命周期；需要确认各面板没有依赖「一直挂载」的副作用（例如轮询定时器需要在卸载时清理）。

### D7. 冲突列表查询去掉 N+1

**选择**：`sync_conflicts` 改为异步命令，并把逐条冲突的单查询改为一次性批量查询；`SyncConflictsPanel` 的 `JSON.stringify` 结果做记忆化，避免每次父组件 re-render 重复序列化。

**理由**：冲突条数会随冲突累积而增长；逐条查询与逐次序列化都会把渲染成本放大到与冲突数成正比。

### D8. 先补启动分段计时，再谈性能结论

**选择**：在 `wire_composition` 内给 `assemble` / `run_recovery` / 恢复会话 / 播放器启动各加一段 `tracing::info` 计时，作为本 change 的第一批任务。

**理由**：目前「31.43 s 由同步恢复造成」是推断而不是实测；没有 span 证据就无法判断本 change 是否真的解决了启动慢，也容易把与同步无关的基线成本（整库备份 + `quick_check`）算到同步头上。计时是零风险的观测手段，必须先于行为改动落地。

**验收方式**：计时数据在**打包版**上采集（debug 构建下 Rust 侧解析与哈希慢 5–20 倍，量级不可比）；结构性要求进 CI，可测的墙钟预算只作为人工验收记录，不进 CI 门（两核 runner 上的墙钟断言必然 flake）。

### D9. 播放计数上报改走增量追赶

**选择**：`crates/echo-desktop/src/runtime/player/recorder.rs` 的 `CorePlaybackRecorder::attempt` 中两处 `directory.recover(entry.root)`（证明阶段 :105 与二次证明阶段 :158-159）改为调用 4.1 新增的增量追赶入口，不再触发严格恢复。

**理由**：播放计数上报是本措施清单里调用频率最高的严格恢复触发点之一，且其正确性要求天然是最终一致的——漏报或迟报一次计数不影响音乐库完整性，既有 `PlaybackRetryStore` 已经承担「暂未证实，退避重试」的语义，重试本身幂等（`record_qualified_playback` 内部按 `(session, song)` 去重）。改走增量路径不改变这个重试契约，只是把判定「是否已保存」的代价从全库字节校验降为投影水位比较。

**备选**：
- *维持严格恢复，只降低调用频率（如节流/合并上报）*：仍然为单次确认付出全库校验代价，且引入新的节流窗口状态；不如直接换路径。
- *播放计数完全脱离目录校验，只信任 SQLite 投影*：会让「本机已记一次」与「目录是否真的落盘」失去交叉验证，一旦投影落后会重复计数；增量追赶仍读目录检查点与标记，没有这个风险。

**约束**：用户显式恢复与启动仍走严格 `recover`，不受影响；增量视图在事件刚写入、尚未投影时可能暂时看不到该 session，此时按既有 `NotSaved`/`SavedPendingProjection` 原因退避重试，不产生重复计数。

### D10. Windows 物化文件校验复用已验证的祖先目录

**现状**：`verified_files.rs` 的 `#[cfg(unix)]` 分支已经按排序路径维护一个目录句柄栈（`stack`），对连续文件共享的祖先目录只解析一次，并用 `openat` 避免从根重新遍历；`#[cfg(not(unix))]` 分支（Windows 实际走的路径）对每个文件都调用 `portable::read` → `resolve_relative`，后者对路径**每一级**都重新做一次 `symlink_metadata` + `canonicalize`，与文件总数乘以平均路径深度成正比——这正是根因文档里测得的单次 `resolve_relative` 3.6–6.4 ms 和严格恢复 17.5–20 s 的主要来源。

**选择**：在 Windows 分支内复刻 Unix 分支「排序路径 + 公共前缀跳过」的结构：按 `BTreeMap` 已排序的路径顺序遍历，维护一个「已验证祖先目录」的栈（存路径与其验证结果，而不是文件描述符），对与上一个文件共享的前缀直接复用，不重新调用 `symlink_metadata` / `canonicalize`；只在路径分叉处才对新的祖先目录做一次验证。收尾阶段对本次调用中涉及的全部祖先目录做一次复核（对齐 Unix 分支 `before_audit` 之后的二次核验），防止目录在校验窗口内被替换。

**理由**：这是根因文档「建议方向」里排第一、单项收益最大的改动，且同时改善全部三条严格恢复调用方（启动、同步周期显式恢复入口、打开设置旧路径），不止是同步场景。不引入 `openat` 等 Unix 专属原语，保持 Windows 分支用标准库可实现，不新增第三方依赖。

**备选**：
- *引入 `windows-sys`/`winapi`，用 `NtCreateFile` 的 `RootDirectory` 参数做真正的相对路径打开*：能进一步省掉路径拼接与部分系统调用，但需要新依赖与 unsafe 代码，且收益主要是「少一次系统调用」而不是「少 N 倍系统调用」——当前瓶颈是重复解析同一祖先目录 N 次，公共前缀跳过已经消除了这个量级问题。留作后续优化，不在本 change 范围内。
- *用 `std::os::windows::fs::MetadataExt` 的 `file_index`/`volume_serial_number` 做类似 Unix `(dev, ino)` 的二次核验*：可以让复用更严格地防 TOCTOU。已核实（任务 9.2）：这两个方法在固定工具链 1.98.1 的 std 源码中仍标记为 `#[unstable(feature = "windows_by_handle", issue = 63010)]`，稳定版不可用（与 MSRV 无关），且网络盘/非 NTFS 文件系统也不保证提供稳定的文件标识。因此**不采用**，按退化方案实现：复用只做路径字符串匹配，收尾对本次遍历到的每个目录路径统一复核——`symlink_metadata` 拒绝符号链接与 Windows reparse point（`file_attributes() & 0x400`，可覆盖 `is_symlink` 漏掉的 junction），并要求仍是目录。残余差异：校验窗口内把目录换成同名普通目录无法仅凭路径识别（Unix 分支有 `(dev, ino)` 兜底），但替换后的文件仍要逐个通过内容摘要校验，且目录复核会拒绝链接/重解析点，公共前缀跳过的主要收益不受影响。该差异记录在此，不再列为 Open Question。

**约束**：该缓存只在单次 `verify()` 调用内有效，不跨调用持久化，不引入新的长生命周期状态；验证覆盖范围与结论（「全部已物化文件按内容摘要核验通过」）不变，只改变复用祖先目录验证结果的方式。

### D11. 远端提交页的纯校验移出写队列

`sync_apply.rs` 的 `verify_commit_chain` 只依赖页的绑定、请求锚点与提交内容。将序号连续性、前序摘要与提交内容校验放到提交写者请求之前，校验与应用使用同一份不可变页数据。空页沿用读连接路径。

写事务内继续检查当前副本绑定、持久游标与摘要，并按现有规则逐条复核重放记录。校验后若发生解绑、游标推进或分叉，按现有冲突与重放语义处理。远端数据与游标仍在同一事务中提交，目录持久化先于 SQLite 提交。远端元数据页的目录提交单独计时，作为区分校验成本与刷盘成本的依据。

### D12. 主机确认路径不在写事务内审计整库字节

**现状**：`ChangeOrigin::HostConfirmation` 的确认路径在 `commit_prepared_projection`（`commit.rs:200-307`）内先调用 `durability.commit`（内部 `begin_edit(..., verify_materialized_files = true, ...)`，`durability.rs:280,402-404`），随后 `project_directory_head`（`commit.rs:309-331`）对非 `Remote` 来源再调用 `durability.recover(root)`（`:326`）——同一批内两次全库逐字节校验，且都在同一个 IMMEDIATE 事务与单写者 actor 闭包内。按 `verified_files::verify` 实测 1,528 ms/次（debug，11,304 文件），每批约 3 秒；Windows 上按根因文档 17.5–20 s/次放大后更严重。`commit.rs:316-318` 的注释「Host confirmations retain strict recovery and materialization before their independent publication fence advances」记录的是旧取舍。

**选择**：主机确认路径与同步周期一致，使用增量追赶：`project_directory_head` 的非 `Remote` 分支改为 `catch_up_projection`（`verify_materialized_files = false`，保留 materialization），不在写事务内做整库物化字节校验。若产品上仍需对确认结果做一次完整性证明，把它移出事务、且每轮同步最多一次，而不是每批两次。

**理由**：确认路径的前提是目录链已由本机或远端提交建立；它推进的是可重建投影与水位，不是「审计既有字节」。这与 `library-durability` 的 delta 要求一致（严格恢复只保留在启动与用户显式恢复），也与 D3 对同步周期入口的处理同构。

**备选**：
- *保留严格恢复但每批只做一次*：仍为每条确认付出全库校验；确认路径不需要逐字节审计，收益不足。
- *把两次恢复合并成一次（先 commit 后 recover 复用结果）*：减少一半，但仍是全库审计，不解决根因。

**约束**：LD-02/LD-06 的恢复语义不变——启动与用户显式恢复仍走严格 `recover`；本决策只改变同步确认路径的触发点。确认路径仍保留目录 journal 提交与 materialization，写事务仍复核当前绑定与发布依据。

### D13. 只读重放与增量追赶复用已有的重放缓存

**现状（已核对代码）**：`RootControlPlane` 已有重放缓存 `replay_cache`（`control_plane.rs:97,139-178`），以 `echo/transactions` 目录指纹为失效条件；写会话路径 `begin_write` → `commit` 命中后跳过 `chain()` 与材料化检查点加载。但 `projection_replay(ReadOnly)`（`durability.rs:304-312`）、`catch_up_projection`（`durability.rs:283-302`）与 `operation_status`（`durability.rs:631-668`）都不读也不写该缓存，每次都经 `chain()` → `checkpoint::load` → `snapshot::load` 重读全部分片。`commit_resource_transition` / `apply_resource_projection` 每次目录提交都走前两者（`sqlite/sync/durability/commit.rs:335,528`）。实测数据与每文件的调用次数见 Context 的「快照分片的重读」。

**选择**：让 `replay_projection` 的两个模式、`catch_up_projection` 与目录提交路径上的 `operation_status` 复用 `replay_cache`：指纹一致时直接返回已缓存的 replay，不再调用 `chain()`；`Materialize` 模式推进后按既有方式刷新缓存。

复用成立的前提是**缓存条目与重新完整重读等价**，因此同时收紧两处：

- **等价性**：`commit_edit` 的物化分支（`durability/transaction.rs:141-143`）在 `checkpoint::compact` 之后不回写 `recovered.replay`，缓存里留下的是旧覆盖 anchor 与已被压缩覆盖的提交，与 `chain()` 的结果不等价。该分支必须重新取得与 `chain()` 等价的重放结果，或不写入缓存——否则复用会把陈旧基线喂给投影。
- **失效条件**：除事务目录指纹外，覆盖 anchor 的发布也必须使缓存失效。`checkpoint::compact` 先发布新的覆盖 anchor（`durability/checkpoint.rs:286-294`），再由 `cleanup_covered` 删除已覆盖的事务目录（`:481`），两者之间存在「事务目录指纹未变、但 `chain()` 结果已变」的窗口，而只读重放路径不持有写锁。

**理由**：失效条件（事务目录指纹）与写会话路径完全相同，不引入新的信任假设；不新增缓存层，也不改变 `snapshot::load` 的字节校验语义——未命中时仍完整读取并校验。D3 / D12 已经把同步周期与主机确认改到增量路径，D13 让这条路径在事务目录未变化的提交之间不再重复付快照加载的代价，否则规格「每轮同步 MUST NOT 重复执行与本轮增量无关的整库校验」在分片读取层面仍然被违反。而 `operation_status` 只要求覆盖检查点序号与该操作自身的提交标记，却付了整链重读的代价——把它纳入同一份重放结果，是把「每次目录提交 2–3.4 s」里可省的部分省下来的必要一半：只去掉投影那一次，状态查询那一次仍然照付。

**约束**：`ReadOnly` 模式必须保持只读，不得因读缓存而获取写锁或产生目录写入；指纹变化后必须丢弃缓存；严格 `recover` 不变，仍是审计既有字节的唯一边界。缓存条目 MUST 与重新完整重读等价，覆盖 anchor 发布后 MUST 丢弃缓存。`operation_status` 复用缓存时，该操作自身的标识与批次声明校验 MUST 保留，不得因命中缓存而跳过这一层判定。

**备选**：

- *新建按分片内容摘要的缓存层*：收益更大（连未命中的首次加载也可跳过），但改变了耐久层「每次校验都读取字节」的信任模型，崩溃 / 断电后的边界需单独论证。本次不取；若 D13 落地后按性能验收协议实测仍不达标，再单独提案。
- *仅在调用方减少 `chain()` 的调用次数*：治标，且新增调用点时容易回退，不取。

**尚未直接测量的点**：「快照重读占每次提交 2–3.4 s 的主体」由代码路径与外部耗时推出，尚无 `snapshot::load` 的直接计时。任务 12.1 先补计时；若计时显示主体另有来源，D13 的范围按数据调整。同时统计重放缓存的命中与未命中次数：写会话路径在提交后按「提交后指纹」刷新缓存，其后的只读重放按理应当命中，这一点目前是推断而非实测——若实测显示持续未命中，则说明失效条件比预期更易变化，12.6 的收紧范围要按数据重定。

**关联调查项**：每批 16 个媒体之后的约 3.5 分钟空转，时间上与活动提交数超过 `WINDOW = 32` 后 `catch_up_projection` 触发的覆盖快照压缩（`checkpoint::compact`，`durability.rs:297-300`）吻合。压缩要重写覆盖快照分片，其耗时是否为空转的主体尚未测量，任务 12.8 先计时证实，再决定是否纳入本 change 或单独提案。

**判定规则**（让上述「决定」有明确口径，而不是留给实现时的临场判断）：若单次压缩耗时占每批空转时长的 50% 以上，则压缩不在本 change 范围内，必须另立 change 提案，并在本 change 的任务清单里记录该提案的编号与结论；若低于 50%，则在 12.8 的验证里记录结论并关闭该调查项。压缩的优化方向（全量重写 vs 增量发布、GC 时机、后台化）与「复用缓存」是两类问题，不在本 change 内混做。

### D14. 退出的等待有上限，并且先停止生产者再关闭准入

**选择**：

1. `ActivityClosure::drain` 增加有界等待。`LocalActivity` 的每份 `ActivityLease` 在准入时带一个操作种类（枚举，不含路径与内容），`drain` 超时后记录仍未释放的种类与已等待时长，随后照常完成退出。
2. `AppServices::shutdown` 与 `activate` 调整顺序：先取消扫描并停止生产者（向同步发出停止信号），再 `activity.close()`，然后 `drain`。退出与资料库切换沿用同一顺序。资料库切换在 `drain` 超时时必须拒绝提交，保持旧根不变，并由临时 closure 析构重开旧根准入。
3. 退出路径补日志：关闭准入、生产者已停止、已准入操作全部释放或超时，各记一条；字段只含阶段名、已等待毫秒数与未释放的操作种类。
4. 回收站清理与播放记录上报在准入关闭后跳过后续重试；每条后台路径至多记录一次 `WARN`，后续轮询只保留 `debug` 观测，不再反复告警。

**理由**：

- **上限**：`drain` 的目的是让已开始的本地写入落盘，避免退出截断一个写到一半的操作。这是有价值的保证，但不是无限期的——同步已具备断点续传，正常退出保留 `enabled` 意图（`fix-lan-media-resume-and-exit-intent`），目录层有恢复与重放；超时后退出失去的只是「等待最后几个操作自然结束」这一层保障，由既有恢复承担。没有上限时，用户得到的是一个界面已不可写、却永远不退出的进程，比一次可恢复的强退更糟。
- **顺序**：先关准入会让「已经进入、正在等同步占用的资源」的本地命令在释放时发现准入已关；它们的后续步骤被拒绝，而它们持有的 lease 仍是 `drain` 的等待对象。先停生产者使这些等待中的命令可以正常走完并释放，再关准入时剩余的持有者更少、释放更快。
- **诊断**：持有者身份目前未证实，而它是判断「顺序调整是否足够」的依据。没有种类标注，下次复现仍然只能看到「卡在退出」；有了它，超时日志直接给出答案。

**约束**：

- 超时只作用于退出与资料库切换的 `drain`，不改变正常运行时准入与排他的语义；`library_projection_worker` 等其他有各自超时的 worker 不受影响。
- 超时后仍必须永久关闭退出路径的准入；退出在一次 `drain` 后调用 `seal_after_drain()`，避免二次等待。资料库切换使用临时 closure：只有 `drain` 成功释放后才允许提交新根，失败或超时均返回错误并重开旧根准入。
- 超时值、操作种类枚举的取值与日志字段名在实现时确定；若引入新的 `tracing` 字段名，按 `docs/LOGGING.md` §2.1 补充字段表。
- 实现取值：`DRAIN_TIMEOUT` 与 `EXIT_STOP_TIMEOUT` 均为 5 秒。同步退出由 `stop_inner` 的一个截止时间统管同步循环线程与 `cycle` 锁，避免两段各等 5 秒；准入 `drain` 最多再等一个 5 秒预算，因此最坏情况下退出等待预算合计约 10 秒。资料库切换复用同一准入上限。测试只允许操作系统调度造成的 50ms 断言余量，不放宽行为上限。
- `drain` 超时后进程退出，内存中尚未落盘的那一小段本地写入依赖既有的目录恢复；不在本 change 新增恢复机制。

**备选**：

- *只加上限，不改顺序*：改动最小且足以让进程退出，但每次同步中退出都会等到超时，退出变慢，且持有者永远得不到释放机会。作为兜底保留，不单独采用。
- *只改顺序，不加上限*：机制上消除了已观察到的那条路径，但只要出现一个真正不结束的操作，进程仍然退不出去；现场有线程数从 39 涨到 198 的现象，其来源未查明，不能假设顺序调整覆盖全部情形。
- *超时后强制结束进程（`std::process::exit`）*：绕过 Tauri 的退出事件与 WebView 清理，可能留下被占用的文件句柄；在 `drain` 返回后走正常 `app.exit` 即可，不需要强制。

**尚未证实的点**：调整顺序后 `drain` 是否不再超时，取决于实际持有者，需在实现后的真机验证中确认（任务 14.7）。若诊断日志显示持有者属于同步周期内部，则还需要在同步的取消路径上另行处理，届时回到 update 修订本决策。

### D15. 批次提交驱动界面刷新，性能优化按计时分阶段实施

**现状**：每批 `finish_batch` 已原子提交 `available` 与 `completed`，但批次发布成功后只设置 `pending_catalog_changed`。该标志在整个同步周期结束时才被消费，且只有最终状态为 `connected`/`hosting` 且 `catalogChanged=true` 时前端才刷新；传输 observer 与失败路径还会清除该标志。因此周期内连续提交的批次不能及时可见，周期后续失败也会丢掉已提交批次的通知。

**选择**：

1. 在每批媒体发布成功后复用 `library://invalidated` 通道发送一次资料库失效通知，事件只携带资料库身份与批级标识，不携带歌曲数组或路径。通知独立于周期最终状态，后续失败不得撤销已提交批次的通知。
2. 前端通过既有 `libraryInvalidation` 统一入口使当前歌曲视图、标题计数、导航计数、目录与歌单重新查询；封面在该批级通知路径单独刷新。周期结束时的既有 `catalogChanged` 刷新保留为最终兜底。
3. 批级通知在 invalidation 边界做 150–250 ms trailing 合并，并设置 dirty 标记，保证最后一次刷新不丢失；慢或失败的计数查询不得阻塞歌曲列表刷新。资料库身份变化时丢弃旧资料库通知。
4. 事件只在批次成功后发送，不在 `apply_finish_rows` 或逐文件循环内发送；SQL 仍保持每批一次结果事务、逐对象目录提交，不增加逐文件事务。

**同步吞吐优化顺序**：先补齐并采集安装版的写者等待/执行、SQLite 事务、纯链校验、目录提交、快照加载、整文件读取/哈希与覆盖快照压缩计时，按媒体与元数据分别统计。确认下载后发布的实际占比后，才决定是否实施有界预取/发布流水线或耐久路径优化；不得在缺少计时证据时直接修改协议、恢复语义或锁粒度。批内单对象失败隔离与真实错误保留作为发布路径的独立正确性改进，须确保已成功对象可独立推进，且不改变既有事务与目录提交边界。

**验收**：一个周期尚未结束时，已提交批次在短窗口内更新歌曲与计数；前批成功、后批失败仍刷新；连续批次最终不丢；每批通知次数不随对象数增长；SQL 事务次数保持每批一次。吞吐验收沿用下文性能验收协议，并保留改造前后同机同负载对照。

### D16. 主机确认只捕获本批增量，资源校验不做重复读取

**现状（实测）**：主机确认 `stage_confirmation_batch` 目前以 `PreparedCapture::default()` 进入全量捕获回退：每批都导出整库曲目、收藏、播放统计、覆盖与全部同步状态（`export_library_records` + `enrich_recovery_batch` → `export_sync_state`）。Mac 主机实测 608 个确认批共写入 5.10 GB operation 文件，典型批只有约 1.9 条 mutation，但每批 `records=1851`、`state=9171`，最大单批 15.9 MB；确认成本随曲库规模而不是本批变更数增长。从设备侧另有一条独立热路径：`FileResourceStore::verify_complete` 先在锁内对整文件做一次 BLAKE3，扫描目录内全部检查点 JSON 后再对同一文件做一次完整 BLAKE3；`complete` 还已对分片做过分片哈希。一个 8 文件、约 300 MiB 的批次在下载后仍耗时约 1–2 分钟，重复整文件读取/哈希是已测候选之一。

**选择**：

1. 为现有导出器增加可选作用域，而不是复制一份导出逻辑：`export_library_records_scoped` 与 `export_sync_state_scoped` 在全量路径上保持字节级相同，在主机确认路径上只导出本批新增提交影响的对象。作用域由本批新 `sync_commits` 的序列下界与本批实际处理的 `(origin_device_id, mutation_id)` 组成。
2. 记录只导出受影响对象：歌曲类对象导出 Song/Favorite/PlayStats/Override；歌单对象导出 Playlist，并导出该歌单的全部 PlaylistItem（不是只导出变化的成员）；受影响歌单中的歌曲行沿用既有导出器。任何受影响对象是 `LibraryRoot`、上下文非活动/已归档、或作用域无法完整构造时，整批回退到既有全量捕获，不改变恢复语义。
3. 状态只导出本批新增的 ledger、confirmed、alias、conflict、receipt、origin cursor 与相关 mutation 事实；必须保留 `complete_confirmations` 的 v1→v2 升级与 receipt 的 `scoped_fact` 处理。`mark_published_batch` 依赖已保存 stage 批中的每一条 ledger 事实，因此增量批必须包含每个新提交的完整 ledger after-image，并与 `publication::capture_batch` 的逐字段检查一致。
4. 资源校验只做低风险复用：`verify_complete` 在确认完成检查点存在后不再对同一文件做第二次整文件哈希（首次哈希与检查点读取已在同一把锁内完成）；`publish_cached_peer_resources` 把每对象一次的 `cleanup_resources` 合并为每批一次，哈希集合与调用结果不变。本 change 不增加跨调用的验证缓存，避免把外部篡改检测变成信任假设。

**验收**：同一确认批的 records 只包含受影响对象且数量不随曲库规模增长；以增量批重放重建的数据库与全量捕获重放逐行一致；`mark_published_batch`、重试与损坏资源重传测试保持绿。安装版计时确认下载后发布与主机确认的实际占比后，再决定是否继续做发布流水线优化（15.5）。

### 性能验收

使用变更前与变更后的打包版，在同一对设备、相同网络、磁盘、曲库快照、缓存条件与前台操作节奏下对照。至少覆盖 Windows 从设备，分别运行已有绑定的纯元数据积压和包含多个发布批次的媒体积压。每轮还原相同起点，每种负载至少运行 5 次。记录页数、对象数、字节数和缓存状态，并采集新版同步关闭时的前台对照。

- 同步耗时从触发积压同步计至目标游标及所需媒体全部可用。记录各负载的中位数、元数据提交数/秒、媒体对象数/秒与 MiB/s。媒体耗时中位数较改造前至少下降 10%，纯元数据耗时中位数至多比改造前高 5%。
- 分别记录从写者入队到开始执行、写者执行、SQLite 事务、纯链校验及目录提交的时长；区分媒体与元数据目录提交。两类负载的同步写者执行 P95 均须低于各自的改造前基线。
- 每种负载中，收藏保存与曲库查询各采集至少 100 次端到端操作。各自 P95 须同时落在改造前同步中对照和新版同步关闭对照的容差内，容差为对应基线的 10% 或 10 ms 中较大者。持续播放同一本地队列，记录播放错误与非预期中断，验收要求为零。
- 记录构建版本与原始样本。墙钟阈值用于真机验收，CI 验证事务边界、并发与重试语义。另外按既有规格复验在线增量变更约 1 秒内被发现并应用。

## Risks / Trade-offs

- **状态查询不再审计既有字节** → 若物化文件被外部篡改，状态面板不会立即暴露。缓解：启动与用户显式恢复仍走严格恢复并审计全部字节；真正的资源读取仍经 `read_verified` 校验；状态面板的定位本来就是「投影落后多少」。
- **恢复状态化后与用户操作竞态** → 用户在恢复完成前点「停止同步」。缓解：沿用现有 `running_transition()` 与恢复代际 token，显式 stop / pause / leave / 切换资料库都会推进代际并使旧尝试失效；恢复线程退出路径必须 join（参照 host worker 的既有做法）。
- **增量追赶不再校验物化字节** → 损坏的物化文件可能延后到真正读取时才暴露。缓解：与上一条相同；`library-durability` 的 LD-06「不完整资料不得被静默破坏」针对的是恢复失败的处理，不是恢复频率。
- **批量发布扩大单事务体积** → 崩溃时该批次需整体重试。缓解：批次有界；每个媒体文件仍有独立目录提交与可恢复 journal；媒体发布本身是内容寻址且幂等的。
- **把目录提交移出写事务** → 崩溃窗口内目录已提交而结果未落库。缓解：这正是 LD-01 规定的顺序（目录是唯一持久事实来源，SQLite 是可重建投影），既有投影追赶会把滞后补齐；媒体发布内容寻址且幂等，重放不会产生第二份资源。
- **条件渲染改变面板生命周期** → 依赖常驻挂载的副作用（轮询定时器）可能泄漏或重复注册。缓解：逐个面板核对 effect 的清理函数，并补组件级测试。
- **改用增量路径后，严格恢复的失败面变窄** → 用户显式「重试投影」若走增量路径，可能不再暴露真实损坏。缓解：显式恢复入口保持严格语义（`retry_library_projection` 走 `catch_up`；本 change 只把**同步周期**、**主机确认**、**只读状态查询**与**播放计数上报**改为增量，显式恢复不变）。
- **主机确认不再审计既有字节** → 确认路径上的物化文件损坏可能延后到读取或启动严格恢复时才暴露。缓解：与上一条相同；确认路径推进的是可重建投影与水位，启动与用户显式恢复仍审计全部字节。
- **播放计数改走增量追赶后，短暂的「未证实」窗口变宽** → 增量视图落后时，上报可能把刚发生的播放误判为未保存并退避重试。缓解：既有 `PlaybackRetryStore` 的退避与 `record_qualified_playback` 的幂等写入已经承担这个语义；最终会在下一次增量追赶或严格恢复时收敛，不产生重复计数或永久丢失。
- **Windows 祖先目录复用引入校验期间的缓存状态** → 若目录在同一次 `verify()` 调用期间被替换，缓存的「已验证」结果可能被滥用（TOCTOU）。缓解：收尾阶段对所有涉及的祖先目录做一次统一复核（对齐 Unix 分支既有的 `before_audit` 二次核验），任何不一致都使整次校验失败，不会静默放行。
- **重放缓存复用引入等价性风险** → 缓存条目若与重新完整重读不等价（压缩后未复位、覆盖 anchor 发布未失效），投影会基于陈旧基线推进。缓解：缓存条目 MUST 与 `chain()` 等价；压缩后复位或不写入缓存；覆盖 anchor 发布即丢弃缓存；未命中时仍完整读取并校验分片；用「缓存命中后投影结果与完整重读后投影结果一致」的测试锁住等价性。
- **退出的等待加上限后，超时退出可能截断一个尚未落盘的本地写入** → 仅在等待超时时发生，此前这种情形下进程根本不会退出。缓解：上限取值需明显长于一次本地写入的正常耗时；被截断的写入由既有的目录恢复与重放处理，媒体发布内容寻址且幂等；超时日志记录未释放的操作种类，使每次截断都可追溯。
- **先停止生产者再关闭准入，窗口期内可能准入新的本地写入** → 停止生产者到关闭准入之间，界面命令仍可进入。缓解：该窗口只包含停止生产者的耗时，其中同步停止只发出信号并 join 循环；窗口内新准入的写入同样受 `drain` 上限约束，不会造成新的无限等待。
- **资料库切换 drain 超时后继续激活会重开旧根准入** → 旧操作仍持有 lease 时提交新根，会让旧库写入与新绑定交错。缓解：超时即返回 `Conflict`、保持旧活动根与 epoch 不变；临时 closure 析构后旧库重新开放，用户可在持有者结束后重试。
- **操作种类标注需要改动全部 16 处准入调用点** → 遗漏一处只会让该处的超时日志显示为「未知种类」，不影响等待与超时行为本身。缓解：为准入增加一个必须提供种类的入口，旧的无关别入口移除，使遗漏在编译期暴露。

## Migration Plan

- 无 schema 迁移、无协议版本变更、无配置迁移；既有绑定、检查点、账本与资源缓存直接复用。
- 无新依赖，无新配置项。
- 回滚：纯代码改动，回退提交即恢复今天的严格路径与同步行为；没有需要清理的持久化残留。

## 后续候选（不在本 change 范围）

以下问题在排查中确认存在，但与本 change 的目标不同源，或涉及协议与锁粒度，需要单独提案：

- **协议级批量 mutation 提交**：从设备逐条 POST，主机控制面限制 120 次/分钟，512 条积压的协议下限约 256 s（`crates/echo-sync/src/replica.rs:123`、`src/server.rs:855-859`）。改动涉及线格式与协议版本，与本 change「不改协议」的非目标冲突。
- **回收站 worker 退出时的无界 join**：`stop_producers` 在关闭准入前停止 `TrashFinalizationWorker` 并无限等待其线程；若系统垃圾操作或目录提交不返回，后续准入关闭与有界 drain 都无法执行。这是 14.4 同步有界化之前就存在的独立问题；需要把回收站的退出停止也纳入统一截止时间，并明确超时后的线程 detach 与资源安全边界。
- **同步发布与资源存储的锁粒度**：客户端全局 `PUBLICATION_LOCK`（`application/remote_resources.rs:19`）、`FileResourceStore` 单 Mutex 跨 peer/binding（`echo-sync/src/resource_transfer.rs:144-147`）、provisioner `gate` 与 `cycle` 覆盖整个同步周期（`sync_provisioner.rs:114`、`sync_runtime.rs:426`）。这些锁让多个 peer 与「暂停/立即同步」互相等待，但不影响正确性，属独立的锁粒度议题。
- **分片传输的刷盘频率**：每个 4 MiB 分片两次 `sync_all` 并落检查点（`resource_transfer.rs:676-736`）；个人单机场景可接受更粗的恢复粒度。
- **其余严格恢复调用方**：删除意图（`application/delete/intent.rs:100,363`）、扫描收尾（`application/scan/durable.rs:39,324`）、启动 boot catch-up（`application/boot.rs:138`）。是否降级需要产品语义判断，不在本 change 的同步范围内。
- **调查项**：退出期间进程线程数由 39 增长到 198，以及一个自启动起持续占满 CPU 核且栈顶为 `NtReadFile` 的线程（任务 14.8）。静态排查排除了 Echo 业务退出循环创建 OS 线程的明显路径；线程增长优先怀疑 Tokio/Tauri blocking pool 扩容与未取消的 blocking 任务，满核则需完整栈与连续 CPU 增量区分同步读取/哈希、mpv/libav 或文件系统过滤驱动。当前证据不足以唯一归因，需真机按线程名、模块与创建栈采样；不得仅凭 `NtReadFile` 栈顶修改同步实现。
- **卡在 `Planned` 的 56 MB FLAC 与未释放 claim、同步意图 `stopped` 仍写入、`echo/tmp` 残留暂存目录、安全软件过滤驱动的对照实验、主机角色与 macOS/Linux 的同一测量、覆盖快照压缩（`WINDOW = 32`）的耗时（见 D13 关联调查项与判定规则，任务 12.8 先计时）、空闲周期依据 `transactions_fingerprint` 跳过、约 2 MB 的全量导出事务。
- **本机播放统计推送停滞**：2026-12-03 实测 Windows 从设备上 11 条 `play-stats` mutation 自 14:19 起始终为 `pending`，无任何拒绝或确认记录；SQLite 的本机来源游标为 seq 18，而耐久目录中的来源游标为 seq 11、待发队列为 seq 1–11，两者不一致。原因未查明，与快照重读是否同源也未确认，应单独调查。

## Open Questions

- Windows 从设备的实测曲库规模、其 `echo/` 树是否同样泄漏操作回执，以及其日志形态（背靠背周期还是空闲）——影响 D5 的批大小取值与验收预算，不影响方案本身。
- 打包版与 debug 版在启动耗时上的差距——影响验收预算的数值，不影响任何结构性要求。
