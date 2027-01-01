# Echo 内置主题开发与定制说明

本文面向后续**内置主题开发者**，说明声明模型、真实默认值、token 流向、播放器消费边界和验收方法。视觉交互依据为 [现代视觉原型实施要点](./prototype/echo-modern-ui.md)（仓库路径 `docs/prototype/echo-modern-ui.md`）与 [产品化原型](./prototype/echo-desktop-player.html)（`docs/prototype/echo-desktop-player.html`）；前者仍保留早期“默认深邃”文案时，以本文和当前实现的**默认素白**为准。

## 1. 当前实现与后续接入

本文使用两个明确状态，阅读字段表时不能混用：

- **当前实现**：5.x 已交付完整内置定义、稳定 ID 注册表、共享 `calculateThemeTokens`、HCT→RGB→WCAG 复核、两张选择卡、键盘选中、即时预览、失败回滚、首屏恢复、独立背景偏好、typed IPC、本机 v1 原始槽，以及跨主题状态色、焦点和减少动画规则。6.1 已交付同一封面的确定性 `light/dark` 双调色板，每套包含 `background/glow/glow2/tint/on` 和完整 accent 层级。6.2 已交付单一 `ImmersiveArtwork`：按 `kind` 消费声明，黑胶使用 56%/`inset: 22%` 中央封面、完整盘面细节与 `top: -21%` 金属唱臂；方形使用 24px 圆角、三档尺寸和四播放状态的 82%/100% `transform` 律动，并共享失败占位与交叉淡化。6.3 已交付唯一 Provider 到 `body` 的 player token 发布，沉浸表面、常驻播放栏和队列共享明暗类、双光晕、前景、状态与 accent/焦点配对；fixed solid 跳过封面像素读取，无封面/失败使用当前主题和背景偏好的安全回退，关闭退场后才清理 body 派生值。7.1 已交付歌词字号、行高、对齐、三种当前行策略、有限距离档、边缘渐隐、悬停/焦点恢复和声明式运动 token，真实生产宿主不再用固定排版覆盖声明。7.2 已交付 `LyricFillController`、grapheme 分段、三种 fill 模式、末行 duration、位置校正与生命周期清理，以及整行 ARIA 和视觉容器隐藏；逐帧位置仍不进入 React state/context/props。7.3 已交付右上角 44×44px 专用专注/收起双按钮、20px 图标与 2px 间距，专注只由“进入/退出歌词专注模式”按钮切换；沉浸 registration 在专注时动态拒绝 Escape 且保持栈内，更高层仍优先。手动 wheel/touch/滚动键保持阅读位置到下一当前行或歌曲边界，同一行不重复定位，已删除 5 秒计时器和“回到当前行”。7.4 已交付 240 行长歌词与 240 次同一行权威位置发布的真实浏览器性能验收。
- **后续接入**：自定义主题、字段编辑、背景图片和主题包导入导出仍属后续扩展。7.4 已交付真实 Chromium 长歌词/高频权威位置流、React commit/fiber、DOM/CSS、几何、滚动与减少动画证据，位置见第 10.2 节；歌词浏览器验收和 release edit 门禁分别记录，三平台最终原生验收仍须按 9.7 独立完成。

当前生产 `ImmersivePlayer` 通过 `ImmersiveArtwork` 消费 `useAppearance().theme.immersive.artwork`，组件只按判别字段 `kind` 选择黑胶或方形 DOM，不读取主题 ID/名称分支。封面 key 解析、metadata 到达前的等待、`onError` 失败占位、`previousArtwork` 交叉淡化与 `lastArtworkRef` 均由该组件统一拥有；切歌、播放暂停和形态切换不重建沉浸表面或播放队列。黑胶只旋转 `.vinyl-ring`，12 秒一圈且减少动画保留例外；方形不渲染唱臂、黑胶环或 spin animation，内层封面 220ms 缩放时外层 `.artwork-stage` 布局盒与中心点固定，减少动画立即到位。

`artworkPalette.ts` 对同一组像素只做一次 Wu 量化与主/次色选择，再生成两套安全结果。`useArtworkTint` 直接消费 Provider 的 `immersiveBackgroundStyle` 与 `theme.immersive.background`，返回完整双调色板并发布当前偏好变体；偏好切换不重新请求或解码封面，fixed 不进入像素读取。6.4 已交付 `immersiveGeometrySignature`，把封面 kind/size 和完整歌词排版白名单同时接入偏移测量、当前行定位与 FLIP；形态变化会重建测量通道并清除旧 FLIP，播放态 scale、播放状态和纯颜色变化不触发重测。7.1 的歌词行以当前行 0、上下相邻行 1/2/3、其余行 4 发布 `data-lyric-distance`，memo comparator 同时比较当前成员关系与有限距离档；同一当前行内渲染不触达行组件，换行时已经处于 4+ 档的不相关行继续跳过渲染。稳定几何定位和点击 seek 保持不变；7.3 的跟随恢复只由当前行、歌词对象或歌曲身份边界触发，几何/字体/窗口/排版变化仍按稳定几何重测。新增主题时不得用原型截图或声明对象代替生产验收；7.4 的数值证据不代替后续主题矩阵与三平台原生验收。

主要事实来源：

| 内容                            | 路径                                                                                                            |
| ------------------------------- | --------------------------------------------------------------------------------------------------------------- |
| 完整类型                        | `apps/desktop/src/features/settings/themes/types.ts`                                                            |
| 双主题值                        | `apps/desktop/src/features/settings/themes/definitions.ts`                                                      |
| 注册与默认主题                  | `apps/desktop/src/features/settings/themes/registry.ts`                                                         |
| 首屏、Provider 与 document 写入 | `apps/desktop/src/app/startDesktopApp.tsx`、`apps/desktop/src/features/settings/appearance/`                    |
| token 与颜色安全计算            | `apps/desktop/src/styles/themeTokens.ts`、`apps/desktop/src/styles/colorContrast.ts`                            |
| 选择卡与背景偏好                | `AppearanceSettings.tsx`、`ImmersiveBackgroundSettings.tsx`                                                     |
| 当前播放器、共享几何签名与测试  | `apps/desktop/src/features/player/ImmersivePlayer.tsx`、`immersiveGeometry.ts`、`LyricsColumn.tsx` 及同目录测试 |
| Rust 原始槽与 DTO               | `crates/echo-desktop/src/platform/local_state/appearance.rs`、`crates/echo-desktop/src/ipc/appearance.rs`       |
| Tauri 命令                      | `apps/desktop/src-tauri/src/commands_appearance.rs`                                                             |

## 2. 架构与数据流

### 2.1 定义到界面

```text
BuiltInThemeDefinition（definitions.ts，深冻结完整值对象）
  → registry.ts（BUILT_IN_THEME_IDS / BUILT_IN_THEMES / BUILT_IN_THEME_LIST）
  → startDesktopApp 首屏恢复 + AppearanceProvider 运行时唯一状态拥有者
  → calculateThemeTokens(theme, immersiveBackgroundStyle)
  → applyAppearanceToDocument（data-* 与根节点语义 token）
  → 工作区 / 设置 / 播放栏 / 沉浸封面 / 歌词等组件
```

启动时，`startDesktopApp` 并行启动播放恢复和 `restoreAppearance()`，等待外观读取后先从 registry 解析完整定义，再调用 `applyAppearanceToDocument`，最后挂载包含 `AppearanceProvider` 的 React 应用。读取失败回退 `echo-vinyl` 与 `light`，给出非阻塞提示，不阻塞资料库。运行时选择卡先即时预览，再保存；保存失败恢复最后确认值，连续操作只接受最新请求。

播放器运行时在根主题 token 之上增加独立的 body 作用域：

