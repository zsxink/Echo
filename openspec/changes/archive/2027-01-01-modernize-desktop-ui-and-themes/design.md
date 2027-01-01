# Design

## Context

见 `proposal.md` 的 Why 与本期边界。当前实现仍有四个直接约束：

1. `scripts/extract-prototype-css.mjs` 从旧原型生成主要 CSS，`artwork.css` 与 `app-extras.css` 再覆盖其中一部分。新原型包含更多表面和不同的 token，必须同时整理生成链和补充层。
2. 主题目前同时存在于前端 `localStorage`、多个 `useTheme` 实例和桌面 `desktop-state.json.theme`。本期只需要恢复内置主题 ID，无须把完整主题定义或用户草稿写入桌面。
3. 沉浸页当前只有浅色封面调色板；新界面需要浅色/深色取色能力、第二光晕色、黑胶/方形组件，以及当前行字符填色。现有 `LyricsColumn` 不把逐帧位置送入 React，这一性能边界必须保留。
4. 新原型改变设置/导入、同步和归一化的呈现位置。资料库、播放、同步和音频业务命令已经稳定，视觉迁移应限制在 Presentation / Platform。

分层保持：

```text
React 内置主题注册表 → AppearanceProvider → 语义 token / 播放组件
                              │ selectedThemeId
                              ▼
                     typed get/set commands
                              ▼
                DesktopStateStore.appearance

echo-core：无主题、CSS、歌词视觉或主题资产概念
```

## Goals / Non-Goals

**Goals:**

- 用一条可重复的原型生成链交付默认新界面，消除旧覆盖层形成的第二事实来源。
- 以两套完整内置主题验证声明式模型，主题选择首屏恢复且不会闪回旧主题。
- 让工作区、封面派生颜色和歌词共用语义 token、对比度和性能约束。
- 交付能指导后续新增内置主题及设计编辑能力的说明文档。
- 清理旧三主题、旧标题栏动作、旧同步页签和重复归一化控件。

**Non-Goals:**

- 不实现自定义主题模型、编辑器、复制/重命名/删除、导入导出或 revision 草稿冲突。
- 不实现背景图片导入、主题资产库、`theme://` 协议或相关权限。
- 不改变 `cover://`、播放状态、同步状态机、归一化服务或 Core 歌词解析。
- 不在本期增加自动明暗、跨设备主题同步和真实逐字歌词解析。

## Decisions

### 1. 原型生成默认视觉，内置注册表提供完整主题值

以受版本控制的 `docs/prototype/echo-modern-ui.html` 和配套 `docs/prototype/echo-modern-ui.md` 为现代视觉来源，整理为产品化输入 `docs/prototype/echo-desktop-player.html` 后再生成样式。两份来源必须随本 change 提交，执行者不得依赖被忽略的 `artifacts/drafts/`。注意事项中的早期“默认深邃”由后续素白决定覆盖。整理时补齐 52px 顶栏（仅面包屑/搜索/设置）、共享资料库工具区导入、两张内置主题卡、窗口安全区、加载/空/失败态、完整归一化字段和可访问名称；演示歌曲、模拟同步结果和模拟计时只用于预览。

`extract-prototype-css.mjs` 改为稳定注释锚点切片，生成 `tokens/shell/library/player/responsive.css`，并继续独立生成 `notch.css`。React 使用新原型的类名和 DOM 结构，不建立长期新旧类名映射。`artwork.css` 只拥有封面派生变量，`app-extras.css` 只保留真实数据状态和平台补充规则。

内置注册表位于前端 `features/settings/themes/`：

```text
ThemeId = "echo-vinyl" | "echo-square"

BuiltInThemeDefinition
  id: ThemeId
  name: "黑胶沉浸" | "方寸律动"
  workspace:
    scheme: "light" | "dark"
    colors: background, surface, sidebar, foreground, muted, accent, border
    background: SolidBackground | GradientBackground
  immersive:
    background:
      mode: "artworkLight" | "artworkDark" | "fixed"
      fixed: SolidBackground | GradientBackground
    artwork:
      kind: "vinyl" | "square"
      size: "small" | "medium" | "large"
      cornerRadiusPx: number
  lyrics:
    fontSizePx: number
    lineHeight: number
    alignment: "start" | "center"
    currentStyle: "bold" | "boldLarger" | "accent"
    distanceFade: boolean
    edgeFade: boolean
    fill: "none" | "line" | "estimatedCharacters"
```

两套定义共享：

- 浅色珊瑚玫红工作区与 `artworkLight`。
- `size="medium"`。
- 歌词 `fontSizePx=18.5`、`lineHeight=1.45`、`alignment="start"`、`currentStyle="boldLarger"`。
- 开启距离/边缘渐隐，`fill="estimatedCharacters"`。

