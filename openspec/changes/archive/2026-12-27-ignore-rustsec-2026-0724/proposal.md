# Proposal

## Why

`main` 的 `Governance static gates` 作业红在 `Verify dependency audit gate`（task 1.7）：RustSec 告警 `RUSTSEC-2026-0724`（zbus 的 D-Bus 拒绝服务，2026-12-26 入库）的 patched 版本是 `>= 6.9.0`，而 `tauri-plugin-opener` 与 `tauri-plugin-single-instance`（连最新版）都硬钉 `zbus = '^5.9'`，**上游没有可用升级路径**。此前这条红被覆盖率门的失败挡掉了（step 16 是 `skipped`），#216 修好覆盖率门后才第一次暴露。

## What Changes

- 在 `deny.toml` 的 `[advisories].ignore` 里新增 `RUSTSEC-2026-0724`，并写明用途、为何不能替代、何时可移除。
- 把该段里「All vulnerability advisories continue to block the build」这句策略改成**显式例外**：除本条已论证无升级路径的 Linux 局部拒绝服务外，漏洞告警仍一律阻断构建。
- 不动 `Cargo.lock`、不动依赖版本、不动桌面端的 D-Bus 用法。

## Capabilities

不新增或变更能力。本 change 只调整依赖审计的配置与策略措辞，遵循既有 engineering-governance 规格（纯工程修复，`skip_specs: true`）。

## Impact

- `deny.toml`：`[advisories].ignore` 增加一个条目，段内策略注释改写。该数组是唯一真相源，task 1.7 会把它镜像给 `cargo audit --ignore`，因此只改这一处即让 `cargo deny` 与 `cargo audit` 同步。
- 无代码、API、协议、数据库、IPC、运行时行为变化；无新增依赖；`Cargo.lock` 不变。
- 影响面仅限 Linux 产物：`zbus` 只在 `cfg(target_os = "linux")`（single-instance）与 `cfg(any(target_os = "linux", "dragonfly", "freebsd", "netbsd", "openbsd"))`（opener）上编译，macOS 与 Windows 的产物里没有这个 crate。
