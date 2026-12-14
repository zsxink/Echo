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

### 主机侧随日志长度增长的热路径（2026-12-05 架构评审补充）

本节只记录与 D30–D38 相关、且在**当前分支**上重新核对过的代码事实。行号以本分支为准。

| # | 成本项 | 现状行为 | 复杂度 / 频率 | 证据 |
|---|---|---|---|---|
| 1 | 主机发布校验 | 每次发布在写事务内扫描 `commit_seq < k` 的全部前驱行 | **O(n²)** 累计 | `sync_ledger/host_ledger.rs:401`、`:758` |
| 2 | 长轮询水位复查 | hold 期间每 500ms 重读一次页 + 重查一次授权 | ≈ 4 次 DB 查询 / 秒 / peer | `server/commit_routes.rs:22`、`:52-82` |
| 3 | 从端持轮询唤醒 | 250ms ticker 轮询本地写入唤醒 | 4 次唤醒 / 秒 | `sync_provisioner/peer_sync.rs:313` |
| 4 | 连接建立 | 每轮新建 `LanClient`（新 TLS 配置 + 新连接池）与 `current_thread` runtime | 每轮 1 次握手，连接池不跨轮 | `peer_sync.rs:64`、`:84-87`；`client.rs:107-125` |
| 5 | 推送取时间戳 | 每条候选单独查 `created_at` | 64 条候选 = 64 次查询 | `replica.rs:168-180`；`sync_queue.rs:92-109`、`:188` |
| 6 | 读页重复校验 | **双重**：core 读路径逐行重算摘要，server 编码路径又重新解析 + 校验 + 重算 | × 拉取该页的 peer 数 | `host_ledger.rs:496-527`；`commit_routes.rs:126-146` |
| 7 | 批量提交退化 | 批内只要有一条带 `resource_refs`，整批退化为逐条事务 | 每条 1 写事务 + 2 次授权查询 | `server/mutation_routes.rs:59-63`、`:101-117` |
| 8 | 批大小与往返 | 8 条 / 请求（桌面一轮选 64 条）；每推完一批必须再发一次 `GET /v1/commits`；watch 用 `limit=1` 只做探测 | 1000 条 ≈ 141 次往返 | `protocol.rs:19-31`；`peer_sync.rs:10`、`:200-202`、`:305-311` |
| 9 | 历史存储 | `sync_outbox` + `sync_mutations.payload_json` + `sync_commits.canonical_json` 三份全留 | 体积 ∝ 编辑次数 | 非测试代码中无任何对应 `DELETE` |

热点 1 的索引事实：`SUM(CASE WHEN publication_state!='published' OR library_id!=?2 OR authority_id!=?3 OR epoch!=?4 …)` 需要逐行读 `library_id / authority_id / epoch`，而现有索引只有 `sync_commits_publication(publication_state, commit_seq)`（`migrations/0010_lan_sync_ledger.sql:96`），覆盖不到这三列。**已用 `EXPLAIN QUERY PLAN` 证实**（详见 D30）：计划为 `SEARCH sync_commits USING INTEGER PRIMARY KEY (rowid<?)`，即逐行读表的范围扫描，`ANALYZE` 后不变；合成规模测试显示单次耗时随日志长度线性增长（1 万条 2.7 ms、10 万条 26.5 ms），水位点查恒定 0.002 ms。

### 主机在线提交日志的回收边界

迁移 0032 已提供独立快照基线及归档、恢复克隆表。快照可以从基线续放已发布提交，24.2 在三个切点验证了对象版本、资源清单、歌单成员、分设备播放统计和摘要锚点。

截断前还须解决两个生产路径的依赖：

- 主机现有的 `sync_peer_cursors` 由从端本机应用提交页和快照时写入。真实主机库隔离副本中有 2 个有效授权从设备、0 条游标，主机无法从该表确定全部从设备已耐久应用的前缀。
- 主机确认对象、重放已发布回执及分配下一序号会读取 `sync_commits`。可信恢复按从 GENESIS 到独立锚点的完整链验证目录证据，并可用验证过的原文重新投影该表。隔离副本中 1140 条在线已发布提交均有对应恢复原文。删除在线行可减小在线日志和快照重放成本，总库体积仍受保留证据影响。

### 约束

- Core 保持跨平台、与 UI/播放器无关；平台能力通过既有端口接入。
- `PRAGMA synchronous = FULL` 与单写者 actor 是既有持久化保证，不得为性能牺牲。
- 恢复的严格性边界（启动 + 用户显式恢复）不得放宽；`library-durability` 的 LD-02/LD-06 语义不变。
- 数据库 schema 与迁移不变；LAN 线协议为支持批量 mutation 推进版本，并维护旧客户端拒绝/降级与兼容矩阵（见 D22）。**D37 是 schema 例外**，包含已落地的基线迁移和主机耐久应用水位的追加迁移（见 D37 与 Migration Plan）。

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
- 物化与检查点发布按批/页合并，成本随增量而非全库。
- 播放计数合并耐久提交，保留幂等且不重复计数。
- 冷启动先增量追赶使首屏可用，严格字节审计在后台/空闲继续。
- 覆盖快照压缩可扩展，不长时间空转或阻塞媒体发布。
- 协议级批量变更提交与协议版本推进，并维护旧客户端拒绝/降级与兼容矩阵。
- 细分资源发布/存储锁粒度与可配置分片刷盘，使多 peer 与控制操作不互相无限等待。
- 清理残留暂存与卡住资源，并把 Windows 与真实 LAN 的时延/吞吐纳入验收。
- 主机发布校验的成本为 O(1)，不随已发布提交数增长（发布水位持久化）。
- 空闲同步不产生周期性数据库访问与定时唤醒：主机 hold 期间零 DB、从端持轮询期间零定时器。
- 同步连接（TLS 与连接池）跨轮复用，稳态下每轮零握手。
- 推送路径不逐条查询时间戳；主机读页对每条已发布提交只做一次权威校验。
- 变更提交的往返数与写事务数按批摊销，含资源引用的批不退化为逐条事务。
- 只有所有有效授权从设备都确认耐久应用的前缀才可退出主机 SQLite 在线账本。快照重放从基线起算，首次引导与幂等语义保持一致。

**Non-Goals:**

- 不放宽恢复的严格性边界，不改变 LD-02/LD-06 的恢复语义。
- 不改变配对与授权规则、冲突裁决、墓碑与别名语义，也不改变每条变更的稳定事件身份、确认结果与幂等语义；为支持协议级批量变更提交，允许推进 LAN 线协议版本并拒绝/降级旧客户端（见 D22），但批量不改变变更语义。
- 不处理与同步无关的数据库打开基线成本（每次打开整库备份 + `PRAGMA quick_check`）；那是独立议题。
- 不回收已覆盖的操作回执。回执同时是操作幂等凭证（`read_operation` / `operation_status` 依赖它回答「同一操作身份是否已提交」），回收需要独立的保留窗口与崩溃一致性设计，不能顺手加一次 `unlink`。
- 不修 `UnauthorizedPlayStatsBucket` 的**生产者**缺陷。域层的判定本身是正确的安全边界（提交者只能声明高于主机已确认值的**别的设备**的桶，见 `domain/sync.rs:502-534` 与 `tests/sync_domain.rs:528-572`）；可疑之处在 baseline 用本机身份把所有设备的桶入队（`sqlite/sync/sync_baseline.rs:237-275`），以及解绑/换 epoch 时未清 `sync_device_play_counts`（`sync_ledger.rs:30-51,147-184`）——那是数据正确性问题，应单独开 change。本 change 只保证这类已终结记录不被反复扫描。
- **不把变更 payload 改成 delta / patch**。LWW 仲裁需要完整对象值，摘要链、冲突恢复与别名重映射都建立在完整 payload 上。D37 只回收 SQLite 在线日志的已发布前缀。
- **不缩短长轮询预算、不提高轮询频率**（25s watch / 10s 兜底 / 5s→60s 退避的既有节奏不变）；空闲成本来自轮询本身，方向是事件驱动而不是调参。
- **不省掉从端的摘要链校验**（`sync_apply.rs` 的 `verify_commit_chain`）。那是唯一的分叉检测；去掉后主机日志被篡改或错位将静默生效。D35 只减少**主机侧**的重复校验。
- **不把「确认落盘」从 ACK 前移到 ACK 后**。`sync_inbox` 的「同 ID 同内容返回原结果」依赖先落盘；重放幂等与 receipt 语义都建立在它之上。
- **不引入 peer-to-peer 转发**。星形 + 主机裁决是这套设计的信任根，省带宽不该动它。
- **不为了省 CPU 合并对象与媒体水位**。现有「对象先落库可见、媒体随后按哈希下载」是刻意的：慢传输不能阻塞元数据可见性。
- D37 保留 `sync_inbox`、未确认队列、`sync_mutations`、`sync_outbox`、`library_recovery_records` 及资料库目录中的完整恢复证据。目录压缩和其他历史表的回收需另行设计。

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

