# 对象存储持续负载验收（2026-12-25）

对应任务 6.3（OS-05、OS-06、OS-09，并复用 OS-02/08/10 的计数与报告口径）。在仓库根目录实际执行：

```sh
node scripts/verify/object-store-budget.mjs --scenario sustained --runs 3
```

- 结果：`PASS`（退出码 0），12/12 条脚本断言通过；3 份报告各 360 条 Rust 断言全部通过（共 1,080 条），3 次正例计数器自检通过；两个负例注入 `over-budget`、`counter-failure` 均以退出码 101 失败并带指定标记。
- 结果 JSON：`artifacts/object-store-sustained.json`（本地生成，不提交）；日志目录为 `.tmp/object-store-budget/<timestamp>/`（不提交）。
- 运行时间：3 次场景墙钟分别 13,799 / 14,300 / 13,298 ms，汇总均值 13,799 ms；每份报告包含 11 个子用例（3 布局 × 2 模式 + 断网重连 + 删除再加入 + 3 个维护子用例）。

## 运行环境

- macOS 27.3.0（Darwin 27.3.0），arm64，Apple M5，10 核，内存 34,359,738,368 B。
- Node v24.21.0；cargo 1.98.1（797e8a9bc 2026-08-05）；rustc 1.98.1（48a229cea 2026-09-01）。
- 测试二进制使用 `--profile release` 构建；git 分支 `codex/design-object-store-library-sync`，提交 `8d06fb1ad0e9ec75f203b2b963c1e2c4c2e699ee`，工作树有未提交改动。
- 生成时间：`2026-12-25T04:24:27.481Z`。

## 固定夹具与测量口径

- **固定五首夹具，不按 `--songs` 生成**：夹具 `songs=5`，每首音频 2,048 B，共 10,240 B；本次 `--songs` 默认值 `50000` 仅记录为 `requested_songs_option=50000`，报告 `relation_to_songs` 明确说明“fixed five-song fixture … does not generate --songs songs”。两设备通过真实首次发布、加入与身份映射确认流程建立关联。
- **三种关系**：
  - `same_song`：两端都播放共享曲目 S0（同一 Statistics 记录、同一页槽）。
  - `same_page`：A 播放 S0、B 播放 S1；两首 Statistics 键哈希到同一页槽（slot 172），但保留两条 Statistics 记录。
  - `cross_shard`：A 播放 S0、B 播放 S2；哈希到不同页槽（slot 172 / 233），保留两条记录、两个页。
- **真实 Core 双写端**：两个独立 `LocalControl`/`RealFiles` 设备连接同一回环计数服务器；每端每组播放 1,000 次，共 2,000 次。每次播放走真实本地播放路径：`LocalControl::record_playback` 构造 `PlayStatsRecord`、递增设备桶/revision/HLC、写入 `StateKind::PlaybackEvent` 并提交本地目录；之后经真实 `Incremental::refresh` / `admit_edits` / `publish_ready` / `Publisher` 发布，不能用脚本手写最终计数。
- **逐次发布与批量提交**：`per_play` 使用 `BatchWindow::new(1, 0ms)` 并在每次播放后显式 flush；`batch` 使用默认 `BatchWindow(32, 500ms)`，仅由 `SavedPlays`/`Sync` 事件驱动，无定时器轮询。三种布局两种模式均断言 `scheduled_timers=0`、`deadline_events=0`、`sync_events=2`。
- **计数与窗口**：前向测试先清零计数并采集 `rusage` 基线，场景结束（含 settle）后、验证性读取前抓取计数；`client_stats` 与 `server_stats` 请求数相等。CPU、上下文切换、峰值 RSS、块 I/O 复用 6.2 的 `getrusage(2)` 口径（峰值 RSS 为进程生命周期高水位；唤醒不可直接测量）。
- **服务器仍是本地计数替身**：`loopback counting stand-in`，head/claims 在内存，对象/页为真实临时文件；维护操作（list/head/read/delete/multipart/versions）与 claim 条件删除拒绝由回环协议模拟，不是 RustFS。

## 每次运行总览

