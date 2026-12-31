# 任务 1.4 原型产品化与浏览器实测证据

> 分支：`feat/modernize-desktop-ui-and-themes`
> 运行环境：macOS（Darwin 27.3.0，arm64）、Node `v24.21.0`、pnpm `11.18.0`、Google Chrome（headless=new，本机 `/Applications/Google Chrome.app`）。
> 权威实施契约：`evidence/ui-state-mapping.md`（任务 1.3）。

## 1. 产物与只读边界

- 新产出：`docs/prototype/echo-desktop-player.html`（单文件离线可开，仅 1 个 `<style>` 与 1 个 `<script>`，封面为内联 SVG `data:` URL，无外部网络依赖）。
- 视觉来源保持不变：`docs/prototype/echo-modern-ui.html` 与 `docs/prototype/echo-modern-ui.md` 本次未修改；不依赖 `artifacts/drafts/`。
- 保留旧提取器 5 个行首锚点（顺序与列 0 位置不变）与 5 个 `/* @product-css:<name> */` 注释标记，使旧 `prototype-css-drift.mjs` 报「文件内容 drift」而非「anchor not found」。
- 第 1 组约束边界：未修改 `apps/desktop/src/`、`apps/desktop/src/styles/*.css`、`scripts/extract-prototype-css.mjs`、`.github/workflows`、`openspec/specs/**` 以及本 change 与各 change 的 `specs/` delta。
- 本次复核的可重复验证发现一个暂停态缺陷：`player=paused#player` 打开时播放 ticker 不执行，旧 `openImmersive` 因而没有初始化 `.lyric-line.is-current`。现仅在 `openImmersive` 设置 `state.geometrySettled = false` 后补一次 `updateLyricTick(true)`，让暂停打开也初始化当前行并保持后续几何定位规则；新增浏览器断言覆盖该回归。

## 2. 产品边界与 16 项要求落实摘要