```text
AppearanceProvider（唯一选择状态）
  → ImmersivePlayer：player-mode-light / player-mode-dark
  → ImmersiveArtwork → useArtworkTint
     artworkLight/artworkDark：同一封面的双调色板按独立偏好选 light/dark
     fixed：calculateThemeTokens 的固定纯色安全结果，跳过像素读取
     无封面/失败：calculateThemeTokens 的当前主题 + 偏好安全结果
  → body inline --player-background/glow/glow-2/tint/on 与完整 player accents
  → .now-playing-popover + .playerbar + #queue-panel.dock-panel
```

三个表面只继承 body token 和明暗类，不各自保存颜色或发送外观 IPC。`body.player-mode-open` 将进度、音量、焦点和选中表面需要的普通 accent 映射到安全 player accent；生产沉浸宿主的双光晕与队列 dock 都使用同一组值。body 作用域不写 `--workspace-background` 或 `--bg`，它们始终由根节点主题定义拥有。关闭时先保留颜色完成退场，再移除 body token、outcome 和全部 player mode 类。

`applyAppearanceToDocument` 写入：

- `data-echo-theme`：稳定 ID，供诊断，不应成为按主题复制 CSS 套餐的入口。
- `data-color-scheme`：来自 `workspace.scheme`。
- `data-artwork-kind`：`vinyl` 或 `square`，供形态消费。
- `data-immersive-background-style`：独立的 `light` 或 `dark` 偏好。
- `data-lyric-current-style`：`bold`、`boldLarger` 或 `accent`，供当前行颜色策略消费。
- `data-lyric-fill`：`none`、`line` 或 `estimatedCharacters`；Provider 发布语义，`LyricFillController` 消费同一低频模式，真实 CSS 分别选择无扫色、整行渐变或当前行 grapheme 渐变。
- 根节点 inline 语义 token：由共享计算器生成，预览卡也调用同一计算器。

### 2.2 选择到本机原始槽

```text
AppearanceSettings / ImmersiveBackgroundSettings
  → AppearanceProvider
  → typed IPC
     get_appearance_state
     set_appearance_theme({ themeId })
     set_immersive_background_style({ style })
  → echo-desktop AppearanceSelection DTO
  → DesktopStateStore.appearance（schemaVersion = 1 原始槽，原子替换）
  → 成功提交后 appearance://changed
```

v1 只保存两个选择，不保存完整定义：

```json
{
  "schemaVersion": 1,
  "selectedThemeId": "echo-square",
  "immersiveBackgroundStyle": "light"
}
```

Rust 命令边界只接受注册过的主题 ID 和 `light | dark`。非法 v1 字段分别回退到 `echo-vinyl` 和 `light`，读取不覆写原数据；未来版本整体回退并拒绝旧版写入。写入保留旧 `theme`、`window`、`playbackSession`、`effects`、`normalization` 和未知字段，事件只在成功提交后发布。背景偏好与主题 ID 都仅在本机保存，不进入 SQLite、音乐库目录、outbox 或远端载荷。

`echo-core` **没有主题、CSS、歌词视觉或主题资产概念**。外观属于 Presentation / Platform，依赖方向保持 `React → typed IPC → echo-desktop`，不得把视觉字段下沉到 Core。

## 3. `BuiltInThemeDefinition` 完整字段对照

字段表的“消费位置”区分三类：**token** 表示当前计算器直接输出；**组件** 表示当前 TypeScript 直接读取；**声明/原型** 表示已有完整声明或产品化原型规则，生产接线仍须按第 1 节状态验收。新增字段时先更新 `types.ts`，再补齐定义、计算器或组件、测试和本文，不能只添加一个未被消费的值。

### 3.1 顶层与工作区

| 字段                                          | 类型 / 允许值                                             | token 或消费组件                                                                             |
| --------------------------------------------- | --------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| `id`                                          | `ThemeId`，当前 `echo-vinyl \| echo-square`               | registry、Provider、IPC；稳定持久化身份，不能用显示名代替                                    |
| `name`                                        | `BuiltInThemeName`，当前 `黑胶沉浸 \| 方寸律动`           | `AppearanceSettings` 卡片与提示                                                              |
| `workspace.scheme`                            | `ColorScheme = light \| dark`                             | `data-color-scheme`；工作区强调色计算的明暗变体                                              |
| `workspace.colors.background`                 | CSS 颜色字符串                                            | token `--surface-raised`；也参与强调色对比度表面集合                                         |
| `workspace.colors.surface`                    | CSS 颜色字符串                                            | token `--surface`；列表、设置和控件次级表面                                                  |
| `workspace.colors.sidebar`                    | CSS 颜色字符串                                            | token `--panel-bg`、`--sidebar-base`，并参与 `--sidebar-bg` 混合                             |
| `workspace.colors.foreground`                 | CSS 颜色字符串                                            | token `--fg`，主正文                                                                         |
| `workspace.colors.muted`                      | CSS 颜色字符串                                            | token `--muted`，次级说明                                                                    |
| `workspace.colors.accent`                     | CSS 颜色字符串                                            | 派生 `--accent*`、`--on-accent`，并按比例混入 `--sidebar-bg`                                 |
| `workspace.colors.border`                     | CSS 颜色字符串                                            | token `--border`                                                                             |
| `workspace.background`                        | `ThemeBackground = SolidBackground \| GradientBackground` | token `--workspace-background`，静态 `--bg` 指向它                                           |
| `workspace.background.kind`                   | `solid \| gradient`                                       | 选择 `color` 或 `css`；纯色为 `{ kind: "solid", color }`，渐变为 `{ kind: "gradient", css }` |
| `workspace.background.color`                  | `kind = solid` 时的 CSS 颜色                              | `--workspace-background`                                                                     |
| `workspace.background.css`                    | `kind = gradient` 时的完整 CSS 背景值                     | `--workspace-background`；仅限受审查的内置代码，不是任意 CSS 输入协议                        |
| `workspace.material.sidebarAccentMixPercent`  | number，百分比                                            | `--sidebar-bg = color-mix(accent 比例, sidebar)`                                             |
| `workspace.material.overlays.menu`            | CSS 颜色                                                  | token `--menu-material`，菜单                                                                |
| `workspace.material.overlays.panel`           | CSS 颜色                                                  | token `--panel-material`，浮层                                                               |
| `workspace.material.overlays.scrim`           | CSS 颜色                                                  | token `--scrim`，模态遮罩                                                                    |
| `workspace.material.overlays.toast`           | CSS 颜色                                                  | token `--toast-material`                                                                     |
| `workspace.material.overlays.toastForeground` | CSS 颜色                                                  | token `--toast-on`                                                                           |
| `workspace.material.blurPx.menu`              | number，px                                                | 声明/原型 `.popover-menu` 的 20px 磨砂；当前生成 CSS 固定值，改字段需同步 token 化           |
| `workspace.material.blurPx.panel`             | number，px                                                | 声明/原型 `.dock-panel` 的 28px 磨砂；当前生成 CSS 固定值                                    |
| `workspace.material.blurPx.playerBar`         | number，px                                                | 声明/原型 `.playerbar` 的 24px 磨砂；当前生成 CSS 固定值                                     |
| `workspace.material.blurPx.modal`             | number，px                                                | 声明/原型 `.modal-layer` 的 10px 磨砂；当前生成 CSS 固定值                                   |
| `workspace.material.shadows.menu`             | CSS box-shadow                                            | token `--shadow-menu`                                                                        |
| `workspace.material.shadows.modal`            | CSS box-shadow                                            | token `--shadow-modal`                                                                       |
| `workspace.material.shadows.control`          | CSS box-shadow                                            | token `--shadow-control`                                                                     |

### 3.2 沉浸背景

`ImmersiveBackgroundMode = artworkLight | artworkDark | fixed`。6.3 已接通三种模式：`artworkLight` 与 `artworkDark` 都复用同一次封面加载得到的双调色板，运行时由独立背景偏好选择 light/dark 变体；`fixed` 不调用 `loadArtworkPalette`，也不创建像素读取用 `Image` 或 canvas。两套内置主题当前都只声明 `artworkLight`；`artworkDark` 是可声明、可消费的取色模式，不是用户主题编辑入口，选择“深邃”也不会把主题声明改写成 `artworkDark`。

