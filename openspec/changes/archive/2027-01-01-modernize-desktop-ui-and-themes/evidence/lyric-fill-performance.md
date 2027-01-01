# 任务 7.4：长歌词与高频位置流浏览器性能证据

> 最终浏览器运行：2027-01-01（本地 UTC+8）。结构化结果由标准场景通过 `ECHO_LYRIC_PERF_WRITE_EVIDENCE=1 pnpm --dir apps/desktop test:e2e` 显式写证据运行生成，见 [`lyric-fill-performance.json`](./lyric-fill-performance.json)。默认 `pnpm --dir apps/desktop test:e2e` 仍完整执行真实 Chromium 场景和全部断言，但默认运行不会改写跟踪 JSON；失败诊断只写忽略的 `target/tmp/lyric-fill-performance.failed.json`。

## 1. 环境与命令

- macOS Darwin 27.3.0、Apple M5（arm64，10 核）、Node `v24.21.0`、headless Chrome `159.0.8154.113`。
- 视口 1440×900、deviceScaleFactor=1。E2E 安装 MockBridge 后启动同一生产 `App`、生产 CSS 与 `LyricFillController`；React commit/fiber 探针、DOM 观察器和 seed 仅存在于 E2E。
- `pnpm --dir apps/desktop build`：退出码 0，`tsc -b && vite build` 成功。
- `pnpm --dir apps/desktop lint`：退出码 0。
- `pnpm --dir apps/desktop test:e2e`：退出码 0；25 条 `ok:` 输出，A9/A85/A15、50k 曲库和全部视觉基线通过，新增 7.4 三条场景摘要通过。显式更新证据后又以默认命令完整复跑，退出码 0；运行前后 `git status --short` 与完整 `git diff` 一致，没有证据、文档或视觉基线漂移。
- `pnpm verify:perf`：退出码 0，实际耗时 9m12s；原样运行 release、1k/10k、四类本地编辑各 100 样本、p95 `<50ms`，报告为 `passed:true`。命令与报告哈希见 [`release-edit-latency-run.json`](./release-edit-latency-run.json)，完整报告见 `artifacts/release-edit-latency.json`。
- `node scripts/verify/checks/prototype-css-drift.mjs`：退出码 0，六个生成样式与原型一致。
- `node scripts/verify/checks/task-12.4.mjs --static-only`：退出码 0，双主题、对比度、歌词层级、焦点与减少动画检查通过。
- `node scripts/verify/checks/theme-docs.mjs`：退出码 0，89 个定义路径、25 条可执行命令及本任务 JSON 不变量通过。
- `pnpm exec openspec validate modernize-desktop-ui-and-themes --strict`：退出码 0，change valid。

## 2. 确定性工作负载与观察边界

- 专用 seed `lyric-performance`：240 个定时行，每行间隔 4 秒，末行起点 956 秒，歌曲 duration=960 秒，因此 duration 与末行结束一致。
- 当前行 index=120，位于 480–484 秒。长句包含 6 段 CJK、Latin、`Café` 组合音标、家庭 ZWJ emoji 和国旗 emoji：**303 graphemes、357 code points、393 UTF-16 code units**；其中 90 个 CJK code points、120 个 Latin letters、12 个 combining marks、24 个多 code-point graphemes。
- 打开沉浸并 seek 到中间行，等待几何稳定；先进入/退出专注验证 React 探针，再等待 240ms 行级过渡结束。
- 测量窗口在暂停的权威锚点上，以每个 `requestAnimationFrame` 一次 `invoke("seek")` 发布 **240 个不同位置**，范围 480.3–483.75 秒，始终属于同一行。暂停锚点使每次 snapshot 同步经过真实 handler 和 `LyricFillController`，没有将连续调用合并为一次 DOM 写入。
- publish handler 计时包住真实 `player://snapshot` emit 及同步 listener。MutationObserver 观察 `.lyrics` 全部子树；transition/animation 与 active `getAnimations()` 检查也以歌词子树为边界。封面 square/vinyl 的 transform/opacity/record-spin 不属于歌词位置帧判定；跨行 240ms 行级过渡单独作为正对照记录。
- PerformanceObserver long task 观察区间为页面相对时间 **2871.700–6889.100ms**（约 4017.400ms）；rAF 样本包含 240 个真实帧间隔。

## 3. 真实性能数值

| 指标                     | count |      p50 |      p95 |      p99 |      max |       mean |
| ------------------------ | ----: | -------: | -------: | -------: | -------: | ---------: |
| snapshot publish handler |   240 |  0.200ms |  0.300ms |  0.300ms |  0.500ms |    0.156ms |
| rAF frame delta          |   240 | 16.700ms | 16.800ms | 16.800ms | 16.800ms |   16.666ms |
| long tasks               |     0 |        — |        — |        — |      0ms | 0ms 总时长 |

240 次发布全部改变当前行填色，得到 240 个不同 fill signature，实际执行 **506 次**当前 grapheme `--lyric-fill` 写入；MutationObserver 同步确认字符 style mutation，`transitionrun` 记录 506 次合法 `--lyric-fill` 过渡。写入去重仍生效，未对每个字符做无变化写入。

## 4. React、DOM/CSS 与清理断言

