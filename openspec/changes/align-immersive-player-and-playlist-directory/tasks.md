## 协调与接替说明（非任务组）

自 2026-12-30 起，本 change 原有的 `immersive-lyrics` delta（原第 2 组 `IL-R10`、第 3 组 `IL-R11`，以及原 6.5 加回「界面基准」行的步骤）已由 `modernize-desktop-ui-and-themes` 接替并移出本 change 的 `specs/` 目录，原文存档于 `superseded-immersive-lyrics.md`。本 change 剩余范围仅为 `playlist-management` 的歌单目录与封面工作（`PM-R13` 4 个场景、`PM-R14` 3 个场景，共 7 个场景）。以下任务编号已按剩余分组连续重排。

## 1. 规格归位（本阶段）

- [ ] 1.1 确认 `openspec/specs/playlist-management/spec.md` 中的两个新增 Requirement 已逐字保留在本 change 的 `specs/playlist-management/spec.md` delta 中，且 `specs/` 下不再包含 `immersive-lyrics` delta；用 `git diff` 与 `openspec validate` 核对两份 change 无重复 delta
- [ ] 1.2 确认 `openspec/specs/playlist-management/spec.md` 保持未提前写入新增 Requirement 的基线状态（若发现被重新写入主规格，先回退该文件到基线再提交），保证主规格与 delta 不重复
- [ ] 1.3 运行 `node scripts/verify/reconcile-scenarios.mjs`，确认主规格、traceability 与 manifest 场景集合一致、无 mismatches
- [ ] 1.4 运行 `pnpm exec openspec validate align-immersive-player-and-playlist-directory --strict` 与 `pnpm exec openspec validate modernize-desktop-ui-and-themes --strict`，确认两份 change 均通过

## 2. 全部歌单目录（PM-R13）

- [ ] 2.1 在 `apps/desktop/src/features/playlists/` 与 `apps/desktop/src/app/` 增加「全部歌单」入口与视图类型，使激活后显示歌单卡片与实际总数、不展示歌曲选择列或批量工具，覆盖 `PM-R13-S01`
- [ ] 2.2 实现名称/创建时间 × 升序/降序排序（默认创建时间降序），并让侧边歌单导航与目录保持同序，覆盖 `PM-R13-S02`
- [ ] 2.3 实现拖动歌单卡片调整条目顺序（仅改展示顺序，不改成员与内部歌曲顺序），覆盖 `PM-R13-S03`
- [ ] 2.4 打通卡片编辑按钮、详情编辑按钮、上下文菜单三个入口到同一编辑对话框，且不触发播放或卡片导航、关闭后恢复焦点，覆盖 `PM-R13-S04`
- [ ] 2.5 运行桌面前端测试，确认 PM-R13 四条场景断言通过

## 3. 封面预览与可恢复状态（PM-R14）

- [ ] 3.1 核对 `PlaylistNameDialog.tsx` 已有的封面预览与选择入口，补前端断言覆盖 `PM-R14-S01`（预览并保存）与 `PM-R14-S02`（取消不修改）
- [ ] 3.2 核对图片读取/保存失败路径的提示与状态保留（名称、已有封面、可重试入口），补断言覆盖 `PM-R14-S03`
- [ ] 3.3 确认保存成功后目录卡片与侧边导航封面同步、重命名不丢封面关联，补断言或复用后端用例
- [ ] 3.4 运行桌面前端测试，确认 PM-R14 三条场景断言通过

## 4. 场景登记与归档

- [ ] 4.1 在 `scripts/verify/scenario-commands.mjs` 为 `playlist-management` 新增的 7 个场景填入已实现且可执行的 command，运行 `node scripts/verify/gen-scenario-manifests.mjs --write` 重新生成 `scripts/verify/manifest.json` 与 `tests/scenarios/*.yaml`（不得手工编辑 manifest）
- [ ] 4.2 同步 `docs/traceability.md`，运行 `node scripts/verify/reconcile-scenarios.mjs` 确认 `spec = trace = manifest`（在当前主规格基线上 +7）且无 mismatches
- [ ] 4.3 运行 `node scripts/verify/validate-scenario-commands.mjs`、`node scripts/verify/check-scenario-churn.mjs`，确认命令有效且未突破冻结上限
- [ ] 4.4 运行 `pnpm verify:governance` 完整门禁，确认全部检查通过
- [ ] 4.5 归档本 change（`openspec archive`），确认仅将 `playlist-management` 的 7 个场景合入主规格（不触碰 `immersive-lyrics`）、三方场景集合一致且 `pnpm exec openspec validate --archived` 通过