fixed solid 把声明色送入共享 WCAG 计算并发布完整安全 player token，因此固定纯色是真实可用的内置声明能力。fixed gradient 当前**不消费也不发布 `fixed.css`**，而是使用当前主题与背景偏好的安全 fallback palette；在能解析每个实际色标并复核所有绘制表面之前，不得宣称支持任意渐变，也不能把未经复核的渐变颜色静默写进 player token。

| 字段                                                     | 类型 / 允许值                                              | token 或消费组件                                                                             |
| -------------------------------------------------------- | ---------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| `immersive.background.mode`                              | `artworkLight \| artworkDark \| fixed`                     | `useArtworkTint` 已消费；取色模式按独立偏好选择双调色板，fixed 跳过像素读取                  |
| `immersive.background.fixed`                             | `ThemeBackground`                                          | fixed solid 经共享计算器发布安全 player token；gradient 当前安全回退，不消费声明 CSS         |
| `immersive.background.fixed.kind`                        | `solid \| gradient`                                        | 固定背景判别字段                                                                             |
| `immersive.background.fixed.color`                       | solid CSS 颜色                                             | 固定模式下的安全 palette 输入，仍执行前景与强调色复核                                        |
| `immersive.background.fixed.css`                         | gradient CSS 背景值                                        | 声明保留；当前不进入生产绘制，fixed gradient 使用安全 fallback，需先完成色标解析和对比度策略 |
| `immersive.background.fallbackPalettes.light.background` | CSS 颜色                                                   | 浅色安全 palette，输出 `--player-background`                                                 |
| `immersive.background.fallbackPalettes.light.glow`       | CSS 颜色                                                   | 输出 `--player-glow`                                                                         |
| `immersive.background.fallbackPalettes.light.glow2`      | CSS 颜色                                                   | 输出 `--player-glow-2`                                                                       |
| `immersive.background.fallbackPalettes.light.tint`       | CSS 颜色                                                   | 强调色来源，安全结果输出 `--player-tint` 与 player accents                                   |
| `immersive.background.fallbackPalettes.light.on`         | CSS 颜色                                                   | 候选前景，安全结果输出 `--player-on`                                                         |
| `immersive.background.fallbackPalettes.dark.background`  | CSS 颜色                                                   | 深色安全 palette，输出 `--player-background`                                                 |
| `immersive.background.fallbackPalettes.dark.glow`        | CSS 颜色                                                   | 输出 `--player-glow`                                                                         |
| `immersive.background.fallbackPalettes.dark.glow2`       | CSS 颜色                                                   | 输出 `--player-glow-2`                                                                       |
| `immersive.background.fallbackPalettes.dark.tint`        | CSS 颜色                                                   | 深色强调色来源                                                                               |
| `immersive.background.fallbackPalettes.dark.on`          | CSS 颜色                                                   | 深色候选前景                                                                                 |
| `immersive.background.fallbackPalettes.*`                | `ImmersivePalette = { background, glow, glow2, tint, on }` | 无封面、解码失败、像素不可读或颜色不安全时的回退输入；不是绕过 WCAG 的固定成品               |

### 3.3 封面共有字段与方形字段

`ArtworkPlaybackState = playing | paused | stopped | idle`；`ArtworkKind = vinyl | square`；`ArtworkSize = small | medium | large`。

| 字段                                                        | 类型 / 允许值                          | token 或消费组件                                                                                    |
| ----------------------------------------------------------- | -------------------------------------- | --------------------------------------------------------------------------------------------------- |
| `immersive.artwork.kind`                                    | `vinyl \| square`                      | `ImmersiveArtwork` 按判别字段渲染真实形态；`data-artwork-kind`、token `--artwork-kind` 与选择卡预览 |
| `immersive.artwork.size`                                    | `small \| medium \| large`             | `ImmersiveArtwork` 的 `--artwork-stage-size` 与生成 CSS 三档尺寸；共享几何签名触发重测              |
| `immersive.artwork.cornerRadiusPx`                          | number，px                             | token `--artwork-corner-radius`；选择卡与生产方形直接读取                                           |
| `immersive.artwork.playbackScale`                           | `Record<ArtworkPlaybackState, number>` | `ImmersiveArtwork` 按实际播放状态查表；选择卡读取 playing/paused                                    |
| `immersive.artwork.playbackScale.playing`                   | number，1 表示 100%                    | 实际播放尺度                                                                                        |
| `immersive.artwork.playbackScale.paused`                    | number                                 | 暂停尺度                                                                                            |
| `immersive.artwork.playbackScale.stopped`                   | number                                 | 停止尺度                                                                                            |
| `immersive.artwork.playbackScale.idle`                      | number                                 | 未播放/加载尺度                                                                                     |
| `immersive.artwork.scaleTransition.property`                | 仅 `transform`                         | 生产方形律动只变换合成属性，不改变布局盒                                                            |
| `immersive.artwork.scaleTransition.durationMs`              | number，ms                             | 生产方形律动时长，当前 220ms                                                                        |
| `immersive.artwork.scaleTransition.easing`                  | CSS easing 字符串                      | 生产方形律动缓动                                                                                    |
| `immersive.artwork.scaleTransition.reducedMotionDurationMs` | number，ms                             | 减少动画时长，当前为 0，生产方形立即到目标尺度                                                      |
| `immersive.artwork.vinyl`                                   | 仅 `kind = vinyl` 存在                 | `ImmersiveArtwork` 的黑胶几何、细节和旋转声明；方形定义不得携带此字段                               |

方形当前默认 24px 圆角；播放为 100%，暂停、停止和未播放均为 82%，过渡为 220ms `transform`。选择卡与生产沉浸封面都消费这些声明；生产覆盖 `playing/paused/stopped/idle` 四种状态，系统减少动画时使用 0ms 立即到位。

### 3.4 黑胶专有字段

| 字段                                                    | 类型 / 允许值  | token 或消费组件                                                          |
| ------------------------------------------------------- | -------------- | ------------------------------------------------------------------------- |
| `immersive.artwork.vinyl.geometry.coverDiameterPercent` | number，百分比 | 中央封面直径；56% 对应四边 inset 22%                                      |
| `immersive.artwork.vinyl.geometry.ringInsetPercent`     | number，百分比 | `.vinyl-ring inset: 22%`；应满足 `100 - 2 × inset = coverDiameterPercent` |
| `immersive.artwork.vinyl.geometry.tonearmTopPercent`    | number，百分比 | `.tonearm top: -21%` 固定点                                               |
| `immersive.artwork.vinyl.details.concentricGrooves`     | boolean        | 细密同心沟槽，原型 `repeating-radial-gradient`                            |
| `immersive.artwork.vinyl.details.trackSeparators`       | boolean        | 分轨环，盘面径向分段高光/暗环                                             |
| `immersive.artwork.vinyl.details.rim`                   | boolean        | 盘缘边框与内外阴影                                                        |
| `immersive.artwork.vinyl.details.sectorReflection`      | boolean        | 扇形反光，原型 `conic-gradient`                                           |
| `immersive.artwork.vinyl.details.metallicTonearm`       | boolean        | 金属唱臂及转轴、配重、唱头结构                                            |
| `immersive.artwork.vinyl.rotation.durationMs`           | number，ms     | 12,000ms，即 12 秒一圈                                                    |
| `immersive.artwork.vinyl.rotation.playbackOnly`         | boolean        | 仅实际播放旋转，暂停/停止不动                                             |
| `immersive.artwork.vinyl.rotation.reducedMotion`        | 仅 `preserve`  | 黑胶旋转是明确例外，减少动画仍保留；其他非必要动效仍减少                  |

这些值同时存在于声明、产品化原型、生成 CSS 和生产 `ImmersiveArtwork`。几何与旋转时长由组件直接读取声明，中央封面比例继续满足 `coverDiameterPercent = 100 - 2 × ringInsetPercent`；组件没有按 `id` 分支的黑胶样式。

### 3.5 沉浸过渡