| run | wall ms | client CPU s | server CPU s | client RSS B | server RSS B | total requests (client/server) | Rust checks | 自检 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 1 | 13799 | 18.434 | 4.221 | 297189376 | 13615104 | 73400 / 73400 | 360 passed | ok |
| 2 | 14300 | 19.711 | 4.243 | 299712512 | 13451264 | 74304 / 74304 | 360 passed | ok |
| 3 | 13298 | 17.766 | 4.229 | 299089920 | 13615104 | 73830 / 73830 | 360 passed | ok |
| 均值 | 13799 | 18.637 | 4.231 | 298663937 | 13560491 | 73845 / 73845 | — | — |

全部 3 次运行的最终校验一致：目录 5 首、5 个 Audio 资源、5 个唯一摘要、每资源单曲、音频 10,240 B；head `Normal`、`initial_complete=true`、version 5、head 字节 1,042；远端最终对象 16 个（5 content + 11 pages + 1 head），`claims=0`；客户端/服务器请求数一致。

## 布局 × 模式结果（逐 run）

每行均为 2,000 次真实播放（每端 1,000 次），且 `stats_consistent=true`、`catalog_consistent=true`、`zero_audio_transfer=true`、`content_requests=0`、`content_upload_bytes=0`、`content_open_bytes=0`、`final_pending=false`、`final_frozen=false`、`final_remaining=0`、`receipts_after` 含两写端回执、`root_writes_ok` 等于成功根写入数。所有 `batch` 行 `flushes=62`，所有 `per_play` 行 `flushes=2000`。

| run | 布局 | 模式 | root ok / total / changed | root write B | page puts / B | page gets / B | total req | retries / conflict | retry req | retry read B | retry write B | wall ms | receipts (A/B) |
| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 1 | same_song | per_play | 2000 / 2462 / 462 | 2895849 | 7884 / 2628166 | 4986 / 1662198 | 23574 | 1750 / 1750 | 9102 | 1654859 | 699325 | 4282 | 1001 / 1000 |
| 1 | same_song | batch | 64 / 68 / 4 | 92049 | 174 / 57886 | 144 / 47948 | 576 | 23 / 23 | 109 | 20605 | 8427 | 167 | 33 / 32 |
| 1 | same_page | per_play | 2000 / 2535 / 535 | 2895751 | 7866 / 2951995 | 5176 / 1942724 | 23870 | 1714 / 1714 | 9628 | 1928453 | 859536 | 4229 | 1001 / 1000 |
| 1 | same_page | batch | 64 / 67 / 3 | 92049 | 170 / 63523 | 140 / 52410 | 561 | 21 / 21 | 93 | 20119 | 6571 | 169 | 33 / 32 |
| 1 | cross_shard | per_play | 2000 / 2429 / 429 | 2895965 | 7818 / 3676823 | 5158 / 2359543 | 23578 | 1738 / 1738 | 9078 | 2336017 | 777529 | 4082 | 1001 / 1000 |
| 1 | cross_shard | batch | 64 / 66 / 2 | 92049 | 168 / 78361 | 138 / 64069 | 552 | 20 / 20 | 82 | 22667 | 4761 | 155 | 33 / 32 |
| 2 | same_song | per_play | 2000 / 2581 / 581 | 2895616 | 7846 / 2615138 | 5348 / 1782739 | 24126 | 1700 / 1700 | 10024 | 1760726 | 906201 | 4381 | 1001 / 1000 |
| 2 | same_song | batch | 64 / 66 / 2 | 92049 | 180 / 59818 | 136 / 45278 | 574 | 26 / 26 | 98 | 19930 | 4209 | 168 | 33 / 32 |
| 2 | same_page | per_play | 2000 / 2537 / 537 | 2895799 | 7822 / 2935719 | 5096 / 1912741 | 23677 | 1683 / 1683 | 9507 | 1898470 | 850956 | 4293 | 1001 / 1000 |
| 2 | same_page | batch | 64 / 66 / 2 | 92049 | 170 / 63523 | 136 / 50908 | 554 | 21 / 21 | 83 | 18619 | 4380 | 163 | 33 / 32 |
| 2 | cross_shard | per_play | 2000 / 2510 / 510 | 2895704 | 7812 / 3673897 | 5511 / 2508806 | 24114 | 1719 / 1719 | 9832 | 2469285 | 947883 | 4399 | 1001 / 1000 |
| 2 | cross_shard | batch | 64 / 72 / 8 | 92049 | 154 / 71773 | 166 / 75688 | 570 | 13 / 13 | 127 | 28639 | 19045 | 169 | 33 / 32 |
| 3 | same_song | per_play | 2000 / 2581 / 581 | 2895812 | 7832 / 2610847 | 5216 / 1738878 | 23894 | 1669 / 1669 | 9835 | 1724202 | 871399 | 4309 | 1001 / 1000 |
| 3 | same_song | batch | 64 / 66 / 2 | 92049 | 170 / 56551 | 136 / 45278 | 554 | 21 / 21 | 83 | 16601 | 4209 | 164 | 33 / 32 |
| 3 | same_page | per_play | 2000 / 2521 / 521 | 2895568 | 7824 / 2936236 | 5052 / 1896172 | 23609 | 1690 / 1690 | 9396 | 1884905 | 824444 | 4018 | 1001 / 1000 |
| 3 | same_page | batch | 64 / 68 / 4 | 92049 | 182 / 68031 | 144 / 53912 | 592 | 27 / 27 | 121 | 26130 | 8763 | 163 | 33 / 32 |
| 3 | cross_shard | per_play | 2000 / 2478 / 478 | 2895900 | 7790 / 3663595 | 5395 / 2458907 | 23900 | 1722 / 1722 | 9559 | 2421266 | 891719 | 3775 | 1001 / 1000 |
| 3 | cross_shard | batch | 64 / 68 / 4 | 92049 | 180 / 84007 | 148 / 68253 | 592 | 26 / 26 | 122 | 32497 | 9519 | 162 | 33 / 32 |