差异仅为：

- `echo-vinyl`：`artwork.kind="vinyl"`，默认选中。
- `echo-square`：`artwork.kind="square"`，默认圆角 24px，并遵循播放态尺度规则。

注册表是代码中的完整值对象，不提供运行时修改入口。后续新增内置主题通过增加定义和测试完成；用户自定义文档化模型留待后续 change。

### 2. 桌面只保存主题 ID 与背景偏好

`DesktopStateStore` 增加独立 `appearance` 原始槽，v1 内容为：

```json
{
  "schemaVersion": 1,
  "selectedThemeId": "echo-square",
  "immersiveBackgroundStyle": "light"
}
```

新增类型化 IPC：

- `get_appearance_state() -> AppearanceSelection`。
- `set_appearance_theme({ themeId }) -> AppearanceSelection`。
- `set_immersive_background_style({ style: "light" | "dark" }) -> AppearanceSelection`。
- `appearance://changed`：成功保存后发布最新选择，供主窗口各表面收敛。

Rust 边界分别接受 `echo-vinyl | echo-square` 与 `light | dark`，非法值返回可识别错误；读取到非法或未来版本则保留原始槽，分别回退 `echo-vinyl` 与素白并返回恢复原因。写入复用现有 `write_lock` 和原子替换，保留 theme/window/playbackSession/effects/normalization 与未知字段。

`set_theme` 在新前端调用全部移除后从 bridge、命令注册和生成类型中退役；旧 `theme` 原始字段暂不删除，支持旧版回滚。`echo-theme` localStorage 键在成功读取新选择后清除。

**备选：**把完整主题 JSON 持久化。当前没有编辑能力，这只会扩大校验和兼容面，因此不采用。

### 3. 首屏先恢复选择，再挂载 React

`main.tsx` 并行启动播放恢复与 `get_appearance_state`，React 首次绘制等待选择读取完成。取得 ID 后从内置注册表解析完整定义，先写 `data-echo-theme`、`data-color-scheme` 和语义变量，再挂载 `AppearanceProvider` 与应用。

读取失败使用 `echo-vinyl` 并展示非阻塞恢复提示，不阻塞资料库。`AppearanceProvider` 是主窗口唯一主题选择与背景偏好状态拥有者；`useAppShell` 和 `SettingsView` 不再各自实例化 `useTheme`。背景风格默认素白，可在设置通用页独立切换并持久化，不属于主题编辑。

主题选择没有编辑草稿：点击主题卡后立即用该内置定义预览并调用保存；保存失败时恢复之前已确认选择并提示。连续切换以最新请求为准，过期响应不得覆盖最新选择。

### 4. 所有可主题化声明归入语义 token

建立以下 token 组，组件不得按主题名写选择器：

- 表面：`--bg`、`--surface`、`--surface-2`、`--panel-bg`、`--sidebar-bg`。
- 内容：`--fg`、`--fg-2`、`--muted`、`--on-accent`、`--player-on`。
- 强调与交互：`--accent`、`--accent-hover`、`--accent-strong`、`--surface-warm`、`--focus-ring`。
- 边界与材质：`--border`、`--border-soft`、浮层透明度、阴影、磨砂。
- 工作区背景：`--workspace-background` 及其填充/遮罩变量。
- 沉浸背景：`--player-background`、`--player-glow`、`--player-glow-2`、`--player-tint`、`--player-on`。
- 歌词：`--lyric-size`、`--lyric-leading`、`--lyric-align`、`--lyric-current-*`、`--lyric-alpha-*`、`--lyric-edge-mask`、`--lyric-fill`。

固定 `#fff`、灰色和黑色必须分类为语义变量或真正的黑胶/刘海专用常量。状态色由产品 token 统一拥有，随机播放继续中性，系统高对比度和减少动画优先于主题效果。

### 5. 颜色计算保持确定性和实测对比度

沿用 `@material/material-color-utilities` 的确定性 Wu 量化和 HCT，不新增依赖。`ArtworkPalette` 扩展为 `light/dark` 两套值，每套包含 `background/glow/glow2/tint/on`，缓存键仍为封面 key；相同像素必须得到相同结果。

颜色生成采用“候选 HCT 调整 → 转实际 RGB → WCAG 相对亮度复核”，正文至少 4.5:1，大号文字与关键图标至少 3:1。固定背景与取色失败回退使用同一检查。当前两套主题都只启用 `artworkLight`，`artworkDark` 仅作为主题架构的可声明能力并通过测试验证，不提供用户切换入口。

### 6. 外观设置只渲染两张主题卡

设置增加“外观”模块，仅包含：

- “黑胶沉浸”卡：黑胶、素白背景示意。
- “方寸律动”卡：24px 圆角方形、播放/暂停尺寸示意。
- 当前选中语义、键盘操作和保存失败反馈。

