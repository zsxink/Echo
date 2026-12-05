# 局域网同步性能基线 — Windows（2026-12-05）

> 状态：测量完成，未实现任何优化。本文只记录可复现的测量方法、原始数据与结论，不构成产品规格；后续优化须另走 OpenSpec propose。
>
> 基线代码：分支 `fix/make-lan-sync-non-blocking`，HEAD `b38e77c6ccb242c3ac7f74646452c0e9d69084b5`，测量时工作树干净。所有夹具均为临时目录中的合成资料库，未读取、未改动真实用户资料库或媒体文件。
>
> macOS 对照：[`lan-sync-performance-baseline-2026-12-05.md`](lan-sync-performance-baseline-2026-12-05.md)（HEAD `f5fb0443`）。两者之间的 `a02cc533`、`f4bab196`、`b38e77c6` 只改测试与文档，未改产品代码，因此产品路径可对照。
>
> 原始数据：[`evidence/lan-sync-baseline-2026-12-05-windows/`](evidence/lan-sync-baseline-2026-12-05-windows/)。提交副本仅把主机名替换为 `<windows-host>`、用户目录替换为 `%USERPROFILE%`；数值未改动，`.tmp/` 原件保留。

## 结论

1. **12 个场景中完成 10 个。** S8、S1、S1-host、S2、S3-known、S3-warm、S4、S5、S6、S7 有完整 marker；S3-10k 与 S3-warm-10k 未测，原因见“未测及原因”。
2. **两条空闲/已追平约束在 Windows 上通过。** 空闲 60 秒额外 CPU：从设备 46.875 ms（单核 0.078%），主机 281.25 ms（0.469%），均低于“单核 1%”。已追平周期 20/20 写 0 个耐久事务、0 字节日志，副本 head 恒为 1。
3. **“已确认变更约 1 秒内被发现并应用”在本机未达到。** 长轮询唤醒 p50 1,500.5 ms + 应用 p50 532.7 ms ≈ **2.03 s**（p95 ≈ 2.09 s）。这是本机回环实测，不能从 macOS 的 462 ms 继承。
4. **Windows 与 macOS 的主要差异集中在文件系统路径解析、非 unix 审计分支和逐事件物化。** S8 原始 `symlink_metadata`/`metadata` 约 134–138×，`resolve_relative` 31–35×；S3 只读回放 9.31×、已物化树严格恢复 6.98×；S2 已追平周期 14.85×；S7 单条上报 4.87×；S4 apply 3.06–5.59×；S5 吞吐为 macOS 的 45%–55%。
5. **能落到当前代码路径的差异**见“代码层面的差异定位”。S2 与 S1-host 在代码中没有对应的平台分支，本次记为“代码未确认”；一次出现 8–9× 系统性变慢的运行已整体弃用，未把该现象写成代码结论。

## 测量对象与条件

| 项 | 值 |
| --- | --- |
| 平台 | Windows 11 家庭中文版 10.0.26300（build 26300），x64 |
| CPU | Intel Core i7-10710U，6 核 / 12 线程，基频 1.10 GHz（WMI MaxClockSpeed 1608 MHz） |
| 内存 | 16,975,319,040 B ≈ 15.81 GiB |
| 磁盘 | Samsung MZVLB512HBJQ-000L2，NVMe SSD，512,110,190,592 B，NTFS；测量结束时剩余 127 GB |
| 供电 | 交流供电，电池 97% |
| 电源方案 | 自定义 `optimizerDuck PowerPlan`（AC 最小/最大处理器状态均 100%，AC 睡眠=从不） |
| Windows 电源模式 | 开始时 AC overlay = `961cc777…`（最佳能效）；诊断期间将 AC overlay 切到 `ded574b5…`（最佳性能），DC 保持最佳能效。最终 7 项干净复跑在“最佳性能”AC overlay 下完成；S8/S3 在切换前完成，但其逐项值与冒烟一致（S8 0.98–1.06×，S3 ≤3.3%），故按原样报告 |
| Defender | `RealTimeProtectionEnabled=False`、`AntivirusEnabled=False`、`WinDefend` 服务 Stopped；注册的安全产品含火绒安全软件、腾讯电脑管家系统防护。**未添加任何 Defender 排除项**（`Get-MpPreference` 返回 0x800106ba，因 WinDefend 已停止）。以上仅记录环境事实，不用于性能归因 |
| 工具链 | rustc / cargo 1.98.1（x86_64-pc-windows-msvc）；Node v24.14.0；pnpm 11.18.0 |
| C++ / SDK | Visual Studio Community 2026 18.5.11709.299；Windows SDK 10.0.26100.0 |
| WebView2 | 147.0.3912.72 |
| 构建 | `release`（lto=thin，codegen-units=1）；本次未跑 debug 子集 |
| 网络 | 同一进程内的主机 + 从设备，回环 TLS；不是真实 LAN |
| 资料库规模 | S3-known / S3-warm：142 事务 / 1,420 记录 / 16.36 MB；S3-10k：142 事务 / 9,940 记录（未完成） |

