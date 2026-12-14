# Design

## Context

见 `proposal.md — Why`。与本设计直接相关的现状约束：

- 同步编排在桌面壳层的 `sync_provisioner`：`synchronize_peer` 拥有从设备一次完整合并周期的边界，`merge_peer_library` 在周期内多次调用 `publish_remote_resources`（拉取后、上传后、收尾拉取后）。
- `publish_remote_resources` 当前先读取当页全部待发布对象，再以两路并发暂存整页所有资源，最后才逐对象发布。482 个对象、约 15.47 GB 的首次同步因此必须先完整暂存整页，任一对象失败则整页零发布。
- `FileResourceStore` 已具备断点续传能力：`prepare` 跳过已确认 chunk、复用完整 `.blob`；checkpoint/`.part` 以绑定分区隔离。缓存生命周期（`clear_binding`、`cleanup_completed`、`cleanup_stale`）完全由调用方决定。
- `SyncRuntime::shutdown()` 是桌面端优雅退出的唯一同步入口（`apps/desktop/src-tauri/src/shutdown.rs`）；显式 `stop()` / `pause()` / `leave_sync()` 是独立路径。规格 `lan-library-sync` 已要求正常退出保留退出前意图，只有显式停止/暂停才写入 `stopped` / `paused`。
- 分层约束：Core 不依赖 UI/播放器；传输协议在 `echo-sync`；桌面壳层只做编排与生命周期装配。本变更不需要 Core、`echo-sync`、SQLite schema 或 Tauri IPC 变更。

## Goals / Non-Goals

**Goals:**

- 从设备首次同步的大资料库在失败、取消或正常退出后保留可续传的传输缓存与 publication journal，下一次同步不重复已完成的分块。
- 媒体发布以有界对象批次推进：首批资源在完整资料库传完前即可发布，单批失败只影响当前批。
- 正常退出保留 `enabled` 会话意图，使已启用绑定在下次启动时自动恢复；显式停止/暂停语义不变。
- 用既有规格条款验收，不新增 delta spec。

**Non-Goals:**

- 不改变资源分块大小、Range/HTTP 协议、BLAKE3 校验、publication journal 格式或数据库 schema。
- 不改变快照分页大小（128）、发布顺序（按对象类型/UUID）或冲突裁决。
- 不新增后台常驻续传服务；续传由下一次正常同步周期驱动。
- 不调整主机服务端资源读取、UI 状态呈现或配对流程。

## Decisions

### D1. 周期失败/取消时保留传输缓存，成功时再清理

**选择**：在 `synchronize_peer` 的周期边界，把 `clear_binding` 从“无条件执行”改为“仅当 `merge_peer_library` 返回 `Ok(())` 时执行”。失败（`SyncResourceUnavailable`、`LibraryUnavailable`、`WorkerFailed` 等）和取消（`Busy`）直接保留该绑定分区的 checkpoint、`.part` 与 `.blob`。成功路径仍先由 `merge_peer_library` 的 `cleanup_completed` 回收已完成资源，再由 `clear_binding` 做最终清扫。

同时移除 host 同步在“启动前已取消”分支中的 `clear_binding`：该路径与 peer 取消同属普通停止/退出清理，保留主机接收端已确认的分块才能让对端下次 `prepare` 继续上传。显式 `leave_sync`、换绑、epoch 变化、旧绑定淘汰继续走既有 `clear_binding` + 持久清理标记，不改变语义。

**理由**：`FileResourceStore` 已经按绑定和内容哈希保存了全部恢复信息；周期边界是唯一同时知道“整轮是否成功”的位置。把清理放在成功结果上，既满足现有规格的“普通停止、暂停和退出保留安全检查点”，也不需要新增恢复表或状态机。

**考虑过的替代方案**：

- 在 `FileResourceStore::prepare` 中延长 checkpoint TTL：不解决调用方主动删除的问题，且把生命周期策略下沉到传输库。
- 新增数据库级“待续传资源”表：与已有 `.part`/checkpoint 重复，增加崩溃恢复一致性负担。
- 失败后仍清理已完成 blob、仅保留未完成部分：`cleanup_completed` 已负责按引用回收；在失败时手动挑选会跨多个资源引用，更容易误删唯一副本。

### D2. 发布按对象批次推进，批次内保持两路暂存

**选择**：在桌面 `sync_provisioner` 定义 `RESOURCE_PUBLICATION_BATCH_OBJECTS = 16`。`publish_remote_resources` 仍一次性读取 `pending_remote_resource_sets`（对象元数据不大），但按 16 个对象分块：每块先按既有“两资源流”策略并发暂存块内全部资源，再按对象顺序逐对象 `publish_remote_resource_set`；一块完成后再进入下一块。对象全局顺序由 `pending_remote_resource_sets` 的 `ORDER BY object_type, object_uuid` 保持，块内发布顺序与当前逐对象发布一致。

**理由**：16 个对象在 482 首的首次同步中约 30 个批次，单批暂存量从约 15.47 GB 降到数百 MB 量级，同时保留每批多次传输复用同一网络往返的吞吐优势。批次是“恢复粒度”而非协议单位：块内暂存失败不会发布该块任何对象，已发布块不受影响；重试时 `pending_remote_resource_sets` 只返回未发布对象，缓存中的已完成资源被 `prepare` 复用。

