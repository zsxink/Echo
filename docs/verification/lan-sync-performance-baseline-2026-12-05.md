# 局域网同步性能基线 — 2026-12-05

> 状态：测量完成，未实现任何优化。本文只记录可复现的测量方法、原始数据与结论，不构成产品规格；后续优化须另走 OpenSpec propose。
>
> 基线代码：分支 `fix/make-lan-sync-non-blocking`，HEAD `f5fb04431ebe974dd8599a981577b0a9b96bb93d`（测量时工作树含未提交的测量代码，见“测量程序”）。所有夹具均为临时目录中的合成资料库，未读取、未改动真实用户资料库或媒体文件。
>
> Windows 对照基线：[`lan-sync-performance-baseline-2026-12-05-windows.md`](lan-sync-performance-baseline-2026-12-05-windows.md)。

## 结论

1. **规格明确的两条约束均已达标。** 空闲 60 秒的额外 CPU：从设备长轮询 70 ms（单核 0.117%），主机 10 秒回退周期 40 ms（0.067%），均低于“单核 1%”；debug 构建为 0.467% / 0.133%，同样通过。已确认变更的发现 + 应用：长轮询唤醒 p50 384.5 ms + 应用 p50 78.0 ms ≈ 462 ms，处于“约 1 秒”量级。已追平周期写 0 个耐久事务、0 字节日志，副本 head 不变。
2. **当前最慢的不是空闲，而是“每次提交都物化并发布检查点”。** 远端批量 64 首的 apply 本身只要 58.4 ms，但下一周期的追赶物化要 3.14–3.79 s（49–59 ms/首，两次运行）；批量 8 首为 586–679 ms（73–85 ms/首），单首为 118–134 ms。S7 单次播放计数上报 p50 71.5 ms，且每次写 1 个耐久事务。S6 整个测试进程 111 s 墙钟、17.7 s 用户 CPU、30.5 s 系统 CPU（含 300 次合成发布的夹具准备与分页，未拆分），准备阶段本身不便宜。
3. **严格恢复冷路径仍是秒级到分钟级，但成本几乎全在物化。** 1,420 条记录 p50 29.56 s（其中已物化树的严格审计仅 0.32 s），9,940 条记录 p50 190.08 s（其中审计 1.04 s；约 19–21 ms/条，近似线性）。只读回放只要 117.2 ms / 115.8 ms，说明成本在物化与检查点发布，不在读事务链或逐文件审计。本分支已把同步周期从严格恢复改为增量追赶，严格恢复只留在启动与显式重试；因此它不再落在每个同步周期上，但仍是冷启动成本。
4. **资源传输在回环测量中未显露瓶颈。** 回环 TLS 下 50 MB 上传 171.1 MB/s、下载 149.7 MB/s；512 MB 上传 183.7 MB/s、下载 155.5 MB/s；4 MB 分块，512 MB 上传 130 个请求。Windows 回环对照为 macOS 吞吐的 45%–55%（见 Windows 报告），分块数与请求数一致；真实 LAN 的带宽/延迟仍需另测。
5. **与 2026-12-03 Windows 文档相比，本分支已修掉三处它指出的热点**：同步周期不再每周期严格恢复（`saved_state.rs` 改用 `catch_up_incremental`）；Windows 文件校验已复用父目录（`verified_files.rs` 的 `AncestorStack`）；播放计数上报已改为增量追赶（`recorder.rs`），不再每条上报做严格恢复。该文档的 Windows 数字与建议不能直接平移到当前代码。

## 测量对象与条件矩阵

| 项 | 值 |
| --- | --- |
| 平台 | macOS 27.2.1（Darwin 27.2.0），Apple M5，10 核，32 GB，aarch64，本机 APFS |
| 构建 | `release`（lto=thin，codegen-units=1）；`debug` 见“构建矩阵” |
| 角色 | 从设备（S1、S2、S4、S6、S7）与主机（S1-host） |
| 网络 | 同一进程内的主机 + 从设备，回环 TLS；不是真实 LAN |
| 资料库规模 | S3-known：142 事务 / 1,420 记录 / 16.36 MB；S3-10k：142 事务 / 9,940 记录 / 4.79 MB |
| 资源规模 | 50 MB（medium）与 512 MB（large），4 MB 分块 |
| 首快照规模 | 300 首，页大小 128，3 页 |
| 工具链 | cargo 1.98.1，node v24.21.0 |

构建矩阵：

| 构建 | 已测场景 | 说明 |
| --- | --- | --- |
| release | S1、S1-host、S2、S3、S4、S5、S6、S7、S8 | 主数据 |
| debug | S1、S1-host、S2、S4、S7、S8 | `echo-core` / `echo-desktop` 在 dev profile 下为 opt-level=2；`echo-sync` / `echo-app` 为 opt-level=0。S3/S5/S6 未跑 debug，原因见“未测及原因” |

## 可复现方法

### 一条命令

不带 `--scenario` 时运行全部 12 个场景（含 S3 四个），release 全矩阵约 30 分钟（不含首次构建）：