`AppearanceSettings` 负责主题选择和预览，不拆出颜色、背景或歌词字段编辑器。设置通用页继续承载资料库、归一化、应用行为，以及独立“素白/深邃”沉浸背景偏好；同步、快捷键和关于保留独立模块。

### 7. 顶栏、同步和归一化迁移复用既有业务入口

以顶栏设置按钮和共享资料库工具区导入取代 `TitlebarActions`：52px 顶栏仅放面包屑、搜索和设置，搜索与设置右端相邻且不显示快捷键提示；导入位于所有视图共享的资料库工具区，继续调用同一个 `runImport` / `setSettingsOpen`。Windows 避让自绘窗口控件，macOS 避让交通灯；删除旧组件、样式和只验证旧位置的测试替身。

同步首页只渲染两张轻量概览卡。详细 LAN/ObjectStore 组件移到各自 dialog 宿主，一次只挂载当前详情，避免两个面板同时订阅/轮询。弹窗位于设置层之上，Escape 先关详情并把焦点还给卡片；既有同步命令、状态和危险确认不变。

`NormalizationControls` 完整迁入设置通用页，保留开关、模式、preamp、当前曲目状态、错误和重试。`EffectsPanel` 删除该组件及不再使用的 import，音效与均衡器仍读取同一快照。

### 8. 沉浸封面组件按形态渲染

抽取单一 `ImmersiveArtwork`：

- 黑胶：唱片纹路、封面环、中心轴、唱臂；仅播放时旋转封面环。
- 方形：完整封面、默认 24px 圆角和阴影；不渲染唱臂和旋转环。
- 方形播放态：实际播放 `scale(1)`，暂停/停止/未播放 `scale(.82)`，约 220ms `transform` 过渡；布局盒保持主题尺寸，歌词和间距不重排，减少动画时立即切换。
- 两者：复用封面失败占位、切歌交叉淡化、当前歌曲身份和尺寸档位。

`useArtworkTint` 仅在 `artworkLight/artworkDark` 模式请求调色板，并按 key 防止旧封面迟到结果覆盖新封面。固定背景不触发像素读取。关闭沉浸页只清理派生值，不回写主题定义。

`useLyricsStartOffset`、`useImmersiveCoverFlip` 和当前行对齐依赖增加 `artwork.kind/size` 与歌词排版签名。播放态 scale 不改变布局盒和中心点，因此不作为歌词偏移重测触发器；封面形态或档位变化则等待稳定几何后重测，下一场 FLIP 不复用旧形态缓存。

### 9. 歌词专注与滚动改用现代原型状态机

移除“歌词区域点击切换专注”“5 秒暂停自动跟随”和“回到当前行”三套旧行为：

- 专注只由右上角专用按钮切换，按钮位于收起按钮左侧；两者 44×44px、图标 20px，指针进入窗口显示、离开隐藏，键盘焦点可保持可见。
- 专注状态下 Escape 不退出专注也不收起沉浸播放器；更高层浮层仍先处理 Escape。歌词空白、Enter/Space 不承担专注切换。
- 手动滚动保持读者位置，直到下一句成为当前行才自动定位一次；同一行内推进不调用滚动，换曲立即按新当前行对齐。
- 专注按钮 aria-label 随状态切换，歌词区域 aria-label 只描述歌词与点击 seek；逐字容器对辅助技术隐藏，按钮保留整行名称。

播放栏当前播放副标题只显示歌手，使用独立 `.player-track-artist-link`，与封面/标题展开入口并列。歌手导航清空目标搜索和多选，关闭沉浸、窄屏侧栏、菜单和浮动面板，保留来源视图供返回，不改变播放或队列。

进度与音量填充在普通模式使用 `--accent`，沉浸模式使用 `--accent-strong`；10×10px 圆钮始终使用 `var(--accent)`，默认隐藏、悬停显示，音量圆钮 `pointer-events:none`。

### 10. 歌词填色通过独立控制器直写当前行

保留 `SyncedLyricsColumn` 只在当前行索引变化时触发 React 更新、普通行 memo 化的结构。新增 `LyricFillController`：

- 直接从 `positionTicker` 订阅位置，不把逐帧位置放入 React state。
- 当前行文本按 grapheme 分段；优先 `Intl.Segmenter`，不可用时回退 `Array.from`。
- `line` 模式只更新整行 CSS 百分比。
- `estimatedCharacters` 使用 `(position-line.start)/(nextLine.start-line.start)`，末行使用歌曲时长，逐段写 `--lyric-fill`。
- 切行清旧行并初始化新行，暂停不写无效帧；seek、切歌和歌词迟到立即按权威位置校正。
- 纯文本与无歌词不启动控制器；减少动画取消 CSS transition，填色仍作为进度状态即时更新。
- 非当前行按 1/2/3/4+ 距离淡化：深邃 58%/46%/36%/28%，素白 68%/56%/46%/38%；悬停恢复完整前景。
- 桌面非当前/当前字号为 18.5/24px，≤1100px 为 17.5/22.5px，专注为 20/29px；字重 500/750，允许 240ms 行级过渡，稳定后再测量。