| 字段                                           | 类型 / 允许值     | token 或消费组件                                                            |
| ---------------------------------------------- | ----------------- | --------------------------------------------------------------------------- |
| `immersive.transition.enterDurationMs`         | number，ms        | token `--motion-base`；当前 220ms，与 `useImmersiveTransition` 常量互为镜像 |
| `immersive.transition.exitDurationMs`          | number，ms        | token `--motion-exit`；当前 180ms                                           |
| `immersive.transition.reducedMotionDurationMs` | number，ms        | 减少动画即时到达，当前 0；由 hook 与 CSS 共同保证                           |
| `immersive.transition.easing`                  | CSS easing 字符串 | token `--ease`，静态 `--ease-standard` 指向它                               |

### 3.6 歌词排版、距离、边缘、扫色与运动

| 字段                                                       | 类型 / 允许值                         | token 或消费组件                                                                                                                                                                                |
| ---------------------------------------------------------- | ------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `lyrics.fontSizePx`                                        | number，px                            | token `--lyric-size`，普通桌面非当前行                                                                                                                                                          |
| `lyrics.lineHeight`                                        | number，无单位倍数                    | token `--lyric-leading`                                                                                                                                                                         |
| `lyrics.alignment`                                         | `LyricAlignment = start \| center`    | token `--lyric-align`；生产 `.lyric-line` 的 `text-align` 已消费                                                                                                                                |
| `lyrics.currentStyle`                                      | `bold \| boldLarger \| accent`        | `bold` 保持各布局基础字号并用当前字重/完整前景；`boldLarger` 使用声明放大字号、当前字重和完整前景；`accent` 保持基础字号、当前字重并改用 player accent。`data-lyric-current-style` 发布颜色策略 |
| `lyrics.fontWeight`                                        | number                                | token `--lyric-weight`，非当前行字重                                                                                                                                                            |
| `lyrics.currentFontSizePx`                                 | number，px                            | `boldLarger` 时映射为 token `--lyric-current-size`；其他策略使用 `--lyric-size`                                                                                                                 |
| `lyrics.currentFontWeight`                                 | number                                | token `--lyric-current-weight`                                                                                                                                                                  |
| `lyrics.compact.maxWidthPx`                                | number，px                            | token `--lyric-compact-max-width`；≤1100px 原型媒体查询保持同一固定断点镜像                                                                                                                     |
| `lyrics.compact.fontSizePx`                                | number，px                            | token `--lyric-compact-size`；紧凑布局非当前行                                                                                                                                                  |
| `lyrics.compact.currentFontSizePx`                         | number，px                            | `boldLarger` 的 `--lyric-compact-current-size`；窄屏还派生 `--lyric-mobile-current-size`                                                                                                        |
| `lyrics.focus.fontSizePx`                                  | number，px                            | token `--lyric-focus-size`；专注布局非当前行                                                                                                                                                    |
| `lyrics.focus.currentFontSizePx`                           | number，px                            | `boldLarger` 时映射为 token `--lyric-focus-current-size`                                                                                                                                        |
| `lyrics.distanceFade`                                      | boolean                               | false 时四档 `--lyric-alpha-*` 均为 100%，true 时使用明暗数组                                                                                                                                   |
| `lyrics.distanceOpacityPercent.light`                      | 四元 number 数组                      | 素白 1/2/3/4+ 行，输出 `--lyric-alpha-1..4`                                                                                                                                                     |
| `lyrics.distanceOpacityPercent.dark`                       | 四元 number 数组                      | 深邃 1/2/3/4+ 行，输出 `--lyric-alpha-1..4`                                                                                                                                                     |
| `lyrics.hoverOpacityPercent`                               | number，百分比                        | token `--lyric-hover-alpha`；`:hover` 与 `:focus-visible` 以它混合完整前景，当前 100%                                                                                                           |
| `lyrics.edgeFade`                                          | boolean                               | true 输出渐变 `--lyric-edge-mask`，false 输出 `none`                                                                                                                                            |
| `lyrics.edgeMaskStopsPercent.light`                        | 四元 number 数组                      | 素白边缘 mask 的透明/实体/实体/透明四个位置                                                                                                                                                     |
| `lyrics.edgeMaskStopsPercent.dark`                         | 四元 number 数组                      | 深邃边缘 mask 四个位置                                                                                                                                                                          |
| `lyrics.fill`                                              | `none \| line \| estimatedCharacters` | token `--lyric-fill-mode` 与 `data-lyric-fill` 已发布并由真实组件消费；`none` 不构造控制器，`line` 只写当前行，估算模式只展开当前行 graphemes                                                   |
| `lyrics.motion.styleTransitionMs`                          | number，ms                            | token `--lyric-style-transition`，字号、字重和颜色行级过渡，当前 240ms                                                                                                                          |
| `lyrics.motion.fillTransitionMs`                           | number，ms                            | token `--lyric-fill-transition`，`--lyric-fill` 过渡，当前 240ms                                                                                                                                |
| `lyrics.motion.fillEasing`                                 | 仅 `linear`                           | token `--lyric-fill-easing`，扫色线性衔接                                                                                                                                                       |
| `lyrics.motion.reducedMotion.transitionMs`                 | number，ms                            | token `--lyric-reduced-motion`，减少动画下行级过渡时长，当前 0ms                                                                                                                                |
| `lyrics.motion.reducedMotion.preserveFillProgress`         | boolean                               | 已交付：减少动画只把行/字符 transition 降为 0ms，控制器仍按权威位置即时写入填色进度                                                                                                             |
| `lyrics.motion.reducedMotion.preserveCurrentLineAlignment` | boolean                               | 减少动画仍保留当前行定位，现有几何路径继续消费                                                                                                                                                  |
| `lyrics.motion.reducedMotion.smoothScroll`                 | boolean                               | token `--lyric-scroll-behavior`；当前 false 映射 `auto`，系统减少动画仍强制 `auto`                                                                                                              |

`--lyric-theme-alpha-1`、`--lyric-theme-alpha-2`、`--lyric-theme-alpha-3`、`--lyric-theme-alpha-4` 与 `--lyric-theme-edge-mask` 是当前主题计算结果的发布别名。原型 `body.player-mode-light/dark` 用它们覆盖独立演示的默认明暗值；因此生产 `distanceFade=false` 会得到四档 100%，`edgeFade=false` 会得到 `none`，不会被静态原型规则重新打开。最终行规则仍只消费 `--lyric-alpha-1..4` 和 `--lyric-edge-mask`。

## 4. 双主题真实默认值

### 4.1 身份与差异

`DEFAULT_THEME_ID = echo-vinyl`。两套主题共享同一浅色工作区、`artworkLight`、`medium` 尺寸、固定背景回退、过渡和歌词值，差异集中在封面形态及其运动。

| 字段                                      | `echo-vinyl`（黑胶沉浸，默认）               | `echo-square`（方寸律动）    |
| ----------------------------------------- | -------------------------------------------- | ---------------------------- |
| `immersive.artwork.kind`                  | `vinyl`                                      | `square`                     |
| `immersive.artwork.size`                  | `medium`                                     | `medium`                     |
| `immersive.artwork.cornerRadiusPx`        | 0                                            | 24px                         |
| `playbackScale.playing`                   | 1（100%）                                    | 1（100%）                    |
| `playbackScale.paused`                    | 1（100%）                                    | 0.82（82%）                  |
| `playbackScale.stopped`                   | 1（100%）                                    | 0.82（82%）                  |
| `playbackScale.idle`                      | 1（100%）                                    | 0.82（82%）                  |
| `scaleTransition.property`                | `transform`                                  | `transform`                  |
| `scaleTransition.durationMs`              | 0ms                                          | 220ms                        |
| `scaleTransition.easing`                  | `cubic-bezier(0.2, 0, 0, 1)`                 | `cubic-bezier(0.2, 0, 0, 1)` |
| `scaleTransition.reducedMotionDurationMs` | 0ms                                          | 0ms                          |
| 黑胶几何                                  | 封面 56%、`inset: 22%`、唱臂 `top: -21%`     | 无                           |
| 黑胶细节                                  | 沟槽、分轨环、盘缘、扇形反光、金属唱臂均开启 | 无                           |
| 黑胶旋转                                  | 12 秒一圈，仅播放，减少动画保留              | 无唱臂、无唱片旋转           |