```text
node scripts/verify/run-lan-sync-baseline.mjs --profile release
```

本次主矩阵为控制单次时长分两段执行，与上面的全量命令等价：

```text
# 主矩阵（S8,S1,S1-host,S2,S4,S5,S6,S7）
node scripts/verify/run-lan-sync-baseline.mjs --profile release \
  --scenario S8,S1,S1-host,S2,S4,S5,S6,S7 \
  --out .tmp/lan-sync-baseline/release-2026-12-05-final

# S3 四个规模/路径
node scripts/verify/run-lan-sync-baseline.mjs --profile release \
  --scenario S3-known,S3-warm,S3-10k,S3-warm-10k \
  --out .tmp/lan-sync-baseline/release-2026-12-05-s3
```

`--scenario S1,S2,...` 可选子集；`--quick` 缩短采样（仅用于冒烟，不用于报告数字）；`--profile both` 会把选中场景在 release 与 debug 各跑一遍（本报告未用全量 both，debug 只跑子集）。

debug 构建（本次实际执行的子集）：

```text
node scripts/verify/run-lan-sync-baseline.mjs --profile debug \
  --scenario S8,S1,S1-host,S2,S7 \
  --out .tmp/lan-sync-baseline/debug-2026-12-05
```

S4 的 release + debug 补测（含副本 head 字段）：

```text
node scripts/verify/run-lan-sync-baseline.mjs --profile both \
  --scenario S4 \
  --out .tmp/lan-sync-baseline/s4-head-2026-12-05
```

### 逐场景命令

| 场景 | 测试入口 | 关键环境变量 |
| --- | --- | --- |
| S8 | `cargo test -p echo-core --test lan_sync_path_microbench --release -- --ignored --nocapture --test-threads=1` | `ECHO_SYNC_PERF_ITERATIONS=2000` |
| S3 | `cargo test -p echo-core --test lan_sync_durability_performance --release -- --ignored --nocapture --test-threads=1` | `ECHO_SYNC_PERF_COMMITS=142`、`ECHO_SYNC_PERF_RECORDS=10|70`、`ECHO_SYNC_PERF_RECORD_PAD_BYTES=11000`、`ECHO_SYNC_PERF_SAMPLES`、`ECHO_SYNC_PERF_ONLY=strict,read_only,materialize|warm_strict` |
| S1 | `cargo test -p echo-app --bin Echo --release -- --ignored --nocapture --test-threads=1 performance::idle_cpu_benchmark` | `ECHO_SYNC_PERF_IDLE_SECONDS=60` |
| S1-host | 同上，`performance::host_idle_benchmark` | `ECHO_SYNC_PERF_IDLE_SECONDS=60` |
| S2 | 同上，`performance::caught_up_cycle_benchmark` | `ECHO_SYNC_PERF_SAMPLES=20` |
| S4 | 同上，`performance::remote_apply_benchmark` | `ECHO_SYNC_PERF_APPLY_BATCHES=1,8,64`、`ECHO_SYNC_PERF_WATCH_SAMPLES=3` |
| S5 | 同上，`performance::resource_transfer_benchmark` | `ECHO_SYNC_PERF_RESOURCE_MEDIUM_MB=50`、`ECHO_SYNC_PERF_RESOURCE_LARGE_MB=512` |
| S6 | 同上，`performance::first_snapshot_pagination_benchmark` | `ECHO_SYNC_PERF_SNAPSHOT_SONGS=300` |
| S7 | `cargo test -p echo-desktop --test playback_count_performance --release -- --ignored --nocapture --test-threads=1` | `ECHO_SYNC_PERF_SAMPLES=10`、`ECHO_SYNC_PERF_PLAYBACK_BATCH=16` |

### 夹具与边界

- 每个场景在 `tempfile::tempdir()` 内构造私有资料库，经真实 `RootControlPlane` / SQLite / TLS 主机端口运行；S3 的每个样本都从夹具树的独立副本开始，避免恢复副作用串样。
- 夹具不包含真实媒体文件；S5 的 50 MB / 512 MB 文件是零填充合成 FLAC，只测分块传输，不测解码。
- 测量进程写出的所有数据都在 `.tmp/lan-sync-baseline/` 下；该目录被 gitignore，不提交。
- 每场景的 stdout 里有一行 `ECHO_SYNC_PERF {json}`，runner 解析为 marker；`/usr/bin/time -l` 的 stderr 统计与完整输出分别存为 `.log` / `.json`。

### 测量程序（手动测量，`#[ignore]`）

| 文件 | 内容 |
| --- | --- |
| `scripts/verify/run-lan-sync-baseline.mjs` | 编排、构建、逐场景执行、解析 marker 与 `/usr/bin/time -l`、写 `summary.json` |
| `apps/desktop/src-tauri/src/sync_provisioner/tests/performance.rs` | S1、S1-host、S2、S4、S5、S6 |
| `apps/desktop/src-tauri/src/sync_provisioner/tests.rs` | `LanMergeFixture` 的主机侧 provisioner、身份与发布检查点种子 |
| `crates/echo-core/tests/lan_sync_durability_performance.rs` | S3 |
| `crates/echo-core/tests/lan_sync_path_microbench.rs` | S8 |
| `crates/echo-desktop/tests/playback_count_performance.rs` | S7 |

