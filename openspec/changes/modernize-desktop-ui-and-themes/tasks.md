# Tasks

## 1. 前置协调与原型定版

- [x] 1.1 拆分并标记 `align-immersive-player-and-playlist-directory` 的沉浸 delta 由本 change 接替，保留其歌单目录/封面工作；运行 `pnpm exec openspec validate align-immersive-player-and-playlist-directory --strict` 与 `pnpm exec openspec validate modernize-desktop-ui-and-themes --strict`，确认两份 change 无重复 delta。
- [x] 1.2 记录迁移前基线：运行 `pnpm --dir apps/desktop test`、`cargo test -p echo-desktop platform::local_state`、`pnpm --dir apps/desktop test:e2e`，保存既有失败清单；只把与本变更相关的失败纳入修复，不修改无关问题。
- [ ] 1.3 以 `docs/prototype/echo-modern-ui.md` 为逐项检查表建立界面状态映射，覆盖导航、歌曲/目录列表、批量选择、播放栏、队列、音效、设置、同步、导入、加载/空/失败/只读、窄屏和浮层层级；核对每个状态在新原型的宿主与样式，并记录“默认深邃”等早期口径由后续素白、双内置主题、无编辑操作覆盖，确保没有只实现成功态的区域。
- [ ] 1.4 将 `docs/prototype/echo-modern-ui.html` 与 `docs/prototype/echo-modern-ui.md` 整理并晋升为 `docs/prototype/echo-desktop-player.html`：52px 顶栏仅保留面包屑/搜索/设置，导入放到共享资料库工具区；补入外观模块、通用页素白/深邃背景偏好（默认素白）、完整归一化字段、窗口安全区和真实状态占位，提供两张主题卡、方形播放态预览和专用歌词专注按钮；用浏览器打开主界面、沉浸页和全部设置/同步弹窗确认可达。

## 2. 原型生成链与语义 token

- [ ] 2.1 重构 `scripts/extract-prototype-css.mjs` 为稳定注释锚点切片，保留独立 notch 生成路径；运行 `node scripts/extract-prototype-css.mjs` 和 `node scripts/verify/checks/prototype-css-drift.mjs`，验证六个生成 CSS 文件可重复且字节一致。
- [ ] 2.2 把新原型颜色整理为工作区、内容、强调、边框、材质、沉浸和歌词语义 token，替换旧三主题块与未分类固定色；运行 token 引用检查，确认不存在 `cobalt`、`turquoise`、旧 coral 选择器或未定义的 `--p-*` 残留。
- [ ] 2.3 更新 `scripts/verify/checks/task-12.4.mjs`，从“三主题对比度”改为双内置主题、歌词层级、焦点及减少动画检查；运行 `node scripts/verify/checks/task-12.4.mjs --static-only`，确认正文 4.5:1、大号文字/关键图标 3:1 和黑胶旋转例外可验证。
- [ ] 2.4 整理 `main.tsx` 的 CSS 级联及 `artwork.css` / `app-extras.css` 职责，删除被新原型替代的覆盖声明并更新注释；运行 `pnpm --dir apps/desktop typecheck`、`pnpm --dir apps/desktop build` 与原型漂移检查，确认没有重复事实来源或失效 import。

## 3. 默认界面垂直迁移

- [ ] 3.1 按新原型迁移 `App.tsx` 的侧栏、52px 工作区顶栏和常驻框架，顶栏仅保留面包屑/搜索/设置，导入迁入所有视图共享的资料库工具区；运行 `pnpm --dir apps/desktop test -- src/app/App.test.tsx src/app/TitlebarActions.test.tsx src/app/WindowControls.test.tsx`，更新位置断言并验证 macOS/Windows 安全区不重叠、搜索无快捷键提示。
- [ ] 3.2 迁移歌曲表格、歌手/专辑目录、歌单表面、搜索、排序、多选、定位、空态和批量菜单样式，保持 UUID、分页、虚拟列表、选择集和导航行为不变；运行 `pnpm --dir apps/desktop test -- src/features/library/ src/features/playlists/`，并用 50k mock 曲库滚动确认窗口化行数没有退化。
- [ ] 3.3 迁移常驻播放栏、进度/音量、当前播放区、队列与音效浮层的默认视觉：副标题仅歌手、独立歌手链接、来源返回、进度/音量填充与 10px 圆钮遵循注意事项，保持传输命令、面板互斥和队列窗口化；运行 `pnpm --dir apps/desktop test -- src/features/player/PlayerBar.test.tsx src/features/player/QueuePanel.test.tsx src/features/player/EffectsPanel.test.tsx`。
- [ ] 3.4 迁移设置、确认、Toast、文件投放层和 ≤1100/760px 响应式布局，逐一核对键盘焦点、Escape 分层、可读名称与窄屏滚动；运行 `pnpm --dir apps/desktop test -- src/app/accessibility.test.tsx src/app/overlays.test.tsx src/app/narrow.test.tsx src/app/FileDropOverlay.test.tsx` 和 axe 检查。
- [ ] 3.5 为新默认界面建立浏览器视觉基线，覆盖 1440×900、1100px、760px、480px 以及空库/长标题/只读/错误状态；将检查接入 `apps/desktop/e2e/`，运行 `pnpm --dir apps/desktop test:e2e`，确认真实数据而非原型演示数据渲染正确。