前端构建：`pnpm install --frozen-lockfile`（exit 0）、`pnpm --dir apps/desktop build`（exit 0）。

## 可复现方法

### 冒烟

```text
node scripts/verify/run-lan-sync-baseline.mjs --quick --profile release \
  --out .tmp/lan-sync-baseline/windows-smoke
```

exit 0，10/10 场景 exit 0。`--quick` 缩短采样，不用于报告数字。

### 全量 release

```text
node scripts/verify/run-lan-sync-baseline.mjs --profile release \
  --out .tmp/lan-sync-baseline/windows-20261205-release
```

exit 1：S8、S3-known、S3-warm 完成后，S3-10k 触发 runner 硬编码的 60 分钟 `spawnSync` 超时（`ETIMEDOUT`）。该目录没有 `summary.json`。

### 其余场景

第一次：

```text
node scripts/verify/run-lan-sync-baseline.mjs --profile release \
  --scenario S1,S1-host,S2,S4,S5,S6,S7 \
  --out .tmp/lan-sync-baseline/windows-20261205-release-rest
```

exit 1：S1、S1-host、S2、S4、S5 完成后，S6 触发同一 60 分钟超时。该次所有场景比冒烟系统性慢 8–9 倍（代码/环境变量未变），数据弃用。

干净状态复跑：

```text
node scripts/verify/run-lan-sync-baseline.mjs --profile release \
  --scenario S1,S1-host,S2,S4,S5,S6,S7 \
  --out .tmp/lan-sync-baseline/windows-20261205-release-clean
```

exit 0，7/7 场景 exit 0。报告采用这一次。

### S3-10k 直接执行（未完成）

runner 的单命令上限是 60 分钟。为判断 S3-10k 只是略超时还是根本不可行，用归档脚本 `scripts/verify/windows-baseline/run-direct.mjs` 以同一 env 直接执行，外层超时 3 小时：

```text
node scripts/verify/windows-baseline/run-direct.mjs \
  --id S3-10k --out .tmp/lan-sync-baseline/windows-20261205-s3-10k-direct \
  --env "ECHO_SYNC_PERF_COMMITS=142;ECHO_SYNC_PERF_RECORDS=70;ECHO_SYNC_PERF_SAMPLES=2;ECHO_SYNC_PERF_SCALE=near-linear-10k;ECHO_SYNC_PERF_ONLY=strict,read_only,materialize" \
  -- cargo test -p echo-core --test lan_sync_durability_performance --release \
     -- --ignored --nocapture --test-threads=1
```

约 1 小时 52 分后仍在第一个样本，手动停止；无 marker。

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

### Windows 上的 runner 限制