这些文件都是 `#[ignore]` 的手动测量代码，不在产品路径上；本报告的原始输出仍在 `.tmp/`（gitignore），不随代码提交。Windows 对照基线为便于复核，提交了原始数据副本，见 `docs/verification/evidence/lan-sync-baseline-2026-12-05-windows/`。本文不构成产品规格。

## 规格阈值对照

| 规格要求 | 实测 | 判定 |
| --- | --- | --- |
| 同步开/关各 60 秒，空闲额外平均 CPU < 单核 1%（`lan-library-sync` “接收不制造回环”） | 从设备长轮询 70 ms / 60 s = 0.117%；主机关闭对照 0 ms | 通过 |
| 主机角色同样不得形成紧密循环（同一约束的另一个角色） | 主机 10 秒回退周期 40 ms / 60 s = 0.067%，6 个周期 | 通过 |
| 两设备在线时，已确认变更约 1 秒内被发现并应用 | 长轮询唤醒 p50 384.5 ms + 应用 p50 78.0 ms ≈ 462 ms（p95 487.1 + 103.7 ≈ 591 ms） | 通过（本机回环；真实 LAN 需复测） |
| 已追平、无远端新提交的周期不产生新耐久事务、不长时间占写锁 | 20/20 个周期写 0 事务、0 字节；周期 p50 1.75 ms、p95 2.85 ms；副本 head 恒为 1 | 通过 |

## 各场景结果

### S1：空闲 60 秒（从设备）

原始数据：`.tmp/lan-sync-baseline/release-2026-12-05-final/release/S1.json`、`S1.log`。单窗口，n=1。

| 指标 | 同步关（纯睡眠） | 同步开（长轮询） |
| --- | ---: | ---: |
| 进程 CPU 时间增量 | 0 ms | 70 ms |
| 单核占比 | 0% | 0.117% |
| HTTP 长轮询次数 | — | 3 |
| 主机提交账本读取（含 500 ms 复查） | — | 123 |
| 机器级回环入/出字节 | 15,894,947 / 15,894,947 | 23,603,954 / 23,603,954 |
| 进程 RSS 增量 | 114,688 B | 180,224 B |

说明：`host_commit_ledger_reads` 统计的是 `published_commits_after` 账本读取，包含保持中的长轮询每 500 ms 的复查，不是 HTTP 请求数；HTTP 长轮询次数是 `watch_cycles`。回环计数是整机口径，其他进程也在用回环，不能归因给同步（同步关的窗口本身就有 15.9 MB 背景流量）。

### S1-host：空闲 60 秒（主机）

原始数据：`release-2026-12-05-final/release/S1-host.json`、`S1-host.log`。预热 1 个周期后按生产 10 秒回退节奏运行，n=6 个周期。

| 指标 | 值 |
| --- | ---: |
| 周期数 | 6 |
| 周期 p50 / p95 / max | 6.685 / 8.259 / 8.259 ms |
| CPU 时间增量 / 单核占比 | 40 ms / 0.067% |
| RSS 增量 | 278,528 B |

### S2：已追平周期（从设备）

原始数据：`release-2026-12-05-final/release/S2.json`、`S2.log`。n=20 个周期。

| 指标 | 值 |
| --- | ---: |
| 周期 p50 / p95 / max / mean | 1.749 / 2.853 / 3.183 / 1.855 ms |
| 每周期 `LanClient` + current-thread runtime 构建 p50 / p95 | 0.0120 / 0.0358 ms |
| 每周期进程 CPU（`ps` 10 ms 分辨率，上限） | 3.5 ms |
| 耐久事务写入 | 0（20/20 样本） |
| 耐久日志字节写入 | 0（20/20 样本） |
| 主机提交账本读取 | 1/周期（20/20） |
| 副本 head 序列 | 恒为 1 |
| RSS 增量 | 180,224 B |

结论：已追平周期没有耐久写入；每周期新建客户端与运行时约 12 µs，不是瓶颈。

### S4：远端提交应用与后续发布（从设备）

原始数据：`.tmp/lan-sync-baseline/s4-head-2026-12-05/release/S4.json`、`S4.log`。每批先发布到主机，再测一个应用周期；应用周期只写日志，下一周期的追赶物化单独计时。同日首次运行（`release-2026-12-05-final`）未采 head 字段，其 apply / 追赶为 36.99 / 33.78 / 56.69 ms 与 133.93 / 679.00 / 3,787.43 ms；两次运行的差异多在 20% 以内（最大为单首 apply：37.0 → 26.5 ms，绝对差 10.4 ms；64 首追赶 3,787 → 3,136 ms，差 17%），下表采用补采 head 的运行。