## 4. 双内置注册表、选择与首屏恢复

- [ ] 4.1 在前端实现完整 `BuiltInThemeDefinition`、`echo-vinyl` 与 `echo-square` 注册表，逐项固化 design 中的共享字段和封面差异；运行 `pnpm --dir apps/desktop test -- src/features/settings/themes/`，确认定义完整、ID 稳定且组件不读取主题名字符串分支。
- [ ] 4.2 在 `DesktopStateStore` 增加版本化 `appearance.selectedThemeId` 与 `appearance.immersiveBackgroundStyle` 原始槽、原子保存、非法值回退和未来版本保护；运行 `cargo test -p echo-desktop platform::local_state`，证明 theme/window/playbackSession/effects/normalization 与未知字段互不丢失，默认主题/背景分别为 `echo-vinyl`/`light`。
- [ ] 4.3 实现 `get_appearance_state`、`set_appearance_theme`、`set_immersive_background_style` 与 `appearance://changed`，加入 `apps/desktop/src/bridge/index.ts` 并运行 `pnpm --dir apps/desktop generate:ipc`；用集成测试验证两个合法主题 ID、light/dark、非法值拒绝和事件仅在提交后发布。
- [ ] 4.4 实现单一 `AppearanceProvider` 管理主题选择与背景偏好，并在 `main.tsx` 首屏并行恢复，先解析内置定义和背景风格再挂载 React；运行 `pnpm --dir apps/desktop test -- src/features/settings/ src/app/App.test.tsx`，确认“方寸律动”首帧无旧主题闪烁、读取失败回退“黑胶沉浸”与素白且不阻塞资料库。
- [ ] 4.5 退役旧 `useTheme`、旧主题选项、`set_theme` 和 `echo-theme` 键，保留旧桌面 `theme` 原始字段用于降级；运行引用搜索、IPC 生成漂移检查、`pnpm --dir apps/desktop typecheck` 与 `cargo test -p echo-app`，验证旧值只迁移到“黑胶沉浸”且不误报损坏。

## 5. 主题选择与定制说明文档

- [ ] 5.1 实现共享 token 计算器和 HCT→RGB→WCAG 复核，派生配对前景、强调色层级和安全回退；运行 `pnpm --dir apps/desktop test -- src/features/settings/themes/ src/styles/`，覆盖极端封面、预览/实际计算一致性及未启用的 `artworkDark` 声明能力。
- [ ] 5.2 实现外观模块的两张主题卡、键盘选中、即时预览和保存失败恢复，确保没有新建/编辑/复制/重命名/删除/导入/导出按钮；用 deferred bridge mock 验证连续切换以最新选择为准，运行 `pnpm --dir apps/desktop test -- src/features/settings/`。
- [ ] 5.3 在设置通用页实现独立素白/深邃背景偏好，默认素白、即时生效并持久化，明确其不属于主题编辑；运行 `pnpm --dir apps/desktop test -- src/features/settings/ src/features/player/ImmersivePlayer.test.tsx`，验证切换、重启恢复及与两套主题的笛卡尔组合。
- [ ] 5.4 完成跨主题状态色、焦点、随机播放中性样式和减少动画优先级，并更新 `docs/interface-terminology.md` 的主题选择术语；运行 `node scripts/verify/checks/task-12.4.mjs --static-only`、`pnpm --dir apps/desktop test -- src/app/accessibility.test.tsx src/features/player/PlayerBar.test.tsx`。
- [ ] 5.5 编写 `docs/theme-customization.md`，包含架构、完整字段/token 对照、双主题默认值、背景偏好、歌词扫色/字号/ARIA、黑胶结构、增加内置主题步骤、对比度/性能/兼容约束、测试清单及后续编辑扩展建议，并链接 `docs/prototype/echo-modern-ui.md`；增加 `scripts/verify/checks/theme-docs.mjs` 并运行它，核对文档中的 ID、24px、82%/100%、命令和当前实现一致。

