# Proposal

## Why

局域网同步一旦启用，就成了启动、打开设置和本地交互的阻塞源：本机作为主机时，每次启动都会在应用就绪路径上同步执行整套会话恢复（内含一次全库物化字节校验）；打开设置时，恢复状态查询又触发一次全库严格恢复，而该命令是同步执行的 Tauri 命令；Windows 从设备端为每个媒体文件产生多个写事务，并在持有本地数据库写锁期间做文件 IO，本地写入因此排队。同步是后台能力，不应成为让界面卡顿的操作。

2026-12-03 在 Windows 从设备（482 首）实测：`91304e46` 构建下媒体每个文件 12–20 秒，每批 16 个之后空转约 3.5 分钟；每次目录提交后的投影都重新读取并校验覆盖快照与材料化检查点的全部分片（当时共 860 个）。项目已有的重放缓存只覆盖写会话路径，只读重放与增量追赶两条路径未使用它。

2026-12-04 在 Windows 从设备安装版上补充实测：03:34–03:36 的约 2 分 20 秒内新可用 32 首、约 463 MiB，按实际可用提交量计算的端到端吞吐约 3.3 MiB/s；一个 8 文件、约 300 MiB 的批次在下载后仍经历约 1–2 分钟的 journal 发布与整批提交。下载后的发布、重复读取/哈希、目录刷盘与投影是当前主要耗时候选，但默认日志未启用阶段计时，尚不能精确归因。界面不能按批可见则另有独立原因：批次发布只设置内存标志，整个同步周期成功结束后才发送 `catalogChanged=true`，因此周期内的已提交歌曲与计数不会及时刷新，周期后续失败还会丢弃该标志。

同一台设备上还观察到**同步进行中应用无法退出**：2026-12-03 两次在退出后，日志持续每秒出现 `resource unavailable: local activity`（15:54:56 起持续到 20:02 被重新编译替换，共 3745 条；20:10:23 起再次出现）。该错误只来自本地库准入关闭，说明退出流程已经关闭准入并停在等待已准入操作释放的环节。退出协调器没有超时，某个操作不释放就会让进程一直留在「正在退出」的状态：界面已不可写，播放记录与回收站清理全部被拒绝，而进程仍在运行。退出路径上也没有任何日志，事后无法判断卡在哪个操作上。

2026-12-05 在本分支（`fix/make-lan-sync-non-blocking`）完成可复现性能基线（macOS + Windows）：规格的两条硬约束已达标（空闲 60 s 额外 CPU 0.117%/0.067% 单核、已追平周期 0 事务、在线增量约 1 秒内发现并应用），但真正的成本已转移到**「每次提交都要物化并发布检查点」**——远端 64 首 apply 本身仅 58 ms，下一周期追赶物化却要 3.14–3.79 s（49–59 ms/首）；冷启动严格恢复 1,420/9,940 条记录分别 29.6 s/190 s，其中逐字节审计仅 0.32 s/1.04 s，几乎全在物化；播放计数每条上报 71.5 ms 且各写 1 个耐久事务。资源环回传输与空闲扫描不是瓶颈。因此本 change 在原有「不阻塞」目标之外，继续处理同步的物化成本、播放计数批量提交、协议级批量与传输锁粒度等剩余性能问题，并清理残留暂存与卡住的资源。

2026-12-05 补充**同步成本模型的架构评审**（只读静态取证，9 个成本热点）：除上述物化成本外，还存在两类与「保证」无关的开销——**随日志长度线性增长的工作被放进热路径**（主机发布校验在写事务内扫描全部前驱行，累计 O(n²)；`sync_commits` / `sync_mutations` / `sync_outbox` 三份完整 payload 只增不删，体积与编辑次数成正比），以及**每轮/每秒的固定开销没有复用**（主机长轮询每 500ms 重读页并重查授权、从端 250ms ticker、每轮新建 TLS 客户端与 runtime、推送时逐条查时间戳、主机读页对每条已发布提交做两次校验）。这些项与 D17–D29 不重叠（后者覆盖物化、播放计数、协议批量、锁粒度与刷盘），因此作为 D30–D38 并入本 change；评审中「会拿正确性换性能」的六项已明确写入非目标。

## What Changes