| 批量 | 应用墙钟 | 延迟追赶物化 | 应用日志字节 | 追赶日志字节 | 耐久事务 | 副本 head（前→后） | 主机账本读取 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 26.54 ms | 117.82 ms | 10,140 | 8,543 | 1 | 1 → 2 | 2 |
| 8 | 37.34 ms | 586.06 ms | 67,592 | 67,107 | 1 | 2 → 3 | 2 |
| 64 | 58.39 ms | 3,136.33 ms | 527,936 | 529,407 | 1 | 3 → 4 | 2 |

唤醒与应用时延（n=3）：

| 指标 | p50 | p95 |
| --- | ---: | ---: |
| 主机发布 → 从设备观察到页（长轮询唤醒） | 384.54 ms | 487.09 ms |
| 随后应用周期 | 77.96 ms | 103.75 ms |
| 再下一周期（追赶） | 183.79 ms | 209.03 ms |

后续本地发布（从设备创建歌单并推送）：396.05 ms，1 个耐久事务。

结论：应用本身随批量增长很慢（58.4 ms / 64 首），但延迟物化约 49–59 ms/首，是这条路径的主要成本；日志写入约 8.3 KB/首（应用）+ 8.3 KB/首（追赶）。每次 apply 后副本 head 恰好 +1，与批量大小无关：一次 apply 无论 1 / 8 / 64 首都只写 1 个耐久事务。

### S5：资源分块传输

原始数据：`release-2026-12-05-final/release/S5.json`、`S5.log`。n=1/尺寸；回环 TLS，单客户端连接池。

| 尺寸 | 上传 | 下载 | 分块数 | 上传请求 | 下载请求 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 50 MB | 292.2 ms（171.1 MB/s） | 334.1 ms（149.7 MB/s） | 13 | 15 | 14 |
| 512 MB | 2,787.1 ms（183.7 MB/s） | 3,293.2 ms（155.5 MB/s） | 128 | 130 | 129 |

说明：请求数 = 分块数 + 2（上传，含 prepare/complete）或 +1（下载）。客户端不暴露 TLS 握手次数，连接复用只能定性为“每个 fixture 一个 `LanClient` 池”；未测项见末节。

### S6：首快照分页

原始数据：`release-2026-12-05-final/release/S6.json`、`S6.log`。主机 300 首，页大小 128。

| 指标 | 值 |
| --- | ---: |
| 页数 / 对象数 | 3 / 300 |
| 页 JSON 总字节 | 193,343 |
| 分页 + 应用墙钟 | 118.37 ms（0.395 ms/对象） |
| 副本登记完成 | 是 |

说明：主机端 300 次合成发布是夹具准备，不计入 118.37 ms；整个测试进程 111 s 墙钟（user 17.66 s、sys 30.51 s）包含夹具准备与分页，本次没有把两者拆开计时，因此不把 111 s 归因为单次发布成本，只作为“准备阶段不便宜”的旁证。

### S7：播放计数上报

原始数据：`release-2026-12-05-final/release/S7.json`、`S7.log`。

| 指标 | 值 |
| --- | ---: |
| 单条上报 p50 / p95 / mean（n=10） | 71.48 / 105.15 / 75.09 ms |
| 单条上报耐久事务 | 每条 1 个（10/10） |
| 合并重试批次（16 条）墙钟 | 1,496.94 ms（93.56 ms/条） |
| 合并批次耐久事务 | 16 个 |
| 批次后待处理 / 二次重试 | 0 / 0.163 ms |
| 播放计数增量 | 单条阶段 10；批次阶段 +16 |

结论：`retry_pending` 合并的是重试通道，不是耐久提交；16 条仍然写 16 个事务，约 93.6 ms/条。单条与批次都在几十毫秒量级，属于高频本地写入。

### S8：路径解析与文件系统微基准

原始数据：`release-2026-12-05-final/release/S8.json`、`S8.log`。每项 2,000 次迭代。

| 操作 | p50 | p95 | mean | max |
| --- | ---: | ---: | ---: | ---: |
| `symlink_metadata` | 0.001000 ms | 0.001083 ms | 0.001014 ms | 0.007167 ms |
| `canonicalize` | 0.009083 ms | 0.012875 ms | 0.009891 ms | 0.024834 ms |
| `metadata` | 0.000958 ms | 0.001042 ms | 0.000979 ms | 0.007125 ms |
| `File::open` | 0.008375 ms | 0.010333 ms | 0.008651 ms | 0.037208 ms |
| `resolve_relative`（3 级） | 0.036209 ms | 0.040625 ms | 0.036866 ms | 0.074916 ms |
| `resolve_relative`（5 级） | 0.059500 ms | 0.067333 ms | 0.060960 ms | 0.109750 ms |