要点：

- **批量提交显著降低根提交与元数据重写**：每次运行三布局合计请求数 `per_play` 约 71.0k（23,574+23,870+23,578）降至 `batch` 约 1.7k（576+561+552），降幅约 97.6%；根写入从约 2.4k–2.6k 降至 66–72；根写入字节从约 2.90 MB 降至 92,049 B；page put 从约 7,800 次/约 2.6–3.7 MB 降至 154–182 次/56–84 KB。两模式最终统计与目录均一致且无音频传输；无空闲定时器唤醒。
- **同页冲突确实出现且可解释**：`same_song` 与 `same_page` 的 `same_page_conflict=true`，`same_page_retry_own_slot_reads` 每 run 2,482–2,699（per_play）/25–35（batch），冲突来自两端 Statistics 键命中同一页槽；`cross_shard` 的 `same_page_conflict=false`（不同槽），但仍存在共享根 head 竞争，故仍有根写入失败/重试（per_play 429–592 次 changed，batch 2–8 次）。`same_page` 的解释明确记录槽位共享与重读自有槽。
- **批量提交也降低重试代价**：同页/同曲 `per_play` 每 run 重试 1,669–1,750 次、额外读 1.65–1.93 MB、额外写 0.70–0.91 MB；`batch` 为 21–27 次、额外读 16.6–26.1 KB、额外写 4.2–8.8 KB；`cross_shard` 同口径重试额外字节同样大幅下降。
- **逐写端计数正确**：三布局两模式的每写端计数均为 A=1,000、B=1,000，歌曲总计 2,000；`same_song` 为 1 条 Statistics 记录/1 页，`same_page` 为 2 条记录/1 页，`cross_shard` 为 2 条记录/2 页；`head_bytes` 从 1,042 增至 `per_play` 1,452 / `batch` 1,442。
- **重试/恢复统计**：`lost_response_recoveries=0`（布局无丢响应注入）；冲突恢复与重试均来自真实 `Publisher` 条件 head/PUT 竞争与 `Incremental::resume`。

## 逐设备拆分统计评估结论

