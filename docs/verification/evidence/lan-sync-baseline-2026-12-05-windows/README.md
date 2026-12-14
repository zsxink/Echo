# Windows 局域网同步性能基线原始数据（2026-12-05）

本目录是 `docs/verification/lan-sync-performance-baseline-2026-12-05-windows.md` 引用的原始数据副本。源数据来自 `.tmp/lan-sync-baseline/`（gitignore），提交时仅做了两项与数值无关的规范化：

- 原主机名 → `<windows-host>`；
- 原用户目录 → `%USERPROFILE%`。

所有 marker、耗时、字节数、样本数均未改动。`.tmp/` 中的原件仍保留，可用于逐字节对照。由于仓库忽略 `*.log`，日志文件在提交副本中统一改名为 `*.log.txt`；内容不变。

## 目录

| 目录 | 内容 | 用途 |
| --- | --- | --- |
| `release/` | S8、S3-known、S3-warm | 全量 release 运行中已完成的部分；采用为报告数据 |
| `release-clean/` | S1、S1-host、S2、S4、S5、S6、S7 与 `summary.json` | 干净状态复跑；采用为报告数据 |
| `smoke/` | `--quick` 冒烟的 10 个场景与 `summary.json` | 冒烟验证，不用于报告数字 |
| `release-rest-discarded/` | S1、S1-host、S2、S4、S5 | 出现 8–9× 系统性变慢的运行；**已弃用**，仅保留供核对 |
| `s3-10k-direct/` | `ABORTED-EVIDENCE.json` | S3-10k 直接执行约 1 h 52 min 后仍在第一个样本，无 marker；保留进程与临时目录证据 |
| `logs/` | 各次 runner / 直接执行的外层日志 | 复现命令与退出状态 |
| `diagnostics/` | `probe-s2-*`、`probe-s5-*` | 慢速状态与恢复后的诊断探针，不作为基线 |

## 文件格式

- `*.json`：runner / 直接执行器写出的完整记录，含 `command`、`env`、`status`、`wall_ms`、`stats`、`markers`、`loopback`。
- `*.log.txt`：对应命令的 stdout/stderr。每个场景的 marker 是其中一行 `ECHO_SYNC_PERF {json}`。
- `summary.json`：runner 的汇总。Windows 上 `stats`、`loopback` 为 null，`cpu`/`memory_bytes`/`os_version` 也可能为 null；这些字段的限制见报告“未测及原因”。

## 边界

- 所有夹具均为 `tempfile` 临时目录中的合成资料库；未读取、未改动真实用户资料库或媒体文件。
- S3-10k、S3-warm-10k 没有完成的 marker，因此没有对应 JSON 结果。
- S8/S3 在电源模式覆盖切换前完成，S1/S1-host/S2/S4/S5/S6/S7 在切换后完成；切换只影响环境，不改变代码。重叠字段的冒烟/复跑差异见报告。