2026-12-03 Windows 文档的同类数字（0.32–0.41 ms/单调用，3.6–6.4 ms/次解析）与本表不可直接相减：那次是真实资料库上每次解析的端到端口径，本次是预热后的单调用微基准，且当时 Windows 便携路径尚未用 `AncestorStack`。跨平台差异应先按调用次数与代码路径解释——macOS 严格恢复走 `openat` 目录句柄栈，不逐文件调用 `resolve_relative`；Windows 当前每个新祖先目录解析一次——而不是归因文件系统速度。S8 的数字只用于本机回归基线与同口径跨平台对比，不是 macOS S3 的直接成本项。

### S3：严格恢复（冷路径 / 已物化 / 只读回放）

原始数据：`.tmp/lan-sync-baseline/release-2026-12-05-s3/release/S3-known.json`、`S3-known.log`、`S3-warm.json`、`S3-10k.json`、`S3-warm-10k.json`。夹具经真实 `RootControlPlane` 写 142 个事务；每个冷路径样本从夹具树的独立副本开始。

夹具规模：

| 规模 | 事务 | 记录 | `echo/` 文件 | `echo/` 字节 | 记录填充 |
| --- | ---: | ---: | ---: | ---: | ---: |
| known-1.7k | 142 | 1,420 | 286 | 16,361,826 | 11,000 B |
| near-linear-10k | 142 | 9,940 | 286 | 4,787,406 | 0 |

冷路径（每样本独立副本；n=3 / n=2）：

| 操作 | 1,420 记录 p50 | p95 | 9,940 记录 p50 | p95 |
| --- | ---: | ---: | ---: | ---: |
| 严格恢复 `recover` | 29,558.82 ms | 31,139.99 ms | 190,075.46 ms | 202,467.61 ms |
| 只读回放 `replay_projection(ReadOnly)` | 117.19 ms | 118.56 ms | 115.76 ms | 123.56 ms |
| 物化回放 `replay_projection(Materialize)` | 34,180.17 ms | 34,707.62 ms | 191,599.72 ms | 226,661.39 ms |

已物化树的严格恢复（warm strict，模板物化一次后每样本独立复制；n=3 / n=1）：

| 规模 | 物化树文件 | 物化树字节 | warm strict p50 | warm strict p95 |
| --- | ---: | ---: | ---: | ---: |
| known-1.7k | 3,104 | 33,369,724 | 316.13 ms | 317.44 ms |
| near-linear-10k | 18,951 | 33,219,248 | 1,040.52 ms | 1,040.52 ms（n=1） |

说明：冷路径的 `strict_recover` 与 `projection_replay_materialize` 接近（29.6 s vs 34.2 s；190.1 s vs 191.6 s），只读回放只有约 116–117 ms；已物化树的严格恢复（warm strict）为 316 ms（1,420 记录，n=3）/ 1,040 ms（9,940 记录，n=1）。也就是说，1,420 条记录的冷严格恢复里约 29.2 s 是物化与检查点发布，约 0.32 s 是逐文件审计；9,940 条记录约 189 s 对 1.04 s。审计随物化文件数增长（3,104 文件 0.32 s、18,951 文件 1.04 s），但仍比物化低两个数量级。macOS 的审计走 `openat` 目录句柄栈，不逐文件 `resolve_relative`；审计本身不是瓶颈。进程级计数：`S3-known` real 199.09 s、user 12.97 s、sys 64.78 s、max RSS 778,960,896 B、voluntary ctx 118,908；高系统 CPU 与高自愿上下文切换与代码中的 fsync/目录同步路径（物化 + 检查点发布）一致，属于相关性证据，未逐 syscall 证明（见“未测及原因”）。

### 构建矩阵：debug vs release（子集）

debug 构建的 profile：`echo-core` / `echo-desktop` 为 opt-level=2，`echo-sync` / `echo-app` 为 opt-level=0（未改 `Cargo.toml`）。原始数据：`.tmp/lan-sync-baseline/debug-2026-12-05/debug/*.json`（S4 见 `.tmp/lan-sync-baseline/s4-head-2026-12-05/debug/S4.json`）。S3/S5/S6 未跑 debug，原因见“未测及原因”。

| 指标 | release | debug | 比值 |
| --- | ---: | ---: | ---: |
| S1 空闲 CPU（同步开，60 s） | 70 ms / 0.117% | 280 ms / 0.467% | 4.0×（仍 <1%） |
| S1-host 空闲 CPU（60 s，6 周期） | 40 ms / 0.067% | 80 ms / 0.133% | 2.0×（仍 <1%） |
| S1-host 周期 p50 | 6.685 ms | 13.495 ms | 2.0× |
| S2 周期 p50 / p95 | 1.749 / 2.853 ms | 2.516 / 5.914 ms | 1.4× / 2.1× |
| S2 每周期客户端 + 运行时构建 p50 | 0.0120 ms | 0.0486 ms | 4.1× |
| S2 耐久事务 / 日志字节 | 0 / 0 | 0 / 0 | — |
| S4 apply 1 / 8 / 64 首 | 26.54 / 37.34 / 58.39 ms | 33.63 / 59.05 / 184.35 ms | 1.3× / 1.6× / 3.2× |
| S4 延迟追赶 1 / 8 / 64 首 | 117.82 / 586.06 / 3,136.33 ms | 115.62 / 618.37 / 3,767.01 ms | 1.0× / 1.05× / 1.2× |
| S4 长轮询唤醒 p50 | 384.54 ms | 393.35 ms | 1.0× |
| S4 应用周期 p50 | 77.96 ms | 222.48 ms | 2.9× |
| S4 后续本地发布 | 396.05 ms | 690.69 ms | 1.7× |
| S7 单条上报 p50 / p95 | 71.48 / 105.15 ms | 97.64 / 122.54 ms | 1.4× / 1.2× |
| S7 合并批次 16 条 | 1,496.94 ms（93.56/条） | 1,529.33 ms（95.58/条） | 1.0× |

