# Proposal

## Why

main 的在线依赖审计（任务 1.7）在 #203 合并后仍然失败：`serde_json 1.0.154` 命中 RUSTSEC-2026-0649、RUSTSEC-2026-0650、RUSTSEC-2026-0659，且 `serde` / `serde_core` / `serde_derive 1.0.229` 已被 crates.io 撤回（yanked）。这些锁定版本早于 #203，属于 12 月 5 日后新披露的问题；PR CI 只跑离线审计，未在合并前暴露。

## What Changes

- 使用 Cargo 精确更新 `serde 1.0.229` → `1.0.230`、`serde_json 1.0.154` → `1.0.157`，并同步更新 `serde_core` / `serde_derive` 到 `1.0.230`。
- 检查 `Cargo.lock` 只包含上述包的版本与校验和变化，不引入无关依赖变化。
- 按生成物需要同步第三方许可清单。
- 不修改审计规则，不新增忽略项，不变更产品行为。

## Capabilities

不新增或变更能力；本 change 仅修复依赖审计，遵循既有 engineering-governance 依赖审计规格（纯依赖升级，`skip_specs: true`）。

## Impact

- `Cargo.lock`；若生成物含版本信息，同步 `LICENSES.md` 与 `apps/desktop/src-tauri/vendor/libmpv/THIRD-PARTY-NOTICES.txt`。
- 无 API、数据库、IPC、协议或运行时行为变化。