- 结论：**不进一步拆分每设备 Statistics 记录；保持 v1 每歌曲一条 Statistics 记录 + per-writer counter buckets**（`worth_further_evaluation=false`、`v1_model_changed=false`，报告 `conclusion` 明确记录 `keep the v1 per-song statistics record with per-writer counter buckets; splitting statistics per device is not worth further evaluation for v1`）。
- 证据：
  - 同页冲突已在 `same_song`/`same_page` 观察到（`same_page_conflict=true`；每 run `same_page_retry_own_slot_reads` 25–2,699，重试额外读写约 0.02–2.7 MB），但 `cross_shard` 即使没有同页冲突，仍因共享根 head 竞争产生 429–592 次（per_play）根写入失败/重试；拆分设备记录不能消除根提交竞争。
  - 批量提交将三布局合计总请求从约 71.0k 降至约 1.7k（约 -97.6%），根提交从约 2.4k–2.6k 降至 66–72；说明主要成本是根提交/页重写频率，而不是单条 Statistics 记录宽度。
  - 当前 per-writer buckets 已精确保留各设备计数（A=1,000、B=1,000），汇总一致；拆分为每设备记录会成倍增加记录/页数并引入跨设备聚合与更多页冲突，收益证据不足。
- 该结论不改变 v1 统计模型；仅作为后续优化是否值得立项的证据。

## 断连/重连与未确认恢复

`disconnect` 子用例两端顺序执行真实播放与提交，期间注入 4 次断连/4 次重连，包含离线播放、延迟 flush 与 2 次确认响应丢失；随后 settle 双端：

| 指标 | 3 次运行结果（每次一致） |
| --- | --- |
| 总播放 / 两端本地播放事件 | 2,000 / A=1,000、B=1,000 |
| 断连 / 重连 / 离线播放 / 延迟 flush | 4 / 4 / 360 / 9 |
| 丢响应恢复（lost response recoveries） | 2 |
| root 写入 ok / changed | 57 / 0（无根冲突重试） |
| 总请求 / 重试请求 / 重试读 / 重试写 | 303 / 6 / 1,270 B / 0 B |
| 回执（A/B） | 30 / 28 |
| 最终 pending / frozen / remaining | false / false / 0 |
| 统计一致 / 零音频传输 | true / true |
| 对象计数 | 130（5 content + 125 pages + head），`bytes=52,800 B` |
| wall ms | 210–227 ms |

结论：断连/重连期间每端 1,000 次播放无重复计数、无丢失；2 次未确认发布均通过回执/重放恢复，最终总数仍为 2,000，统计一致且无未确认批次或回执残留。

## 删除后重新加入（rejoin）

- 真实流程：A 播放 100 次，B 播放 50 次后被删除（本地 50 次；其远端计数保留），新设备 B2 重新加入并通过真实身份映射确认（5 首全部确认：expected/matched_local/matched_shared/confirmed/audio_match=5，mismatches=0），再播放 5 次。
- 结果：总播放 155（A=100、B 已删除=50、B2=5）；本地播放事件 A=100、B2=5、删除前 B=50；每写端计数 A=100/B=50/B2=5；`stats_consistent=true`、`catalog_consistent=true`、`final_content_verified=true`、`final_pending/frozen/remaining=false/false/0`。
- 目录与资源：5 首、5 个 Audio 资源、5 个唯一摘要、每资源单曲、资源行与期望一致；无重复计数或重复有效资源。
- 孤儿 claim / 清理预览：构造的 2,048 B 孤儿 blob 具有 complete claim（claim 与 blob 均保留、可读）；`Cleanup::preview` 完整，候选 14 个，其中 `claims_complete=1`、`claims_held=0`、`claims_abandoned=0`、`old_originals=1 对象 / 2,048 B`，`unknown_bytes=0`；claim key 与 blob key 均在候选集中，可被清理。
- 回执/对象：3 份回执（A=5、B=2、B2=1）；对象计数 31（6 contents 含孤儿 + 25 pages + head，`bytes=23,155 B`），总请求 169，root 写入 ok=7、changed=0，wall 约 23 ms。

## 显式维护与库存（真实 Core Maintenance/Cleanup/Claims）

三个子用例均通过真实 Core `Cleanup::preview/confirm`、inventory、`UploadClaims::run/reclaim` 与 locked-root 恢复路径完成，维护前后均为完整库存；所有候选清理均由 locked-root 全量预检确认未被引用后才删除，活跃 claim/multipart/保护对象/未知键不删除。