S8（每项 2,000 次，p50）：

| 操作 | release p50 | debug p50 | 比值 |
| --- | ---: | ---: | ---: |
| `symlink_metadata` | 0.001000 ms | 0.001417 ms | 1.42× |
| `canonicalize` | 0.009083 ms | 0.013083 ms | 1.44× |
| `metadata` | 0.000958 ms | 0.001333 ms | 1.39× |
| `File::open` | 0.008375 ms | 0.011333 ms | 1.35× |
| `resolve_relative`（3 级） | 0.036209 ms | 0.037917 ms | 1.05× |
| `resolve_relative`（5 级） | 0.059500 ms | 0.062208 ms | 1.05× |

结论：debug 构建下规格阈值仍通过（空闲 CPU 0.467% / 0.133%，均 <1%；S2 仍 0 事务、0 字节），但同步热路径（S4 apply、后续发布、S7）墙钟普遍比 release 慢 1.3–3.2×。S8 的 syscall 主导项只慢 1.35–1.44×，说明 debug 放大主要来自 `echo-sync` / `echo-app` 的未优化代码，而不是文件系统调用。后续跨平台对比应以 release 为主，debug 数据仅作开发期相对参考。

## 进程级 I/O 与上下文切换

`/usr/bin/time -l` 的进程级计数（包含夹具构建，不能当作单场景净成本；`block input/output operations` 在 APFS 上为 0，不作为 I/O 次数代理）：

| 场景 | real | user | sys | max RSS | page reclaims | voluntary ctx | involuntary ctx |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| S3-known | 199.09 s | 12.97 s | 64.78 s | 778,960,896 B | 89,025 | 118,908 | 111,870 |
| S3-warm | 35.35 s | 3.14 s | 11.58 s | 787,251,200 B | 80,824 | 26,211 | 15,858 |
| S3-10k | 817.98 s | 62.83 s | 321.88 s | 295,010,304 B | 37,255 | 432,304 | 282,852 |
| S3-warm-10k | 208.59 s | 16.51 s | 82.97 s | 295,108,608 B | 33,904 | 116,022 | 75,206 |
| S8 | 0.36 s | 0.09 s | 0.25 s | 114,671,616 B | 10,336 | 4 | 359 |
| S1 | 120.64 s | 0.21 s | 0.20 s | 154,845,184 B | 15,847 | 322 | 4,593 |
| S1-host | 60.52 s | 0.17 s | 0.17 s | 156,221,440 B | 14,677 | 267 | 1,131 |
| S2 | 0.69 s | 0.19 s | 0.21 s | 154,976,256 B | 14,730 | 337 | 1,551 |
| S4 | 34.26 s | 3.47 s | 9.22 s | 154,845,184 B | 17,467 | 19,463 | 18,255 |
| S5 | 7.58 s | 2.85 s | 1.03 s | 154,681,344 B | 15,245 | 4,582 | 8,616 |
| S6 | 111.00 s | 17.66 s | 30.51 s | 154,894,336 B | 19,381 | 63,475 | 64,887 |
| S7 | 5.73 s | 0.33 s | 1.19 s | 114,475,008 B | 10,974 | 2,708 | 4,309 |

S4 与 S6 的高系统 CPU、高自愿上下文切换与代码路径一致：S4 的追赶走 `catch_up_incremental` → `project_directory_head_tx`（Materialize），S6 的每次合成发布走一次目录提交与检查点发布；S1/S2 的空闲与追平窗口几乎没有系统开销。该对应属于相关性证据，未逐 syscall 证明。

## 与 2026-12-03 文档的差异和修正

