# Design

## Context

见 `proposal.md` 的 Why。此处只记录实现所需的现状与约束。

- `deny.toml` 的 `[advisories].ignore` 是唯一的忽略真相源：`scripts/verify/checks/task-1.7.mjs` 解析该数组并镜像给 `cargo audit --ignore`，因此增删条目只需改这一处。
- `deny.toml` 的 `[advisories].yanked = "deny"`：被 yank 的 crate 版本是硬失败，没有 ignore 通道。
- `LICENSES.md` 与 `apps/desktop/src-tauri/vendor/libmpv/THIRD-PARTY-NOTICES.txt` 由 `scripts/release/generate-third-party-notices.mjs` 从 `cargo metadata` 生成，task 18.1 用 `--check` 判定其是否过期。lockfile 的 crate 集合一变，两份清单就必须重新生成。
- `zbus`/`zvariant` 不在 Echo 的任何 `Cargo.toml` 里，只作为 `tauri-plugin-opener` 与 `tauri-plugin-single-instance` 的传递依赖出现在 lockfile 中。Echo 源码不引用这两个 crate，因此升级它们不需要任何源码适配。

## Goals / Non-Goals

**Goals:**

- 让 `cargo deny check advisories` 在最新 RustSec DB 下无 error、无 warning（即无失效的 ignore 项、无未修复的漏洞、无 yank 的 crate）。
- 让 task 1.7 的在线半（advisories + cargo-audit + pnpm 生产依赖审计）在 `main` 与定时任务下通过。
- 保持许可证清单与 lockfile 一致，使 task 18.1 通过。

**Non-Goals:**

- 不升级 `tauri-plugin-opener` / `tauri-plugin-single-instance` 到新版本（它们仍钉 `zbus = '^5.9'`，而 `zbus 6` 需要 Tauri 生态的插件发布，本 change 不引入）。
- 不引入 `zbus 6`（`^5.9` 约束下不可达，且 `zbus 6` 的 API 变更需要插件侧适配）。
- 不改 Echo 源码、不改 D-Bus 用法、不改桌面端行为。
- 不清理 `deny.toml` 中与 zbus 无关的既有 unmaintained 豁免（`RUSTSEC-2026-0370/0371/0372` 对应的 `zvariant`/`zbus_names`/`zvariant_derive` 仍是 unmaintained 记录，升级不改变其性质；`RUSTSEC-2026-0724` 则是漏洞记录且已修复，必须移除）。

## Decisions

### 决策 1：用 `cargo update` 升 zbus 家族，而不是手工改 `Cargo.lock`

**做法**：在 lockfile 上执行 `cargo update -p zbus -p zvariant -p field-offset`，让 cargo 求解满足现有 manifest 约束的最新版本。

**理由**：`zbus 5.19.2` 满足两个插件的 `^5.9`，`zvariant 5.15.2` 满足 `zbus 5.19.2` 的内部约束，`field-offset 0.3.8` 解除 yank。cargo 求解保证依赖图自洽（`zvariant_utils` 3→4 是 `zvariant_derive 5.15.1` 的要求，随之而来）。

**备选**：
- 手工编辑 `Cargo.lock` 的 version/checksum —— 不可行，checksum 与传递依赖必须由 cargo 求解产生。
- 升级插件到 `zbus 6` 线 —— 会引入 Tauri 版本漂移，与本 change 的最小修复目标冲突。
- 在 `deny.toml` 里 ignore 新告警 —— 与 PR #218 的论证模式相同，但本次存在真实升级路径，ignore 会把可修的漏洞变成长期债务，违反 issue #217 确立的「Remove when: upstream adopts zbus 6」反向条件。

### 决策 2：移除 `RUSTSEC-2026-0724` 忽略项

**做法**：从 `[advisories].ignore` 删除 `RUSTSEC-2026-0724` 及其 20 行论证注释。

