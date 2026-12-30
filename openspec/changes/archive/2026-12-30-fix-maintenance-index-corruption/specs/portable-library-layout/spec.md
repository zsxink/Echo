# Spec Delta

## ADDED Requirements

### Requirement: 维护不得删除显式未收藏状态或伪造成员加入时间

`is_favorite: false` 的 favorite 记录（包括 `revision == 0`）是可携带资料库中真实的取消收藏/未收藏状态事实，不是「从未存在」的冗余占位。自动维护 MUST NOT 删除这类记录，只可只读统计。对 `PlaylistItemRecord` 中缺失或为 0 的 `added_at`，目录协议没有可证明原始加入时刻的既有事实，维护 MUST 保持其缺省（不写入 `1000` 等 1970 年伪造值，也不以 HLC 墙钟或文件 mtime 推断），MUST NOT 原地改写或借回填重写旧 playlist-item 文件，只可报告缺失数量。已知非零 `added_at` 与其他既有记录字节 MUST 保持不变，符合 LD-04 与「可携带对象资料」只读兼容规则。

#### Scenario: 从未收藏或取消收藏的记录不被维护删除
- **WHEN** 资料库物化索引与磁盘中存在 `revision == 0 && is_favorite == false` 以及 `revision > 0 && is_favorite == false` 的 favorite 记录，且 `optimize_records_quality` 与 `auto_maintenance_enabled` 均为 `true`
- **THEN** 自动维护运行后所有这些 favorite 文件在磁盘原样保留，物化索引中对应路径与摘要不变，已提交 journal/覆盖视图中的对应记录也不被移除
- **AND** 维护报告的 `records_quality` 如实给出 favorite 总数与 `is_favorite == false` 计数，不报告 favorite 清理删除，严格恢复通过。

#### Scenario: 显式 false 状态在接续投影中保持取消收藏结果
- **WHEN** 一首已知歌曲在目录中有 `is_favorite: false` 且无压制它的墓碑的 favorite 记录，而本机 SQLite 中该歌曲残留 `is_favorite = true`（例如此前投影落后或手工损坏 SQLite）
- **THEN** 维护运行不删除该 false 记录，随后执行接续投影或从目录重建 SQLite 后，该歌曲在 SQLite 中的收藏状态被纠正为 `false`
- **AND** 证明该记录作为显式负状态被保留并发挥作用，而不是按「文件数减少」被当作冗余清除。

#### Scenario: 缺失或零加入时间不写入 1970 或推断时间
- **WHEN** `echo/records/playlist-items/` 中记录的 `added_at` 为 `None` 或 `Some(0)`，其 `hlc.wall_secs` 分别为 0、1 或正常当前时代秒数，且文件 mtime 各不相同
- **THEN** 维护运行不生成任何针对这些记录的时间戳改写提交，磁盘记录 JSON 字节、文件 blake3 与物化索引中对应摘要逐字节保持不变
- **AND** 不出现 `added_at == 1000`、`added_at == hlc.wall_secs * 1000` 或取自文件 mtime 的新增字段值；`records_quality` 中缺失 `added_at`（`None` 或 `0`）计数与实际条数一致。

#### Scenario: 已知非零加入时间不被改写且审计只读幂等
- **WHEN** playlist-item 记录中一部分携带非零已知 `added_at`，另一部分缺失 `added_at`，维护连续运行两次
- **THEN** 已知非零 `added_at` 保持原值与原始序列化字节，缺失项仍保持 `None`（或在磁盘上原本就是 `Some(0)` 的原字节，不被改写）
- **AND** 两次维护报告的 `records_quality` 计数完全相同，记录质量阶段两次均写入 0 个目录提交。

#### Scenario: 记录质量检查不改变任何索引记录字节
- **WHEN** 资料库同时包含 V1 旧格式记录、V2 envelope 记录以及上述 false favorite 与缺失时间 playlist-item，执行完整自动维护的记录质量与孤立引用检查阶段
- **THEN** `echo/records/` 下所有文件的字节以及 `materialized-checkpoint.json` 与其引用的 `files_snapshot` 分片字节在阶段前后完全一致
- **AND** 不从 SQLite 回填任何字段到目录记录（LD-04），严格恢复与接续重建在前后得到相同的对象 UUID、收藏状态与成员 `added_at`。

### Requirement: 维护移除与一次性索引修复不破坏对象接续和严格恢复

维护产生的任何目录变更 MUST 保持资料库逻辑 ID、对象 UUID 与墓碑压制语义稳定，使「对象资料接续与对账」先恢复已提交目录操作、再投影与扫描 `media/` 的结果幂等且不产生替代 UUID。未被物化索引跟踪的 legacy 历史文件 MUST 不被维护清理触碰。一次性数据修复 MUST 作为离线独立工具提供：默认 dry-run、写前在库外完整备份、可回滚、重复执行幂等、默认拒绝未显式确认的真实音乐库路径，且只修复物化文件与物化索引以匹配权威已提交证据，不改写目录提交链或覆盖快照。