| 2026-12-03 的结论/建议 | 当前代码（`f5fb0443`） | 本次基线 |
| --- | --- | --- |
| 从设备每个同步周期都做严格恢复（17.5–20 s/次） | 已改为 `catch_up_incremental`，严格恢复只在启动/显式重试 | S2 已追平周期 1.75 ms、0 事务；S3 单独测严格恢复 |
| Windows 没有复用父目录句柄 | 已实现 `AncestorStack`（每个新祖先目录解析一次） | 本机 macOS 走 `openat` 栈；Windows 基线已按新代码复测（S3-warm 6.98×，见 Windows 报告） |
| 播放计数每条上报触发严格恢复 | 已改为 `replay_projection(Materialize)` 增量追赶 | S7 单条 p50 71.5 ms、1 事务；不再是严格恢复成本 |
| `echo/tmp` 有 33 个未清理暂存目录，来源未追查 | 代码追到来源：`echo/tmp/<operation-uuid>/<index>` 由资源发布 staging 创建，清理只删文件不删目录 | 见“未确认点” |
| 56 MB FLAC 停在 `Planned`，是否每周期重试未确认 | 代码路径：未完成发布集合每周期都会进入 `publish_remote_resources`，`stage_remote_resource` 先查传输缓存再断点续传 | 见“未确认点” |
| 事务写入时同步意图为 `stopped`，未区分原因 | 同步意图只控制同步运行时；本地耐久写入（播放计数、扫描等）不受其门控 | 见“未确认点” |

## 未确认点（本次能确认的部分与不能确认的部分）

1. **安全软件/文件过滤驱动对照（Windows）**：未测，且不作为任何性能结论的原因。macOS 测量机没有此类过滤驱动，无法做“排除项前后”对照；Windows 测量只照实记录安全软件状态（Defender 是否开启、第三方安全软件进程），不调整其设置。若 Windows 数字异常，先按代码阶段分解定位（S3 的 materialize vs read_only、S4 的 apply vs deferred catch-up、S7 的单事务 wall），定位不了写“待定位”。
2. **同步意图 `stopped` 时的事务写入**：代码层面已确认，`stopped` 只停止同步 worker，不关闭本地资料库写入；播放计数（S7 每次上报 1 个事务）、扫描、封面等本地编辑仍会写 `echo/transactions`。2026-12-03 那份真实资料库在 14:22 的事务具体属于哪一类，缺少事务体，无法回溯分类；需要在真实资料库复测时保留事务体并按 `origin`/记录类型归类（本次 Windows 基线只使用合成临时库）。
3. **停在 `Planned` 的 56 MB FLAC 是否每周期重试**：代码层面是“会”。未完成的发布集合由 `pending_remote_resource_sets` 每周期取出，`publish_remote_resources` 对每个资源先 `verify_complete` 查传输缓存，未完成则 `download_resource` 从已确认分块续传；`RemoteResourceStage::Planned` 且无暂存字节时，`publish_item` 返回 `Ok`、`remaining_resources > 0`，不报错也不前进。具体那一次为何停在 `Planned`（连接中断、校验失败还是进程退出）缺少日志，无法确认。
4. **33 个 `echo/tmp` 暂存目录的来源**：已确认。资源发布把暂存文件写到 `echo/tmp/<operation-uuid>/<index>`；完成后 `discard_staging_path` 只 `remove_file` 暂存文件，不删除 `<operation-uuid>` 父目录，也没有其他 GC。因此每个资源发布操作会留下一个空目录，33 个目录对应 33 次发布操作。本次未在真实库上验证计数，结论来自代码路径与单元测试。
5. **因果链未闭合**：本文没有把同步周期耗时与 UI 掉帧直接对应；S4/S6/S7 的墙钟是端口级测量，不含 Tauri 事件循环与 WebView。

## 未测及原因

| 未测项 | 原因 |
| --- | --- |
| Windows / Linux 平台 | Windows 已按同一 runner 复测，见 [`lan-sync-performance-baseline-2026-12-05-windows.md`](lan-sync-performance-baseline-2026-12-05-windows.md)：10/12 场景完成（S3-10k、S3-warm-10k 因 runner 的 60 分钟单命令上限未测），进程级 `stats` 与机器级回环字节在 Windows 为 null。Linux 未测 |
| 真实 LAN / Wi-Fi（非回环） | 测量在同一进程内通过回环 TLS 完成，排除网络变量；真实网络时延与丢包需另测 |
| TLS 握手次数、连接复用率 | `LanClient` 未暴露握手/连接计数；S2 只测到每周期新建客户端与运行时约 12 µs |
| 每场景的精确 syscall 次数 | macOS 无 root 权限无法用 `fs_usage`/`dtrace`；`/usr/bin/time -l` 的块 I/O 计数在 APFS 上为 0，只能以 S8 单调用耗时与上下文切换作代理 |
| 每场景的 `resolve_relative` 调用次数 | 未在产品路径埋点计数器（约束要求不改产品代码）；按代码路径，macOS 严格恢复走 `openat` 目录句柄栈、不逐文件调用，Windows 走 `AncestorStack` 每祖先目录一次；S8 给出单次调用耗时 |
| 每场景读取的文件数 | 未埋点；S3 以物化树文件数（1,420 记录 3,104 文件、9,940 记录 18,951 文件）与 warm strict 墙钟为代理，其余场景只测端口级墙钟 |
| S3/S5/S6 的 debug 构建 | S3 的 `echo-core` 在 dev profile 已是 opt-level=2；S5/S6 的 `echo-sync`/`echo-app` 在 debug 下不代表发布行为，且 512 MB 传输会显著拉长 |
| 500 MB–1 GB 区间的多点曲线 | 只测了 50 MB 与 512 MB 两个点；512 MB 已覆盖“大文件”档，未做 1 GB 与更多重复样本 |
| 真实用户资料库/媒体 | 硬性约束：只在副本上测量；全部夹具为临时目录合成数据 |
| 写锁占用时长的直接采样 | 没有在锁实现里加计时；以“周期墙钟 + 0 事务”间接判断已追平周期不长时间占锁 |
| 安全软件过滤驱动对照 | 见“未确认点”第 1 条 |

