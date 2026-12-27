# Design

## Context

`deny.toml` 的 `[advisories].ignore` 是依赖审计的唯一真相源：`cargo deny check advisories` 直接读它，task 1.7 的 `readAdvisoryIgnores()` 也从同一个数组里解析出忽略项，镜像成 `cargo audit --ignore <id>`。因此「让两个工具一起放过某条告警」只需要改这一个数组。

`RUSTSEC-2026-0724` 的事实边界：

| 事实 | 出处 |
|---|---|
| patched 版本 `>= 6.9.0`；入库日期 2026-12-26；分类 denial-of-service；CVSS `AV:L/AC:L/PR:L/UI:N/S:U/C:N/I:N/A:H` | RustSec advisory-db `crates/zbus/RUSTSEC-2026-0724.md` |
| `tauri-plugin-opener` 最新 2.7.3 的 zbus 依赖是 `cfg(any(target_os = "linux", "dragonfly", "freebsd", "netbsd", "openbsd"))` 且 `zbus = '^5.9'` | crates.io 依赖清单 |
| `tauri-plugin-single-instance` 最新 2.5.5 的 zbus 依赖是 `cfg(target_os = "linux")` 且 `zbus = '^5.9'` | crates.io 依赖清单 |
| 当前锁定 `zbus 5.12.0`；`^5.9` 允许 5.19.0 但不允许 6.9.0 | `Cargo.lock` |
| opener 每次 `reveal_item_in_dir` 新建一条 session 连接；single-instance 在启动时建一条长连接并持有 well-known name | 插件源码 `reveal_item_in_dir.rs:216`、`platform_impl/linux.rs:56` |

RustSec 给的缓解手段是「服务方在 `zbus::Connection::closed()`（5.18 起可用）返回时退出，让 systemd 重新拉起」。Echo 不持有这些连接 —— 连接由 Tauri 插件内部创建，Echo 既拿不到句柄也没有自己的 D-Bus 服务，因此这条缓解在 Echo 侧无法实施。

## Goals / Non-Goals

**Goals:**

- 依赖审计门恢复绿，且忽略项是**逐条论证过的窄条目**，不是把一类告警整体放过。
- 策略措辞与实际行为一致：漏洞告警仍然阻断构建，只对这一条已论证「无升级路径 + 影响面受限」的例外开口子。
- 只改 `deny.toml`，不牵动依赖树。

**Non-Goals:**

- 不升级 `zbus`（`^5.9` 选不到 patched 版本）。
- 不升级两个 Tauri 插件（最新版仍然钉 `^5.9`，且会连带要求 `tauri ^2.12`，对这条告警零收益）。
- 不改桌面端的 D-Bus 用法，也不自研替代插件。
- 不动 `Cargo.lock`、不动许可清单、不动任何 Rust 代码。

## Decisions

**决定一：窄化 ignore + 显式策略例外，而不是整体放宽。** `[advisories].ignore` 里的既有条目都是「unmaintained」类，段内那句「All vulnerability advisories continue to block the build」是有意为之的边界。本条是**真漏洞**（拒绝服务），因此不能悄悄加进列表：写法上在条目旁写明它为什么能被接受（仅 Linux 目标编译、仅本地攻击者、影响仅两项 UX 功能且需重启恢复、无数据丢失、无远程向量），并把策略那句改成「除已逐条论证的例外之外，漏洞告警一律阻断构建」。这样下次再出现漏洞告警时，读注释的人能立刻看出这里的判断标准。

**决定二：不升级依赖，因为升级路径根本不存在。** `zbus >= 6.9.0` 需要 `tauri-plugin-opener` 与 `tauri-plugin-single-instance` 放宽到 `^6`，而两个插件的最新发布版都还是 `^5.9`。等上游适配是唯一正确路径；强行把 `zbus` 提到 5.19.0 也只是让 `Connection::closed()` 可用，而连接不在 Echo 手里，这条缓解用不上，且 cargo-deny 仍会把 5.19.0 判为 vulnerable（patched 是 `>= 6.9.0`）。因此升级在今天没有任何收益，只增加变更面。

**决定三：可移除条件写进注释。** 注释里写明移除条件：上游任一插件放宽到允许 `zbus >= 6.9.0` 时，本条即可从 ignore 列表删除。

## Risks / Trade-offs

- [忽略一条真漏洞意味着 Linux 产物带着这个缺陷发布] → 影响面已界定：仅本地攻击者、仅两项 UX 功能失效、需重启恢复、无数据丢失、无远程向量；macOS 与 Windows 产物不含 zbus。同时把移除条件写死在注释里，避免它变成永久条目。
- [忽略列表越堆越长会掩盖新告警] → `cargo deny` 对被忽略但未遇到的条目会报 `advisory-not-detected` 警告（本次新增条目会出现在这个警告里），新告警仍然以 `error[vulnerability]` 形态阻断；列表里每条都有注释说明为何被接受。
- [只改 `deny.toml` 而 CI 用的 cargo-deny 版本与本地不同，行为可能不一致] → CI 用 `cargo install cargo-deny --locked`（当前 0.21.0），本地同版本；改动本身是配置项，不随版本改变语义。