- 没有 `/usr/bin/time`，`stats.real_s/user_s/system_s/max_rss_bytes` 全为 `null`；场景进程 CPU/RSS 由测试内部的 PowerShell 采样（15.625 ms 量化）代替。
- 机器级回环字节只在 macOS/Linux 实现；Windows 的 `loopback` 与 marker 中的 `machine_loopback_*` 均为 `null`。S2 的“0 事务/0 字节”改用 marker 证据，不用机器回环。
- `summary.json` 的 `os_version`、`cpu`、`cpu_count`、`memory_bytes` 在 Windows 上为 `null`；`kernel` 是 Git Bash 的 `uname` 字符串，不能当作 Windows 版本。本文的系统信息由 PowerShell 单独采集。
- 每个场景的单命令硬上限是 60 分钟；S3-10k 的超时是 runner 限制，不是场景本身返回失败。

## 规格阈值对照

| 规格要求 | Windows 本次实测 | 判定 |
| --- | --- | --- |
| 同步开/关各 60 秒，空闲额外平均 CPU < 单核 1% | 从设备 46.875 ms / 60 s = 0.078%；主机 281.25 ms / 60 s = 0.469% | 通过 |
| 主机角色同样不得形成紧密循环 | 主机 6 个周期，CPU 281.25 ms / 60 s = 0.469% | 通过 |
| 两设备在线时，已确认变更约 1 秒内被发现并应用 | 长轮询唤醒 p50 1,500.5 ms + 应用 p50 532.7 ms ≈ 2.03 s；p95 ≈ 2.09 s | 按同一口径**未达到“约 1 秒”**（本机回环） |
| 已追平、无远端新提交的周期不产生新耐久事务、不长时间占写锁 | 20/20 周期 0 事务、0 字节；周期 p50 25.97 ms、p95 28.06 ms；副本 head 恒为 1 | 通过 |

## 各场景结果

### S1：空闲 60 秒（从设备，n=1 窗口）

原始数据：`evidence/lan-sync-baseline-2026-12-05-windows/release-clean/S1.json`、`S1.log.txt`。

| 指标 | 同步关（纯睡眠） | 同步开（长轮询） | macOS 同步开 |
| --- | ---: | ---: | ---: |
| 进程 CPU 时间增量 | 15.625 ms | 46.875 ms | 70 ms |
| 单核占比 | 0.026% | **0.078%** | 0.117% |
| HTTP 长轮询次数 | — | 3 | 3 |
| 主机提交账本读取 | — | 123 | 123 |
| 机器级回环入/出字节 | 未测（null） | 未测（null） | 23,603,954 / 23,603,954 |
| 进程 RSS 增量 | 40,960 B | 188,416 B | 180,224 B（关：114,688 B） |

同步开 CPU 为 macOS 的 0.67×；RSS 增量 1.05×。回环字段在 Windows 为 null。

### S1-host：空闲 60 秒（主机，n=6 周期）

原始数据：`evidence/lan-sync-baseline-2026-12-05-windows/release-clean/S1-host.json`、`S1-host.log.txt`。

| 指标 | Windows | macOS | 比值 |
| --- | ---: | ---: | ---: |
| 周期数 | 6 | 6 | — |
| 周期 p50 / p95 / max | 43.142 / 48.353 / 48.353 ms | 6.685 / 8.259 / 8.259 ms | **6.45× / 5.85×** |
| CPU 时间 / 单核占比 | 281.25 ms / **0.469%** | 40 ms / 0.067% | **7.03× / 7.00×** |
| RSS 增量 | 135,168 B | 278,528 B | 0.49× |

绝对值仍低于“单核 1%”阈值。

### S2：已追平周期（从设备，n=20）

原始数据：`evidence/lan-sync-baseline-2026-12-05-windows/release-clean/S2.json`、`S2.log.txt`。

| 指标 | Windows | macOS | 比值 |
| --- | ---: | ---: | ---: |
| 周期 p50 / p95 / max / mean | 25.969 / 28.064 / 28.955 / 26.257 ms | 1.749 / 2.853 / 3.183 / 1.855 ms | **14.85× / 9.84× / 9.10× / 14.15×** |
| 每周期客户端+runtime 构建 p50 | 0.0426 ms | 0.0120 ms | **3.55×** |
| 每周期进程 CPU | 44.531 ms（PowerShell 15.625 ms 量化） | 3.5 ms（ps 上限） | **12.72×** |
| 耐久事务写入 | 0（20/20） | 0（20/20） | — |
| 耐久日志字节 | 0（20/20） | 0（20/20） | — |
| 主机账本读取 | 1/周期（20/20） | 1/周期（20/20） | — |
| 副本 head | 恒为 1（20/20） | 恒为 1 | — |
| RSS 增量 | 299,008 B | 180,224 B | **1.66×** |

