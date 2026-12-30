# Spec Delta

## ADDED Requirements

### Requirement: LD-16 自动维护写入的目录权威提交与索引一致性

自动维护对受管记录文件或目录持久状态文件的一切物理删除或退休 MUST 作为目录提交批次的一部分先提交音乐库目录，由 durable 层在同一材料化边界内同步更新磁盘与物化索引（materialized checkpoint 的 files 映射及其分片），并在目录项刷盘后发布材料化检查点；MUST NOT 绕过目录提交直接调用文件系统删除或原地改写被索引文件。提交前 MUST 校验目标摘要前置条件与批次内冲突；中断恢复、增量追赶与严格恢复 MUST 收敛到同一结果，目录已提交而投影失败时遵循 LD-01 与 LD-02 保留稳定操作身份。

#### Scenario: 维护移除经目录提交同步删除磁盘文件与索引项
- **WHEN** 一个被物化索引跟踪且索引摘要与磁盘字节摘要一致的记录或允许回收的状态文件被提交批次声明移除并成功提交
- **THEN** 该文件在磁盘上不存在，且其路径不再出现在材料化检查点的物化索引中
- **AND** 已提交日志与覆盖快照的有效视图不再包含该被移除目标，严格恢复完整审计通过，既有其他记录、索引项与链头前驱关系不受影响。

#### Scenario: 维护不得绕过目录提交直接删除或改写被索引文件
- **WHEN** 自动维护执行 tombstone 退休或 pending 成对回收等会产生文件删除的阶段
- **THEN** 领域层维护模块只输出纯计划或移除目标，不执行任何文件系统读取扫描、删除或改写，所有物理删改均由 durable 层在处理目录提交批次时执行
- **AND** 架构守卫拒绝领域维护模块（`domain/object_store/cleanup/` 与 `domain/object_store/diagnostics/`）引用 `std::fs` 或 `std::path::Path` 执行文件操作，并附带注入违规即失败的自证测试。

#### Scenario: 提交标记发布前中断保留原文件与原索引
- **WHEN** 含移除声明的批次在 `committed.json` 标记持久化之前进程崩溃或目录发布失败
- **THEN** 原记录或状态文件字节仍在磁盘原位保留，磁盘上的材料化检查点与物化索引分片保持原内容
- **AND** 随后严格恢复成功，重放有效视图不包含这次未提交批次的任何业务变化。

#### Scenario: 提交标记后索引发布前中断由重放收敛到同一结果
- **WHEN** 含移除声明的批次已持久化提交标记，但在部分目标文件已删除、目录刷盘或新材料化检查点发布之前进程退出
- **THEN** 下一次恢复通过提交后变更路径集跳过对这些已提交路径旧检查点字节的位置核对，并按提交链顺序重放该批次完成剩余删除与索引移除后再发布检查点
- **AND** 恢复完成后物化索引与磁盘文件集合及字节逐一一致，严格恢复通过，重放中该移除恰好生效一次
- **AND** 以相同 `operation_id` 与相同批次重试时，不新增提交序号、不重复删除其他文件。

#### Scenario: 磁盘或索引摘要偏离期望时拒绝移除并保留原件
- **WHEN** 待移除路径在磁盘上存在的字节其 blake3 摘要不同于声明的 `expected_digest`，或物化索引中该路径当前记录的摘要不同于 `expected_digest`
- **THEN** 整个批次在发布 `prepared.json` 或 `committed.json` 之前以可诊断的冲突类错误失败
- **AND** 批次内所有目标文件与索引项均不被删除，与磁盘字节不一致的未知或改动原件按 LD-06 原样保留，不产生部分清理。

#### Scenario: 索引或磁盘单侧存在且摘要可核对的目标可安全收敛
- **WHEN** 目标路径在物化索引中存在且摘要等于 `expected_digest` 但磁盘文件已缺失，或磁盘文件存在且摘要等于 `expected_digest` 但未列入物化索引
- **THEN** 前一种情况提交成功并从物化索引剔除该悬空索引项且不报文件不存在错误，后一种情况提交成功并删除该已核对磁盘文件且不向物化索引添加残留项
- **AND** 若物化索引与磁盘均不存在该目标路径，则该移除声明被拒绝为无有效目标；两种允许情形完成后严格恢复均通过。

