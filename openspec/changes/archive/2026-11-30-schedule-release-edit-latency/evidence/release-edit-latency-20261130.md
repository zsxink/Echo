# Release 编辑延迟验收（本地 macOS，2026-11-30）

## 命令与判定

```sh
node scripts/verify/run-release-edit-latency.mjs
```

- 入口固定 `ECHO_PERF_SONGS=1000/10000`、`ECHO_PERF_SAMPLES=100`、`ECHO_PERF_MAX_P95_MS=50`，Release profile，逐命令严格判定 `p95 < 50 ms`。
- 本次运行退出码 0；原始机器可读结果见 [`release-edit-latency-20261130.json`](release-edit-latency-20261130.json)。
- 环境：本地 macOS（Darwin 27.2.0，10 核），测量期间未并行运行其他构建、治理门或测试。

## 结果（p95，毫秒）

| 规模 | 命令 | 命令 p95 | 目录提交 p95 | 投影 |
| --- | --- | ---: | ---: | --- |
| 1,000 | favorite | 39.92 | 35.12 | foreground（background 不适用） |
| 1,000 | create_playlist | 24.67 | 23.43 | background |
| 1,000 | add_to_playlist | 21.82 | 21.04 | background |
| 1,000 | remove_from_playlist | 22.94 | 22.29 | background |
| 10,000 | favorite | 37.04 | 32.58 | foreground（background 不适用） |
| 10,000 | create_playlist | 42.65 | 40.12 | background |
| 10,000 | add_to_playlist | 46.93 | 44.29 | background |
| 10,000 | remove_from_playlist | 44.64 | 42.10 | background |

## 诊断记录与边界

- 同一入口此前在本机有并行负载时运行过一次：1,000 首全部通过；10,000 首 `add_to_playlist` 51.72 ms、`remove_from_playlist` 53.81 ms，目录提交 p95 分别为 48.81/51.42 ms，入口按严格门槛失败。安静环境重跑后全部通过，说明 10,000 首下预算余量有限，负载会直接推高 p95；该失败运行不作为通过证据。
- 阶段构成：10,000 首下命令延迟由目录提交主导，后台 SQLite 投影不计入命令预算。
- 远端 CI 对比尚未测量：截至 2026-11-30，`release-edit-latency` workflow 尚无运行记录（`gh run list --workflow release-edit-latency.yml` 为空）。本文与 JSON 只证明本地 Release 入口通过，不宣称定时/手动 CI 已通过。