### 4.2 共享工作区与材质

| 字段                                      | 双主题共享默认值                                                              |
| ----------------------------------------- | ----------------------------------------------------------------------------- |
| `workspace.scheme`                        | `light`                                                                       |
| `colors.background`                       | `#ffffff`                                                                     |
| `colors.surface`                          | `#f5f4f3`                                                                     |
| `colors.sidebar`                          | `#f7f6f5`                                                                     |
| `colors.foreground`                       | `oklch(0.22 0.008 20)`                                                        |
| `colors.muted`                            | `oklch(0.495 0.01 20)`                                                        |
| `colors.accent`                           | `oklch(0.565 0.205 19.38)`                                                    |
| `colors.border`                           | `#dcd7d8`                                                                     |
| `workspace.background`                    | `{ kind: "solid", color: "#ffffff" }`                                         |
| `sidebarAccentMixPercent`                 | 1.2%                                                                          |
| `overlays.menu`                           | `rgba(255, 255, 255, 0.98)`                                                   |
| `overlays.panel`                          | `rgba(255, 255, 255, 0.97)`                                                   |
| `overlays.scrim`                          | `rgba(24, 18, 22, 0.36)`                                                      |
| `overlays.toast`                          | `rgba(32, 28, 31, 0.95)`                                                      |
| `overlays.toastForeground`                | `#ffffff`                                                                     |
| `blurPx.menu / panel / playerBar / modal` | 20 / 28 / 24 / 10px                                                           |
| `shadows.menu`                            | `0 16px 40px -10px rgba(26, 18, 22, 0.16), 0 3px 10px rgba(26, 18, 22, 0.06)` |
| `shadows.modal`                           | `0 34px 80px -18px rgba(20, 12, 18, 0.34), 0 6px 20px rgba(20, 12, 18, 0.10)` |
| `shadows.control`                         | `0 1px 4px rgba(24, 16, 20, 0.10)`                                            |

### 4.3 共享沉浸背景与过渡

- `immersive.background.mode = artworkLight`。
- `immersive.background.fixed = { kind: "solid", color: "#f7f4f2" }`。
- 浅色回退：`background #f7f4f2`、`glow #efe7e2`、`glow2 #f3ebe8`、`tint #b8483a`、`on #2e2024`。
- 深色回退：`background #1b171b`、`glow #2d252d`、`glow2 #33262a`、`tint #d97762`、`on #f6f0f2`。
- 沉浸进入/退出/减少动画时长：220ms / 180ms / 0ms；缓动均为 `cubic-bezier(0.2, 0, 0, 1)`。

### 4.4 共享歌词值

| 字段组        | 双主题共享默认值                                         |
| ------------- | -------------------------------------------------------- |
| 基础排版      | 18.5px、行高 1.45、`start`、字重 500                     |
| 当前行        | `boldLarger`、24px、字重 750                             |
| ≤1100px       | 断点 1100px；17.5px / 22.5px，字重仍为 500 / 750         |
| 专注          | 20px / 29px，字重仍为 500 / 750                          |
| 距离渐隐      | 开启；素白 `[68, 56, 46, 38]%`，深邃 `[58, 46, 36, 28]%` |
| 悬停/焦点     | 100% 前景                                                |
| 边缘渐隐      | 开启；素白 `[0, 16, 82, 100]%`，深邃 `[0, 14, 84, 100]%` |
| 扫色          | `estimatedCharacters`                                    |
| 样式/扫色过渡 | 均为 240ms，扫色 `linear`                                |
| 减少动画      | 过渡 0ms；保留填色进度与当前行定位；不平滑滚动           |

## 5. 背景偏好不是主题编辑

设置通用页的“沉浸式播放器 → 背景风格”提供 `light`（素白）和 `dark`（深邃），默认 `light`。它与主题 ID 分别保存、分别发送 typed command，可与两套主题形成四种组合，切换不改写 `BuiltInThemeDefinition`，不属于主题编辑。

需要区分三个概念：

1. **用户背景偏好**：当前已交付的 `light | dark` 本机选择，即时计算 token 并持久化。
2. **主题背景模式**：开发者声明的 `artworkLight | artworkDark | fixed`，属于完整内置定义。
3. **`artworkDark` 声明能力**：6.1 已生产深色调色板，6.3 已在真实 Hook 消费该模式；两套内置主题仍未启用它。它决定主题使用封面取色路径，运行时明暗仍由独立偏好选择；选择“深邃”不等于启用此字段，也不改写声明。

当前没有背景图片选择、图片导入、图片持久化或主题资产协议。fixed solid 是内置主题声明能力，fixed gradient 当前仅安全回退；两者都不是用户背景编辑器或任意渐变功能。

## 6. 封面形态与黑胶结构

### 6.1 方形律动

生产 `ImmersiveArtwork` 统一渲染完整封面、失败占位、small/medium/large 尺寸档位和交叉淡化。`playing = 1`，`paused/stopped/idle = 0.82`，只动画 `transform`，220ms 后到达目标；外层布局盒、中心点、歌词位置和间距不变，减少动画立即到位。方形 DOM 不渲染唱臂、黑胶环或 spin animation。选择卡提供播放/暂停预览，真实 `ImmersivePlayer` 测试覆盖四种播放状态和外层几何稳定性。

### 6.2 黑胶结构

现代原型的黑胶不是一张纯色圆形图片，而是以下层次：

- **盘面与沟槽**：径向深色基底叠加 `repeating-radial-gradient`，形成细密同心沟槽。
- **分轨环**：多个不同半径的透明、暗部和亮部环带，不能简化成单一描边。
- **中央封面**：圆形裁切，直径为盘面的 56%，`.vinyl-ring` 四边 `inset: 22%`；中心轴独立居中。
- **盘缘**：外框、内阴影和柔和环境投影，在素白/深邃下都可辨识。
- **扇形反光**：`::before` 的 `conic-gradient` 扇区与局部径向高光。
- **金属唱臂**：SVG 包含臂杆、转轴/轴毂、配重和唱头，固定点 `top: -21%`，指针事件不拦截封面操作。

生产 `ImmersiveArtwork` 已按上述层次渲染 `.playing-cover`、`.vinyl-ring`、`.vinyl-spindle` 和完整 SVG 唱臂；唱臂保留 `tonearm-pivot-center`/`tonearm-hub`、`tonearm-counterweight`、`tonearm-cartridge` 与 `tonearm-stylus`，不再使用旧宿主 15.5% 封面环或简化唱臂。两种形态共用 `previousArtwork` 交叉淡化和失败占位。

播放时封面环以 12 秒一圈线性旋转，暂停/停止保持静止。`prefers-reduced-motion` 下黑胶旋转是保留例外，但页面过渡、方形缩放、平滑滚动和其他非必要动效仍须减少。

## 7. 歌词扫色、层级与 ARIA

### 7.1 三种 fill 声明

| `lyrics.fill`         | 含义                                                                  |
| --------------------- | --------------------------------------------------------------------- |
| `none`                | 不启动扫色；当前行仍由字号、字重和颜色等基础样式标识                  |
| `line`                | 只更新当前整行的 CSS 百分比，不拆逐字容器                             |
| `estimatedCharacters` | 当前行按 grapheme 分段，逐段写 `--lyric-fill`，按整行可用时长均分估算 |

