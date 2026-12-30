# Proposal

## Why

commit `41692a8`（「新增音效与均衡器 change」）把工作区里两批与本分支主题无关的规格改动一并提交了：沉浸式播放器的布局/主题要求，以及歌单目录与封面编辑要求。这两批文本**直接写进了 `openspec/specs/`**，既没有对应的 OpenSpec change，也没有在 `docs/traceability.md` 和 `scripts/verify/manifest.json` 登记场景。

后果是发布门禁的三方集合对不上：`spec 438 = trace 423 = manifest 423`，`pnpm verify:governance` 在第一项 `scenario reconciliation` 就红，且该失败与本分支的音效工作无关、无法在音效 change 内消化。缺登记的 15 个场景为 `IL-R10-S01..S05`、`IL-R11-S01..S03`、`PM-R13-S01..S04`、`PM-R14-S01..S03`。

把未完成的工作放进 `openspec/specs/`（「已发布的规格」）本身就是流程倒置：主规格只应承载已经实现并验证的行为，未实现的行为属于 change。本 change 收拢这批工作，让主规格回到可核对的基线。

## 协调与接替说明（2026-12-30 更新）

本 change 已按 `modernize-desktop-ui-and-themes` 的前置协调要求拆分：

- **`immersive-lyrics` delta 由 `modernize-desktop-ui-and-themes` 接替**：原 `specs/immersive-lyrics/spec.md` 中的两个 Requirement（`IL-R10` 沉浸式布局与歌词定位的几何对齐、`IL-R11` 沉浸模式的主题连续与分层退出）已从本 change 的 `specs/` 移出，原文逐字存档于 [`superseded-immersive-lyrics.md`](./superseded-immersive-lyrics.md)（不参与 delta 解析与归档合并）。
- 本 change 不再修改或归档 `openspec/specs/immersive-lyrics/spec.md`；所有沉浸布局、封面形态、素白/深邃背景、歌词专注、手动滚动、扫色与显隐过渡规格统一归 `modernize-desktop-ui-and-themes`。
- 本 change 仅保留 `playlist-management` 的两个 Requirement（歌单目录与编辑一致、封面预览与可恢复状态，共 7 个场景）的所有权与后续实现工作。
- 与旧文本的差异说明：
  - 原 `IL-R11-S03`（滚动后 180ms 误触防护）基于“点击歌词区域切换专注”的旧交互；新交互中专注只由右上角专用按钮切换，空白点击/Enter/Space/Escape 均不切换专注，因此该误触场景不再适用。
  - 原 `IL-R11-S01` 的“深色派生背景”由新规格改为素白（默认）/深邃可选背景，三表面（沉浸、播放栏、队列）同步取色保留并由新 change 覆盖。
  - 原 `IL-R10` 中与新视觉不冲突的几何细节（多行长句按实际高度居中、首尾留白、761–980px 纵向重排、≤760px 约五行预览与安全区预留）作为实现核对项移交 `modernize-desktop-ui-and-themes` 的界面状态映射与原型整理继续落实，不通过本 change 重复写主规格。
- 下文“当前落地状态”与“影响”中的 15 个场景、`IL-R10`/`IL-R11` 描述与 438 场景计数均为 2026-10-04 拆分当时的历史记录；当前本 change 实际拥有的 delta 仅为 `playlist-management` 的 7 个场景（`PM-R13-S01..S04`、`PM-R14-S01..S03`），当前仓库 `reconcile-scenarios` 基线为 718 场景。原留存的「界面基准」行不再由本 change 加回 `immersive-lyrics` 主规格（该规格的视觉基准更新归 `modernize-desktop-ui-and-themes`）。

## What Changes

- ~~把 `immersive-lyrics` 的两个新增 Requirement（沉浸式布局与歌词定位的几何对齐、沉浸模式的主题连续与分层退出）~~（**已接替移出**，见上方协调说明）和 `playlist-management` 的两个新增 Requirement（全部歌单目录与编辑一致、封面预览与可恢复状态）从 `openspec/specs/` 移出，作为本 change 的 delta spec（现仅存 `playlist-management`）。
- `openspec/specs/immersive-lyrics/spec.md` 与 `openspec/specs/playlist-management/spec.md` 回退到 `main` 的版本，`scenario reconciliation` 恢复 `spec 423 = trace 423 = manifest 423`。
- 同一次提交里另有一行非 Requirement 的增量，一并移出主规格并在此留存原文，避免静默丢失：

  > 界面基准：`docs/prototype/echo-desktop-player.html`（2026-09-30 对照）。原型中的测试歌词、固定曲目与模拟反馈不作为播放或持久化成功的依据；歌词来源、seek 与手动滚动规则仍按本规格执行。

  该行不产生场景 ID，不影响 reconciliation；归档时应与 IL 要求一同回到主规格。
- 记录这批要求的当前落地状态，作为后续实施与验收的起点：
  - `IL-R10`（宽屏/中等宽度/窄屏布局、歌词按实际高度居中、首尾留白）已在 `main` 实现（`apps/desktop/src/styles/player.css`、`styles/responsive.css`、`features/player/LyricsColumn.tsx`、`useLyricsStartOffset.ts`），但只有宽泛的浏览器 e2e（`task-13.1.mjs` 覆盖的 A9）间接触及，没有隔离断言，无 vitest 覆盖。
  - `IL-R11-S01`（主题同步）已有 `--player-background` 变量写入，但三个表面同步未被断言；`IL-R11-S02`（分层收起）在 `ImmersivePlayer.test.tsx` 已有通过用例；`IL-R11-S03`（滚动后 180ms 误触防护）**尚未实现**。
  - `PM-R13`（「全部歌单」目录、排序、拖动、编辑入口）**尚未实现**；`PM-R14` 的封面选择/预览/失败处理已在 `PlaylistNameDialog.tsx` 实现，但无前端测试（仅 `crates/echo-desktop` 有后端封面持久化用例）。
- 明确非目标：本 change 只做规格归位与现状登记，**不实现**歌单目录、拖动排序、180ms 误触防护，**不写**测试，**不登记**场景。场景登记与 delta 同步发生在实现完成、验证通过、归档时（见 `AGENT.md` 的 OpenSpec 流程）。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- ~~`immersive-lyrics`~~（已由 `modernize-desktop-ui-and-themes` 接替，本 change 不再修改该 capability）。
- `playlist-management`: 新增要求「全部歌单目录与歌单编辑必须保持一致」「编辑歌单封面必须提供预览与可恢复状态」。

## Impact

- 只影响 `openspec/specs/` 中的 `playlist-management/spec.md`（`immersive-lyrics` 已移交 `modernize-desktop-ui-and-themes`）、本 change 目录，以及后续实现歌单功能时的桌面前端代码；`docs/traceability.md` 与 `scripts/verify/manifest.json` 在本阶段保持当前基线条数不变（这批场景尚未实现，不应提前登记为可执行场景）。
- 不修改生产代码、不改 CI 配置、不改门禁脚本。
- 实施阶段仅涉及 `apps/desktop/src/features/playlists/`（目录、排序、拖动、封面）与 `apps/desktop/src/app/`（导航入口、视图类型），遵循 `docs/DESIGN.md` 分层与 `openspec/CODE_STANDARDS.md`；界面基准为 `docs/prototype/echo-desktop-player.html` 与 `docs/interface-terminology.md`（原型中的模拟存储不作为实现依据）。
- 本 change 处于规划状态：`playlist-management` delta 归档时合并回主规格，净变化为 `playlist-management` 新增 2 个 Requirement（7 个场景）并完成场景登记；不再触碰 `openspec/specs/immersive-lyrics/spec.md`。
