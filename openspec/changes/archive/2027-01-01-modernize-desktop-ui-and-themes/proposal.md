# Proposal

## Why

当前桌面实现、主规格和 `docs/prototype/echo-desktop-player.html` 仍围绕旧版界面与“珊瑚玫红 / 深钴蓝 / 松石绿”三种强调色展开；新原型 `docs/prototype/echo-modern-ui.html` 已形成完整的新视觉基准，但尚未成为可抽取、可验收的产品界面。此次需要完成受控的整体视觉迁移，并用两套内置主题验证可持续扩展的主题架构；用户主题编辑能力留待后续，当前只交付定制说明文档。

## What Changes

- **建立新界面事实来源。** 以 `docs/prototype/echo-modern-ui.html` 及其配套注意事项 `docs/prototype/echo-modern-ui.md` 为输入，补齐真实产品的导航、可访问性、窗口安全区和业务状态后替换 `docs/prototype/echo-desktop-player.html`。原型中的演示歌曲、模拟反馈、模拟计时和本地存储不作为实现依据；注意事项中“默认深邃”等较早口径以本次明确的素白、双内置主题和无编辑操作为准。
- **迁移整体视觉层。** 更新设计 token、应用框架、侧栏、工作区顶栏、歌曲表格与目录卡片、常驻播放栏、队列与音效浮层、沉浸播放、设置、同步详情、确认对话框、Toast、空态和窄屏布局，并同步相关产品、设计、术语与验收文档。
- **提供两套内置主题。** 默认“黑胶沉浸”采用珊瑚玫红配色、浅色工作区、跟随封面的素白背景、黑胶唱片和渐层歌词；“方寸律动”共享相同基础视觉，使用默认 24px 圆角的方形封面，未播放时为播放态的 82%，播放时恢复 100%。两套主题均不可被用户覆盖。
- **支持主题选择与恢复。** 用户可在两套内置主题之间切换，选择立即作用于主窗口并保存在本机。重启恢复所选主题；旧 `theme=coral|cobalt|turquoise` 与旧前端值统一迁移到“黑胶沉浸”，不再提供旧三主题入口。
- **建立声明式主题架构。** 通过完整主题定义和语义 token 驱动工作区、沉浸背景、封面形态和歌词视觉，组件不针对主题名编写样式。主题定义属于应用内置代码，本机只持久化主题 ID 与独立沉浸背景风格。
- **交付主题定制说明文档。** 新增 `docs/theme-customization.md`，说明主题定义、token 映射、默认调色板、黑胶/方形组件、歌词样式、增加内置主题的步骤、对比度与性能约束、测试清单及后续编辑能力扩展点。
- **调整原型涉及的入口与信息架构。** 52px 工作区顶栏仅保留面包屑、搜索和设置，导入位于共享资料库工具区并在所有视图可用；设置增加“外观”模块用于选择两套主题，通用页提供素白/深邃背景偏好；同步首页改为概览卡和详情弹窗；完整音量归一化控制迁入设置通用页，音效浮层仅显示归一化开启状态。歌词专注只通过专用按钮切换，手动滚动保持至下一当前行，其他平台窗口与浮层契约继续遵循规格。
- **更新规格与治理资产。** 新增外观能力规格，修改应用壳、沉浸歌词、音效和归一化中的相关要求；保留可保留的场景编号，新增场景通过生成器登记到 manifest、traceability 和测试命令。

### 本期边界

- 本期仅提供两套内置主题及其选择，不提供自定义主题、主题字段编辑器、复制/重命名/删除主题、主题包导入导出或在线主题。
- 本期不提供背景图片导入、主题资产协议或主题编辑草稿/冲突处理；背景定制只在说明文档中作为后续扩展方向描述。
- 不提供任意 CSS、脚本主题、自由拖拽布局、跨设备主题同步或系统自动明暗切换。
- 不新增真实逐字/逐词时间戳、翻译、音译或在线歌词能力；逐字填色仍是按整行时间均分的视觉估算。
- 不改变音频播放、资料库、导入、收藏、歌单、同步和归一化增益的业务规则，也不修改 Core 数据 schema 或远端协议。
- macOS 刘海播放器保持纯黑硬件融合表面，原生菜单栏/托盘遵循系统呈现。

### 进行中的 change 协调

本变更接管 `align-immersive-player-and-playlist-directory` 的沉浸布局、主题背景和封面形态相关要求。实施前必须将该 change 的沉浸 delta 明确标记为由本变更接替或先完成拆分，歌单目录部分仍归原 change，避免两份 delta 同时修改同一主规格。

## Capabilities

### New Capabilities

- `appearance-themes`: 定义两套内置主题、声明式主题模型、主题选择与持久化、语义 token、可访问性约束，以及面向后续主题扩展的定制说明文档。

### Modified Capabilities

- `desktop-app-shell`: 新界面框架与视觉基准、52px 顶栏、共享资料库工具区导入、外观主题选择、沉浸背景偏好、同步概览卡与详情弹窗；移除旧三主题要求并保留其他本机偏好和平台窗口行为。
- `immersive-lyrics`: 支持素白/深邃背景、黑胶/方形封面、方形播放态律动、专用歌词专注按钮、手动滚动至下一当前行恢复定位、原型扫色与层级；保留歌词同步、几何定位、减少动画与播放控制契约。
- `audio-effects`: 音量归一化入口从音效浮层独立区域迁移到设置通用页；预设、EQ/空间处理和归一化叠加语义保持不变。
- `loudness-normalization`: 完整归一化开关、模式、前置增益和当前曲目状态迁移到设置通用页，继续由同一偏好与运行时快照驱动，其他音频契约保持不变。

## Impact

- **原型与文档**：`docs/prototype/echo-modern-ui.html`、`docs/prototype/echo-modern-ui.md`、`docs/prototype/echo-desktop-player.html`、新增 `docs/theme-customization.md`，以及 `docs/interface-terminology.md`、`docs/PRODUCT.md`、`docs/DESIGN.md`、`docs/ROADMAP.md` 和相关验收文档。
- **桌面前端**：`apps/desktop/src/styles/`、`app/`、`features/settings/`、`features/library/`、`features/player/`、`features/sync/`、`features/playlists/`、`bridge/`、`main.tsx` 及相应测试和 e2e mock。
- **原型生成链**：`scripts/extract-prototype-css.mjs`、`scripts/verify/checks/prototype-css-drift.mjs`、对比度/主题静态检查和场景命令。
- **桌面适配层**：`crates/echo-desktop/src/platform/local_state.rs` 及外观子模块、`apps/desktop/src-tauri/src/commands*.rs`、`bootstrap.rs` 与生成 IPC 类型。只保存内置主题 ID 与沉浸背景风格，不新增图片协议、文件选择器或 WebView 权限。
- **数据与接口**：新增版本化本机外观选择 DTO、读写命令和变更通知；旧 `set_theme` 按明确迁移路径退役。无 SQLite、Core、音乐库目录、远端协议或音频格式变化。
- **依赖与分层**：复用 React、Tauri、`@material/material-color-utilities` 和现有原子写能力，不新增依赖。外观属于 Presentation / Platform，依赖方向保持 `React → typed IPC → echo-desktop`，`echo-core` 不增加 UI 或主题概念。
- **验证与发布**：前端 format/lint/typecheck/test/build、Rust fmt/clippy/test、原型漂移、IPC 漂移、对比度、旧偏好升级、文档示例、三平台窗口/播放/同步回归及治理门禁。遵循 `openspec/CODE_STANDARDS.md` 的文件规模、类型化边界、错误处理和可执行验证要求。