`estimatedCharacters` 的进度为 `(position - line.start) / (nextLine.start - line.start)`，末行以歌曲时长为结束；每个 grapheme 的填充按 `clamp(progress × count - index, 0, 1)` 从整句起点连续分配。它使用**逐行时间戳做行内估算**，不是真实逐字/逐词时间戳，不改变歌词解析、不生成新时间轴。长句折成多个视觉行时仍按整句 grapheme 顺序连续扫色。position/end 非有限数、行区间为零或负数、末行 duration 未知或非法时保持 `0.00%`，不会写入 NaN/Infinity。纯文本和无歌词不启动控制器；暂停、seek（含 paused）、切歌和歌词迟到以权威播放位置校正。

7.2 已交付独立 `LyricFillController`，直接订阅共享 `positionTicker`，优先 `Intl.Segmenter`，不可用、构造或分段失败时回退 `Array.from`。`none` 在 React 层不构造控制器，`line` 不创建字符 spans，`estimatedCharacters` 只展开当前已提交行。位置先到而新行尚未提交时先清旧填色；React layout effect 随后调用 `refresh(currentLineIdx)`，立即读取 `positionTicker.position()` 校正。切行清旧行并初始化新行；卸载、模式、歌词或 duration 变化完整取消旧订阅、恢复普通文本并移除旧 CSS。逐帧写入只修改当前行 `--lyric-fill`，不触达普通 memo 行的 React render。

### 7.2 字号、距离与焦点

| 布局         | 非当前行     | 当前行       |
| ------------ | ------------ | ------------ |
| 桌面沉浸     | 18.5px / 500 | 24px / 750   |
| 宽度 ≤1100px | 17.5px / 500 | 22.5px / 750 |
| 歌词专注     | 20px / 500   | 29px / 750   |

非当前行按与当前行的对称距离淡化：深邃 1/2/3/4+ 行为 58%/46%/36%/28%，素白为 68%/56%/46%/38%。7.1 的真实按钮发布 `data-lyric-distance="0"`（当前行）或 `1/2/3/4`，4 同时表示全部 4+ 行，因此 CSS 永远只有四个非当前距离选择器。换行只重渲当前成员关系或距离档变化的行；远处保持 4 档的行不会因距离数值继续增加而重渲。悬停或 `:focus-visible` 通过 `--lyric-hover-alpha: 100%` 恢复 100% 前景。边缘 mask 素白为 `[0,16,82,100]%`，深邃为 `[0,14,84,100]%`；系统强制颜色模式应移除 mask 和文字背景裁剪，恢复系统文字颜色。

`lyrics.alignment` 已控制 `text-align: var(--lyric-align)`，长行使用 `white-space: normal`、`overflow-wrap: anywhere`、`min-width: 0` 和 `max-width: 100%`，容器隐藏横向溢出而保留纵向滚动。字号、字重、颜色及扫色过渡分别消费 `--lyric-style-transition` 和 `--lyric-fill-transition`，默认均为 240ms；整行模式同时保留这些行级过渡，几何测量须等样式稳定。减少动画用 `--lyric-reduced-motion: 0ms` 取消行级与字符过渡并禁止平滑滚动，但保留当前行定位和即时填色进度。非当前行只有隐藏的完整 `.lyric-text` 视觉文本；当前估算行的字符按整句顺序排列，长句折行不会重置序列。

### 7.3 ARIA、专用专注按钮与滚动状态机

当前 ARIA 结构是每个定时歌词按钮保留**整行 `aria-label={line.text}`**与既有 `aria-current`，视觉 `.lyric-text` 和逐字 `.lyric-char` spans 均 `aria-hidden="true"`，避免屏幕阅读器逐字朗读；`none` 与 `line` 也保留相同整行名称。纯文本、空歌词和无歌词不构造或订阅 `LyricFillController`。歌词区域保留 `tabIndex=0`，名称固定为“歌词；点击歌词行可定位播放”，空白 click、Enter/Space 均不切换专注，歌词行按钮只 seek。

专注只能由收起按钮左侧的专用纯图标按钮进入/退出，两个按钮均为 44×44px、图标 20px、间距 2px，portal 后仍属于同一 focus trap extra region。专注按钮使用精确名称“进入歌词专注模式”/“退出歌词专注模式”及对应 `aria-pressed`；收起按钮始终名为“收起播放器”并直接关闭整个沉浸表面。进入时焦点移到歌词区域，退出后按稳定几何重新对齐；关闭退场期间继续保持专注布局。

专注不是 Escape 层级。`useOverlay` 的 `escapeEnabled` 通过 ref 读取最新值，专注时全局 handler 不删除沉浸 registration，也不关闭更低层；queue/menu/dialog 等更高层仍先消费 Escape。专用按钮退出专注后，普通布局 Escape 正常收起播放器。

`useLyricsFollow` 是无计时器的 reader-held 布尔状态。wheel、touch 和支持滚动的键操作挂起自动跟随，程序 `scroll` 事件不反向修改状态；输入控件以及歌词按钮的 Enter/Space 不被当作阅读滚动。`SyncedLyricsColumn` 只在当前行、歌词对象或歌曲身份边界通知恢复，因此同一行位置推进、paused seek 和普通 rerender 均不定位，下一行或切歌各自动定位一次。几何、字体、窗口和排版变化的必要重测继续保留。

## 8. 派生 token、状态与焦点来源

### 8.1 工作区与 player accents

`themeTokens.ts` 不把声明色直接视为安全成品：

1. 从声明颜色或封面主/次色取得 HCT 候选，按目标 tone/chroma 调整。
2. 转成实际 sRGB，再用 `colorContrast.ts` 计算 WCAG 相对亮度和对比度。
3. 工作区在 `background/surface/sidebar` 上生成 `--accent`、`--accent-hover`、`--accent-strong`、`--accent-strong-hover` 与配对的 `--on-accent`。
4. 沉浸 palette 在 `background/glow/glow2` 上生成 `--player-tint`、`--player-on`，并派生 `--player-accent`、`--player-accent-hover`、`--player-accent-strong`、`--player-accent-strong-hover`、`--player-on-accent`。
5. 声明前景或强调色不安全时修复；无法修复的表面、前景和 accent 逐层回退到安全组合。无封面和固定纯色也走同一安全检查。

距离渐隐由计算器分别输出 `--lyric-alpha-1`、`--lyric-alpha-2`、`--lyric-alpha-3`、`--lyric-alpha-4`，对应 1/2/3/4+ 行；`--lyric-edge-mask` 则由 `edgeFade` 和四档边缘位置生成。同名 `--lyric-theme-*` 发布别名穿透原型明暗回退层，保证 false 分支在生产容器同样生效。紧凑、专注、窄屏和当前行字号由计算器按 `currentStyle` 映射，真实宿主不再声明固定歌词字号、字重、行高或颜色。

`--surface-warm`、次级表面和若干静态产品 token 来自产品化原型的 `tokens.css`，不是从 `workspace.colors.accent` 动态派生。修改这些静态值必须走原型生成链。

### 8.2 封面双调色板与当前发布边界

`paletteFromPixels` 对同一份 RGBA 像素只执行一次确定性 Wu 量化、面积权重恢复和主/次色选择；随后以相同 `primary/secondary/neutral` 分别调用共享 `calculateArtworkPalette` 生成 `light` 与 `dark`。两种结果的 `on` 对 `background/glow/glow2` 全部至少 4.5:1，四级 accent 对三个表面至少 3:1、对 `onAccent` 至少 4.5:1。`glow2` 来自已选主色，另一光晕来自次色选择，不是占位常量。

`loadArtworkPalette` 的缓存键仍只有封面 key。同一 key 的 in-flight Promise 返回完整双调色板，成功后按原 key 进入 LRU，失败不缓存；3 秒超时释放 in-flight，图片继续使用 `crossOrigin="anonymous"` 和 canvas 像素读取，解码失败或 tainted canvas 回退为 `null`。`useArtworkTint` 返回 `ArtworkPalette | null`，完整保留两套结果及 accents，并把当前偏好变体的一次性完整结果发布到 body 的 `--player-*`。pending 期间保留旧色，背景偏好切换只选择已加载变体，不重新解码或请求封面；旧封面的迟到 Promise 不得改写新封面的任一变体或 token。无封面与失败会发布 `calculateThemeTokens` 的当前主题 + 偏好安全 player token，而不是退回固定浅色或旧封面；关闭最后清理 body 派生值。fixed solid 直接发布声明色的安全计算结果，fixed gradient 使用同一安全回退路径，两者均不读取封面像素。