#### Scenario: 目录已提交而投影失败保留操作身份并可重试
- **WHEN** 维护移除批次的目录提交已确认成功，但随后的 SQLite 保留记录与业务读模型投影失败
- **THEN** 结果明确报告为已保存待投影并携带该次维护批次的稳定操作身份，目录中的移除结果与物化索引保持一致，不被误报为未保存
- **AND** 后续投影追赶或按原操作身份重试幂等完成，不新增第二个提交，完成后 SQLite 保留记录表不再包含已移除目标。

#### Scenario: 冲突或非法的移除声明在发布前被拒绝
- **WHEN** 提交批次包含重复目标路径的移除项、与批内新增/更新记录的物化路径相同的移除项、nil 对象身份、非 64 位小写十六进制摘要、`deleted_kind` 缺失或指向 tombstone 的记录移除，或 `StateKind` 不属于 `pending`/`pending-dispositions` 白名单的状态移除
- **THEN** 批次校验以可匹配的校验/冲突错误失败，磁盘与目录 journal 均不发生任何写入
- **AND** 同一批次同时包含某 tombstone 记录 upsert 与另一被压制路径（如对应 favorite 文件路径）的移除声明不视为路径冲突，允许在同一提交中完成。

#### Scenario: 维护提交与投影的分层与交付验收契约
- **WHEN** 本 change 的实现按已完成范围准备验收
- **THEN** 代码遵守 `openspec/CODE_STANDARDS.md` §2.1（文件 ≤1000 行、公开 trait ≤6 方法且白名单只减不增）、§3.1–§3.3（Presentation/装配 → Application → Domain，Infrastructure 经 Port 接入）、§4.1–§4.2（fmt/clippy、类型化错误、运行路径无未处理 `unwrap`）、§8 与 §9，以及 `engineering-governance` 的分层与门禁条款
- **AND** 兼容性影响为：无移除批次的序列化字节与 canonical digest 不变、`LibraryCheckpoint` 与材料化检查点 JSON 格式不变、`manifest.format_version` 上限不变、SQLite 无 schema 迁移、无用户界面变化；删除内部死 IPC 命令不触及外部网络协议
- **AND** 可执行验收证据 MUST 包含 `cargo fmt --all --check`、`cargo clippy -p echo-core --all-targets --all-features -- -D warnings`、`cargo clippy -p echo-desktop --all-targets --all-features -- -D warnings`、`cargo test -p echo-core --all-features`、`cargo test -p echo-core --all-features --test arch`、`cargo test -p echo-desktop --all-features maintenance`、`pnpm verify:governance` 与 `openspec validate --all --strict`，且不得把未执行的 workspace 全量或三平台原生测试描述为已执行。

### Requirement: LD-17 墓碑与被压制记录的覆盖快照一致性

覆盖快照合并与增量 SQLite 保留记录投影对同一已提交前缀 MUST 得出一致的有效记录集合：已进入合并结果的墓碑 MUST NOT 被后续非墓碑记录替换，与 `retained` 投影的墓碑保留规则一致。记录移除 MUST 只作用于其声明的精确物化路径与摘要目标，不得因共享 `object_key` 误删墓碑或其他路径记录。维护退休墓碑 MUST 同时满足保留窗口、设备确认同步证据、typed 路径索引归属及索引与磁盘摘要一致，移除结果在增量追赶与覆盖压缩重建后保持一致。

#### Scenario: 墓碑不被后续非墓碑记录覆盖
- **WHEN** 某 `object_key` 先提交了一个墓碑记录，随后另一个已提交批次以更低或相同版本写入非墓碑 live 记录，然后触发覆盖快照压缩或全量投影重建
- **THEN** 合并后的覆盖镜像 `records` 仍保留该墓碑而不是后到的非墓碑记录
- **AND** 仅按增量水位投影 SQLite 与清空 SQLite 后从覆盖快照加重放后缀重建两种路径得到有效对象状态一致（被删除对象不复活、取消收藏保持 false），且墓碑在 `library_recovery_records` 与覆盖镜像中均保留。

#### Scenario: 墓碑保留时退休被压制记录文件不影响墓碑
- **WHEN** 某 favorite 的 live 记录文件与其较新 typed 墓碑文件同时存在于磁盘和物化索引中，维护或提交批次声明仅移除该 live 记录文件的物化路径并保留墓碑
- **THEN** 提交完成后仅该 live 记录路径从磁盘与物化索引消失，墓碑文件、墓碑索引项与合并视图中的墓碑均保留
- **AND** 覆盖快照压缩发布前、压缩后以及严格恢复重建后的有效视图都保持该对象已取消收藏/已删除，不因 `object_key` 相同而误删墓碑。

