# Design

## Context

本设计只引用已从当前 HEAD（`feat/library-storage-optimization`）核实的事实；变更动机与 P1–P6 实测数字见 `proposal.md`，行为契约见 `specs/library-durability/spec.md` 与 `specs/portable-library-layout/spec.md` 的 delta。

### 代码现状核查（apply 前必须在清理后的存储基线上复核）

1. **物化索引的数据结构与唯一写入点**：
   - `crates/echo-core/src/infrastructure/filesystem/durability.rs:58-68` 定义私有 `Checkpoint { version, seq, head, files: BTreeMap<String, String>, #[serde(default, skip_serializing_if = "Option::is_none")] files_snapshot: Option<snapshot::Snapshot> }`。注意 `version`、`seq`、`head`、`files` 均**无** `skip_serializing_if`，v2 落盘恒为 `"files":{}`、`"head":"..."`，并带 `"files_snapshot":{...}`。
   - `durability/snapshot.rs:14-18` `Snapshot { shards: BTreeMap<String, String>, entries: usize }`（字段顺序即 serde 顺序）。叶子分桶规则在 `snapshot.rs:47-73`：`bucket(key)` = `blake3(key.as_bytes()).as_bytes()[0]` 的两位小写 hex（`00`..`ff` 共 256 桶）；叶子内容是 `BTreeMap<&str, &T>` 经 `portable::encode`（即 `serde_json::to_writer` 紧凑 JSON，`portable_migration.rs:146`）序列化的字节；叶子文件路径为 `echo/state/checkpoint-chunks/<blake3(leaf_bytes)>.json`，文件名 digest 就是文件内容的 blake3。
   - 索引从 `checkpoint.rs:243/250/289` 的 `files.insert(...)` 增长；全 `infrastructure/filesystem/` 不存在 `files.remove`/`retain`/`clear`。`state_path` 为 `echo/state/{kind.directory()}/{state.id}.json`（`checkpoint.rs:166`）；记录路径为 `portable::record_relative(record)` = `echo/records/<kind>/[<deleted-kind>/]<uuid[..2]>/<uuid>.json`（`portable_migration.rs:30-53`）。** tombstone 的 `record_relative` 是 `echo/records/tombstones/<deleted_kind.dir_name()>/<prefix>/<uuid>.json`**，而 legacy 无类型路径是 `echo/records/tombstones/<prefix>/<uuid>.json`（`ControlPlanePort::read_tombstone_document` 两者都查）。
   - `DurableStateChange::storage_key()`：`key: Some(k)` → `k.canonical()`（`StateKey` 的 canonical JSON）；`key: None` → `serde_json::to_string(&(self.kind, self.id))`。`DurableStateChange::validate` 强制 `key: Some` 时 `id == key.storage_id()?` 且 `kind == key.target.kind()`。
2. **严格恢复与追平的执行顺序（`durability.rs` + `transaction.rs`）**：
   - `RootControlPlane::recover` → `durability::recover` → `begin_edit(verify_materialized_files = true, materialize_commits = true)`。`begin_edit` 先 `chain()` 读取 `coverage-checkpoint.json`（`ANCHOR`）与 `echo/transactions/<uuid>/committed.json` 活跃后缀，校验 `checkpoint.seq` 的 `head` 必须等于该 seq 的 commit digest 或 anchor `head_digest`（`durability.rs:590` 附近）。
   - 随后 `verified_files::verify(registry, root, &files, &newer_paths)` 逐字节校验索引（跳过 `newer_paths`：`newer_paths` 在非严格读下为空集，在 `verify_materialized_files = true` 时为 `checkpoint::changed_paths(&replay, checkpoint.seq)`，当前只含 `batch.records`/`batch.state` 的路径）。
   - 接着若 `checkpoint.seq < anchor_seq` 且 `materialize_commits` 为真：物化 `image.records`/`image.state` 并把 checkpoint 推进到 `anchor_seq`。再循环物化 `seq > checkpoint.seq.max(anchor_seq)` 的 `replay.commits`（每 `WINDOW = 32` 个写一次 checkpoint，循环结束再写剩余 `pending`）。因此 `recover()` 不只是只读校验：在提交标记已 durable 而物化未完成时，它按链顺序补齐物化并推进 `materialized-checkpoint.json`。
   - 每次提交（`commit_edit`）顺序为：`begin_edit`（严格 `verify_materialized_files = true`）→ `journal::capture`（仅 `LocalEdit | Import | Scan` origin 生效）→ `validate_state_extension` → `preflight_capacity` → `batch.expected` 前置校验 → 发布 `prepared.json` → 发布 `committed.json`（**commit point**）→ `checkpoint::materialize`（写文件 + `files.insert` + `directories.sync`）→ `write_checkpoint`（`publish_reusing` 发布索引叶分片后 `io::publish` `CHECKPOINT`）。发布 `committed.json` 后任何物化/刷盘/checkpoint 失败经 `saved_error` 映射为 `LibrarySavedPending`（已保存待恢复）。
   - `LibraryWriteSession`（`begin_write`）走 `materialize_commits = false`：`commit_edit` 只调 `checkpoint::track` 更新内存 `files` overlay 并 push 到 `replay.commits`，不在当次写盘；后续 `recover()` 或 `replay_projection(Materialize)` 才落盘。`DirectoryWriteSession::commit` 与 `track` 当前也只处理 upsert。
3. **`Contents::merge` 与增量投影 `retained::save` 的既有语义差异**（`checkpoint.rs:461-505` vs `infrastructure/sqlite/durability_projection/retained.rs:24-70`）：
   - `PortableRecord::object_key()`（`domain/library/portable.rs:337`）对 `Tombstone` 使用 **`record.deleted_kind` + `object_uuid`**，因此 tombstone 与被删除 live 记录共享同一个 `object_key`（如 `ObjectKey::Favorite(song_id)`），但 `record_relative` 路径不同（一个 `records/tombstones/favorites/...`，一个 `records/favorites/...`）。
   - `LibraryBatch::validate_contents` 禁止同一批次两个 envelope 有相同 `object_key`；跨批次 `Contents::merge` 按 `(checkpoint.records → commits[].batch.records → extra.records)` 顺序用 `result.records.insert(object_key_json, record)` 覆盖——**后到的非墓碑 live 记录会覆盖先到的 tombstone**。
   - 增量 SQLite 投影 `retained::save` 以 `object_key` 存 `library_recovery_records`（`ON CONFLICT(library_root_uuid, object_key)`），但第 37 行 `if old.record().is_tombstone() && !envelope.record().is_tombstone() { continue; }`（**tombstone sticky**），且 `PlayStats` 按 `by_device` 桶取 `max` 合并。结果：压缩覆盖快照（`project_commits_in_transaction` 在 `image.library_commit_seq > seq` 时 `DELETE FROM library_recovery_records` 后 `retained::save(image.records...)`）与未压缩逐提交 `retained::save` 在「墓碑后出现旧 live 记录」时产生不同投影。`Contents::merge` 对 `states` 按 `state.storage_key()?` insert、对 `resources` 按 `relative_path` insert；目前没有任何按移除目标删除 map 项的逻辑。
   - `state_key(state)`（`retained.rs:110`）写入 `library_recovery_records.object_key` 的字符串是 **`ProjectionTarget` 的 JSON**：scoped 为 `ProjectionTarget::ScopedState { key }`，unscoped 为 `ProjectionTarget::State { state_kind: kind, id }`——它与 `DurableStateChange::storage_key()` **不是同一个字符串**！
4. **Pending / PendingDisposition 的键与消费约束**：
   - `StateTarget::Mutation { author, mutation_id, body_digest }` 对应 `StateKind::Pending`（目录 `echo/state/pending/`），`StateTarget::MutationDisposition { author, mutation_id, body_digest }` 对应 `StateKind::PendingDisposition`（目录 `echo/state/pending-dispositions/`）。两者 `StateKey` 的 `fact` tag 不同，故 `storage_id()` 不同，落盘文件名的 UUID 也**不同**。
   - `FrozenMutation`（`frozen.rs`）`body_digest` 即 `StateTarget::Mutation.body_digest`（`FrozenMutation::validate` 校验），`MutationDisposition` 的 `frozen_body_digest` 必须等于其 key 的 `body_digest`（`MutationDisposition::validate` 校验），所以配对键 `(namespace, author, mutation_id, body_digest)` 两侧完全一致。`MutationDisposition.status` ∈ `{Pending, Confirmed, Rejected}`，`FrozenMutation.frozen_at_ms: u64` 是协议自带冻结墙钟毫秒。
   - `local_allocation::restore_indexed`（`retained/local_allocation.rs:85-99`）必须**同时**找到同一 `(namespace, author, mutation_id, body_digest)` 的 `Mutation` 与 `MutationDisposition` 才恢复分配证据，缺一返回 `MissingSyncDependency`——这正是 `PendingCleaner` 只删 `state/pending` 破坏的不变量。
   - `require_reconciled`（`sync_baseline/recovery_intents.rs`）把无类型键（`key: None`）或跨绑定/未调和的 `StateKind::Pending` 视为 `blocked()`，且明确「终态 disposition 也仍是历史证据」。`LibraryReplay::validate_state_extension` 强制 `StateTarget::Mutation` 的 frozen body 一旦存在不得改变内容（按 `storage_key` 比较）。
5. **`snapshot::collect` 现有规则（`durability/snapshot.rs:371-444`）**：
   - 接收 `roots: &[(&str, &[&Snapshot])]`，对传入的每个 root 文件 `io::flush_file` 并把祖先加入 `DirectorySyncSet`，再对每个 protected leaf 路径 `flush_file` 并加入祖先集合，然后 `directories.sync`。
   - 扫描 `echo/state/checkpoint-chunks/`：非 `.json` 名字若符合 `owned_temporary`（`<64hex>.tmp-<uuid>`）则 `continue` 跳过（不删也不报错），否则立即返回 `invalid("unknown snapshot evidence")`；对 `.json` 未受保护分片读取字节（`LEAF_LIMIT`），校验 `blake3(bytes) == digest`，不符则返回 `invalid("corrupt unreferenced snapshot evidence")`；**先完成全部名字与摘要校验，最后才进入删除循环** `std::fs::remove_file` 并 `io::sync_ancestors`。唯一生产调用方是 `checkpoint::compact`（`checkpoint.rs:431-440`，在持有 writer guard 下传 `[(ANCHOR, &coverage_roots), (CHECKPOINT, &materialized_roots)]`）。`io::flush_file` 对不存在的文件会失败，因此调用方只能传磁盘上实际存在的 root 文件。
   - `snapshot::collect` 目前返回 `Result<(), Error>`，无删除数量/字节统计。
6. **装配与调用链现状**：
   - `MaintenanceWorker::start` 在 `apps/desktop/src-tauri/src/main.rs:422` 调用，参数为 `(routed.deps.clone(), routed.database.clone(), object_store_vault.clone(), routed.registry.clone(), supervisor)`；`routed` 是 `echo_desktop::runtime::app::RoutedRuntime`（`app.rs:41-53`，含 `registry/deps/database/download` 四个字段；`app.rs:87` `let control = Arc::new(RootControlPlane::new(registry.clone()));` 是具体类型，仿照 `download` 已能把 `control.clone()` 赋给 `Arc<dyn ...>` 字段）。
   - `main.rs:414` 先 `supervisor.run_recovery(...)`，失败直接 `return Err(...)` 终止启动，通过后才 `on_ready()` 并启动 `MaintenanceWorker`（线程 spawn 后立即跑 `run_pass`）。因此**已损坏的真实音乐库在现有启动路径上根本走不到维护线程**，必须由离线一次性工具先修复才能重新启动应用。
   - `maintenance_worker.rs:70-75` 目前把 `storage_root = registry.path_of(root.id())?.join("echo")` 传给 `MaintenanceService`，所以 `MaintenanceService` 里的 `records/...`、`state/pending` 实际都位于 `<library>/echo/` 下。
   - 接口方法数现状：`ControlPlanePort` 有 15 个方法（`tests/arch.rs` 断言 `<= 15`，`scale-allowlist.json` 白名单只减不增，不能新增第 16 个）；`LibraryDurabilityPort` 恰有 6 个方法（`scale-allowlist.json` 不含它，不能加第 7 个）；`LibraryWriteSession` 有 2 个方法（`replay`、`commit`）。
   - 行数棘轮现状（`scale-allowlist.json` 的 `files` 为空，任何文件不得 >1000 行）：`infrastructure/filesystem/durability.rs` 928 行、`infrastructure/filesystem/control_plane.rs` 914 行、`application/maintenance.rs` 722 行、`domain/library/durability.rs` 619 行、`infrastructure/filesystem/durability/checkpoint.rs` 622 行、`snapshot.rs` 590 行。
   - `5d271764` 删除了整个 `scripts/verify/`（含 `ci-governance.mjs`、`scenario-commands.mjs`、`spec-scenarios.mjs`、`reconcile-scenarios.mjs`、`check-scale.mjs`、`scale-allowlist.json`/`scale-baseline.json`）及 `scripts/release` 等 168 个文件；`docs/traceability.md` 仍在（`LD` 前缀用于 `library-durability`，`PLL` 用于 `portable-library-layout`）。`spec-scenarios.mjs` 按 `openspec/specs/<area>/spec.md` 中 `### Requirement:` 的 1-based 序号 `R<NN>` 与需求内 `#### Scenario:` 的 1-based 序号 `S<NN>` 派生 ID（`library-durability` 当前 18 个 Requirement，末项为 R18；`portable-library-layout` 当前 7 个 Requirement，末项 `PLL-R07` 有 9 个 Scenario）。

## Goals / Non-Goals

**Goals:**

- 提供协议级、可重放、摘要前置条件保护的记录/受限状态移除能力，使任何被 durable 层移除的文件在**物化索引（`files` → `files_snapshot`）与磁盘**上同时消失，并在崩溃、覆盖压缩、增量追赶和 SQLite 重建下收敛一致（`LD-16`、`LD-17`、`LD-R19-*`）。
- 让 `Contents::merge` 的墓碑保留与移除合并规则与增量 `retained` 投影一致，消除「压缩改变投影结果」的分裂（`LD-17`）。
- 把自动维护重构为「Domain 纯规则 → Application 用例与批次编排 → Port → Infrastructure 文件系统/索引原子实现」，全部允许的维护写入走 durable commit 与 `commit_then_project`，Domain 维护模块零 `std::fs`（`LD-16`、`LD-17`、`LD-18`、`PLL-R08`、`PLL-R09`）。
- 消除 favorite 误删、1970 伪造时间、pending 半对删除、`CheckpointManager` 错误孤儿规则与 `maintenance_diagnostics` 死接口（`LD-18`、`LD-19`、`PLL-R08`）。
- 交付不进产品路径、离线独占、dry-run 默认、可回滚、字节级幂等的一次性修复 example，使已损坏真实音乐库严格恢复恢复可用且不改变提交链（`PLL-R09`）。
- 明确分支拆分、脚本门禁资产恢复、traceability/manifest 三方对账与文档同步路径。

**Non-Goals:**

- 不实现任何代码（本文件仅规划）；不在产品启动/恢复路径加入「自动重建索引」或「自动删库修复」逻辑（LD-04、LD-06 禁止静默改写）。
- 不为 `maintenance_diagnostics` 新建设置界面或视觉组件（不改动 `docs/interface-terminology.md` 与 `docs/prototype/`）。
- 不改动同步网络协议、远端对象存储 key 布局、`ChangeOrigin` 枚举序列化值、`manifest.format_version` 常量或 `CURRENT_FORMAT_VERSION`/`is_compatible()` 上界；不改动远端同步导出 DTO 去传播本地维护移除。
- 不迁移 SQLite schema；不改 `host_truncation.rs`/`applied_checkpoints.rs` 的设备进度验证逻辑（`effective_device_progress` 复核确认其与 `host_truncation` 水位语义一致）。
- 不在产品维护里实现「任意记录版本回滚到历史 replay 版本」：产品维护移除只针对已核对摘要的当前物化目标；一次性工具对 replay 覆盖文件按当前权威 `LibraryReplay` 有效视图物化（不是翻历史版本）。
- 不处理 legacy 无类型路径 tombstone 或未入物化索引历史文件的产品内清理（按 LD-04 只读保留）。
- 不顺带修复 `Contents::merge` 与 `retained::save` 在 `PlayStats` `by_device` 并发分桶上的合并差异（现有 planner 已写累计桶；本 change 仅要求 `Contents::merge` 对墓碑与非墓碑的取舍与 `retained` 一致，见 D4 备选与 Risks）。

## Decisions

### D1 分支拆分、实施落点与治理资产前置恢复

**决策**：
1. **propose 与 apply 的位置分离**：propose 产物位于当前工作树 `openspec/changes/fix-maintenance-index-corruption/`（用户指定位置）；apply 前先在 Git 上重整分支。
2. **拆出 player 提交**：把 `fa46ab23`、`f3c99d4b`、`9f88e238` 三个 player 提交从存储分支拆出到独立分支（建议 `fix/player-progress-seek-and-restore`），另建独立中文 issue 关联并单独向 `main` 提 PR；它们不进入本 change 的 PR diff。
3. **重整存储基线并恢复被删治理脚本**：将 `5d271764` 与 `a08d8fde` 两个存储提交重整到干净存储基线分支（例如重排后的 `feat/library-storage-optimization` 或新分支 `feat/library-storage-maintenance-clean`）：
   - 执行 `git checkout origin/main -- scripts` 恢复被 `5d271764` 删除的全部 168 个跟踪文件（`scripts/verify/`、`scripts/release/`、`scripts/perf/`、`scripts/diagnostics/`、`scripts/audio-effects/`、`scripts/echo.mjs`、`scripts/extract-prototype-css.mjs`、`scripts/gen-fixtures.mjs`、`scripts/macos-default-player.mjs` 等），随后删除仅由该提交新增、无 CI/验收登记消费者的两个临时脚本 `scripts/cleanup-operations.sh`（直删不可变操作回执 `echo/state/operations`，默认真实路径）与 `scripts/investigate-checkpoints.sh`（基于已证伪命名假设的一次性脚本）。
   - 验收前置条件：`git diff --stat origin/main -- scripts/` 为空（或仅列出经批准保留且登记消费者的脚本）、`node scripts/verify/ci-governance.mjs --list-sections` 正常输出 `quality registry rust-static static coverage purity embedded`。
   - 复核 `5d271764` 对 `sync_ledger`/`domain/sync.rs` 的改动（已确认 `effective_device_progress` 复用且更严格，保留），不将其回退。
4. **本 change 的实施分支**：基于上述「含维护代码但已恢复 `scripts/` 且无 player 提交」的存储基线切出 `fix/maintenance-index-corruption` 实施，PR 目标 `main`（若存储基线尚未合入 `main`，则以存储基线分支为 PR base 或先合存储基线 PR；两个 PR 各自关联 issue，本修复 PR 关联 #222 并引用 #221，且各自在提 PR 前完成自己的 OpenSpec 归档）。
   - 为什么不直接从 `origin/main` 拉分支：维护模块（`application/maintenance.rs`、`cleanup/`、`diagnostics/`、`maintenance_config.rs`、`maintenance_worker.rs` 等）只存在于 `5d271764` 引入的代码中，`origin/main` 没有这些文件可改。
   - 若用户选择原地交互式 rebase 当前 `feat/library-storage-optimization`（drop 三个 player 提交 + 恢复 `scripts/`）再在其上切 `fix/maintenance-index-corruption`，同样满足上述可验证判据，不强制具体 git 命令形式，只强制分支验收判据。