### 8.3 状态、焦点与兼容 token

危险、成功、警告、收藏、SQ/HQ 等状态由 `tokens.css` 的产品语义统一拥有，包括 `--danger*`、`--success*`、`--warn*`、`--favorite-fg`、`--quality-*`；深邃沉浸有对应前景覆盖。主题不得把随机播放绘成强调启用态，也不得用主题 accent 替换收藏/危险语义。

焦点来自 `--focus-ring`，默认基于 `--accent-strong`；强制颜色模式使用系统 `Highlight` outline。新主题必须同时验证正常、悬停、选中、禁用、错误、成功、警告、收藏、音质、键盘焦点和强制颜色模式，不能只验收默认卡片颜色。

## 9. 增加一套内置主题的可执行步骤

1. **先建立独立 change 和设计核对**：明确视觉来源、字段消费、IPC 兼容和当前/后续状态。稳定 ID 使用小写 kebab-case，发布后不得复用或随显示名修改；显示名可以独立评审。
2. **扩展前端类型**：在 `types.ts` 的 `ThemeId`、`BuiltInThemeName` 及必要联合类型中加入合法值。若增加新的 `kind`、fill 或背景模式，先设计判别联合和消费组件，不能用字符串强转绕过类型检查。
3. **编写完整定义**：在 `definitions.ts` 添加深冻结的 `BuiltInThemeDefinition`，覆盖本文第 3 节每个字段及安全 light/dark 回退。共享对象可以复用，差异必须显式可测；不得用不完整对象或运行时用户输入补齐。
4. **更新 registry**：同步 `registry.ts` 的 `BUILT_IN_THEME_IDS`、`BUILT_IN_THEMES`、`BUILT_IN_THEME_LIST`，确认默认主题是否有意改变，并补充非法 ID、稳定顺序和深冻结测试。
5. **更新卡片和预览**：`AppearanceSettings` 从 `BUILT_IN_THEME_LIST` 生成卡片；检查预览能表达新形态、播放状态和背景。新形态需要新的语义预览组件，不能按新主题名称写 CSS 分支。
6. **同步 Rust 合法值**：更新 `AppearanceThemeId`、命令 `parse_theme`、DTO 的 TypeScript 投影及 Rust 测试，再运行 `pnpm --dir apps/desktop generate:ipc`。**当前前端类型/定义/registry 与 Rust 边界都需要合法 ID，不能只改一个数组**；否则前端可能能预览但保存被 Rust 拒绝，或生成类型与命令不一致。
7. **接通真实消费者**：字段若只存在于定义或原型，须完成对应 6.x/7.x 式生产接线再宣称交付。固定背景应跳过像素读取；封面形态/尺寸/排版变化要触发稳定几何重测，播放态 scale 不得触发布局重测。
8. **执行对比度与极端封面测试**：覆盖高亮、深色、纯黑、纯白、低饱和、高饱和、灰度、透明、半透明、无封面、解码失败和 origin-clean 读取失败，验证双调色板的确定性、实际 RGB 对比度和安全回退。
9. **执行交互与持久化测试**：首屏恢复、重启、非法值、未来版本保护、保存失败、连续切换、键盘、ARIA、减少动画、窄屏、无歌词/纯文本、seek、切歌和后台事件。
10. **执行三平台验收**：分别在 macOS、Windows、Linux 的真实桌面构建验证首帧、窗口安全区、封面、歌词和设置。未实际运行的平台保持待验证，不能继承另一平台结论。
11. **同步原型与文档**：先改现代/产品化原型并运行生成链，再更新本文字段、默认值和检查脚本。不得手改生成的 `apps/desktop/src/styles/{tokens,shell,library,player,responsive,notch}.css`。

IPC 变更后运行：

```sh
pnpm --dir apps/desktop generate:ipc
cargo test -p echo-desktop platform::local_state
cargo test -p echo-app commands_appearance
```

原型变更后运行：

```sh
node scripts/extract-prototype-css.mjs
node scripts/verify/checks/prototype-css-drift.mjs
```

## 10. 对比度、性能与兼容约束

### 10.1 对比度与可访问性

- 主要正文、当前歌词、歌曲信息和播放控制至少 **4.5:1**；大号文字与关键图标至少 **3:1**。必须对 HCT 转换后的真实 RGB 复核，不能只看目标 tone。
- 淡化歌词属于层级表现，当前行、焦点、悬停和关键操作仍须可读；强制颜色模式不能依赖 mask、渐变或背景裁剪传达状态。
- 所有选择卡、背景选项、歌词行和播放器控制支持键盘、可读名称、选中状态与可见焦点；逐字容器隐藏、整行名称保留。
- 减少动画优先于主题过渡，但保留黑胶旋转例外、当前行定位、权威填色进度和播放控制。

### 10.2 性能

- 保留 `SyncedLyricsColumn` 只在当前行索引变化时触发 React 更新和普通行 memo；逐帧位置不能进入 React state。
- 7.2 逐字扫色只展开当前行 graphemes，直接写 `--lyric-fill`；换行清旧行。7.4 已用浏览器 commit/fiber 探针证明普通 memo 行不随同一行位置流重渲。
- 方形律动只用 `transform`，不得逐帧改尺寸、歌词容器高度、布局间距或 `blur`；240ms 行级样式变化后等待稳定再测量。
- 封面像素读取复用确定性的 Wu 量化、缓存和 key 防迟到结果；固定模式不得读取像素。切歌不能重建播放会话或让旧封面结果覆盖新封面。
- 长歌词沿用既有列表策略，不因主题功能引入新的虚拟化语义；7.4 已在完整 240 行 DOM 上验证高频位置流。

7.4 已交付的真实 Chromium 场景使用 1440×900、Apple M5/arm64、Chrome 159：240 行、当前行 303 个 grapheme（357 code points、393 UTF-16 code units）、歌曲 960 秒，在同一中间行发布 240 个不同权威位置。publish handler 的 p50/p95/p99/max 为 **0.200/0.300/0.300/0.500ms**，rAF delta 为 **16.700/16.800/16.800/16.800ms**；PerformanceObserver 在 JSON 保存的明确窗口内记录 0 个 long task。240 次发布均改变填色，实际执行 506 次 `--lyric-fill` 写入，普通行 mutation、非法 style、禁止动画、自动 scroll 均为 0，当前行和 viewport 几何差均为 0。

React 探针先由进入/退出专注各 4 次 root commit 验证。测量窗口真实 `rootCommits=240`，对应进度控件的 240 个不同值，来源是 `usePlayerPosition`；直接读取 committed LyricLine fiber 的 `PerformedWork` 得到 `ordinaryLyricRowRenders=0`、当前行 render=0。跨行正对照产生 8 次行 render，旧行恢复整行文本。减少动画下同一行 seek 的目标 grapheme inline/computed fill 立即为 50%，transition 为 0s。结构化数值与 27 条断言见 `openspec/changes/modernize-desktop-ui-and-themes/evidence/lyric-fill-performance.json`，运行方法、边界和基线比较见 `openspec/changes/modernize-desktop-ui-and-themes/evidence/lyric-fill-performance.md`。标准 `pnpm --dir apps/desktop test:e2e` 每次都完整运行浏览器场景和全部断言，默认运行不会改写跟踪 JSON；需要更新证据时显式运行 `ECHO_LYRIC_PERF_WRITE_EVIDENCE=1 pnpm --dir apps/desktop test:e2e`，失败诊断只写忽略的 `target/tmp/lyric-fill-performance.failed.json`。

