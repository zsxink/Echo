# 架构/规范治理 — 当前状态与剩余工作

> 基线：`main` 的 `c21af22`（本文件所有数字都在基于它的 issue #110 阶段 1 分支上重跑过；引用时请带 HEAD）。
> 本文件由 issue #110 阶段 1（P1-8）重写：旧版把 `6866700` 时代的数字当成"当前基线"，
> 而规模豁免、场景数、检查数、注入证明数此后全部变过，读起来像另一套仓库。旧数字一律不再保留。
> OpenSpec change：`openspec/changes/archive/2026-09-18-enforce-architecture-and-code-standards/`（已归档，47/47 已勾选）

本文只写**现在是什么样**、**还差什么**、**怎么判断做完**。

---

## 架构治理进度与任务池

工作基线为 `629b514c`。模块依赖与状态所有权见 [DESIGN.md](DESIGN.md#当前桌面运行时的依赖与所有权)，下文的数值保留为 #110 阶段 1 的历史快照。

| 状态 | 任务 | 决策或验收 |
| --- | --- | --- |
| 已实施 | 移除七条失效文件规模豁免，延续 #110 阶段 1 的收尾项 | 同步收紧 active list 与冻结上限。保留 trait 豁免，规模门禁和超限注入继续执行。 |
| 已实施 | 修复 macOS 打包回归夹具路径误报（#175） | 测试将验证器的规范路径与夹具实际路径比较，并保持原始路径输入。定向 8 项通过，registry/static 治理通过。 |
| 已实施 | 清除曲库与歌单的静态运行时依赖环 | 删除 library 公共入口未被调用方使用的 `LibraryWorkspace` 再导出。应用壳继续直接组装该页面，循环检查进入前端 Vitest。 |
| 已实施 | LAN 提交摘要及版本仅有一个生产定义 | Core 定义协议版本和字节摘要，传输、账本、快照、远端应用与目录确认均复用。v2 固定摘要与 v1 拒绝测试独立约束字节兼容。 |
| 已实施 | 修正项目级持久化现状 | 设计文档记录已实现的目录优先路径与 v3 兼容边界。跨端综合恢复与性能指标继续按历史验收计划核对。 |
| 已实施 | 合并视图级 Tauri 订阅生命周期，复用生成的曲库状态 DTO | subscribeScoped 负责晚到注销、卸载后的事件屏蔽、注册失败处理。计数、状态、失效、菜单、拖放提示、刘海 hover 和同步刷新调用同一个实现。 |
| 已实施 | 同步状态 IPC 归一 | 应用壳、同步工具栏和设置页均通过 LAN 同步适配器读取状态并注册同一类型化事件；复用桥接的统一注销机制，保留各界面的错误提示。 |
| 已实施 | 归一排序字段、值类型与 IPC 编码 | 曲目和目录字段分别从其菜单定义派生类型及持久化校验；共享排序值类型，目录的比较器映射以字段联合类型检查完整性。曲库列表、播放上下文与歌单搜索复用曲目排序字符串编码。 |
| 已实施 | 归一同步状态时序规则 | 设置页、工具栏和应用壳共用会话及序列比较。同会话高序的关闭状态可切换资料库；设置页可刷新同版本本机意图，应用壳的刷新副作用只在版本前进时执行。 |
| 已实施 | 防止渲染端绕过 Tauri 桥接 | 前端 CI 的 ESLint 拦截生产模块直接导入、再导出或以字符串字面量动态加载 Tauri JS API，桥接实现与测试夹具保留原生访问。 |
| 已实施 | 播放事件名从 IPC 契约生成 | 原生发射、前端订阅及端到端夹具共用同一组事件值，继续由已有的生成物漂移测试守护。 |
| 已实施 | 回滚播放器启动中的部分监听 | 播放启动保留顺序及错误传播，注册失败清理先前监听，后续可重新注册。桥接统一处理注销失败和晚到回调。 |
| 已实施 | 文件打开就绪握手绑定活跃监听 | 卸载后完成注册只注销旧监听，禁止打开原生排空门；正常注册顺序、批次路径与活跃注册失败时的降级保持。 |
| 已实施 | 同步状态事件名从 IPC 契约生成 | 壳层命令、切库、运行时通知和前端订阅使用同一事件值，生成物漂移测试与前端同步状态用例复跑通过。 |
| 已核查 | 核对 IPC 参数及事件类型权威 | 84 个注册命令逐条对照 Tauri 签名与 serde 键名：键名无拼写错误；确定性问题为歌词载荷键名（已修）、封面命令可选性、生成的 `Theme`/`CloseBehavior` 未被使用（已修）。参数生成化、事件名契约化与手写 DTO 镜像列入 #185。 |
| 已核查 | 曲库、播放和同步的写入边界与错误/重试 | 三条主线已追到目录提交、SQLite 投影与恢复出口，权威数据与失败语义见下文「写入边界盘点」；四个宽 trait 的方法级调用矩阵见下文。 |
| 已实施 | 统一曲目与目录排序偏好的持久化实现 | 沿用 library-experience 与 artist-album-browsing 规格。保留各自键、字段、默认值和调用接口，删除两个平行实现。路径切换、非法内容与既有偏好由前端测试覆盖。 |
| 已实施 | 阻止两份规模 JSON 同时扩张 | PR 门禁以目标提交中的两份清单为各自的上限。本地默认保留子集检查，也可用目标 SHA 运行相同断言。注入测试同时扩张两份清单并检查失败原因。 |
| 已核查 | 逐项复核四个 trait 豁免 | 四个宽 trait 共 47 个方法，13 个在生产代码中零调用，但其中 11 个是测试夹具的唯一播种入口；按本变更的决策 5（只有拆出内聚能力且能完成迁移时才改接口）本轮不动接口，拆分方案列入 #185。 |
| 待确认 | 每库独立 SQLite、容量治理、共享 DSP | 保留 #115、#114、#107 的问题边界。涉及迁移或音频生命周期变化的方案单独决策。 |
| 已盘点 | 主题与样式、日志及隐私、环境配置、CI 和依赖规则 | 已修：跨端脱敏哈希对齐、fsync 日志绝对路径泄漏、桥接裸 console.error、诊断目录名常量、CI 的 pnpm 版本硬编码（12 处，改由 `packageManager` 单一驱动）与 Rust pin 漂移门禁。其余重复登记在 #185。 |

本轮验证覆盖 Rust 工作区 32 个测试目标（1943 passed、9 ignored）、前端 63 个测试文件（607 passed）、Rust clippy、前端 lint／格式／类型／构建、OpenSpec 29 项与 647 条场景对账、规模门禁四条违规注入。发布签名、人工原生交互与跨设备恢复验收按各自计划运行。

### 本轮审计结论（任务 2.1 / 2.2 / 3.1 / 3.2）

审计方式：逐条对照原生注册表与生成器、逐入口追踪写入路径、逐文件比对同语义定义，
结论均带文件位置。本节只写**已核对的事实**与**明确不做的事**。

#### 2.1 IPC 契约

- 注册表是唯一权威：`apps/desktop/src-tauri/src/bootstrap.rs` 的 `generate_handler!` 共 84 条命令，
  `crates/echo-desktop/src/ipc/generate.rs` 产出 84 条结果映射与 5 个事件常量；
  `apps/desktop/src-tauri/tests/ipc_registration.rs` 对账名称集合（不比对参数形状）。
- 参数键名逐条核对**无拼写错误**：Tauri v2 的参数按 camelCase 传输，手写表与 Rust 签名的
  `libraryRoot`／`conflictId`／`inFavorites`／`artistKey` 一致。
- 本轮修复的三处真实偏差：
  1. `SongLyrics`（`crates/echo-core/src/application/detail.rs`）缺 `rename_all = "camelCase"`，
     线上是 `plain_text`／`parse_error`，而渲染端读 `plainText`／`parseError`——纯文本歌词与
     解析诊断从未到达界面。
  2. `set_artist_cover`／`set_playlist_cover` 的 `bytes` 在手写表里必填，原生侧是
     `Option<String>`（省略即清封面）。
  3. `set_theme`／`set_close_behavior` 手写 `string`，生成器已有 `Theme`／`CloseBehavior`。
- 删除死订阅：原生侧**没有任何** `library://status` 发射方，`libraryCounts.ts` 与
  `useLibraryStatus.ts` 的两处订阅从未触发，状态改由 `refresh()` 按需重读。
- 本轮另把六个事件名纳入契约：`library://invalidated`、`library://songs-invalidated`、
  `app://file-drop-state`、`app://file-drop-rejection`、`notch://hover`、`menu://action`
  此前是 Rust 与 TS 两侧各自维护的字面量（`library://songs-invalidated` 连原生侧都是裸字符串），
  现统一收敛到 `echo-desktop` 的 `ipc::events` 并由生成器导出；壳层常量改为对契约常量的再导出，
  渲染端改用生成常量。
- 未做（登记在 #185）：65 条普通命令的参数类型仍是 JS 手写；`dto.rs` 的 TS 形态是
  `generate.rs` 里逐字手写的镜像文本；`ipc::events` 里与事件常量并存的 `IpcEvent` 平行分类法
  （`operation://progress`、`app://file-open-result` 从未发射）仍在。

#### 2.2 前端重复与所有权

- 设计 token：原型已含 coral/turquoise 别名主题块，抽取脚本又追加一份，`tokens.css` 里同一段声明
  出现两次（已修：脚本不再追加，样式表按原型逐字生成）；`styles/effects.css` 与
  `styles/player.css` 引用了不存在的 `--font-sans`（已修：改用 `--font-body`）；`.settings-close`
  在 `shell.css` 与 `effects.css` 各定义一次且尺寸不同、互相覆盖（已修：文字 × 的音效关闭按钮
  拆为 `.effects-close`，图标按钮仍由 `shell.css` 权威定义）；`styles/player.css` 的
  `.queue-cover-b/.queue-cover-c` 在应用侧无引用（封面占位色板由 `coverClass()` 统一产出
  `.cover-b..cover-e`），但原型演示 markup 仍在用，属原型与应用的语义分叉，登记在 #185；
  `player.css`（原型抽取层）与 `effects.css`（应用自持层）各自写了一套音效面板样式且取值已漂移，
  同样登记在 #185。
- 组件：曲库工作区、歌单视图、目录页三处**逐字复制**了同一段菜单定位逻辑与同一段批量
  收藏逻辑（含批量菜单编排），已收敛为共享实现。
- 状态与缓存：前端封面缓存（`app/coverArt.ts` 的 Map/Set）无上限，随歌曲数单调增长，
  与 Rust 侧封面缓存的容量治理平行；前端调色板缓存另有 128 条目上限，与封面缓存不是同一件事
  却没有声明区分。

#### 3.1 Core 写入边界

三条主线的共同形状：**目录（`echo/`）是权威事实，SQLite 是可重建读模型**；写入统一经
`plan_library_change`（先目录提交、后 SQLite 投影），失败语义是「已保存，待恢复／待投影」
（`Error::saved_pending_recovery` / `saved_pending_projection`），**不回滚目录**。

| 主线 | 入口 | 权威数据 | 事务与恢复出口 |
| --- | --- | --- | --- |
| 导入／扫描／监听 | `application/import/batch.rs`、`application/scan/durable.rs`、`application/watch.rs` | `echo/records/songs/…` + 目录事务 | 目录提交 → `commit_then_project_with_optional_session` → `durability_projection.rs` 按水位投影；失败进 `application/recover/mod.rs` 与 `retry_library_operation` / `retry_library_projection` |
| 收藏／歌单 | `application/playlist/durable.rs` | `echo/records/playlists…`、`playlist-items…` | 规划事务回滚 → 目录提交 → 投影；异步投影由 `library_projection_worker` 指数退避重试 |
| 删除（10 秒撤销） | `application/delete.rs` | 可逆 `DeleteIntent` + `trash/<operation-id>` | 单事务隐藏行与 `undo_deadline`；`RestoreDeletedOperation` 撤销，过期转 `application/trash.rs` 回收 |
| 切库 | `application/root_switch.rs` | `library_roots` + 目录 manifest | 单事务翻 active root，失败保留旧库 |

四个宽 trait 的方法级核查（`crates/echo-core/src/application/ports/repository.rs`）：

| trait | 方法数 | 零生产调用 | 结论 |
| --- | --- | --- | --- |
| `SongRepository` | 11 | `upsert`（仅投影测试链路）、`increment_play_count` | 保留：`increment_play_count` 只被测试替身自测引用；`upsert` 的生产链路只在 `#[cfg(test)]` 下可达 |
| `PlaylistRepository` | 14 | `set_cover_key`（原生写路径走目录记录 + 投影）、`add_member`（仅测试播种） | 保留：`add_member` 是测试夹具播种入口 |
| `OperationJournalRepository` | 8 | `item_state`、`set_undo_deadline`（后者是 `UnitOfWork` 的同名方法，不是本 trait） | 保留：`item_state` 被 SQLite 性能用例使用 |
| `ControlPlanePort` | 14 | `write_record`、`write_record_envelope`、`read_record_document`、`read_tombstone_document`、`delete_tombstone` | 保留：均被控制面与迁移测试直接调用，是可写边界的测试入口 |

结论：本轮**不**删除这些方法，也**不**拆分 trait——按本变更决策 5，只有拆出内聚且能完成
迁移的能力时才调整接口。四个豁免保持不变，拆分方案登记在 #185。

#### 3.2 配置、日志与隐私、授权、缓存、工具链

本轮已修：

- **跨端脱敏哈希**：渲染端原为 FNV-1a **32** 位、Rust 为 **64** 位且归一化不同，同一路径两端
  算出不同 tag，跨端日志无法关联。现统一为同一 64 位摘要与同一归一化（路径分隔符、尾部分隔符、
  自由文本空白），两端各以固定摘要断言（`crates/echo-core/src/logging.rs` 与
  `apps/desktop/src/logging/privacy.test.ts`）。
- **绝对路径泄漏**：`infrastructure/filesystem/adapter.rs` 的 fsync 诊断日志打印完整绝对路径，
  直接违反 LOGGING.md §1，现改用 `redact_path`。
- **未脱敏的裸日志**：`apps/desktop/src/bridge/index.ts` 用 `console.error` 直出错误对象，
  绕过日志助手，现改走统一助手并脱敏。
- **诊断目录名**：`echo_core::logging::diagnostics_dir_name()` 此前无调用方且与实际路径语义不符，
  现由桌面 runtime 直接使用，文档同步。
- **工具链版本**：CI 里 12 处硬编码的 pnpm 版本已删除——`pnpm/action-setup@v4` 省略 `version`
  时读取 `package.json` 的 `packageManager`，版本只有一处。Rust 侧的 pin 必须留在 workflow 里
  （`dtolnay/rust-toolchain` 的 `toolchain` 输入是必填项，不会读取 `rust-toolchain.toml`），因此改为
  **用门禁保证一致**：`check-toolchain` 现在同时校验每个 workflow 的 `toolchain` pin 与
  `rust-toolchain.toml` 的 channel 相同，并配套注入证明（`toolchain/workflow-pin-drift`）；
  注入证明脚本也不再硬编码 pin。`rust-toolchain.toml` 中「与 `Cargo.toml` `rust-version` 同步」
  的错误说明已修正（pin 是开发版本，`rust-version` 是独立的 MSRV 下限）。

未做（登记在 #185）：Tauri 权限表三份拷贝（`capabilities/main.json`、
`crates/echo-desktop/src/platform/security.rs` 的 `MAIN_WINDOW_PERMISSIONS`、
`scripts/verify/checks/file-drop-config.mjs` 的 `expectedPermissions`）与 notch 窗口缺少 Rust 侧
守卫；诊断模式描述的 `diagnostics/paths.json` 路径映射从未实现；前端封面缓存无上限；同步缓存
淘汰语义横跨 `echo-core`（标记）／`src-tauri`（调度）／`echo-sync`（分区）三层且未写明权威；
`ECHO_IMPORT_TRACE` / `ECHO_EDIT_TRACE` / `ECHO_GATE_OPEN_LOG` 三个平行诊断出口未纳入日志管线。


### 现状盘点与验收基线

隔离分支从 `629b514c` 分出，盘点时 HEAD 为 `33278116`。以 `cargo metadata --locked --no-deps --format-version 1` 核对内部依赖，`echo-app` 依赖 `echo-desktop`、`echo-sync` 与 `echo-core`，桌面和同步适配 crate 均依赖 Core，Core 无反向工作区依赖。运行时职责与数据所有权集中维护在 [系统设计 §2.3](DESIGN.md#当前桌面运行时的依赖与所有权)。

| 治理域 | 技术方案与权威入口 | 重复、偏离和待查项 |
| --- | --- | --- |
| UI 与设计 | React / Vite。主窗口与刘海窗口独立装配；样式通过现有原型抽取和漂移门禁维护。 | 排序字段原有多个定义已收敛；继续核对主题 token、组件及弹层边界（2.2）。 |
| 领域和用例 | `echo-core/src/domain` 持有领域规则，`application` 编排扫描、导入、编辑、恢复与播放上下文。平台侧 Tauri 和 mpv 从端口接线。 | 规模清单仍有 `OperationJournalRepository`、`PlaylistRepository`、`SongRepository`、`ControlPlanePort` 四项豁免，实际能力与调用方待逐项分析（3.1）。 |
| 桌面协议 | `echo-app` 装配命令与原生事件，`echo-desktop/src/ipc` 生成 TS 回包及部分事件契约，渲染端由 `bridge` 统一调用。 | 普通命令参数仍有 JS 手写定义，部分事件仍有多处声明。播放事件已经迁移（2.1）。 |
| 状态与数据流 | 播放运行时、目录提交、SQLite 读模型与 LAN 会话各自拥有写入入口。React 存储渲染快照和用户界面状态。 | 同步状态排序、刷新去重和监听注销已共用；继续核对读写事务及跨窗口失效（2.2、3.1）。 |
| 数据与缓存 | Core 的 filesystem/sqlite/metadata 适配器分别处理目录、读模型及媒体读取。封面原件与生成缩略图遵循设计中的资源保留边界。 | 目录提交与查询投影的差异属于明确边界。每库 SQLite 和容量治理分别列在 #115、#114；其余缓存与写入恢复待核查（3.1、3.2）。 |
| 配置与工具链 | `Cargo.toml`／`rust-toolchain.toml`，`package.json`／`pnpm-lock.yaml`／`.nvmrc`，Tauri 主配置及 Windows 覆盖各自约束对应运行层。 | CI 重复声明部分工具链版本，现有版本门禁验证一致性。环境变量和平台覆盖的同语义来源待盘点（3.2）。 |
| 错误、重试、日志 | Core 错误及恢复协议、桌面平台本机状态与重试、Tauri 同步运行时各负责本层；诊断与隐私边界见 [LOGGING.md](LOGGING.md)。 | 已消除监听注销和启动失败的重复处理。生产写入错误和读模型重试仍需逐入口核对（3.1、3.2）。 |
| 权限与信任 | Tauri `capabilities/main.json`、`notch.json` 定义窗口权限；LAN 协议、平台凭据与 Core 本机同步持久化分工明确。 | 保留无账号、本地优先、受信设备同步的产品边界。权限、日志隐私和配置审阅列入 3.2。 |
| 目录、命名与公共设施 | Rust workspace 与前端 feature/bridge/player/app 按职责分层。前端 ESLint 与静态依赖测试守护已定的边界。 | 曲库与歌单静态值依赖环已移除；动态依赖与其他共享设施的边界按实际调用复核（2.2、3.2）。 |
| 测试、CI 与交付 | `.github/workflows/ci.yml` 中 Linux `rust` 跑工作区，`rust-desktop` 覆盖主分支 macOS/Windows，`frontend` 跑类型、Lint、Vitest 与浏览器 E2E，`governance-static` 跑登记和结构门禁，平台及 release job 各自验证交付。独立工作流承担依赖审计、性能和发布。 | 近期修复 DMG fixture、移除七条文件豁免并收紧 PR 比较。实际平台签名和跨设备恢复仍需各自证据。 |

兼容基线以主规格为准。目录备份包含 `media/` 和 `echo/`，历史目录与记录格式见 [目录提交协议](library-durability-protocol.md)。当前批次保留 LAN v2、现有 IPC 命令参数名和窗口事件值、以及前端排序存储键。对应已复跑证据见下节和 [OpenSpec 验收清单](../openspec/changes/consolidate-workspace-architecture/tasks.md)。

### 已落地批次追溯

对应 [OpenSpec 任务 1.2](../openspec/changes/consolidate-workspace-architecture/tasks.md#1-基线与已有批次复核)。下表记录调用链及可重跑的证据。仍需全量验收的事项保留在上表和 OpenSpec 后续任务中。

| 批次与提交 | 实际入口及调用方 | 回归证据与范围 |
| --- | --- | --- |
| 规模棘轮 `086de72c`、`c254803d` | PR 的 `governance-static` 调用 `ci-governance.mjs`，再运行 `check-scale.mjs`。门禁从合并提交的第一父提交读取两份基线。 | `node scripts/verify/injection-suite.mjs --only scale/`，覆盖超长、过宽、单表扩张和双表扩张。四个宽 trait 的责任边界仍待复核。 |
| 曲库去环 `7a2167c2` | 应用壳直接组装 `LibraryWorkspace`。曲库页面调用歌单弹窗，歌单使用曲库公共能力，曲库公共入口已移除页面再导出。 | `src/test/moduleDependencies.test.ts` 检查相对路径静态值导入及再导出，覆盖生产前端图。 |
| 排序偏好 `8b764fa1`、`06d2fbdf` | `LibraryWorkspace`、`CollectionDirectory`、`PlaylistsView` 使用共用偏好读取和更新机制。列表查询、播放上下文与歌单搜索使用同一曲目排序编码。 | `songSortControl.test.tsx` 和 `CollectionDirectory.test.tsx` 覆盖持久化、非法值回退、标签与作用域切换。 |
| LAN 提交摘要 `a62a8b86` | 传输 DTO、Core 确认记录、SQLite 远端应用、快照、主机生成和重读账本均调用 `lan_commit_digest`。 | `echo-sync` 的 `checked_in` fixture 测试固定 v2 摘要及 v1 拒绝，`ledger_protocol` 对比 SQLite 与传输摘要。跨设备恢复另有验收计划。 |
| 同步状态 `0a676625`、`87955e20` | `useAppShell`、`SyncToolbar`、`LanSyncSettings` 经 `lanSyncAdapter` 读取和订阅状态，共用 `compareSyncStatus`。 | `syncStatusOrder.test.ts` 覆盖旧会话、关闭态切库及同版本，`useAppShell.test.tsx` 验证重复通知只刷新一次。 |
| 桌面监听 `c834f29c`、`6779bfe9`、`41fbbf91`、`c981369a` | Tauri 桥接拥有注销。主窗口及刘海窗口共享播放器启动，文件打开握手由 `App` 在活跃监听注册后发出。播放事件名由 Rust 生成。 | `scopedSubscription.test.ts`、`playerStore.test.ts`、`App.test.tsx` 覆盖晚到注销、部分注册失败及过期握手。`task-9.1.mjs --static-only` 检查原生接线。其他 IPC 载荷仍待核对。 |

## 0. 历史实测基线（基于 `c21af22` 的阶段 1 分支上重跑）

| 项 | 实测值 | 命令 |
|---|---|---|
| Rust 测试 | **1716 passed / 0 failed / 8 ignored**（32 个 test target） | `cargo test --workspace --all-features` |
| clippy | **exit 0**（`-D warnings`） | `cargo clippy --workspace --all-targets --all-features -- -D warnings` |
| 覆盖率门禁 | **exit 0**（≥90% 行，排除 `application/testing`） | `node scripts/verify/checks/task-12.8.mjs` |
| 前端测试 | **450 passed / 50 files** | `pnpm --dir apps/desktop test -- --run` |
| 前端 lint | **0 error / 0 warning** | `pnpm --dir apps/desktop lint` |
| 前端 format / typecheck | 全过 | `pnpm --dir apps/desktop format:check` / `typecheck` |
| 规模豁免 | **7 文件 / 4 trait**（棘轮，只能减） | `node scripts/verify/check-scale.mjs` |
| 场景对账 | **spec 621 = trace 621 = manifest 621** | `node scripts/verify/reconcile-scenarios.mjs` |
| 场景证据覆盖 | **621 场景 / 662 证据条**（下限 523/541，只增） | `node scripts/verify/check-scenario-evidence.mjs` |
| 已登记检查数 | **96** | `node scripts/verify/check-verification-validity.mjs` |
| 注入证明 | **64/64 通过，工作树逐字节还原**（本地命令，不在 PR 上跑） | `ECHO_INJECTION_REQUIRE_ALL=1 node scripts/verify/injection-suite.mjs` |
| 验证器自检 | **10 条断言全过** | `pnpm verify:self-test` |
| manifest 任务数 | **140**（其中 46 条 `archived`）/ 621（场景） | `node -e '…manifest.json…'` |

---

## 1. 先跑通这些命令（照抄，不要凭印象）

```bash
# 前端（format:check 不能漏，它曾经红着没人知道）
cd apps/desktop && pnpm format:check && pnpm typecheck && pnpm lint && pnpm test --run && pnpm build

# Rust
cargo fmt --all --check
cargo test --workspace --all-targets --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings

# 治理门禁（聚合入口；CI 按 section 拆到 governance-static 与 Rust(Linux)）
pnpm verify:governance
pnpm verify:governance -- --list-sections                     # 7 个 section 的权威列表
pnpm verify:governance -- --sections=registry,static          # CI: governance-static（PR + main）
pnpm verify:governance -- --sections=coverage                 # CI: governance-static 的 main-only 步骤
pnpm verify:governance -- --sections=rust-static              # CI: Rust(Linux) 的 Rust static gates

# 注入证明（64 条；本地命令，CI 不再为它开 job）
ECHO_INJECTION_REQUIRE_ALL=1 node scripts/verify/injection-suite.mjs
node scripts/verify/injection-suite.mjs --shard=1/3

# 构建纯净性（含产物级证明，会真跑一次 cargo check）
ECHO_PURITY_REQUIRE_BUILD=1 node scripts/verify/check-build-purity.mjs

# 嵌入前端新鲜度（二进制不存在时打印 SKIP，不静默通过）
node scripts/verify/checks/check-embedded-frontend.mjs

# OpenSpec（CLI 是根 devDependency，走 pnpm exec；CI 同一条命令）
pnpm exec openspec validate --archived
```

注意：`cargo` 子命令的参数分隔符 `--` 不能省；`src-tauri` 的包名是 **`echo-app`**（不是 `echo-desktop`），
所以要单独查它用 `cargo check -p echo-app`。

**治理门禁必须独占运行**：`pnpm verify:governance` 里有 5 秒墙钟断言，并行跑别的 cargo / rg / node 扫描会假红。

**静态检查只有一个入口（`quality-core`）**：`cargo fmt --all -- --check`、
`cargo clippy --workspace --all-targets --all-features -- -D warnings`、
`cargo test --workspace --all-targets --all-features` 由治理门首位的 `quality-core` 段与
CI 的 Rust 矩阵执行。`scripts/verify/checks/task-*.mjs` 只做本 task 的定向断言（定向测试名、
契约/文件检查），不再各自起 fmt/clippy 子进程；`task-1.5` 也只剩 ci.yml 结构断言。
因此单独跑 `pnpm verify:task -- <id>` 通过，只说明该 task 的定向行为成立，**不代表静态检查通过**——
合并前仍须跑 `pnpm verify:governance`（或至少 CI 的 rust/frontend 矩阵）。

**`verify:task` 的新签名（一 task 一条命令，按模块分组启动）**：`task-3.mjs`~`task-7.mjs` 从
`<task-id> <test-name>` 改为 `<task-id> <test-name>...`。运行器按每个测试名的**前两段模块路径**分组
（如 `application::import::logic::tests::x` → `application::import`；不足两段的裸名自成一组），
每组只启动一次 `cargo test -p <pkg> --all-features <组前缀>`，然后逐条断言每个声明的名字出现在
`test <name> ... ok` 行中；零测试执行或任一名字缺失即失败。`manifest.json` 中 3.x~7.x 的 230 条
逐测试命令因此合并为 45 条（45 个 task，共 73 组启动，原来 230 次）；`6.8`/`7.2` 等 task 的
非模板命令（`cargo test ... catalog`、IPC 生成器）保持原样。可直接复制的示例：

```bash
node scripts/verify/checks/task-5.mjs 5.2 \
  application::import::logic::tests::default_target_is_artist_folder_with_artist_minus_title \
  domain::text::platform_golden_cases::fallback_labels_are_visible_and_deterministic
```

---

## 2. 已关闭：clippy 存量告警（任务 2.3 / 8.1）

`cargo clippy --workspace --all-targets --all-features -- -D warnings` 退出码 0。

74 条唯一告警分四组清掉（每组一个提交 + 一次全量回归，提交链 `14e1cf4` → `a8c3c82` → `3a93460` → `70ce9cb`）：
机械类 17 / 风格类 23 / 语义类 24 / 文档类 10。

两处值得记住：

- **语义组有一处是真缺陷，不是误报。** `runtime/player/metadata.rs` 把 metadata 缓存锁跨两次仓库读
  （`songs.by_id` + `covers.cover_of`）持有，等于把每个未命中 id 的两次 I/O 串行化在一次队列变更后面。
  已改为按插入取锁（插入幂等，收窄无损失）。这类 lint **不要批量 `#[allow]`**。
- **清零时踩到两个门禁打架。** 清 `redundant_pub_crate` 把 private module 里的 `pub(crate)` 翻成 `pub`，
  顺带把 `LegacyLibraryFileSystem`（17 方法）变成了公开 trait，新触发规模门禁（公开 trait ≤6 方法）。
  豁免清单**不能**吸收它（清单是只减不增的棘轮，扩容本身就是失败）。
  该 trait 本就是"适配器完整性内部契约"，正解是解回 `pub(crate)` 并就地写明原因（提交 `44fe603`）。
  **教训：`pub(crate)` → `pub` 不是纯机械改动，它会改变其它门禁的输入。**

---

## 3. 规模棘轮：两个文件，一个目的（任务 5.5 / 5.8）

`scripts/verify/check-scale.mjs` 是棘轮门禁，数据分成两份：

| 文件 | 作用 | 能不能改 |
|---|---|---|
| `scripts/verify/scale-baseline.json` | 上限集，记录仍可生效的历史豁免 | 按治理规则只能减 |
| `scripts/verify/scale-allowlist.json` | 当前生效豁免 | 只能减，必须是上限集的子集 |

当前豁免 **0 文件 / 4 trait**。原来的七条文件豁免中，五条路径已经失效，另两条已经低于 1000 行。在两份 JSON 中同步删除这些条目，避免回退时重新启用已淘汰的文件豁免。

`check-scale.mjs` 检查当前 active list 是否为上限的子集。PR 门禁从 GitHub 合并提交的第一父提交读取目标分支的两份清单，禁止在同一补丁里通过增加上限放行新增豁免。本地可用 `ECHO_SCALE_BASE_SHA` 指定已存在的目标提交 SHA。

**拆分手法（两种，按"超限在哪"选）**：

1. **超限来自内联测试** → 把 `#[cfg(test)] mod tests { … }` 整块搬到 `<module>/tests.rs`。
   `coordinator.rs` 1377→663、`local_state.rs` 1131→671、`queue.rs` 1114→756 都是这一类，
   `super` 仍解析到被测模块，零可见性改动。
2. **超限来自生产代码** → 按 port/能力分组拆成 `<module>/` 子目录 + 根部薄壳。
   `memory_database.rs` 1028→192 是这一类（只搬测试只能到 986 行，必须真拆）。
   子模块用 `use super::*` 是**该模块既有政策**：`application/testing.rs` 对整个 testkit
   用带理由的 `#![allow(pedantic/nursery)]` 明确豁免（脚手架，非出货业务代码），不是被压掉的告警。

**判据**：文件 ≤1000 行后从 `scale-allowlist.json` **和** `scale-baseline.json` 里同时删条目，
`check-scale.mjs` 仍退出 0。删条目后报红 → 说明没真降下来，**不许把条目加回去**。

---

## 4. 已关闭：检查有效性证明（任务 7.6）

`check-verification-validity.mjs` 证明的是**静态**属性（每个检查有失败路径与观测点）。
"有 `process.exit(1)`"与"该退出码挂在它声称守的条件上"是两件事。

**`scripts/verify/injection-suite.mjs`（manifest `14.8`，已接 `verify:governance` 与 CI）** 补上后者：
真注入违规 → 跑门禁 → 断言**失败原因就是声明的那条** → 还原工作树。
三种注入方式，按侵入性从低到高：

- **fixture**：给门禁一个它本来就接受的可选根（`ECHO_SCALE_ROOT`、`ECHO_LINT_CHECK_ROOT`），**一个仓库文件都不碰**；
- **argument**：用参数点名一个违规（`--bin <垃圾文件>`、一个没有举证的场景 id）；
- **mutate**：改一个仓库文件，跑完还原。每个目标先做内存快照 + 磁盘备份，`finally` 还原，**按哈希校验**，
  并额外逐路径比对前后 git 状态。

**64 条证明全绿**（21 条在 `injection-suite.mjs` 内，40 条在 `injection-governance.mjs`，3 条在
`injection-object-kinds.mjs`）；
每条还断言门禁在**未污染的工作树上是通过的**（正向对照），所以"恒红"的门禁混不进来。
少数无法在任意机器上为绿的门禁（dev 构建的二进制、本就"尚无举证"的真机行）显式标注 `baseline: false`
并附一个明确的通过用例。

**完整性是机械的，不是文档承诺**：套件自己读 manifest，把 **96** 个已登记检查分两类——
**自包含类**（断言在检查内部）：**全部有注入证明**（21 个已登记路径命中 `ENTRIES`），
新增一个没有证明的会让套件退出 1；
**委托类**（断言在它调用的子命令里）**76 个**，由结构规则覆盖：`check-verification-validity.mjs` 要求
"凡调用子进程的检查必须比较 `.status`"，并由 `delegation/*` 三条样例实跑演示（cargo、pnpm、runner）。
套件每次运行都会打印这个数（`note injection-suite: 76 delegating check(s) …`）。

**要加一条新证明**：在 `ENTRIES` 里加一条 `{ id, guard, check, expect, baseline, inject }`，
`expect` 必须写清**失败原因的原文片段**，不要只写 `process.exit(1)`。

---

## 5. 场景命令聚合与证据追溯（任务 7.7 / issue #110 P2-3，已完成）

`scenario-commands.mjs` 现在是 `SCENARIOS: id → {command, evidence}` 注册表：命令按域聚合
（core/desktop/app/player_smoke/perf/vitest 各一条，node 检查与 attestation 逐条），
**证据**逐条声明该场景依赖的测试名/文件/脚本。`manifest.json.scenarios[]` 由它生成
（`gen-scenario-manifests.mjs` 默认模式即漂移门）。

聚合后「命令成功」不再蕴含「这个场景的测试跑过」，证据声明把这条链补回来：

- `validate-scenario-commands.mjs` 逐条校验 evidence：rust 目标须命中对应包
  `cargo test -- --list`；vitest 文件存在、带 `name` 时名称须在文件内；node 目标在
  `scripts/verify/` 内存在；attestation 目标等于场景 ID；
- `check-scenario-evidence.mjs`（`14.7`）冻结「523 场景 / 541 证据条」下限，只增不减；
- `run-scenario.mjs` 执行聚合命令后按 evidence 逐条断言「目标在输出中被观测到」；
- `check-scenario-command-proof.mjs` 改读 `evidence` 的 node 目标做分类，输出与改造前逐行一致。

**先决条件**：`manifest.json.scenarios[]` 与注册表逐条一致（`gen-scenario-manifests.mjs`
默认模式即此漂移门）。**改任何场景命令或证据之前先改 registry 再 `--write`。**

**release-gate 的 delegation**：`ci.yml` 的 `release-gate` 以
`node scripts/verify/checks/task-13.9.mjs --skip-static --delegated=governance,perf,workspace-test,frontend-test`
运行；`task-13.9.mjs` 把 `--delegated` 透传给 `run-scenario.mjs`，后者只跳过注册表里**显式声明**了对应
gate 的场景：`delegatedTo: "governance"`（`LD-R10-S01`、`PHA-R01-S02`，由 governance 的 section 执行）、
`delegatedTo: "perf"`（`SFI-R05-S03`、`LE-R21-S02`、`PM-R13-S05`，由 `pnpm verify:perf` 执行），以及
`delegatedTo: "workspace-test"` / `"frontend-test"`（由 `scenario-commands.mjs` 给 `CORE_ALL` /
`DESK_ALL` / `APP_ALL` / `VITEST_ALL` 命令批量声明，分别由 Linux `rust` 的 workspace 测试与
`frontend` 的完整 Vitest 套件执行）。
没有该声明的一律照常执行；本地不带参数时整门照跑，严格度不变。`--skip-static` 只跳过
reconcile / validate-scenario-commands / gen-scenario-manifests 三步静态预检（已在 `governance-static`
执行），自动化场景与 PRD 矩阵照跑。`check-scenario-evidence.mjs` 校验每个被委托的 gate 在 `ci.yml`
中确有对应执行命令：`governance` / `perf` 匹配 `pnpm verify:<gate>`，`workspace-test` 与
`frontend-test` 则结构解析 `ci.yml`（workspace 命令写作 `cargo test ${{ matrix.packages }} …`，
`--workspace` 在矩阵里，字面量正则会恒假）。

---

## 6. 场景全量 / 真机 / 归档（任务 8.3 / 8.4 / 8.5）

**8.3 已完成的部分**（阶段 1 分支上实测）：
- `pnpm verify:self-test` → 10 条断言全过，退出码 0；
- 三方对账 `spec 621 = trace 621 = manifest 621`，退出码 0；
- `cargo test -p echo-desktop --test player_smoke` 4 条真实 libmpv 冒烟全过（单条复跑亦为绿）。

**8.3 未完成的部分**：`node scripts/verify/run-scenario.mjs --all` 仍非全绿，红的两类性质完全不同：

| 类 | 形态 | 结论 |
|---|---|---|
| 缺人工举证 | 命令是 `check-native-attestation.mjs <ID>`，缺 `artifacts/native-attestations/<ID>.log` | 未完成的工作，需操作者在真机执行 |
| 真缺陷 | 历史上有过 `task-9.5.mjs` 读已拆分的 `runtime/services.rs`（ENOENT）、`LE-R07-S01` 漏 `-- --ignored`（跑了 0 个测试） | 均已修复；它们是"路径/参数随重构漂移"的样板，别再让同类复发 |

**当前 attestation 账本（2026-11 生成树退役后实测）**：走 `check-native-attestation.mjs` 的场景 **59** 条
（分类只由命令判定，不存在第二来源）；已落盘的举证只有 **8** 份（`DAS-R18-S01`…`S08`），**51 条缺 log**。
退役前那套「17 条有 yaml / 42 条有 `.md`、两套互斥」的计数已随生成树删除，不再适用。

复现：
```bash
node --input-type=module -e '
import { scenarioCommands } from "./scripts/verify/scenario-commands.mjs";
const rows = Object.entries(scenarioCommands()).filter(([,c]) => /check-native-attestation\.mjs/.test(c));
console.log("attestation:", rows.length);'   # → 59
node scripts/verify/run-scenario.mjs --all          # 非零即仍有红
node scripts/verify/run-scenario.mjs LE-R05-S01     # 单条：修后 ok
node scripts/verify/run-scenario.mjs LE-R07-S01     # 单条：修后 ok
```
另注：运行器的失败行前缀是 **`error:`**，不是 `FAIL`。用 `grep '^FAIL'` 统计会得到 0，
从而误判成"零失败"——这轮真的这样误判过一次。

**⚠️ 我在这件事上连续给过两次相反的错误结论，错法都记在这里**
（当时 native md 与 scenario yaml 两棵生成树尚在；2026-11 已退役，
下列计数是历史记录，现在的分类只看命令）：

1. 第一版文档写"44 个 native 场景行（每场景一份 md）"的命令被映射成
   `check-native-attestation.mjs`"——**数字和对象都错**：真正走 attestation 的场景数与
   native md 的文件数并不对应，且两套命名空间是**互斥**的（当时实测 42 vs 17）。
2. 随后"订正"成"**0 行走 attestation，不需要任何 log**"——**这才是全错的**。
   错因：拿 native md 的**文件名**当集合去筛 manifest，得出 0，
   再把 0 当成"不存在"。真相是那 42 个 md 对应的是**另一批**场景（它们全部有自动化命令、
   且**没有**对应的 scenario yaml）；attestation 的另外 17 个场景各有 yaml、却不在 native 树里。
3. 同一个病还犯了第二次：用 `grep '^FAIL'` 统计失败 → 0 → 报"零失败"（前缀其实是 `error:`）。

**教训（可直接复用）**：算任何"有多少个 X"之前，先确认**集合本身是同一个集合**。
用文件名去 join 场景清单会静默得到 0，而 0 看起来和"没有"一模一样。
**先打印分母，再相信分子。**（两棵生成树退役后，"文件名集合 vs 命令集合"这类错源消失：
分类现在只由命令判定。）

**17 个带 yaml 的 attestation 场景登记曾自相矛盾**（这是 8.4 真正要处理的东西，也是退役的直接证据）：
它们的场景 yaml 里写着 `layer: automated`，而同一行的 `command` 却是
`check-native-attestation.mjs`（当时实测这 17 条 `layer` 分布 `{automated: 17}`）。看标题
（关闭窗口后继续后台播放、托盘控制、历史跨重启…）这些**确实是** headless 无法自动化的 OS 级行为，
所以更像**生成器把 layer 统一写成 `automated`**，而不是"本该自动化却漏了命令"。
yaml 已删除，这种"自相矛盾"在生成物里不可能再出现；剩下的问题只是这 17 条要不要补举证
—— 不要靠刷 log 把红刷绿，先定案。

**8.4 真机冒烟**：8.4 列举的七类行为在 manifest 里都有对应场景，但其中若干条正落在上面那批
attestation 场景里（如 `DP-R02-S05` 连续下一首播放、`DP-R04-S04` 单曲循环、`DP-R08-S03` 恢复、
`PHA-R01-S01` 歌单与队列日常流程）。**所以 8.4 不是纯自动化可收口的**：它就是要产出这些人工举证。
"真机"那一半里可自动化的部分由 `cargo test -p echo-desktop --test player_smoke`
（真 vendored libmpv）承担，目前 4 条全绿。

**8.5 归档**：依赖上面全部完成。`openspec archive` 前务必跑 `openspec validate --archived`
（它会检查未勾选任务并**退出码 1**）。当前 `--archived` 的结果是 **52 passed / 5 failed**，
5 个失败全是**未勾选任务**（不是 spec 格式问题），见 §9。

**⚠️ 归档流程的两个静默坑**（本轮踩过）：
- 新增能力 spec 必须带 `## Purpose`（≥50 字符），否则归档后主 spec 留 `TBD` 占位。
- Scenario 必须**恰好 4 个 `#`**（`#### Scenario:`）。写成 3 个会**静默失败**，不报错。

---

## 7. 门禁全集（14.1–14.9，都已接电）

登记在 `scripts/verify/manifest.json`，接入 `pnpm verify:governance`（`scripts/verify/ci-governance.mjs`）；
CI 中按 7 个 section 分散到 `governance-static`、Rust(Linux) 与 macOS platform Gate（见 §10.1）：

| 任务 | 脚本 | 它证明什么 |
|---|---|---|
| 14.1 | `check-lint-inheritance.mjs` | 每个 crate 只用 `lints.workspace = true`，无 crate 级覆盖 |
| 14.2 | `check-scale.mjs` + `scale-baseline.json` / `scale-allowlist.json` | ≤1000 行 / 公开 trait ≤6 方法；清单只减不增（`allowlist ⊆ baseline`） |
| 14.3 | `check-toolchain.mjs` | 生效 rustc 与 `rust-toolchain.toml` 完全一致 |
| 14.4 | — | **已退役（2026-11）**：生成树（`tests/scenarios` 与 `tests/native`）删除后由 `gen-scenario-manifests.mjs` 的默认模式（清单 vs 注册表漂移门）接替，接线在 `ci-governance.mjs` 与 `task-13.9.mjs` |
| 14.5 | `check-verification-validity.mjs` | 失败路径 + 观测点；**调用子进程必须比较退出码** |
| 14.6 | `check-build-purity.mjs` | 测试专用模块 cfg 门控 + 默认构建的 `.d` 里不出现 |
| 14.7 | `check-scenario-evidence.mjs` | 场景证据非空且目标可解析；「523 场景 / 541 证据条」下限只增不减 |
| 14.8 | `injection-suite.mjs` | **64** 条"注入违规即失败"证明 + 自包含检查必须带证明；**本地命令**，不再占用 PR job |
| 14.9 | `checks/check-embedded-frontend.mjs` | 二进制里嵌的是当前 `dist`（此前只有手工入口） |

另有 `task-1.6`（fixture 确定性 + 许可清单）在 issue #110 阶段 0 后接入 governance 门禁
（它此前登记在 manifest 却**没接任何 CI job、也没接任何场景**，可以连续红几个月没人知道）。

嵌入前端证明（14.9）的正向检查在 `macOS platform Gate`：该 job 的 `tauri build` 已产出 bundle 与
`apps/desktop/dist`，随后运行 `check-embedded-frontend.mjs --bin …/Echo.app/Contents/MacOS/Echo`。
它的注入证明（`embedded-frontend/stale-binary`）随整个 proof 套件留在本地命令里；
`injection-suite.mjs` 在本地以 `ECHO_INJECTION_REQUIRE_ALL=1` 运行时把「环境不满足」的 skip 变成失败
（与 `check-build-purity.mjs` 的 `ECHO_PURITY_REQUIRE_BUILD=1` 同一契约）。

**教训值得重复一遍**：14.1–14.5 这些检查在本段之前**已经存在，但不在 `manifest.json` 里**，
所以从来没人执行过；本轮又发现两个同类——`pnpm --dir apps/desktop format:check` 早已红灯
（导致 `task-1.2` 是红的而没人知道），`check-embedded-frontend.mjs` 只有手工入口。
排查门禁类问题，**先问"这个检查有没有被执行"，再考虑写新检查**。新写但不接电 = 又一个死门禁。

---

## 8. 施工纪律（用血换的，别重蹈）

1. **动手前先备份工作树**。`tar czf /tmp/echo-wip-*.tar.gz` 这个动作救过场
   （一个子代理留下 525 个编译错误的半成品，靠它整份回滚）。
2. **高峰期不要把事摊给多个 sub-agent**。并行子代理共享同一速率池，会同时撞限流集体阵亡，
   留下半吊子工作树。
3. **"统计为 0" 极易被误读成"代码里没有"**。`grep -E '^\s+pub fn'` 在 BSD grep 下恒 0 命中
   （不支持 `\s`）。要换 `[[:space:]]` 或换工具复核。同族坑：`\|`、`\b`。
4. **结论会随 HEAD 漂移**。写进 spec 的每个数值都要能回答"在哪个 HEAD、用什么命令重跑出来"。
   一条定稿方案被独立复核纠正过 8 处，其中 3 处会导致错误施工。
5. **不要为了让门禁变绿而放宽门禁**。拆测试文件时架构守卫真抓到一条存量越界，
   正确做法是改目录让它合规。
6. **覆盖率数字在大重构后不可信，要先清插桩缓存**。`cargo llvm-cov` 会复用拆分前的 instrumented
   产物，把已缩小的模块仍按旧的数百行统计，报出假红；`cargo llvm-cov clean --workspace` 后同一命令
   恢复正常。看到覆盖率突然掉十几个点，**先 `clean` 再下结论**。CI 是干净 runner，不受影响。
7. **写"注入断言"时，替换串不能仍然包含被查的子串。** 把 `tauri-plugin-dialog` 改成
   `tauri-plugin-dialog-DISABLED`，对人是"删掉了"，对 `String.includes` 是**什么都没改**——
   门禁保持绿色，而证明会以"注入无效"的样子失败。要改成一个不含原串的形态（`…dial0g`）。
8. **改共享声明值时，`replace` 的第一个命中通常是别的规则。** `app-extras.css` 里
   `grid-area: workspace` 先出现在另一个选择器上，全局替换第一处等于没碰目标块。
   注入要**限定在目标块内**（`replaceWithinBlock`）。
9. **断言"失败原因"时先确认分隔符**。`check-scale` 打的是 `FAIL scale gate:\n- …`（冒号后是换行），
   写 `/FAIL scale gate: [\s\S]*/` 会永远不匹配——而"期望失败"的断言不匹配时表现为
   **"门禁失败了但原因不对"**，很容易被读成门禁有问题。本轮 5 条期望值就是这么修出来的。
10. **本机可能出现的假红：agent 运行时的批量删除守卫。** 在把 `verify:governance` 整条跑在一轮里时，
    `check-build-purity.mjs` 的 `rmSync` 可能抛
    `[safe-delete][SAFE_DELETE_BULK_CONFIRM_REQUIRED]`（`count` 累计超阈值 50、`scope=turn`）。
    **单独跑该门禁是 exit 0**，CI 的干净 runner 也没有这个守卫。
    辨认方法：报错里出现 `node-safe-delete-shim.cjs` 就是它，别去改仓库。

---

## 9. 归档校验现状（阶段 1 分支上实测）

`pnpm exec openspec validate --archived` → **52 passed / 5 failed**。5 个失败全部是"有未勾选任务"，
不是格式问题：

| change | 未完成 |
|---|---|
| `2026-10-13-introduce-audio-effects-equalizer` | 20（42/62） |
| `2026-10-20-clarify-sync-module-ownership` | 1（14/15） |
| `2026-10-20-introduce-lan-library-sync` | 4（58/62） |
| `2026-10-24-fix-lyrics-offset-stale-measurement` | 1（19/20） |
| `2026-10-31-enforce-library-first-durability` | 11（59/70） |

归档一个 change 前，必须先把它的任务勾选或书面关闭——校验器会把未勾选任务当成失败。
（issue #110 阶段 2/3/4 的 change 归档时同样受这条约束。）

---

## 10. CI 拓扑与分片（历史 2026-11-02 → 现行见 §10.1–§10.4 与 §11）

> 下表是 2026-11-02（issue #124）的拓扑，仅作历史记录，**不要照着它数实例**。
> 现行拓扑见 §11；现行的 section / task / 注入分片规则见 §10.1–§10.4。

PR CI 从约 21 分钟压到 10 分钟以内的改造后，`ci.yml` 曾有 **18 个 job 实例**（Rust 三平台、
Frontend 三平台、4 个 task 分片、2 个注入分片、独立 Perf 等）。那一版的分层规则是
`Test` 的 `if` 为 `github.event_name != 'pull_request' || matrix.platform == 'Linux'`，
关键路径是 `Release gate`（实测 888s）与 `Rust (Linux)`（685s），实测数据见
`openspec/changes/archive/2026-11-02-ci-pr-under-10-min/evidence/ci-pipeline-review-2026-10-28.md` 的「PR CI 实测（2026-11-02，run 41393026889）」。
后续两轮压缩（issue #156/#158，以及 #159 的减半）已把该拓扑替换为 §11 的形态。

### 10.1 governance 的 7 个 section 与执行位置

`ci-governance.mjs --list-sections` 是权威列表；`task-1.5` 逐个断言每个 section 在 `ci.yml` 中有执行位置。

| section | 执行位置 |
|---|---|
| quality | Rust(Linux) 的 Format / Clippy / Test（macOS/Windows 在 main 的 `rust-desktop`） |
| registry | `governance-static`：`--sections=registry,static` |
| static | 同上 |
| coverage | `governance-static` 的 main-only 步骤：`--sections=coverage` |
| rust-static | Rust(Linux) 的 `Rust static gates`：`--sections=rust-static` |
| purity | `governance-static` 的 `Run build purity gate`（`ECHO_PURITY_REQUIRE_BUILD=1`） |
| embedded | `macOS platform Gate`：`check-embedded-frontend.mjs --bin …/Echo.app/Contents/MacOS/Echo` |

注入证明不再是一个 section：它只作为本地命令维护，`task-1.5` 断言 `ci.yml` 中没有任何 job 执行它。

### 10.2 task gate 清单

`task-gates` 只剩一个 `core` 分片，运行 4 条没有等价覆盖的 gate：`1.1`、`1.3`、`12.5`、`13.3`。
`13.1` 在 Frontend job（构建产物 + Chrome），`16.1` 以 `--static-only` 在 governance-static，
`8.12`/`13.2` 在 macOS native Gate，`1.7` 在 governance-static。其余 37 条旧 gate 在
`manifest.json` 中标记 `archived: true`，`archivedReason` 写明承载 gate（workspace test / Frontend
job / platform Gate）；`run-task --all` 跳过它们，单独点名仍可运行。`task-1.5` 断言分片恰为这 4 条，
并校验每条归档理由指向的承载 gate 在 `ci.yml` 中真实存在。

### 10.3 注入证明分片

`injection-suite.mjs --shard=<i>/n` 由 `injection-shard-plan.mjs` 的 `ENTRY_SHARDS` 显式分配：条目
按测得成本分片，`embedded-frontend/stale-binary` 钉在 shard 1，因为它需要壳二进制与 dist。每次调用
都校验并集等于全集、各片互斥且非空、索引在范围内；`--only` 与 `--shard` 可组合，分片作用在过滤后
的子集上。CI 不再调用它（`n=3` 仅用于本地并行）。

### 10.4 release gate 的三个契约

- `pnpm verify:perf` 聚合执行 `SFI-R05-S03`、`LE-R21-S02`、`PM-R13-S05` 三条性能场景
  （注册表 `delegatedTo: "perf"`）。
- `task-13.9.mjs --delegated=governance,perf,workspace-test,frontend-test`：把注册表中显式声明给这四个
  gate 的场景标为「由对应 job 覆盖」，而不是静默跳过；`check-scenario-evidence.mjs` 要求 `ci.yml` 里
  确有 `pnpm verify:governance`、`pnpm verify:perf`、Linux `rust` 的 workspace 测试与 `frontend` 的
  完整 Vitest 套件。
- `--skip-static` 只跳过 reconcile / validate-scenario-commands / gen-scenario-manifests 的静态预检
  （已在 `governance-static` 执行）；自动化场景与 PRD A1–A14 矩阵照跑。不要把它当成「跳过场景」。

## 11. CI 拓扑（2026-11-17，issue #156 / #158 / #159）

| job（实例数） | 职责 | 关键点 |
|---|---|---|
| `Rust (Linux workspace)`（1） | fmt / clippy / 全量 workspace 测试 / rust-static | 唯一的 PR Rust 实例；`cargo test --workspace` 是该 job 最后一次构建型 cargo 调用（缓存形态） |
| `Rust desktop (macOS/Windows)`（2，仅 main） | fmt / clippy / 全量 workspace 测试 | main-only；`--workspace` 包集，是 macOS/Windows fmt/clippy 的唯一承载者 |
| `Frontend (Linux)`（1） | format / lint / typecheck / 全量 Vitest / build / 13.1 headless E2E | 单腿；13.1 用 `--no-build`，复用前一步 `Build` 的 dist |
| `macOS native Gate`（1） | 8.12 / 13.2 | 自行 stage `target/Frameworks` 的 vendored dylib；13.2 不再裸跑 `player_smoke` |
| `macOS platform Gate`（1） | 1.9 / 1.10 / 9.7 + embedded-frontend 新鲜度 | 用 `tauri build` 产出的 bundle 二进制做嵌入检查，不额外编译；release 形态缓存键 `macos-desktop-release` 独占 |
| `Windows platform Gate`（1） | 9.7 / 9.8 / 17.1 / 18.1 | vendored libmpv 由 LFS 提供 |
| `Task gates (core)`（1） | 4 个独有 gate + `pnpm verify:perf` | `save-if: false`，`--release` 产物不落缓存 |
| `Governance static gates`（1） | purity / registry / static / 16.1 静态契约 / 依赖审计；main 上另跑 coverage | coverage 与其工具安装在 PR 上跳过 |
| `Dependency audit`（独立 workflow，定时） | 1.7 在线半 | 每日 03:00 UTC + 手动触发 |
| `Release gate`（1） | 13.9 自动化场景 + PRD 矩阵 | `--skip-static --delegated=governance,perf,workspace-test,frontend-test` |

缓存只有 5 个写者 key（`linux-workspace`、`macos-desktop`、`macos-desktop-release`、`windows-desktop`、`governance-static`），
且只在 main 写入；其余 job 只恢复不写入。

`macos-desktop-release` 由 `macOS platform Gate` 独占：它存 release profile（`tauri build --target
aarch64-apple-darwin`）的产物，与 `macos-desktop` 的 debug 形态（`cargo test`）目录与 profile 都不同，
互相顶替只会得到一次冷构建。同一个 job 内至多一个 Rust 缓存步骤——`Swatinem/rust-cache` 会把整个
`target/` 按每个键各存一遍，两个步骤等于同一份字节存两次，直接吃掉 10 GB 配额。

注入证明套件不再是 CI job：`node scripts/verify/injection-suite.mjs` 作为本地命令保留，
`task-1.5` 断言 `ci.yml` 中没有任何 job 执行它。

`task-1.5` 反向锁定本节的结构：给 Rust 矩阵加回 macOS/Windows 分片、把 coverage 改成无条件执行、
让 `rust-desktop` 丢掉 fmt/clippy、把 `pnpm verify:perf` 挪出 `task-gates`、给 `paths-ignore`
加一个门禁输入、或把注入套件加回某个 job，都必须让结构门禁失败。

**`paths-ignore` 的真实边界**（2026-11-17 实测）：`paths-ignore` 只在**新建 PR** 时决定是否触发；
PR 一旦存在，后续每次 push 都按整个 PR 的 diff 重新判定，所以往已开 PR 上推纯文档提交**仍会跑全量**
（commit `9d597894` 只改 `docs/arch-standards-remaining.md`，照样起了 8 个实例）。它省的是「只改文档的独立
PR」，不是「PR 里的文档提交」；后者只能靠合并前压提交来省。归档的 37 条 task 也不再需要
逐条执行，`task-1.5` 会校验每条归档理由指向的承载 gate 真实存在。

`macOS native Gate` **由红转绿**（删除 13.2 裸跑 `player_smoke`）。注意它的**墙钟没有可测量的收益**：
五次 run 分别为 334s / 264s（旧）、196s / 326s / 257s（新），196s 是方差低点。删除的收益是去掉一条既有红，
不是省时间。**同理，本页任何单次 run 的秒数都不能当作「省了多少」的证据** —— 同一份代码三次冷 run
的墙钟极差 402s（38%），总 runner-秒极差 1226s（17%）。

### 11.1 新拓扑的第一次实测（2026-11-17，run `44056150689`）

8 个实例全部 success，**3440 runner-秒 / 15m58s 墙钟**，缓存库为空（`active_caches_count: 0`，
8 个 job 全部 `No cache found`），与旧 run 同条件。

| job | 旧 `44041257877` | 新 `44056150689` | Δ |
|---|---|---|---|
| `Rust (Linux workspace)` | 533s | 670s | +137s |
| `Frontend (Linux)` | 57s | 96s | +39s（+`13.1` 27s） |
| `Task gates (core)` | 683s | 466s | −217s |
| `macOS platform Gate` | 463s | 511s | +48s |
| `macOS native Gate` | 257s | 285s | +28s |
| `Windows platform Gate` | 381s | 305s | −76s |
| `Governance static gates` | 463s | 170s | −293s（coverage 移出） |
| `Release gate` | 1033s | **937s** | −96s |
| 三个 injection 分片 | 1338s | — | −1338s |
| `Task gates (desktop)` + `(frontend)` | 790s | — | −790s |
| `Rust (macOS core)` + `(Windows core)` | 466s | — | −466s |
| **合计** | **6464s / 15 实例** | **3440s / 8 实例** | **−3024s（−46.8%）** |

相对本 change 引用的 7233s 基线是 −52.4%；相对最低的冷 run 6464s 是 −46.8%。两次旧 run 相差 769s，
「精确 50%」不可证，能确定的是实例数 15→8 与上表逐 job 实测。

**删掉的墙钟不等于省下的墙钟：被删的编译型步骤本身也在预热 `target/`。**

| 删除项 | 名义墙钟 | 实际净省 | 机制 |
|---|---|---|---|
| `Task 16.1`（Rust Linux） | 203s | **77s** | 它是该 job 第一个 `cargo check`；删后 Clippy+Test 从 265s 涨到 594s（+126s） |
| workspace test + 完整 Vitest（Release gate） | 432s | **137s** | 同样暖机；保留的按包 cargo 从约 500s 涨到约 795s（+295s） |
| Injection proofs ×3 | 1338s | 1338s | 元测试，无下游编译依赖 |
| Task gates desktop + frontend 分片 | 790s | 790s | 纯重复执行，整实例移除 |
| Rust macOS/Windows core 分片 | 466s | 466s | PR 不再启动这两个实例 |
| coverage（governance） | 290s | 290s | 移到 main-only |

所以「删重复执行 / 删元测试」是一比一收益；「删编译步骤」只有整实例移除时才算全额，留在同一 job 内
只是把编译搬到了后面第一个真正编译的命令里。**改 CI 前先判断要删的步骤是不是该 job 的第一个编译动作。**

**关键路径 937s（`Release gate`），未达 design.md 的 ≤600s 目标。** 第二轮改造（design.md 迁移步骤 4
已预先授权，不改 spec）在本分支实施：`task-9.1` / `11.7` / `11.8` / `12.4` / `12.7` / `13.8` 增加
`--static-only`，release gate 只跑各自的静态契约（结构守卫、WCAG 对比度与 reduced-motion、迁移与命令面、
快捷键映射、导入 wiring），cargo/typecheck/Vitest 半由 `workspace-test` / `frontend-test` 承载；
`DP-R07-S02` / `DP-R01-S01` / `SFI-R12-S01` 显式 `delegatedTo: workspace-test`（player_smoke 四例与
import 契约均由 workspace suite 承载）；文件投放组合的整包 `cargo test` 收窄到各自的测试名过滤。
本地暖缓存下 release gate 场景执行 8s（24 批 / 561 场景 / 497 委托）；CI 冷缓存仍要付一次
`echo-core` / `echo-desktop` 测试编译（由第一个 cargo 命令吸收），预计 `Release gate` 降到约 450–550s。
届时关键路径变成 `Rust (Linux workspace)`（670s，其中 `Test` 469s），10 分钟墙钟目标仍达不到。

**合并后需复核的悬项**：旧拓扑的热态数据里 core 会逼近 Release gate（`42847291259` 667s vs 684s；
`42779096853` 681s vs 785s），但旧拓扑的 release-gate 有专属缓存键，本分支改为共享 `linux-workspace`，
新拓扑的热态数字尚不存在。合并后若观测到 `Task gates (core)` ≥ `Release gate`，应把 perf 拆回独立 job
（其余四项保留），并另开 perf 段缓存的 issue。

