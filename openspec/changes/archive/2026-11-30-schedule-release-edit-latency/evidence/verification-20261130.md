# 本地验证记录（2026-11-30）

命令与结果：

- 相关 Rust 正确性测试：
  `cargo test --locked -p echo-desktop --all-features --test local_edit_correctness`
  → 3 passed / 0 failed（导入可见、收藏持久后像与可见新值、歌单成员持久与投影）。
- 治理门：`pnpm verify:governance` → exit 0（fmt、clippy、全 workspace 测试、
  场景/结构/覆盖度/嵌入前端等全部通过；其中已包含本变更的 Node 回归与结构检查）。
- 目标注入：`node scripts/verify/injection-suite.mjs --only ci-structure/perf-`
  → 5/5 通过（`perf-step-dropped`、`perf-benchmark-narrowed`、`perf-step-narrowed`、
  `perf-skip-small-correctness`、`perf-report-false-pass`）。
- 本地入口测试：`node --test scripts/verify/run-release-edit-latency.test.mjs`
  → 4/4 通过（两规模、严格门槛、缺阶段、cargo 失败）。
- Release 验收入口：`node scripts/verify/run-release-edit-latency.mjs` → exit 0，
  1,000 与 10,000 首全部命令 p95 < 50 ms；结果与诊断见
  [`release-edit-latency-20261130.md`](release-edit-latency-20261130.md)。

## 未实测的远端对比

截至 2026-11-30，GitHub 上 `release-edit-latency` workflow 尚无运行记录
（`gh run list --workflow release-edit-latency.yml` 为空）。本记录只证明本地入口与
本地治理/注入通过，不宣称定时或手动 CI 已通过，也不替代远端 runner 的负载差异比较。