“0 事务、0 字节”不变量在 Windows 上成立。

### S4：远端提交应用与后续发布（从设备）

原始数据：`evidence/lan-sync-baseline-2026-12-05-windows/release-clean/S4.json`、`S4.log.txt`。每批先发布到主机，再测一个应用周期；应用周期只写日志，下一周期的追赶物化单独计时。

| 批量 | 应用墙钟 Windows / macOS | 比值 | 延迟追赶 Windows / macOS | 比值 | 应用 / 追赶日志字节 | 耐久事务 | 副本 head |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 84.04 / 26.54 ms | **3.17×** | 240.27 / 117.82 ms | **2.04×** | 10,146 / 8,549 | 1 | 1→2 |
| 8 | 114.23 / 37.34 ms | **3.06×** | 1,179.72 / 586.06 ms | **2.01×** | 67,547 / 67,467 | 1 | 2→3 |
| 64 | 326.68 / 58.39 ms | **5.59×** | 6,997.66 / 3,136.33 ms | **2.23×** | 527,891 / 529,583 | 1 | 3→4 |

唤醒与应用时延（n=3）：

| 指标 | Windows p50 / p95 | macOS p50 / p95 | p50 比值 |
| --- | ---: | ---: | ---: |
| 主机发布→从设备观察（长轮询唤醒） | 1,500.52 / 1,534.78 ms | 384.54 / 487.09 ms | **3.90×** |
| 随后应用周期 | 532.65 / 559.22 ms | 77.96 / 103.75 ms | **6.83×** |
| 再下一周期（追赶） | 1,660.80 / 1,669.00 ms | 183.79 / 209.03 ms | **9.04×** |
| 后续本地发布 | 2,363.66 ms，1 事务 | 396.05 ms，1 事务 | **5.97×** |

日志字节与 macOS 逐项一致（≤0.6%），“一次 apply 只写 1 个耐久事务”在 Windows 上同样成立。

### S5：资源分块传输（n=1/尺寸）

原始数据：`evidence/lan-sync-baseline-2026-12-05-windows/release-clean/S5.json`、`S5.log.txt`。4 MB 分块；一个 `LanClient` reqwest 连接池/fixture；TLS 握手数未暴露。

| 尺寸 | 上传 Windows | macOS | 比值 | 下载 Windows | macOS | 比值 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 50 MB | 84.8 MB/s（589.5 ms，15 请求） | 171.1 MB/s（292.2 ms，15） | **0.50×** | 82.8 MB/s（604.2 ms，14） | 149.7 MB/s（334.1 ms，14） | **0.55×** |
| 512 MB | 82.7 MB/s（6,190.8 ms，130） | 183.7 MB/s（2,787.1 ms，130） | **0.45×** | 77.0 MB/s（6,645.8 ms，129） | 155.5 MB/s（3,293.2 ms，129） | **0.50×** |

分块数 13 / 128，请求数 15/14 / 130/129，与 macOS 相同。

### S6：首快照分页（300 首，页大小 128）

原始数据：`evidence/lan-sync-baseline-2026-12-05-windows/release-clean/S6.json`、`S6.log.txt`。

| 指标 | Windows | macOS | 比值 |
| --- | ---: | ---: | ---: |
| 页数 / 对象数 | 3 / 300 | 3 / 300 | 1.00× |
| 页 JSON 总字节 | 193,334 | 193,343 | 1.00× |
| 分页+应用墙钟 | 610.71 ms | 118.37 ms | **5.16×** |
| 副本登记完成 | 是 | 是 | — |
| 整个测试进程墙钟 | 640.26 s | 111.00 s | **5.77×** |