**备选方案**：直接把修复提交叠在 `feat/library-storage-optimization` 现状上——拒绝：会把无关 player diff 和被删 168 个门禁脚本的 CI 破坏带进同一 PR，违反 `AGENT.md` 与 `engineering-governance` 的场景追溯/门禁可执行要求。

### D2 变更所属分层、依赖方向、复用抽象与设计模式

依赖方向严格保持向内，**没有新增跨层反向依赖，也没有绕过既有抽象**：

```text
apps/desktop (Tauri main.rs/bootstrap/shutdown)
crates/echo-desktop (runtime/app.rs RoutedRuntime 装配, maintenance_worker.rs)
        │  传入 &dyn ControlPlanePort / &dyn MaintenanceCleanupPort / &dyn LibraryProjectionPort
        ▼
Application（crates/echo-core/src/application/）
  maintenance.rs（MaintenanceService 用例编排、分批、确定性 operation_id、报告）
  library_commit.rs::commit_then_project（复用，不改签名）
  ports/maintenance.rs（MaintenanceReportSink + 新增 MaintenanceCleanupPort，2 方法）
        │  只依赖 Domain 类型与 Port trait
        ▼
Domain（crates/echo-core/src/domain/）
  library/durability.rs + durability/removal.rs（LibraryBatch 移除声明与纯校验）
  library/portable.rs（纯路径与 object_key 映射规则）
  library/maintenance_report.rs / maintenance_config.rs
  object_store/cleanup/{tombstones,pending,records}.rs（纯 planner / 分析器，无 std::fs）
  object_store/diagnostics/orphan_detector.rs（纯内存引用分析，无 std::fs）
        ▲ 实现 Port（Infrastructure → Application ports + Domain types）
        │
Infrastructure（crates/echo-core/src/infrastructure/）
  filesystem/control_plane.rs + control_plane/maintenance.rs（RootControlPlane 实现 MaintenanceCleanupPort）
  filesystem/durability.rs + durability/{transaction,checkpoint,snapshot,removal}.rs（协议、索引、原子发布）
  filesystem/portable_migration.rs（路径/JSON IO，路径规则委托 Domain 纯函数）
  sqlite/durability_projection.rs + retained.rs（同事务更新 library_recovery_records）
```

**复用的既有抽象（不新造第二套）**：
- `LibraryBatch` / `LibraryCommit` / `CommitOutcome` / `LibraryDurabilityPort::commit`：维护移除直接是 `LibraryBatch` 的一种内容，复用现有 `commit`/`recover`/`replay_projection`/`read_operation`/`operation_status`，**不给 `LibraryDurabilityPort` 加方法**（保持 6 个）。
- `application::library_commit::commit_then_project`（`application/library_commit.rs:13`）：复用其「目录提交 → `read_operation` 确认 → 执行闭包投影 → 失败映射为 `LibrarySavedPendingProjection` 并保留 `operation_id`」流程；闭包调用 `LibraryProjectionVerifiedPort::project_verified_library_commit(root, commit)`（已由 `LibraryProjectionPort` 继承，`SqliteDatabase` 在 `durability_backfill.rs:190` 实现）。不用 `RetryLibraryOperation::catch_up`（它会触发 `recover()` 全字节审计）；维护批次投影走 `project_verified_library_commit` 增量单提交路径。
- `RootControlPlane` 写锁（`prepare_write` / `acquire_write` 的 `try_lock_exclusive` + `access` mutex + `AccessGuard`）：`MaintenanceCleanupPort` 的两个方法在 `RootControlPlane` 上实现，直接复用内部私有方法 `self.prepare_write`/`self.prepare_read`，无需改 `ControlPlanePort`。
- `SyncStateVerifier`：纯领域策略（无 `std::fs`），保留在 `domain/object_store/cleanup/tombstones.rs`（或 `SyncStateVerifier` 留原路径原 re-export 以稳定 `maintenance_worker.rs` 导入），`MaintenanceService::with_sync_state` 保留其配置入口语义。
- `MaintenanceReportSink` 与 `MaintenanceLogger`：报告持久化继续走 Port（`MaintenanceLogger::latest_report` 有真实测试调用方与读报告用途，保留并在 `MaintenanceReport` 新可选字段加 `#[serde(default)]`）。

**选用的设计模式与解决的问题**：
- **Ports and Adapters（六边形）/ 依赖倒置**：Domain 纯 planner 接收值对象输入、输出 `RecordRemoval`/`StateRemoval` 计划，不知道磁盘和 `RootRegistry`；Application 依赖 Port 而非具体 `RootControlPlane`；Infrastructure adapter 负责所有 `std::fs`、刷盘、索引和 writer lock。解决问题：现有 Domain `RecordsOptimizer`/`TombstoneCleaner`/`PendingCleaner` 直接 `fs::remove_file` 导致绕过协议且违反 §3.1。
- **Command（命令对象）+ 目录侧 Unit of Work**：`LibraryBatch`（含 `operation_id`、preconditions、upserts 与 removals）是一次逻辑维护操作的不可变命令；`committed.json` 标记与随后 `materialize` + `write_checkpoint` 是目录侧可恢复的提交单元，SQLite `library_recovery_records` 更新与水位同事务完成。解决问题：物理删除与索引更新跨文件非原子，靠重做日志幂等重放收敛，而不是伪造跨文件物理原子事务（符合 §3.3 Unit of Work 注释与 LD-02）。
- **Strategy（策略对象）**：`SyncStateVerifier` 与 tombstone/pending 纯 planner 把「是否满足保留/同步/配对策略」与「如何物理执行」分离；`checkpoint_orphan_min_age_hours` 不再是第二套策略。
- **不采用的模式**：不为每个 planner 建 Builder/Factory 包装简单数据（§3.3 禁止无业务价值样板）；不为 `MaintenanceCleanupPort` 建立继承层级；不用全局单例或 Service Locator 存 `RootControlPlane`。

### D3 新增/修改的 durable 协议表达方式（P1 核心）

#### 3.1 领域类型（新文件 `domain/library/durability/removal.rs`，由 `durability.rs` `pub use`）

```rust
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordRemoval {
    pub kind: RecordKind,                 // 记录自身的 kind（tombstone 为 RecordKind::Tombstone）
    pub object_uuid: Uuid,                // PortableRecord::object_uuid() 同语义
    pub deleted_kind: Option<RecordKind>, // kind==Tombstone 时必须 Some(d!=Tombstone)，否则必须 None
    pub expected_digest: String,          // 目标物化文件字节 blake3（64 位小写 hex）
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateRemoval {
    pub kind: StateKind,                  // 白名单：仅 Pending | PendingDisposition
    pub id: Uuid,                         // DurableStateChange.id（key 为 Some 时必须 == key.storage_id()?）
    pub key: Option<StateKey>,            // 与目标 DurableStateChange.key 完全一致
    pub expected_digest: String,          // 目标物化文件字节 blake3
}
```

纯领域方法（均不碰 IO）：
- `RecordRemoval::validate()`：拒绝 `object_uuid.is_nil()`、`!valid_digest(&expected_digest)`（把 `valid_digest` 从 `pub(crate)` 提为 `pub` 或在 domain 内同模块复用，保持单一实现）；`kind == Tombstone` 要求 `deleted_kind.is_some_and(|d| d != RecordKind::Tombstone)`，`kind != Tombstone` 要求 `deleted_kind.is_none()`。
- `RecordRemoval::object_key(&self) -> Result<ObjectKey, Error>`：与 `PortableRecord::object_key()` 相同的映射（`Tombstone` 用 `deleted_kind.unwrap()` 映射到对应 `ObjectKey` variant，`kind` 为 `Tombstone` 之外的值直接映射）。抽 Domain 纯函数 `object_key_for(kind: RecordKind, uuid: Uuid, deleted_kind: Option<RecordKind>) -> Result<ObjectKey, Error>` 同时供 `PortableRecord::object_key()` 与 `RecordRemoval` 调用，消除映射重复。
- `RecordRemoval::relative_path(&self) -> Result<String, Error>`：调用 Domain 纯函数 `record_materialized_relative(kind, object_uuid, deleted_kind)` = `echo/records/{kind.dir_name()}/{typed}{id[..2]}/{id}.json`（`typed` 仅当 `kind == Tombstone` 且 `deleted_kind` 为 `Some(d)` 时为 `{d.dir_name()}/`）。把 `portable_migration::original_relative` 改为委托该 Domain 纯函数（`pub(crate)` 或 domain `pub` 供 crate 内复用），保证 Domain 校验、Infrastructure 物化与示例工具三方路径公式只有一个来源。
- `StateRemoval::validate()`：拒绝 `kind` 不在 `[Pending, PendingDisposition]`、`id.is_nil()`、摘要非法；若 `key` 为 `Some(k)`：`k.validate()?`、要求 `k.target.kind() == self.kind` 且 `self.id == k.storage_id()?`（与 `DurableStateChange::validate` 对齐，确保 `id` 就是 materialized 文件名的 UUID）；`namespace` 所有权约束（`LocalUnbound { library_id }` / `Library { library_id }` 不得跨库）仍在 `LibraryBatch` 校验中对 removals 一并执行（与 `validate_contents` 对 state 的 namespace 检查同样规则）。
- `StateRemoval::storage_key(&self)` 与 `state_path`：抽出 Domain 纯函数 `durable_state_storage_key(kind: StateKind, id: Uuid, key: Option<&StateKey>) -> Result<String, Error>`（`key.map_or_else(|| serde_json::to_string(&(kind, id)), StateKey::canonical)`）供 `DurableStateChange::storage_key` 与 `StateRemoval` 共用；`state_materialized_relative(kind, id)` = `echo/state/{kind.directory()}/{id}.json`，`checkpoint::state_path(state)` 委托它，保证单源。

#### 3.2 `LibraryBatch` 扩展与序列化兼容

在 `LibraryBatch`（`domain/library/durability.rs`）新增字段，`LibraryBatch::new` 中初始化为空（保持 `pub const fn new` 签名不变）：

```rust
#[serde(default, skip_serializing_if = "Vec::is_empty")]
pub record_removals: Vec<RecordRemoval>,
#[serde(default, skip_serializing_if = "Vec::is_empty")]
pub state_removals: Vec<StateRemoval>,
```

- **字节级兼容证明**：空 Vec 时两个键完全不出现在 JSON 中，因此不含移除的所有 `LibraryBatch` 序列化字节与以前完全相同，`LibraryCommit::calculate_digest` 不变，`digest_baseline.rs` 中固定的 `BATCH_DIGEST = "81eb318d..."` 测试原样通过；`LibraryBatch::new` 仍是 `const fn`（`Vec::new()` 是 `const fn`），现有全部生产调用点（均经 `new`）无需改签名。
- `LibraryCheckpoint` 与 `validate_contents` 签名**不变**：覆盖镜像只保存「合并后仍存在的记录/状态/资源」，不保存移除声明本身；`LibraryCheckpoint` JSON 与 `content_hash()` 语义不变。
- `LibraryBatch::validate()` 在现有逻辑后追加 `self.validate_removals()?`（独立函数放 `removal.rs` 或 `durability.rs` 小方法）：
  1. 每个 removal 调自身 `validate()`；对 `key.namespace` 为 `LocalUnbound`/`Library` 的 `state_removals` 检查 `library_id == self.library_id`（与 `validate_contents` 相同）。
  2. 用 `BTreeSet<String>` 收集所有「占用路径」：先放入 `self.records` 各 envelope 的 `portable_record_materialized_relative` 与 `self.state` 的 `state_materialized_relative`（它们内部已由 `validate_contents` 保证各自无重复键；路径层面 tombstone typed 路径与 live 路径天然不同）；再放 `record_removals` 与 `state_removals` 的 `relative_path()`，**任何路径插入重复即返回冲突错误**（覆盖同路径重复移除与移除/upsert 同路径冲突）。因此同批 `Tombstone` upsert（`tombstones/...` 路径）+ 被压制 favorite 移除（`favorites/...` 路径）合法。
- 幂等：`commit_edit` 开头已有的 `read_operation(operation_id)` 幂等短路（`transaction.rs:50`）先于新前置条件执行：相同 `operation_id` 且 `journal::equivalent_request` 为真（origin 为 `Recovery` 时要求 `saved == request`）直接返回已有结果，不会因第一次已删掉目标而在重试时报「目标不存在」。
- 批次大小边界：协议本身不硬编码维护专用上限（通用批次由 `preflight_capacity` 的 leaf 4 MiB / aggregate 128 MiB 限制保护）；Application 维护 planner 按每批最多 `200` 个 removal 项（成对 pending 按「对」计，即每批最多 100 对 = 200 个 `StateRemoval`）切批，远离容量上限并缩短单次物化时间。

#### 3.3 提交前置条件（Infrastructure，`durability/removal.rs`，在 `commit_edit` 发布 `prepared.json` 前调用）

在 `transaction.rs` `commit_edit` 中，紧跟现有 `for expected in &batch.expected { ... }` 校验之后（此时已持有 writer guard、`recovered.files` 已加载并校验过 `checkpoint.head`、`committed.json` 尚未写入）调用 `removal::verify_preconditions(registry, root, &recovered.files, batch)?`：

对 `batch` 的全部 `record_removals` 与 `state_removals`，令 `p = target.relative_path()?`，`d = target.expected_digest`：
1. 计算磁盘当前状态：`actual_raw = portable::read(registry, root, &p, portable::MAX_RECORD_BYTES)?`（记录与 state 文件上限均 ≤4 MiB/128 MiB 内，state 用 `LIMIT` 与 `materialize` 一致，记录用 `MAX_RECORD_BYTES` 与 `materialize` 一致）。`actual_digest = actual_raw.map(|s| blake3::hash(s.as_bytes()).to_hex().to_string())`。
2. `indexed_digest = files.get(&p).map(String::as_str)`。
3. 判定规则（全部满足才接受该目标）：
   - `indexed_digest` 若为 `Some(ix)`，必须 `ix == d`；
   - `actual_digest` 若为 `Some(ax)`，必须 `ax == d`；
   - `indexed_digest` 与 `actual_digest` 至少一个为 `Some`（即索引或磁盘至少一处存在该目标）。
   否则立即返回 `Error::conflict("record/state removal precondition mismatch")`（错误文本不含绝对路径，遵循 LOGGING 规范），整个 `commit_edit` 在任何 `prepared.json`/`committed.json` 发布前失败退出。

该规则同时精确覆盖三种合法情形与两类拒绝情形：
- 索引与磁盘都有且一致（常规清理）：`ix == ax == d` → 通过。
- 索引悬空而磁盘已缺失（修复 P2/P4 已造成的 indexed-but-missing，也供恢复收敛）：`ix == d`，`actual = None` → 通过，随后 `files.remove(p)` 剔除悬空项。
- 磁盘有且字节为 `d`、索引未跟踪：若业务 planner 选择传它（产品 planner 对 tombstone/pending **不主动传未索引项**，见 D5；此规则仅让协议语义完备），`ax == d` → 通过，`files.remove` 为 no-op。产品 planner 只提交 `indexed_digest == Some(d)` 的候选，因此生产维护永不删未索引文件（`PLL-R09-S02` 保证）。
- 索引或磁盘任一方与 `d` 不符：整批拒绝，零标记发布，零删除（`LD-R19-S05`）。

#### 3.4 物化、索引移除与目录刷盘顺序（崩溃安全核心）

把「一个批次/覆盖镜像需要物化与移除的文件变更」封装为小结构避免 `clippy::too_many_arguments`：

- 在 `checkpoint.rs` 定义 `pub(super) struct MaterializeDelta<'a> { pub records: &'a [PortableRecordEnvelope], pub state: &'a [DurableStateChange], pub record_removals: &'a [RecordRemoval], pub state_removals: &'a [StateRemoval] }`，提供 `MaterializeDelta::from_batch(batch: &LibraryBatch)` 与 `MaterializeDelta::image(records, state)`（空 removals）。
- `checkpoint::materialize(registry, root, delta: &MaterializeDelta<'_>, files: &mut BTreeMap<String, String>, hook: &mut Hook<'_>)` 内部步骤（全程处于调用方 writer guard 下）：
  1. 先按现有逻辑物化 `delta.records` 与 `delta.state` upserts（`materialize_file` 写新字节、`files.insert`）。
  2. 再处理移除：对 `delta.record_removals` 与 `delta.state_removals` 逐项：
     - `path = removal.relative_path()?`；
     - `let full = portable::path(registry, root, &path)?`（经 `RelativeMediaPath` 校验，解析在 `RootRegistry` 内）；
     - `match std::fs::remove_file(&full) { Ok(()) => {}, Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}, Err(e) => return Err(Error::io("remove materialized file", e, &full)) }`；若 `full.parent()` 为 `Some(parent)` 则调用 `directories.include_ancestors(registry, root, parent)?`（`io.rs:207` 的 `DirectorySyncSet::include_ancestors` 接收目录路径并校验未逃逸 root）；
     - `files.remove(&path)`；
     - `hook("remove", index)?`（支持故障注入测试在各删除点精确崩溃）。
  3. 末尾统一 `directories.sync(registry, root, "materialization", hook)?` —— **所有 upsert rename 与所有 remove unlink 的父目录刷盘都在 `write_checkpoint` 之前完成**。
- `commit_edit` 中：
  - `materialize_commits == true` 分支：`checkpoint::materialize(registry, root, &MaterializeDelta::from_batch(batch), &mut recovered.files, hook)?` 后调用 `write_checkpoint(...)`（原有逻辑不变，`write_checkpoint` 用 `publish_reusing` 基于更新后的 `recovered.files` 发布新 `files_snapshot` 并原子发布 `CHECKPOINT`）。
  - `materialize_commits == false` 分支（journal-only `WriteSession`）：把 `checkpoint::track` 签名改为 `pub(super) fn track(batch: &LibraryBatch, files: &mut BTreeMap<String, String>) -> Result<(), Error>`（全 crate 仅 `transaction.rs` 一处调用），内部先按原逻辑插入 upsert 摘要，再对 `batch.record_removals`/`batch.state_removals` 执行 `files.remove(&path)`，随后 `commit_edit` push `commit` 到 `recovered.replay.commits`。磁盘文件此时不删，由后续 `recover()` / `replay_projection(Materialize)` 的 `begin_edit` 追赶循环统一物化并移除。
- `begin_edit`（`durability.rs`）的两处追赶改为使用扩展后的 `materialize`：
  - `for commit in replay.commits.iter().filter(|c| materialize_commits && c.library_commit_seq > checkpoint.seq.max(anchor_seq))` 循环：传 `MaterializeDelta::from_batch(&commit.batch)`，与 upsert 同一循环按序执行（因此**同一条链上先 C1 写入 X、后 C2 移除 X 时，恢复先写 X 再删 X，绝不会留下已删文件复活**；若 C1 移除 X、C2 重新 upsert X，循环先删 X 再写 X，最终 X 存在且 `files` 为新摘要——顺序严格按 `library_commit_seq`）。
  - `checkpoint.seq < anchor_seq` 分支（覆盖锚点领先物化索引）：
    - 先 `checkpoint::materialize` 物化 `image.records`/`image.state`（upserts）；
    - 然后执行 `retain_image_paths` 对齐：构造 `image_paths: BTreeSet<String>` = 所有 `image.records` 的 `record_relative` ∪ 所有 `image.state` 的 `state_materialized_relative`；遍历当前 `files` 的 keys 中**不属于 `image_paths`** 的路径（收集后逐个处理），对它们执行幂等 `remove_file`（`NotFound` 忽略）、`files.remove(path)` 并加入 `directories` 刷盘；最后 `directories.sync` 后 `write_checkpoint` 推进到 `anchor_seq`。
    - 安全性论证：`files` 的全部条目本来就由 `track`/`materialize` 按 `record_relative`/`state_path` 生成；当覆盖锚点已经推进到 `anchor_seq` 而物化索引还停在更早 `seq` 时，`image`（覆盖基线，已包含 ≤anchor_seq 的所有 upsert/removal/tombstone fold 结果）就是该水位的完整权威物化集合；只清理 `files` 已跟踪但不在 `image` 中的项，**绝不扫描或删除磁盘上未被 `files` 跟踪的任何文件**，因此 legacy 未索引文件绝对安全，同时保证追平后 `files == materialize(image).keys()` 收敛一致。