#### Scenario: 维护移除后接续与重复投影结果稳定
- **WHEN** 目录经过维护的墓碑退休或成对 pending 回收后，重新打开资料库目录执行接续投影并随后扫描 `media/`
- **THEN** 歌曲、歌单、歌单成员、收藏 false 状态与播放统计按原 UUID 投影，已删除对象不被陈旧数据复活，成员顺序与保留的加入时间不变
- **AND** 对同一目录重复执行接续、投影与扫描，对象数、UUID、顺序与计数稳定，不新增重复对象或同步回声。

#### Scenario: 维护不删除未被索引或旧格式的历史对象文件
- **WHEN** `echo/records/` 下存在未列入物化索引的历史遗留 V1 记录文件，或存在位于旧版无 `<deleted-kind>` 类型子目录路径的 tombstone 文件，且文件已超过任何保留天数
- **THEN** 维护不会把这些路径列入移除声明，文件磁盘字节原样保留
- **AND** 严格恢复通过后，接续与兼容读取仍可按 LD-04 既有语义读取这些记录，不因其未入索引而删除或迁移原件。

#### Scenario: 一次性修复默认只读预览且默认拒绝未确认的真实音乐库
- **WHEN** 离线运行一次性修复工具但未传 `--apply`（默认 dry-run），或传 `--apply` 指向默认真实音乐库路径（`$HOME/Music/音乐库`，按实际解析后路径比较）但未传 `--allow-real-library`，或目标资料库 `echo/write.lock` 正被另一进程以排他锁持有，或 `--root` 不含既有 `echo/manifest.json` 与 `echo/state/materialized-checkpoint.json`
- **THEN** dry-run 只输出修复计划与统计（补回、重算/恢复、剔除悬空索引、保留不变各类计数）而不在目标目录内创建、修改或删除任何文件（包括不新建 `write.lock` 或备份目录）
- **AND** 后三种 `--apply` 拒绝情形在写入任何目标文件前以非零退出码失败并给出明确原因，不创建 `echo/` 或锁文件，不修改目标目录任何字节。

#### Scenario: 一次性修复补回与剔除索引项并重算失配摘要
- **WHEN** 一个已 journaled 资料库被人为造成：部分在权威重放视图（覆盖镜像 + 已提交后缀）中存在的 favorite 物化文件被删但仍留在旧物化索引、某旧索引路径在磁盘缺失且权威重放视图中已无对应项、部分 playlist-item 磁盘文件被原地写入 `added_at = 1000` 导致与索引 blake3 不符
- **THEN** 执行 `--apply` 后：重放视图内缺失的 favorite 文件以重放 envelope 的规范物化字节补回磁盘并写入索引；重放覆盖的失配 playlist-item 恢复为重放 envelope 的规范物化字节（消除未提交于 journal 的伪造 `added_at = 1000`）并将索引摘要设为该字节 blake3；磁盘缺失且重放无对应项的悬空索引项被剔除；重放未覆盖但仍在磁盘且被旧索引跟踪的文件保持其磁盘字节不变并重算索引摘要
- **AND** 完成后真实 `RootControlPlane` 严格 `recover()` 成功；修复前后的 `LibraryReplay` 链头 `(library_commit_seq, head_digest)` 与 `coverage-checkpoint.json` 文件字节完全相同；从目录重建 SQLite 后 favorite 与 playlist-item 状态与权威重放一致。

#### Scenario: 一次性修复失败自动回滚且可从备份恢复
- **WHEN** 工具在 `--apply` 写入过程中任一文件替换/刷盘步骤失败，或全部写入完成后的最终严格 `recover()` 验收失败
- **THEN** 工具自动执行回滚：所有被替换文件从已按 blake3 验证过的库外备份恢复原字节，原始 `materialized-checkpoint.json` 与其原引用分片恢复，本次新建的文件仅在其当前摘要仍等于工具写入摘要时删除，并对父目录刷盘
- **AND** 回滚完成后目标库恢复为运行前字节状态（原旧索引与磁盘原样保留，不留下半修状态），工具以非零退出码报告原始错误与备份目录路径；单独执行 `--rollback <备份目录>` 幂等恢复到同一备份前状态，连续执行两次结果一致。

#### Scenario: 一次性修复重复执行幂等且不产生新提交
- **WHEN** 对同一个损坏夹具资料库连续执行两次 `--apply`
- **THEN** 第二次执行计划中的补回数、重算/恢复数、悬空索引剔除数与重写文件数全部为 0
- **AND** 两次执行完成后 `materialized-checkpoint.json` 文件字节、`files_snapshot` 引用分片集合及各分片字节、`echo/records/` 与 `echo/state/` 受管文件字节均完全相同，提交目录无新增 `committed.json` 标记，重放提交数与链头不变。