### 1. 正常维护（normal）

| 库存项 | 清理前 | 清理后 |
| --- | ---: | ---: |
| effective | 17 objects / 17,683 B | 17 objects / 17,683 B |
| protected | 4 objects / 429 B | 4 objects / 429 B |
| reclaimable | 6 objects / 2,692 B | 0 objects / 0 B |
| unknown | 1 object / 13 B | 1 object / 13 B |
| claims (held / complete / abandoned) | 2 / 1 / 1（共 1,648 B） | 1 / 0 / 0（共 382 B） |
| multipart uploads | 1（bytes=null，未测量） | 1（bytes=null，未测量） |
| historical versions | state=Disabled，entries/history 0/0 | state=Disabled，entries/history 0/0 |
| physical | total=null，versioning=Disabled，incomplete_multipart=null，visible_logical=20,817 B | total=null，versioning=Disabled，incomplete_multipart=null，visible_logical=18,125 B |
| orphans / candidates | 10 / 6 | 4 / 0 |

- `Cleanup::confirm`：`stop=Completed`、`released=true`、`recovery_required=false`、`issued=6`（全部 `Deleted`）、`pending=0`、`remaining=0`；清理退出旋转了 `resource_space_id` 并产生新版本：head version 3→5，退出 `version=5`，`generation_changed=false`，清理后 `head.mode=Normal`。
- 保护与恢复：4 个 protected 对象（429 B）、活跃 claim（held=1）、1 个 active multipart 与 1 个 unknown 对象（13 B）均保留（`unknown.bytes` 前后相同）；没有把 unknown 当作可释放；候选仅来自 locked-root 预检确认的未引用对象（历史页 1 个/1,401 B、旧原件 2 个/36 B、probe 3 个/36 B）。
- 本地下载断点：清理后本地 staging/checkpoint 文件仍存在（64 B），`restore` 得到相同 offset=64 且 digest 匹配；`present_after_cleanup=true`。
- 清理后有效内容与关系完好：目录可读 5 首、5 个 Audio 资源/10,240 B、每资源单曲/5 个唯一摘要；最终 `normal.catalog_readable=5`、`final_pending=false`、`final_frozen=false`。

### 2. 服务器不支持 claim 条件删除（deny_claim_delete）

- 通过回环协议对 `delete_claim` 返回 `Denied`，真实 `UploadClaims::reclaim` 返回 `Retained(Permission)`；claim 记录保留（`complete_after=true`、`claim_key_retained=true`），blob 仍保留且可读（`blob_key_retained=true`、`blob_readable=true`）。
- 清理前库存：effective 17/17,683；reclaimable 2/2,613；unknown 0/0；claims complete=1（565 B）；orphans=2；physical total=20,296 B（versioning=Disabled、incomplete_multipart=0）；candidates=2。
- `Cleanup::confirm`：`stop=Denied`、`released=false`、`recovery_required=true`、`issued=1`（`Denied`）、`pending=0`、`remaining=0`、`exit=false`；只对 claim key 发出一次条件删除请求，没有继续误删后续对象，root 保持在维护模式。
- 清理后库存：candidates 仍为 2、effective 17/17,683、reclaimable 2/2,613、claims complete=1/565 B 均未变化，证明没有错误删除；随后真实 `recover_latest` 退出维护模式并旋转 `resource_space_id`/`publish_id`（head version 3→5，恢复 `Normal`）；恢复后清理预览完整，候选包含 claim key 与 blob key，目录仍可读 5 首。

### 3. 桶版本控制启用（versioning）

