# Tasks

## 1. deny.toml：窄化忽略

- [x] 1.1 在 `deny.toml` 的 `[advisories].ignore` 里新增 `RUSTSEC-2026-0724`，条目旁写明：仅 Linux 目标编译（opener `cfg(any(target_os = "linux", ...))`、single-instance `cfg(target_os = "linux")`）、macOS/Windows 产物不含 zbus；影响是本地攻击者让「在文件夹中显示」与「二次启动聚焦」失效、需重启恢复、无数据丢失、无远程向量；上游两个插件（最新版）都钉 `zbus = '^5.9'`，patched 是 `>= 6.9.0`，无升级路径；移除条件是上游任一插件放宽到允许 `zbus >= 6.9.0`。
- [x] 1.2 把该段「All vulnerability advisories continue to block the build」改成显式例外：除本条已逐条论证的例外外，漏洞告警仍一律阻断构建。

## 2. 验证

- [x] 2.1 运行 `cargo deny check advisories`（改动前复现失败：exit 1 + `error[vulnerability] RUSTSEC-2026-0724`；改动后 `advisories ok`、exit 0）。
- [x] 2.2 运行 `cargo audit`（task 1.7 镜像后的忽略列表）确认无漏洞报告。
- [x] 2.3 运行 `node scripts/verify/checks/task-1.7.mjs`。
- [x] 2.4 独占运行 `pnpm verify:governance`，确认整门退出码 0。
- [x] 2.5 运行 `openspec validate --strict`，无 delta spec 后归档。

## 3. 交付

- [ ] 3.1 提交并推送分支 `fix/ignore-rustsec-2026-0724`，创建关联 issue #217 的 Pull Request（中文说明）。