#### 3.5 崩溃恢复矩阵（必须全部有故障注入测试）

`checkpoint::changed_paths(replay, seq)` 扩展为同时插入：
- `commit.batch.record_removals.iter().map(|r| r.relative_path())` 与 `state_removals` 同理（返回 `Result<BTreeSet<String>, Error>`，收集时处理 `?`）。

`verified_files::verify` 对 `newer` 中的路径在任何 IO 前 `continue`（已核实 `verified_files.rs:100` 与 `:255` 均先 `if newer.contains(relative) { continue; }`）。由此得到完整矩阵：

| 崩溃/失败窗口 | 磁盘材料化检查点 `seq` | 磁盘目标文件状态 | `files`（旧检查点） | `newer_paths` 是否含目标 | 重启 `recover()` 行为与终态 |
|---|---|---|---|---|---|
| 标记 `committed.json` 前 | 旧 `seq` | 未动（未进入 materialize） | 含目标（若原有） | 不含该提交（chain 只含已提交标记） | 审计旧索引与磁盘一致；未提交批次不生效；文件保留 |
| 标记后、`materialize` 删除前/中，未写新 checkpoint | 旧 `seq`（`< C.seq`） | 部分已删/部分未删 | 旧索引仍含已删项 | **含**（`changed_paths` 已加 removals） | `verify` 跳过这些路径 → 循环重放 `seq > checkpoint.seq` 的 C → 幂等删除剩余文件 + `files.remove` + `directories.sync` → `write_checkpoint` → 收敛 |
| `materialize` + 目录刷盘后、`write_checkpoint` 前 | 旧 `seq` | 已全部删除 | 旧检查点仍含目标 | **含** | 同上：重放 C 时 `remove_file` 得 `NotFound` 视为成功，`files.remove` 幂等，`write_checkpoint` 发布无目标的新索引 → 收敛 |
| `write_checkpoint` 成功后 | 新 `seq`（`>= C.seq`） | 已全部删除（因先删并刷盘才发布 checkpoint） | 新索引已不含目标 | 无需包含 | `verify` 直接核对新索引与磁盘 → 通过；不会出现「索引已删而磁盘未删」的残留复活 |
| 目录刷盘（`directories.sync`）返回错误 | 旧 `seq` | 可能已部分 unlink | 旧检查点未推进 | 含 | 当次返回 `LibrarySavedPendingRecovery(operation_id, io_error)`（符合 LD-01/LD-02）；重启走第 2 行路径收敛 |

注意一个严格性细节：`verify_materialized_files = true` 的 `newer_paths` 来自 `changed_paths(&replay, checkpoint.seq)`，包含所有 `seq > checkpoint.seq` 的已提交 commit 的 upsert 和 removals 路径。这是**既有设计**（upsert 路径已经如此跳过旧索引字节校验，靠随后的 journal 重放恢复），本 change 只是把 removals 路径以完全相同的机制纳入，不放宽对「已检查点覆盖且后续未触碰」路径的逐字节审计（LD-13/LD-14 不变）。

### D4 `Contents::merge`、覆盖快照与 SQLite 投影的一致性

#### 4.1 `Contents::merge` 规则（`checkpoint.rs`）

`Contents<'a>` 保持零拷贝借用结构（`BTreeMap<String, &'a PortableRecordEnvelope>` 等）以遵守 LD-14「容量预检不整库克隆」。对每个来源批次（`baseline` 视作一个只含 records/state/resources 的虚拟批次 + `replay.commits` + `extra` 按顺序）：

1. **Records upsert fold**：按序处理每个 `record`：计算 `k = serde_json::to_string(&record.record().object_key()?)?`；若 `result.records.get(&k)` 中已存在的 envelope 满足 `existing.record().is_tombstone() && !record.record().is_tombstone()`，则**跳过**（保留 `existing` 引用）；否则 `result.records.insert(k, record)`。
   - 为消除 Domain 规则重复，在 `domain/library/portable.rs`（或 `domain/library/` 纯函数）定义 `pub fn prefer_record_for_key(existing: Option<&PortableRecordEnvelope>, incoming: &PortableRecordEnvelope) -> bool`（或返回是否采用 incoming：`!(existing.is_some_and(|e| e.record().is_tombstone()) && !incoming.record().is_tombstone())`），同时让 `infrastructure/sqlite/.../retained.rs` 的 `retained::save` 第 37 行复用该纯函数（把 `old`/`envelope` 引用传入），保证覆盖合并与 SQLite 增量的 tombstone 取舍**同一份规则代码**。
2. **States / Resources upsert**：沿用 `result.states.insert(state.storage_key()?, state)` 与 `result.resources.insert(resource.relative_path.clone(), resource)`。
3. **Batch removals（每个批次 upsert 之后立即应用该批次 removals，严格保持提交顺序）**：
   - 对每个 `rr` in `batch.record_removals`：`key_json = serde_json::to_string(&rr.object_key()?)?`；仅当 `result.records.get(&key_json)` 为 `Some(env)` 且 **Domain 纯路径 `portable_record_materialized_relative_for(env.record())?` 等于 `rr.relative_path()?`** 时执行 `result.records.remove(&key_json)`。
     - 为什么加路径相等判断：tombstone 与 live 记录共享 `object_key` 但路径不同。若 tombstone T（seq 1）后又有某条同键 live L（seq 2）被 fold 规则保留在 `result.records`（正常情况下 tombstone sticky 不会发生，但若 batch 顺序/外部重放构造了其他组合），移除 T 的目标路径是 `tombstones/...`，绝不把 `records.get(k)` 里另一条路径的 live envelope 误删。移除 tombstone 自身时其 `record_relative` 正是 `tombstones/<deleted_kind>/...`，与 `rr.relative_path()` 完全一致，正常命中删除。
   - 对每个 `sr` in `batch.state_removals`：`sk = sr.storage_key()?`；若 `result.states.get(&sk)` 为 `Some(state)` 且 `state_materialized_relative(state.kind, state.id) == sr.relative_path()?`（由 `storage_key` 一致本已蕴含 `kind/id` 一致，再核对一次零风险）则 `result.states.remove(&sk)`。
4. `preflight_capacity`（`checkpoint.rs:507`）：`files` 预检 map 在现有插入 `batch.records`/`batch.state` 之后，**追加执行 `for rr in &batch.record_removals { files.remove(rr.relative_path()?); }` 与 `state_removals` 同理**，使容量预检与实际提交后的索引规模完全一致。

**与 `LibraryReplay`（journal 重放视图）的关系**：
- `LibraryReplay`（`checkpoint` + `commits`）本身不在 struct 上新增缓存字段；调用方需要「当前有效记录/状态」时通过既有消费路径或 Domain 纯 fold helper 获取。为避免 Domain planner 和 `Contents::merge` 写出两份 fold 逻辑，在 Domain `durability.rs`（或 `domain/library/durability/merge.rs`）提供**零 IO 的只读 fold 迭代器/收集函数**：
  - `pub fn fold_replay_records<'a>(replay: &'a LibraryReplay, extra: Option<&'a LibraryBatch>) -> Result<BTreeMap<String, &'a PortableRecordEnvelope>, Error>`（`extra` 供 `preflight` 使用；planner 传 `None`）。
  - `pub fn fold_replay_states<'a>(replay: &'a LibraryReplay, extra: Option<&'a LibraryBatch>) -> Result<BTreeMap<String, &'a DurableStateChange>, Error>`。
  - `checkpoint.rs` 的 `Contents::merge` 直接调用这两个 Domain 函数构造 `Contents { records, states }`（`resources` fold 保持一行循环或同样提为 `fold_replay_resources`），pending planner 调 `fold_replay_states(replay, None)` 取当前有效状态视图。
  - 这样 **journal fold、覆盖压缩镜像 `image`、SQLite 重建输入 `replay.checkpoint.records`、pending planner 输入** 对 records/state 的合并结果由同一个 Domain 函数产生；`extra = None` 时 `preflight_capacity` 与 `compact` 与 planner 对同一 replay 得到同一集合。
  - `LibraryCheckpoint`（覆盖镜像）序列化字段不变：`compact` 把 fold 后的 `records.values()`/`states.values()` 写进 `image`，随后 `record_snapshot`/`state_snapshot` 只包含这些存活项的 canonical envelope 叶子，被移除的文件路径自然不在 `image.records`/`record_snapshot` 中。

#### 4.2 `begin_edit` 的 `checkpoint.seq < anchor_seq` 对齐（D3.4 已述）与 `files_snapshot` 叶子生命周期

- 每次内联物化（`commit_edit` 或 `begin_edit` 追赶）结束都会调用 `write_checkpoint`，它调用 `snapshot::publish_reusing(registry, root, files, durable_snapshot.as_ref(), hook)`：只为发生变化的桶写新内容寻址叶文件（已存在同 digest 文件先校验内容再复用），并返回新的 `Snapshot { shards, entries }` 原子发布到 `materialized-checkpoint.json`。
- 索引项减少（removal）或路径集合变化后，新 `files_snapshot.shards` 不再引用旧叶子；旧叶子**不会**在 `write_checkpoint` 里立即删（避免误删仍被其他根引用的叶子），而是统一由 `snapshot::collect` 双根引用图在确认不被 `ANCHOR` 与 `CHECKPOINT` 引用后回收。这天然解释了为什么 `files` 可以立即 `remove` 而叶子分片延迟 GC。
- `durable_snapshot` 在 `write_checkpoint` 末尾更新为 `Some(files_snapshot)`；`WriteSessionState::materialization_proof` 用新 `durable_snapshot` 计算，保证缓存证明与新索引匹配，不会让旧 `MaterializationProof` 认证已删除文件（`durability.rs:370` 现有逻辑）。

#### 4.3 SQLite `library_recovery_records` 与业务投影同步（`durability_projection.rs` + `retained.rs`）

在 `retained.rs` 新增 `pub(super) fn apply_removals(c: &Connection, root: LibraryRootId, batch: &LibraryBatch) -> Result<(), Error>`（或接受 `&[RecordRemoval], &[StateRemoval]`）：

- 对每条 `rr`：计算 `object_key_json = serde_json::to_string(&rr.object_key()?)`（与 `retained::save` 第 27 行 `envelope.record().object_key()` 的 JSON 完全相同），执行：
  `DELETE FROM library_recovery_records WHERE library_root_uuid=?1 AND object_key=?2 AND row_kind='record'`。
  - 注意：只对「该移除确实清除了合并槽位」的情况删 SQLite 行吗？考虑边界：若同批/后续批次已经写了同 `object_key` 的新 tombstone，tombstone 的 `object_key_json` 与 `rr` 相同（`Tombstone` 的 `object_key()` 也是 deleted kind 的 `ObjectKey`）！如果在同一批次先 `apply_removals` 再 `save`，则顺序为「先删后插」，同批 tombstone 的 `save` 会随后把 tombstone 行写回 `library_recovery_records` —— **所以 `apply_removals` 必须在 `retained::save` 之前调用（每个 commit 内先删后写）**，并且只删 `row_kind='record'` 的行，不影响同批写入的墓碑行！
  - 再考虑跨批次场景：C5 移除 live 文件（同批或已有 tombstone T 在目录 journal），C5 的 `apply_removals` 若执行 `DELETE ... WHERE object_key=?2` 会把 SQLite 里已存在的 **tombstone T 行** 也删掉（因为 T 的 `object_key` 也是同一个 `ObjectKey::Favorite(U)`）！随后 C5 若 `records` 为空，`retained::save` 不会把 T 写回来 → **SQLite `library_recovery_records` 丢了墓碑 T，而目录里墓碑文件和覆盖 `image.records` 里的墓碑还在！** 这正是「按 `object_key` 盲删 SQLite 行」的陷阱！
  - **修正方案（精确按被删记录身份删行，不误删墓碑行）**：`RecordRemoval` 的 `object_key` 与 tombstone 相同，所以不能只按 `object_key` 列删。两种精确做法：
    - 方案 A（推荐）：`retained::apply_removals` 删除时同时匹配 `row_kind` 与「该行当前不是 tombstone（或该行 `envelope_json` 的 blake3 / 目标 envelope 身份匹配）」——但对 tombstone 自身的 `RecordRemoval`（退休墓碑文件）又确实需要删掉 tombstone 行。区分方式用 `rr.kind`：`rr.kind == RecordKind::Tombstone` 时删的是墓碑行，且仅当 `library_recovery_records.envelope_json` 解析出的 `PortableRecordEnvelope.record()` 也是 `Tombstone`（可加 SQL 条件 `json_extract(envelope_json,'$.record.type')='tombstone'`，与 `retained.rs:208` 已有 `json_extract(envelope_json,'$.record.type')='tombstone'` 写法完全一致！）；`rr.kind != RecordKind::Tombstone`（删除 live 记录文件）时，SQL 加 `AND COALESCE(json_extract(envelope_json,'$.record.type'),'') <> 'tombstone'`（只删非 tombstone 行，**绝不删已存在的 tombstone 行**）！
    - 验证 `retained.rs:208` 确实用了 `json_extract(envelope_json,'$.record.type')='tombstone'`——已核实（前面 read 输出第 208 行原文就是 `AND json_extract(envelope_json,'$.record.type')='tombstone'`），说明 V2 `PortableRecordEnvelope` 的 `record` 字段是带 `type` tag 的内部标签 JSON，SQL 路径合法可用。同时 V1 包装成 envelope 存入 `library_recovery_records` 的 `envelope_json` 也是 `serde_json::to_string(&effective: PortableRecordEnvelope)`（`retained.rs:56`），统一是 envelope JSON，结构一致。
    - 因此精确 SQL：
      - `rr.kind == RecordKind::Tombstone`：`DELETE FROM library_recovery_records WHERE library_root_uuid=?1 AND object_key=?2 AND row_kind='record' AND json_extract(envelope_json,'$.record.type')='tombstone'`。再核对：若 `library_recovery_records` 里 `object_key` 行已被更新的非墓碑覆盖（正常 tombstone sticky 不会），用 `object_key` + tombstone 类型条件后若行是别的 tombstone（同 `deleted_kind` 同 `object_uuid` 的新 tombstone，晚于本次退休计划）——`commit_edit` 已保证 `rr.expected_digest` 与磁盘/index 一致，若批次计划后到提交前另一 writer 不可能插入（全程 writer lock 独占），所以计划与提交之间无并发写入，不存在「计划删旧 tombstone 却删了新 tombstone」的 TOCTOU！
      - `rr.kind != Tombstone`：`DELETE ... AND row_kind='record' AND json_extract(envelope_json,'$.record.type') <> 'tombstone'`（并用 `json_extract(envelope_json,'$.record.type')` 或 record uuid 校验同 kind？`object_key` JSON 已编码了 variant 名，如 `{"favorite":...}` vs `{"playlist_item":...}`，`object_key` 本身就区分了 kind+uuid！所以 `object_key` + `<> 'tombstone'` 精确定位同 variant 同 UUID 的非墓碑行）。完美精确，不会误伤同键 tombstone 行。
  - 对 `StateRemoval`：`object_key` 列是 `state_key`（`ProjectionTarget::ScopedState { key }` 或 `ProjectionTarget::State { state_kind, id }` JSON）。抽出 `retained::state_key_parts(kind: StateKind, id: Uuid, key: Option<&StateKey>) -> Result<String, Error>`，重构 `retained::state_key(state)` 调用 `state_key_parts(state.kind, state.id, state.key.as_ref())`；删除 SQL 用 `WHERE library_root_uuid=?1 AND object_key=?2 AND row_kind='state'`。因为 `object_key` 的 UNIQUE 约束是 `(library_root_uuid, object_key)`，`row_kind='state'` 与之匹配不会误删 record 行（record 的 `object_key` 是 `ObjectKey` JSON，state 的 `object_key` 是 `ProjectionTarget` JSON，前缀/结构完全不同，本来就不同键）。
- 在 `durability_projection.rs` 所有对 `retained::save(...)` 的调用点同步调用 `retained::apply_removals(...)`（同一 SQLite 事务 `tx`/`connection` 内、**在对应批次的 `retained::save` 之前、且在同一 `watermark(...)` 水位推进之前**）：
  - `project_commits_in_transaction`：当 `image.library_commit_seq > seq` 清空整表后保存 `image`（`image` 已经由 `Contents::merge` 排除移除项，无需对 `image` 调 `apply_removals`）；随后循环 `for commit in &replay.commits` 中，先 `retained::apply_removals(tx, root, &commit.batch)?;` 再 `retained::save(tx, root, &commit.batch.records, &commit.batch.state, &commit.batch.resources)?;`（原逻辑），同一循环末尾照常 `INSERT INTO library_applied_operations` 和 `watermark(...)`（幂等：重复应用同一 commit 时 `DELETE` 幂等、`library_applied_operations` 按原逻辑仅跳过一次不重复插入——现有代码本来就这么处理，保持一致）。
  - `project_verified_suffix`（`durability_projection.rs:261` 附近）与 `project_verified_commit_with_dependency_retry`（`:334` 附近）：在各自调用 `retained::save(..., &commit.batch.records, ...)` 前插入 `retained::apply_removals(..., &commit.batch)?`。`project_verified_suffix` 是否跳过 `seq <= watermark` 的旧提交保持原逻辑不变（已投影过的 commit 不需要重复删）。
- 这样 SQLite `library_recovery_records` 的 fold 结果 = 「空集按 commit 顺序依次执行 `apply_removals` + `save`」= Domain `fold_replay_*` 的结果（`retained::save` 的 PlayStats `by_device` 合并在 SQLite 侧与 `fold_replay_*` 非 PlayStats 无差异；PlayStats 差异不在本 change 扩大，见 Non-Goals），`LD-R20-S06` 用增量 vs 压缩后重建测试直接锁定「墓碑退休」与「移除」在两条路径一致。

### D5 Domain 纯计划器与 `MaintenanceService` 流程（P2/P3/P4）

#### 5.1 Domain `cleanup/` 与 `diagnostics/` 重构（零 `std::fs`）

