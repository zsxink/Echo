# Tasks

## 1. 依赖升级

- [x] 1.1 在 `main` 基线上执行 `cargo update -p zbus -p zvariant -p field-offset`，确认 lockfile 中 `zbus` = 5.19.2、`zvariant` = 5.15.2、`zbus_names` = 4.3.5、`zvariant_derive` = 5.15.1、`zvariant_utils` = 4.2.1、`field-offset` = 0.3.8，且 `nix`/`static_assertions` 已离开依赖图；验证方式：`grep -A1 'name = "zbus"' Cargo.lock` 等逐项核对
- [x] 1.2 运行 `cargo check --workspace --all-targets`，验证方式：命令以 0 退出且无 error

## 2. 依赖审计配置

- [x] 2.1 从 `deny.toml` 的 `[advisories].ignore` 移除 `RUSTSEC-2026-0724` 及其论证注释；验证方式：`node scripts/verify/checks/task-1.7.mjs` 的镜像行不再列出该 ID
- [x] 2.2 运行 `cargo deny check advisories`，验证方式：输出 `advisories ok` 且无 `warning[advisory-not-detected]`、无 `error[vulnerability]`、无 `error[yanked]`
- [x] 2.3 运行 `cargo deny check licenses bans sources`，验证方式：输出 `bans ok, licenses ok, sources ok`

## 3. 许可证清单同步

- [x] 3.1 运行 `node scripts/release/generate-third-party-notices.mjs` 重新生成 `LICENSES.md` 与 `apps/desktop/src-tauri/vendor/libmpv/THIRD-PARTY-NOTICES.txt`；验证方式：脚本打印写入的两个文件路径，`git status` 显示两文件被修改
- [x] 3.2 运行 `node scripts/release/generate-third-party-notices.mjs --check` 与 `node scripts/verify/checks/task-18.1.mjs`；验证方式：前者打印 `ok third-party inventory: ...`，后者打印 `ok 18.1: licensing & privacy notices contract holds (issue #66)`

## 4. 回归验证

- [x] 4.1 运行 `cargo fmt --all -- --check` 与 `cargo clippy --workspace --all-targets --all-features -- -D warnings`；验证方式：两条命令均以 0 退出且无 warning
- [x] 4.2 运行 `cargo test --workspace --all-targets --all-features`；验证方式：全部测试通过、无失败用例
- [x] 4.3 运行 `node scripts/verify/checks/task-1.7.mjs`（在线半实际执行）；验证方式：打印 `ok 1.7: cargo-deny, cargo-audit, frontend prod audit and license inventory pass`
- [x] 4.4 运行 `pnpm verify:governance`；验证方式：命令以 0 退出（覆盖率、规模、生成物漂移、场景三方对账全通过）

## 5. 提交与 PR

- [ ] 5.1 提交改动并推送 `fix/dependency-zbus-advisories` 分支，验证方式：`git log origin/fix/dependency-zbus-advisories -1` 显示本次提交
- [ ] 5.2 创建关联 issue #226 的 PR（中文标题与正文，Closes #226），并在正文的验证清单列出第 4 组实际执行的命令；验证方式：`gh pr view` 输出的 body 含 `Closes #226`

## Workflow follow-up

- 按项目规则先归档本 change、再创建 Pull Request；CI 三平台全绿后合并。
- 归档后确认 `openspec/changes/archive/` 下存在本 change 目录，且 `openspec validate --all --strict` 通过。
