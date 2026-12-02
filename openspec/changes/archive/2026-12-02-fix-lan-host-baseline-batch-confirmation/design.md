# Design

## Context

首次主机启动的基线 mutation 全部来自本机，`confirm_local` 是唯一消费者。HTTP 入站确认仍需单条、立即发布，以维持服务端请求语义；批量路径只用于本机队列的持续 drain。

当前逐条成本由三部分组成：全量导出、严格目录提交/恢复、严格发布提交/恢复。`commit_projection` 对 `HostConfirmation` 固定走完整导出，是为了在无法证明 SQL 基线与目录 ledger 一致时仍能安全恢复；设计 D2.2 明确禁止直接删掉全量导出。

## Decisions

1. **批量 stage 在一个 SQLite IMMEDIATE 事务内完成**
   - 一次绑定校验，按调用方顺序逐条执行既有单条仲裁逻辑（规范化、对象/游标读取、`confirm_candidate_at`、`sync_commits` 插入、对象/alias/冲突/收件箱写入）。
   - `ensure_no_pending_predecessor` 只在批次开始检查一次（检查 `commit_seq < first_sequence`），批次内新插入的行不属于 pending 前驱。
   - 批次内遇到 `OutOfOrderPredecessor` 立即停止暂存后续候选，交由 `confirm_local` 执行既有 `rebase_local_chain` 后重试；永久拒绝与 `already_deleted` 继续。

2. **每次批量 stage 只提交一次全量导出**
   - 新增 operation 身份 `identity("host-confirmation-batch", blake3(<规范化序列化后的整批候选与 changed_at>))`；只有批次信封逐字节相同才复用同一身份，rebase 重编号或 payload 变化会得到新身份，避免复用过期后像。
   - 批次成功时以该 operation 调用 `commit_projection`；即使批次全部是拒绝，也提交一次以持久化收件箱/游标事实。

3. **批量发布只提交一份聚焦 ledger 增量**
   - `HostBatchConfirmationPort::mark_published_batch(&[CommitCheckpoint])` 在一个 SQL 事务内校验：连续序列、完整 published 前缀、逐条 previous digest、binding 一致；随后统一置 `published`。
   - 从 `sync_inbox.outcome_json` 读取批次 stage operation 标记（`batch_operation`），一次性 `read_operation` 每个 stage 批次；逐条验证当前 ledger 与 stage 保存的 ledger 仅 `publication` 字段从 pending 变为 published；全部匹配才提交 `Vec<DurableStateChange>`。任何缺失/不匹配退回一次完整导出。
   - 发布 operation 身份 `identity("host-published-batch", "{library}:{first}:{last}")`，保证 SQL 回滚后的目录操作重试幂等。
   - 不改变 `mark_published` 单条路径；旧 pending 单条记录仍可逐个恢复。

4. **检查点推进顺序不变**
   - 先 `PublicationCheckpointPort::advance(last_checkpoint)`（允许单调跳跃；同序列不同摘要仍拒绝），再 `mark_published_batch`。
   - 若检查点已前进而 SQL 发布失败，启动时 `validate_startup_head` 允许该 checkpoint 存在于 pending 列表；`recover_checkpoint` 重新批量发布后达到一致。

5. **启动恢复按批发布**
   - `recover_checkpoint` 读取 `pending_publications(512)`，将所有带 checkpoint 的条目一次交给 `ConfirmHostMutationBatch::publish_staged`；循环至无 pending。这样崩溃在 stage 与 publish 之间时不会退化为逐条全量导出。

## Risks / Trade-offs

- 单批 512 条候选的 SQL 事务与一次约 7 MB 全量导出会产生单次较长写入（预期数秒），但总时长从 O(n × 5s) 降为 O(批次数 × 数秒)。
- `sync_inbox.outcome_json` 增加 `batch_operation` 字段仅影响回执 JSON 的兼容读取方；协议反序列化为通用 JSON 对象，未知字段被忽略。
- 不改变 schema，避免迁移；批次身份完全由内容确定性推导。

## Migration

无数据库 schema 迁移。升级前遗留的 pending 单条发布继续走原 `mark_published` 兼容路径；新批次记录可在升级后正常恢复。