测试体本身 `finished in 637.51s`；减去分页墙钟约 636.9 s，对应 300 次合成发布的夹具准备。macOS 同口径约 110.88 s。

### S7：播放计数上报

原始数据：`evidence/lan-sync-baseline-2026-12-05-windows/release-clean/S7.json`、`S7.log.txt`。

| 指标 | Windows | macOS | 比值 |
| --- | ---: | ---: | ---: |
| 单条上报 p50 / p95 / mean（n=10） | 347.76 / 401.97 / 350.32 ms | 71.48 / 105.15 / 75.09 ms | **4.87× / 3.82× / 4.67×** |
| 单条耐久事务 | 每条 1 个（10/10） | 每条 1 个（10/10） | — |
| 合并重试批次（16 条） | 8,399.53 ms（524.97 ms/条） | 1,496.94 ms（93.56 ms/条） | **5.61×** |
| 合并批次耐久事务 | 16 | 16 | — |
| 批次后待处理 / 二次重试 | 0 / 1.417 ms | 0 / 0.163 ms | **8.69×** |
| 播放计数增量 | 单条 +10；批次 +16 | 单条 +10；批次 +16 | — |

### S8：路径解析与文件系统微基准（每项 2,000 次）

原始数据：`evidence/lan-sync-baseline-2026-12-05-windows/release/S8.json`、`S8.log.txt`。

| 操作 | Windows p50 / p95 | macOS p50 | p50 比值 |
| --- | ---: | ---: | ---: |
| `symlink_metadata` | 0.1340 / 0.1576 ms | 0.001000 ms | **134.00×** |
| `canonicalize` | 0.1727 / 0.1906 ms | 0.009083 ms | **19.01×** |
| `metadata` | 0.1319 / 0.1489 ms | 0.000958 ms | **137.68×** |
| `File::open` | 0.1348 / 0.1520 ms | 0.008375 ms | **16.10×** |
| `resolve_relative`（3 级） | 1.2708 / 1.4414 ms | 0.036209 ms | **35.10×** |
| `resolve_relative`（5 级） | 1.8326 / 1.9363 ms | 0.059500 ms | **30.80×** |

### S3-known：严格恢复（142 事务 / 1,420 记录，n=3）

原始数据：`evidence/lan-sync-baseline-2026-12-05-windows/release/S3-known.json`、`S3-known.log.txt`。夹具树 286 文件 / 16,361,826 B / 142 事务目录。

| 操作 | Windows p50 / p95 | macOS p50 / p95 | p50 比值 |
| --- | ---: | ---: | ---: |
| 严格恢复 `recover` | 56,282.71 / 56,472.70 ms | 29,558.82 / 31,139.99 ms | **1.90×** |
| 只读回放 `Replay(ReadOnly)` | 1,091.05 / 1,098.56 ms | 117.19 / 118.56 ms | **9.31×** |
| 物化回放 `Replay(Materialize)` | 72,064.10 / 72,929.59 ms | 34,180.17 / 34,707.62 ms | **2.11×** |

### S3-warm：已物化树的严格恢复（n=3）

原始数据：`evidence/lan-sync-baseline-2026-12-05-windows/release/S3-warm.json`、`S3-warm.log.txt`。

| 指标 | Windows | macOS | 比值 |
| --- | ---: | ---: | ---: |
| warm strict p50 / p95 | 2,206.46 / 2,229.61 ms | 316.13 / 317.44 ms | **6.98× / 7.02×** |
| 物化树文件 / 字节 | 3,105 / 33,378,359 | 3,104 / 33,369,724 | 1.00× |

### S3-10k / S3-warm-10k

未测。S3-10k 直接执行约 1 h 52 min 后仍在第一个样本；S3-warm-10k 使用同一 9,940 条记录夹具，本次未运行。证据见 `evidence/lan-sync-baseline-2026-12-05-windows/s3-10k-direct/ABORTED-EVIDENCE.json`。

## 与 macOS 对照：主要差异与缺失

### 差异 >20%

