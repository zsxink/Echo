# Proposal

## Why

分支 `feat/library-storage-optimization` 引入的自动维护（`application/maintenance.rs` 与 `domain/object_store/cleanup/`）绕过目录 durable commit，直接物理删除或原地改写已被物化索引（`echo/state/materialized-checkpoint.json` 的 `files_snapshot`，path → blake3）跟踪的文件，在真实音乐库上造成已提交记录与物化索引分裂，严格恢复 `RootControlPlane::recover()` 必然失败（`open checkpoint file [io]`，启动持续输出 `deferred strict library audit rejected the directory evidence io`）。问题已在真实音乐库复现并量化（favorite 索引 484 / 磁盘 45、438 条 indexed-but-missing；442 条 playlist-item 摘要失配、其中 390 条被写入 `added_at = 1000` 的 1970 伪造时间），必须在自动维护随分支合入 `main` 前修复协议与维护边界，并交付一次性离线修复手段救回已损坏的真实目录。

关联 Issue：#222（本修复主 issue，记录完整损坏事实与修复范围）与 #221（[存储优化] 音乐库自动维护与数据质量诊断；其正文仅覆盖健康检查、存储分析与文档，不足以覆盖本次数据损坏修复，已在 #222 中关联引用）。

## What Changes

- **补齐 durable 协议「记录/受限状态移除」表达（P1）**：在 `LibraryBatch` 新增可选且缺省不序列化的 `record_removals` 与 `state_removals`（携带 typed 目标身份与期望 blake3 摘要，不携带任意路径），使目录提交能够原子表达「文件从物化索引与磁盘同时消失」。同步打通提交前摘要前置条件、`changed_paths` 中断跳过集、`materialize`/`track`/`begin_edit` 追赶物化、`write_checkpoint` 前目录刷盘、`preflight_capacity`、`Contents::merge`（覆盖快照合并）与 SQLite `library_recovery_records` 移除，保证崩溃各窗口重放收敛、增量追赶与覆盖压缩重建结果一致。空移除字段序列化时完全省略，既有提交 JSON 与 canonical digest 逐字节不变。
- **对齐覆盖合并的墓碑语义（P1）**：修正 `checkpoint.rs` `Contents::merge` 仅按 `object_key` 后者覆盖前者的行为，使其与增量投影 `retained::save` 的墓碑优先规则一致（已存在的墓碑不被后续非墓碑 envelope 替换）；coverage 锚点领先物化索引时，物化层按已验证覆盖镜像对齐受管索引集合，清除索引中已被覆盖镜像淘汰的遗留路径（不触碰未索引磁盘文件）。
- **维护全面改走 Port + durable commit（P2/P3/P4，方向 A/C）**：
  - Domain 的 `cleanup/` 与 `diagnostics/` 改为纯规则与纯计划，不再使用 `std::fs` 做删除/改写（或扫描）。
  - favorite 重新评估结论：`revision == 0 && is_favorite == false` **不是可安全删除的冗余记录**（`continuation.rs` 明确 `is_favorite:false` 是真实负状态，`portable-library-layout` 允许以 false 状态表达取消收藏），取消 favorite 自动删除阶段，改为只读计数报告。
  - playlist-item 时间戳重新评估结论：目录协议内不存在可证明缺失 `added_at` 的既有事实（HLC 是最后更新时钟而非加入时刻，文件 mtime 与 SQLite 回填均被规格禁止），取消 `infer_added_at` 与原地原子改写，改为只读审计报告缺失数量，`added_at` 保持缺省，不伪造 1970 时间、不改写旧记录（对齐 LD-04 与方向 C）。
  - 允许执行的移除（经策略证明的墓碑退休、终态且有独立回执/账本证明的成对 pending 回收）一律构造 `LibraryBatch`（`origin = recovery`，确定性 `operation_id`）经 `LibraryDurabilityPort::commit` 与既有 `commit_then_project` 提交，由 durable 层更新磁盘与索引。