**考虑过的替代方案**：

- 在 Core 的 `pending_remote_resource_sets` 增加 `LIMIT`/cursor：会把发布策略带入 Core，且 host/peer 两个调用方需要不同的分页契约；当前 Core 查询是纯读取，分块属于桌面编排。
- 逐对象暂存并立即发布：既有注释已记录，这会让小资源页面每个对象多一次往返 + journal append，拖慢发现承诺；本变更保留按批聚合。
- 固定字节上限（如 512 MiB）而不是对象数：需要按 manifest 长度预读并处理超大单对象；对象数在音乐库中与歌曲数近似线性，先用简单可控边界，后续可无规格变更地调常量。

### D3. 正常退出只停进程内会话，不写会话意图

**选择**：`SyncRuntime::shutdown()` 删除 `persist_session_intent(SyncSessionIntent::Stopped)` 及对应数据库读取，仅保留退出栅栏、停止 worker、等待恢复 worker 退出的职责。意图由显式用户动作维护：`stop()` / `leave_sync()` 写 `stopped`，`pause()` 写 `paused`，启动路径写 `enabled`。`Drop` 现有行为不变（仅 `stop_inner`）。

**理由**：规格明确区分“用户主动停止/暂停”和“进程退出清理”；正常退出必须保留退出前意图。`shutdown()` 在退出协调器中执行，无法区分本次退出是否由用户刚点过“停止”，因此只能保留既有持久化结果；显式动作已在同一 transition 锁下先写入各自意图。

**考虑过的替代方案**：

- 退出时按当前 `status.enabled` 写 `Enabled`：会把“用户刚暂停/停止但 worker 尚未完全停止”的意外状态改回启用，违背显式动作优先。
- 仅在 `status.enabled` 时跳过写、否则写 `Stopped`：仍无法区分“从未启用”和“显式停止”，且多一次数据库写失败点。

### D4. 测试策略

- **缓存保留**：为周期边界的清理决策提取一个小型私有函数（输入为 `Result`、`FileResourceStore`、`SyncBinding`），用真实 `FileResourceStore` 覆盖 `Err(Busy)` 保留完整 checkpoint、`Ok(())` 清理两种路径。host 启动前取消路径优先抽成同样可单测的清理决策；若 host 配置需要完整独立夹具，则至少用 `LanMergeFixture` 的 host 数据库构造独立 provisioner 验证，不硬改 peer 夹具。
- **分批发布**：在 `LanMergeFixture` 中创建超过批次大小的歌曲资源（如 18 首），先按对象类型/UUID 排序确定哪个资源落在第二批次，再让主机缺少该资源；调用 `merge_peer_library` 后断言返回资源不可用错误、第一批对象已从 `pending_remote_resource_sets` 消失、剩余未发布对象数量等于后一批。断言使用“已发布数大于 0 且小于总数”而不是写死具体 UUID。该测试在旧实现下会因整页暂存失败而得到 0 发布。
- **退出意图**：更新 `sync_runtime/tests/handoff.rs` 中两个 `shutdown` 后意图为 `Stopped` 的断言为 `Enabled`；在 `session_intent.rs` 增加用例：`shutdown()` 后数据库仍为 `Enabled`，用同一数据库重新构造 runtime 可 `restore_saved_session()` 并启动 peer；显式 `stop()` / `pause()` 原有断言保持。
- 所有测试使用测试夹具和本地临时目录，不依赖真实主机或外部网络。

## Risks / Trade-offs

- [失败后缓存长期累积占用磁盘] → 缓存仍按绑定隔离；成功周期 `clear_binding` 清空，显式解绑/换绑走持久清理标记。若长时间无法连上主机，用户可选择停止/解绑；后续可在 peer 路径补 `cleanup_stale`，本变更不引入。
- [16 对象批次对超大单曲仍可能暂存较大字节] → 边界从“整页”缩小到 16 个对象，已满足控制失败半径的目标；如需字节上限可在常量策略中扩展，不改变协议或规格。
- [取消时某个 `spawn_blocking` 发布已在进行] → 既有行为即允许该对象完成并置 `catalog_changed`；批次化不会增加在途对象数（仍逐对象发布），只是减少未发布前的暂存量。
- [升级后旧数据库中的 `stopped` 不会被自动修复] → 旧版本异常退出留下的 `stopped` 无法与用户主动停止区分；升级后首次需用户手动启动一次同步，之后正常退出会保持 `enabled`。这是保留意图契约的必然代价，不能用迁移猜测用户意图。

## Migration Plan

- 无数据库迁移、无协议版本变更、无需重建资料库。
- 发布桌面新版本后，已有绑定与未完成 checkpoint 直接复用；首次启动若意图仍为旧版本写入的 `stopped`，用户手动启动一次即可恢复。
- 回滚仅回退代码；已保留的传输缓存和 publication journal 在旧版本中仍可读取，不产生数据格式不兼容。

## Open Questions

（无）
