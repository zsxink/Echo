# Proposal

## Why

`main` 的 `Governance static gates` 作业红在 `Verify dependency audit gate`（task 1.7）：RustSec 于 2026-12-29 入库 `RUSTSEC-2026-0740`（zbus 拒绝服务）与 `RUSTSEC-2026-0741`（zvariant 内存耗尽），另有 `field-offset 0.3.6` 被 crates.io yank。`deny.toml` 的 `yanked = "deny"` 与漏洞告警默认阻断三者叠加，使 main 持续红。

PR #218（issue #217）当时认定「上游没有可用升级路径」，因为 `RUSTSEC-2026-0724` 的 patched 版本是 `>= 6.9.0`，而 `tauri-plugin-opener` 与 `tauri-plugin-single-instance` 硬钉 `zbus = '^5.9'`。**该结论现已过时**：新告警的 patched 下界落在 5.x 线上（`^5.19.2` / `>= 5.15.2`），`zbus 5.19.2` 完全落在插件的 `^5.9` 约束内，升级路径存在。

## What Changes

- `Cargo.lock`：升级 zbus 家族到修复版本 —— `zbus` 5.12.0 → 5.19.2、`zvariant` 5.8.0 → 5.15.2、`zbus_names` 4.2.0 → 4.3.5、`zvariant_derive` 5.8.0 → 5.15.1、`zvariant_utils` 3.2.1 → 4.2.1；`field-offset` 0.3.6 → 0.3.8（解除 yank）。
- `deny.toml`：移除 `[advisories].ignore` 中的 `RUSTSEC-2026-0724` 及其论证注释。升级到 `zbus 5.19.2` 后该告警已被修复，`cargo deny` 报 `advisory-not-detected`（忽略项已无对应 crate），保留它等于掩盖一个已不成立的例外。
- 重新生成 `LICENSES.md` 与 `apps/desktop/src-tauri/vendor/libmpv/THIRD-PARTY-NOTICES.txt`：crate 集合变化（移除 `nix`、`static_assertions`，新增 `zcheapstr`），许可证清单必须与 lockfile 一致，否则 task 18.1 阻断。
- 不改 Echo 源码，不改插件依赖声明，不改桌面端 D-Bus 用法。

## Capabilities

不新增或变更能力。本 change 只调整依赖版本与依赖审计配置，遵循既有 engineering-governance 规格（纯工程修复，`skip_specs: true`）。

## Impact

- 依赖：`Cargo.lock`（zbus 家族 6 个 crate + field-offset + 传递依赖变化）；`deny.toml`（忽略列表减 1 条）。
- 生成物：`LICENSES.md`、`apps/desktop/src-tauri/vendor/libmpv/THIRD-PARTY-NOTICES.txt` 重新生成。
- 影响面仅限 Linux 产物：`zbus` 只在 `cfg(target_os = "linux")`（single-instance）与 `cfg(any(target_os = "linux", "dragonfly", "freebsd", "netbsd", "openbsd"))`（opener）上编译，macOS 与 Windows 的产物里没有这个 crate；Echo 源码不直接引用 `zbus`/`zvariant`，仅经由插件使用。
- 无 API、协议、IPC、运行时行为变化；无新增依赖。
