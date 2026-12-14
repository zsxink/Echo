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

### 三条热路径共用同一份严格恢复

| 触发点 | 调用链 |
|---|---|
| 每次启动 | `main.rs:391` `supervisor.run_recovery` |
| 每次同步周期（主机与从设备两侧） | `confirm_local` / `merge_peer_library` → `recover_saved_sync_state`（`sync_provisioner/saved_state.rs:23-25`）→ `RetryLibraryOperation::catch_up`（`application/library_recovery.rs:64-70`）→ `durable.recover` |
| 每次打开设置 | `library_recovery_status`（`commands.rs:117`，**同步 `pub fn`**）→ `runtime/services/recovery.rs:47` `durable.recover(root)?.head()` |

第三条尤其不合理：它只是为了取一个头部序号，却付了全库逐字节校验的代价；而且 `recover` 会走 `begin_edit(..., materialize_commits = true, ...)`，**只读查询也可能把滞后提交物化进目录**。

`SettingsView.tsx` 用 `hidden={activeModule !== ...}` 切换面板（:313-314, :467-468, :522-523, :540-541），React 仍会挂载被隐藏的面板，于是通用面板里的 `LibraryRecoveryStatus`（:370）随任意设置模块一起挂载并触发上面那条同步命令。

### 已经存在、可以直接复用的增量路径

Core 早已把严格与非严格分开：

- `catch_up_projection`（`durability.rs:283-293`）以 `verify_materialized_files = false` 走 `begin_edit`。
- 端口上已暴露 `catch_up_projection` / `projection_replay`（`application/ports/durability.rs:41-48`），注释明确写着「`recover` remains the strict verification boundary」。
- 交互式写入早已改走非严格路径，`durability.rs:397-401` 的注释记录了原因：「hashing every checkpointed file here made one favorite operation scale with the full library size」。

本 change 不新造机制，只把状态查询与同步周期接到已有路径上。

### 同步周期的写放大

- `confirm_local`（`sync_provisioner.rs:457`）在**每条待确认 mutation 的循环体内**调用 `advance_rejected_local_mutations()`（:492-494，函数入口处还额外调一次 :459）。该函数每次扫描全部 `status='rejected'` 的本机记录（本机实测 408 行 → 16.9 ms）。一批 512 条待确认变更 ⇒ 单轮最多 513 次全表扫描。
- 从设备侧每个媒体对象产生一组写事务与多次目录持久化提交，且目录刷盘发生在 SQLite 写锁持有期间（详见 D5）。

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
- 同步的本地写入不在持有写锁期间做文件 IO，写事务数量随媒体数量保持有界。
- 打开设置只挂载已激活面板。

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

1. 把目录可靠提交移出 SQLite 写事务——先完成目录提交，再开事务落库。这与 `library-durability` LD-01「目录是唯一持久事实来源、SQLite 是可重建投影」的顺序一致：崩溃窗口内目录已提交而 SQLite 滞后，由既有投影追赶补齐。
2. 复用既有批次边界（`RESOURCE_PUBLICATION_BATCH_OBJECTS = 16`，`peer_publication.rs:143`）作为发布批次：目录提交仍按对象保留（恢复粒度不变），但结果落库由**每批一次**事务承载，而不是每个对象一次。既有 `apply_remote_page`（`sync/sync_apply.rs:14-157`）已经示范了「一个 IMMEDIATE 事务内应用多个远端提交」的写法，可作为实现范式。
3. 收敛同一份媒体字节的整文件哈希次数：目前 `verify_complete`、`stage_stream`、`publish_item` 的两次比对、`resume` 终验与 `cleanup_completed_staging` 各自整文件哈希一次，同一份字节在一轮发布里被整体哈希六次以上。

**理由**：Windows 从设备端的「很多事务」与「界面卡」是同一机制的两种观感——目录刷盘发生在写锁内，本地用户的收藏、播放统计与播放进度写入全部排队；而 `FlushFileBuffers` 与 Defender 实时扫描会把每次刷盘成本放大。只移出目录提交能解决排队；只改批大小不能解决排队，两者必须同时做。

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

## Risks / Trade-offs

- **状态查询不再审计既有字节** → 若物化文件被外部篡改，状态面板不会立即暴露。缓解：启动与用户显式恢复仍走严格恢复并审计全部字节；真正的资源读取仍经 `read_verified` 校验；状态面板的定位本来就是「投影落后多少」。
- **恢复状态化后与用户操作竞态** → 用户在恢复完成前点「停止同步」。缓解：沿用现有 `running_transition()` 与恢复代际 token，显式 stop / pause / leave / 切换资料库都会推进代际并使旧尝试失效；恢复线程退出路径必须 join（参照 host worker 的既有做法）。
- **增量追赶不再校验物化字节** → 损坏的物化文件可能延后到真正读取时才暴露。缓解：与上一条相同；`library-durability` 的 LD-06「不完整资料不得被静默破坏」针对的是恢复失败的处理，不是恢复频率。
- **批量发布扩大单事务体积** → 崩溃时该批次需整体重试。缓解：批次有界；每个媒体文件仍有独立目录提交与可恢复 journal；媒体发布本身是内容寻址且幂等的。
- **把目录提交移出写事务** → 崩溃窗口内目录已提交而结果未落库。缓解：这正是 LD-01 规定的顺序（目录是唯一持久事实来源，SQLite 是可重建投影），既有投影追赶会把滞后补齐；媒体发布内容寻址且幂等，重放不会产生第二份资源。
- **条件渲染改变面板生命周期** → 依赖常驻挂载的副作用（轮询定时器）可能泄漏或重复注册。缓解：逐个面板核对 effect 的清理函数，并补组件级测试。
- **改用增量路径后，严格恢复的失败面变窄** → 用户显式「重试投影」若走增量路径，可能不再暴露真实损坏。缓解：显式恢复入口保持严格语义（`retry_library_projection` 走 `catch_up`；本 change 只把**同步周期**与**只读状态查询**改为增量，显式恢复不变）。

## Migration Plan

- 无 schema 迁移、无协议版本变更、无配置迁移；既有绑定、检查点、账本与资源缓存直接复用。
- 无新依赖，无新配置项。
- 回滚：纯代码改动，回退提交即恢复今天的严格路径与同步行为；没有需要清理的持久化残留。

## Open Questions

- Windows 从设备的实测曲库规模、其 `echo/` 树是否同样泄漏操作回执，以及其日志形态（背靠背周期还是空闲）——影响 D5 的批大小取值与验收预算，不影响方案本身。
- 打包版与 debug 版在启动耗时上的差距——影响验收预算的数值，不影响任何结构性要求。