- **S8**：6 项全部，19.01×–137.68×。
- **S3-known**：严格恢复 1.90×，只读回放 **9.31×**，物化回放 2.11×；**S3-warm** 6.98×。
- **S4**：apply 3.06×–5.59×，延迟追赶 2.01×–2.23×，唤醒 3.90×，应用 6.83×，追赶周期 9.04×，后续发布 5.97×。
- **S7**：单条 4.87×，批次 5.61×，二次重试 8.69×。
- **S6**：分页 5.16×，进程墙钟 5.77×。
- **S2**：周期 p50 **14.85×**，周期 CPU 12.72×，RSS 增量 1.66×。
- **S1-host**：周期 p50 6.45×，CPU 占比 7.03×（绝对值仍 <1%）。
- **S5**：吞吐为 macOS 的 45%–55%。

### 与 macOS 一致或落在噪声内

- S1 空闲 CPU 占比（0.078% vs 0.117%，Windows 更低）、长轮询次数 3、账本读取 123。
- S2 的 0 事务、0 字节、1 账本读取/周期、head=1。
- S4 的日志字节（±0.3%）、每次 apply 1 个耐久事务、head 逐次 +1。
- S5 的分块数与请求数。
- S6 的页数、对象数、页 JSON 字节。
- S7 的每条/每批耐久事务数、播放计数增量、待处理为 0。
- S3 夹具/物化树文件数与字节。

### 缺失（Windows 上为 null 或未测）

- 机器级回环入/出字节：S1 的 `machine_loopback_*`、runner 的 `loopback` 均为 null。
- 进程级 `real/user/sys/max RSS`：`stats` 全为 null（无 `/usr/bin/time`）。
- S3-known/warm 的进程级 user/sys/RSS/上下文切换：null；只有场景内墙钟。
- S3-10k、S3-warm-10k：未测。
- S3/S5/S6 的 debug 构建：未跑。
- TLS 握手次数/连接复用率、每场景 syscall 次数、`resolve_relative` 调用次数：未暴露/未埋点。
- 真实 LAN/Wi-Fi：未测。
- Defender 排除前后对照：未做（WinDefend 已停止，且未添加排除项）。

## 代码层面的差异定位

以下只列能用当前代码路径定位的部分；无法从代码定位的，明确写“未确认”。本次没有为性能路径加计数器（约束要求不改产品代码），因此这些是代码路径与量级的对应，不是完整的耗时分解。

1. **只读回放 9.31×：每次日志读取都走逐组件路径解析。**
   `projection_replay(ReadOnly)` 通过 `portable::read` 读取每个事务的 marker/body。`portable::read`（`crates/echo-core/src/infrastructure/filesystem/portable_migration.rs:54`）先调用 `path()`（同文件 `:22`），后者直接调用 `RootRegistry::resolve_relative`。`resolve_relative`（`crates/echo-core/src/infrastructure/filesystem/registry.rs:74`）对每个路径组件执行 `symlink_metadata`（`:94`）、`canonicalize` 和前缀包含检查。S8 实测该函数 3 级路径 1.27 ms；1,420 条记录的只读回放 1.09 s，量级相符。这是本次 read-only 差异最明确的代码路径。

2. **每次耐久文件发布重复解析路径三次。**
   `io::publish_inner`（`crates/echo-core/src/infrastructure/filesystem/durability/io.rs:51`）在 `:61` 取一次 `portable::path`，创建父目录后又在 `:67` 再取一次；创建临时文件、写入并 `sync_all`（`:77`）后，重命名前在 `:80` 还有一次复核解析。每次 `portable::path` 都是一次完整的 `resolve_relative`。因此 S4/S6/S7/S3 物化中每个文件发布要付三份路径解析成本；S8 的 `resolve_relative` 1.27–1.83 ms/次给出了单次量级。fsync 与路径解析各占多少，本次未埋点，不能进一步拆分。

