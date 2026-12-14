# LAN library sync recovery

This guide covers LAN host recovery. For user-data recovery after reinstall, preserve the **complete library root**, including both `media/` and `echo/`; SQLite is intended to be a rebuildable projection under `enforce-library-first-durability`, but that change is not yet implemented and verified for every entrypoint. Keeping only `media/` preserves audio bytes, not song UUIDs, favorites, playlists, or membership. LAN trust and host authority are separate from those user materials: directory data alone must not restore credentials, authorize a host, or resume sync.

## Before restoring

1. Stop sync on every device and quit Echo on the host.
2. Preserve a copy of the complete library root, including `echo/` and `media/`. Keep any separate Echo application-data backup too; it may contain host ledger and device credentials. The library copy is user-data evidence; app data is needed only for session/trust recovery.
3. Restore the library and application data from the same backup point whenever possible. Do not delete `echo/tmp/`, `echo/records/`, `echo/manifest.json`, transactions, migration evidence, or the sync ledger by hand. A supported format upgrade must preserve original records and stop safely on unknown formats or read-only control planes; until that protocol ships, do not use manual edits as a repair method.
4. Open the restored library on the host and inspect its integrity status. A checkpoint ahead of the local ledger, an unreadable checkpoint, or a same-sequence digest mismatch fences the host. Do not reconnect peers until the recovery action completes.

## Start a new host epoch

In **Settings → 局域网同步 → 从备份恢复主机**, select the intended restored library and confirm the action. It stops an active host session, archives pending and conflicting local mutations, and creates a new authority epoch with an independent genesis checkpoint. The archive receipt contains counts and identifiers, not credentials or filesystem paths. Keep the receipt with the backup record.

Then start hosting again and pair each peer with a fresh six-digit code. Peers must accept the new authority identity; they must not reuse credentials from the old epoch. Review preserved conflicts and pending edits as ordinary new changes. Tombstones, inbox receipts, and conflict evidence are retained; recovery does not garbage-collect them.

If Echo cannot read the checkpoint or portable authority evidence, leave sync disabled and preserve the full backup for diagnosis. Do not treat `echo/` alone as a complete media backup, or SQLite alone as a consistent host/user-data restore. If records are missing, damaged, unknown-version, or have unresolved references, preserve them and report incomplete recovery; never invent historical favorites or playlist relations from audio tags.

## Interrupted media publication

Remote media is staged and verified before it is atomically published. If the destination file is locked (for example, by a player on Windows), metadata may be present while that media remains unavailable; the status must not claim that all media is ready. Close the player or release the file handle, then resume sync. A restart resumes from the durable publication journal. Cleanup only removes redundant staging data whose journal and content hash/length prove that it belongs to a completed publication; staging with unknown provenance is left untouched for diagnosis.

An object is accepted locally only after its verified directory commit has been projected into SQLite and its replica cursor has advanced. Media transfer has a separate boundary: a valid object with missing audio or artwork remains visible as unavailable and can be retried without reapplying the object or advancing the cursor again. A resource transfer finishing does not by itself mean the library is fully synchronized. The UI's `mediaReady` value describes whether required local media is ready; it is not a receipt for every object, pending edit, or host publication in the library.

