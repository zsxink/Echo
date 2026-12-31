# 任务 3.5 默认界面视觉基线

本目录保存由真实 React 应用和可控 Tauri mock bridge 渲染的审查参考。浏览器加载 `apps/desktop/e2e/e2e-entry.tsx`，数据来自 `apps/desktop/e2e/mock-bridge-state.ts` 的 `visual-*` 种子；不读取原型 HTML 或其演示歌曲。

## 场景矩阵

| 截图 | 视口（CSS px，DPR 1） | mock 场景与实际数据标识 | 主要自动断言 |
| --- | --- | --- | --- |
| `default-1440x900.png` | 1440×900 | `visual-default`；当前 `visual-default-song-04` / `基线曲目 04` | 232px 侧栏、52px 顶栏、搜索/设置相邻、工具区在列表上方、78px 底部播放栏、18 首与当前 UUID/标题/歌手一致 |
| `default-1100x900.png` | 1100×900 | 同上 | 三列播放栏、宽屏侧栏和专辑列、无页面或列表横向溢出 |
| `default-760x900.png` | 760×900 | 同上 | 抽屉关闭、工作区全宽、专辑列与播放器选项收起、歌曲列表实际纵向滚动；开合状态均只有一个匹配图标且位于 52px 顶栏按钮内 |
| `default-480x844.png` | 480×844 | 同上 | 两列窄屏播放栏、工具区不越界、歌曲列表实际纵向滚动；开合状态均只有一个匹配图标且位于 52px 顶栏按钮内 |
| `empty-1440x900.png` | 1440×900 | `visual-empty`；0 首、无当前播放 | 显示真实空库和 0 首，不伪造行；空播放控制禁用，导入可用 |
| `long-title-1440x900.png` | 1440×900 | `visual-long-title-song-00`；完整长标题/歌手见 manifest | 工作区与播放栏均收到完整 mock 字符串；真实溢出时使用 `nowrap + hidden + ellipsis` |
| `long-title-480x844.png` | 480×844 | 同上 | 窄屏长标题和歌手截断，无横向页面/列表溢出，列表仍可纵向滚动 |
| `readonly-1100x900.png` | 1100×900 | `visual-readonly`；`readOnly=true`；当前 `visual-readonly-song-04` | 导入、新建歌单、行收藏/下一首写入操作禁用；禁用导入具有降透明度和 `not-allowed`，点击不发送 IPC |
| `error-1100x900.png` | 1100×900 | `visual-error`；`all_songs` 返回 `unavailable` IPC 错误 | 真实 `useSongs` 请求失败，显示 `role=alert` 和可点击重试，不显示假空库；重试后 `visual-error-song-00` 实际进入列表 |

`manifest.json` 记录每张图的完整 mock 标识、视口、布局断言和 SHA-256。错误场景的 `recovery` 另记录重试前后的 `all_songs` 请求次数，以及恢复后渲染的歌曲 ID/标题。

## 稳定化与复现

截图前等待 `document.fonts.ready`、可见图片加载及 `decode()`、两个 `requestAnimationFrame`，启用减少动画并确认没有运行中的 CSS 动画；播放种子固定为暂停态。截图为审查参考，自动门禁使用确定性的 computed layout、可见性、边界、溢出、禁用和重试断言，不执行跨平台像素比较。

从仓库根目录运行：

```bash
pnpm --dir apps/desktop build
pnpm --dir apps/desktop test:e2e
```

`test:e2e` 会执行既有 A9/A85/A15、窗口控件、a34、50k 等完整套件，并刷新本目录的 9 张参考图及 manifest。检查实现位于 `apps/desktop/e2e/default-ui-visual-baseline.mjs`。