- **启动不再承载同步会话恢复**：恢复已保存的主机/从设备会话（身份与凭据装载、基线建立、待确认变更确认、资源发布准备）改在后台执行；应用就绪不再等待同步完成，恢复失败以可诊断状态呈现而不是延迟首屏。
- **状态查询不再触发全库校验**：恢复状态与同步状态查询只读已持久化的投影水位与既有索引；承担磁盘 IO 的命令改为不占用界面处理线程的方式执行。
- **同步周期只做增量追赶**：每轮同步不再重复执行与本轮增量无关的整库物化字节校验；同一轮内对已终结集合的检查不再随批次规模重复执行。
- **主机确认不再在事务内审计全库字节**：主机确认远端变更与推进发布时使用增量追赶推进投影水位，不在同一写事务内重复执行整库物化字节校验；确认路径的严格性由启动与用户显式恢复承担。
- **播放计数上报不再触发严格恢复**：播放计数上报改走增量追赶路径确认事件是否已保存，不再对全库做逐字节校验；尚未投影的事件按既有重试与退避收敛，不产生重复计数。
- **Windows 物化文件校验复用已验证的祖先目录**：按排序后的路径复用同一校验调用内已验证过的祖先目录结果，不再逐文件重新解析全部路径层级，向 Unix 分支的目录句柄复用做法看齐。
- **缩短同步对本地写者的占用**：媒体目录提交在 SQLite 写事务及单写者执行队列之外完成，发布结果按有界批次落库，目录保留逐对象恢复粒度。远端元数据提交页的纯链校验在进入写队列前完成，事务内复核当前绑定、游标与重放记录，并原子提交数据和游标。
- **验证同步吞吐与前台响应**：以相同负载对比打包版变更前后的同步耗时、写者排队及占用，并测量同步期间的收藏、曲库查询与播放表现。
- **每批同步提交立即驱动界面刷新**：媒体批次发布成功后发送批级资料库失效通知，周期尚未结束即可刷新已提交歌曲与计数；后续失败不吞通知，周期结束刷新保留为兜底。性能优化先补齐安装版分段计时，再依据下载后发布、哈希与目录提交的实际占比决定后续范围。
- **主机确认只捕获本批增量，资源校验不重复读取**：主机确认的目录提交只导出本批新增提交影响的记录与状态，不再按整库规模重写 operation 文件；无法证明完备时回退既有全量捕获。资源完成校验复用首次整文件哈希，缓存发布把逐对象清理合并为逐批清理。
- **设置界面只挂载已激活面板**：未激活的设置面板不再被挂载，避免无关面板的查询拖累打开设置的速度。
- **只读重放、增量追赶与操作状态查询复用已有重放缓存**：目录提交前的状态查询、目录提交后的投影与同步周期的增量追赶不再每次重新读取覆盖快照与材料化检查点的全部分片；复用既有重放缓存及其 `transactions_fingerprint` 失效条件，不新增信任假设，复用的重放结果与重新完整重读等价。快照压缩（`WINDOW=32`）的耗时作为关联调查项先计时证实，再按判定规则决定纳入本 change 还是单独提案。
- **退出不再无限等待已准入的操作**：退出时等待已准入的本地操作释放必须有上限，超时后照常退出并记录仍在进行的操作。正常退出中断同步是安全的（已有断点续传，且退出保留 `enabled` 意图），不应以进程退不出去为代价。
- **退出前先停止同步再关闭准入**：退出流程改为先向同步发出停止信号并停止生产者，再关闭本地库准入，让排在同步后面的本地命令有机会在准入关闭前结束。资料库切换沿用同一顺序。
- **退出流程可诊断**：退出的各阶段（关闭准入、停止生产者、等待已准入操作、完成或超时）记录日志，并记录超时时尚未释放的操作种类，使「卡在退出」可以事后定位。准入关闭后，回收站清理不再每秒重复记录同一条告警。
- **物化与检查点发布按批/页合并**：把一批/一页远端提交的物化合并为一次 `begin_edit`（一次材料化检查点发布），保留每提交的日志粒度与可恢复 journal；追赶物化不再逐条写盘，投影仍可滞后于目录。
- **播放计数合并耐久提交**：把一批播放计数合并为一次目录提交与一次结果事务，保留 `(session, song)` 幂等，不产生重复计数。
- **冷启动严格恢复分段推进**：启动先完成增量追赶使首屏可用，严格字节审计在后台/空闲继续，不阻塞首屏；严格恢复仍是审计既有字节的唯一边界。
- **覆盖快照压缩可扩展**：`WINDOW=32` 触发的一次压缩改为增量发布/后台化或调整窗口，避免每批媒体后的长时间空转；以任务 12.8 计时为依据。
- **协议级批量变更提交**：新增/扩大批量提交端点并推进 LAN 线协议版本，使 512 条积压不再受逐条 120 次/分钟限流约束；旧客户端被拒绝或按明确规则降级，批量不改变变更语义与确认结果。
- **同步传输与锁不互相阻塞**：细分资源发布与资源存储的锁粒度，使多对端之间、以及同步与「暂停/立即同步」等控制操作之间不互相无限等待；分片传输的刷盘频率可调到与单机场景相符的恢复粒度。
- **媒体分片按组持久确认**：上传使用可选的有界批请求，下载按相同配置合并本地写入。每组媒体字节和检查点均耐久后才确认，恢复时继续使用同一上传身份与已确认分片。缺少批端点的主机仍支持客户端按原路径逐片上传。
- **残余清理与诊断**：清理 `echo/tmp` 残留暂存目录、释放卡在 `Planned` 的资源 claim、排查同步意图 `stopped` 仍写入，并把 Windows 与真实 LAN 的时延/吞吐纳入验收。
- **主机发布校验改为持久化水位**：把「已发布前缀连续且 binding 一致」从每次重算改为 `sync_state` 中的持久化水位（零迁移），发布校验从 O(n²) 降为 O(1)；水位与实际已发布前缀不一致时回退一次前缀扫描并回填，永不比实际更乐观。
- **空闲同步不再产生周期性开销**：主机长轮询改为发布后事件广播、hold 期间零数据库访问，授权撤销主动断开该设备的全部 hold；从端去掉 250ms ticker，直接等待本地写入唤醒通道；不支持广播的主机保留 500ms 复查，从端保留 `Unsupported` → 10s 兜底轮询的回退。
- **同步连接跨轮复用**：runtime 与 `LanClient` 提升到 `SyncRuntime` 生命周期，watch 与 cycle 共享连接池；凭据轮换、解绑、换证书、换绑定时强制重建，不跨绑定复用。
- **推送与读页不再做重复劳动**：`pending_local_mutations` 顺带返回入队时冻结的时间戳（仍必须是冻结值，不改为推送时刻）；主机读页对每条已发布提交只保留一次权威校验，从端的摘要链校验保持不变。
- **批量提交路径补齐**（并入协议级批量）：批大小按字节预算而非条数切分；含资源引用的批也走单事务（资源完成校验提到批前一次做完）；push 的 ACK 响应捎带 commit 页；watch 不再用 `limit=1` 只做探测。
- **提交日志按水位回收，快照改为「基线 + 增量」**：先让主机快照从「基线 + 重放 > H 的提交」构建并证明与全量重放逐字段等价，再按所有已授权 peer 的 `min(applied_commit_seq)` 截断已发布提交；截断与基线生成同事务；锚点被截断时返回可区分的「需要重新快照」错误。**这是本 change 唯一需要 append-only 迁移的部分**（基线标记列或独立基线表，须同步归档/恢复克隆表）。
- **主机本地编辑也走 group commit**：`confirm_local` 的一批本地待确认变更合并为一次目录提交与一次结果事务，保留每条变更的稳定身份、确认结果与幂等。