## 6. 沉浸背景与封面形态

- [ ] 6.1 扩展 `artworkPalette` 为确定性的 light/dark 双调色板及第二光晕色，保留缓存与 origin-clean 读取；运行 `pnpm --dir apps/desktop test -- src/features/player/`，验证相同像素结果稳定、前景对比达标和旧封面迟到结果不覆盖新封面。
- [ ] 6.2 抽取 `ImmersiveArtwork`，实现黑胶中央封面 56%/`inset:22%`、细密沟槽、分轨环、盘缘、扇形反光与 `top:-21%` 金属唱臂，以及方形尺寸档位、24px 圆角和失败占位；为方形实现未播放 82% ↔ 播放 100% 的 220ms `transform` 律动，减少动画即时到位；运行 `pnpm --dir apps/desktop test -- src/features/player/ImmersivePlayer.test.tsx`，确认无唱臂/旋转、缩放不引发布局重排且歌曲身份不重置。
- [ ] 6.3 将素白/深邃背景偏好及声明式固定背景接入沉浸表面、常驻播放栏与队列，固定模式跳过像素读取；运行播放器组件与样式测试，确认默认素白、深邃即时切换、切歌时三个表面同步且主工作区背景不被连带修改。
- [ ] 6.4 把封面形态、尺寸和排版签名接入 `useLyricsStartOffset`、`useImmersiveCoverFlip` 与当前行定位，播放态 scale 不触发歌词重测；运行 `pnpm --dir apps/desktop test -- src/features/player/useLyricsStartOffset.test.tsx src/features/player/useImmersiveCoverFlip.test.tsx src/features/player/LyricsColumn.test.tsx`，验证形态切换后重测且不复用旧 FLIP 值。

## 7. 歌词视觉与填色性能

- [ ] 7.1 实现歌词字号、行高、对齐、当前行样式、距离/边缘渐隐及声明式映射，固定深邃 58/46/36/28%、素白 68/56/46/38% 和三种布局字号/字重；运行 `pnpm --dir apps/desktop test -- src/features/player/LyricsColumn.test.tsx src/features/player/lyricRows.test.tsx`，覆盖长行换行、悬停恢复和点击 seek。
- [ ] 7.2 实现 `LyricFillController` 与 grapheme 分段，支持关闭、整行和按行时长估算逐字填色；运行 `pnpm --dir apps/desktop test -- src/features/player/`，验证末行时长、暂停、seek、切歌、歌词迟到及 `Intl.Segmenter` 回退，界面与文档不宣称真实逐字时间戳。
- [ ] 7.3 将歌词专注改为仅右上角专用按钮切换，专注 Escape 不退出也不收起播放器；手动滚动保持至下一当前行，同一行不重复滚动，删除 5 秒暂停和“回到当前行”按钮；验证纯文本/无歌词不启动填色、整行 ARIA 与逐字容器隐藏，运行 `pnpm --dir apps/desktop test -- src/features/player/LyricsColumn.test.tsx src/features/player/syncedLyricsColumn.test.tsx src/features/player/ImmersivePlayer.test.tsx src/app/accessibility.test.tsx`。
- [ ] 7.4 对长歌词和高频位置流进行浏览器性能检查，断言只展开当前行字符、普通 memo 行不逐帧 React 重渲、无逐帧字号/高度/blur 动画；运行相关 e2e 与 `pnpm verify:perf`，记录结果并与迁移前基线比较。

## 8. 同步、归一化与替代实现清理