- `domain/object_store/cleanup/checkpoints.rs`：**整文件删除**；`cleanup/mod.rs` 删除 `pub mod checkpoints;` 与 `CheckpointManager`/`ChunkFile`/`CheckpointScanResult`/`CheckpointCleanupPlan` re-export。Checkpoint 分片孤儿回收没有任何 Domain 策略需要存在（唯一规则在 Infrastructure `snapshot::collect`）。
- `domain/object_store/cleanup/tombstones.rs`：
  - 保留 `SyncStateVerifier` 及其 `standalone()`/`unknown()`/`synchronized()`/`is_synced()`（纯类型，无 `std::fs`）。`is_synced(&self, document: &PortableRecordDocument) -> bool` 保持不变。
  - 删除 `TombstoneCleaner`、`TombstoneCleanupPlan`（含 `to_delete: Vec<PathBuf>` 与 `delete_tombstone`/`fs::remove_file`）及 `std::fs`/`PathBuf` 导入。
  - 新增纯数据 `TombstoneCandidate`（`#[derive(Clone, Debug)]`，不携带 `PathBuf`）：
    ```rust
    pub struct TombstoneCandidate {
        pub document: PortableRecordDocument, // record() 必为 Tombstone
        pub expected_digest: String,          // 磁盘原始字节 blake3，且 == indexed_digest
        pub byte_length: u64,                 // 磁盘字节数
        pub modified: SystemTime,             // 文件 mtime（仅用于保留窗口）
        pub indexed_digest: String,           // 物化索引中该 typed 路径的当前摘要（由 port 保证 Some）
    }
    ```
    （`indexed_digest` 只收 port 筛选后索引确实存在的候选，因此非 Option；planner 内仍校验 `indexed_digest == expected_digest`，不等则跳过并计入 `skipped_count`；`skipped_count` 覆盖所有未满足保留/同步/摘要条件的候选，不计为 errors。）
  - 新增纯输出类型与纯 planner（固定签名）：
    ```rust
    pub struct PlannedTombstoneRemoval {
        pub removal: RecordRemoval,
        pub byte_length: u64,
    }
    pub struct TombstoneRetentionPlan {
        pub items: Vec<PlannedTombstoneRemoval>,
        pub skipped_count: usize,
    }
    pub fn plan_tombstone_removals(
        candidates: &[TombstoneCandidate],
        retention_days: u32,
        now: SystemTime,
        sync_state: &SyncStateVerifier,
    ) -> TombstoneRetentionPlan;
    ```
    规则：
    - 仅处理 `candidate.document.record()` 为 `PortableRecord::Tombstone(t)` 且 `t.deleted_kind != RecordKind::Tombstone` 且 `t.object_uuid` 非 nil 的项；
    - 要求 `candidate.indexed_digest == candidate.expected_digest`（保证计划目标已索引且计划时与磁盘一致）；
    - `now.duration_since(candidate.modified)` 为 `Ok(elapsed)` 且 `elapsed >= Duration::from_secs(u64::from(retention_days) * 86_400)`（保留现有 mtime 保留窗口语义；`now < modified` 时钟回拨时保留不删）；
    - `sync_state.is_synced(&candidate.document)` 为 true；
    - 构造 `RecordRemoval { kind: RecordKind::Tombstone, object_uuid: t.object_uuid, deleted_kind: Some(t.deleted_kind), expected_digest: candidate.expected_digest.clone() }` 与 `byte_length: candidate.byte_length` 组成 `PlannedTombstoneRemoval`；不满足任一条件计入 `skipped_count`。最终按 `(t.deleted_kind, t.object_uuid)` 排序保证确定性。函数纯、无 IO、可单测。

- `domain/object_store/cleanup/pending.rs`：
  - 保留 `PendingCause`（既有变体仅 `NetworkIssue`/`ConflictUnresolved`/`DeviceOffline`/`Unknown`，不新增变体）、`PendingItem`、`PendingDiagnosticReport` 与 `maintenance_report.rs` 的 `PendingDiagnosticsResult`（字段 `total_pending`/`timeout_count`/`recommendations`）；删除 FS 扫描 `PendingDiagnostics::scan()`，替换为纯关联函数 `PendingDiagnostics::analyze(states: &[&DurableStateChange], timeout_days: u32, now_ms: u64) -> Result<PendingDiagnosticReport, Error>`：
    - 只统计 `state.kind == StateKind::Pending` 的传入有效状态（`states` 由 Application 传入合并视图的所有有效 state 引用，内部过滤 `kind`）；`total_pending` 为其数量；`size_bytes` 为 `u64::try_from(serde_json::to_vec(state)?.len())`（序列化错误经 `Error::unavailable_with_source` 用 `?` 传播，运行路径无 `unwrap`）；`possible_cause` 恒为 `PendingCause::Unknown`（与现有 `diagnose_cause` 恒返回 `Unknown` 完全一致）。
    - 年龄仅取可解码且通过校验的 `FrozenMutation.frozen_at_ms`：当 `frozen_at_ms > 0` 且 `now_ms >= frozen_at_ms` 时 `age_days = (now_ms - frozen_at_ms) / 86_400_000`；当 `age_days >= u64::from(timeout_days)` 时计入 `timeout_count` 与 `timeout_items`。`frozen_at_ms == 0`、未来时间或无类型不可解析状态的年龄不可证明，不计入超时（计入 `total_pending` 但 `timeout_count` 不含，原因在 `recommendations` 文本说明「部分历史 pending 缺少可证明冻结时间，已保留不自动判定超时」）。
  - 删除 `PendingCleaner`、旧 `PendingCleanupPlan` 的 FS 执行路径、`is_pending_file`/`collect_expired`/`cleanup_empty_directories` 及所有 `std::fs`/`filetime` 使用。
  - 新增纯输出类型与纯 planner（签名固定如下）：
    ```rust
    pub struct PendingPairRemoval {
        pub pending: StateRemoval,
        pub disposition: StateRemoval,
        pub byte_length: u64, // 两侧物化文件字节数之和（取 serde_json::to_vec 长度相加）
    }

    pub fn plan_pending_pair_removals(
        states: &[&DurableStateChange],
        indexed_files: &BTreeMap<String, String>,
        config: &MaintenanceConfig,
        now_ms: u64,
    ) -> Result<Vec<PendingPairRemoval>, Error>;
    ```
    planner 规则：
    - `config.auto_cleanup_timeout_pending == false` → 返回 `Ok(Vec::new())`。
    - 先遍历 `states` 收集独立结果证明集合 `proven: BTreeSet<String>`：对 `state.key` 的 `target` 为 `StateTarget::Receipt { author, mutation_id }`（`StateKind::Receipt`）或 `StateTarget::Ledger { author, mutation_id }`（`StateKind::SyncLedger`）的项，用键 `serde_json::to_string(&(&state.key.namespace, author, mutation_id))` 记录。**回收要求命中证明时 namespace、`author`、`mutation_id` 与 `Pending` 完全相同**（防跨 binding/epoch 误认已确认）。
    - 建立 `Pending` 与 `PendingDisposition` 索引（仅 `key: Some(k)` 且 `state.validate().is_ok()` 的项）：从 `StateTarget::Mutation { author, mutation_id, body_digest }` 与 `StateTarget::MutationDisposition { author, mutation_id, body_digest }` 各自提取 `namespace` 与 `author`/`mutation_id`/`body_digest`，以 `serde_json::to_string(&(&k.namespace, author, mutation_id, body_digest))` 作为 `BTreeMap` 配对键分别存入 `pendings` 与 `dispositions`。
    - 对两侧都存在的 `(pending_state, disp_state)`，仅当全部满足以下条件才产出 `PendingPairRemoval`：
      1. 两侧 `key.namespace` 均非 `StateNamespace::LegacyEvidence`；
      2. 用 `state.payload.decode_required_field::<FrozenMutation>("frozen")` 与 `decode_required_field::<MutationDisposition>("disposition")` 解码，`Err` 时**跳过该对并保留**（证据不完整不可解释，符合 LD-06，不使整轮维护 panic/失败）；再要求 `frozen.validate(pending_key)`、`disp.validate(disp_key)` 均为 `Ok(())`，且 `disp.mutation_id == frozen.candidate.mutation_id`、`disp.author == frozen.candidate.origin_device_id`；
      3. `disp.status` 为 `MutationStatus::Confirmed | MutationStatus::Rejected`（`MutationStatus::Pending` 跳过）；
      4. `frozen.frozen_at_ms > 0` 且 `now_ms >= frozen.frozen_at_ms` 且 `now_ms - frozen.frozen_at_ms >= u64::from(config.pending_auto_cleanup_days) * 86_400_000`；
      5. `proven` 含 `(namespace, author, mutation_id)` 证明键；
      6. 物化索引核对：计算 `pending_bytes = serde_json::to_vec(pending_state)?` 与 `disp_bytes = serde_json::to_vec(disp_state)?`（`portable::encode` 内部即 `serde_json::to_writer`，两者产生逐字节相同的紧凑 JSON——写集成测试用 Infrastructure `portable::encode` 交叉断言字节与 blake3 相等），`expected_digest = blake3::hash(&bytes).to_hex().to_string()`，路径 `p = format!("echo/state/{}/{}.json", kind.directory(), id)`；仅当 `indexed_files.get(&p) == Some(&expected_digest)` 对两侧**同时成立**时才输出该对（索引不匹配的项跳过保留，绝不造成整批 precondition 失败）。`byte_length = pending_bytes.len() as u64 + disp_bytes.len() as u64`。
    - 两个 `StateRemoval` 构造为 `StateRemoval { kind: state.kind, id: state.id, key: state.key.clone(), expected_digest }`；输出 Vec 按配对键排序（确定性）。Application 按「对」切批，保证每一对永不拆到不同批次（`LD-R21-S06`）。

- `domain/object_store/cleanup/records.rs`：
  - 删除全部 FS 代码与类型：`RecordsOptimizer`、`RedundantFavorite`、`RecordsOptimizationPlan`、`PlaylistItemTimestampRepair`、`TimestampRepairPlan`、`TimestampRepairResult`、`infer_added_at`、`write_document_atomically`、`TEMP_FILE_COUNTER`。
  - 新增纯类型 `RecordsQualityReport`（放 `maintenance_report.rs` 或 `records.rs` 后由 `domain::library` re-export——放 `maintenance_report.rs` 更内聚，字段如下）：
    ```rust
    #[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
    pub struct RecordsQualityReport {
        pub total_favorites: usize,
        pub unfavorited_favorites: usize,      // is_favorite == false（含 revision==0）
        pub total_playlist_items: usize,
        pub missing_added_at: usize,           // added_at None 或 Some(0)
    }
    ```
  - 新增纯函数 `pub fn inspect_records_quality<'a>(records: impl IntoIterator<Item = &'a PortableRecord>) -> RecordsQualityReport`（Application 从 `list_record_documents` 返回的 documents 收集 `Vec<&PortableRecord>` 零拷贝引用传入；内部按 variant 匹配 `Favorite` 与 `PlaylistItem` 累计上述计数）。

- `domain/object_store/diagnostics/orphan_detector.rs` 与 `mod.rs`：
  - 删除 `health_check.rs` 整文件及 `HealthChecker`/`HealthReport`/`FormatIssue`/`StorageAnalysisReport`/`StorageAnalyzer`/`StorageUsage`（见 D7）。
  - `OrphanDetector` 去掉 `storage_root: &Path` 与 `std::fs`，改为纯函数 `pub fn detect_orphans<'a>(records: impl IntoIterator<Item = &'a PortableRecord>) -> OrphanDetectionReport`（内部遍历两次收集 `songs`/`playlists` UUID 集合后检查 `Favorite`/`PlayStats`/`PlaylistItem` 父引用，保留 `OrphanDetectionReport` 的计数字段与 `orphans` 字段；`OrphanedRecord.record_path` 从 `PathBuf` 改为 `String` 库相对路径，由纯函数 `record_materialized_relative` 生成，绝不含本机绝对路径；serde 字段名仍为 `record_path`，JSON 字符串向后兼容）。这样 Domain 彻底零 `std::fs`。

- `tests/arch.rs` 守卫增强（带自证）：
  - 在 `crates/echo-core/tests/arch.rs` 新增测试（测试文件 exempt，自身允许 `std::fs`）：读取 `src/domain/object_store/cleanup/` 与 `src/domain/object_store/diagnostics/` 下所有 `.rs`（用 `arch_test_support::collect_rust_files` + `without_test_modules` 逻辑或直接扫描非 `#[cfg(test)]` 部分），断言生产代码不含 `std::fs` 与 `use std::fs`；同时在 `arch_test_support.rs`（非生产逻辑辅助模块）或 `tests/arch.rs` 内写一个纯字符串检测 helper `forbidden_domain_fs_violations(source: &str) -> Vec<String>` 并配 2 个测试：注入 `use std::fs;` 和 `std::fs::remove_file(...)` 必须返回非空 violations（自证失败能力），干净 planner 返回空。不修改 `arch_test_support` 的豁免逻辑放水；`without_test_modules` 已在 `arch_test_support.rs` 存在（`all_core_source_violations` 用过），可从 `arch_test_support` 调用或在其内新增 `pub fn domain_maintenance_fs_violations(source: &str)` 并在 `tests/arch.rs` 对目录与自证双重断言（`arch_test_support` 本身是测试支持文件，新增函数无生产影响）。

#### 5.2 `MaintenanceCleanupPort`（Application Port，2 方法）与快照只读输入

在 `application/ports/maintenance.rs`（保留 `MaintenanceReportSink`）新增：

```rust
pub struct RemovalInventory {
    pub indexed_files: BTreeMap<String, String>, // 当前已验证物化索引 path -> blake3 digest
    pub tombstones: Vec<TombstoneCandidate>,
}

pub trait MaintenanceCleanupPort: Send + Sync {
    /// Collect unreferenced checkpoint chunks under the exclusive writer guard.
    fn collect_checkpoint_orphans(&self, root: LibraryRootId) -> Result<SnapshotOrphanCollection, Error>;
    /// Read planning candidates and the materialization index map (read-only).
    fn removal_inventory(&self, root: LibraryRootId) -> Result<RemovalInventory, Error>;
}
```

- `RemovalInventory` 定义在 `domain/object_store/cleanup/tombstones.rs`（与 `TombstoneCandidate` 同文件内聚）并经 `cleanup/mod.rs` re-export；`SnapshotOrphanCollection { pub deleted_count: usize, pub space_saved: u64 }` 定义在 `domain/library/maintenance_report.rs`（与 `CleanupResult` 同模块）并经 `domain::library` re-export。`MaintenanceCleanupPort` 仅 **2 个方法**（≤6，满足规模门禁）。
- `tombstones` 在 `removal_inventory` 里只收集 **typed 路径**（`relative == original_relative(Tombstone, uuid, Some(t.deleted_kind))`）且 `indexed_files.get(&relative)` 存在且等于磁盘 blake3 的条目（`expected_digest` = `indexed_digest`）；未索引或 legacy 无类型路径文件根本不放入 `tombstones`（`PLL-R09-S02` 由 Inventory 保证，另写测试验证 untyped 路径 tombstone 不被移除）。

#### 5.3 Infrastructure 实现（新文件 `infrastructure/filesystem/control_plane/maintenance.rs`）

`control_plane.rs` 顶部加 `mod maintenance;`（1 行，控制 `control_plane.rs` 914+1=915 行 <1000），在 `control_plane/maintenance.rs` 内：

- `impl crate::application::ports::MaintenanceCleanupPort for RootControlPlane`：
  - `removal_inventory(&self, root: LibraryRootId) -> Result<RemovalInventory, Error>`：
    1. `self.prepare_read(root, false)?;`（已核实 `control_plane.rs:372` `prepare_read` 返回 `Result<(), Error>`，仅校验 manifest 兼容性，不返回 guard 也不获取写锁）。因此 `removal_inventory` 是**只读计划快照**，不承担互斥锁证明；真正的并发安全由提交时 `commit_edit` 在 writer lock 内重查 `expected_digest` 前置条件保证。调用前后 `materialized-checkpoint.json` 字节与磁盘 tombstone 摘要在同一次读取内一致即可，若提交时发生变化则由 precondition 拒绝保护。
    2. 读 `materialization_checkpoint`：因 `control_plane/maintenance.rs` 在 `infrastructure::filesystem` 模块树下，可调 `super::super::durability` 的 `pub(super)` 函数；在 `durability.rs` 暴露一个 `pub(super) fn indexed_file_map(registry, root) -> Result<BTreeMap<String, String>, Error>`（内部 `Ok(materialization_checkpoint(registry, root)?.files)`，2 行包装，避免把 `Checkpoint` 私有类型暴露给 `control_plane`）——放在 `durability.rs` 仅 +3 行（满足 928+3 <1000）。
    3. 枚举 `migration::record_files(&self.registry, root, RecordKind::Tombstone)?`：对每个 `relative`，`migration::read(..., MAX_RECORD_BYTES)?` 读原始 `raw` 字符串；解析 `PortableRecordDocument`；若 `document.record()` 是 `Tombstone(t)` 且 `relative == migration::original_relative(RecordKind::Tombstone, t.object_uuid, Some(t.deleted_kind))`（只选 typed 路径）且 `index.get(&relative) == Some(&blake3(raw))`，则计算 `modified`（用 `migration::path` + `std::fs::metadata` 在 Infrastructure 层合法）、`byte_length = raw.len() as u64`、`expected_digest = blake3(raw)` 构造 `TombstoneCandidate`。
  - `collect_checkpoint_orphans(&self, root: LibraryRootId) -> Result<SnapshotOrphanCollection, Error>`：
    1. `let _guard = self.prepare_write(root, false)?;`（持有 `access` mutex + `echo/write.lock` 排他文件锁 + manifest 兼容检查；另一进程持锁时 `try_lock_exclusive` 立即失败返回 `Error::io`/`unavailable`，满足 `LD-R22-S04`）。
    2. 调用 `super::super::durability::collect_orphan_checkpoints(&self.registry, &self.validation_cache, root, &mut |_, _| Ok(()))`（在 `durability.rs` 中薄包装 3 行委托 `checkpoint::collect_orphans`，把实现代码放 `checkpoint.rs`/`snapshot.rs` 避免 `durability.rs` 超行）。
  - `checkpoint::collect_orphans`（在 `checkpoint.rs` 实现）：
    - 先 `super::recover(registry, cache, root, hook)`（模块内可直接调 `begin_edit(registry, cache, root, None, None, true, true, hook)?`）确保在写锁内完成日志追平、`files` 索引与磁盘全部经过严格审计且 `CHECKPOINT` 与 `replay` 水位一致；若严格审计失败（例如调用方直接在没有外层预检的情况下调用）→ 立即返回 Err，**不执行 `snapshot::collect`，0 分片删除**。这满足 LD-06 与「不在损坏物化树上做破坏性 GC」。
    - 抽取 `checkpoint.rs` 中共用的双根引用装配小函数供 `compact` 与 `collect_orphans` 复用：
      - `fn published_root_snapshots(registry, root) -> Result<Vec<(&'static str, Vec<snapshot::Snapshot>)>, Error>`：
        - 若 `portable::read(registry, root, ANCHOR, LIMIT)?.is_some()`：解码 `Coverage`（`decode::<Coverage>(&raw)?`，并用 `checkpoint::load` 已验证版本规则；只接受 `version == 2` 且三个 snapshot 均 `Some` 时加入其 refs，若为 v1 无 shards 则贡献空 Vec）→ 生成 `("echo/state/coverage-checkpoint.json", Vec<Snapshot>)`（ANChOR 常量复用 `ANCHOR`）；
        - 若 `materialization_checkpoint(registry, root)` 对应文件存在（`portable::read(registry, root, super::CHECKPOINT, LIMIT)?.is_some()`）且 `files_snapshot` 为 `Some(fs)`：加入 `(super::CHECKPOINT, vec![fs])`；
        - 若两个根文件都不存在 → 返回空 Vec，调用方直接返回 `{ deleted_count: 0, space_saved: 0 }` 不调 `collect`。
      - `compact` 中原先手写 `(ANCHOR, &coverage_roots)` + `(super::CHECKPOINT, &materialized_roots)` 改为也调用这个共享 helper（把 `&[&Snapshot]` 转成 `roots: Vec<(&str, Vec<&snapshot::Snapshot>)>`），保证 `compact` 与维护 GC **连根列表拼装都是同一段代码**。
    - 把 refs 组装为 `snapshot::collect` 需要的 `&[(&str, &[&Snapshot])]` 切片，调用 `snapshot::collect(registry, root, &roots_slice, hook)?`，把返回的 `SnapshotCollectionStats { removed_files, removed_bytes }` 映射为 `SnapshotOrphanCollection { deleted_count, space_saved }`。