1. **顶栏 52px 与共享导入工具区**：顶栏仅面包屑、搜索、设置（≤760px 额外显示 `#sidebar-toggle`），无 `<kbd>`、无导入；搜索与设置右端相邻（实测间距与垂直中心偏差满足契约）。7 类视图（全部歌曲、最近添加、喜欢的音乐、歌手、专辑、歌单详情、歌手/专辑分组详情）均渲染 `.library-tools .import-button`；只读状态下全部 `disabled` 且 `title="当前音乐库为只读状态"`。
2. **双主题与浅色共享工作区**：内置主题只有 `echo-vinyl`（黑胶沉浸，默认）与 `echo-square`（方寸律动）。两套共享同一浅色工作区 token；沉浸封面形态由 `data-artwork-kind="vinyl|square"` 驱动，不按主题名写工作区 CSS 分支。外观模块只渲染两张 `.theme-card`（含方形播放态预览），不含自定义/编辑/复制/重命名/删除/导入/导出/背景图导入。
3. **素白/深邃沉浸背景偏好**：设置 → 通用页 `role="radiogroup"` `aria-label="沉浸式播放器背景风格"`，`data-immersive-style="light|dark"`，默认素白（`light`），白名单校验并持久化到本机键 `echo-proto-appearance-theme` / `echo-proto-immersive-bg`（旧 `echo-theme` 与旧主题值自动升级为 `echo-vinyl` 并清除旧键；保存失败回滚到已确认值并提示）。
4. **方形封面**：24px 圆角，暂停/停止 `scale(.82)`、播放 `scale(1)`，`transform` 过渡约 220ms、无唱臂、无唱片旋转、不重排；`prefers-reduced-motion: reduce` 下 `transition: none` 立即到位。
5. **黑胶唱片**：中央封面 `inset: 22%`（直径为舞台 56%）、多层同心沟槽与分轨环、盘缘与扇形高光（`mixBlendMode` 全为 `normal`）、金属唱臂（转轴/配重/唱头，`top: -21%`），深浅背景下清晰可见。
6. **歌词专注与 Escape 语义**：只由 `#btn-toggle-lyrics-focus` 进出（在收起按钮左侧，44×44、图标 20×20、间距 2px、纯图标透明、无 `kbd`/文本节点/`title`；`html:hover` 显示、移出窗口隐藏、`:focus-visible` 可见）；`aria-label` 为「进入歌词专注模式」/「退出歌词专注模式」并同步 `aria-pressed`。专注下 Escape 被消费（不退出专注也不收起、不删栈注册），更高层浮层先关；普通 Escape 收起；`#btn-collapse-immersive` 的 `aria-label` 恒为「收起播放器」且始终收起整个沉浸。退出专注用 `opacity`/`transform` + 延迟 `visibility` 过渡而非 `display: none`。
7. **歌词滚动、扫色与 ARIA**：删除 `lyrics-resume` 与 5 秒暂停计时；仅 `followKey = songId:idx:focusOpen` 变化时定位，同行内 seek/进度推进不滚动，滚动手动保持在下一当前行出现时定位一次；换曲立即非平滑对齐；定位等待 `geometrySettled`（宽屏目标为封面中心 clamp，窄屏与专注为歌词视口中心，按换行后实际高度测量）。逐字 `--lyric-fill` 240ms linear（`@property` 声明，未扫与距离 1 同色：素白 68/56/46/38%、深邃 58/46/36/28%）；桌面 18.5/24、≤1100px 17.5/22.5、专注 20/29，240ms 过渡。每行为 `<button class="lyric-line" aria-label="完整整句">` 内含 `.lyric-text[aria-hidden="true"]` 与 `.lyric-char[aria-hidden="true"]`；`.lyrics` 的 `aria-label` 仅为「歌词；点击歌词行可定位播放」（纯文本/无歌词为「歌词」）；歌词区底部无小字提示，来源徽标在 `.now-playing-info`。
8. **播放栏副标题**：仅歌手；有歌手身份时为独立 `<button class="player-track-artist-link" aria-label="查看歌手 …" title="查看歌手">`，与封面展开按钮、标题按钮并列不嵌套；临时项/缺歌手为 `.player-track-artist-text` 纯文本，不以时长冒充。点击统一走 `openCollectionDetail("artist", name)`（记录 `returnView`、清搜索/多选、关沉浸/侧栏/菜单/队列/音效/选择器、侧栏「歌手」`.active` + `aria-current="page"`、返回按钮带可见「返回」文字，不改 `currentId`/`playing`/`queueIds`）。普通色 `--muted`、hover/focus `--accent-strong` + 1px 下划线（offset 3px），沉浸下随 `--player-on` 取色。
9. **进度/音量与模式按钮**：进度与音量填充普通态 `var(--accent)`、沉浸态 `var(--accent-strong)`；`.progress-thumb-dot` 与 `.volume-thumb` 恒 `background: var(--accent)`、`10×10px`、阴影 `rgba(0,0,0,0.25)`、默认 `opacity: 0` 仅 hover/`:focus-within` 显示、音量圆钮恒 `pointer-events: none`；`#btn-mode` 为中性色。
10. **音量归一化**：完整控制（开关、单曲/专辑、preamp `-12..+12` step `0.5`、来源与生效增益、无标签不归一化、峰值/上限钳制原因、读取/保存失败重试（重发原写请求）、偏好损坏恢复提示与重试并存）全部在设置 → 通用页。窗口安全区覆盖 macOS 交通灯（含刘海硬件模拟禁用且不覆盖存储偏好）、Windows 自绘三键避让、Linux/web 无自绘控件。
11. **音效浮层**：`#effects-panel` 只含音效与均衡器两个 tab，无 `Normalization`/`ReplayGain`/`R128` 说明、无归一化开关/方式/preamp；开启归一化时仅显示唯一 `<p class="fx-norm-status" role="status">音量归一化已开启</p>`。内置预设恰好 10 项（9 个 EQ + 1 个空间「空间感增强」`builtin:surround`，width 1.25 不可编辑），无「原声」「现场」，预设参数与后端 fixture `effects-snapshots.generated.json` 一致。十段频率数值为 `31.25…16000`（`min=-12 max=12 step=0.5`，标签 `31.25`…`1k`）；EQ 前置 `min=-12 max=0 step=0.5`（`自动`/`手动` `role="group" aria-label="前置增益模式"`）与归一化 preamp 分离。曲线保存/重命名/删除模态 z-index 78 > 音效 40，Escape 先关子弹窗。
12. **产品化导航与同步详情**：移除所有原型演示状态切换条依赖（含 CSS 偏移变量），各视图与弹窗均可通过产品内入口点击到达，URL 参数与 hash 深链只自动执行一次用户本可执行的操作。设置五模块为通用、外观、同步、快捷键、关于（无旧主题卡残留）。同步首页仅 LAN 与对象存储两张概览卡（无「立即同步」按钮）；LAN 与 OS 详情弹窗互斥（z-index 72 > 设置 60），原生确认全部改为浮层栈内 `role="alertdialog"`（z-index 90），toast z-index 130（错误用 `role="alert"`）。