- **Tombstone 与 Pending 安全约束（P4）**：tombstone 仍要求过保留期 + `SyncStateVerifier` 全部相关设备确认（`unknown`/未确认/对象存储未证明场景保留），且仅处理物化索引内 typed 路径、索引摘要与磁盘一致的条目；legacy 无类型路径旧 tombstone 保留。pending 自动清理默认仍为 `auto_cleanup_timeout_pending = false`；显式开启时仅回收有类型 `StateKey`、namespace/`author`/`mutation_id`/`body_digest` 精确配对、`disposition` 为终态（`Confirmed`/`Rejected`）、按 `frozen_at_ms` 超过阈值且存在独立回执/账本结果证明的 `Pending` + `PendingDisposition` 对，并保证**同一对在同一 `LibraryBatch` 中原子移除**；无类型键（`key: None`）、单侧缺失、非终态、`LegacyEvidence` 命名空间证据一律保留并报告。
- **Checkpoint 孤儿清理单一实现（P5）**：删除 `cleanup/checkpoints.rs` 的 `CheckpointManager` 重复实现及其导出/旧集成测试，Infrastructure 在排他写锁下复用 `durability/snapshot.rs` 的 `collect()`，统一使用双根（`ANCHOR` coverage + `CHECKPOINT` materialized 实际存在的根）完整引用图与删前 blake3 校验，遇未知文件或摘要不符全部保留并报错。`checkpoint_orphan_min_age_hours` 仅作 manifest 配置反序列化兼容字段保留（沿用 `checkpoint_retention_count` 兼容先例），不再驱动独立删除规则。
- **P6 死接口按 CODE_STANDARDS §9 清理（BREAKING，内部工作区契约）**：删除零消费者的 `maintenance_diagnostics` Tauri command、注册项、前端 bridge 参数映射、mock bridge 联合项、IPC DTO 模块与生成器条目（并用 `echo-generate-ipc` 重新生成 `ipc-types.generated.ts`）、`AppServices` 方法与对应测试；级联删除随之失去唯一外部消费者的 `HealthChecker`/`StorageAnalyzer`（`diagnostics/health_check.rs`）导出，清理 `infrastructure/filesystem/mod.rs` 无消费者的报告类型再导出，以及随之无消费者的 `CheckpointManager`/`RecordsOptimizer`/`TombstoneCleaner`/`PendingCleaner` 等公开导出。理由与备选「新增设置界面」的取舍见 `design.md` D7。
- **一次性数据修复工具（独立交付物，方向 D）**：新增目录型 example `crates/echo-core/examples/repair_maintenance_index/`（`main.rs` 入口 + `tool.rs` 实现，单文件 ≤1000 行），不进入任何产品运行路径，不修改产品模块的公开修复 API。用于离线修复已损坏真实音乐库：基于权威 `LibraryReplay`（coverage + 已提交 journal）与既有物化索引重建 `materialized-checkpoint.json` 及所需 `files_snapshot` 叶子（从 replay 补回缺失物化文件、以 replay 规范字节恢复被原地改写的已物化记录并重算摘要、剔除磁盘缺失且 replay 无来源的悬空索引项、保留非 replay 现存文件字节并重算其索引摘要），不改变 `LibraryReplay` 链头 `(seq, digest)` 与 `coverage-checkpoint.json`。工具离线独占 `echo/write.lock`、默认 dry-run、默认拒绝真实音乐库路径（须显式 `--allow-real-library` 覆盖）、`--apply` 写前在库外做字节校验备份与写前日志、失败自动回滚并支持 `--rollback`、重复执行字节级幂等，写后以真实 `RootControlPlane` 严格 `recover()` 验收通过才算成功。
- **维护报告与文档同步**：`MaintenanceReport` 移除误导性的「records 优化删除 / 时间戳修复」结果字段，改为只读 `records_quality`（显式未收藏计数、缺失 `added_at` 计数等）；同步修订 `docs/maintenance.md`、`docs/configuration.md`、`docs/architecture/auto-maintenance.md` 与 `CHANGELOG.md` 中宣扬直接删除 favorite、推断回填 `added_at`、`CheckpointManager` mtime 规则和 `maintenance_diagnostics` IPC 的内容。