#### 5.4 `snapshot::collect` 返回值扩展（`snapshot.rs`）

- 新增 `pub(super) struct SnapshotCollectionStats { pub removed_files: usize, pub removed_bytes: u64 }`（不加 `#[must_use]`）。
- `collect` 签名改为 `-> Result<SnapshotCollectionStats, Error>`；`obsolete` 从 `Vec<PathBuf>` 改为 `Vec<(PathBuf, u64)>`（在验证循环里 `bytes.len()` 转 `u64` 记录，读取 `bytes` 本来就已经发生，零额外 IO）；删除循环 `for (index, (path, size)) in obsolete.iter().enumerate()` 成功 `remove_file` 后累加 `removed_bytes += size`；最后 `Ok(SnapshotCollectionStats { removed_files: obsolete.len(), removed_bytes })`。
- `checkpoint::compact` 现有调用 `snapshot::collect(...)?;` 后面紧跟 `;`，因为返回类型没有 `#[must_use]`，语句 `expr?;` 丢弃值**无 unused warning**（Clippy/rustc 不会对普通非 must_use 返回值的语句表达式报警）。`snapshot.rs` 约 600 行仍 <1000。

#### 5.5 `MaintenanceService`（Application `application/maintenance.rs`）编排

构造与签名（不暴露 `&Path` 给删除逻辑）：

```rust
pub struct MaintenanceService<'a> {
    root: LibraryRootId,
    config: &'a MaintenanceConfig,
    control: &'a dyn ControlPlanePort,
    cleanup_port: &'a dyn MaintenanceCleanupPort,
    projection: &'a dyn LibraryProjectionPort,
    logger: Option<&'a dyn MaintenanceReportSink>,
    sync_state: SyncStateVerifier,
}
```

提供 `new(root, config, control, cleanup_port, projection, logger)`（默认 `SyncStateVerifier::unknown()`）与 `with_sync_state(..., sync_state)`。构造函数不带 `const`（含 trait object 引用赋值虽可 const，但无需 const）。测试用内存/临时目录真实 `RootControlPlane` + 固定样本（§8 要求用真实目录临时样本复现 durable 问题）。

`run_maintenance(&self) -> Result<MaintenanceReport, Error>` 顺序：

1. 若 `!self.config.auto_maintenance_enabled` → 返回 `Ok(MaintenanceReport::skipped())`（保持现状）；否则先执行 `self.config.validate()?`。
2. `let durable = self.control.durability().ok_or_else(|| Error::unavailable("library durability", "directory commit adapter is not configured"))?;`
3. 读取 `manifest = self.control.read_manifest(self.root)?.ok_or_else(|| Error::conflict("maintenance requires an existing library manifest"))?`，计算 `journaled = manifest.format_version >= crate::domain::library::CURRENT_FORMAT_VERSION`（3）。
4. **前置严格恢复门**：执行 `durable.recover(self.root)?`（或捕获为 `first_error` 并跳过后续全部破坏性阶段，仅尝试跑只读诊断）。若资料库当前物化索引已损坏（indexed-but-missing 或 digest mismatch），`recover()` 在此失败返回 `Err`，维护绝不带病执行删除或 GC。前置 `recover()` 成功后其返回的 `LibraryReplay` 即为最新追平后的重放；每个成功维护批次提交后如需为后续 planner 刷新状态，使用轻量的 `durable.replay_projection(self.root, ProjectionReplayMode::ReadOnly)?`（只读 `chain`，不写文件、不重复全字节审计）。
   - `manifest.format_version < 3` 的 legacy 目录：`durable.recover` 可运行，但 removal `commit` 会被 `validate_commit_manifest`（要求 `>= CURRENT_FORMAT_VERSION`）拒绝，因此 `!journaled` 时**跳过 Phase 1/2/3 的删除与 GC 阶段**（对应报告字段保持 `None`），只运行只读 `pending_diagnostics`、`records_quality` 与 `orphan_diagnostics` 并记录 debug 日志，不产生必失败的提交。
5. **Phase 1 Checkpoint GC（`journaled` 时）**：
   - 调用 `self.cleanup_port.collect_checkpoint_orphans(self.root)`：成功则映射为 `CleanupResult { operation: "checkpoint_orphan_cleanup", deleted_count: summary.deleted_count, space_saved: summary.space_saved, errors: Vec::new() }` 并 `report.with_checkpoint_cleanup(...)`。
   - 失败处理规则（全 pass 统一）：若任一破坏性阶段返回 `Err(error)`（无论是 `collect_checkpoint_orphans` 失败还是后续 removal `commit` 失败，含 precondition conflict 与 `LibrarySavedPending`），将该错误记入 `first_error`（保留首个错误），**立即停止本 pass 所有后续破坏性阶段**（不再执行 Phase 2 与 Phase 3 的删除部分），**仍继续执行只读 Phase 3 诊断与 Phase 4 只读检查**，然后执行第 9 步的 `logger.save_report(&report)` 与 `Err(first_error)` 返回。这样既不掩盖任何错误，也不在未收敛状态上继续物理删除。已成功提交的先前批次结果如实保留在对应 `CleanupResult` 字段中。
6. **Phase 2 Tombstone 退休（`journaled` 且 Phase 1 未失败）**：
   - 取 `inv = self.cleanup_port.removal_inventory(self.root)?`，调 `let plan = plan_tombstone_removals(&inv.tombstones, self.config.tombstone_retention_days, SystemTime::now(), &self.sync_state);`。
   - 对 `plan.items` 按每批 ≤200 项切片得到 `chunk`，用 `submit_tombstone_batch` 私有辅助方法构造 `LibraryBatch::new(operation_id, manifest.library_id, ChangeOrigin::Recovery, Vec::new())`（`operation_id` 由第 10 步确定性函数生成），赋 `batch.record_removals = chunk.iter().map(|item| item.removal.clone()).collect()`，调用 `commit_then_project(self.control, self.root, &batch, |commit| self.projection.project_verified_library_commit(self.root, commit).map(|_| ()))`（`commit_then_project` 内部已调 `batch.validate()`）。
   - 仅当返回 `Ok` 时累计 `deleted_count += chunk.len()`、`space_saved += chunk.iter().map(|item| item.byte_length).sum::<u64>()`；返回 `Err` 按第 5 步统一规则记录并停止后续破坏性阶段。
   - 用累计值生成 `CleanupResult { operation: "tombstone_cleanup", deleted_count, space_saved, errors: Vec::new() }` 存入 `report.with_tombstone_cleanup(...)`。
7. **Phase 3 Pending 诊断 + 可选成对回收**：
   - `let replay = durable.replay_projection(self.root, ProjectionReplayMode::ReadOnly)?;`，调 `fold_replay_states(&replay, None)?` 得到 `BTreeMap<String, &DurableStateChange>`，直接取 `state_refs: Vec<&DurableStateChange> = map.into_values().collect()`（只收集引用指针，零深拷贝）传入 planner。
   - `let diag = PendingDiagnostics::analyze(&state_refs, self.config.pending_timeout_days, now_ms)?;` 映射为 `PendingDiagnosticsResult { total_pending: diag.total_pending, timeout_count: diag.timeout_count, recommendations: diag.recommendations }` 存入 `report.with_pending_diagnostics(...)`。
   - 若 `config.auto_cleanup_timeout_pending && journaled`：取 `inv = self.cleanup_port.removal_inventory(self.root)?` 拿 `inv.indexed_files`，调 `plan_pending_pair_removals(&state_refs, &inv.indexed_files, self.config, now_ms)?` 返回 `Vec<PendingPairRemoval>`；按每批 ≤100 对切片，把每批各对的 `.pending` 与 `.disposition` 两个 `StateRemoval` 放入同一 `batch.state_removals`（**同一对一定在同一 chunk**）→ 同一 `commit_then_project` 提交；`byte_length` 累加各成功对返回的 `byte_length`，`deleted_count` 统一按移除的状态文件个数计（每对计 2 个状态文件，累加 `2 * 成功对数`），并在 `docs/maintenance.md` 写明该口径。`CleanupResult { operation: "pending_timeout_cleanup", ... }` 仅在有启用且执行清理时填 `report.pending_cleanup`（默认 false 时为 `None`，与现状 `Option<CleanupResult>` 语义一致）。
8. **Phase 4 只读记录质量与孤立引用（`config.optimize_records_quality` 为 true 时）**：
   - 从 `self.control.list_record_documents(self.root, kind)` 对 `[Song, Favorite, Playlist, PlaylistItem, PlayStats, Override, Tombstone]`（与 `RecordKind::ALL` 一致）读取 documents（`RootControlPlane` 的 `list_record_documents` 内部 `prepare_read` + `list_unlocked` 已合并磁盘与 replay 权威视图，纯读）；收集 `Vec<&PortableRecord>` 或 envelopes。
   - `report = report.with_records_quality(inspect_records_quality(&records))`；`report = report.with_orphan_diagnostics(detect_orphans(&records))`。
   - **完全不产生任何 favorite 删除或 playlist-item 时间戳提交**（`LD-R19` 移除协议用于 tombstone/pending；favorite/timestamp 阶段 0 写）。
9. `let duration_ms = ...; report = report.with_duration(duration_ms);`（`with_duration` 重算 `total_space_saved` = `checkpoint_cleanup` + `tombstone_cleanup` + `pending_cleanup` 的 `space_saved` 之和，不再累加 `records_optimization`）。若 `logger` 为 `Some` 则 `logger.save_report(&report)?`（保持现有报告落盘行为）。最后 `first_error.map_or(Ok(report), Err)`。
10. 维护批次 `operation_id` 确定性生成：在 Application 私有 helper `maintenance_operation_id(kind_tag: &str, base_head: Option<(u64, &str)>, items: &impl Serialize) -> Uuid` 中用 `blake3::Hasher` 写入 `b"echo.maintenance-operation.v1\0"` + `kind_tag` + `base_head`（链头 seq 与 digest，链头变则新计划新 id）+ `serde_json::to_vec(items)?`（排序后的目标 canonical 内容）→ 取 digest 前 16 字节，设置 UUID v4/variant 位或直接用 `Uuid::from_bytes`（`LibraryBatch::validate` 只要求非 nil；`Uuid::from_bytes` 合法），若恰好 nil（概率 2^-128）映射为固定非 nil 常量。同一计划未生效前重试 → `operation_id` 与 `batch` 内容完全一致 → `commit_edit` 幂等短路或安全重放；前一批已生效后 `files`/replay 已变，下一轮 planner 不再生成相同移除目标。

#### 5.6 `maintenance_worker` / `RoutedRuntime` / Tauri 装配

- `crates/echo-desktop/src/runtime/app.rs`：`RoutedRuntime` 新增字段 `pub maintenance_cleanup: Arc<dyn MaintenanceCleanupPort>`（`pub use` 引入 Port trait），`assemble` 中 `let maintenance_cleanup: Arc<dyn MaintenanceCleanupPort> = control.clone();` 放入返回结构体（与 `download` 完全同一模式）。
- `apps/desktop/src-tauri/src/main.rs`：`MaintenanceWorker::start` 调用新增第 6 个参数 `routed.maintenance_cleanup.clone()`（顺序按参数语义排在 `deps` 后即可）；同时按 D7 删除 `mod maintenance_diagnostics;`。
- `crates/echo-desktop/src/runtime/maintenance_worker.rs`：
  - `run_active_root_maintenance(deps, database, object_store, maintenance_cleanup: &dyn MaintenanceCleanupPort, registry)` 签名增加 `maintenance_cleanup` 参数（保留 `registry` 用于解析路径给 `MaintenanceLogger` 报告目录——`MaintenanceLogger` 写 `echo/state/cleanup-reports/` 不经物化索引，合法 Infrastructure logger 行为；若担心 `maintenance_worker` 里路径再拼错，保留 `registry.path_of(root.id())?.join("echo/state/cleanup-reports")` 仅用于 `MaintenanceLogger::new` 报告目录，不再传给 `MaintenanceService`）。
  - `run_with_sync_state` 内构造 `MaintenanceService::with_sync_state(root.id(), &config, deps.control.as_ref(), maintenance_cleanup, database.as_ref(), Some(&logger), sync_state)`（`database: &Arc<SqliteDatabase>` 传 `database.as_ref()` 作为 `&dyn LibraryProjectionPort`；`ScanDeps.control` 是 `Arc<dyn ControlPlanePort>`，传 `deps.control.as_ref()`）。
  - `MaintenanceWorker` struct 增加字段 `maintenance_cleanup: Arc<dyn MaintenanceCleanupPort>`（或存入 `start_with_interval` 闭包 move 捕获——闭包 `move` 捕获 `Arc` 最省事，`MaintenanceWorker` struct 本身无需加字段，只需 `start`/`start_with_interval` 多收一个 `Arc<dyn MaintenanceCleanupPort>` 参数并 `move` 进线程闭包传给 `run_pass`；测试 `start_with_interval` 相应补参）。
  - `run_pass` 日志字段 `space_saved`、`pending_timeouts`、`orphan_count` 保持有效（`report.records_quality` 不影响这三个字段），另可加 `debug` 字段或保持不变，无破坏。

### D6 Checkpoint 孤儿回收与 `checkpoint_orphan_min_age_hours` 取舍（P5）

- 唯一实现：`snapshot::collect`（双根引用图 + blake3 内容验证 + 全量校验后再删除 + 目录刷盘），上层只通过 `MaintenanceCleanupPort::collect_checkpoint_orphans` 触发，Infrastructure `checkpoint::collect_orphans` 在排他写锁与严格追平审计后复用与 `compact` 共享的根列表装配 helper。
- 为什么不保留 24h mtime 过滤：
  - `snapshot::collect` 删除的是「内容寻址、内容 blake3 已核对等于文件名、且不被当前两个持久根中任何一个引用」的叶子；在 writer guard 下不存在其他本地写者并发发布新 checkpoint 引用它的可能。跨进程写者同样被 `echo/write.lock` 排他锁排除（`snapshot::publish_reusing` 与 `compact` 都在写者路径/写锁内执行；即使一个非协作进程绕过写锁写了新叶子文件，只要未被 root 引用，删除该未引用叶也不破坏任何已提交状态）。
  - 对「中断发布留下的未引用叶子」，删掉它完全安全：`publish_reusing` 后续重试若仍需要该 digest 叶子，会 `portable::read` 发现不存在并重新 `publish_batched` 写回（代码已核实：`snapshot.rs:225` `if let Some(existing) = ... { ... } else { io::publish_batched(...) }`）。因此 24h mtime 规则不是必要保护，反而是「第二套更弱规则」的来源。
- `MaintenanceConfig` 字段去留：
  - 保留 `checkpoint_orphan_min_age_hours: u32`（默认 24、`validate` 中 `< 1` 拒绝的兼容校验保留）——理由：`LibraryManifest.maintenance_config` 带 `#[serde(default)]` 且 `MaintenanceConfig` 自身 `#[serde(default)]` 不设 `deny_unknown_fields`，字段删掉也能反序列化，但保留字段与默认值/`validate` 可避免任何现有读取 `manifest.maintenance_config.checkpoint_orphan_min_age_hours` 的代码或外部配置文档破坏；在 rustdoc 与 `docs/configuration.md` 明确标注「仅作配置兼容保留，不再控制删除规则；分片孤儿回收统一由双根引用图与内容摘要决定」，与 `checkpoint_retention_count`（`maintenance_config.rs:16` 已标注 "Legacy ... kept for configuration compatibility ... does not control deletion"）完全同一先例。
  - `checkpoint_retention_count` 同样保留兼容字段不动。

### D7 P6 `maintenance_diagnostics`：删除而非新增设置入口（CODE_STANDARDS §9）

**决策：按 CODE_STANDARDS §9 与 `engineering-governance`「代码变更的规格复核与残留清理」删除整条无消费者接口与级联死代码，不新增设置界面。**

**理由（对比两个方案）**：
1. **零消费者的事实证据**：`apps/desktop/src/` 对 `maintenance_diagnostics` 调用点为 0，`apps/desktop/dist/assets` 引用为 0；`HealthChecker`/`StorageAnalyzer` 在 `echo-core` 之外的唯一调用方是 `crates/echo-desktop/src/runtime/services/maintenance_diagnostics.rs`，而该方法唯一的调用方就是该 Tauri command。整条链是纯死代码。
2. **已确认的产品 Non-Goal**：归档 change `2026-12-29-library-storage-optimization` 的 `proposal.md` Non-Goals #4 明确「不添加用户可见的维护管理界面」，其 `tasks.md` Task 5.2.2 明确记录「决策: 遵循 proposal Non-Goal，本 change 不实施；用户已于 2026-12-29 确认」。本次用户要求修复数据损坏，并未推翻该决定。若为它补设置页（方案二），需要新增设置面板 UI、文案与状态交互，而 `AGENT.md` 规定界面以 `docs/interface-terminology.md` 和 `docs/prototype/` 为准——当前术语表与原型均无「存储健康/维护诊断」条目，方案二会引入额外的界面规格与原型设计范围，稀释数据安全修复。
3. **规范明确要求清理而非保留/扩张**：CODE_STANDARDS §2.1（最小公共接口）、§3.1（UI 不拥有规则）、§9 与 `engineering-governance`「重构后存在残留实现」场景要求无消费者导出必须删除（或登记明确消费者与保留理由——这里没有任何合理保留理由）。维护报告仍会作为 JSON 文件写入 `echo/state/cleanup-reports/`，孤立引用与 pending 诊断信息并未丢失，只是不再通过一个无人调用的 IPC 暴露。
4. **兼容性结论**：删除的是本仓库内部 Tauri command 与内部 TS bridge 类型项，不涉及 LAN 协议、远端 JSON 或公开第三方 SDK；前端构建时 `tsc` 与 `echo-generate-ipc` drift 测试保证生成物和 bridge 类型同步删除。

**精确删除与级联清理清单**（apply 时逐项执行并用引用检查证明）：