#### Scenario: 满足保留期与设备确认的墓碑经提交退休
- **WHEN** 一个 typed 路径的 tombstone 位于物化索引且索引摘要等于磁盘 blake3 摘要，文件修改时间早于 `tombstone_retention_days` 阈值，且 `SyncStateVerifier` 证明当前绑定所有相关已授权设备 durable 游标均已覆盖该 tombstone 的确认序号（或已证明为无同步单机库）
- **THEN** 维护将该 tombstone 的移除放入目录提交批次，经 durable commit 删除磁盘墓碑文件、从物化索引移除该路径、从后续覆盖合并结果移除该墓碑，并在同一 SQLite 投影事务中删除对应保留记录行
- **AND** 移除后严格恢复通过，维护报告 `deleted_count` 与 `space_saved` 只统计已实际提交的移除。

#### Scenario: 同步证据不足或未确认的墓碑保持保留
- **WHEN** `SyncStateVerifier` 为 `unknown`（例如启用对象存储同步或绑定不匹配）、tombstone 缺少 `sync_metadata`、`commit_seq` 为 0、确认绑定与当前 `SyncStateVerifier` 不一致，或任一相关设备 durable 游标小于所需序号
- **THEN** 维护不为该 tombstone 生成任何移除目标，即使文件已超过保留天数也不删除
- **AND** 该墓碑的磁盘字节、物化索引项与覆盖/重放视图保持不变。

#### Scenario: 墓碑字节在计划后变化时拒绝删除并报告
- **WHEN** tombstone 退休计划生成后、批次提交前，目标文件在磁盘被改写为其他字节，或物化索引中该路径摘要已与计划 `expected_digest` 不同
- **THEN** durable 提交前置条件校验拒绝该批次，文件当前字节与物化索引保持原样，不执行部分删除
- **AND** 维护把该冲突作为可诊断错误暴露（报告错误或阶段错误返回），不把未删除的目标计入 `deleted_count`。

#### Scenario: 墓碑退休在增量追赶与覆盖压缩后结果一致
- **WHEN** 同一资料库在墓碑退休提交后分别走「SQLite 按原水位增量追赶」与「压缩覆盖快照后清空 SQLite 并从目录重建」两条路径
- **THEN** 两条路径得到的歌曲、喜欢、歌单有效视图以及 `library_recovery_records` 中保留的记录集合一致，已退休墓碑不再出现于其中
- **AND** 若提交批次同时包含覆盖某键的 tombstone upsert 与被压制 live 路径移除，压缩前后同样只保留墓碑路径；未作为目标声明的 legacy 无类型目录路径墓碑文件不被本次移除触碰。

### Requirement: LD-18 Pending 与处置成对回收且不破坏历史分配证据

pending 自动清理 MUST 默认关闭（`auto_cleanup_timeout_pending = false`），关闭时只做只读诊断。显式开启时，只允许回收同时满足以下条件的 scoped 状态对：存在带有效 `StateKey` 的 `Pending` 与 `PendingDisposition`，二者 `namespace`、`author`、`mutation_id` 及 `body_digest`/`frozen_body_digest` 精确配对并通过状态校验；`disposition.status` 为 `Confirmed` 或 `Rejected`；非零 `frozen_at_ms` 距今超过 `pending_auto_cleanup_days`；且已提交状态中存在独立的回执或账本结果证明。每对 MUST 在同一目录提交批次中成对移除并同步更新物化索引与 SQLite 保留状态，无类型键、旧证据命名空间或不成对记录 MUST 保留并报告。

#### Scenario: 默认关闭自动清理时仅诊断不删除
- **WHEN** `auto_cleanup_timeout_pending` 保持默认 `false`，目录中存在超过 `pending_timeout_days` 甚至超过 90 天的 pending 记录
- **THEN** 维护仅生成超时诊断与原因/建议报告，不发出任何状态移除批次
- **AND** `state/pending` 与 `state/pending-dispositions` 下所有文件、物化索引对应项以及重放/覆盖状态全部保持不变。