- [ ] 8.1 将同步首页改为 LAN/ObjectStore 概览卡和单实例详情弹窗，保留原状态投影与全部操作；运行 `pnpm --dir apps/desktop test -- src/features/sync/ src/features/settings/SettingsView.test.tsx`，验证一次只挂载一个详情、订阅释放、危险确认和 Escape 后焦点回卡。
- [ ] 8.2 将完整 `NormalizationControls` 迁入设置通用页并从 `EffectsPanel` 删除归一化说明和编辑控件，保留 preamp、当前曲目状态、错误和重试；开启时音效浮层仅显示“音量归一化已开启”；运行 `pnpm --dir apps/desktop test -- src/features/player/NormalizationControls.test.tsx src/features/player/EffectsPanel.test.tsx src/features/settings/SettingsView.test.tsx` 与既有归一化 Rust 测试。
- [ ] 8.3 删除 `TitlebarActions`、旧同步页签、旧主题/样式、无消费者导出和失效测试替身，更新组件注释中的旧品牌区、三主题、深色单一沉浸描述；运行引用搜索、`pnpm --dir apps/desktop lint` 和 `pnpm --dir apps/desktop typecheck`，确认无旧路径或编辑功能残留。
- [ ] 8.4 对设置及嵌套弹窗执行完整键盘/辅助技术回归，覆盖主题保存失败、同步详情、归一化失败、窄屏和系统减少动画；运行 `pnpm --dir apps/desktop test -- src/app/overlays.test.tsx src/app/accessibility.test.tsx src/features/settings/ src/features/sync/`。

## 9. 文档、场景登记与完整验收

- [ ] 9.1 更新 `docs/PRODUCT.md`、`docs/DESIGN.md`、`docs/ROADMAP.md`、`docs/interface-terminology.md` 和相关验收文档，将视觉事实来源、双内置主题、工作区顶栏、同步概览、归一化入口和本机选择边界改为新行为，并链接 `docs/theme-customization.md`；运行旧术语引用检查并核对文档命令。
- [ ] 9.2 通过 OpenSpec 同步流程把五个 delta 合入主规格，运行 `pnpm exec openspec validate modernize-desktop-ui-and-themes --strict` 与 `pnpm exec openspec validate --archived`，确认原 change 的沉浸 delta 未重复合入且新 `appearance-themes` Purpose 完整。
- [ ] 9.3 为新增/修改场景更新 `scripts/verify/scenario-commands.mjs`，运行 `node scripts/verify/gen-scenario-manifests.mjs --write` 生成 manifest/YAML 并同步 `docs/traceability.md`；随后运行 `node scripts/verify/reconcile-scenarios.mjs`、`node scripts/verify/validate-scenario-commands.mjs`、`node scripts/verify/check-scenario-churn.mjs`，确认三方一致且命令有效。
- [ ] 9.4 执行前端完整门禁：`pnpm --dir apps/desktop format:check`、`pnpm --dir apps/desktop lint`、`pnpm --dir apps/desktop typecheck`、`pnpm --dir apps/desktop test`、`pnpm --dir apps/desktop build`、`pnpm --dir apps/desktop test:e2e`，全部通过后检查生成物无意外漂移。
- [ ] 9.5 执行 Rust 与生成链门禁：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-targets`、`node scripts/verify/checks/prototype-css-drift.mjs`、`node scripts/verify/checks/theme-docs.mjs`、`pnpm verify:frontend-fresh`，确认 IPC、原型和文档示例一致。
- [ ] 9.6 完成视觉与交互矩阵验收：“黑胶沉浸”/“方寸律动” × 素白/深邃 × 普通/专注歌词 × 宽屏/中宽/窄屏，覆盖方形暂停 82% 与播放 100%、24px 圆角、专用专注按钮、手动滚动恢复、逐字扫色、歌手链接、进度/音量圆钮、减少动画、seek、切歌、无封面、无歌词和取色失败；将截图与结果保存到本 change 的证据目录并逐条链接对应场景。
- [ ] 9.7 在 macOS、Windows、Linux 实际桌面构建分别验证首屏主题与背景偏好恢复、窗口安全区、播放/歌词/同步回归及外观设置无编辑入口；将平台证据写入 `artifacts/native-attestations/`，未实际执行的平台保持待验证且不得宣称三平台通过。
- [ ] 9.8 运行 `pnpm verify:governance` 和最终 `git status --short`，确认所有场景、追溯、测试和文档一致，删除验证产生的临时日志/截图中间件且仅保留要求的证据；复核本期没有自定义主题、编辑、导入导出或主题资产实现后再进入归档。

## Workflow follow-up

- 完成全部任务、所需平台证据和评审后同步规格并归档 change。
- 归档后运行 `pnpm exec openspec validate --archived` 与 `pnpm verify:governance`，确认主规格、场景登记和归档结果一致。