3. **warm strict 6.98×：unix 与 non-unix 是两条审计实现。**
   `crates/echo-core/src/infrastructure/filesystem/durability/verified_files.rs` 在 `#[cfg(unix)]` 下用 `openat` 目录句柄栈（`:205` 起）；macOS 走这条。Windows 走 `#[cfg(not(unix))]` 的 `AncestorStack`（`:26`）+ `verify_directory`（`:157`），每个新目录执行一次 `symlink_metadata` + `canonicalize`。`AncestorStack` 只复用相同祖先；记录目录大多互不相同，因此 3,105 个文件的审计仍要按目录付 canonicalize。这是明确的平台代码分支。

4. **S7 单条 347.76 ms 与 S4 批量 1 的 84.04 + 240.27 ms 同源。**
   `crates/echo-desktop/src/runtime/player/recorder.rs:130` 对每条已保存的播放事件调用 `replay_projection(Materialize)`。S4 的“apply 1 首 + 下一周期延迟追赶”走同一条提交后物化路径（`control_plane.rs:733` 起的 `replay_projection`）。S7 单条 347.8 ms ≈ S4 批量 1 的 84.0 + 240.3 = 324.3 ms，量级一致，说明 S7 的差异来自同一提交/物化路径，而不是播放计数特有的逻辑。

5. **S6 夹具准备：300 次顺序 `stage_confirmation` + `mark_published`。**
   `apps/desktop/src-tauri/src/sync_provisioner/tests.rs:276` 每次发布都调用 `stage_confirmation`；后者在 SQLite 事务中调用 `commit_confirmation` → `commit_host_confirmation_projection`（`crates/echo-core/src/infrastructure/sqlite/sync/sync_ledger/host_ledger.rs:20`、`:279`），即每次都是一次持久提交。S6 进程墙钟 640.26 s、分页本身 610.71 ms，差值主要是这 300 次提交的准备成本（macOS 同口径约 110.88 s）。

6. **S2 的 14.85× 与 S1-host 的 6.45×：代码中没有对应的平台分支。**
   S2 每周期是 `merge_peer_library`（`apps/desktop/src-tauri/src/sync_provisioner/peer_sync.rs:126`）：enroll 检查、`replica_checkpoint`、`recover_saved_sync_state` → `catch_up_incremental`、一次 `pull_commits`（`wait_ms=0`，`peer_sync.rs:237`）、push 批次查询。S1-host 每周期是 `sync_now(SyncRole::Host)`（`performance.rs:392`，预热周期在 `:381`）。这两条路径中未发现 Windows 专用分支；`peer_sync.rs:313` 的 250 ms ticker 属于 `watch_peer_commits`，不在 S2 的已追平周期里。因此这两个差值**无法从当前代码路径定位到单一原因**，本次记为“代码未确认”。`cycle_setup` 本身 0.043 ms vs 0.012 ms，只解释很小一部分。

7. **S8 的原始 std 调用。**
   `crates/echo-core/tests/lan_sync_path_microbench.rs` 直接调用 `std::fs` 的 `symlink_metadata`/`canonicalize`/`metadata`/`File::open`；Echo 代码在这几项上没有平台分支。因此这些数字是这些调用在本机上的实测值，不能归因到某段 Echo 业务代码。

8. **S4 唤醒 1.50 s。**
   `watch_peer_commits` 以 250 ms ticker 复查（`peer_sync.rs:313`），这是代码中明确的长轮询复查节奏；但实测 1.50 s 远大于 250 ms，剩余部分来自 HTTP 唤醒与随后的应用/物化路径。具体拆分未埋点，未确认。

## 测量稳定性与弃用运行

第一次 `windows-20261205-release-rest` 中，同一 HEAD、同一环境变量下，S1/S1-host/S2/S4/S5 比冒烟系统性慢 8–9 倍：S2 p50 190 ms（冒烟 23.5 ms）、S4 apply 2.88 s（冒烟 0.32 s）、S5 10 MB/s（冒烟 68–85 MB/s），S6 触发 60 分钟超时。随后在同一机器上复跑，S2 恢复 p50 25.97 ms，S4 apply 84.0/114.2/326.7 ms，S5 82.7–84.8 MB/s，S6 640.26 s 完成。代码与命令行均未变化，因此该批数据整体弃用；该现象的原因未在当前代码中定位，本文不把它写成代码结论。