黑胶中央封面固定为盘面直径 56%（`.vinyl-ring inset:22%`），保留沟槽、分轨环、盘缘、扇形反光及 `top:-21%` 的金属唱臂。长歌词沿用当前列表渲染策略，不顺带引入新的虚拟化语义。容器高度和 blur 不逐帧动画。

### 11. 定制说明文档是当前唯一扩展入口

新增 `docs/theme-customization.md`，面向后续内置主题开发，包含：

1. 主题架构图、注册表位置、ThemeId 命名与两套默认值对照，并链接 `docs/prototype/echo-modern-ui.md` 的交互注意事项。
2. 每个声明字段的类型、允许值、对应 token 和消费组件。
3. 工作区纯色/渐变、沉浸取色、封面形态、方形律动和歌词填色说明。
4. 新增内置主题的步骤：定义 → 注册 → 主题卡 → 测试 → 原型/文档更新。
5. 对比度、无封面回退、减少动画、窄屏、性能和跨平台验收清单。
6. 后续自定义主题、字段编辑、背景图片和导入导出的扩展建议，明确这些能力当前没有 UI 或持久化承诺。

文档示例使用真实 `echo-vinyl` / `echo-square` 定义和 24px、82%/100% 等当前值，避免写成无法执行的假想规范。

### 12. 规格、场景与旧 change 协调

现有 requirement 尽量原位 MODIFIED，保留场景数量和顺序；新增沉浸要求追加在主规格末尾。`appearance-themes` 的场景使用生成器分配 ID，不手工猜前缀或编号。

实施前先处理 `align-immersive-player-and-playlist-directory`：其歌单目录/封面部分继续独立，沉浸 delta 标记为由本 change 接替。若旧 change 已先行合并，则以最新主规格重新基底化本 delta，不重复添加要求。

场景命令更新后运行生成器重建 manifest 与测试 YAML，再同步 `docs/traceability.md`，禁止手工修改生成 manifest 或删除有效场景。

## Risks / Trade-offs

- [整体替换 DOM/CSS 容易遗漏真实数据状态] → 先建立界面状态清单，按 shell、library、player、settings 分表面迁移，并补空/错/只读状态截图。
- [两套主题共享过多定义，可能退化为仅封面开关] → 注册表保存完整定义，组件只消费字段；用后续示例证明配色、背景和歌词可独立声明。
- [首屏等待选择读取增加启动感知延迟] → 与播放恢复并行，只读取单个 JSON，不解码封面或扫描资产，失败立即回退。
- [方形播放态缩放可能引起布局抖动] → 仅 transform，布局盒和中心点固定；用暂停/播放截图及歌词位置断言验收。
- [逐字 spans 与高频 DOM 写入增加成本] → 只展开当前行、直接写 CSS 变量、复用 memo 行和 positionTicker；用长歌词和 React render 计数验收。
- [同步卡片化可能重新引入双面板订阅] → 一次只挂载当前详情，测试订阅建立/释放和焦点恢复。
- [说明文档与实现漂移] → 文档示例引用当前 ID 和默认值，将文档检查纳入字段变更任务和 CI 静态检查。
- [旧 change 同时修改沉浸规格导致归档冲突] → 协调列为实施前置任务，未完成前不同步主规格、不归档。

## Migration Plan

1. **前置与基线**：协调旧 change；记录现有测试基线，整理新原型和界面状态映射。
2. **默认视觉垂直切片**：更新原型生成器和语义 token，以 `echo-vinyl` 完成新界面。
3. **主题选择垂直切片**：加入双内置注册表、appearance 选择槽、Provider、首屏恢复和旧值迁移。
4. **沉浸与歌词**：加入双调色板、方形律动、歌词样式和填色控制器。
5. **信息架构收尾**：完成共享顶栏、同步概览/详情和归一化迁移，删除旧实现。
6. **文档与验收**：完成 `docs/theme-customization.md`，同步规格和场景，执行全量检查与三平台验证。

回滚采用代码版本回退，不执行破坏性数据降级：新 `appearance` 槽由旧版 `RawDoc.unknown` 保留，旧版继续读取原 `theme` 字段；新版不删除旧字段。若单个阶段失败，可停在上一垂直切片，不通过删除外观槽或禁用场景制造通过状态。