## 3. 提交记录

| 顺序 | 内容 | Commit |
| --- | --- | --- |
| 1 | `docs/prototype/echo-desktop-player.html` 完整产品化原型（未勾选 1.4） | `bf02f2c4`（已 push 至 `origin/feat/modernize-desktop-ui-and-themes`） |
| 2 | 本证据文档 `prototype-productization.md` 与 `tasks.md` 1.4 勾选 `[x]`（紧随第 1 个提交的收尾提交，避免在同一提交内自指记录自身 hash） | 第 2 个收尾提交本身 |

## 4. 实际运行的验证命令与结果

以下命令均在仓库根目录实际执行。本次复核新增的可重复浏览器验证单独列出命令、原始日志和实际覆盖；未标注本次复核的行保留第 1 组历史执行记录，不冒充重新运行：

| 命令 / 检查 | 退出码 | 实测结果 |
| --- | --- | --- |
| `node scripts/verify/checks/prototype-css-drift.mjs` | **1（预期暂红）** | 输出：`FAIL prototype css drift: tokens.css, shell.css, library.css, player.css, responsive.css differ from the prototypes.`。属于预期的**文件内容 drift**（说明 5 个旧行首锚点全部被成功提取，未出现 `anchor not found` 或提取失败）。第 1 组刻意不重生成 `src/styles/*.css`，待第 2.1–2.4 组改提取器并整理级联后恢复绿色。 |
| `node scripts/verify/checks/task-12.4.mjs --static-only` | 0 | `ok 12.4: three-theme WCAG 2.2 AA contrast verified; reduced-motion and playing-vinyl exception verified (static-only)`。 |
| `pnpm --dir apps/desktop test` | 0 | Test Files **73 passed (73)**；Tests **697 passed (697)**；0 failed。`not wrapped in act` 告警 **75** 条，与 1.2 基线完全一致（基线同为 73 文件 / 697 用例 / 75 条 `act` 告警）。 |
| 本次复核重跑：`pnpm --dir apps/desktop test:e2e` | **0** | `ok 13.1`：17 条 `ok:` 断言全部通过，与基线一致。 |
| `cargo test -p echo-desktop platform::local_state` | 0 | `35 passed; 0 failed; 0 ignored; 530 filtered out`（其余集成测试 target 为 0 matched），与基线一致。 |
| 静态产物自检（构建时断言） | 0 | 单 `<style>`、单 `<script>`；5 个行首锚点顺序正确；5 个 `@product-css:*` 标记齐全；全文件 0 双花括号占位字面量、0 `/Users/` 路径、0 旧主题色词、0 `mix-blend-mode`、0 原型切换条标识、0 原生确认调用。 |
| 本次复核：`set -o pipefail; node scripts/verify/checks/prototype-productization.mjs 2>&1 \| tee openspec/changes/modernize-desktop-ui-and-themes/evidence/prototype-productization-browser.log.txt` | **0** | Node `v24.21.0`、Chrome `159.0.8154.113`，本地 HTTP + headless Chrome CDP；**73 / 73 条断言通过，11 / 11 个已登记 hash 深链通过，0 JS 异常、0 `console.error`**。原始输出：[prototype-productization-browser.log.txt](prototype-productization-browser.log.txt)。 |
| 本次复核：`pnpm exec openspec validate modernize-desktop-ui-and-themes --strict` | **0** | `Change 'modernize-desktop-ui-and-themes' is valid`。 |
| 历史记录：Chrome headless + Node 24 CDP §5.1 十项检查矩阵 | 历史原文记为 0 | 历史原文称 **146 / 146**（矩阵 1–5 共 47 条、矩阵 6–10 共 99 条）且浏览器错误为 0，但仓库未保留对应脚本或原始日志，当前无法独立复现，**不列为本次复核通过结果**。本次新脚本的 73 条断言是独立实际覆盖，不是该 146 项矩阵的重跑计数。 |
| 历史记录：Chrome headless + Node 24 CDP §1.11 URL 参数与 hash 深链全覆盖 | 历史原文记为 0 | 历史原文称 **188 / 188**，包括所有 URL 参数取值、旧主题 URL 值与 localStorage 迁移、`themeSave=fail`、`normOn=1` 和 11 个 hash。对应脚本与原始日志未保留，当前无法独立复现。本次仅新验 **11 / 11 hash**；上述每个 URL 参数取值、旧值迁移、保存失败回滚和 `normOn=1` **未在本次新脚本中运行，不记为通过**。 |
| 历史记录：Chrome headless + Node 24 CDP 补充交互回归 | 历史原文记为 0 | 历史原文称歌手链接与返回、临时项与导入反馈、链接嵌套/配色、inert、普通 Escape、减少动画焦点恢复、深链关闭后重开、全局快捷键、静态容器与 `window.confirm=0` 均通过。对应脚本与原始日志未保留；这些补充项**未由本次 73 条断言完整重跑，不记为本次通过**。 |