## Capabilities

### New Capabilities

无（不新建能力目录；行为契约落在既有 `library-durability` 与 `portable-library-layout`）。

### Modified Capabilities

- `library-durability`: 新增 LD-16（维护写入的目录权威提交与物化索引一致性）、LD-17（墓碑与被压制记录的覆盖快照一致性及墓碑安全退休）、LD-18（pending 与处置成对安全回收）、LD-19（checkpoint 分片孤儿回收复用双根引用图单一实现）四项需求；强化既有 LD-01、LD-02、LD-04、LD-06、LD-13、LD-14 在自动维护场景下的可验证约束。
- `portable-library-layout`: 新增「维护不得删除显式未收藏状态或伪造成员加入时间」与「维护移除与一次性索引修复不破坏对象接续和严格恢复」两项需求，落实 `可携带对象资料`（不伪造时间、不回填旧记录、`取消收藏不留下悬空记录`）与 `对象资料接续与对账` 在自动维护与一次性修复场景下的行为边界。

## Impact

### 全局影响与分支策略（必须先拆分与恢复治理资产）

- **本 change 产物位置与实施落点**：propose 产物按用户指定在当前工作树 `feat/library-storage-optimization` 上创建；**apply（代码实现）不得直接叠加在当前混杂分支现状上**，必须先完成分支拆分与治理资产恢复。推荐落点：从清理后的存储基线切出独立实施分支（如 `fix/maintenance-index-corruption`），最终通过关联 #222（并引用 #221）的 Pull Request 合入 `main`；按 `AGENT.md` 先完成实现与规定验证、同步 delta spec 到主规格、归档本 change 后再提/合 PR，禁止直推 `main`。
- **必须先拆分 `feat/library-storage-optimization`（当前领先 `origin/main` 5 个提交）**：
  - `git log --reverse origin/main..HEAD` 实测为 `fa46ab23`（player）、`5d271764`（维护 + 删除仓库脚本）、`a08d8fde`（checkpoint/pending 清理）、`f3c99d4b`（player）、`9f88e238`（player）。其中 `fa46ab23`、`f3c99d4b`、`9f88e238` 是与存储无关的 player 修复（涉及 `PlayerBar`/`positionTicker`、`runtime/player/snapshot.rs`、`player/actor/seek_transition.rs`），**应拆分到独立分支与独立 PR 合入 `main`**，不得混入本存储修复 PR。
  - 存储改动 `5d271764`、`a08d8fde` 保留在存储基线分支。注意不能直接从 `origin/main` 拉分支实施本修复，因为 `application/maintenance.rs`、`domain/object_store/cleanup/`、`MaintenanceConfig`、`MaintenanceWorker` 等维护代码只存在于这两个存储提交中，`origin/main` 上并不存在；因此本修复必须建立在清理后的存储提交之上（或作为存储 PR 的后续依赖 PR）。
- **必须先恢复被 `5d271764` 删除的版本控制治理/构建资产**：实测 `5d271764` 以「仓库脚本清理」删除了 168 个文件，包括整个 `scripts/verify/`（`ci-governance.mjs`、`scenario-commands.mjs`、`spec-scenarios.mjs`、`reconcile-scenarios.mjs`、`check-scale.mjs`、`scale-allowlist.json`、`scale-baseline.json`、`check-scenario-evidence.mjs` 等）以及 `scripts/release/`、`scripts/perf/`、`scripts/diagnostics/`、`scripts/audio-effects/`、`scripts/echo.mjs`、`scripts/gen-fixtures.mjs` 等，而 `package.json` 的 `verify:governance`/`verify:scenario` 和 `.github/workflows/*.yml` 仍引用这些路径。当前分支 `pnpm verify:governance` 无法运行，CI 必红。apply 前必须从 `origin/main` 恢复这些跟踪文件，并清理 `5d271764` 新增的危险/失效临时脚本 `scripts/cleanup-operations.sh`（默认指向 `$HOME/Music/音乐库`，按 mtime 直接 `rm` 删除不可变操作回执 `echo/state/operations`，破坏 `read_operation`/`chain` 回执证据，且管道子 shell 使 `DELETED` 计数恒为 0）与 `scripts/investigate-checkpoints.sh`（基于已被证伪的 checkpoint 分组假设的一次性调查脚本）。
- 当前分支混有两个已归档 change（`2026-12-29-library-storage-optimization` 设了 `skip_specs: true`，`2026-12-29-checkpoint-pending-fixes` 的 `specs/` 为空目录），历史归档目录保持不改；本 change 用正式 delta spec 将维护安全契约补入主规格。

