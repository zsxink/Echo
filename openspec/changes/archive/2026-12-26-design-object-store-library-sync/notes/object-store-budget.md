# 对象存储预算验收（2026-12-25）

对应任务 6.2（OS-02、06、08、09、10）。在仓库根目录实际执行：

```sh
node scripts/verify/object-store-budget.mjs --songs 50000 --idle-minutes 30 --runs 3
```

- 结果：`PASS`（退出码 0），25/25 条脚本断言通过，21 份客户端/服务器报告共 1,440 条 Rust 断言全部通过，21 次计数器自检全部通过（该次全量运行在无变化快速路径修复前执行；修复后 idle 结果见第 5 节重跑）。
- 结果 JSON：`artifacts/object-store-budget.json`（本地生成，不提交）；日志目录：`.tmp/object-store-budget/2026-12-25T01-45-23-050Z/`。
- 总耗时约 37 分钟：非空闲场景约 6 分钟，随后 6 个空闲进程并发等待真实 1,800 秒，最后执行两个负例注入。
- 无变化快速路径修复后单独重跑 30 分钟 idle：`node scripts/verify/object-store-budget.mjs --scenario idle --idle-minutes 30 --runs 3 --out /tmp/echo-budget-idle-30.json`：`PASS`（退出码 0，13/13 脚本断言，6 份报告 459 条 Rust 断言，6 次计数器自检；真实墙钟约 30 分钟），详见第 5 节。

## 运行环境

- macOS 27.3.0（Darwin 27.3.0），arm64，Apple M5，10 核，内存 34,359,738,368 B。
- Node v24.21.0；cargo 1.98.1（797e8a9bc 2026-08-05）；rustc 1.98.1（48a229cea 2026-09-01）。
- 测试二进制使用 `--profile release` 构建；git 分支 `codex/design-object-store-library-sync`，提交 `8d06fb1ad0e9ec75f203b2b963c1e2c4c2e699ee`，工作树有未提交改动。

## 测量架构与口径

- **角色隔离**：每个场景启动一个客户端进程和一个服务器进程；CPU、上下文切换、峰值 RSS、块 I/O 通过 `getrusage(2)` 分别统计。
- **服务器是本地计数替身，不是 RustFS**：`loopback counting stand-in (memory head/claims, temp-file objects/pages; not RustFS)`。head 和 claims 在内存，对象/页写入真实临时文件（暂存文件 + rename）；不包含 TLS、鉴权、桶版本控制、远端网络成本或 RustFS 行为。客户端仍走真实 Core 业务路径、真实本地临时文件和真实 BLAKE3。
- **本地目录口径**：`initial`、`overlap_*`、`contention`、`takeover` 使用紧凑内存控制面，真实执行 Core 控制/身份/发布/预约路径，但本地 SQLite 与本地目录磁盘 I/O 不按字节计数。`idle_*` 使用真实桌面组合根（SQLite、本地目录、真实 BLAKE3 hasher、真实 `RootControlPlane`），但本地控制面和 SQLite 的 I/O 仍未单独按字节计数。
- **计量窗口**：先 `store.reset()`、文件/控制面计数清零并采集 `rusage` 基线，再执行场景；在验证性读取、目录加载、映射核对与计数器自检之前捕获场景计数。场景结束后再次 reset，然后执行正例计数器自检（已知操作序列必须使客户端/服务器计数精确增加）。
- **指标口径**：
  - CPU：`user_s + sys_s`，客户端/服务器分开。
  - 唤醒：本平台 `getrusage(2)` 不能直接测唤醒，记录为 `unavailable`；同时分别记录 `voluntary_ctx_switches + involuntary_ctx_switches`，不能把上下文切换当作唤醒。
  - 峰值内存：`ru_maxrss`，是进程生命周期高水位，不是窗口内独立峰值。
  - 逻辑 I/O 与块 I/O：记录适配器处理的逻辑字节（服务端磁盘读写字节、客户端原件读取、下载暂存、上传缓冲等）以及 `inblock_ops + outblock_ops` 系统块 I/O 操作数。
  - 分阶段哈希：客户端记录 page put/get、content create/open、download verify/restore 的 BLAKE3 输入字节；服务器记录 root write、page put、content create、claim 的 BLAKE3 输入字节；服务器 GET 不重新哈希。
  - 控制请求：`total_requests - content_requests`；同时保留 head/page/root/claim 的逐项计数。
  - 暂存：服务端 staging 写入次数/字节/峰值、客户端 upload buffer 峰值、下载暂存写入/字节/峰值/发布/校验/恢复哈希分别记录。