- 预置 history 2 个对象/300 B（v1 与 delete marker）并启用 `versioning=Enabled`。
- 清理前库存：effective 17/17,683；reclaimable 1/19；unknown 0/0；claims 0；multipart 0；historical state=Enabled，entries=20 objects/18,002 B，history=2 objects/300 B；physical `historical_version_bytes=300`、`incomplete_multipart_bytes=0`、`total_physical_bytes=null`（版本化下未测量总量按 unknown 记录，不当作可释放）、`visible_logical_bytes=17,702`；orphans=1、candidates=1。
- `Cleanup::confirm`：仅删除 1 个已证明未引用候选，`stop=Completed`、`released=true`、`recovery_required=false`、`issued=1`（`Deleted`）、`pending=0`、`remaining=0`；退出旋转 space id、head version 3→5、`head.mode=Normal`。
- 清理后库存：effective 17/17,683、reclaimable 0/0、orphans=0、candidates=0；historical 仍为 Enabled，history 仍为 2 objects/300 B，entries 20/18,002→19/17,983（仅候选 entries 减少）；physical `historical_version_bytes=300`、`total_physical_bytes=null`、`visible_logical_bytes=17,683`；`history_after` 验证 `v1_present=true`、`delete_marker_present=true`、`history_objects=2`、`history_bytes=300`，正常清理没有删除历史版本；目录仍可读 5 首。

## 脚本断言、自检与负例

- 12/12 脚本断言通过，包含：
  - 报告完整性：3 份 sustained 报告、每份 360 条 Rust checks、3 次正例计数器自检、客户端/服务器请求数相等、服务器后端声明为 loopback stand-in、运行次数=3。
  - 夹具规模：固定 5 首、每端 1,000 播放、每组 2,000、`--songs` 默认 50000 仅记录；`sustained.counter_self_checks` 通过。
  - 6 个布局×模式组合：播放总数、统计/目录一致、零音频传输/零 content 请求、事件驱动（0 定时器/0 deadline/2 sync）、最终干净、重试与 `root_writes_changed`、回执增长、Statistics 记录/页/same-page 冲突、`root_writes_ok`、逐写端计数、请求数一致、batch 相对 per-play 降低根写入/页写入/总请求/回执批次。
  - 逐设备拆分结论字段、断连恢复与本地计数、删除再加入的映射/claim/孤儿/清理预览/回执、正常/拒绝/版本化维护库存与恢复。
  - 两个负例：`over-budget` 与 `counter-failure` 均非零退出并匹配标记，证明断言/自检仍能失败。
- Rust 侧每份报告 360 条 checks 全部通过（3 份共 1,080 条），正例计数器自检验证客户端/服务器计数按已知操作精确增加；负例注入在 `initial` 小夹具上触发预期失败。

## 回归与静态检查（本次实际执行）

- `node scripts/verify/object-store-budget.mjs --scenario sustained --runs 3`：`PASS`（退出码 0；12/12 脚本断言；3 份报告 1,080 条 Rust 断言；3 次自检；2 个负例注入均按预期失败）。
- `cargo test -p echo-core --test object_store_batching`：7 passed。
- `cargo test -p echo-desktop --test object_store_runtime`：22 passed。
- `cargo test -p echo-object-store --test maintenance`：47 passed。
- `cargo test -p echo-object-store --test upload_claims`：39 passed。
- `cargo test --workspace --test arch`：全部 arch 测试二进制通过（3 + 8 + 2 + 1 + 2 例）。
- `cargo fmt --all --check`：通过。
- `cargo clippy -p echo-core -p echo-desktop -p echo-object-store --all-targets --all-features -- -D warnings`：通过。
- `node --check scripts/verify/object-store-budget.mjs` 及 `scripts/verify/object-store-budget/*.mjs`：全部通过。
- 源文件行数：新增/修改的脚本入口 176 行、`sustained.mjs` 408 行、`summary.mjs` 182 行、`assertions.mjs` 411 行、`options.mjs` 166 行、`process.mjs` 213 行；Rust 新增/修改文件最大为 `sustained/fixture.rs` 899 行、`sustained/maintenance_normal.rs` 841 行、`sustained/layouts.rs` 777 行、`sustained/rejoin.rs` 594 行、`sustained/disconnect.rs` 472 行、`sustained/maintenance_versioning.rs` 424 行、`sustained/maintenance_deny.rs` 422 行、`sustained.rs` 201 行、`sustained/maintenance_common.rs` 208 行、`sustained/maintenance.rs` 52 行、`server_maintenance.rs` 386 行、`maintenance_store.rs` 135 行；均 ≤1000 行，脚本入口 ≤500 行。
- 未编辑 `openspec/changes/design-object-store-library-sync/tasks.md`，未提交 commit；`artifacts/object-store-sustained.json` 与 `.tmp/object-store-budget/` 日志未提交。