冒烟与干净复跑在 S2/S4/S1-host 的重叠字段上差 ≤11%（S2 23.50→25.97 ms；S4 apply 81.2/104.9/318.8→84.0/114.2/326.7 ms；S1-host 43.18→43.14 ms）。S5 的 50 MB 冒烟值为 68.4/67.8 MB/s，干净复跑为 84.8/82.8 MB/s（约 +24%/+22%）；512 MB 差 ≤6%。报告采用干净复跑，冒烟值只作稳定性参考。因此不再重跑 S8/S3。

## 未测及原因

| 未测项 | 原因 |
| --- | --- |
| S3-10k | runner 硬编码 60 分钟单命令上限；直接执行同一 cargo 测试在约 1 h 52 min 后仍在第一个样本。临时目录时间戳显示 15:33 创建首个目录、16:35 才创建下一个测量副本，与 9,940 条记录夹具准备约 62 分钟一致。进程 CPU 6,508.4 s（user 1,781.1 s、kernel 4,746.0 s），读 373,276,230 B、写 163,414,240 B，工作集 38,768,640 B。无 marker，已停止 |
| S3-warm-10k | 使用同一个 9,940 条记录夹具，预计与 S3-10k 同量级；本次未运行 |
| S3/S5/S6 的 debug 构建 | 可选；release 长跑已出现运行间 8–9× 波动，为避免再引入不确定性，本次未跑 debug |
| 机器级回环字节 | runner 与 `loopback_bytes()` 只在 macOS/Linux 实现；Windows 为 null |
| 进程级 real/user/sys/max RSS | Windows 无 `/usr/bin/time`；runner 直接执行命令，`stats` 为 null |
| S3 的进程级 user/sys/RSS/上下文切换 | 同上；只有场景内墙钟 |
| TLS 握手次数 / 连接复用率 | `LanClient` 未暴露握手/连接计数（与 macOS 一致） |
| 每场景 syscall 次数 / `resolve_relative` 调用次数 | 未在产品路径埋点计数器（约束要求不改产品代码）；以 S8 单调用耗时和代码路径为代理 |
| 真实 LAN / Wi-Fi | 测量在回环 TLS 上完成，未接真实网络 |
| Defender 排除前后对照 | WinDefend 已停止，未添加排除项；无“排除前/后”条件可对照 |
| 真实用户资料库/媒体 | 硬性约束：只用临时合成库 |

## 原始数据路径

提交副本根目录：`docs/verification/evidence/lan-sync-baseline-2026-12-05-windows/`。目录说明见该目录的 `README.md`。

| 路径 | 内容 |
| --- | --- |
| `release/S8.json`、`S8.log.txt` | 全量 S8（2,000 次迭代） |
| `release/S3-known.json`、`S3-known.log.txt` | S3-known，n=3 |
| `release/S3-warm.json`、`S3-warm.log.txt` | S3-warm，n=3 |
| `release-clean/summary.json` | 干净复跑汇总（含 git HEAD、分支、脏树标记；Windows 上 CPU/内存字段为 null） |
| `release-clean/S1.json` … `S7.json` 及对应 `.log.txt` | 最终采用的 S1、S1-host、S2、S4、S5、S6、S7 原始数据 |
| `smoke/` | 冒烟摘要与 10 个场景；不用于报告数字 |
| `release-rest-discarded/` | 被弃用的慢速运行（S1/S1-host/S2/S4/S5） |
| `s3-10k-direct/ABORTED-EVIDENCE.json` | 被停止的 S3-10k 进程/临时目录证据；无 marker |
| `logs/` | 各次 runner / 直接执行的外层日志（`.log.txt`） |
| `diagnostics/` | `probe-s2-*`、`probe-s5-*` 诊断探针，不作为基线 |

归档脚本：`scripts/verify/windows-baseline/run-direct.mjs`、`compare.mjs`，说明见同目录 `README.md`。

未提交、未推送任何产品代码；本次只新增文档、原始数据与诊断脚本。仓库忽略 `*.log`，因此提交副本中的日志统一为 `*.log.txt`。