- **未测量项**：无 NIC 级网络字节计数；loopback TCP 正文由协议适配器统计。没有把请求数推断为 CPU，也没有用零网络流量代替零文件读取。

## 场景结果

### 1. 5 万首独占首发（`initial`，3 次运行）

每首音频 2,048 B，共 102,400,000 B；每批 10,000 首，共 5 批。

| run | wall ms | client CPU s | server CPU s | client RSS B | server RSS B | client ctx | server ctx | client block I/O | server block I/O |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 75811 | 66.162 | 7.675 | 4474208256 | 37584896 | 127835 | 143423 | 0 | 0 |
| 2 | 75004 | 66.873 | 7.587 | 4456955904 | 37666816 | 116189 | 139848 | 0 | 0 |
| 3 | 75194 | 67.117 | 7.523 | 4445519872 | 37634048 | 116074 | 136140 | 0 | 0 |
| 汇总（均值） | 75336 | 66.717 | 7.595 | 4458894677 | 37628587 | 120033 | 139804 | 0 | 0 |

3 次运行下列计数与字节数一致：

- 批次：5 批，每批 10,000 首、20,000 条记录；`remote_version` 依次 2→3→4→5→6；finish 后 `remote_version=7`、`complete=true`、`published_songs=50000`、`pending_songs=0`。
- 请求：总请求 111,877（客户端=服务器），控制请求 11,877；head GET 34 次（条件 head 16 次）；root 写入 7 次（5 批 + start + finish），root 写入字节 6,751 B，`root_writes_changed=0`；page put 2,572 次 / 83,823,994 B，page get 9,264 次 / 334,888,383 B。
- 内容与预约：content create 50,000 次、content open 50,000 次（全部 missing，open 字节 0）；upload 102,400,000 B；**所有 claim 计数均为 0**（read/create/replace/delete/original HEAD 全 0，claim 字节与哈希 0，`server.claims=0`）。没有逐曲 HEAD，没有下载（download stage/publish/verify/restore 全 0）。
- 本地读取：original opens 100,000 次，original read 102,400,000 B；客户端 upload buffer 峰值 2,048 B；下载暂存峰值 0。
- 服务端暂存与磁盘 I/O：staging 写入 52,572 次（50,000 content + 2,572 page），staging 字节 186,223,994 B（= 102,400,000 + 83,823,994），staging 峰值 88,020 B；server disk write 186,223,994 B，server disk read 334,888,383 B。
- 分阶段 BLAKE3 输入量（客户端）：page put 83,823,994 B、page get 334,888,383 B、content create 102,400,000 B、content open 0 B、download verify/restore 0 B；服务器：root write 6,751 B、page put 83,823,994 B、content create 102,400,000 B、claim 0 B。服务器 page GET 哈希 0 B。
- 最终校验：目录 50,000 首、50,000 个 Audio 资源、50,000 个唯一摘要、每个资源单曲且字节/摘要匹配；远端对象字节 186,223,994 B（音频 + 页）；客户端/服务端请求数一致。

预算结论：独占首发零预约请求满足；5 万首首发没有逐文件预约读写、没有逐曲 HEAD、没有下载，上传正文与客户端 content create 哈希各 102,400,000 B，服务端 content create 哈希同为 102,400,000 B；7 次根写入对应 5 批 + start + finish。

### 2. 1 万首全重合异 UUID 双向（`overlap_forward` / `overlap_reverse`，各 3 次运行）

发布端先以独占首发建立 10,000 首（异 UUID/路径），加入端持 10,000 首同内容、不同本地 UUID/路径，通过真实 `Join::preview` / `Join::confirm` 执行加入；发布端 setup 指标在场景窗口前单独统计，不计入下表。