| 范围 | 删除/修改项 | 验证 |
|---|---|---|
| Tauri 壳 | 删 `apps/desktop/src-tauri/src/maintenance_diagnostics_commands.rs`；删 `main.rs` 中 `mod maintenance_diagnostics_commands;`（`:86`）；删 `bootstrap.rs` 中 `maintenance_diagnostics_commands::maintenance_diagnostics,`（`:126`） | `rg -n "maintenance_diagnostics" apps/desktop/src-tauri` 仅允许出现在归档文档（目标为 0） |
| 前端桥接 | 删 `apps/desktop/src/bridge/index.ts` 中 `maintenance_diagnostics: [args: { root: string }];` 及其上一行 doc 注释；删 `apps/desktop/e2e/mock-bridge-commands.ts` 中 `"maintenance_diagnostics"` 联合成员 | `rg -n "maintenance_diagnostics" apps/desktop/src apps/desktop/e2e` 为 0；`pnpm --filter @echo/desktop typecheck`、`pnpm --filter @echo/desktop lint` |
| IPC 生成器与生成物 | 删 `crates/echo-desktop/src/ipc/maintenance_diagnostics.rs`；删 `crates/echo-desktop/src/ipc/mod.rs` 的 `pub mod maintenance_diagnostics;`；删 `crates/echo-desktop/src/ipc/generate.rs` 中 `super::maintenance_diagnostics::typescript()` 调用行与 `readonly maintenance_diagnostics: MaintenanceDiagnosticsDto;` 字符串行；运行 `cargo run -p echo-desktop --bin echo-generate-ipc` 更新 `apps/desktop/src/ipc/ipc-types.generated.ts`（去掉 `MaintenanceDiagnosticsDto` 及相关 `Maintenance*Dto` interface 与 command map 条目——检查 `ipc-types.generated.ts` 中这些 DTO 是否被其他命令复用，若无复用则由生成器自然移除） | `cargo test -p echo-desktop --all-features ipc::generate`（含 `committed_generated_file_is_in_sync_with_the_generator` 漂移测试） |
| Desktop 服务层 | 删 `crates/echo-desktop/src/runtime/services/maintenance_diagnostics.rs`；删 `services/mod.rs` 的 `mod maintenance_diagnostics;`；删 `crates/echo-desktop/src/runtime/services/tests/maintenance_diagnostics.rs`；删 `services/tests/mod.rs` 的 `mod maintenance_diagnostics;` | `cargo test -p echo-desktop --all-features`（或 `-p echo-desktop --lib runtime::services`）通过 |
| Core 级联死代码 | 删 `crates/echo-core/src/domain/object_store/diagnostics/health_check.rs`；`diagnostics/mod.rs` 去掉 `pub mod health_check;` 与 `pub use health_check::{...}`；`OrphanDetector` 改纯内存实现（D5.1）后 `OrphanDetectionReport`/`OrphanedRecord` 仍被 `MaintenanceService` 使用而保留 | `rg -n "HealthChecker|StorageAnalyzer|FormatIssue|HealthReport|StorageAnalysisReport|StorageUsage" crates/` 为 0 |
| Core 清理旧导出 | 删 `cleanup/checkpoints.rs`；`cleanup/mod.rs` 清理 `CheckpointManager`/`ChunkFile`/`CheckpointScanResult`/`CheckpointCleanupPlan`/`RecordsOptimizer`/`RedundantFavorite`/`RecordsOptimizationPlan`/`PlaylistItemTimestampRepair`/`TimestampRepairPlan`/`TimestampRepairResult`/`TombstoneCleaner`/`TombstoneCleanupPlan`/`PendingCleaner` 等不再存在的导出（替换为新 planner 类型导出）；删 `infrastructure/filesystem/mod.rs` 中 `pub use crate::domain::library::{CleanupError, CleanupResult, MaintenanceReport, PendingDiagnosticsResult};`（已全仓 grep 确认 0 消费者） | `cargo clippy --workspace --all-targets --all-features -- -D warnings`（确保无 dead_code/unused） |
| 维护集成测试重写 | `crates/echo-core/tests/checkpoint_orphan_cleanup_integration.rs` 改为测试 `MaintenanceCleanupPort`/`MaintenanceService` 驱动 `RootControlPlane` 的双根 GC 场景；`pending_cleanup_integration.rs` 改为测试默认关闭不删、开启后只删成对有证明状态对、严格恢复通过；`records_maintenance_integration.rs` 改为测试 favorite 不删、`added_at` 不改写、索引字节不变 | `cargo test -p echo-core --all-features --test checkpoint_orphan_cleanup_integration --test pending_cleanup_integration --test records_maintenance_integration` |
| 前端产物 | 在 bridge/类型修改后执行 `pnpm --filter @echo/desktop build` 重建 `dist`（内嵌前端新鲜度门禁在 `scripts/verify` 恢复后由治理检查） | `pnpm --filter @echo/desktop build` 退出 0，`rg -c "maintenance_diagnostics" apps/desktop/dist/assets` 无匹配 |

### D8 一次性数据修复工具（独立交付物，方向 D 与 `PLL-R09`）

#### 8.1 位置选择与理由

**选择目录型 example `crates/echo-core/examples/repair_maintenance_index/`（`main.rs` 仅 3 行入口调用 `tool::run_cli_from_env()`；`tool.rs` 为自包含实现、≤900 行、不声明子模块），不选 `scripts/`。** 测试通过 `tests/repair_maintenance_index_example.rs` 中的 `#[path = "../examples/repair_maintenance_index/tool.rs"] mod repair_tool;` 直接把 `tool.rs` 编译进集成测试二进制执行。

理由：
1. **精确字节级协议复现**：需要 blake3、serde_json 紧凑编码（与 `portable::encode` 字节完全一致）、V1/V2 `PortableRecordDocument`/`PortableRecordEnvelope` 类型、规范 UUID 路径派生、以及 `RootControlPlane` 真实严格 `recover()` 验收。Rust example 直接使用 `echo-core` 的 `pub` 领域类型与 `blake3`/`serde_json`/`uuid`/`fs2` 依赖（example 可使用 `dependencies` 与 `dev-dependencies`；`fs2`、`blake3` 是正式依赖，`tempfile` 是 dev-dependency 可用于自带测试），不需要在 Python/shell 里重写哈希与分片逻辑。
2. **仓库已有同类先例**：`crates/echo-core/examples/repair_song_identity.rs`（一次性身份修复工具，带 `--enqueue` 显式开关、默认只打印计划）、`durable_state_residency.rs`、`operation_receipts.rs` 都在 `examples/` 下，且不属于产品运行路径。
3. **不进产品代码路径**：本工具实现**全部放在 `examples/` 目录**，**不向 `src/` 产品模块新增任何 pub 修复函数或 pub 导出**（连 `durability.rs` 都不为它改可见性）。example 只需要 `echo-core` 已存在的公开 API：
   - `echo_core::domain::library::*`：`LibraryManifest`、`LibraryId`、`PortableRecord`、`PortableRecordEnvelope`、`PortableRecordDocument`、`RecordKind`、`durability::{LibraryBatch, DurableStateChange, StateKind, LibraryReplay}` 等（均 `pub`）；
   - `echo_core::domain::ids::LibraryRootId`（`pub`）；
   - `echo_core::infrastructure::filesystem::{RootRegistry, RootControlPlane}`（在 `infrastructure/filesystem/mod.rs` 中均 `pub use`，`RootRegistry::new()`、`registry.register(root, path)`、`RootControlPlane::new(registry)` 均 `pub` 且测试就是这么构造的）；
   - `echo_core::application::ports::LibraryDurabilityPort`（`pub` trait，`RootControlPlane` 实现了它，example `use ...LibraryDurabilityPort;` 后即可调 `plane.recover(root)` 与 `plane.replay_projection(root, ProjectionReplayMode::ReadOnly)`——`ProjectionReplayMode` 也在 `application::ports` `pub use`）。

#### 8.2 镜像结构体（保证 `materialized-checkpoint.json` 与叶分片字节逐字节精确）

example 内部定义与 `durability.rs` / `snapshot.rs` 字段**名称、顺序、serde 属性完全一致**的私有镜像结构（加注释说明来源文件，并写测试与真实写入物交叉验证）：

```rust
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MirrorCheckpoint {
    version: u32,
    seq: u64,
    head: Option<String>,
    files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    files_snapshot: Option<MirrorSnapshot>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MirrorSnapshot {
    shards: BTreeMap<String, String>,
    entries: usize,
}
```

编码规则（与 `portable::encode` 完全同源——都是 `serde_json::to_vec` 紧凑序列化）：
- 记录 envelope 物化字节：`serde_json::to_vec(&envelope)`（其中 `envelope: &PortableRecordEnvelope`）。`record_relative` 路径：`echo/records/{kind.dir_name()}/{typed}{uuid[..2]}/{uuid}.json`（`kind`/`deleted_kind` 规则与 `record_materialized_relative` 一致——example 自己写 5 行纯函数并在集成测试里通过真实 durable commit 落盘路径比对验证）。
- `state` 物化字节：`serde_json::to_vec(&state)`；路径 `echo/state/{state.kind.directory()}/{state.id}.json`。
- `Snapshot` 叶子：`shards` 键为桶名 `format!("{:02x}", blake3::hash(key.as_bytes()).as_bytes()[0])`；对每个非空桶按 key 排序构造 `BTreeMap<&str, &T>`（records 用 fold 后 envelope、files map 用 `BTreeMap<String, String>`），`leaf_bytes = serde_json::to_vec(&leaf_map)`，`digest = blake3::hash(&leaf_bytes).to_hex().to_string()`，写入 `echo/state/checkpoint-chunks/<digest>.json`（若该文件已存在：读回字节断言 `existing == leaf_bytes` 后复用，**绝不覆盖不同内容；只 `open(create_new(true))` 新文件并刷盘**）；`entries = map.len()`，`shards` 只含非空桶（与 `publish_reusing` 的 `visit_leaves` 行为一致：空 map → `shards = {}`, `entries = 0`，`preflight` 中空 map 按 `"{}"` 2 字节处理，`grouped` 不产生桶）。
- 头部：`MirrorCheckpoint { version: 2, seq: head_seq, head: Some(head_digest), files: BTreeMap::new(), files_snapshot: Some(snapshot) }`（当 `replay.head()` 为 `None` 时 `version: 2, seq: 0, head: None`，`files_snapshot` 为 `entries=0, shards={}` 的 `Some(...)`——核对 `materialization_checkpoint` 的 match：`(2, Some(snapshot)) if checkpoint.files.is_empty()` 接受 `seq == 0`！已核实 `durability.rs:76-81`）。

**关键设计：如何用权威 `LibraryReplay` 得到有效物化目标集，而不调用私有 `Contents::merge`？**

example 不能调用私有 `checkpoint::Contents::merge`，但可以利用公开 `RootControlPlane` 自身的读/追平能力，或按公开领域规则 fold `LibraryReplay`：
- example 通过 `plane.replay_projection(root, ProjectionReplayMode::ReadOnly)` 拿到 `LibraryReplay { checkpoint, commits }`（只读 `chain()`，不修改任何文件，会验证完整链 digest 与 `validate_state_history`）。
- example 本地 fold 规则与 D4 的 `fold_replay_*` 相同：先按序遍历 `replay.checkpoint.records` 再遍历 `replay.commits[].batch.records`（以 `serde_json::to_string(&record.object_key()?)` 为键）——若槽位已有 tombstone envelope 而传入 envelope 非 tombstone 则跳过，其余 `insert`；随后对每个 commit 的 `batch.record_removals` 仅当槽位内 envelope 的 `record_relative` 等于移除路径时移除该键。`states` 以 `state.storage_key()?` 为键同样按 commit 顺序 insert 并应用 `state_removals` 移除。由此得到 `BTreeMap<String, &PortableRecordEnvelope>` 与 `BTreeMap<String, &DurableStateChange>`（测试中交叉验证与 `Contents::merge`/`recover()` 物化结果一致）。
  - 为什么显式核对而不只靠 `plane.recover()` 验收：当 `MirrorCheckpoint.seq` 设为 `head_seq` 后，`begin_edit` 的 catch-up 循环只处理 `seq > checkpoint.seq.max(anchor_seq)` 的 commit（空集）；若本地 fold 漏写了某个 replay 项且 `files` 未列它，`recover()` 不会因审计报错。因此必须把完整性保证建立在「按构造精确生成 `desired_index` + 逐键读回断言」上，再叠加真实 `plane.recover()` 验收。
  - 三重闭环断言（在 `--apply` 的验收阶段强制执行）：
    1. `desired_index` 由步骤 1 的全部 replay 有效物化项与步骤 2 保留的旧索引现存磁盘文件项精确并集构造，无任何「漏加」步骤；
    2. 写入完成后重新解析磁盘上的 `materialized-checkpoint.json`，按 `files_snapshot.shards` 读回各叶子（校验叶子内容 blake3 等于文件名）合并得到 `read_back_index`，断言 `read_back_index == desired_index` **逐键相等**；并断言 `desired_index` 中每个路径的磁盘当前字节 blake3 都等于 `desired_index[path]`；
    3. 调用真实 `plane.recover(root_id)` 返回 `Ok`，且返回的 replay `head()` 等于修复前 `head_before`。

#### 8.3 修复计划算法（纯函数生成计划 → dry-run 与 apply 共用同一份计划）

输入（全部只读）：
- `old_checkpoint: MirrorCheckpoint`（解析 `<root>/echo/state/materialized-checkpoint.json`；`version` 为 1 时合并其 `files` map，为 2 时逐个读取 `files_snapshot.shards` 叶子：校验叶子路径名 digest == 文件内容 blake3、解析 `BTreeMap<String, String>`、核对桶前缀与 `entries == map.len()`，合并为 `old_files: BTreeMap<String, String>`。若 `materialized-checkpoint.json` 本身 JSON 损坏无法解析 → 拒绝修复并报错，不猜旧索引——因为用户场景是「索引指向不存在/摘要不符的文件」，索引文件本身可读；不支持任意头部损坏兼容，符合用户「不要求兼容旧损坏格式」的明确决定）。
- `replay`（通过 `plane.replay_projection(root, ReadOnly)` 获取——若 journal 本身断链/损坏，`replay_projection` 会失败，工具立即拒绝并报「提交链证据不可验证」，**绝不通过重建索引掩盖 journal 损坏**，LD-06）。
- 磁盘现状：对计划涉及的每个候选路径 `p`（只来自 `old_files.keys()` ∪ `replay_materialized_paths`）读取原始字节（限 `MAX_RECORD_BYTES`/`LIMIT`、拒绝 symlink），算实际 blake3。绝不全目录扫描乱删文件。

构建 `desired_index: BTreeMap<String, String>` 与操作列表 `ops: Vec<FileOp>`（`FileOp` 按路径排序，确定顺序）：

1. **权威 replay 物化项**（`replay_records` 中每个 envelope 的 `p = record_relative(env.record())`，字节 `b = serde_json::to_vec(env)?`，`d = blake3(b)`；以及 `replay_states` 中每个 state 的 `p = state_path`、同理 `b`/`d`）：
   - 若磁盘 `p` 当前字节 `== b` → `desired_index.insert(p, d)`，记 `Unchanged`（0 操作）；
   - 若磁盘 `p` 不存在或字节 `!= b` → `ops.push(FileOp::WriteFromReplay { path: p, bytes: b, after_digest: d })`，`desired_index.insert(p, d)`，分类计数为「从权威重放补回/恢复（restore_from_replay）」（覆盖缺失 favorite 补回与 playlist-item 被写入 1970 伪造值后按 journal 恢复）；
2. **旧索引中其余路径**（`old_files` 中不在步骤 1 的 `p`）：
   - 若磁盘 `p` 存在（字节 blake3 = `ax`）→ `desired_index.insert(p, ax)`：若 `ax != old_files[p]` 则记 `FileOp::IndexOnly`（不改磁盘文件，只更新索引摘要，归类 `reindex_existing` 并重算计数）+ 计入 unchanged-on-disk；保留这些非 replay 索引文件的字节（LD-06）。
   - 若磁盘 `p` 不存在 → 不放入 `desired_index`，记 `DropDanglingIndex { path: p }`（`removed_index_entries` 计数，即「剔除」磁盘已不存在且 replay 无来源的悬空索引项，如已被外部/旧脚本物理删掉且 journal 无记录的路径）。
3. **索引头部水位**：
   - `desired_head = replay.head()` → `(seq, head_digest)`。因为步骤 1 已把所有 replay 有效 records/states 物化到 `desired_index` 且 `--apply` 会把所有缺失/不一致项写入磁盘并刷盘，所以在该 `seq` 与 `head` 下「全部已提交内容均已物化」是**为真**的，`begin_edit` 的 `checkpoint.head` 校验也要求 `(seq, head)` 必须是 replay 中真实存在的 commit digest / anchor `head_digest`（`replay.head()` 天然满足）。`desired_checkpoint = MirrorCheckpoint { version: 2, seq, head, files: BTreeMap::new(), files_snapshot: <由 desired_index 分桶计算> }`。
   - 若 `serde_json::to_vec(&desired_checkpoint)?` 与当前 `materialized-checkpoint.json` 文件原始字节**完全相同**，且没有任何 `FileOp::WriteFromReplay` → 整个计划为空（`total_changes == 0`），不写任何文件。
4. **不触碰的文件**：不修改 `coverage-checkpoint.json`、不写 `committed.json`/`prepared.json`/receipt、不删 `transactions/`（清理由随后真实 `recover()` 内建 `cleanup_covered` 按既有规则决定）、不删 `checkpoint-chunks/` 里的旧孤儿叶（留给产品 `snapshot::collect` 按双根规则回收，工具只新增缺失叶文件）、不删任何 `echo/records/` 或 `echo/state/` 磁盘文件（**工具 0 删除磁盘业务/状态文件**——只重写回放覆盖文件字节、补写缺失文件、新增内容寻址叶文件、原子替换 `materialized-checkpoint.json`；被剔除的悬空项本来就已不在磁盘上）。这使回滚**完全只需恢复文件字节和删除工具新建文件，无需恢复任何被删业务文件**，大幅简化回滚证明！

#### 8.4 CLI、安全门、dry-run 与真实音乐库保护