**实测回填（2026-12-14，打包版 `.app` @ `a473555a`）**：41 首媒体发布（扫描窗口约 108.5 s）中 `replay_chain` 95 次 / 9,782 ms（均值 103 ms）、`snapshot_load` 355 次 / 9,615 ms（均值 27.1 ms）、`catch_up_projection` 11 次 / 293 ms；`replay_cache_hit` 10 次、`replay_cache_miss` 1 次。按 41 次媒体发布折算：约 **2.3 次整链重读、8.7 次快照加载（约 234.5 ms）/首**；快照加载合计约占扫描窗口 **8.9%**，不是「每次提交 2–3.4 s」的主体，主体在逐提交物化与目录提交。安装版扫描入库路径没有 `directory_commit` trace，严格「快照加载 / 目录提交」比例无法给出（本地收藏编辑的目录提交 p50 约 160 ms，仅作量级参考）。结论：D13 的缓存复用仍成立（命中 10 : 未命中 1），但「快照重读是主体」的假设不成立，12.3 按原计划继续，不需要因主体来源调整 D13 范围。详见 [#issuecomment-7694962781](https://github.com/zsxink/Echo/issues/192#issuecomment-7694962781)。

**关联调查项**：每批 16 个媒体之后的约 3.5 分钟空转，时间上与活动提交数超过 `WINDOW = 32` 后 `catch_up_projection` 触发的覆盖快照压缩（`checkpoint::compact`，`durability.rs:297-300`）吻合。12.8/16.1 已实测：媒体 compact 1,662 ms、元数据 compact 2,688 / 8,287 ms，相对 210 s 空转分别为 0.79% / 1.28% / 3.95%，均 <50%，结论见 D21。

**判定规则**（让上述「决定」有明确口径，而不是留给实现时的临场判断）：若单次压缩耗时占每批空转时长的 50% 以上，则按 D21 在本 change 内实现压缩优化（增量发布/后台化/调窗口），不再另立 change；若低于 50%，则在 12.8 的验证里记录结论并关闭该调查项。压缩的优化方向（全量重写 vs 增量发布、GC 时机、后台化）与「复用缓存」是两类问题，不在本 change 内混做。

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

### D17. 物化与检查点发布按批/页合并

**现状（基线实测）**：`catch_up_projection`/`project_directory_head_tx` 的 `Materialize` 对每条提交单独物化并发布检查点（每 `WINDOW=32` 提交压缩一次覆盖快照）。S4 远端 64 首 apply 本身 58 ms，但下一周期追赶物化 3.14–3.79 s（49–59 ms/首）；S3 冷启动严格恢复 1,420/9,940 条记录 29.6 s/190 s，其中逐字节审计仅 0.32 s/1.04 s、只读回放 117 ms。成本几乎全在物化与检查点发布，不在审计或读链。

**选择**：对一页/一批已确认提交只做一次材料化与一次检查点发布：`catch_up_projection` 接受一批提交、在单次 `begin_edit(materialize)` 内物化；`project_directory_head_tx` 对整批只物化一次。保留每提交的 journal 正文与可恢复性；投影仍可滞后于目录（LD-01）。

**备选**：仅复用重放缓存（D13，已做，只省读取不省写盘）；引入按分片内容摘要的跨调用缓存（改变「每次校验读字节」的信任模型，另案）。

**约束**：不破坏 LD-01/LD-02/LD-06 与崩溃恢复；每提交日志仍在；物化文件按内容寻址幂等；批大小有界。

### D18. 远端应用后追赶物化按页合并

与 D17 同根因：`catch_up_incremental` 目前对多提交逐条 `begin_edit`。改为按页/批合并为一次材料化；远端元数据 apply 本身已按页一次 SQL 事务（`apply_remote_page`），本项只合并其后的追赶物化。随 D17 落地即可获得收益；若 D17 未先做，可单独把 `catch_up_incremental` 的多提交合并为一次 `begin_edit`。媒体可用性本就延迟到下一周期，合并不改变可见语义。

### D19. 冷启动严格恢复分段推进

**现状**：启动仍走 `supervisor.run_recovery` 严格恢复；冷恢复成本 99% 在物化（见 D17 现状）。warm 严格审计仅 316 ms（1,420 记录）/1.04 s（9,940），审计本身不贵。

**选择**：启动先 `catch_up_incremental` 使首屏可用（与 D1 的后台恢复一致），严格字节审计在首屏后于后台/空闲继续；用户显式「重试投影」仍同步严格执行。严格恢复仍是审计既有字节的唯一边界。

**备选**：仅靠 D17 降低物化成本（仍阻塞首屏）；冷启动跳过审计（违反 LD-02/LD-06，不取）。

**约束**：LD-02/LD-06 语义不变；后台审计失败仍以可诊断状态呈现；D17 落地后冷启动成本随之下降。

### D20. 播放计数合并耐久提交

**现状**：S7 单条播放计数上报 p50 71.5 ms、每条 1 个耐久事务；16 条重试仍 16 个事务（93.6 ms/条）。

**选择**：把一批播放计数合并为一次目录提交与一次结果事务；保留 `record_qualified_playback` 的 `(session, song)` 幂等与 `PlaybackRetryStore` 的退避语义；离线与在线一致。

**备选**：只节流上报频率（仍逐条提交）；完全脱离目录（失去交叉验证，不取）。

**约束**：崩溃时整批重试但幂等不重复计数；LD-01 允许投影滞后。

### D21. 覆盖快照压缩可扩展

**现状**：活动提交数达 `WINDOW=32` 时 `checkpoint::compact` 全量重写覆盖快照分片；S4 每批媒体后约 3.5 分钟空转疑似与之相关（12.8 先计时）。

**选择**：按 D13 的判定口径从既有 12.8 计时取值：若单次压缩占每批空转 ≥50%，在本 change 内改为增量发布分片、后台压缩或调整窗口；否则记录结论并关闭调查项。优化 MUST 保持覆盖 anchor 发布使 D13 缓存失效、以及崩溃恢复等价性。

**实测回填（2026-12-14，打包版 `.app` @ `a473555a`）**：媒体路径单次 `coverage_compact` **1,662 ms**（41 首扫描、`WINDOW=32` 提交后）；元数据路径 **2,688 ms**（63 条提交启动追赶）与 **8,287 ms**（480 条活跃提交触发的本地编辑强制压缩）。相对每批媒体之后约 210 s 空转分别为 **0.79% / 1.28% / 3.95%**，均低于 50% → **不另立 change，记录结论并关闭调查项**。备注：480 条活跃提交时的强制压缩会造成约 36 s 交互阻塞（该次 `begin_write` 合计 35,385.7 ms），不属 50% 判定口径，建议后续单独立项评估。详见 [#issuecomment-7694962781](https://github.com/zsxink/Echo/issues/192#issuecomment-7694962781)。

### D22. 协议级批量变更提交与协议版本推进

**现状**：从设备逐条（或至多 `MAX_MUTATION_BATCH=8`）提交，主机控制面限流 120 次/分钟（`server.rs`），512 条积压协议下限约 256 s（`replica.rs:123`）。

**选择**：推进 `PROTOCOL_VERSION`，新增/扩大批量提交端点与限流（按批量请求计），批量大小有明确上限；服务端路由与逐条校验语义不变。旧协议客户端连接升级主机时被拒绝或按明确规则降级，MUST NOT 写入已升级资料库或越权。维护兼容矩阵（见 `library-durability-protocol.md` 的独立兼容矩阵与 `lan-sync-recovery.md`）。

**约束**：批量不改变变更的稳定事件身份、确认结果、签名、摘要链、游标与冲突裁决；协议版本推进必须有旧客户端拒绝/降级测试与兼容矩阵更新。

**备选**：继续逐条（受 120/min 限流）；仅提高单进程内批量 8 的上限而不升协议（不足以覆盖限流问题）。

**Session/evidence compatibility (2026-12-06)**: LAN session PROTOCOL_VERSION becomes 3. COMMIT_PROTOCOL_VERSION remains 2 for mutation/commit bodies, digest domain and recovery evidence. Existing canonical bodies, digests and bindings are never rewritten. Pairing checks session version 3. Every authorized HTTP sync request carries x-echo-protocol-version: 3; the host rejects missing, old or unknown versions before entering any sync route, including reads, snapshots and resources, with unsupported_session_protocol. Health and pairing retain their existing separate checks. A retained bearer token cannot bypass this gate. New clients keep existing old-host batch fallback; bodies remain version 2. Tests cover fixed v2 evidence/digests, new commits, old-session rejection before storage access, and successful v3 batches.

### D23. 传输与控制的锁粒度

**现状**：客户端全局 `PUBLICATION_LOCK`（`application/remote_resources.rs:19`）、`FileResourceStore` 单 Mutex 跨 peer/binding（`echo-sync/src/resource_transfer.rs:144-147`）、provisioner `gate` 与 `cycle` 覆盖整个同步周期（`sync_provisioner.rs:114`、`sync_runtime.rs:426`），使多 peer 与「暂停/立即同步」互相等待。

**选择**：按 binding/peer 细化发布与存储锁，使不同从设备与不同绑定互不阻塞；控制操作对整周期等待加明确上界或可中断，并在超时返回明确错误。同一资源的发布仍串行、journal 仍原子。

**约束**：不放松同一资源/绑定的串行化正确性；用并发与取消测试锁住；不得引入死锁（目录锁与写队列不得彼此等待）。

**实现边界（2026-12-06）**：Core 发布接口没有网络绑定或 peer 身份，按 `(LibraryRootId, ObjectKey)` 使用跨实例共享的弱引用锁表；同对象串行，不同对象或根可推进。不同对象若选择同一目的路径，仍由既有 `(root, normalized_relative_path) WHERE released=0` 活动 claim 唯一约束排他；claim 只在文件发布与最终校验完成后的 finish 事务中释放。批次按稳定对象顺序去重取锁，锁覆盖 `finish_batch`；锁前读取身份，取得锁后重读并复核。资源缓存按 binding 隔离生命周期读写锁，再按内容哈希取资源锁；不同 peer 的不同资源可并行，相同内容仍串行，清理取得该 binding 的排他锁。活动上传数量的检查与 part 创建另有短临界区，仍保持容量上限。弱引用表回收闲置键，不新增常驻轮询。

普通 `pause` 与 `sync_now` 的 transition/cycle 排队及暂停所需 worker join 共用 5 秒控制等待预算；超时返回既有 `Busy`，保留未结束 worker 供重试，不使用退出专用 detach 语义。暂停成功后才持久化 `Paused`，已准入的耐久周期不按排队预算截断；完成结果先提交状态并通知，收尾锁争用不吞结果。主机广告析构仍有既有最多 2 秒 mDNS 有界清理成本。Native provisioner gate 独立限制为 5 秒并观察取消。异常 root mismatch 会取消并 fence 旧会话、保留未结束任务，返回 `LibraryUnavailable`，不写新根的同步意图。

活跃 binding 的缓存维护仅在能立即取得排他锁时清理。争用返回 `WouldBlock`，当前周期让出，由后续周期重新识别可清理的缓存，避免一个排队的维护写锁挡住其他资源的传输。退役 binding 的整分区删除仍等待排他锁。异常根切换在停止旧主机时立即关闭其请求准入，配对撤销由运行时追踪的清理线程执行，并沿用控制操作的剩余预算。旧会话保持隔离，成功撤销后才释放旧会话身份。超时保留线程，撤销失败保留登记项供重试。普通停止给配对清理 5 秒，退出沿用剩余退出预算。

### D24. 分片传输刷盘频率

**现状**：`ResourceTransferPort::write_chunk` 逐片同步 `.part`、同步并发布检查点。现有 `PUT` 的客户端在成功响应中要求找到该片的耐久确认，上一片返回后才发送下一片。本地下载也逐片写检查点。

**选择**：上传使用可选的批分片请求，接收端复用同一个有界分片组写入入口。本地下载仍逐片请求既有校验过的字节范围，在内存中收齐一组后交给本地存储，每组刷盘并发布一次检查点。桌面装配通过 `ECHO_LAN_RESOURCE_BATCH_CHUNKS` 选择每组 1–4 片，未配置或值无效时使用 2 片，值为 1 时使用原逐片路径。每组原始媒体数据最多 16 MiB，客户端每个传输同时只持有一个组，批尾按实际片数提交。

**线格式与限额**：新增 `PUT /v1/resources/{upload}/chunk-batches`，媒体类型为 `application/vnd.echo.resource-chunk-batch.v1+octet-stream`。二进制体由一字节的分片数（1–4）、依次数量的描述符（索引 `u32` 大端、数据长度 `u32` 大端、32 字节原始 BLAKE3 摘要）、以及按描述符顺序拼接的媒体字节组成。索引严格递增且允许跳过已确认的片，单片仍最多 4 MiB；含描述符的请求体上限是 16 MiB + 161 字节。解析拒绝重复索引、缺字节、多余字节和超限；不按 JSON/base64 扩大媒体负载。端点沿用既有 TLS、会话版本、bearer、binding、upload owner 和响应前授权复核，既有资源速率预算按本批的实际片数一次性扣除，批量不提高同一设备的字节预算。网络体有独立大小上限，验证后才把存储工作交给 blocking executor。

**持久确认**：在既有资源锁下重读同一个上传的声明，先校验整组索引、期望长度、逐片摘要和已确认重试的字节一致性，再写入本组尚未确认的范围。数据同步成功后，使用既有原子替换流程同步并发布一份检查点，包含此前和本组确认的索引。正常成功响应沿用 `TransferProgress`，未完成上传的响应必须包含本组所有索引；若资源已发布，则返回经过重试内容校验的完成状态。纯校验失败不改写暂存数据；写入或刷盘失败不返回成功。重开从耐久检查点取已确认集合，不把暂存文件中已写过的区间当成确认。若检查点替换后发生同步错误，重试须重新建立它的耐久性才能报告新增索引。最终完成仍校验资源全长、整文件摘要并用内容哈希原子发布。重复请求、确认响应丢失与崩溃后续传收敛到同一个上传身份和同一份内容。

**兼容性**：这是 LAN session v3 内的可选传输能力，突变与提交的 evidence v2、既有逐片 `PUT`、下载范围和检查点格式保持原样。旧客户端继续逐片上传给新主机。新客户端只在批端点明确不可用时回退到逐片上传，包括无路由的 `404`、方法未实现的 `405`，或指定的 `501 resource_chunk_batches_unsupported`。`404 resource_not_found` 表示上传不存在，和授权、会话版本、绑定、摘要、限流、容量、传输、存储错误及不完整成功响应一样直接返回。回退沿用相同上传身份，只发送当前检查点缺失的分片，不探测其他资料库。新增能力继承 D22 的旧会话限制。归档前更新协议兼容矩阵与恢复说明，包含可关闭批处理的配置和回退条件。

**实现与验证边界**：`echo-sync` 的 HTTP 适配器和本地资源存储复用组写；端口遵守 §2.1 方法上限，批端点只在存储支持整组耐久写入时启用。Core 的目录持久提交、SQLite 投影和媒体发布仍遵守 LD-01/LD-02/LD-06。用可控故障证明每个非空新组一次数据同步、一次检查点发布，故障或重启仍保留上批确认结果，尾组及同批重试只发布一份资源。加路由和客户端回归覆盖越界/损坏批、接收方撤销授权、按片扣限额、旧端逐片、新端对旧主机回退及业务错误不回退；用 `cargo test -p echo-sync resource_transfer`、`cargo test -p echo-sync --all-features` 和 `cargo test -p echo-app sync_provisioner` 验证。

### D25. 其余严格恢复调用方按语义降级

**现状**：删除意图（`application/delete/intent.rs:100,363`）、扫描收尾（`application/scan/durable.rs:39,324`）、启动 boot catch-up（`application/boot.rs:138`）仍走严格恢复。

**选择**：逐项按产品语义评估——启动 boot catch-up 可改为先增量后严格（与 D19 一致）；删除意图与扫描收尾若其正确性要求严格审计则保留严格并在任务中记录理由，若可用增量则不降低其失败可见性。

**约束**：不改变「严格恢复只在启动与显式恢复」的边界语义，除非该项自证等价；每项改动配对应测试。

**调用方核对（2026-12-07）**：删除意图读取/远端墓碑取代只消费可信提交链中的意图载荷；扫描快照恢复身份仍逐条核验当前 claim 的资源，扫描收尾仍按原提交顺序投影并保留 `LibrarySavedPending` 错误。这四处均用 `replay_projection(Materialize)`，无需审计无关既有文件。启动按 D19 先增量后后台严格审计，不支持延后的适配器保留启动期严格路径；用户显式恢复仍使用严格 `catch_up`。本任务没有再保留其他运行时全库严格调用，也不减少资源发布/删除本身的对象级检查。

### D26. 残留暂存与卡住资源的清理

**现状**：`discard_staging_path` 只删暂存文件不删 `echo/tmp/<operation-uuid>` 父目录（33 个残留来源已确认）；未完成发布集合每周期进入 `publish_remote_resources`，`Planned` 且无暂存字节时返回 `Ok` 不前进也不报错（56 MB FLAC 疑每周期重试）；同步意图 `stopped` 不门控本地耐久写入（播放计数、扫描、封面仍写 `echo/transactions`，代码层面已确认属本机写入）。

**选择**：发布完成后删除空的 `<operation-uuid>` 父目录并做有界 GC；卡住的 `Planned` 资源要么按退避重试并有日志、要么在明确不可恢复时终止并报可诊断状态；`stopped` 下的本地写入在文档与日志中说明为「本机耐久写入，不受同步意图门控」，不误判为同步流量。

**约束**：清理只删可证明属于已完成发布的暂存；不误删未知来源暂存；不改变本地写入的持久化保证。

**实施边界（2026-12-07，独立审查后修订）**：SQLite 通过 UUID 主键每轮只读最多 16 条物理记录，再筛选本根的已完成 journal；空匹配页仍推进扫描游标，追平后停止查询，发布完成重新标脏，根切换重置游标。不新增索引或迁移。清理使用独立的历史完成记录只读能力，保留正常 journal 读取的当前声明校验及六方法上限；Core 在对象锁内重读历史记录，验证根、对象、完成状态和暂存父 UUID 与 operation 一致。文件系统可选 `prune_staging_parent` 能力只检查 marker 所属的确切父目录，拒绝链接和越界，不使用会枚举同级目录的创建路径解析；每个父目录一次原子 `remove_dir`，不删除未知或非空目录的字节、不全库哈希。

主机及从端按对象隔离明确的缺资源结果，其他对象继续推进；缺资源声明按 5/10/20/40/60 秒退避，期限按根、binding、对象和声明隔离，本机观察到新声明或耐久缓存完成时立即允许重试。幂等完成请求不冒充新资源提示；远端单独补字节而无新声明或通知时，现有协议无法立即观察，沿用有界重试，不新增通知协议。真实授权、绑定、传输和存储故障保留原分类。实际发布任务在主/从路径（含部分成功及等待者取消）结束时标脏 GC。没有 wire、schema 或旧证据迁移；回归覆盖换版/墓碑后历史清理、分页实际扫描量、未知/异根身份、从端追平后再发布及对象级缺资源隔离。

有待重试对象时，同步循环按最早期限缩短现有长轮询或兼容等待。从端退避期间仍可使用本机校验通过的对应字节。同批其他对象完成下载时，缺资源对象继续等待自己的期限。从端继续为已发布对象刷新元数据。

### D27. 空闲周期指纹跳过（回归门禁，非优化目标）

**现状**：S2 已追平周期 p50 1.75 ms、0 事务、0 字节，空闲已达标。基于 `transactions_fingerprint` 显式跳过严格恢复在当前增量路径下已基本无额外收益。

**选择**：把「已追平周期 0 耐久事务、写锁占用 <~1s、空闲 CPU < 单核 1%」保留为回归门禁，而非本 change 的优化目标；仅在真实 LAN 复测显示空闲周期仍有可测成本时再评估显式跳过。

### D28. Windows 时延与真实 LAN 吞吐复测

**现状**：Windows 回环下「已确认变更约 1 秒内被发现并应用」实测 p50 唤醒 1,500 ms + 应用 533 ms ≈ 2.03 s（macOS 462 ms）；资源环回 150–184 MB/s。均为同进程回环，非真实 LAN。

**选择**：在真实 LAN/Wi-Fi 上复测发现/应用时延与吞吐；针对 Windows 唤醒时延排查 keep-alive/长轮询唤醒路径（连接复用、poll 间隔），不以回环数字直接改协议。资源传输基线判定非瓶颈，压缩/分块级 diff/二进制协议只在真实 LAN 复测显示瓶颈后评估。

### D29. 验收扩展

在既有性能验收协议上增加：每批物化/检查点发布耗时、播放计数批量提交耗时、协议批量提交吞吐与限流表现、多 peer 并发与控制操作时延。保留空闲 CPU、已追平 0 事务、在线增量约 1 秒的既有门槛为回归门禁。所有新指标在打包版 A/B 对照并记录原始样本。

### D30. 主机发布校验改为持久化水位（O(n²) → O(1)）

**现状**：`mark_published`（`host_ledger.rs:401`）与 `mark_published_batch`（`:758`）在**写事务内**执行

```sql
SELECT COUNT(*),
       COALESCE(SUM(CASE WHEN publication_state!='published'
                      OR library_id!=?2 OR authority_id!=?3 OR epoch!=?4
                      THEN 1 ELSE 0 END),0)
FROM sync_commits WHERE commit_seq<?1
```

它校验的语义只有一个：「序号 k 之前全部已发布且 binding 一致」。而 `SUM` 需要逐行读 `library_id / authority_id / epoch`，现有索引 `sync_commits_publication(publication_state, commit_seq)` 覆盖不到这三列，n 次发布累计约 n²/2 行。

**已用 `EXPLAIN QUERY PLAN` 证实（2026-12-05，任务 22.1 完成）**：真实库（`~/Library/Application Support/com.zsxink.echo/echo.sqlite`，连 `-wal`/`-shm` 一起 `cp` 到 `/tmp` 后只读，1,140 条已发布提交）上的执行计划为

```
QUERY PLAN
`--SEARCH sync_commits USING INTEGER PRIMARY KEY (rowid<?)
```

即走 **rowid 范围扫描、逐行读表**，`sync_commits_publication` 索引未被使用；`ANALYZE` 之后计划不变。补上 `AND publication_state='published'` 谓词后计划改为走 `sync_commits_publication`，但实测耗时与原形态相同（0.301 ms vs 0.300 ms）——因为 `SUM` 仍需回表读三列，索引覆盖不到，**加谓词不是解法**。

合成规模测试（复用真实库的行宽分布，行均 `canonical_json` 1,249 B / 最大 17.6 KB）：

| 已发布提交数 | 前缀扫描 | `sync_state` 水位点查 | 倍数 | N 次发布累计扫描 |
| --- | --- | --- | --- | --- |
| 1,000 | 0.068 ms | 0.0013 ms | 52× | 0.1 s |
| 10,000 | 2.669 ms | 0.0019 ms | 1,415× | 26.7 s |
| 50,000 | 13.324 ms | 0.0019 ms | 7,196× | 666 s |
| 100,000 | 26.545 ms | 0.0018 ms | 14,679× | 2,654 s |

单次扫描随日志长度**线性**增长，水位点查**恒定**，累计 O(n²) 成立。关键在于这些扫描位于 `TransactionBehavior::Immediate` 的**写事务内**（`host_ledger.rs:383`、`:718`），占用单写者锁——2,654 s 是纯持锁 CPU 时间。批量路径 `mark_published_batch` 每批只扫一次（`:758`，以 `first_sequence` 为界），故累计为 O(n²/B)，**仍是二次的**。

**选择**：把这个不变式从「每次重算」改为「持久化水位」。

- 水位存 `sync_state`（KV 表，`0005_sync_foundation.sql:31`），键按 `(local_root_uuid, library_id, authority_id, epoch)` 命名空间，值为 `published_seq`。**用 KV 表是为了零迁移**：给 `sync_commits` 加列会连带要求 `0020`/`0021` 的 `archived_*` / `recovery_*` 克隆表同步加列（本仓已有漏加克隆列的教训）。
- 发布时在**同一写事务内**断言 `published_seq == sequence - 1` 并推进；断言失败按原语义返回冲突。
- **自愈且永不乐观**：读取时若水位缺失，或水位与 `MAX(commit_seq) WHERE publication_state='published' AND <binding>` 不一致（换 epoch、换绑定、投影重建、恢复重放），则**回退执行一次原前缀扫描**并回填水位。水位只用于省掉重复扫描，不作为新的信任来源。
- 主机确认的增量捕获（D16 的 `export_sync_state_scoped`）MUST 包含该水位键；漏掉只会让恢复后的主机多付一次回退扫描，不会产生错误发布。
- 解绑 / 换库根时随 `sync_state` 的 `DELETE … WHERE key LIKE ?1`（`sync_ledger.rs:87`）自动失效。

**语义等价性**：原查询的唯一作用就是断言「序号 k 之前全部已发布且 binding 一致」，而发布本身严格按 `commit_seq` 递增，水位正是这个断言的充分必要表示。**不改 wire 协议、不改摘要链、不改发布顺序。**

**备选**：

- *只加覆盖索引 `(publication_state, commit_seq, library_id, authority_id, epoch)`*：把全表扫描变成索引扫描，仍是 O(n²) 累计，不解决根因；且索引体积随日志增长。
- *给 `sync_commits` 加 `published_seq` 列*：语义相同但需要迁移与克隆表同步，收益不更好。
- *补 `AND publication_state='published'` 谓词*：**实测无效**。计划改为走 `sync_commits_publication` 但耗时不变（0.301 ms vs 0.300 ms），因为 `SUM` 仍需回表读三列。

**证伪已完成（任务 22.1）**：`EXPLAIN` 证实为 rowid 范围扫描且随日志线性增长，本决策成立，22.2 起按上述方案实施。上表同时给出了回归门禁的基准值——10 万条提交下发布校验须从 26.5 ms 降到与水位点查同量级（< 0.01 ms）。

### D31. 长轮询改事件驱动，hold 期间零数据库访问

**现状**：主机 hold 住一个空页时，每 500ms（`commit_routes.rs:22`）做一次 `read_commit_page`（`spawn_blocking` + 池化读连接 + 读事务 + 空页 JSON 编码）与一次 `peer_is_currently_authorized`（又一次 `spawn_blocking` + JOIN）。25s 预算 = 每个 peer 约 50 次复查，空闲也要付。

**选择**：

1. 主机在**发布事务提交之后**广播（`tokio::sync::watch<u64>` 或 `Notify`）；hold 循环改为「等待通知 / 超时 / 取消」，期间**零数据库访问**。
2. 广播源必须覆盖**两条**发布路径：HTTP 批量提交路径（`mutation_routes.rs` 的 `publish_staged` 成功后）与主机本地编辑路径（provisioner 的 `confirm_local`）。`HostApiState` 由 `provisioner_trait.rs:54` 在**同一进程**构造，因此 notifier 可在 provisioner 内创建并同时交给 `HostApiState::new` 与 `confirm_local`，无需改 Core。
3. 授权撤销 / 解绑 / 换 epoch / 停止主机 MUST 主动唤醒并终止该设备的全部 hold。`peer_is_currently_authorized` 存在的意义正是「撤销对已建立连接立即生效」，用事件表达比每 500ms 查一次更准确。
4. **必须保留能力协商与回退**：从端用「主机是否在预算一半内提前返回空页」判定不支持 hold（`peer_sync.rs` 的 `WatchOutcome::Unsupported` → 10s 兜底轮询，`sync_runtime.rs:34`）。事件驱动后，主机在无新提交时仍 MUST hold 满预算、MUST NOT 提前返回空页；不支持广播的主机继续按 500ms 复查。

**约束**：不缩短长轮询预算、不提高轮询频率；不改变 25s watch / 10s 兜底 / 5s→60s 退避的既有节奏（`sync_runtime.rs:28,34,37`）。**「通知必须晚于发布事务提交」**——早于提交会唤醒 hold 并读到旧页，返回空页后被从端误判为 `Unsupported`。

### D32. 从端去掉 250ms ticker

**现状**：`peer_sync.rs:313` 在持长轮询期间用 `tokio::time::interval(250ms)` 检查 `take_local_wake()`，每秒醒 4 次，CPU 无法进入深睡。

**选择**：本地写入唤醒本来就是 channel，直接 `select!` 在 `recv()` 上（保留取消分支与 watch 分支），去掉 ticker。

**约束**：不得改变「watch 开始前已提交的本地写入立即消费」（`peer_sync.rs` 的 `take_local_wake()` 预检）的语义；取消与 `WatchOutcome` 的三种结果不变。

### D33. runtime 与 LanClient 提升到 SyncRuntime 生命周期

**现状**：每轮 `synchronize_peer` 新建 `LanClient`（`peer_sync.rs:64` → `client.rs:107-125`，新 TLS 配置 + 新 reqwest 连接池，`pool_idle_timeout(10s)`）与 `current_thread` tokio runtime（`:84-87`），连接池不跨轮。

**选择**：把 runtime 与 `LanClient` 提升到 `SyncRuntime` / provisioner 生命周期，watch 与 cycle 共享；凭据轮换、解绑、换证书、换绑定时重建。

**约束**：TLS 证书 pinning 与 bearer token 语义不变（token 只在内存、不进错误、不落日志）；**不得跨绑定复用客户端**；不得因复用而延长 token 的存活期。

### D34. 推送候选的时间戳 N+1

**现状**：`replica.rs:168-180` 对每条候选单独调 `queue.local_mutation_changed_at_ms`（`sync_queue.rs:92-109`，每次一个读连接 + 一条 SQL）；桌面一轮选 64 条候选（`peer_sync.rs:10`）⇒ 64 次查询。

**选择**：`pending_local_mutations`（`sync_queue.rs:188`）的 SELECT 顺手带出 `created_at`，候选结构携带该时间戳（`MutationCandidate` 增加冻结时间戳字段，或新增携带时间戳的候选 DTO），推送路径不再逐条查询。

**约束**：**`changed_at_ms` 仍必须是入队时冻结的值**（LWW 仲裁时钟，wire 上即 `changed_at_ms`），MUST NOT 改成推送时刻或主机接收时刻——那是「主机旧值永远赢」那类回归的根源。端口方法数受治理门 §2.1 限制（公共 trait 最多 6 个方法），若需新增端口方法必须先合并腾名额（3.1 已有先例）。

### D35. 主机读页只做一次权威校验

**现状**：同一页被**双重**校验——core 读路径 `published_commit_page`（`host_ledger.rs:496-527`）逐行校验序号连续并重算 `lan_commit_digest`；server 编码路径（`commit_routes.rs:126-146`）又把 `canonical_json` 重新 `serde_json::from_str` 成 `CommitDto`、`validate_mutation`、`validate_resource`、重算 `commit_digest`、再重编码测长。同一页被每个拉取的 peer 各付一次。

**选择**：主机侧只保留**一次**权威校验（保留 core 读路径的摘要链与连续性校验——它与 anchor 检查同处一处，是「主机库自检」），server 编码路径不再重算 digest、不再「解析成 DTO 再重编码」，改为按 `MAX_SYNC_PAGE_BYTES` 字节预算直接拼装已验证的 `canonical_json`；`validate_mutation` / `validate_resource` 保留一次即可。

**约束**：

- **从端的摘要链校验 MUST 保留**（`sync_apply.rs` 的 `verify_commit_chain`）。那是唯一的分叉检测，去掉后主机日志被篡改或错位将静默生效。
- 放弃主机侧第二次自检的后果是「主机库的行被外部篡改」从主机侧提前发现，变成从端校验时报错。**这是有意接受的取舍**，须写进风险并由从端错误可诊断性兜底。
- 字节预算与 `more` 续传标记语义不变；空页仍走读连接路径。

**备选**：*每页只校验首尾两条*——不完整，摘要链的中间断裂检测会失效，不取。

### D36. 批量提交路径补齐（并入 D22 的协议版本推进）

**现状**：`MAX_MUTATION_BATCH = 8`（`protocol.rs:21`）而桌面一轮选 64 条（`peer_sync.rs:10`）⇒ 8 个串行 POST；`mutation_routes.rs:59-63` 只有**整批 `resource_refs` 全为空**才走 `stage_fresh_peer_batch` 单事务，批内只要有一条带资源引用就整批退化为逐条 `confirm_one`（`:101-117`，每条一次 `spawn_blocking` + 一个写事务 + 两次授权查询）——含媒体变更（新增歌曲）的场景恰好全部命中退化路径；每推完一批必须再发一次 `GET /v1/commits`；watch 用 `limit=1` 只做探测然后丢弃、下一轮重拉（`peer_sync.rs:305-311`）。

**选择**（在 D22 的协议版本推进内落地，**不另立协议变更**）：

1. 批大小 8 → 64，并按 `MAX_MUTATION_BYTES` 字节预算切批（`protocol.rs:19-25` 已有单条 1 MiB 上限与 `MAX_MUTATION_BATCH_BYTES`），不再按条数硬切。
2. **含 `resource_refs` 的批也走单事务**：把资源完成校验（`verify_complete`）提到批前一次做完，批内仍是一个事务。
3. **push 的 ACK 响应捎带 commit 页**，把「推完再拉」合并；保留 `more` 续传标记与旧主机的空页回退。
4. **watch 不再用 `limit=1` 当探测器**：直接取 `MAX_PAGE_SIZE` 并把页交给下一轮应用。

**风险与约束**：

- 批内部分失败语义必须能表达「第 k 条被拒、前 k-1 条已确认」；`MutationAck[]` 已是数组，语义上够用，但 `stage_fresh_peer_batch` 的「全新批」判定与 `prior_confirmation` 的 **retryable 判定顺序必须一起复核**（`host_ledger_apply.rs:73-113`：retryable 必须排在 digest 比较之前，否则重锚后的同身份重发会被误判为「同身份不同内容」）。这条链路历史上出过静默吞参数的假绿，必须配针对性测试。
- 批量 MUST NOT 改变每条变更的稳定事件身份、确认结果、签名、摘要链、游标与冲突裁决；限流按批量请求计（D22）。

**23.2 线格式补充（2026-12-07）**：新从端可在现有 `POST /v1/mutations/batch` 附带 `after`、`previous_digest` 和 `limit` 查询参数，声明当前提交锚点和页上限。新主机仅对有效请求返回 `{acks, page, more}`；未请求、参数不可用或提交后页读取/编码失败时保留原 ACK 数组，从端随后独立拉取。旧主机可忽略查询参数继续返回原数组；旧从端不请求该扩展，响应仍为原数组。session v3 与 commit evidence v2 不变，不迁移绑定或持久资料。

捎带页与 GET 页适用相同摘要链校验，且客户端 MUST 核对请求锚点、该批 binding 和请求页上限；未请求的非空页及不匹配的页 MUST 报协议错误，不能默默接受或以回退掩盖错误。合法空页视为需要独立拉取；缺少 `more` 时按可能有后页继续。分片提交或重锚重试以最后一次响应为准，较早页不得遮蔽后续缺页；正常批、既有回执重放及逐条兼容确认结束均可捎带。页读取与编码完成后再次校验授权，已撤销设备不得收到提交页。可选扩展失败不回滚已耐久确认；后续按原身份重试。

### D37. 按耐久应用水位回收主机 SQLite 在线提交日志

**范围**。只截断当前本地根及绑定的 `sync_commits` 已发布前缀。目录原始提交、SQLite `library_recovery_records`、已确认和待确认的 `sync_mutations` / `sync_outbox`、`sync_inbox`、`sync_conflicts`、`sync_object_versions` 和别名完整保留。验收只要求在线行与快照重放工作随未回收后缀收缩。记录整个 SQLite、WAL 和目录体积供解释，容许恢复证据继续随编辑历史增长，以及删除后数据库页仅进入可复用空间。

**从设备确认**。提供幂等的已认证 `POST /v1/commits/applied`，请求体为 `(binding, sequence, digest)`。从端在已校验提交页或完整快照通过目录耐久提交并推进本地已应用检查点后，才在既有同步执行机会报告最新检查点。合并同一同步周期的多个进度，首次建立或恢复连接时可从本地耐久检查点恢复待报告状态。媒体后续下载沿用独立水位。失败或响应丢失可在既有重连、同步与退避机制下重发，重复确认不产生额外存储写入。纯下载从设备无需推送 mutation 即可报告。GET 分页与 watch 仍为只读，hold 期间不读取数据库，不为确认引入空闲 ticker 或心跳。

**主机水位**。水位专用于当前本地根、LAN 绑定、从设备身份和当前授权实例。主机从已认证会话识别从设备及授权实例，在 writer 内重核当前授权和绑定，校验序号不超当前连续已发布水位，并匹配该序号的权威摘要。与当前水位同序号且同摘要的请求幂等成功且不写入，较低的有效重发不回退水位，同序号摘要冲突、未知或未来序号以及错绑定拒绝更新。撤销、解绑或重新授权后不得沿用旧授权实例的水位，归档、恢复或切根也不得将水位转给其他上下文。采用追加迁移存储主机侧水位，沿用 0032 的根/绑定和克隆边界；既有授权初始化为未报告。已有 `sync_peer_cursors` 保留从端角色语义。

**截断事务**。默认关闭的独立主机开关只控制删除，验证和确认协议与开关解耦。开启后仅在既有同步或维护触发点安排回收，不在长轮询中执行。writer 事务内重新读取当前有效授权集合与各自水位，缺确认按 GENESIS 计，零有效授权跳过。以全部有效授权的最小水位为上界，H 必须落在已验证的连续发布前缀且大于现有基线。原子保存 H 的折叠对象记录与 `CommitCheckpoint`，并仅删匹配绑定且 `publication_state='published'`、`commit_seq ≤ H` 的行。任何失败回滚两项。基线来自既有全链校验与折叠逻辑，计算结果与 GENESIS 全量重放逐字段等价，包括 `merge_play_stats`、对象版本、墓碑和媒体清单。基线继续与快照传输会话分离，媒体保留从当前有效的已发布资源引用和既有未完成传输记录推导。即使本机 pending 投影覆盖了当前已发布值，回收前缀中仍被当前已发布对象引用的原件也须继续可供新快照；基线自身不登记传输期资源引用，不长期保留已失效的引用。

**在线续跑与重新引导**。基线 H 是有效拉取锚点，摘要由基线提供。已验证属于回收前缀的 H 以下锚点返回可识别的 `snapshot_required`；未知锚点、错误摘要、跳号保持各自原有失败处理。必要时从可信保留证据按绑定及序号核对历史摘要，禁止把任意低序号当作合法回收锚点。主机发布校验的前缀从 H 开始，下一序号、上一摘要及已发布页与快照在后缀为空时也以 H 为底。确认对象查找必须保留已确认作者、版本与墓碑；已发布回执重放必须仍可核对原操作身份、候选摘要、已发布结果与提交锚点。当前对象、已发布旧确认与计划中的媒体均须维持原处理语义，不能借在线行缺失将已有对象或回执当作首次见到。新版从端收到 `snapshot_required` 后使用同绑定快照重新建立耐久检查点，保留本机资料、未确认队列、冲突状态及可恢复的部分传输，成功后继续增量；失败不得推进检查点。只允许已验证的明确回收错误触发此流程。

**普通恢复与可信重建**。正常启动、同步追赶、同根重启及既有切根恢复在已提交基线与当前绑定、独立锚点相符时保留回收范围，确立证据所需的检查仍执行，已验证的历史前缀不再反复补回在线表。对已确认状态、凭证、冲突和别名的恢复，可查可信目录保留事实。SQLite 基线只作已提交的在线投影与边界标记，基线不能单独证明历史身份或替代目录事实。库损坏、丢失或用户显式可信重建时允许从原始证据回填在线历史，仍须经过既有完整链、绑定和独立锚点校验。缺少可信证据时走现有保守恢复，保留资料并禁止凭空继续信任旧会话。

**兼容与回滚**。保留 session v3 / evidence v2 和既有配对版本门。新客户端仅在 v3 会话上使用该扩展，既有仍可按 D22 降级到 v2 主机的绑定延续原同步路径。对现有 v3 主机只在确认端点返回空的 404/405 或显式不支持错误时降级，旧批端点回退规则独立；鉴权、绑定、摘要、协议及传输失败沿用既有分类。未实现水位确认的旧端按未报告计，旧端从 H 或其后有效锚点仍能增量同步；旧客户端遇到 H 以下已回收锚点时须升级至支持重新引导的版本，沿用既有配对和数据。关闭开关后停止新增删除，现有基线和回收边界继续生效。已截断 SQLite 只由理解基线的新二进制打开；确需回退旧二进制，先用可读备份或已验证的全量恢复流程恢复兼容的完整在线日志。首次启用须先通过重新引导、可信恢复和实际克隆库验证。

### D38. 主机本地编辑也走 group commit

**现状**：`confirm_local`（`sync_provisioner.rs:457`）逐条确认、逐条落盘，与从端的批量路径不对称。

**选择**：与 D17 / D20 同构，把一批主机本地待确认变更合并为一次目录提交与一次结果事务；保留每条变更的稳定身份、确认结果与幂等。

**约束**：不改变 D4 / 任务 5.1 已达成的结论（`advance_rejected_local_mutations` 移出逐条确认循环）；不改变拒绝语义（`rejected` 不复活为 `pending`）。

### 性能验收

使用变更前与变更后的打包版，在同一对设备、相同网络、磁盘、曲库快照、缓存条件与前台操作节奏下对照。至少覆盖 Windows 从设备，分别运行已有绑定的纯元数据积压和包含多个发布批次的媒体积压。每轮还原相同起点，每种负载至少运行 5 次。记录页数、对象数、字节数和缓存状态，并采集新版同步关闭时的前台对照。

- 同步耗时从触发积压同步计至目标游标及所需媒体全部可用。记录各负载的中位数、元数据提交数/秒、媒体对象数/秒与 MiB/s。媒体耗时中位数较改造前至少下降 10%，纯元数据耗时中位数至多比改造前高 5%。
- 分别记录从写者入队到开始执行、写者执行、SQLite 事务、纯链校验及目录提交的时长；区分媒体与元数据目录提交。两类负载的同步写者执行 P95 均须低于各自的改造前基线。
- 每种负载中，收藏保存与曲库查询各采集至少 100 次端到端操作。各自 P95 须同时落在改造前同步中对照和新版同步关闭对照的容差内，容差为对应基线的 10% 或 10 ms 中较大者。持续播放同一本地队列，记录播放错误与非预期中断，验收要求为零。
- 记录构建版本与原始样本。墙钟阈值用于真机验收，CI 验证事务边界、并发与重试语义。另外按既有规格复验在线增量变更约 1 秒内被发现并应用。
- 额外记录每批物化/检查点发布耗时、播放计数批量提交耗时、协议批量提交吞吐与限流、多 peer 并发与控制操作时延，作为 D17–D24 的改造前后对照（见 D29）。
- 额外记录 D30–D38 的对照：主机发布校验的累计扫描行数（发布 1 万 / 10 万条提交）、空闲 60 s 内主机数据库查询次数与从端线程唤醒次数、稳态每轮 TLS 握手次数、推送 64 条候选的数据库查询次数、主机读页 CPU 与拉取 peer 数的相关性、每千条变更的 HTTP 往返数与写事务数（含资源引用的批与纯元数据的批分别记录）、`sync_commits` 在线行数与快照实际重放行数、`library_recovery_records` / `sync_mutations` / `sync_outbox` 抽样行数，以及 SQLite/WAL 与目录证据体积曲线。**空闲时主机 DB 查询与从端定时唤醒的目标是 0**；发布校验的目标是 O(1)。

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
- **发布水位与实际已发布前缀不一致** → 若水位被写坏（多写了、或换 epoch 后残留），发布校验会放过一个实际未发布的行，或永久拒绝合法发布。缓解：水位键按 `(root, library_id, authority_id, epoch)` 命名空间；读取时与 `MAX(commit_seq) WHERE publication_state='published' AND <binding>` 比对，不一致即回退一次前缀扫描并回填；水位只省重复扫描，不作为信任来源；解绑随 `sync_state` 清理失效。
- **事件驱动长轮询漏发或早发通知** → 早于发布事务提交广播会让 hold 读到旧页并返回空页，被从端误判为 `Unsupported`（`peer_sync.rs`）而退回 10s 轮询；漏发（主机本地编辑路径未广播）会让从端等到 25s 预算耗尽才推进。缓解：广播点固定在发布事务提交之后；两条发布路径（HTTP 批量提交与 `confirm_local`）都接同一个 notifier，并用测试断言「发布后 hold 在短窗口内返回非空页」与「无新提交时 hold 满预算」。
- **撤销授权不再立即断开 hold** → 事件驱动后若撤销路径忘记唤醒，该设备会一直持有连接直到预算耗尽。缓解：撤销/解绑/换 epoch/停止主机 MUST 唤醒并终止该设备的全部 hold，并配测试断言撤销后 hold 在有界时间内返回未授权。
- **连接复用延长凭据存活期** → 提升到 `SyncRuntime` 生命周期后，bearer token 与 pinned 证书的存活期变长。缓解：凭据轮换、解绑、换证书、换绑定时强制重建客户端；不得跨绑定复用；token 仍只在内存、不进错误与日志。
- **主机读页放弃第二次自检** → 主机库的行被外部篡改时不再由主机侧提前发现，改为从端摘要链校验报错。缓解：保留 core 读路径的一次权威校验；从端错误保持可诊断；这是为省 CPU 有意接受的取舍。
- **批内部分失败语义重定义** → 从「逐条确认、遇拒即停」改成批事务后，若不能表达「第 k 条被拒、前 k-1 条已确认」，会出现已确认变更被重发或被拒绝变更被静默吞掉。缓解：`MutationAck[]` 逐条返回结果；`stage_fresh_peer_batch` 的全新批判定与 `prior_confirmation` 的 retryable 判定顺序一起复核并配测试（retryable 必须排在 digest 比较之前）。
- **快照基线与全量重放不等价** → 基线漏掉一个对象或 `merge_play_stats` 的跨提交合并结果不同，新设备会拿到不完整的资料库且不报错。缓解：基线内容与「从 GENESIS 全量重放」的结果逐字段等价的测试作为门禁；基线生成与截断同事务；截断前先在真实库上跑一次「基线 + 增量」与「全量重放」的逐行对照。
- **提交日志截断打断慢从设备或新加入** → 在同一事务重核当前授权及已报告的耐久水位，未报告计零，H 保留为有效锚点。确认 H 以下锚点确属回收时才返回 `snapshot_required`，新版客户端保留本机资料并重新引导。
- **基线常驻保留全部资源哈希** → 若把基线做成永不过期的快照会话，`sync_snapshot_resource_refs` 会永久保留全部资源哈希，挡住媒体回收。缓解：基线必须与传输期会话区分（标记列或独立表），基线不参与媒体保留；迁移必须同步 `0020` / `0021` 的克隆表。

## Migration Plan

- 无数据库 schema 迁移、无配置迁移；既有绑定、检查点、账本与资源缓存直接复用。
- **D30 的发布水位**存 `sync_state`（既有 KV 表），**不需要迁移**；键按 `(root, library_id, authority_id, epoch)` 命名空间，随解绑清理失效。
- **D37 的追加迁移**。0032 已建立独立快照基线和 `archived_*` / `recovery_*` 克隆表，已发布迁移保持字节不变。后续追加迁移建立主机应用确认水位并覆盖根切换、归档和恢复，历史授权的初始水位为 GENESIS。默认关闭截断，先交付能够读取基线、续跑和重新引导的版本。
- **LAN 线协议版本推进（D22 / D36）**：主机与客户端同时升级后使用批量提交（含资源引用的批、ACK 捎带 commit 页）；旧协议客户端连接已升级主机时被拒绝或按明确规则降级，不写入已升级资料库。兼容矩阵与旧客户端拒绝测试须在归档前更新（见 `library-durability-protocol.md` 独立兼容矩阵与 `lan-sync-recovery.md`）。
- **可选批分片端点（D24）**：沿用 session v3 和 evidence v2，既有资源传输检查点无迁移。旧客户端逐片上传，新客户端遇到缺少批端点的主机按 D24 回退；将组大小设为 1 可关闭批处理。
- 无新依赖（压缩/分块 diff 仅在真实 LAN 复测显示瓶颈后才评估，见 D28）。
- 回滚按变更边界处理。普通纯代码改动可回退，协议版本回退需配套重新发布客户端。D37 的运行时回滚先关闭截断，继续读取既有基线和后缀。回退至不识别基线的二进制前须用兼容备份或可信全量重建恢复完整在线日志。

## 后续候选（不在本 change 范围）

以下问题与同步相关，但属于独立的数据正确性修复或证据不足的调查，不在本 change 范围：

- **本机播放统计推送停滞与 `UnauthorizedPlayStatsBucket` 生产者缺陷**：2026-12-03 实测 Windows 从设备上 11 条 `play-stats` mutation 自 14:19 起始终为 `pending`，无任何拒绝或确认记录；SQLite 本机来源游标为 seq 18，耐久目录来源游标为 seq 11、待发队列为 seq 1–11，二者不一致。域层判定本身正确（提交者只能声明高于主机已确认值的**别的设备**的桶，见 `domain/sync.rs:502-534`），可疑之处在 baseline 用本机身份把所有设备的桶入队（`sqlite/sync/sync_baseline.rs:237-275`）与解绑/换 epoch 未清 `sync_device_play_counts`（`sync_ledger.rs:30-51,147-184`）。这是数据正确性问题，应单独开 change；本 change 只保证这类已终结记录不被反复扫描。
- **回收站 worker 退出时的无界 join**：`stop_producers` 停止 `TrashFinalizationWorker` 时无限等待其线程；需纳入统一截止时间并明确超时后的线程 detach 与资源安全边界。
- **退出期间线程数增长与满核线程调查**：线程数 39→198、栈顶 `NtReadFile` 的满核线程（任务 14.8），证据不足，需真机按线程名、模块与创建栈采样；不得仅凭 `NtReadFile` 栈顶修改同步实现。

> 原先列在「后续候选」中的**协议级批量 mutation、锁粒度、分片刷盘频率、覆盖快照压缩、`echo/tmp` 残留、卡在 `Planned` 的资源、`stopped` 仍写入、`transactions_fingerprint` 空闲跳过、其余严格恢复调用方**，以及 **Windows 时延 / 真实 LAN 吞吐 / 压缩与分块 diff 评估**，已按用户决定升格为本 change 的工作项（见 D17–D29 与 `tasks.md` 第 16–21 节）。

> 2026-12-05 的架构评审（同步成本模型：9 个热点）已按用户决定并入本 change，见 **D30–D38 与 `tasks.md` 第 22–25 节**：发布水位持久化、长轮询事件驱动、去 250ms ticker、连接复用、时间戳 N+1、读页单次校验、批量路径补齐（并入 D22）、提交日志截断与快照基线、主机本地编辑 group commit。评审中「明确不建议做」的六项已写入本文件 Non-Goals。评审原文与配图仍留在 `.tmp/`（未入 git）。

## Open Questions

- Windows 从设备的实测曲库规模、其 `echo/` 树是否同样泄漏操作回执，以及其日志形态（背靠背周期还是空闲）——影响 D5 的批大小取值与验收预算，不影响方案本身。
- 打包版与 debug 版在启动耗时上的差距——影响验收预算的数值，不影响任何结构性要求。
- ~~**D30 的前缀扫描是否真的走范围扫描**~~ —— **已关闭（2026-12-05）**：`EXPLAIN QUERY PLAN` 证实为 `SEARCH sync_commits USING INTEGER PRIMARY KEY (rowid<?)` 范围扫描，合成规模测试显示耗时随日志线性增长，O(n²) 累计成立。D30 按原方案实施，不降级。
- **D37 回收点的实际推进速度**。长期离线或缺少确认能力的授权从设备可能限制回收点，按真实样本记录停滞情况。本轮保持显式授权边界，自动降级策略留待另行评估。