#### Scenario: 已终态且有独立凭证的配对记录在同一提交成对移除
- **WHEN** 一对 scoped `Pending` 与 `PendingDisposition` 按 `StateKey` 的 `(namespace, author, mutation_id, body_digest)` 精确配对（二者落盘文件名 UUID 因 `StateTarget` 不同而不同），disposition 状态为 `Confirmed` 或 `Rejected`，`frozen_at_ms` 超过 `pending_auto_cleanup_days` 阈值，且已提交状态中存在对应 `Receipt` 或 `SyncLedger` 结果证明，同时配置已显式启用 `auto_cleanup_timeout_pending`
- **THEN** 二者进入同一个 `LibraryBatch` 的两个 `state_removals` 项一次提交，两个不同文件名在磁盘上均被删除、在物化索引中均被移除，且 `storage_key` 从合并状态视图和 SQLite `library_recovery_records` 中同步移除
- **AND** 提交后严格恢复通过，后续覆盖压缩与 SQLite 重建结果与增量路径一致。

#### Scenario: 单侧缺失或非终态处置不成对删除
- **WHEN** 某 pending 没有对应 `PendingDisposition`、某 `PendingDisposition` 找不到对应 `Pending`、或配对的 `disposition.status` 仍为 `Pending`
- **THEN** 该 mutation 的 `Pending` 与 `PendingDisposition` 均不生成移除目标（绝不只删其中一侧）
- **AND** 两侧现存文件与物化索引项保持原样，未配对或非终态情况在诊断报告中如实反映。

#### Scenario: 无类型键或旧证据命名空间的记录不自动回收
- **WHEN** `Pending` 状态的 `key` 为 `None`（无类型 legacy 事实），或其 `StateNamespace` 为 `LegacyEvidence`，或缺少独立的 `Receipt`/`SyncLedger` 结果证明
- **THEN** 即使文件修改时间或 `frozen_at_ms` 已超过 `pending_auto_cleanup_days` 阈值也不自动删除
- **AND** 这些历史意图与未证明证据保留在磁盘、索引与合并状态中，并计入只读诊断的保留说明，不阻断后续正常启动与投影。

#### Scenario: 回收年龄按冻结时刻而非文件修改时间判定
- **WHEN** 一个满足其他回收条件的配对记录其文件 mtime 被人为改老但 `frozen_at_ms` 距现在不足 `pending_auto_cleanup_days` 天，或另一满足其他回收条件的配对记录文件 mtime 很新但 `frozen_at_ms` 已超过阈值；另有 `frozen_at_ms == 0` 或未来时间的记录
- **THEN** 前一种情况不判定为到期可清理，后一种情况（非零且非未来 `frozen_at_ms`）判定为年龄条件满足，`frozen_at_ms == 0` 或未来时间一律因无法证明年龄而保留
- **AND** `MaintenanceConfig::validate` 原有的启用时 `pending_auto_cleanup_days >= 60` 约束保持有效，非法配置在维护执行前被拒绝。

#### Scenario: 成对提交失败或崩溃时不遗留持久半对状态
- **WHEN** 成对移除批次在提交标记发布前失败或崩溃，或在标记已持久化后、物化检查点更新前于删除第一侧文件后崩溃
- **THEN** 前一种情况重启严格恢复后两侧文件与索引均保留，后一种情况重启恢复依据重放补齐另一侧删除与两侧索引移除
- **AND** 最终目录状态中不存在「索引只删一侧」或「持久状态视图只剩半对」的结果，严格恢复通过且 SQLite 两侧保留状态行一致移除。

### Requirement: LD-19 Checkpoint 分片孤儿回收复用双根引用图单一实现

`echo/state/checkpoint-chunks/` 的孤儿分片回收 MUST 只有一套实现与规则：Infrastructure 在资料库排他写边界内调用 `durability/snapshot.rs` 的引用图收集器，以当前实际存在的持久根（`coverage-checkpoint.json` 与 `materialized-checkpoint.json`）及其引用叶分片为保护全集。收集器 MUST 在删除前完成根与受保护叶子的刷盘/校验，逐个验证未引用分片的 blake3 等于文件名摘要，遇到未知文件名或摘要不符时保留全部候选分片并以可诊断错误失败。Domain 不得保留第二套按文件年龄或自扫元数据删除分片的实现。

#### Scenario: 被任一持久根引用的分片不被回收
- **WHEN** 一个分片只被 `materialized-checkpoint.json` 的 `files_snapshot` 引用、只被 `coverage-checkpoint.json` 的 `record/state/resource_snapshot` 引用，或同时被两者引用，且其文件 mtime 已超过 24 小时
- **THEN** 孤儿分片回收不删除这些分片中的任何一个，无论 `checkpoint_orphan_min_age_hours` 配置为多少
- **AND** 回收后严格恢复与覆盖快照加载均通过。