## 已知缺失与风险

- **真实 RustFS 性能采集待补**：本次 evidence 来自回环计数替身（内存 head/claims + 真实临时文件 objects/pages），不是 RustFS；未包含 TLS、鉴权、S3 条件语义/条件删除真实行为、远端网络成本与真实桶版本实现。版本化、multipart、claim 条件删除拒绝是回环协议模拟，结论只覆盖 Core 维护/库存/claims 逻辑与计数口径，不能代替真实 RustFS 性能验收。
- **唤醒不可直接测量**：`getrusage(2)` 仅提供上下文切换；报告 `wakeups=unavailable`，本次以 `scheduled_timers=0`、`deadline_events=0` 与 `sync_events` 断言事件驱动，不把上下文切换当作唤醒。
- **峰值 RSS 为高水位**：`max_rss_bytes` 是进程生命周期高水位，不是 sustained 窗口内独立峰值；客户端约 299.7 MB（十进制）、服务器约 13.6 MB 均如实记录。
- **本地控制面/目录 I/O 未按字节计数**：sustained 使用紧凑内存控制面 + 真实本地播放/commit；本地 SQLite/本地目录磁盘 I/O 未单独按字节统计。下载断点只验证本地 staging 文件与 `restore` offset/digest，不模拟远端清理删除本地文件。
- **固定五首规模**：`--songs` 默认 50000 仅记录不生成；sustained 不覆盖 5 万首数据规模，也不把 2,000 次播放的绝对 CPU 外推为大规模生产承诺。
- **竞争强度受同步锁步影响**：逐次发布在双端同步推进下产生大量真实根竞争（每 run 约 1.7k retries），用于对比模式差异；不代表生产异步到达分布。
- **零残留**：测试结束后最终远端状态 `claims=0`，对象仅 5 content + 11 pages + head（16 个），无临时对象/claim 残留；临时运行目录由测试夹具清理，`artifacts/` 与 `.tmp` 日志仅在本地生成且不提交。

## 本次新增/修改文件

- 新增 `scripts/verify/object-store-budget/sustained.mjs`：sustained 专用脚本断言（夹具规模、6 个布局组合、逐设备拆分结论、断连、加入、维护三子用例、自检）。
- 修改 `scripts/verify/object-store-budget.mjs`：接入 `--scenario sustained` 分发与报告路由；修改 `scripts/verify/object-store-budget/options.mjs`（接受 sustained、默认输出 `artifacts/object-store-sustained.json`、保留 long-lived）、`summary.mjs`（sustained 方法学/聚合）、`assertions.mjs`（引入 sustained 断言与运行次数）、`process.mjs`（传递 sustained 环境参数）。
- 新增 `crates/echo-desktop/tests/object_store_budget/sustained.rs` 与 `sustained/` 下 `fixture.rs`、`layouts.rs`、`disconnect.rs`、`rejoin.rs`、`maintenance.rs`、`maintenance_common.rs`、`maintenance_normal.rs`、`maintenance_deny.rs`、`maintenance_versioning.rs`：真实 Core 双端播放/批量发布、断连恢复、删除再加入与显式维护/库存/预约验证。
- 修改 `crates/echo-desktop/tests/object_store_budget.rs`（注册 sustained 模块）、`object_store_budget/client.rs`（扩展 wire 客户端、维护操作、丢响应/条件删除拒绝与槽位计数）、`server.rs`（扩展维护/版本/multipart/claim 条件删除 wire 协议与计数）、`control.rs`（本地播放事件计数与真实播放/候选路径）、`wire.rs`（新增 wire 请求/响应类型与操作码）；新增 `crates/echo-desktop/tests/object_store_budget/server_maintenance.rs`（维护/版本/multipart/seed 操作与状态）、`crates/echo-desktop/tests/object_store_budget/maintenance_store.rs`（真实 MaintenanceStore 端口的本地适配）。
- 新增 `openspec/changes/design-object-store-library-sync/notes/object-store-sustained.md`（本记录）。
- 未编辑 `openspec/changes/design-object-store-library-sync/tasks.md`，未提交 commit。