命令形式（`cargo run -p echo-core --example repair_maintenance_index -- <ARGS>`）：
- 默认（无参数或 `--help`）：打印用法帮助，退出码 0（`--help`）或 2（无参数，提示必须显式给 `--root`——绝不默认指向 `$HOME/Music/音乐库`）。
- 预览：`repair_maintenance_index --root <LIBRARY_DIR>`（**缺省即 dry-run**，无需 `--dry-run` 标志；也接受显式 `--dry-run` 与 `--apply` 互斥）。
- 执行：`repair_maintenance_index --root <LIBRARY_DIR> --apply [--backup-dir <DIR>] [--allow-real-library]`。
- 回滚：`repair_maintenance_index --rollback <BACKUP_DIR> --root <LIBRARY_DIR>`（不带 `--apply` 只打印将恢复哪些文件及当前是否已处于备份前状态，不修改目标库；加 `--apply` 才实际执行回滚写入）。`--rollback` 与修复计划参数（`--backup-dir`/`--allow-real-library` 之外，与 `--dry-run` 互斥关系同前；`--rollback` 与 `--dry-run` 同时出现时按 dry-run 处理）清晰互斥。
- 安全门顺序（在任何打开写句柄之前）：
  1. 解析 `--root`（`std::fs::canonicalize`，必须是真实存在的目录，且目录下已存在普通文件 `echo/manifest.json` 与 `echo/state/materialized-checkpoint.json`；若不存在立即报错退出，**绝不 `create_dir_all` 目标目录**）。拒绝路径含符号链接歧义指向非预期目录（`canonicalize` 后比较）。
  2. 计算默认真实音乐库保护路径：取 `std::env::home_dir()`/`std::env::var_os("HOME")` 下的 `Music/音乐库`（若存在则 `canonicalize`，否则用词法规范路径），若 `--root` 解析后等于该路径（或与 `$HOME/Music` 下名为音乐库的真实目录相同）且未传 `--allow-real-library` → 立即拒绝（退出码 3）并说明需加 `--allow-real-library`。即使用户传了 `--allow-real-library`，仍必须先有 `--apply` 才写，且仍须通过下一步排他锁。
  3. 读取 `<root>/echo/manifest.json` 校验 `manifest.library_id` 可读。
  4. 锁文件 `<root>/echo/write.lock`：
     - dry-run：`OpenOptions::new().read(true).write(true).create(false).open(lock_path)`；若存在则 `fs2::FileExt::try_lock_exclusive`（失败即报「资料库正被使用，请先退出 Echo」退出非零）；若锁文件尚不存在（`NotFound`）则不创建它，直接继续 dry-run（`create(false)` 保证零创建）。
     - dry-run 锁探测：若 `echo/write.lock` 已存在，用 `create(false)` 打开并 `try_lock_exclusive` 做「无其他写者占用」探测（失败立即报错退出），探测通过后持有该锁完成只读计划计算与打印（期间只读文件并调 `plane.replay_projection(ReadOnly)`——`ReadOnly` 分支只跑只读 `chain`/`replay_for_read` 不取写锁，不存在 flock 自锁），结束释放；若 `write.lock` 不存在则直接只读执行，**不创建该文件**。
     - **`--apply` 与 `--rollback` 的固定串行锁时序**（`RootControlPlane::recover` 会经 `acquire_write` 对 `echo/write.lock` 调 `try_lock_exclusive`；`flock` 与 open file description 绑定，同进程另一 fd 再申请排他锁会失败而不重入，因此自管锁与 `RootControlPlane` 调用必须分时串行，绝不同时持有）：
       1. **写入/回滚执行段（持自管锁）**：用 `create(true)` 打开 `echo/write.lock` 并 `try_lock_exclusive` 持有 `lock_guard`（拿不到立即报错退出，不无限等待；回滚场景允许带 10 秒超时、每 50ms 重试一次的轮询获取）。在此锁内执行计划生成/读取、`--apply` 的库外备份与校验、全部业务文件与叶分片原子写入刷盘、`materialized-checkpoint.json` 原子替换（或 `--rollback` 的备份恢复写入）。完成后**显式 `drop(lock_guard)` 释放自管锁**。
       2. **验收段（释放自管锁后，交由 `RootControlPlane` 自己加锁）**：立即调用 `plane.recover(root_id)`，由 `RootControlPlane` 自己在 `write.lock` 上排他加锁执行严格审计与收尾。`--apply` 验收断言 `recover()` 返回 `Ok`、`head()` 等于 `head_before`、`coverage-checkpoint.json` 字节未变，且重新读回展开的 `files` 与 `desired_index` 逐键相等、每个目标路径磁盘 blake3 等于索引值。`--rollback` 的验收断言是「目标库各文件与 `materialized-checkpoint.json` 字节逐字节等于运行前快照」，**不对原本就损坏的库在回滚后断言 `recover()` 返回 Ok**。
       3. **自动回滚触发**：步骤 2 写失败或 `--apply` 验收失败时进入回滚：重新获取 `write.lock`（10 秒超时轮询）→ 执行备份恢复（恢复前检查目标当前字节摘要，遇外部并发改动则中止覆盖并报错并保留备份）→ 释放自管锁 → 做上述「字节等于运行前快照」校验。若发现外部并发写者推进了提交链（`head` 改变或出现非工具写入），**不回滚覆盖外部新事实**，返回非零并保留备份与现场路径。

#### 8.5 备份、写前日志（WAL）与回滚策略（精确可证）

备份目录位置：默认放在 `<root>` 的**父目录之外或用户指定 `--backup-dir`**——为避免备份文件出现在资料库目录树内被同步/扫描，规则：默认 `<root 的 canonical 父目录>/echo-maintenance-repair-backup-<yyyymmddThhmmssZ>-<short-uuid>/`（位于资料库目录**外面**），或显式 `--backup-dir <PATH>`（要求解析后**不以 `<root>` 为前缀**，否则拒绝，防止备份写进库里）。目录创建用 `create_dir`（不存在才创建），文件权限默认用户私有。

备份内容（在 `--apply` 动目标库任何字节之前完成并刷盘）：
- 复制 `<root>/echo/state/materialized-checkpoint.json` 到 `backup/control/materialized-checkpoint.json`（读字节 → 写临时文件 → `sync_all` → rename → 父目录 `sync_all`），记录其原始 blake3。
- 复制 `old_checkpoint.files_snapshot` 引用的**全部索引叶分片**到 `backup/chunks/<digest>.json`（逐个校验内容 blake3 == `<digest>`），记录每个叶文件名与 digest 清单（回滚时若某原引用叶已被外部删除则从备份恢复回去——工具本身不删叶，这步是兜底幂等保护）。
- 对计划中每个 `WriteFromReplay` 且**写前磁盘已存在**的路径 `p`：复制其原始磁盘字节到 `backup/files/<序号>.bin`（保持任意扩展名安全），记录 `rel_path = p`、`before_digest = blake3(orig_bytes)`、`after_digest = planned_after_digest`。
- 对计划中 `WriteFromReplay` 且**写前磁盘不存在**的路径 `p`：在清单中标记 `existed_before = false`（回滚时删除该路径文件）。
- 写 `backup/manifest.json`（结构含 `version: 1`、`library_root_canonical: String`、`created_unix_ms`、`head_before: (u64, String)`、`checkpoint_before_digest: String`、`files_before: BTreeMap<String, String>`（记录每个被触碰路径的存在性+摘要）、`chunks: BTreeMap<String, String>`、`ops: Vec<BackupEntry>`，每个 entry 含 `{ rel_path, existed_before, backup_file: Option<String>, before_digest: Option<String>, after_digest: String }`）→ `sync_all` → 父目录 `sync_all`。
- **验证备份完整性后才允许进入写阶段**：逐条读回 `backup/` 中每个备份文件核对 blake3 == `before_digest`（或对应叶 digest），全部通过才写 `backup/ready` 标记文件并 `sync_all`。

应用阶段（每步原子写临时文件 + `file.sync_all()` + `rename` + 父目录 `sync_all()`；临时文件名 `<file>.repair-<uuid>.tmp` 放目标同目录，失败清理临时文件）：
1. 依次执行 `ops`（先补写/恢复 `WriteFromReplay` 文件，再按需写新叶分片 `create_new` 并刷盘与父目录刷盘，**最后原子替换 `materialized-checkpoint.json`**）；每完成一步把进度以原子重写方式记入 `backup/journal.json`（`applied_steps: Vec<String>`），失败立即进入自动回滚。
2. 所有写步骤完成后（此刻 example 释放 `write.lock`），调用 `plane.recover(root_id)` 严格验收，并核对：
   - `recover()` 返回 `Ok`；
   - `recover()` 后 `LibraryReplay` 的链头 `head()` 若 `commits` 无变化则等于 `head_before`（`recover()` 正常情况下物化不改变链头；若 `recover()` 因 `cleanup_covered` 清理了已覆盖 marker，`head()` 依然不变——`head()` 来自 checkpoint/最后 commit digest，不变）→ 断言 `after_replay_head == head_before`；
   - `coverage-checkpoint.json` 原始字节 blake3 与运行前一致；
   - 重新加载 `materialized-checkpoint.json` 展开 `files` 与磁盘实际路径逐一核对 blake3 相等。
   以上任一断言失败 → 触发自动回滚并返回非零退出码。

自动回滚与 `--rollback`（同一个函数 `rollback_from_backup(backup_dir, expected_root) -> Result<RollbackReport, Error>`）：
1. 校验 `backup/manifest.json` 中 `library_root_canonical` 与目标库 canonical 路径一致（防把 A 库备份套到 B 库！），校验 `ready` 标记存在（若 `ready` 不存在说明备份本身没完成，目标库未开始写入，直接报「备份未完成，目标未修改」）。
2. 先恢复所有 `existed_before == true` 的非 checkpoint 业务/state 文件：从 `backup/files/...` 读字节核对 `before_digest`，写临时文件 + fsync + rename 到原 `rel_path` + 父目录 fsync（幂等：若目标当前字节已等于 `before_digest` 则跳过写入）。
3. 再恢复 `backup/chunks/` 中原引用叶分片到 `echo/state/checkpoint-chunks/<digest>.json`（若已存在且字节匹配则跳过；若不存在则原子写回并 fsync——只恢复/新增，不删其他叶）。
4. 处理本次新建的文件（`existed_before == false`）：若磁盘存在该路径且其当前 blake3 == `entry.after_digest`（证明还是工具写的字节，未被第三方改动）→ `remove_file` + 父目录 fsync；若当前字节既不等于 `after_digest` 也不是 `before`（被第三方改过）→ **拒绝盲删**，记录为回滚冲突错误保留现场。最后清理可能成为空的、由工具创建的目录？保守**不删目录**（空目录不影响恢复与索引），避免误删。
5. **最后**恢复原始 `materialized-checkpoint.json`（覆盖回原始备份字节 + fsync + rename + 父目录刷盘）——确保「新索引」绝不会与「旧文件字节」混配；即使回滚在中途再被打断，`materialized-checkpoint.json` 还是旧索引，而再次运行 `--rollback` 会按幂等规则把其余文件恢复成 `before_digest`（已恢复字节相同的自动跳过）后最终恢复 checkpoint。
6. 回滚最终验证：逐个检查 `manifest.ops` 中 `existed_before == true` 的路径当前 blake3 == `before_digest`，`existed_before == false` 的路径（无冲突时）不存在，且原始 `materialized-checkpoint.json` 字节 blake3 == `checkpoint_before_digest` → 全部成立才返回 `Ok`；任一不成立返回非零并打印 backup 路径供人工处理（不静默吞错）。

**幂等性保证（`PLL-R09-S06`）**：
- 第一次 `--apply` 修复后，`desired_index` 所有键在磁盘字节与 `desired_index` 值完全一致，`desired_checkpoint` 由纯函数（`BTreeMap` 有序遍历分桶、`serde_json::to_vec` 紧凑编码）确定生成，再次运行 planner 时步骤 1 全命中「磁盘字节 == 期望字节」→ `Unchanged`，步骤 2 无旧索引残余差异，`desired_checkpoint` 序列化字节与磁盘现 `materialized-checkpoint.json` **逐字节相等** → 空计划（0 个写文件操作）→ 直接返回成功，连备份目录都不创建（在 dry-run 与空 `--apply` 下都不创建备份目录）。

#### 8.6 修复工具的测试挂载（保证场景 evidence 进入 `cargo test -p echo-core --all-features` 默认测试集）

为什么不把测试只写在 example 的 `#[cfg(test)]` 里：普通 `cargo test -p echo-core --all-features` 默认不执行 examples 的测试，且 `check-scenario-evidence.mjs` 用 `cargo test -p echo-core -- --list` 校验 `rust` evidence 目标存在。因此采用 `main.rs` + `tool.rs` 分离并通过 `#[path]` 挂载进集成测试的方式：
- `examples/repair_maintenance_index/main.rs` 只含 `mod tool; fn main() { tool::run_cli_from_env(); }`（测试不 `#[path]` 引入它，因此不存在未调用的 `main` 触发 `dead_code`）。
- `examples/repair_maintenance_index/tool.rs` 自包含、不声明任何子模块、单文件 ≤900 行；所有 Core 类型用 `use echo_core::...` 外部 crate 绝对路径导入（在 example 与 integration test 中 `echo_core` 都是外部 crate 名），**不写 `use crate::...`**（避免被 `#[path]` 引入时 `crate` 指向测试 crate 根导致编译失败）。所有暴露给测试调用的函数为 `pub` 且全部被正常 CLI 路径或测试路径调用；故障注入通过 `RepairOptions.fault_inject: Option<RepairFaultPoint>` 字段在正常执行分支中判断（非常驻死代码），不依赖 `env::set_var` 后门。
- `tests/repair_maintenance_index_example.rs`（集成测试目标，属于 `cargo test -p echo-core --all-features` 默认目标）首行写 `#[path = "../examples/repair_maintenance_index/tool.rs"] mod repair_tool;`，在临时目录上调用 `repair_tool::...` 执行：
  - 用 `tempfile::tempdir()` + `RootRegistry`/`RootControlPlane` 建真实资料库（写 manifest、commit favorite/playlist-item/tombstone），再用测试辅助直接 `fs::remove_file` 删 favorite、原地写 `added_at=1000`、改 `materialized-checkpoint.json` 造悬空索引项；
  - 断言破坏前 `recover()` Ok、破坏后 `recover()` Err（复现真实故障）；
  - 跑 dry-run → 断言 `recover()` 仍 Err 且目录内文件列表、每个文件字节与 mtime 不变、原本无 `write.lock` 时也不新建；
  - 跑 `--apply` → 断言 `recover()` Ok、`head` 与 `coverage-checkpoint.json` 字节不变、missing favorite 已补回、`added_at=1000` 已恢复为 journal 规范值、悬空索引项剔除、非 replay 磁盘现存文件字节未动且索引摘要重算正确；
  - 连续两次 `--apply` → 第二次 `planned_changes == 0` 且 `materialized-checkpoint.json` 字节不变；
  - 注入写中途失败 / `recover` 验收失败（通过 `RepairOptions.fault_inject` 传入）→ 断言自动回滚后目标库字节与运行前快照 100% 相等；再测 `--rollback` 连续两次幂等；另断言 `MirrorCheckpoint` 与真实 `RootControlPlane` 生成的 `materialized-checkpoint.json` round-trip 字节完全相等、example 本地 fold 路径与产品物化路径一致。
- 注意 §8 规范「测试文件使用临时目录和固定样本，不依赖开发机绝对路径、真实音乐库」：测试全部用 `tempfile` 临时目录；真实音乐库保护路径在内部函数参数中通过 `home_dir_override: Option<&Path>` 注入，**不在并行测试里修改进程全局 `env::set_var("HOME")`**，保证跨平台确定性。

### D9 规格追溯（三方对账）与新增 Scenario ID 映射

本 change 两个 delta 全部是 `## ADDED Requirements`（不改动既有 Requirement 顺序与 Scenario 顺序），同步到主规格后追加在原末尾：

- `library-durability` 原 18 个 Requirement（末项 `LD-R18`）→ 新增追加为 R19–R22：
  - R19 `LD-16 自动维护写入的目录权威提交与索引一致性`：`LD-R19-S01`..`LD-R19-S09`（9 个 Scenario）
  - R20 `LD-17 墓碑与被压制记录的覆盖快照一致性`：`LD-R20-S01`..`LD-R20-S06`（6 个）
  - R21 `LD-18 Pending 与处置成对回收且不破坏历史分配证据`：`LD-R21-S01`..`LD-R21-S06`（6 个）
  - R22 `LD-19 Checkpoint 分片孤儿回收复用双根引用图单一实现`：`LD-R22-S01`..`LD-R22-S06`（6 个）
- `portable-library-layout` 原 7 个 Requirement（末项 `PLL-R07`）→ 新增追加为 R08–R09：
  - R08 `维护不得删除显式未收藏状态或伪造成员加入时间`：`PLL-R08-S01`..`PLL-R08-S05`（5 个）
  - R09 `维护移除与一次性索引修复不破坏对象接续和严格恢复`：`PLL-R09-S01`..`PLL-R09-S06`（6 个）
- 合计新增 **6 个 Requirement / 38 个 Scenario**。若 apply 期间主规格在这两个目录末尾又合入了其他新需求，派生 `R<NN>` 会变——因此 **apply 时以 `scripts/verify/spec-scenarios.mjs` 在 delta 同步进 `openspec/specs/` 后实际派生的 ID 为准**，并通过 `node scripts/verify/spec-scenarios.mjs --check` 确认旧 ID 集合一个未变。

每个新 Scenario 的登记落点（全部在 `scripts/verify` 恢复之后执行）：
1. `docs/traceability.md` 在 `## library-durability` 与 `## portable-library-layout` 两节末尾表格追加对应行：`| <ID> | <Requirement 标题> | <Scenario 标题> | <本 change 任务号> | Core 或 Core/Desktop | \`pnpm verify:scenario -- <ID>\` |`，并更新文件头部「当前基线」中的 Requirement/Scenario 总数（用脚本派生总数核对）。
2. `scripts/verify/scenario-commands.mjs` 的 `SCENARIOS` 中为每个新 ID 添加 `{ command: CORE_ALL, evidence: [rust("<真实 test 全名>"), ...] }`（`CORE_ALL` = `"cargo test -p echo-core --all-features"`；若某条 evidence 是纯 `echo-desktop` 测试则用 `DESK_ALL`，不混用单一 `-p` 包命令列表以外的 evidence 目标——`check-scenario-evidence.mjs` 会按 `cargo test -p ... -- --list` 校验 target 真实存在）。涉及 `tests/arch.rs` 或治理本身的行为测试用真实 `rust("...")` 测试函数名作 evidence（不要用未注册的 `scripts/verify/checks/*.mjs` 路径，避免触发 `engineering-governance` 对自包含脚本注入证明的要求）。
3. 运行 `node scripts/verify/gen-scenario-manifests.mjs` 重新生成 `scripts/verify/manifest.json`（不要手改生成文件），再运行：
   - `node scripts/verify/reconcile-scenarios.mjs`
   - `node scripts/verify/check-scenario-evidence.mjs`
   - `node scripts/verify/validate-scenario-commands.mjs`
   - `pnpm verify:scenario -- <新ID>`（抽样或全量执行登记场景命令，确认 evidence 在测试输出 `test <name> ... ok` 中被观测到）。
4. P6 死接口删除不新增 capability Requirement（它不是用户可见行为需求，而是 `engineering-governance`「代码变更的规格复核与残留清理」已覆盖的残留清理义务）；其 `LD-R22-S05` 验收 evidence 使用 `tests/arch.rs` 或集成测试中的真实 `rust("...")` 测试函数名（在测试里读取源树断言被删文件不存在、`mod.rs` 无残留导出；测试文件允许 `std::fs`）。Tauri/bridge 删除同时由 `cargo test -p echo-desktop --all-features`、`cargo test -p echo-app --all-features`（`apps/desktop/src-tauri` 的 package 名已核实为 `echo-app`，属 workspace 成员）、`cargo clippy -p echo-app --all-targets --all-features -- -D warnings` 与 `pnpm --filter @echo/desktop typecheck` 覆盖。

> 备注：下面 tasks 的验证命令除用户明确列出的 `cargo fmt --all --check`、`cargo clippy -p echo-core --all-targets --all-features -- -D warnings`、`cargo test -p echo-core --all-features`、`cargo test -p echo-core --all-features --test arch`、`pnpm verify:governance`、`openspec validate --all --strict` 外，额外给出经仓库确认的 `cargo run -p echo-desktop --bin echo-generate-ipc`、`pnpm --filter @echo/desktop typecheck/lint/test/build` 与针对性测试命令。

### D10 适用代码规范映射（§ 条款 → 门禁与可执行命令）