### React

- 探针在 ReactDOM 评估前通过仅 E2E 的 classic script 安装；ReactDOM renderer 注入数=1。
- 已知 UI 正对照：进入专注 root commit +4，退出专注再 +4。
- 测量窗口真实 `rootCommits=240`，进度控件也观察到 240 个不同 value。来源是完整 seek snapshot 更新 `playerStore.position/publishedAt`，常驻进度控件的 `usePlaybackProgress → usePlayerPosition` 产生这些 commit。
- 直接检查每次 committed fiber 的 React `PerformedWork` 标志：`ordinaryLyricRowRenders=0`、当前行 render=0、全部 LyricLine render=0。该数值是 fiber 直接计数，不从 rootCommits 推导。
- 跨行正对照：root commit +2，LyricLine render=8（普通行 7、新当前行 1）；字符 spans 移到 index=121，旧 index=120 恢复完整文本且 `.lyric-char`=0。跨行观察到合法的 `font-size`、`font-weight`、`color` transition。

### DOM/CSS

| 断言                                                                                                | 实测                                                                                 |
| --------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------ |
| 整个文档歌词行 / 展开行                                                                             | 240 / 仅 index=120；测量前后一致                                                     |
| 当前行字符                                                                                          | 303 个 grapheme spans                                                                |
| 239 个普通行                                                                                        | 整行单一文本节点；`.lyric-char`=0；文本 mismatch=0                                   |
| 普通行 attribute/style/子树 mutation                                                                | 0                                                                                    |
| 当前行结构或非 fill mutation                                                                        | 0                                                                                    |
| 非 `--lyric-fill` style 写入 / 非 fill 样式漂移                                                     | 0 / 0                                                                                |
| font-size/font-weight/height/layout spacing/filter/blur/backdrop-filter 位置帧 transition/animation | 0                                                                                    |
| 同一行自动 `scrollTop` 写入                                                                         | 0；起止 scrollTop 完全一致                                                           |
| 当前行 / lyric viewport 最大几何差                                                                  | 0px / 0px                                                                            |
| 减少动画                                                                                            | 同一行 seek 后目标 grapheme inline=`50.00%`、computed=`50%`，行/字符 transition=`0s` |

场景结束后 MutationObserver、PerformanceObserver 和事件监听均断开；MockBridge `emit`、`CSSStyleDeclaration`、`scrollTop` 已恢复。React hook 与性能 API 全局已删除，CDP 媒体模拟恢复后实际确认 reduce 不再匹配。生产 `LyricLine`、正式 main 入口和生产逐帧路径没有测试计数器。

完整 27 条断言和原始 240 个 publish/rAF 样本保存在 JSON；`passed:true`。

## 5. 与迁移前基线的可比项和缺口

任务 1.2 的 [`pre-migration-baseline.md`](./pre-migration-baseline.md) 记录 73 个前端测试文件/697 tests、17 条 E2E 断言、E2E 25s；当时没有长歌词帧时间、publish handler、rAF、React fiber、DOM mutation、long task 或几何指标，也没有运行 `pnpm verify:perf`。因此不能给出迁移前歌词帧率/p95 或上述指标的 delta。本次完整 E2E 为 25 条 `ok:` 输出，新增场景扩大了覆盖面，E2E 总耗时变化不构成同工作负载的性能比较。

### 既有 release-edit 报告与本次同机运行

下表的 before 是任务 7.4 开始前工作区已有的 `artifacts/release-edit-latency.json`（`passed:false`），current 是本次同机原样运行后的报告（`passed:true`）。**before 不是任务 1.2 的迁移前测量**；这里只比较两份真实报告的 command p95 字段。单位均为 ms，delta=current−before。

| 曲库 | operation            | before p95 | current p95 |       delta |
| ---: | -------------------- | ---------: | ----------: | ----------: |
|   1k | favorite             |  34.459292 |   26.398917 |   -8.060375 |
|   1k | create_playlist      |  37.930958 |   40.724875 |   +2.793917 |
|   1k | add_to_playlist      |  80.209208 |   33.827042 |  -46.382166 |
|   1k | remove_from_playlist | 108.397625 |   34.696042 |  -73.701583 |
|  10k | favorite             |  38.363333 |   38.043084 |   -0.320249 |
|  10k | create_playlist      | 148.580000 |   38.717000 | -109.863000 |
|  10k | add_to_playlist      | 143.002958 |   39.945250 | -103.057708 |
|  10k | remove_from_playlist | 108.653125 |   43.189417 |  -65.463708 |

既有报告的失败字段为 1k add/remove、10k create/add/remove；本次这五项均低于 50ms，全部八项通过同一门槛。1k create 的 p95 上升 2.793917ms，仍为 40.724875ms。此门禁是 Rust 本地编辑延迟证据，与歌词浏览器验收分别陈述，未调整门槛、样本、operations 或 release 模式。

## 6. 验收边界

本证据仅覆盖上述 macOS/headless Chromium 工作负载及 release-edit 门禁，没有执行 Windows/Linux 原生验收，也不代表三平台桌面构建验收完成。强制颜色与双主题完整视觉矩阵留给对应后续任务；减少动画的真实浏览器填色断言已在本场景执行。