### 4.1 本次可重复脚本的实际覆盖

运行脚本：`node scripts/verify/checks/prototype-productization.mjs`（Node ≥22；默认使用本机 Google Chrome，可用 `CHROME_PATH` 指定其他 Chrome/Chromium）。脚本启动随机端口的本地 HTTP server 和带临时 profile 的 headless Chrome，使用真实 CDP 鼠标、键盘与滚轮输入；结束时停止 Chrome、删除临时 profile 并关闭 server。任何求值、点击、等待或断言失败都会非零退出。保存同一份原始日志的完整可复制命令为：

```bash
set -o pipefail; node scripts/verify/checks/prototype-productization.mjs 2>&1 | tee openspec/changes/modernize-desktop-ui-and-themes/evidence/prototype-productization-browser.log.txt
```

| 场景 | 实际断言数 | 覆盖内容 |
| --- | ---: | --- |
| 主界面与共享工具区 | 13 | 默认黑胶 + 素白、52px 顶栏、搜索/设置相邻、无顶栏导入/快捷键提示、工具区多选/排序/定位/导入，以及 8 个登记视图路由的共享导入位置。 |
| 黑胶素白/深邃 | 8 | 两种背景类、中央封面 56% 与圆形裁切、唱臂 `top:-21%`、歌词距离透明度 68/56/46/38 与 58/46/36/28。 |
| 方寸律动 | 6 | 暂停 82%、播放 100%、24px 圆角、220ms 过渡、无唱臂/唱片旋转、信息/歌词/舞台布局盒不变。 |
| 双主题外观页 | 7 | 仅两张主题卡与选中语义、无编辑/旧主题/字段编辑入口、选择写入本机键、重新加载恢复、切回黑胶。 |
| 歌词专注与滚动 | 12 | 暂停打开初始化当前行、专用按钮与 ARIA、专注字号、两次 Escape 保持专注与沉浸、队列更高层先关、真实滚轮、同行不重复滚动、下一当前行恢复定位一次、无回到当前行按钮。 |
| 设置与同步 | 14 | 五模块及键盘切换、默认素白与切换深邃、关于/快捷键内容、同步双概览卡、LAN/ObjectStore 单详情与焦点恢复。 |
| 全部已登记 hash | 11 | `#player`、`#settings`、五个具体设置 hash、`#lan`、`#object-store`、`#object-config`、`#object-maint`。 |
| 浏览器错误门禁 | 2 | `Runtime.exceptionThrown=0`、`console.error=0`。 |
| **合计** | **73** | 计数由脚本实际成功断言逐条累计，完整明细见上方原始日志。 |

## 5. 第 1 组历史人工视觉检查记录

本节保留第 1 组人工截图检查的历史记录，不作为本次新增脚本的原始日志或通过计数。当时浏览器通过 `Page.navigate` 打开 `file://` 原型（无 dev server、无构建依赖），使用 `Input.dispatchMouseEvent`/`Input.dispatchKeyEvent` 模拟真实点击、滚轮与键盘，`Emulation.setDeviceMetricsOverride` 切换视口，`Emulation.setEmulatedMedia` 模拟 `prefers-reduced-motion`，并用 `Page.captureScreenshot` 截图到 `/tmp/echo-1.4-*.png`（未入库），逐张用图像查看工具人工检查；对应临时脚本与截图未保留，不能由本节文字重新执行。本次新增脚本使用本地 HTTP，只做上表列明的 DOM、计算样式和交互断言，不重新生成或人工复核这些截图。