## 下一阶段建议（按收益 / 成本 / 风险排序，未实施）

1. **把“每次提交物化 + 发布检查点”改为按批/按页合并。** 证据：S4 批量 64 首的追赶物化 3.14–3.79 s（49–59 ms/首），S7 每条播放计数 71.5 ms 且 1 个事务，S6 整个测试进程 111 s（含 300 次合成发布准备与分页，未拆分）。收益最高、出现频率最高（扫描、播放、主机确认、远端应用都会触发）。成本中等：需要调整检查点发布节奏与 `project_directory_head_tx` 的物化粒度；风险中等：不能破坏 `LD-01` 的“投影可滞后”与恢复边界。建议先做“每页/每批一次物化 + 一次检查点发布”，保留每提交的日志粒度。
2. **远端应用后的追赶物化按页合并。** 证据：S4 apply 58.4 ms，但下一周期 3.14–3.79 s；这是同一根因在同步路径上的表现。若第 1 项落地，这一项可随之收益；否则可单独把 `catch_up_incremental` 的多提交合并为一次 `begin_edit`。收益高、成本低-中、风险低（媒体可用性本来就是延迟到下一周期）。
3. **冷启动严格恢复的物化成本分离。** 证据：S3 冷恢复 29.6 s / 190.1 s，而同一棵已物化树的严格审计只要 316 ms（1,420 记录），只读回放 117.2 ms / 115.8 ms；冷恢复成本几乎全在物化与检查点发布，审计不是瓶颈。本分支已把同步周期移出严格恢复，剩余成本集中在启动与显式重试。收益中（冷启动 UX）、成本中、风险中（耐久边界）；可考虑“事务目录指纹未变则跳过审计”或启动时先增量追赶、后台再严格审计。
4. **播放计数上报合并耐久提交。** 证据：S7 单条 71.5 ms、每条 1 个事务；16 条重试仍写 16 个事务（93.6 ms/条）。播放计数是高频确认，`LD-01` 允许投影滞后；把一批计数合并为一次目录提交收益明确。成本低-中、风险低。
5. **资源传输暂不优化，先补真实 LAN 复测。** 证据：回环 150–184 MB/s、4 MB 分块、512 MB 上传 130 个请求；本次没有观察到协议层开销。Windows 回环基线为 macOS 吞吐的 45%–55%，分块与请求数一致（见 Windows 报告），未改变该判断；真实 LAN/Wi-Fi 仍需另测。若出现回退，先按代码阶段分解定位（分块与请求数、`publish_remote_resources` 的每资源处理、写锁内刷盘），不预设网络或文件系统为原因。
6. **不要优化已达标项。** S1 0.117%、S1-host 0.067%、S2 1.75 ms/0 事务、每周期客户端构建 12 µs 都在规格内或可忽略；把它们保留为回归门禁，而不是优化目标。

## 原始数据路径

| 路径 | 内容 |
| --- | --- |
| `.tmp/lan-sync-baseline/release-2026-12-05-final/` | release 主矩阵（S8,S1,S1-host,S2,S4,S5,S6,S7）；S4 为补采 head 前的首次运行，报告 S4 表改用下一行 |
| `.tmp/lan-sync-baseline/s4-head-2026-12-05/` | release + debug S4 补测（含 `replica_head_before` / `replica_head_after_apply`）；报告 S4 表与 debug 表的 S4 行使用此数据 |
| `.tmp/lan-sync-baseline/release-2026-12-05-s3/` | release S3：`S3-known`、`S3-warm`、`S3-10k`、`S3-warm-10k` 的 `.json` / `.log` 与 `summary.json` |
| `.tmp/lan-sync-baseline/debug-2026-12-05/` | debug 子集（S8,S1,S1-host,S2,S7）：`summary.json` 与各场景 `.json` / `.log`；另含补采前的 S4 旧文件 |
| `.tmp/lan-sync-baseline/release-2026-12-05/`、`release-2026-12-05-rerun/` | 早期 release 运行（S3 旧数字、S2 修复后的首次成功运行），仅作交叉核对 |
| `.tmp/lan-sync-baseline/smoke-s1host/` | S1-host 冒烟运行（5 秒），仅作调试 |

`.tmp/` 被 gitignore；上述文件不提交。每个 `.json` 内含 `command`、`env`、`status`、`wall_ms`、`stats`、`markers`、`loopback`，`summary.json` 另含 git HEAD、分支、脏树标记、OS/CPU/内存与工具链版本。报告中的每个数字都能在对应 `.json` 的 `markers` 或 `stats` 中找到。