独立的 `pnpm verify:perf` 通过（退出码 0），原样执行 release、1k/10k、四类编辑各 100 样本和 50ms p95 门槛，报告为 `passed:true`，最大 operation p95 为 10k remove 的 43.189417ms。该门禁测量 Rust 本地编辑确认延迟，不是歌词帧性能；命令、报告哈希和既有报告到本次的八项 delta 见 `openspec/changes/modernize-desktop-ui-and-themes/evidence/release-edit-latency-run.json`。

### 10.3 兼容与数据边界

- 内置定义是应用代码，本机只保存稳定 ID 和背景偏好。新增 ID 要同时通过前端与 Rust 边界，旧 ID 的读取和回退不得破坏其他槽。
- 完整定义、草稿、图片和主题包没有持久化协议；不得把额外字段偷偷写入 v1 并假定旧版可理解。
- 主题选择不进入 Core、音乐库、同步协议或跨设备同步，不自动跟随系统明暗。
- 继续使用既有 `cover://` 和 origin-clean 像素读取，不为主题新增 shell、文件系统、任意 CSS、脚本或图片协议权限。
- macOS 刘海播放器保留纯黑硬件融合表面，原生菜单和托盘遵循系统呈现；主题不能改变这些平台契约。

## 11. 可执行测试清单

### 11.1 每次修改定义、文档或选择流程

```sh
node scripts/verify/checks/theme-docs.mjs
pnpm --dir apps/desktop test -- src/features/settings/themes/ src/styles/ src/features/settings/appearance/
cargo test -p echo-desktop platform::local_state
cargo test -p echo-app commands_appearance
pnpm --dir apps/desktop typecheck
```

逐项确认：

- [ ] ID、中文名、默认主题和 registry 顺序稳定，完整字段均存在且深冻结。
- [ ] 预览与 document token 来自同一计算器，非法 ID 安全回退。
- [ ] 24px、82%/100%、220ms、56%/22%/-21%、12 秒和歌词默认值与实现一致。
- [ ] 两张主题卡及背景偏好支持方向键、Home/End、Enter/Space，保存失败恢复最后确认值。
- [ ] 本机 v1 原子写入、未知字段保留、未来版本拒写，事件只在提交后发布。

### 11.2 修改 token、原型或状态样式

```sh
node scripts/verify/checks/task-12.4.mjs --static-only
node scripts/verify/checks/prototype-css-drift.mjs
pnpm --dir apps/desktop test -- src/features/settings/ src/styles/
pnpm --dir apps/desktop lint
pnpm --dir apps/desktop format:check
```

- [ ] 正文 4.5:1、大号文字/关键图标 3:1，极端封面和取色失败均安全。
- [ ] 状态、收藏、音质、焦点、随机播放中性样式和强制颜色模式可辨识。
- [ ] 原型重新生成后字节一致，没有手改生成 CSS 或新增主题 ID CSS 套餐。

### 11.3 接入沉浸封面或歌词后

```sh
pnpm --dir apps/desktop test -- src/features/player/LyricsColumn.test.tsx src/features/player/lyricRows.test.tsx
pnpm --dir apps/desktop exec vitest run src/features/player/lyricGraphemes.test.ts src/features/player/LyricFillController.test.ts src/features/player/lyricFillIntegration.test.tsx
pnpm --dir apps/desktop exec vitest run src/app/overlays.test.tsx src/features/player/useLyricsFollow.test.ts src/features/player/lyricFillIntegration.test.tsx
pnpm --dir apps/desktop test -- src/styles/themeTokens.test.ts src/features/settings/appearance/appearance.test.ts src/features/player/lyricVisualStyles.test.ts
pnpm --dir apps/desktop test -- src/features/player/
pnpm --dir apps/desktop test -- src/features/player/ImmersivePlayer.test.tsx src/features/player/LyricsColumn.test.tsx src/features/player/lyricRows.test.tsx src/features/player/syncedLyricsColumn.test.tsx src/features/player/useLyricsStartOffset.test.tsx src/features/player/useImmersiveCoverFlip.test.tsx src/app/accessibility.test.tsx src/features/player/PlayerBar.test.tsx
pnpm --dir apps/desktop build
pnpm --dir apps/desktop test:e2e
pnpm verify:perf
pnpm exec openspec validate modernize-desktop-ui-and-themes --strict
```

7.1 的命令覆盖当前行上下对称距离与 4+ 合并、真实 memo comparator 的相关行重渲、长行完整文本与换行 CSS 契约、hover/focus-visible 100% 恢复、点击行只发送 `bridge.fireAndForget("seek", { position: line.seconds })`、三种 currentStyle 映射、light/dark 四档、compact/focus/mobile token、渐隐 false 分支以及 240ms/减少动画 0ms。7.2 的聚焦 Vitest 与 player 全套另覆盖复杂 Unicode/回退、三种模式与切换、只展开当前行、逐帧普通行零 render、行首/中段/行尾、连续长句、末行/非法 duration、暂停、paused seek、切歌、歌词迟到、卸载和 ARIA；`lyricVisualStyles.test.ts` 继续检查生成样式和生产宿主的真实 line/estimatedCharacters/强制颜色契约。7.3 另覆盖双按钮两种状态与键盘陷阱、空白/Enter/Space 不切专注、专注 Escape 保留 registration、更高层优先、退出后普通 Escape 收起、超过 5 秒仍保持、同一行零定位、下一行/同索引切歌恢复、纯文本/空歌词无订阅及整行 ARIA；A9/A85 在真实 Chromium 中验证按钮几何、队列优先、跟随写入次数、FLIP、减少动画和三宽度。7.4 的真实 Chromium 规模、数值和断言以第 10.2 节及证据文件为准；最终三平台原生验收仍需分别执行。

- [ ] 两主题 × 两背景 × 普通/专注 × 宽屏/≤1100px/≤760px/480px 均完成生产验收。
- [ ] 播放/暂停/停止/未播放尺度、无唱臂/旋转、无封面、切歌、seek、纯文本和无歌词正确。
- [ ] 歌词整行 ARIA、逐字隐藏、手动滚动、减少动画、稳定几何及长歌词性能达标。
- [ ] macOS、Windows、Linux 分别保留真实构建证据；未运行项明确记录。

## 12. 后续编辑能力扩展建议

自定义主题、字段编辑、背景图片、复制、重命名、删除、导入导出、在线主题、主题资产库和跨设备同步都只是**后续扩展建议**。当前没有这些 UI、主题资产协议、完整定义持久化或跨设备同步承诺；外观设置只有两张内置选择卡，通用页只有独立背景偏好，不存在新建/编辑/复制/重命名/删除/导入/导出操作入口，也不能伪造保存成功反馈。

未来若启动编辑能力，应另开独立 change，至少设计：

1. **数据模型与 revision**：稳定自定义 ID、不可变内置基线、完整定义版本、单调 revision、未知字段和未来版本策略。
2. **草稿生命周期**：预览与已确认定义分离，取消/保存/失败恢复、连续编辑、崩溃恢复和原子提交语义。
3. **校验与规范化**：颜色、渐变、数值范围、枚举、名称、ID、资源大小和引用完整性；显示前与保存前都校验，不信任导入 JSON。
4. **兼容与迁移**：内置定义升级、旧草稿迁移、未来版本只读保护、损坏隔离，以及复制/重命名/删除当前主题时的确定性回退。
5. **背景图片与资产**：内容寻址、来源和权限、解码限制、origin-clean、缺失资源回退、垃圾回收及音乐库目录边界；不能默认复用任意本地路径或新增宽泛权限。
6. **导入导出**：版本化包格式、大小限制、安全解析、错误报告、重复 ID 策略和部分失败恢复；脚本和任意 CSS 不应进入主题包执行模型。
7. **同步（若另行批准）**：主题是否与音乐库分离、资源和 revision 的冲突规则、设备间删除语义及离线恢复。当前不作任何同步承诺。
8. **可访问性与性能**：编辑预览也必须复用 token 安全计算、键盘/ARIA、减少动画、极端封面和长歌词门禁。

在这些设计被独立 change 批准并实现之前，新增内置主题只走第 9 节的代码审查、注册、测试和文档同步流程。