### 受影响模块边界与依赖方向

- **Domain（纯模型与纯规则，不碰 `std::fs`）**：`domain/library/durability.rs` + 新 `domain/library/durability/removal.rs`（移除目标类型与校验）、`domain/library/portable.rs`（共享记录相对路径纯函数）、`domain/library/maintenance_report.rs`（报告模型）、`domain/library/maintenance_config.rs`（兼容注释更新，字段默认值不变）、`domain/object_store/cleanup/{tombstones,pending,records,mod}.rs`（纯 planner/分析器；`checkpoints.rs` 删除）、`domain/object_store/diagnostics/{orphan_detector,mod}.rs`（纯内存引用分析；`health_check.rs` 删除）。保留纯策略 `SyncStateVerifier`。
- **Application（用例编排、Port 定义，不依赖 `crate::infrastructure`）**：`application/maintenance.rs`（协调严格前置审计、调用纯 Domain planner、构造 `LibraryBatch` 并复用 `application/library_commit.rs` 的 `commit_then_project`、汇总报告与错误）、`application/ports/maintenance.rs`（保留 `MaintenanceReportSink`，新增聚焦的 `MaintenanceCleanupPort`，仅 2 个方法）。不修改已达 15 方法上限的 `ControlPlanePort`，也不给已有 6 个方法的 `LibraryDurabilityPort` 加第 7 个方法。
- **Infrastructure（实现 Port、索引、原子发布与双根 GC）**：`infrastructure/filesystem/durability.rs`（当前 928 行，仅做少量接线，保持 <1000 行）、`durability/transaction.rs`、`durability/checkpoint.rs`、`durability/snapshot.rs`、新 `durability/removal.rs`（如需）、`infrastructure/filesystem/portable_migration.rs`（委托 Domain 路径纯函数）、`infrastructure/sqlite/durability_projection.rs` 与 `durability_projection/retained.rs`（同事务删除 `library_recovery_records` 对应行）、新 `infrastructure/filesystem/control_plane/maintenance.rs`（`impl MaintenanceCleanupPort for RootControlPlane`，避免 `control_plane.rs` 914 行突破 1000 行）、`infrastructure/filesystem/control_plane.rs`（仅 `mod` 声明 1 行）。
- **Platform / 装配层**：`crates/echo-desktop/src/runtime/app.rs`（`RoutedRuntime` 仿照 `download` 增加 `maintenance_cleanup: Arc<dyn MaintenanceCleanupPort>`）、`crates/echo-desktop/src/runtime/maintenance_worker.rs`（传递 Port 与 `SqliteDatabase` 投影接口，去掉 `echo/` 物理路径直传维护器做删除的做法）、`apps/desktop/src-tauri/src/main.rs`（传参接线并移除 `maintenance_diagnostics` 模块声明）、`apps/desktop/src-tauri/src/bootstrap.rs`、`shutdown.rs` 如有引用核对。Core 不依赖 Tauri/mpv/UI（`docs/DESIGN.md` §2.2、`docs/PRODUCT.md` 核心约束）。

### 接口、协议、兼容与文档影响