An ACK covers its exact mutation and published host checkpoint. It does not mean that every later mutation, every resource version, or the full library backup has reached every peer. Preserve the host checkpoint and the complete library root together when taking a backup. On restore, reconcile the checkpoint with the independently stored trust ledger before allowing the old epoch to serve peers; missing or stale trust evidence leaves sync fenced for explicit recovery. A restored user library can still be opened offline from its directory, without loading credentials or automatically starting network sync. Start hosting or pairing explicitly after reviewing the restored library and trust state. Local manifest, record envelope, and LAN wire versions are independent: reading a supported old directory does not rewrite it, v3 directories fence older writers, and LAN resource refs remain governed by the LAN wire version rather than local resource locations. See the [protocol compatibility matrix](library-durability-protocol.md#独立兼容矩阵) before mixing clients or restoring across versions.

## 附属机写回内嵌信息后同步失败

修改歌曲文件中的封面、歌词或专辑会改变全文件哈希。旧实现可能在上传前向主机下载这个仅存在于附属机的新版本，日志返回 `resource_not_found`，界面却显示检查主机状态和配对关系。修复后的版本会先完整校验并复用本机文件，再上传并等待主机确认；资源缺失单独显示媒体资源不可用。

在两端更新 Echo 后保留原资料库与配对，重试同步。不要清空待同步队列、删除歌曲或重新导入来绕过这个错误。如果仍提示资源不可用，确认两端媒体目录可访问，并保留两端同步日志用于定位缺失资源。

## 主机新导入的歌曲未同步到附属机

现象：主机导入新歌后本机可正常播放，附属机始终收不到；此前已同步的歌曲不受影响。2026-10-19 复现记录：媒体文件完好（BLAKE3 与导入记录一致），曲目记录和索引均已写入，但同步资源行停留在 `local_state='missing'`，且没有生成对端发布记录，主机因此不会把内容通告给附属机；健康歌曲该值均为 `available`。

相关联的两个已知问题：一是删除歌曲后媒体路径可能落进保留目录 `echo/media/song/`，发布索引每隔约 10 秒重试并报 `media path must not use the reserved 'echo' directory`，发布管线会持续被该条目阻塞；二是重新绑定同步（开关局域网同步、从备份恢复主机等）会重建 library/authority 并清空 `sync_peers`，附属机随即失去配对。

临时处置：重新绑定后先在附属机重新配对，再删除并重新导入卡住的歌曲（或触发一次媒体库扫描），让资源重新登记为可用。仅重启不会修复该状态。修复方向：导入完成后按库内路径复核资源并落发布记录；删除流程不得把媒体路径留在 `echo/` 保留目录内。

## What cannot be detected

If the entire machine state, library root, and independently stored checkpoint are all rolled back together to the same older point, local evidence cannot prove that newer commits once existed. Use a backup inventory or another peer's observed checkpoint to identify that case. When in doubt, recover into a new host epoch and re-pair; never resume the old epoch from a potentially stale backup.

## Protocol version upgrade

The LAN session protocol is v3. A v3 host rejects older session requests before accessing library data, including requests made with a previously issued bearer token. Upgrade both devices before creating a new pairing; a v2 host rejects a v3 pairing attempt. For an existing binding, a new v3 peer can continue against a v2 host: commit and mutation evidence stays v2, and the client retains its existing batch-endpoint fallback to smaller batches or individual mutations. Upgrade both sides while keeping the existing library, binding, credentials and epoch. Do not clear the sync database, leave and pair again, or restore the host to accommodate the version change.

Media chunks can use an optional batch endpoint within the existing session protocol. Uploads and local download writes default to groups of two 4 MiB chunks, with a short final group. `ECHO_LAN_RESOURCE_BATCH_CHUNKS` accepts 1–4; unset or invalid values use 2. Set it to 1 and restart Echo to use the original per-chunk path. No library, binding or transfer-checkpoint migration is needed.

A group is acknowledged only after its bytes and checkpoint are durable. After interruption, keep the transfer cache: prepare resumes the same upload identity and requests only chunks missing from its checkpoint. Bytes written by an unsuccessful group are not confirmation. Completion still verifies the full resource digest before publishing one content-addressed blob. This uses the existing platform sync primitives and does not expand the hardware power-loss guarantees described below.

An older host without the batch route remains usable: only an empty 404/405 response or the explicit `501 resource_chunk_batches_unsupported` code causes per-chunk fallback. `404 resource_not_found`, authorization, binding, digest, capacity, rate-limit and storage failures are reported without fallback. Follow the original error and retry the existing upload; do not create a new binding or erase the cache to force compatibility.

## Commit pages in batch acknowledgements

A peer may attach its current commit anchor and page limit to a mutation batch. A supporting host returns acknowledgements together with the next commit page and its continuation marker. The peer applies that page under the same binding and digest-chain checks as an independent pull, then follows any remaining pages from the checkpoint it actually applied. Replaying the same mutation identities after a lost response remains safe.

Older hosts can return the original acknowledgement array. An array, a valid empty page, or an unavailable optional host page causes an independent pull; missing continuation information means more commits may follow. A nonempty page that was not requested, belongs to another binding, exceeds the requested limit or breaks the digest chain is a protocol failure, not a reason to erase the checkpoint or silently accept a fallback. This extension changes neither session v3 nor commit evidence v2 and requires no re-pairing or migration.

## Applied checkpoints

A v3 host that supports applied-checkpoint reports advertises `x-echo-applied-checkpoint: 1` on successful commit-page and snapshot responses. A peer reports its latest durable checkpoint with an authenticated `POST /v1/commits/applied` after applying the catalog, including when it has nothing to upload. Receiving a page, staging part of a snapshot or completing a media download does not advance this watermark.

The host checks the report against the current authorization instance and published anchor. A repeated report leaves the watermark unchanged. Revoking a device and pairing it again starts a new authorization with no reports. Existing v2 hosts and v3 hosts without the advertised capability continue through their existing synchronization paths.

## 主机日志回收后的重新引导

主机开启默认关闭的日志回收后，会把已验证的已发布前缀折叠进 `sync_snapshot_baselines` 并删除对应的在线 `sync_commits` 行。基线 H 本身仍是正常续拉锚点：从端从 H 拉取时得到空的安全后缀页，不需要快照。

从端记录的检查点低于 H 时，只有主机在可信保留证据中按同一绑定和序号验证该锚点确属回收前缀且摘要一致，才返回可识别的 `409 snapshot_required`。坏摘要、未知锚点、跳号、真实分叉或证据不足仍按原有锚点/摘要冲突失败，不能借此触发快照或清除检查点。

支持重新引导的新版从端收到该响应后，以同一绑定重新验证并耐久应用主机快照：保留本机资料、本地待确认队列、冲突状态和可恢复的部分媒体传输；快照完成前不推进耐久检查点，失败时保留下一次重试的持久意图。快照成功后才更新检查点并继续增量同步。

旧客户端遇到低于 H 的已回收锚点会按普通冲突失败，必须升级到支持 `snapshot_required` 重新引导的版本；升级沿用既有配对、资料库与绑定，不要清空同步数据库、退出配对或恢复主机。未启用回收的主机不会产生该响应，现有 session v3 / evidence v2 及 v2 主机回退路径保持不变。仅在确认端点返回空的 404/405 或显式不支持错误时才做能力降级；鉴权、绑定、摘要、协议和传输错误不得降级。关闭回收开关只停止新增删除，已有基线和回收边界继续生效；已截断的 SQLite 只应由理解基线的新版本打开，回退旧二进制前须使用可读备份或完整恢复流程还原兼容的在线日志。

## Staging maintenance and stopped sessions

Maintenance scans at most 16 journal rows per sync pass and considers only completed publications from the current root. Empty matching pages still advance the scan. It removes only the exact empty operation directories named by those historical journals, including journals superseded by later media or deletion. It never enumerates sibling staging directories, deletes unknown staging bytes or treats an arbitrary UUID directory as evidence of completion. Selection stops after catching up and restarts when host or peer publication adds work. Interrupted or nonempty staging remains available for recovery.

Host and peer publications waiting for bytes retry per object with 5/10/20/40/60-second backoff, capped at 60 seconds. The sync loop shortens its wait when a publication becomes due before the usual polling deadline. A locally observed changed declaration or matching durable local bytes allow publication before the next scheduled retry. A repeated completion reply does not announce new bytes. Remote bytes arriving without a new declaration or notification remain subject to the bounded retry delay. Other objects continue to publish and refresh their metadata. Authentication, binding, protocol, transport and storage errors retain their original handling. The existing publication journal and claims retain their identities during this wait.

`stopped` disables network synchronization. Favorites, playback statistics, scans and cover changes still create local durable library commits. Those writes do not mean that network synchronization has resumed; the stop log explicitly records this distinction.

## Network checks

Sync is opt-in and stays disabled until a user starts hosting or pairs a peer. It uses HTTPS on the local network, port `50826`, with device identity pinned after pairing. There is no account sign-in or public relay. If discovery fails, verify both devices are on a reachable LAN, allow Echo through the operating-system local-network/firewall prompt, and enter the host's current LAN IP address with the pairing code. An IP change requires reconnecting to the pinned host identity; it does not authorize a different host. Revoke a lost device from the host before pairing a replacement.

## 本地目录提交的恢复边界

开发与诊断所需的版本、字段、typed 墓碑/别名和历史缺省规则见
[本地资料库提交协议](library-durability-protocol.md)。manifest、envelope、目录标记
及 LAN wire 分别版本化；当前目录提交实现不等于完整 v3 升级已经完成。

本地目录协议先刷盘 prepared 正文，再发布带序列/前驱摘要的 committed 标记，最后材料化对象与本机 state。只有 prepared 的操作仍是未保存；标记已经发布后的故障必须保留原 operation ID，并以“已保存、待恢复”继续同一操作。读取不创建或获取 `write.lock`，也不在只读浏览时执行格式迁移；已提交但尚未材料化的对象通过经过校验的提交载荷读取。

当前实现每 32 个活跃提交发布一次完整覆盖快照及真实链头，再回收已覆盖事务文件。原操作正文保留在按 ID 分片的 `echo/state/operations/`，用于同 ID 幂等重试；私有历史 state 和资源暂时保守保留，完整历史归档及资源回收尚未完成。备份必须包含整个 `echo/`，不能只复制 records 或媒体。协议字段、失败测试、平台限制和未完成部分见 [目录协议实施证据](../openspec/changes/archive/2026-10-31-enforce-library-first-durability/evidence/directory-protocol.md)。当前原生验证限于 macOS，不能据此承诺 Windows/Linux 或硬件断电下的相同行为。

### 文件系统适配与失败语义

目录提交适配器要求同一文件系统内的临时文件发布：先以 exclusive-create 创建临时文件，写全并 `sync_all`，prepared/marker 通过 hard link 独占发布，材料化记录和检查点通过 rename 替换。随后逐级同步父目录直到注册资料库根；任何必需同步失败均返回错误。此处只描述 Core 的目录提交适配器，其他历史媒体暂存或应用配置 helper 的能力不能替代它。

| 平台 | 目录同步与替换实现 | 已有证据与限制 |
| --- | --- | --- |
| macOS / Linux（POSIX） | 打开目录句柄并要求 `sync_all` 成功；同文件系统 hard link / rename；不先删除已提交目标 | macOS 临时目录和实际文件边界故障注入已有测试；Linux 尚未原生执行。挂载方式、文件系统或介质不支持时返回 IO 错误，不降级为普通保存成功 |
| Windows | 以 `FILE_FLAG_BACKUP_SEMANTICS` 打开目录并要求 `sync_all` 成功；使用相同 hard link / rename 发布规则 | 尚待原生验证。目录句柄权限、文件系统 hard link 支持、目标文件占用或替换限制均可能导致明确失败；不能仅凭文件已可见就跳过父目录同步 |

提交标记之前失败不会授权 SQLite 保存新的用户事实。提交标记已发布后，若目录同步或材料化失败，操作可能已经保存，必须保留原身份并查询/恢复，返回“已保存，待恢复”；若目录恢复完成而 SQLite 失败，返回“已保存，等待更新”。不要再次创建相同歌曲/歌单，也不要删除事务以消除提示。无法读取或证明原提交时保留证据并停止相关写入。

恢复顺序是验证当前 manifest 和库身份、覆盖快照及提交链，再从持久材料化水位按序补齐对象和私有 state；SQLite 的投影水位不能授权回收目录事务。坏摘要、断链、跨库资料或已提交文件缺失会停止恢复。受约束读路径检查相对路径、符号链接与实际内容；只读浏览不会创建写锁或执行迁移。未来格式拒绝写入，旧格式升级仍受专门迁移任务约束。

### SQLite 投影重建

当 SQLite 可打开且目标资料库已登记时，Core 会从该目录的已验证提交链构造独立临时数据库，核对库 ID、链头、水位、SQLite 完整性、外键、保留的类型化原件和无同步上传回声，再以一个 SQLite 事务替换该资料库的投影。其他资料库不受影响。可解析的歌曲/歌单会进入读模型；引用缺失父项的关系保留为类型化未解析记录，恢复状态显示为部分完成。后续补齐父项并再次追赶提交链时，系统会重试这些原关系。

若候选验证、活动库写入或最终事务提交失败，活动投影保持原样，已保存的目录资料也不会被删除。只读或不可写的 SQLite 无法接收替换；释放占用或恢复写权限后，可重试投影。

应用数据库整体损坏（无法读取页头、`quick_check` 失败或 `SQLITE_CORRUPT`/`SQLITE_NOTADB`）时，`SqliteDatabase::open` 会在任何读取之前把原文件及其 `-wal`/`-shm` 伴生文件按字节原样重命名隔离到同目录的 `<stem>.quarantined-<uuid>.sqlite`，然后新建空的、已迁移的投影继续启动；隔离文件从不被读取、修复或删除，可留作诊断。这只在文件本身损坏时发生：另一个实例持有的写锁、只读卷、缺失权限或已发布迁移的校验和不匹配仍然让打开失败并保留原文件，因为这些情况下投影本身仍可用。隔离后不会自动重放目录——用户选中资料库时按上面的候选重建流程从 `echo/` 重建投影；不要手工删库来伪造成功。

带同步上下文的资料库根不因重建而丢协议历史：协议表不是读模型的投影，任何协议表都不引用 `songs`/`playlists`，只有 `retry_library_sync_state` 能在已验证的会话下重投影它们。因此重建前后会快照 19 张协议表的行数与当前选中的上下文，若重建改动了任何一行，整个替换事务回滚并报错；未确认的意图与冲突在重建中保留。

保留完整 `echo/`，并将其作为后续恢复的唯一用户资料来源。

开发者可用 `cargo test -p echo-core library_durability --lib` 重复自动化验证，测试覆盖文件同步、发布、各级目录同步、材料化、覆盖快照和 GC 的强制失败。该测试不能代替磁盘满、真实拔盘、硬件断电和三平台原生验收。完整 v3 升级、所有入口的统一顺序投影与历史资源回收仍在开发；本节不表示整个 library-first change 已交付。