| 规范条款 | 本 change 落点 | 自动门禁 / 可执行命令 |
|---|---|---|
| CODE_STANDARDS §2.1（文件 ≤1000 行、目标 ≤500 行、单一职责；trait ≤6 方法） | 新建 `durability/removal.rs`、`control_plane/maintenance.rs` 承载移除与 Port 实现；`maintenance.rs` 保持精简；`MaintenanceCleanupPort` 仅 2 方法；不给 `LibraryDurabilityPort`(6)/`ControlPlanePort`(15) 加方法 | `node scripts/verify/check-scale.mjs`（`pnpm verify:governance` 内含）+ 维护文件行数核对 + `cargo clippy -p echo-core --all-targets --all-features -- -D warnings` |
| §3.1–§3.2（分层、依赖向内、Domain 不碰 FS、接口按能力拆分） | Domain `cleanup/`、`diagnostics/` 去 `std::fs`；Application 只用 Port；Infrastructure 实现 `MaintenanceCleanupPort` | `cargo test -p echo-core --all-features --test arch`（含新增 Domain FS 禁用守卫及注入自证测试） |
| §3.3（Ports and Adapters、Command、Unit of Work、目录提交优先） | `LibraryBatch` + `commit_then_project` + SQLite 水位同事务追赶 | `cargo test -p echo-core --all-features durability` + `cargo test -p echo-core --all-features maintenance` + 集成测试 |
| §4.1–§4.2（fmt、Clippy、类型化错误、运行路径无 `unwrap`/panic） | 全部错误走 `crate::error::Error`（`thiserror`/既有 `Error::conflict`/`Error::io`/`saved_pending_*`）；无 `unwrap` | `cargo fmt --all --check`、`cargo clippy -p echo-core --all-targets --all-features -- -D warnings`、`cargo clippy -p echo-desktop --all-targets --all-features -- -D warnings`、`node scripts/verify/check-lint-inheritance.mjs` |
| §5 / LD-01 / LD-02 / LD-06 / LD-13 / LD-14 | 先目录提交后 SQLite 投影；`LibrarySavedPending` 保留 operation_id；目录唯一事实来源；严格恢复只在启动/显式恢复/维护破坏性 GC 前置门执行，诊断与 planner 用 `replay_projection(ReadOnly)` | `cargo test -p echo-core --all-features --lib domain::library::durability` 与 `infrastructure::filesystem::durability` 与 `application::maintenance` |
| §8（测试与交付门槛） | 复现 P1–P5 与崩溃矩阵、TOCTOU、回滚、幂等的确定性测试；临时目录固定样本；报告 `records_quality` 断言 | `cargo test -p echo-core --all-features`、`cargo test -p echo-core --example repair_maintenance_index`、`cargo test -p echo-core --all-features --test checkpoint_orphan_cleanup_integration --test pending_cleanup_integration --test records_maintenance_integration`、`cargo test -p echo-desktop --all-features maintenance` |
| §9 / `engineering-governance`（残留清理、生成物漂移、场景三方一致、规模棘轮） | D7 全量删除清单；`ipc-types.generated.ts` 用生成器更新；`docs/traceability.md`/`scenario-commands.mjs`/`manifest.json` 三方同步 | `cargo run -p echo-desktop --bin echo-generate-ipc` + 漂移测试、`pnpm verify:governance`、`openspec validate --all --strict`、`pnpm --filter @echo/desktop typecheck` / `lint` / `build` |

关于「维护破坏性 GC 前调用 `recover()`」与 LD-13 的关系说明：LD-13 限制的是**同步周期与高频状态上报**不得触发严格恢复，明确「严格恢复仍由启动与显式恢复承担」。维护周期（默认 1 小时一次的后台清理，且执行的是不可逆文件/分片删除）在开始破坏性阶段前执行一次完整字节审计，是对 LD-06「不完整资料不得被静默破坏」的必要前置证明，不属于同步周期或状态上报路径；planner 与诊断本身用 `replay_projection(ReadOnly)`，不反复调用 `recover()`。如希望进一步降低维护成本，可只在 `collect_checkpoint_orphans` 内部与 `run_maintenance` 进入破坏性阶段时各确认一次——本设计定为：外层 `run_maintenance` 前置一次 `recover()`，`collect_checkpoint_orphans` 内部写锁内也做一次 `begin_edit`（因其必须在排他写锁内自证索引可用，无法信任锁外旧结果），两次都只在维护周期发生，注释中写明原因。

## 兼容性与迁移影响汇总（供接口/SQLite/协议审查）

- **Core 公共 API**：
  - `LibraryBatch` 增字段（`new` 不变，空字段不序列化）；`valid_digest` 若提为 `pub` 属于纯函数放宽可见性（也可以保持 `pub(crate)` 让 `removal.rs` 同 crate 调用——`removal.rs` 与 `durability.rs` 同 crate，`pub(crate) fn valid_digest` 已可被 crate 内任何模块调用！**无需把 `valid_digest` 提为 `pub`**，维持最小公开接口）。同理 `RecordRemoval`/`StateRemoval` 因 `LibraryBatch`（`pub`）的 `pub` 字段类型必须 `pub`（公开 struct 的 pub 字段不能是私有类型，`E0446`/`private_interfaces` lint 会拒绝），需要 `pub` 并带 rustdoc；`RecordRemoval`/`StateRemoval` 是协议公开类型，合理公开。
  - `MaintenanceService::new`/`with_sync_state` 参数从 `&Path` 改为 `(root: LibraryRootId, control, cleanup_port, projection, ...)` 属 **BREAKING 内部 Rust API**：全仓消费者只有 `maintenance_worker.rs` 与 `maintenance.rs` 自身及 3 个集成测试，一并迁移，不留旧构造器双轨（避免双套入口）。
  - `OrphanedRecord.record_path` 从 `PathBuf` 改 `String`（相对路径）——仅 `OrphanDetector` 与维护报告内部使用（`maintenance_diagnostics.rs` 用 `OrphanedRecord` 的代码随 D7 一并删除），无外部消费者。
- **Tauri command / event**：删除 `maintenance_diagnostics` command，无新增 command/event；其余 command 参数、返回值与事件名不变。无 IPC DTO 新增。
- **SQLite schema / 迁移 / 事务边界**：无 schema 变更、无新 migration；改动仅在现有 `project_commits_in_transaction` / `project_verified_suffix` / `project_verified_commit_with_dependency_retry` 的既有写事务内增加 `DELETE FROM library_recovery_records` 语句。事务边界仍与水位更新同一事务，不跨 `.await` 持锁（SQLite 写入均经 `self.writer.run` 同步闭包，维护 worker 本身在专用 OS 线程运行非 tokio async——符合 §4.3 不跨 await 持文件句柄/事务锁；`MaintenanceWorker` 是 `std::thread` 同步线程，维护在其线程内同步执行文件 IO 是既有架构，不在 async 任务里做阻塞 IO）。批量上限 200 个 removal/批避免单事务过大。
- **远端 JSON / 同步协议**：远端协议不读取 `LibraryBatch`（LAN 同步传 `MutationCandidate`/事件而非直接传 `LibraryBatch` 给对端物化；`LibraryBatch` 是目录本地 redo 协议）。核对确认：`LibraryBatch` 仅用于本机 `echo/transactions` 与 `echo/state/operations` receipts；`publish_receipts` 把 receipt 写在本地 `echo/state/operations/` 供本机恢复验证，receipt 属于本机目录恢复凭据（spec `同步忽略临时目录` 说网络不传输目录私有事务/恢复凭据）。因此 `LibraryBatch.removals` 不进入任何网络 payload，无远端版本协商问题。但**本机 `echo/state/operations/` receipt 含 removals**：本机重放已提交 receipt 时 `LibraryBatch` 正常解析；receipt 的 `LibraryCommit` JSON 只在非空 removals 时多出这两个字段，digest 按同一 batch 计算，自洽。
- **UUID / 哈希 / 路径 / 墓碑语义**：
  - 不重新生成任何对象 UUID 或 `LibraryId`；维护 `operation_id` 由内容确定性哈希派生，是新的维护操作 ID，绝不复用用户编辑的 `operation_id`（不会与用户操作冲突，且相同维护计划重试复用自身 ID）。
  - 记录路径派生单源化到 Domain 纯函数，Infrastructure `original_relative`/`record_relative`/`state_path` 委托它，保证字节级不变。
  - 墓碑语义：产品维护可退休**已被所有相关设备同步确认且超过保留窗口**的 typed 路径 tombstone（保留 `SyncStateVerifier` 原语义，未放宽删除资格）；被 tombstone 压制的 live 记录文件只有在其路径与摘要匹配时才能被移除且墓碑保留；`Contents::merge` 不再让后到非墓碑覆盖墓碑。legacy 无类型路径 tombstone 与未索引历史记录一律不删。
  - 注意一个用户可感知语义取舍（明确写出供确认/已知）：LD-17 允许维护在 30 天 + 设备同步证明后退休 tombstone（沿用此前已合入分支的 `TombstoneCleaner` 策略意图，只是改为安全执行）；`portable.rs` 的 `TombstoneRecord` rustdoc 写着「Tombstones are never removed」是早期理想表述，与既有 `TombstoneCleaner`/`ControlPlanePort::delete_tombstone`（`control_plane.rs:725` 本来就有 `delete_tombstone` 方法用于移除 tombstone）并存。为避免规格冲突，`portable-library-layout` 既有场景 `取消收藏不留下悬空记录` 允许「false 状态或合法类型化墓碑」，且本 change 在 `LD-17` 明确规定墓碑只有满足保留期+全部设备同步确认才退休，退休墓碑后新设备不再收到该墓碑（离线超过 30 天且期间未同步的新设备若随后携旧 `is_favorite:true` 上线，理论上仍可能冲突——`SyncStateVerifier` 检查的是「当前已知未吊销设备」，`portable-library-layout` 墓碑优先规则在新 tombstone 不存在时按版本 `(hlc, revision)` 规则裁决）。**为进一步降低墓碑复活风险，设计把默认自动墓碑物理退休收紧还是保持 30 天？** 权衡：用户 scope 4 明确要求「tombstone / pending 清理同样必须保证索引一致」，并未要求取消 tombstone 保留策略；保持现有 `SyncStateVerifier` 30 天策略（不扩大删除条件）是尊重既有批准范围的保守做法，同时在 Risks 中明确记录「墓碑退休依赖当前已知设备列表；新接入/长期未上线设备携带旧值的风险由既有同步冲突/LWW 规则处理，`SyncStateVerifier` 资格本身本 change 不放宽也不扩大」。`TombstoneRecord` rustdoc 中 "never removed" 一句同步修正为说明「除非经维护按全设备确认与保留窗口显式退休」，保持代码注释与规格一致（§2 注释解释约束、AGENT.md 一致性）。
- **长期后台任务**：沿用已有 `MaintenanceWorker` 线程（本 change 不新增后台线程），停止与退出清理沿用 `Drop`/`shutdown.rs` 既有 `stop()`（`shutdown.rs:77` 已接入）；`MaintenanceWorker::start` 失败映射与 `app.manage` 生命周期不变。
- **新依赖**：不新增任何 `Cargo.toml` 依赖（`blake3`、`serde_json`、`uuid`、`fs2` 已是正式依赖；`tempfile` 已是 dev-dependency；`filetime` 保留在 `[dev-dependencies]` 供仍使用 mtime 保留窗口的 tombstone 测试使用，pending/checkpoint 测试不再使用 `filetime` 设置 mtime）。

## Risks / Trade-offs

- [Risk] `LibraryBatch` 增字段破坏旧二进制读取未压缩的新 journal 提交 → Mitigation：空字段 `skip_serializing_if` 保证无移除批次完全向后可读；含 removals 的提交在旧二进制因 `deny_unknown_fields` 失败关闭（不会静默忽略删除），符合 LD-09 旧客户端不得写入新协议目录的意图；`format_version` 不变避免触发 v5/v6 receipt/object-store 格式意外升级。权衡：旧版本客户端打开一个含未压缩 removals 提交的库会拒绝而非忽略删除——这是安全特性而非缺陷，在 `design` 与迁移说明中明示。
- [Risk] `Contents::merge` 改为 tombstone sticky 后，与「重放 commits 逐个 `retained::save`」在 PlayStats `by_device` 合并上仍存在理论差异 → Mitigation：本 change 不改 PlayStats fold 零拷贝结构；已核实 planner 写累计 `by_device` 桶，正常路径 `insert` 覆盖等价；在 `LD-17` 测试专门覆盖本 change 修改的「tombstone vs 非墓碑」与 removals fold，不宣称修复所有历史 fold 差异。若 apply 时发现 `Contents::merge` 需要支持 `extra` 与 `removals` 同时 fold 导致函数超过 60 行，按 §2.1 拆成 `fold_replay_*` 小函数。
- [Risk] `begin_edit` 在 `checkpoint.seq < anchor_seq` 分支清理 `files` 中不在 `image` 路径集的项，若 `image` 解码不完整会误删索引项 → Mitigation：`checkpoint::load` 在构造 `image` 前已完成 anchor 内容摘要与全部 `snapshot::verify` 叶分片字节校验（或命中 cache 时也执行 `snapshot::verify`），且 `LibraryCheckpoint` 完整性由 `image.validate_contents()` 把关；清理只发生在 `files` 已跟踪路径且全部成功刷盘后 `write_checkpoint`，失败进入 `LibrarySavedPendingRecovery` 由重放恢复。测试覆盖「coverage 领先且含移除项 + 含未索引 legacy 磁盘文件」场景，验证 legacy 文件不动。
- [Risk] 孤儿分片 `snapshot::collect` 对未知文件报错导致 `checkpoint_cleanup` 每轮失败（例如其他工具往 `checkpoint-chunks/` 写了非 `.json` 文件）→ Mitigation：这本来就是 `snapshot::collect` 在 `compact` 中的既有安全策略（遇未知证据保留并失败），行为一致优于「两套规则一松一紧」；`MaintenanceService` 将其作为显式阶段错误报告/返回（非静默吞掉），并在 `docs/maintenance.md` 说明 `checkpoint-chunks/` 只允许内容寻址 `.json` 与临时 `.tmp-` 文件，未知文件需用户/运维确认后移出，维护绝不自动删未知证据。
- [Risk] 成对 pending 回收因严格的 `namespace` 相等 + `Receipt`/`SyncLedger` 同 namespace 要求而极少触发，达不到清理全部 6374 个 pending 的直观预期 → Mitigation：这是**有意的安全取舍**（LD-06/LD-07 优先于省空间）；本库大部分 pending 若为无类型键或缺独立证明，保持保留并计数报告。用户已有 `auto_cleanup_timeout_pending = false` 默认关闭，绝不自动清理这些文件；将来若同步协议提供经过证明的安全压缩凭据（如已确认水位覆盖 + 对账完成），另开 change 扩展资格规则，本 change 不放宽。文档明确说明「pending 诊断主要价值是可见性，不是承诺自动删光」。
- [Risk] 一次性 example 自带 `MirrorCheckpoint`/`MirrorSnapshot` 镜像结构，未来 `Checkpoint`/`Snapshot` 字段变化后 example 镜像过期 → Mitigation：两个结构自 v2 起稳定；example 测试用**真实 `RootControlPlane` 生成的 `materialized-checkpoint.json`** 读取成 `MirrorCheckpoint` 再序列化断言与原始字节完全相等（round-trip 测试），并端到端跑真实 `plane.recover()` 验收，镜像一旦漂移测试立即红。且用户明确一次性工具不要求兼容旧损坏格式，未来协议变更时本工具已完成历史使命可删除（tasks 注明工具可在真实库修复完成后于后续清理 change 移除或保留为受测 example）。
- [Risk] example 写阶段与最终 `plane.recover()` 之间释放锁的微小窗口有并发写者进入 → Mitigation：前置要求关闭 Echo（`write.lock` `try_lock_exclusive` 抢占证明无运行中实例持有），写阶段持有 flock，验收交给 `RootControlPlane` 自身在 `write.lock` 内完成；验收同时核对 `head_before` 未变与磁盘目标字节未变，若发现外部并发推进导致校验不符，**不回滚覆盖外部新事实**（检查当前文件摘要仍等于工具写入的 `after_digest` 才回滚/恢复，否则中止并保留备份报告冲突），把风险转为显式失败而非破坏并发数据。
- [Risk] `MaintenanceReport` 字段调整（去掉 `records_optimization`/`playlist_timestamp_repairs`，新增 `records_quality`）导致旧 `cleanup-reports/*.json` 读回时字段含义变化 → Mitigation：`MaintenanceLogger::latest_report` 只被维护测试与报告读取使用，非权威业务数据源；新字段全为 `Option` + `#[serde(default)]`，旧文件可读（旧字段忽略、新字段 `None`），并在文档说明旧报告格式字段替换。
- [Risk] `scripts/verify` 在 `5d271764` 被删，若 apply 执行者忘了先恢复直接跑 `pnpm verify:governance` 会报 `MODULE_NOT_FOUND` → Mitigation：把它列为 tasks 的 **第 1 组阻塞前置任务**（带明确 `test -f scripts/verify/ci-governance.mjs` 与 `git diff --exit-code origin/main -- scripts/verify` 验证命令），并在 D1/proposal/tasks 三处重复标明。

## Migration Plan

1. **阶段 0（分支与门禁准备，代码实现前）**：
   - 拆出 `fa46ab23`、`f3c99d4b`、`9f88e238` 到独立 player 分支/issue/PR；存储提交保留在重整后的存储基线分支；从 `origin/main` 恢复 `scripts/` 被删跟踪资产，移除 `cleanup-operations.sh`/`investigate-checkpoints.sh` 两个无消费者的危险临时脚本。
   - 复核 `AGENT.md` 要求的「先同步 delta、归档后再提 PR」流程，确认 #222（关联 #221）为本修复 issue。
2. **阶段 1（协议与分层实现，新代码上线前不触碰用户真实库）**：按 `tasks.md` 顺序实现 Domain 移除协议与纯 planner → Infrastructure 物化/索引/`Contents::merge`/SQLite 投影/`snapshot::collect` 双根 GC → Application `MaintenanceService` 与 Port → desktop/worker 装配与 P6 死接口删除 → 一次性 example。每组完成任务时跑对应的 `cargo test` / `arch` / `clippy` / `fmt`。
3. **阶段 2（已损坏真实音乐库的离线一次性修复，产品代码验收通过后执行）**：
   - 用户完全退出 Echo（关闭所有实例，确认无后台进程占用 `<library>/echo/write.lock`），**不要**先用新版或旧版应用强行打开。
   - 对真实库路径先跑 dry-run（只读）核对计划计数是否合理（补回 favorite 数、恢复 playlist-item 数、剔除悬空索引数），确认备份目标磁盘空间充足：
     `cargo run -p echo-core --example repair_maintenance_index -- --root "<真实音乐库路径>"`
   - 加 `--apply --allow-real-library`（真实路径在 `$HOME/Music/音乐库` 时需要显式 `--allow-real-library`）执行修复并自动验收；保存输出中的备份目录路径与报告。
     `cargo run -p echo-core --example repair_maintenance_index -- --root "<真实音乐库路径>" --apply --allow-real-library`
   - 若工具报告已自动回滚，检查其输出确认目标已回到修复前字节；排查原因后重试或手工用 `--rollback <备份目录>`。
   - 修复成功后才启动带本修复构建的 Echo：启动 `run_recovery` 严格恢复应通过；维护首次运行只会执行安全的双根分片 GC、符合条件的 typed tombstone 退休、只读 pending 诊断（默认不删 pending）与只读 records_quality 审计。真实库修复结果验证属于人工/运维执行步骤，自动化测试用临时夹具复现同等损坏形态验证，不把未在真实库执行的结果写成已验证。
4. **阶段 3（规格同步、三方对账与归档后 PR）**：
   - 同步两个 delta spec 到 `openspec/specs/library-durability/spec.md` 与 `openspec/specs/portable-library-layout/spec.md`（追加位置保证旧 ID 不变，用 `spec-scenarios.mjs --check` 复核），更新 `docs/traceability.md`、`scripts/verify/scenario-commands.mjs`、生成 `manifest.json` 并通过场景三方对账与 `run-scenario` 证据检查。
   - 跑全套门禁（见 tasks 最终验证组）后，用 `openspec archive fix-maintenance-index-corruption` 归档本 change，再创建关联 #222（引用 #221）的 PR。这些归档/PR 动作在 `tasks.md` 的 `## Workflow follow-up` 中以普通 bullet 列出（遵循 apply 追踪规范）。