**非目标**：

- 不改变配对与授权规则、冲突裁决、墓碑与别名语义，不改变每条变更的稳定事件身份、确认结果与幂等语义；为支持协议级批量变更提交，**允许推进 LAN 线协议版本**并拒绝/降级旧客户端，但批量提交不得改变变更的语义。
- 不改变「正常退出保留 `enabled` 意图、显式停止/暂停才写 `stopped`/`paused`」的既有契约。
- 不处理与同步无关的数据库打开基线成本（每次打开整库备份与 `PRAGMA quick_check`）。
- 不处理已覆盖操作回执的磁盘回收；回执同时是操作幂等凭证，回收需要独立的保留策略与崩溃一致性设计。**`sync_inbox` 同理不在回收范围内**（`prior_confirmation` 依赖它的 `payload_digest / outcome_json / commit_seq`）。
- 不处理本机播放统计被主机以 `UnauthorizedPlayStatsBucket` 拒绝的语义问题；本 change 只保证这类已终结记录不被反复扫描。
- 不改变退出时等待本地写入落盘的既有保证：等待有上限后，超时退出的那一小段未落盘的本地写入由既有的目录恢复与重放处理，不新增恢复机制。
- 不为每次本地操作新增「操作种类」标注之外的诊断信息；超时日志只记录操作种类与已等待时长，不记录路径或内容。
- **不把变更 payload 改成 delta / patch**（LWW 仲裁需要完整对象值，摘要链、冲突恢复与别名重映射都建立在完整 payload 上）；**不缩短长轮询预算或提高轮询频率**；**不省掉从端的摘要链校验**（唯一的分叉检测）；**不把「确认落盘」从 ACK 前移到 ACK 后**（破坏重放幂等与 receipt 语义）；**不引入 peer-to-peer 转发**（星形 + 主机裁决是信任根）；**不为省 CPU 合并对象与媒体水位**（慢传输不能阻塞元数据可见性）。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `lan-library-sync`: 新增「同步工作不得阻塞用户界面」与「同步本地写入不得独占数据库写锁」两条要求，并新增「同步进行中的应用仍可退出」一条要求；同时要求周期内已提交批次及时驱动界面刷新，通知按批发送且不因后续周期失败而丢失。进一步新增「同步吞吐与物化按增量成本」「批量变更提交与协议向后兼容」「同步传输与锁不互相阻塞」三条要求。**再新增四条**：主机发布校验与读页成本不随日志长度增长、空闲同步不产生周期性数据库访问与定时唤醒、变更提交的往返与事务数按批摊销（含资源引用的批不退化）、提交日志与历史载荷可按水位回收且不破坏快照引导与幂等语义。
- `library-durability`: 新增「恢复与投影代价按增量计」一条要求，范围覆盖同步周期（含主机确认与从设备应用两侧）、高频状态上报（如播放计数）与目录提交路径上的操作状态查询；并新增「退出等待有上限」一条要求。进一步新增「LD-14 物化与检查点发布的成本随增量而非全库」一条要求，覆盖按批物化、播放计数批量提交、冷启动分段与覆盖压缩。