#### Scenario: 无引用且内容摘要匹配的分片被回收并如实计数
- **WHEN** 分片目录中存在未被任一实际存在的持久根引用、文件名是合法 64 位 blake3 摘要且文件内容 blake3 与该文件名相等的 `.json` 分片
- **THEN** 收集器删除这些无引用分片并同步父目录，返回的 `deleted_count` 与 `space_saved` 等于实际删除的文件数与字节数之和
- **AND** 维护报告 `checkpoint_cleanup` 字段与 `total_space_saved` 与该结果一致，严格恢复仍然通过。

#### Scenario: 未引用分片损坏或存在未知证据时全部保留并报错
- **WHEN** 分片目录中任一未引用 `.json` 文件的内容 blake3 与其文件名不符，或目录中存在非本系统临时命名（非 `<64位hex>.tmp-<uuid>`）的未知文件
- **THEN** 收集器在删除任何分片之前失败返回，所有调用前已存在的分片（包括无引用分片）字节不变地保留在磁盘上
- **AND** 错误信息可诊断且不暴露不必要的用户路径内容到结构化日志；本系统临时 `.tmp-` 文件不被当作致命未知证据，但被跳过保留而不删除。

#### Scenario: 孤儿分片回收在排他写边界内对缺失根保守处理
- **WHEN** 另一进程或控制面实例持有目标资料库 `echo/write.lock` 排他锁时请求孤儿分片回收，或目录中只有一个持久根文件存在，或两个持久根文件均不存在
- **THEN** 写锁被占用时回收立即失败且不删除任何文件；只有一个根存在时只把该实际存在的根传给收集器作为保护根，绝不把不存在的根文件当刷盘目标报错或忽略；两个根均不存在时直接返回零删除
- **AND** 回收只处理 `echo/state/checkpoint-chunks/` 目录项，不扫描也不删除 `state/pending` 或 `records/` 下任何文件。

#### Scenario: 重复实现与无消费者导出按规范清理完毕
- **WHEN** 新维护实现与双根孤儿回收接线完成
- **THEN** 以下被替代或无消费者的实现、导出、测试与登记资产 MUST 被删除：`domain/object_store/cleanup/checkpoints.rs` 整文件及 `CheckpointManager`/`ChunkFile`/`CheckpointScanResult`/`CheckpointCleanupPlan` 在 `cleanup/mod.rs` 的导出；`RecordsOptimizer`/`RedundantFavorite`/`RecordsOptimizationPlan`/`PlaylistItemTimestampRepair`/`TimestampRepairPlan`/`TimestampRepairResult` 与 `infer_added_at`/`write_document_atomically`；`TombstoneCleaner` 与 `PendingCleaner` 的文件系统删除执行器及 `PendingCleanupPlan` 旧执行路径；`diagnostics/health_check.rs` 及 `HealthChecker`/`HealthReport`/`FormatIssue`/`StorageAnalysisReport`/`StorageAnalyzer`/`StorageUsage` 导出；`maintenance_diagnostics` 的 Tauri 命令文件与注册、bridge 映射与 mock 联合项、DTO 模块与导出、生成器条目及重新生成的 `ipc-types.generated.ts` 对应内容、`AppServices` 方法与模块声明、专属测试模块；`infrastructure/filesystem/mod.rs` 无消费者的报告类型再导出
- **AND** 失效的旧清理执行测试 MUST 改写为针对新 Port 与 durable commit 的等价或更强行为测试，不得直接删除覆盖而不补测；引用检查（`rg`）证明上述符号在保留代码中无悬空引用，`cargo test -p echo-core --all-features --test arch` 与 `cargo clippy` 通过，`scale-allowlist.json` 只减不增且所有源文件 ≤1000 行、公开 trait ≤6 方法。

#### Scenario: 遗留配置字段不驱动独立的孤儿删除规则
- **WHEN** 既有 `manifest.json` 含 `checkpoint_orphan_min_age_hours`（或省略该字段使用默认值 24），维护使用该配置运行 checkpoint 孤儿回收
- **THEN** 配置正常反序列化与校验（保留 `< 1` 拒绝的兼容校验），但收集只遵循 `snapshot::collect` 的双根引用与内容摘要规则
- **AND** 将该值设为 1 不会导致任何被引用分片、不足 1 小时但已被任何根引用的分片或内容损坏的无引用分片被删除。