- **Durable JSON 协议**：`LibraryBatch` 新字段带 `#[serde(default, skip_serializing_if = "Vec::is_empty")]`，不带移除的既有批次序列化字节与 digest 完全不变；`manifest.format_version`（`CURRENT_FORMAT_VERSION = 3`，上限 `OBJECT_STORE_COMPRESSED_VERSION = 6`）与 `is_compatible()` 不变，不触发对象存储 v5/v6 升级或 `compressed_receipts()` 变化。旧二进制读取到含非空 removals 的活跃 journal 提交时因 `deny_unknown_fields` 失败关闭（符合 LD-09 旧程序不写入新目录语义），不会静默忽略移除。`LibraryCheckpoint`、`Coverage` v2、`Checkpoint` v2、`Snapshot` JSON 格式均不变，远端同步传输 DTO 不携带 `LibraryBatch.removals` 之外的新载荷类型（removals 属本机目录 redo 协议，不进入 LAN/对象存储网络消息）。
- **SQLite**：无 schema 迁移、无新表/索引；仅在既有投影事务内按 `commit.record_removals`/`state_removals` 同步删除 `library_recovery_records` 对应 `object_key` 行并推进水位，随后走既有 `retained::retry`。
- **IPC / TypeScript（BREAKING 内部契约）**：删除无消费者的 Tauri command `maintenance_diagnostics` 及 `BridgeCommandArguments`/`ipc-types.generated.ts` 中对应项；该命令在 `apps/desktop/src/` 与 `dist/assets` 零调用点，无用户可见功能或外部 API 消费者损失。维护报告 JSON 新增 `records_quality` 可选字段、移除旧 `records_optimization` 与 `playlist_timestamp_repairs` 字段：旧报告文件缺少新 `Option` 字段可读（反序列化为 `None`），旧多余字段因 `MaintenanceReport` 未设 `deny_unknown_fields` 被忽略，`MaintenanceLogger::latest_report` 继续可用。
- **产品、路线图与界面基准**：落实 `docs/PRODUCT.md`「持久化目标以本地音乐库目录为准」「收藏状态属于歌曲资料的一部分」与 `docs/ROADMAP.md` 二期离线恢复目标；遵守 `docs/DESIGN.md` §2.2/§5 分层与目录优先于投影约束。不新增任何界面、页签或文案，因此无需改动 `docs/interface-terminology.md` 与 `docs/prototype/`；P6 选择删除死 IPC 而非新增设置面板，正是遵守该界面基准与已确认的 Non-Goal。

### 代码规范与治理约束

- 适用 `openspec/CODE_STANDARDS.md`：§2.1（单文件 ≤1000 行、目标 ≤500 行、单一职责拆分、公开 trait ≤6 方法）、§3.1–§3.2（Presentation → Application → Domain、Infrastructure 经 Port 接入、Domain 零文件系统、接口小且聚焦）、§3.3（Ports and Adapters、Command、Unit of Work/目录提交优先）、§4.1–§4.2（fmt、Clippy `-D warnings`、`thiserror`/既有类型化 `Error`、运行路径无 `unwrap`）、§8（临时目录与固定样本测试、领域修复复现测试、>90% 目标）、§9（规范条款 → 门禁、残留实现/导出/测试替身/登记资产清理）。
- 适用 `openspec/specs/engineering-governance/spec.md`：规模棘轮（`scale-allowlist.json` 的 `files` 为空，任何源文件不得超 1000 行；白名单只减不增）、架构守卫自证（在 `tests/arch.rs` 新增 Domain maintenance 模块禁 `std::fs` 规则时附注入违规自证测试）、门禁不得静默通过、规格追溯三方一致（`library-durability` 前缀 `LD`、`portable-library-layout` 前缀 `PLL`，delta 同步到主规格后派生新 ID，同步登记 `docs/traceability.md`、`scripts/verify/scenario-commands.mjs` 并运行生成器更新 `manifest.json`，`rust` evidence 指向真实测试全名）、代码变更的规格复核与残留清理。
- 本阶段（propose）只产出规划产物，不修改任何项目代码、不执行 apply、不归档 change。