| 场景/run | wall ms | client CPU s | server CPU s | client RSS B | server RSS B | client ctx | server ctx | block I/O (c/s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| forward 1 | 524 | 0.430 | 0.077 | 1367670784 | 13680640 | 3620 | 3612 | 0 / 0 |
| forward 2 | 524 | 0.430 | 0.077 | 1360461824 | 13746176 | 3621 | 3608 | 0 / 0 |
| forward 3 | 524 | 0.432 | 0.075 | 1360674816 | 13778944 | 3624 | 3609 | 0 / 0 |
| reverse 1 | 530 | 0.435 | 0.077 | 1364164608 | 13729792 | 3624 | 3613 | 0 / 0 |
| reverse 2 | 525 | 0.433 | 0.075 | 1366638592 | 13647872 | 3623 | 3609 | 0 / 0 |
| reverse 3 | 522 | 0.431 | 0.074 | 1360510976 | 13746176 | 3623 | 3609 | 0 / 0 |

两个方向、3 次运行计数一致：

- 请求：总请求 3,605（客户端=服务器），控制请求 3,605；head GET 7 次；page get 3,598 次 / 40,001,528 B；page put 0 次；root 写入 0 次 / 0 B。
- **音频零传输、零重复哈希、零逐曲 HEAD**：content open/create 均为 0，open/upload 字节均为 0，content open/create 哈希均为 0；original HEAD 0 次；claim 读/建/替换/删均为 0；original opens/read 0 B；download stage/publish/verify/restore 均 0；服务端 staging 0。
- 分阶段哈希：客户端仅 page get 哈希 40,001,528 B（与 page get 字节一致），page put/content/download 哈希 0；服务端 root/page put/content/claim 哈希均 0，服务器 page GET 哈希 0。
- 最终校验：10,000 首全部 `reuse`（10,000 项、总字节 20,480,000 B），upload/download 均为 0；10,000 条映射全部 `matched_local=matched_shared=confirmed=audio_match=10000`、0 mismatch；本地文件列表不变；目录 10,000 首/10,000 Audio 资源/10,000 唯一摘要。

预算结论：1 万首全重合异 UUID 双向加入音频 0 B、重复哈希 0 B、逐曲 HEAD 0 次、预约 0 次；仅元数据页读取 40,001,528 B 与 page get 哈希 40,001,528 B。

### 3. 正常竞争（`contention`，3 次运行）

两端并发导入同一摘要（1 首、2,048 B、本地 UUID 不同），使用真实 `Import::run`、`UploadClaims`、`Publisher`；落败方按可重试错误退避后映射到胜者共享 UUID。

| run | wall ms | client CPU s | server CPU s | client RSS B | server RSS B | client ctx | server ctx | winner | attempts (a/b) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- |
| 1 | 5 | 0.003 | 0.003 | 10043392 | 6389760 | 72 | 103 | a | 1 / 1 |
| 2 | 5 | 0.003 | 0.003 | 10125312 | 6438912 | 71 | 92 | b | 1 / 1 |
| 3 | 4 | 0.003 | 0.003 | 10108928 | 6438912 | 72 | 100 | b | 1 / 1 |

3 次运行计数一致：

- 请求：总请求 66（客户端=服务器），控制请求 65；head GET 25 次（条件 19 次）；page put 8 次 / 2,864 B，page get 12 次 / 4,296 B；root 写入 1 次 / 1,040 B。
- 预约：claim 请求 19 次（read 11、create 2、replace 1、delete 1、original HEAD 4）；claim 读字节 4,536 B、写字节 947 B、哈希 947 B。
- 内容与本地读取：content create 1 次、content open 0 次、upload 2,048 B、open 字节 0；original opens 1 次、read 2,048 B；客户端 upload buffer 峰值 2,048 B；staging 写入 9 次 / 4,912 B / 峰值 2,048 B；server disk read 4,296 B、write 4,912 B。
- 分阶段哈希（客户端）：page put 2,864 B、page get 4,296 B、content create 2,048 B、content open 0、download 0；服务器：root 1,040 B、page put 2,864 B、content create 2,048 B、claim 947 B。
- 最终校验：目录 1 首、1 个 Audio 资源、单资源单曲；两端映射均确认到唯一共享 UUID；只有一方发送正文（`content_creates=1`、`content_upload_bytes=2048`）；无 `content_create_changed`；无下载。

预算结论：正常竞争仅一个正文创建/上传 2,048 B，最终单一资源/共享歌曲；预约请求有界（19 次，含重试/接管检查），没有重复创建同一唯一匹配歌曲。

### 4. 故障接管（`takeover`，3 次运行）

A 取得真实 claim、通过 guard 写入前置检查后在发送正文前失败并停止续约；B 复用同一 `TransferState` 观察真实 TTL+margin 等待后按条件替换 claim 并发布；A 之后恢复并映射到 B 的共享 UUID。

| run | wall ms | client CPU s | server CPU s | client RSS B | server RSS B | client ctx | server ctx | takeover wait ms | original opens |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 1126 | 0.008 | 0.008 | 9814016 | 6340608 | 69 | 79 | 1110 | 1 |
| 2 | 1126 | 0.009 | 0.009 | 9912320 | 6324224 | 67 | 75 | 1108 | 1 |
| 3 | 1129 | 0.010 | 0.009 | 9863168 | 6307840 | 67 | 77 | 1110 | 1 |

3 次运行计数一致：

- 请求：总请求 63（客户端=服务器），控制请求 62；head GET 25 次（条件 16 次）；page put 4 次 / 1,432 B，page get 16 次 / 5,728 B；root 写入 1 次 / 1,040 B。
- 预约：claim 请求 16 次（read 10、create 1、replace 2、delete 1、original HEAD 2）；claim 读字节 3,600 B、写字节 1,327 B、哈希 1,327 B；`failing_transfer_calls=1`，首次等待 `waiting=true`、`failed=false`。
- 内容与本地读取：content create 1 次、content open 0 次、upload 2,048 B、open 字节 0；original opens 1 次、read 2,048 B；客户端 upload buffer 峰值 2,048 B；staging 写入 5 次 / 3,480 B / 峰值 2,048 B；server disk read 5,728 B、write 3,480 B。
- 分阶段哈希（客户端）：page put 1,432 B、page get 5,728 B、content create 2,048 B、content open 0、download 0；服务器：root 1,040 B、page put 1,432 B、content create 2,048 B、claim 1,327 B。
- 最终校验：目录 1 首、1 个 Audio 资源、单资源单曲；A/B 映射均确认到 B 的共享 UUID；只有 1 次 content create/upload；无 `content_create_changed`；无下载。

预算结论：接管前等待真实 1,108–1,110 ms（≥ 1,100 ms 断言）；条件替换成功（create=1、replace=2、read=10、delete=1），最终仅一个有效资源/共享歌曲，未重复发送正文。

### 5. 空闲 30 分钟与启用/关闭对照（`idle_enabled` / `idle_disabled`，各 3 次运行）

修复无变化快速路径后实际执行：

```sh
node scripts/verify/object-store-budget.mjs --scenario idle --idle-minutes 30 --runs 3 --out /tmp/echo-budget-idle-30.json
```

- 结果：`PASS`（退出码 0），13/13 条脚本断言通过，6 份报告共 459 条 Rust 断言全部通过（enabled 77 条/次、disabled 76 条/次），6 次计数器自检全部通过；实际墙钟约 30 分钟（真实 `sleep`，无虚拟时间）。
- 结果 JSON：`/tmp/echo-budget-idle-30.json`；日志目录为 `.tmp/object-store-budget/2026-12-25T02-44-37-685Z/`。

3 个 enabled 与 3 个 disabled 客户端进程并发等待各自真实 1,800 秒；每个进程独立记录实际睡眠与窗口指标。窗口内没有注入任何 runtime 事件、定时器或轮询；空闲后每个进程执行一次 `ManualSync` 对照。

| 场景/run | wall ms | slept s | client CPU s | server CPU s | client RSS B | server RSS B | client ctx | server ctx | 请求/连接 | hasher/observer | 原始文件 opens/read |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| enabled 1 | 1800009 | 1800.009463 | 0.000036 | 0.000081 | 15777792 | 6094848 | 1 | 1 | 0 / 0 | 0 / 0 | 0 / 0 B |
| enabled 2 | 1800010 | 1800.010046 | 0.000044 | 0.000100 | 15712256 | 6094848 | 1 | 1 | 0 / 0 | 0 / 0 | 0 / 0 B |
| enabled 3 | 1800007 | 1800.007701 | 0.000053 | 0.000092 | 15794176 | 6094848 | 1 | 1 | 0 / 0 | 0 / 0 | 0 / 0 B |
| disabled 1 | 1800008 | 1800.008235 | 0.000044 | 0.000077 | 15695872 | 6094848 | 1 | 1 | 0 / 0 | 0 / 0 | 0 / 0 B |
| disabled 2 | 1800004 | 1800.004892 | 0.000041 | 0.000087 | 15728640 | 6094848 | 1 | 1 | 0 / 0 | 0 / 0 | 0 / 0 B |
| disabled 3 | 1800006 | 1800.006046 | 0.000029 | 0.000078 | 15826944 | 6144000 | 1 | 1 | 0 / 0 | 0 / 0 | 0 / 0 B |

空闲窗口内 6 次运行全部为：总请求 0、head/page/root/claim 请求 0、连接 0、hasher 调用 0、状态观察回调 0、原始文件打开/读取 0、下载暂存/发布 0、staging 0、block I/O 0；客户端/服务器上下文切换均为 1 次（阈值 ≤ 8）；CPU 均低于 0.0001 s（阈值 100 ms）；状态为 `Idle`（enabled）或 `Disabled`（disabled）。`idle_wall_ms` 与 `idle_slept_seconds` 均达到 1,800 秒窗口。

空闲后手动同步对照：

- **enabled**：`ManualSync` 返回 `Started(1)`，`wait` 返回 `Synced { version: 100 }`，状态回到 `Idle`；实际只发起 1 个请求：1 次 head GET（非条件；0 次 page GET、0 次 claim read）；content upload/open、root 写入、原始文件 opens/read、hasher 调用、下载暂存/发布、全部哈希字节均为 0；客户端/服务器请求数均为 1 且一致。
- **disabled**：`ManualSync` 返回 `Ignored(Disabled)`，`wait` 返回 `Idle`，状态保持 `Disabled`；连接、请求、head/page/claim、hasher、原始文件 opens/read、暂存全部为 0。

预算结论：空闲 30 分钟窗口满足零请求、零扫描/哈希/文件读取、无周期唤醒（本平台以 1 次上下文切换与近零 CPU 记录，唤醒本身不可直接测量）；关闭与启用对照明确：启用执行真实一轮同步，且无变化时仅执行 1 次 head GET（满足 OS-06「至多一次目录版本检查」与设计 §8.1 普通无变化检查短路），不读取 page/claim/音频正文、不写业务数据；关闭完全忽略。

## 负例注入与计数器正反例

两个负例均使用独立的小规模 `initial` 场景（`songs=min(50000,8)=8`、`batch=4`、`audio=128 B`），客户端必须非零退出且日志包含指定标记；脚本将非零退出与标记同时作为通过条件。

| 负例 | 注入 | 期望 | 实际退出码 | 标记 | 服务器退出码/超时 | 结论 |
| --- | --- | --- | ---: | --- | --- | --- |
| `over-budget` | 在独占首发结束后额外注入 1 次 `read_claim` | 非零退出且包含 `budget violation` | 101 | 找到 | 0 / 否 | 通过 |
| `counter-failure` | 服务器在 `counter-failure` 模式把 claim read/create 计数清零 | 非零退出且包含 `counter self-check failed` | 101 | 找到 | 0 / 否 | 通过 |

- `over-budget` 实际错误：`object-store budget benchmark failed: budget violation: claims.server.requests: expected 0, actual 1; ...`，说明零预约断言可被真实计数触发。
- `counter-failure` 实际错误：`object-store budget benchmark failed: counter self-check failed: server claim_creates: expected 1, actual 0; server claim_reads: expected 2, actual 0`，说明正例自检能识别计数失效，不会假绿。
- 每个正常场景结束后的正例自检均通过（全量 21/21；修复后 idle 重跑 6/6）；脚本同时断言每份报告 `client.total_requests == server.total_requests`。

## 脚本断言汇总

全量运行 25/25 条断言通过；修复无变化快速路径后 idle 单独运行 13/13 条断言通过，包括：

- 报告完整性：全量 21 份报告、7 个场景、每场景 3 次运行；所有 Rust checks 为 true（1,440 条）；21 次计数器自检通过；修复后 idle 重跑 6 份报告（2 个场景各 3 次），459 条 Rust checks（enabled 77 条/次、disabled 76 条/次），6 次自检通过；所有报告客户端/服务器请求数一致；服务器后端声明为 loopback counting stand-in。
- `initial`：零 claims（服务端与客户端各计数）、每首一次 content create/upload/哈希、无逐曲 HEAD/下载、暂存与磁盘 I/O 等式。
- `overlap_forward` / `overlap_reverse`：零音频传输/哈希、零 claims、仅元数据页请求、10,000 条映射全部确认、本地文件不变。
- `contention`：单一正文创建/上传、单一资源/共享歌曲、映射与尝试次数、claim 有界。
- `takeover`：条件替换（create=1/replace≥2/read≥2/delete≤1）、单一资源/共享歌曲、真实等待 ≥1,100 ms、原始文件仅打开一次、单一根写入。
- `idle_*`：真实 1,800 秒窗口、零请求/零连接/零 hasher/零 observer/零文件；上下文切换 ≤8、CPU ≤100 ms；enabled 后手动同步仅 1 次 head GET（客户端/服务器请求数均 == 1）、0 page GET、0 claim、0 root/content/音频/哈希/文件读取；disabled 后手动同步完全 no-op。
- 负例：两个注入均非零退出且匹配标记。

## 预算结论

1. **5 万首独占首发**：零预约请求（所有 claim 计数与 claim 哈希为 0，`server.claims=0`），7 次根写入（5 批 + start + finish），5 万次 content create、102,400,000 B 上传正文、102,400,000 B 客户端 content create 哈希、102,400,000 B 服务端 content create 哈希；没有逐曲 HEAD 或下载。
2. **1 万首全重合异 UUID 双向**：音频上传/下载 0 B、重复哈希 0 B、逐曲 HEAD 0 次、预约 0 次；仅元数据页读取 40,001,528 B（page get 哈希同量）；两方向均 10,000 条身份映射确认。
3. **正常竞争**：仅一方创建并上传 2,048 B 正文；最终单一资源/共享歌曲，两端映射均确认；预约请求 19 次（含 create/replace/delete/original HEAD）。
4. **故障接管**：真实等待 1,108–1,110 ms 后条件替换；最终单一资源/共享歌曲；只有一次正文上传；预约 16 次。
5. **空闲与启用/关闭对照**：30 分钟窗口零请求、零扫描/哈希/文件读取，客户端/服务器上下文切换均为 1、CPU 近零；启用后手动同步仅 1 次 head GET（0 page/claim/root/音频/哈希/文件读取，满足 OS-06 至多一次目录版本检查），关闭后完全忽略。
6. **负例**：超预算与计数器失效均以退出码 101 失败并带指定标记，证明断言与自检不是假绿。

## 已知缺失与风险

- **唤醒不可直接测量**：`getrusage(2)` 仅提供上下文切换；报告记录 `wakeups=unavailable`，用客户端/服务器上下文切换辅助观察，不能等同于唤醒计数。
- **服务器不是 RustFS**：本地回环计数替身不含 TLS、鉴权、桶版本控制、签名、S3 分段/条件语义或远端网络成本；结果不能代替真实 RustFS 上的性能验收（真实 RustFS 三客户端见 `notes/object-store-three-clients.md`）。
- **大场景本地目录 I/O 未按字节计数**：`initial`/`overlap`/`contention`/`takeover` 使用紧凑内存控制面，未模拟 SQLite/本地目录的磁盘 I/O；`idle` 使用真实桌面组合根但 SQLite/本地控制面 I/O 仍未单独按字节统计。
- **峰值 RSS 是高水位**：`max_rss_bytes` 是进程生命周期高水位，不是场景窗口内峰值；`initial` 客户端峰值约 4.45 GB（十进制），服务端约 37.6 MB，均如实记录，未隐藏或归因。
- **50 万/5 万规模的内存风险**：`initial` 客户端峰值约 4.45 GB 表明 5 万首基准客户端（包含测试 fixture、Core 目录与本地映射结构）内存较高；本任务只记录该事实，未将其当作生产进程常驻内存承诺。
- **loopback 网络计数口径**：正文与控制请求由协议适配器计数，不是 NIC 计数器；不包含内核网络栈/TLS 成本。
- 6.2 测量未包含后续新增的[持续负载](object-store-sustained.md)和[长期分散提交](object-store-long-lived.md)，两者分别用独立命令执行。
- **采样规模**：竞争/接管为 1 首/2,048 B 的小规模确定性测试，绝对 CPU 时间主要反映固定开销；不覆盖大并发或弱网。

## 6.2 实施时为后续任务预留的接口

- 脚本已保留 `--scenario sustained`、`--scenario long-lived` 分支（6.2 当时明确报 reserved，不会静默成功；后续已分别在 6.3、6.6 接入，见[持续负载](object-store-sustained.md)和[长期分散提交](object-store-long-lived.md)记录）；`--commits`、`--page-kib` 已解析并写入报告 `config` 与 `methodology.reserved_options`。
- Rust 入口 `crates/echo-desktop/tests/object_store_budget.rs` 的 `ECHO_BUDGET_SCENARIO` 分发与 `object_store_budget/` 模块化结构可直接新增场景模块；公共能力已可复用：
  - 独立客户端/服务器进程编排与 `ECHO_BUDGET_*` 环境变量；
  - loopback 计数服务器（head/claims/objects/pages、暂存、rusage 窗口、counter self-check、负例注入）；
  - `scenarios.rs` 的 `Device`/`seed_local`/`capture_server`/`verify_mappings`/`ensure_self_check`/报告结构；
  - `contention` 的并发导入/预约/接管测试骨架；
  - `idle` 的真实桌面组合根装配方式（可复用于 sustained/long-lived 的真实本地目录/SQLite 负载）。
- 6.3 可新增 `sustained` 场景模块（双端同曲/同页异曲/跨分片播放、批量 vs 逐次提交、断网/删除再加入/显式维护、桶版本/预约条件删除能力）并复用同一报告与断言框架；6.6 可新增 `long-lived` 场景模块并消费 `--commits`/`--page-kib`，复用 `--runs`、`--profile`、`--out` 和资源/哈希/暂存/块 I/O 口径。

## 验收中修复的生产缺陷

- `crates/echo-core/src/application/object_store/incremental/import/prepare.rs`：并发 `Import::run` 中落败方可能已把 candidate 标记为 admitted/resolved（例如竞争设备先发布同摘要），随后入站页应用时 `incoming_song` 在 `local_songs` 中找不到该本地歌曲，导致永久 `IncrementalError::Pending`。现改为在 candidate 不存在时回退读取本地目录 `RecordKind::Song` 记录作为本地 after-image。该修复经 15 次竞争压力复跑（测试阶段）与本次 3 次 contention 验收通过，`object_store_incremental`、`object_store_retry`、`echo-object-store` 的 `concurrent_import` 回归通过。
- `crates/echo-desktop/src/runtime/object_store/round/mod.rs` 与 `crates/echo-core/src/domain/object_store/journal.rs`：为正常模式增加无变化快速路径。在 `execute` 取到 head snapshot 并确认 Normal/initial_publish.complete/library_id+generation 匹配后，仅当本地 `Recovery` frontier 与 head 的 version/digest 完全一致（`observed == version`、`observed_digest == Digest(head.encode())`、`complete == Some(version)`）且没有任何待办（writer pending/frozen、candidates、artist_edits、deletions、playlist waiting、predecessors 全空）时直接返回 `Synced`；返回前重新读取本地 replay 并重建 `Recovery`，与 `env.recovered` 不一致则回退完整增量路径，避免读取 head 期间并发本地提交被快速路径吞掉。

## 回归与静态检查（本次实际执行）

- 完整预算命令（无变化快速路径修复前执行）：`node scripts/verify/object-store-budget.mjs --songs 50000 --idle-minutes 30 --runs 3`：PASS（25/25 断言，退出码 0；实际墙钟约 37 分钟）。
- 分场景 smoke（最终源码拆分后）：`node scripts/verify/object-store-budget.mjs --songs 50 --idle-minutes 0 --runs 2`：PASS（25/25 断言，退出码 0；7 个场景各 2 次运行、2 个负例注入均按预期）。
- 拆分后语法检查：`node --check scripts/verify/object-store-budget.mjs` 及 `scripts/verify/object-store-budget/` 下全部 7 个 `.mjs` 辅助模块均通过。
- 源文件行数（拆分后）：入口 `scripts/verify/object-store-budget.mjs` 163 行（≤500）；`scripts/verify/object-store-budget/` 下 `assertions.mjs` 408、`constants.mjs` 8、`environment.mjs` 31、`options.mjs` 159、`process.mjs` 213、`scenarios.mjs` 191、`summary.mjs` 179；全部 ≤1000 行。本轮修改的 `round/mod.rs` 402、`journal.rs` 588、`idle.rs` 868、`object_store_runtime/scenarios.rs` 325、`object_store_runtime/support/store.rs` 497 也均 ≤1000 行。
- 无变化快速路径修复后 idle smoke：`node scripts/verify/object-store-budget.mjs --scenario idle --idle-minutes 0 --runs 2 --out /tmp/echo-budget-idle-smoke.json`：PASS（13/13 断言，退出码 0；enabled 每次 77 条 Rust checks、disabled 每次 76 条）。
- 无变化快速路径修复后真实 30 分钟 idle：`node scripts/verify/object-store-budget.mjs --scenario idle --idle-minutes 30 --runs 3 --out /tmp/echo-budget-idle-30.json`：PASS（13/13 断言，退出码 0；6 份报告 459 条 Rust 断言，6 次自检；真实墙钟约 30 分钟）。
- `cargo test -p echo-core --test object_store_join`：13 passed（40.61s）。
- `cargo test -p echo-core --test object_store_protocol`：7 passed（0.71s）。
- `cargo test -p echo-core --test object_store_incremental`：9 passed（7.52s）。
- `cargo test -p echo-core --test object_store_retry`：14 passed（9.42s）。
- `cargo test -p echo-object-store --test concurrent_import`：10 passed（10.37s）。
- `cargo test -p echo-desktop --test object_store_runtime`：22 passed（13.87s；含新增「已收敛手动同步仅一次 head 检查」「待办 favorite 不走快速路径」「读取 head 期间本地提交回退完整路径」回归）。
- `cargo test --workspace --test arch`：全部 arch 测试二进制通过。
- `cargo fmt --all --check`：通过。
- `cargo clippy -p echo-desktop --all-targets --all-features -- -D warnings`：通过。
- `node --check scripts/verify/object-store-budget.mjs` 及 `scripts/verify/object-store-budget/*.mjs`：通过。

## 本次新增/修改文件

- 新增 `scripts/verify/object-store-budget.mjs`（入口，163 行）与 `scripts/verify/object-store-budget/` 下辅助模块（`constants.mjs`、`options.mjs`、`environment.mjs`、`process.mjs`、`scenarios.mjs`、`summary.mjs`、`assertions.mjs`）：CLI 解析、环境采集、构建与子进程编排、场景运行、报告聚合、断言与负例注入；CLI 行为、JSON schema、输出文本与断言与拆分前一致。
- 新增 `crates/echo-desktop/tests/object_store_budget.rs` 与 `crates/echo-desktop/tests/object_store_budget/` 下 Rust 基准模块（`wire.rs`、`metrics.rs`、`server.rs`、`client.rs`、`control.rs`、`scenarios.rs`、`initial.rs`、`overlap.rs`、`contention.rs`、`contention/takeover.rs`、`idle.rs`）。
- 修改 `crates/echo-desktop/src/runtime/object_store/round/mod.rs`：正常模式无变化快速路径（含返回前重新读取本地 replay 校验并发提交）。
- 修改 `crates/echo-core/src/domain/object_store/journal.rs`：新增 `Recovery::has_pending_work`（覆盖 writer pending/frozen、candidates、artist_edits、deletions、playlist waiting、predecessors）。
- 修改 `crates/echo-desktop/tests/object_store_budget/idle.rs`：收紧 post-idle 手动同步断言为 1 次 head GET、0 page/claim/root/content/音频/哈希/文件读取，disabled 全 0。
- 修改 `crates/echo-desktop/tests/object_store_runtime/scenarios.rs` 与 `support/store.rs`：新增已收敛手动同步一次 head 检查、待办 favorite 回退完整路径、读取 head 期间并发本地提交回退完整路径的回归测试及 head 阻塞夹具。
- 修改 `scripts/verify/object-store-budget/assertions.mjs`：同步收紧 idle 后手动同步的脚本断言。
- 修改 `crates/echo-desktop/Cargo.toml`：为基准测试增加 `blake3` 与 Unix-only `libc` dev-dependency（仅测试使用）。
- 修改 `crates/echo-core/src/application/object_store/incremental/import/prepare.rs`：并发导入 `incoming_song` 回退读取本地目录记录（上述生产缺陷修复）。
- 新增 `openspec/changes/design-object-store-library-sync/notes/object-store-budget.md`（本记录）。
- 未编辑 `openspec/changes/design-object-store-library-sync/tasks.md`，未提交 commit，未提交 `artifacts/object-store-budget.json` 或 `.tmp` 日志。
