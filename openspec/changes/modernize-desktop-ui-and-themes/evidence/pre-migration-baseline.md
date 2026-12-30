# 迁移前基线记录（任务 1.2）

> 记录时间：2026-12-30（本地时区 UTC+8）
> 代码基点：`feat/modernize-desktop-ui-and-themes` 分支，任务 1.1 提交 `30cbd4f1`（生产代码与 `origin/main` 一致；生产代码最近一次变更为 `67256d3a`）。
> 运行环境：macOS（Darwin 27.3.0，arm64）、Node `v24.21.0`、pnpm `11.18.0`、rustc `1.98.1`、Google Chrome（`run-e2e.mjs` 默认路径 `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`）。
> 原则：本任务只记录真实基线与既有告警，不修复与本 change 无关的问题，也不把未运行的检查写成通过。

## 1. 必跑命令与真实结果

| # | 任务规定命令 | 退出码 | 耗时 | 结果摘要 | 原始日志 |
| --- | --- | ---: | ---: | --- | --- |
| 1 | `pnpm --dir apps/desktop test` | 0 | 10s（vitest Duration 7.03s） | Test Files **73 passed (73)**；Tests **697 passed (697)**；0 failed | [`pre-migration-baseline/frontend-test.log.txt`](./pre-migration-baseline/frontend-test.log.txt) |
| 2 | `cargo test -p echo-desktop platform::local_state` | 0 | 33s | `src/lib.rs` 单元测试 **35 passed; 0 failed**（`530 filtered out`）；其余 16 个集成测试 target 均为 0 matched（全部 filtered out）；无编译 warning | [`pre-migration-baseline/cargo-local-state.log.txt`](./pre-migration-baseline/cargo-local-state.log.txt) |
| 3 | `pnpm --dir apps/desktop test:e2e` | 0 | 25s | `ok 13.1`：Chromium 真实浏览器 mock-bridge E2E 全部通过（17 条 `ok:` 断言） | [`pre-migration-baseline/frontend-e2e.log.txt`](./pre-migration-baseline/frontend-e2e.log.txt) |

### `test:e2e` 与 `dist` 构建的说明

`apps/desktop/e2e/run-e2e.mjs` 只检查 `apps/desktop/dist/index.html` 与 `apps/desktop/dist/e2e/index.html` 是否存在，**不会自行重新构建**。为避免工作区里 21:23 生成的旧 `dist` 与当前源码不一致：

- 首次直接运行 `pnpm --dir apps/desktop test:e2e` 已通过（exit 0，25s）。
- 随后在同一干净工作树上执行了 `pnpm --dir apps/desktop build`（exit 0，`tsc -b && vite build` 成功，日志见 [`pre-migration-baseline/frontend-build.log.txt`](./pre-migration-baseline/frontend-build.log.txt)），并**重新运行** `pnpm --dir apps/desktop test:e2e`，结果同样为 exit 0、25s、17 条断言全 `ok`。上表与归档日志以重新构建后的最终一次结果为准。
- `dist/` 属于 gitignore 忽略目录，构建未改动任何受 Git 跟踪文件。

### `test:e2e` 通过的 17 条断言清单（按日志原始顺序）

1. `mock bridge installed; built app boots in Chromium`
2. `A1: empty first launch renders the choose-library entry (no network/account)`
3. `A6: search filters the view to the full query word`
4. `A7: playlist CRUD surface renders name + member count`
5. `A14: no operable sync / select-all / manual playlist sort / song edit entry`（注意：这是 **e2e mock seed `A14` 场景** 的断言文案，并非当前生产界面真的没有同步/多选；同步与多选在真实生产设置/列表中已存在）
6. `#133: packaged CSP allows data: preview images and stays blob:-free`
7. `#133: picked cover preview renders a decoded data: JPEG in Chromium`
8. `import: mixed result returns to idle and exposes failure detail`
9. `import: all-failure result shows a dialog without a success summary`
10. `A8: clicking "歌曲 4" renders it as now-playing in the player bar`
11. `A9: 歌词专注阅读 rearranges the immersive surface; lyrics keep the gap over the song title before and after it; Escape unwinds it first`
12. `A85: 沉浸式播放器从当前播放区 FLIP 入场、退场延迟卸载且不可交互并恢复焦点、body 类与状态收敛、减少动画即时完成且唱片继续旋转`
13. `A13: Escape handled; keyboard/narrow/overlay stack covered by the axe suite`
14. `audio effects: player-bar entry, preset selection, enable, keyboard EQ editing, narrow viewport and Escape dismissal`
15. `A15: 沉浸式背景取自封面并素白化，浅色底 + 深色墨对比 ≥ 7:1，两首不同封面得到不同背景，无封面回退主题纸色`
16. `#76: Windows caption buttons render, drive minimize/close/toggle and track the window state`
17. `#76: no caption buttons without the Windows platform (macOS/Linux/web stay native)`

## 2. 既有失败清单

**本次迁移前基线三条命令的既有失败数为 0：**
- 前端 vitest 失败文件：0；失败用例：0。
- `cargo test -p echo-desktop platform::local_state` 失败测试：0。
- `pnpm --dir apps/desktop test:e2e` 失败断言：0。