**理由**：`zbus 5.19.2` 的 patched 下界是 `^5.19.2`，恰好覆盖该告警。升级后 `cargo deny check advisories` 对该 ID 报 `warning[advisory-not-detected]: no crate matched advisory criteria` —— 忽略项已无对应 crate，继续保留会让 ignore 列表掩盖一个已经不成立的例外，并让后来者误以为该漏洞仍在。

**备选**：保留条目并加注「已被 5.19.2 修复」—— 会被 `cargo deny` 持续报 warning，且 task 1.7 把 ignore 数组镜像给 `cargo audit --ignore`，一个对当前依赖图无效的 ID 只会增加噪音。

### 决策 3：重新生成许可证清单而非手工编辑

**做法**：运行 `node scripts/release/generate-third-party-notices.mjs`（写模式），随后用 `--check` 复核。

**理由**：crate 集合变了（移除 `nix`、`static_assertions`，新增 `zcheapstr`），两份清单的条目数与内容必须由生成器从 `cargo metadata` 推导。手工编辑只会漏掉传递依赖变化。

**备选**：手工加一行 `zcheapstr` —— 会漏掉 `nix`、`static_assertions` 的移除与条目总数变化。

### 决策 4：不改 `Cargo.toml`，不引入 `[patch]`

**做法**：只动 `Cargo.lock`。

**理由**：`zbus`/`zvariant` 不是直接依赖，没有任何 manifest 声明它们；升级由传递约束自然允许。引入 `[patch]` 或直接依赖声明会扩大改动面且无必要。

## Risks / Trade-offs

- **[zbus 5.12 → 5.19 是跨 7 个补丁版本的升级]** → `zbus 5.19.2` 的 MSRV 是 1.87，仓库钉住的工具链是 1.98.1，满足；`cargo check --workspace --all-targets` + 全量 `cargo test` 在本地跑通作为第一道验证，CI 三平台再复核。Echo 不直接调用 zbus API，行为面由插件决定。
- **[zbus 6 未被采用，未来仍可能有需要 6.x 的告警]** → 若将来出现 patched 只落在 6.x 的告警，再评估插件升级路径（issue #217 已记录该条件）；本 change 只解决当前存在升级路径的告警。
- **[`zvariant_utils` 3 → 4 是 major 变更]** → 该 crate 由 `zvariant_derive 5.15.1` 决定，cargo 求解保证自洽；Echo 不直接依赖它。
- **[新 `zcheapstr 1.4.0` 进入依赖图]** → 它是 `zbus 5.19.2` / `zvariant 5.15.2` 的实现依赖；许可证为 MIT/Apache-2.0，在 `deny.toml` 的 allow 列表内，且会被重新生成的清单收录。
- **[`nix` 与 `static_assertions` 离开依赖图]** → 二者是 `zbus 5.12` 的传递依赖，升级后不再需要；移除它们同时消除了 `nix 0.30.1` 的潜在审计面，无源码影响。
- **[本地 advisory DB 可能落后]** → 本地 DB 已是 2026-12-29（含 0740/0741），与 CI 触发失败的那次一致；CI 的在线半会拉取最新 DB，若届时出现新告警，那属于新的、独立的问题，不在本 change 的验收范围内。

## Migration Plan

1. 在 `main` 上开分支 `fix/dependency-zbus-advisories`。
2. `cargo update -p zbus -p zvariant -p field-offset`。
3. 编辑 `deny.toml`，移除 `RUSTSEC-2026-0724` 忽略项与注释。
4. `node scripts/release/generate-third-party-notices.mjs` 重新生成两份许可证清单。
5. 本地跑 task 1.7、`cargo deny check licenses bans sources`、fmt、clippy、全量测试。
6. 开 PR 关联 issue #226；CI 全绿后合并。

**回滚**：`git revert` 合并提交即可回到 `zbus 5.12.0` + 带 `RUSTSEC-2026-0724` 忽略项的状态（即合并前的 main 状态）。回滚后 main 的 task 1.7 会重新变红 —— 这是回滚的已知代价，因此回滚只应在升级被证明不可行时使用。

## Open Questions

无。是否存在 6.x-only 的新告警取决于 RustSec 后续入库内容，不改变本次的规格、做法与任务拆分。