## Impact

- **Rust / 桌面编排**：`apps/desktop/src-tauri/src/main.rs`（`wire_composition` / `run_recovery` / `restore_saved_session`）、`src/sync_runtime/pairing.rs`、`src/sync_runtime/session.rs`、`src/sync_provisioner/provisioner_trait.rs`、`src/sync_provisioner.rs`、`src/sync_provisioner/saved_state.rs`。
- **Rust / IPC 与运行时服务**：`apps/desktop/src-tauri/src/commands.rs`（`library_recovery_status`）、`src/sync_commands.rs`（`sync_conflicts`）、`crates/echo-desktop/src/runtime/services/recovery.rs`；批级资料库失效通知接入既有 `library://invalidated` 事件与前端统一失效入口。
- **Rust / Core**：`crates/echo-core/src/application/library_recovery.rs`（`catch_up`）、`src/infrastructure/filesystem/durability.rs`（`recover` / `catch_up_projection` / `begin_edit`）、`src/infrastructure/filesystem/durability/verified_files.rs`（Windows 分支的祖先目录复用）、`src/infrastructure/sqlite/sync/sync_queue.rs`（`advance_rejected_local_mutations`）、SQLite 的媒体发布、目录持久化边界、单写者计时与远端页应用（`sync_apply.rs`）、主机确认路径（`sqlite/sync/durability/commit.rs` 的 `project_directory_head`、`sqlite/sync/sync_ledger/host_ledger.rs`）。
- **Rust / 播放统计**：`crates/echo-desktop/src/runtime/player/recorder.rs`（`CorePlaybackRecorder::attempt` 的两处 `directory.recover` 改为增量追赶）。
- **Rust / 主机确认与资源传输**：`crates/echo-core/src/infrastructure/sqlite/durability_backfill.rs`（记录导出的可选对象作用域）、`src/infrastructure/sqlite/sync/durability.rs` 与 `durability/commit.rs`（主机确认增量状态捕获与回退）、`crates/echo-sync/src/resource_transfer.rs`（资源完成校验复用首次哈希）、`apps/desktop/src-tauri/src/sync_provisioner/peer_publication.rs`（逐批资源清理）。
- **前端**：`apps/desktop/src/features/settings/SettingsView.tsx`（面板挂载）、`src/features/settings/LibraryRecoveryStatus.tsx`、`src/features/sync/SyncConflictsPanel.tsx`。
- **Rust / 退出流程**：`apps/desktop/src-tauri/src/shutdown.rs`（`stop_producers` 的调用顺序）、`crates/echo-desktop/src/runtime/services/mod.rs`（`AppServices::shutdown`）、`crates/echo-core/src/application/local_activity.rs`（准入持有者的种类与 `drain` 的超时）、`crates/echo-core/src/application/root_switch.rs`（`activate` 的同一关闭顺序）、`crates/echo-desktop/src/runtime/trash_worker.rs`（准入关闭后的重复告警）。
- **Rust / 耐久层（物化）**：`crates/echo-core/src/infrastructure/filesystem/durability.rs`（`begin_edit`/`catch_up_projection` 按批物化）、`durability/transaction.rs`、`durability/checkpoint.rs`（`compact` 与检查点发布）、`src/infrastructure/sqlite/sync/durability/commit.rs`（`project_directory_head_tx`）。
- **Rust / 播放统计**：`crates/echo-desktop/src/runtime/player/recorder.rs`（合并批量耐久提交）。
- **Rust / 协议与传输**：`crates/echo-sync/src/protocol.rs`（`PROTOCOL_VERSION`、批量大小）、`src/server.rs`（批量路由与限流）、`src/replica.rs`、`src/client.rs`、`src/resource_transfer.rs`（分片刷盘与 `FileResourceStore` 锁粒度）、`crates/echo-core/src/application/remote_resources.rs`（`PUBLICATION_LOCK`）、`apps/desktop/src-tauri/src/sync_provisioner.rs`（gate/cycle 锁）。
- **协议与兼容性**：为协议级批量变更提交**推进 LAN 线协议版本**（`PROTOCOL_VERSION`），新增/扩大批量提交并调整限流，维护旧客户端拒绝/降级与兼容矩阵；数据库 schema 与迁移不变，既有绑定、检查点与账本继续复用。**例外**：提交日志回收的快照基线需要一次 append-only 迁移（基线标记列或独立基线表），并同步 `0020` / `0021` 的归档与恢复克隆表；发布水位存既有 `sync_state` KV 表，不需要迁移。
- **Rust / 同步账本与主机服务（D30–D38）**：`crates/echo-core/src/infrastructure/sqlite/sync/sync_ledger/host_ledger.rs`（发布校验水位、`published_commit_page` 校验次数）、`sync_ledger/host_ledger_apply.rs`（批量部分失败与 `prior_confirmation` 顺序复核）、`sync_queue.rs`（候选携带冻结时间戳）、`sync_snapshot.rs`（基线 + 增量构建）、`crates/echo-sync/src/server/commit_routes.rs`（事件驱动 hold、单次校验）、`server/mutation_routes.rs`（含资源批的单事务）、`server.rs`（发布/撤销广播与授权断开）、`protocol.rs`（批大小与字节预算）、`replica.rs`（不再逐条取时间戳）、`client.rs`（连接复用、ACK 捎带页）、`apps/desktop/src-tauri/src/sync_provisioner/peer_sync.rs`（去 ticker、复用 runtime 与客户端、watch 不再用 `limit=1` 探测）、`sync_provisioner.rs`（`confirm_local` group commit 与广播）、`sync_provisioner/provisioner_trait.rs`（notifier 装配）。
- **依赖**：不引入新依赖。
- **媒体批分片兼容性**：D24 的可选批分片端点沿用 session v3 和 evidence v2，按片扣除资源限额，继续兼容既有逐片路径和检查点。
- **交付流程**：按 `AGENT.md` 先建 GitHub Issue 并关联，独立分支实施，delta 规格同步后归档，再开 PR；不直接推送 `main`。

## Session version boundary

LAN session PROTOCOL_VERSION becomes 3. COMMIT_PROTOCOL_VERSION remains 2 for mutation/commit bodies, digest domain and recovery evidence. Existing canonical bodies, digests and bindings are never rewritten. Pairing checks session version 3. Every authorized HTTP sync request carries x-echo-protocol-version: 3; the host rejects missing, old or unknown versions before entering any sync route, including reads, snapshots and resources, with unsupported_session_protocol. Health and pairing retain their existing separate checks. A retained bearer token cannot bypass this gate. New clients keep existing old-host batch fallback; bodies remain version 2. Tests cover fixed v2 evidence/digests, new commits, old-session rejection before storage access, and successful v3 batches.