因此本 change 不存在「需要先修复的既有测试失败」，也不允许后续任务把新引入的失败解释为「迁移前既有失败」。

## 3. 迁移前已存在的非阻断告警与观察项（如实记录，本任务不修复）

### 3.1 前端 `act(...)` 告警（75 条，分布在 8 个测试文件 / 40 个测试用例）

测试全部通过，但 stderr 中有 75 条 `Warning: An update to TestComponent inside a test was not wrapped in act(...)`：

| 测试文件 | `act(...)` 告警条数 | 涉及测试用例数 |
| --- | ---: | ---: |
| `src/app/App.test.tsx` | 3 | 3 |
| `src/app/menuAction.test.tsx` | 7 | 3 |
| `src/app/useAppShell.test.tsx` | 6 | 6 |
| `src/features/library/useSongs.test.ts` | 8 | 3 |
| `src/features/notch/NotchPlayer.test.tsx` | 12 | 12 |
| `src/features/player/EffectsPanel.test.tsx` | 6 | 2 |
| `src/features/player/ImmersivePlayer.test.tsx` | 6 | 5 |
| `src/features/settings/SettingsView.test.tsx` | 27 | 6 |
| **合计** | **75** | **40** |

处置：与本 change 无直接因果关系的 `act` 告警不在基线任务中顺手修改；后续改动对应文件时若新增异步状态更新，不得再扩大告警数量。

### 3.2 Rust `platform::local_state` 测试覆盖边界

`cargo test -p echo-desktop platform::local_state` 过滤后只命中 35 个单元测试（集成测试 target 全部 0 命中）。后续任务 4.2/4.3 新增 `appearance` 持久化与 IPC 测试时，仍以该命令检查单元测试不回退，并按任务要求另跑对应集成测试文件，不能只靠过滤器名称误判集成测试已执行。

### 3.3 `openspec validate --archived` 既有失败（非本任务 1.2 命令，仅作后续 9.2/归档参考）

在 1.1 前预检中运行 `pnpm exec openspec validate --archived`，基线即 **11 failed / 104 passed**（`2026-10-13-introduce-audio-effects-equalizer`、`2026-10-20-clarify-sync-module-ownership`、`2026-10-20-introduce-lan-library-sync`、`2026-10-24-fix-lyrics-offset-stale-measurement`、`2026-10-31-enforce-library-first-durability`、`2026-11-02-ci-pr-under-10-min`、`2026-11-09-add-macos-notch-player`、`2026-12-02-fix-lan-host-baseline-batch-confirmation`、`2026-12-14-make-lan-sync-non-blocking`、`2026-12-27-ignore-rustsec-2026-0724`、`2026-12-30-fix-dependency-zbus-advisories` 存在历史未勾选任务）。本 change 不修改这些归档 change。

### 3.4 本 change 后续会按规格**有意更新**的旧行为断言（不属于基线失败，列出以防误判为回归）

以下测试当前在基线中通过，断言的是旧交互；后续对应任务迁移后需同步更新断言，而不应为了保留旧断言回退新行为：

1. **歌词点击/区域激活进入专注、Escape 先退出专注、5 秒暂停恢复、「回到当前行」、滚动后误触防护**：
   - `apps/desktop/src/features/player/ImmersivePlayer.test.tsx`、`LyricsColumn.test.tsx`、`syncedLyricsColumn.test.tsx`
   - `apps/desktop/e2e/a9-lyrics-focus.mjs`（当前通过 `block.click()` 点击 `.lyrics` 进入专注，并断言 Escape 先退出专注；新规格要求只能用右上角专用按钮切换专注，专注下 Escape 不退出专注也不收起播放器）
   - `apps/desktop/e2e/run-e2e.mjs`（A9 文案）
2. **导入与设置位于顶栏品牌区/标题栏条**：
   - `apps/desktop/src/app/TitlebarActions.test.tsx`、`App.test.tsx`（如 `keeps the import entry in the titlebar strip ...`）、`accessibility.test.tsx`（Tab 顺序断言）
   - 新规格：52px 顶栏仅面包屑/搜索/设置，导入在共享资料库工具区。
3. **旧三主题（coral / cobalt / turquoise、wine / green）与 `set_theme` / `echo-theme` / `localStorage` 主题偏好**：
   - `apps/desktop/src/app/App.test.tsx`、`useAppShell.test.tsx`、`SettingsView.test.tsx`、`scripts/verify/checks/task-12.4.mjs`
   - 新规格：仅 `echo-vinyl` / `echo-square` 两张主题卡 + 通用页素白/深邃背景偏好（默认素白），持久化到 `DesktopStateStore.appearance`。
4. **同步页签（`sync tabs`）与音效浮层内归一化控件**：
   - `SettingsView.test.tsx`（`switches sync tabs with the arrow, Home and End keys`）、`EffectsPanel.test.tsx`、`NormalizationControls.test.tsx`
   - 新规格：同步首页为 LAN/ObjectStore 两张概览卡 + 单实例详情弹窗；归一化完整控制迁入设置通用页（含 preamp 与当前曲目状态），音效浮层只在归一化开启时显示「音量归一化已开启」。