历史人工查看过截图的页面与状态（当时记录为符合视觉预期）：

- 主界面默认（`echo-vinyl` + 素白浅色工作区，交通灯与品牌区错开、52px 顶栏、右端搜索与设置、工具区多选/排序/定位/导入、中性循环按钮、播放栏）与 Windows 三键主界面、歌手目录详情（「返回」文字与侧栏「歌手」高亮）。
- 导入预览、导入已保存待更新结果对话框（含「恢复此项」）。
- 单曲菜单、歌曲详情弹窗（相对路径、底层菜单保留）。
- 黑胶沉浸素白与深邃（唱臂落位/停靠、唱片沟槽与盘缘、中央 56% 封面、来源徽标、逐字扫色、右上角两枚 44px 纯图标按钮）。
- 方寸律动暂停（82% 缩小、24px 圆角）与播放（100%），外观页两张主题卡（选中描边、播放态预览标注与「当前主题」徽标，无任何编辑/导入文案）。
- 歌词专注模式（20/29px 字号、封面与信息淡出、播放条紧贴当前句末尾）。
- 通用页归一化（关闭、开启 applied 含标签来源 ReplayGain 2.0 与 -2.4 dB、noTags、clampedPeak、recovery、saveError 及重试按钮），背景风格单选与本地存储/刘海设置。
- 关于页（居中图标与「专注于本地音乐体验」，左对齐「本地优先」「桌面优先」，无重复「关于」标题与白底卡片）、快捷键页（macOS 菜单组仅在 macOS 出现，列出的键均真实生效）、同步首页两张概览卡。
- 局域网详情（配对验证码、已加入设备、冲突双栏对比、解除同步确认框）与对象存储详情（概览 4 状态桶、离线/等待上传/鉴权横幅、9 种等待原因、8 组维护 `<details>` 展开与按钮、OS 配置子弹窗）。
- 窗口安全区与窄屏：Windows 自绘三键在普通与沉浸态均不遮挡；880×900 中宽纵向居中布局（无横向滚动）；≤760 窄屏侧栏抽屉（遮罩、Escape 关闭回焦点）、底部播放栏 132px、歌词预览 176px 独立滚动；390×844 方形沉浸与歌词专注（20/29px）；760×900 设置横向五 tab。
- 32 组非成功态代表 URL 截图（选目录、目录不可用、列表加载/空/搜索空/错误/部分错误/可用性标签、歌单空/错误、目录空/搜索空/错误、菜单错误、详情错误、选择器加载失败与部分失败、歌单封面错误与已保存待更新、导入部分失败/歌词失败/命令异常、扫描报告、库恢复状态、纯文本/无歌词/歌词错误、临时项/空播放、音效单声道空间禁用与采样率频点提示、曲线保存弹窗）均无报错且布局完整。

## 6. 基线既有未解决事项与后续组交接提醒

以下事项在任务 1.2 基线中已存在或属于第 1 组刻意保留，非 1.4 引入：

1. `prototype-css-drift.mjs` 暂红，需在第 2.1–2.4 组完成 CSS 提取器与新级联重生成后恢复（详见上文第 4 节）。
2. 前端单测存在基线既有的 75 条 `act(...)` 告警（分布在 8 个测试文件），本次数量未增加。
3. 历史归档 change 存在 11 个未勾选任务的 `openspec validate --archived` 基线失败（见 `evidence/pre-migration-baseline.md` §3.3），本组不改归档 change。
4. 后续任务改 React 与重生成 CSS 时，**务必先阅读 `evidence/ui-state-mapping.md` §5.2** 的硬编码测试与门禁同步清单（`task-12.4.mjs` 旧类名/三主题硬编码、`playbackStyles.test.ts`、`immersiveTransitionStyles.test.ts`、`FileDropOverlay.test.tsx`、`task-13.8.mjs` 钉死的测试名与字符串、`scenario-commands.mjs` 钉死的测试名、`DAS-R03` 导入入口测试名与 e2e `titlebar-import` 选择器、`run-e2e.mjs` A9 旧 `.lyrics-resume` 断言与 `a9-lyrics-focus.mjs` 旧 Escape/点空白切专注断言、effects 窄屏 11 个 range 断言、`IL-R10` 20px 间距守卫而非 `infoHeight + 20` 等）。
