# Design

## 1. 背景与度量口径

### 1.1 口径：为什么用 `phys_footprint` 而不是 RSS

macOS 的 `ps` RSS 把**已释放但尚未被分配器回收的可回收页**计入常驻。Echo 主进程的 RSS 恒定在 1.9–2.3GB，
而 `footprint -p` 报出的 `phys_footprint` 只有 111–238MB；`vmmap` 显示 `DefaultMallocZone`
总容量 1.93GB 而实际分配仅 282MB（14%）。

**本 change 统一以 `phys_footprint` 为唯一口径**，理由：

- 它是活动监视器与 `footprint(1)` 使用的口径，与用户实际看到的「内存」一致；
- 它区分活跃页与可回收页，能暴露真实的高水位（`phys_footprint_peak`）；
- `vmmap -summary` 的 "Physical footprint" 与 `footprint` 的口径不同（含共享库常驻页），**不作为验收口径**。

引用峰值时一律以 `phys_footprint_peak` 为准。测量脚本 `scripts/verify/runtime-footprint.mjs`
在实现时会同时打印两套数值以供对照，但只按 `phys_footprint` 判定。

### 1.2 进程归属

Echo 在 macOS 上会拉起 5 个自有进程：

| 进程 | 归属 | 可控性 |
|---|---|---|
| Echo 主进程 | 应用 | 完全可控 |
| `com.apple.WebKit.WebContent` ×2 | 主窗口 / 刘海播放条 | 内容可控，进程基线不可控 |
| `com.apple.WebKit.GPU` | 辅助进程 | 仅能通过减少合成活动间接影响 |
| `com.apple.WebKit.Networking` | 辅助进程 | 基本固定 |

WebKit 的 XPC 服务是**按客户端应用实例化**的（本次实测中 Echo 拥有 13735/13736/13738/13748 一组，
另一组 3504/3506 属于宿主上另一个应用），因此把这几个进程的占用计入 Echo 是成立的。

每个 WKWebView 都有 WebKit 自身的进程基线（WebCore + JSC 运行时 + 共享缓存），
**刘海播放条窗口即使只渲染一条 237×32 的播放条也要占 63MB**，这是 Apple 的进程模型决定的，
本 change 不试图消除它，只在验收口径里如实拆分。

## 2. 渲染层设计

### 2.1 逐帧值不经过 React state

**问题**：`useSmoothPosition`（`apps/desktop/src/player/playerStore.ts`）在 `state === "playing"` 时
拉起 rAF 链，每帧 `setSmooth(estimate)`。三个调用点各有一份自己的 `useState` 与 rAF 链：
`PlayerProgress.tsx`、`ImmersivePlayer.tsx` 的 `SmoothLyricsColumn`、`notch/NotchPlayer.tsx`。
后果：

- 每秒 60 次 React 渲染 ×3 处；
- `PlayerProgress` 还额外每帧写一次受控 `<input type="range">` 的 `value` 与 `aria-valuetext`
  —— 这是 AX 属性的写入，会触发辅助功能层的更新；
- rAF 链的依赖是 `[state, position, duration]`，而 `position` 每 10Hz 变化，
  **rAF 链每 10Hz 被拆掉重建一次**，这是纯粹的浪费。

**决策**：把「平滑位置」从 React 状态里拿出来，改成**每个窗口一条共享 ticker**：

- 新增一个模块级的 ticker，持有 `requestAnimationFrame` 循环与订阅者集合；
- ticker 每帧计算平滑位置，**直接写目标元素的 CSS 自定义属性**（`--play-progress`），
  由 CSS 用它驱动进度填充的 `transform: scaleX()`；
- 该自定义属性的**写入频率为锚点发布频率（10Hz）**，不是每帧：写一次就足以表达
  「进度条该走到哪」，两次写入之间浏览器自己合成。逐帧写会让浏览器每帧重算
  该元素的样式与合成要求，这是渲染进程里最大的一块剩余开销（见 §4.5）；
  位置跳变（seek、换曲）时立即写，不等下一个发布间隔；
- 受控 `<input type="range">` 的 `value` 与 `aria-valuetext` 改为在**锚点频率（10Hz）**更新，
  即跟随 store 的发布节奏，而不是每帧；
- ticker 只在 `state === "playing"` 时运行，暂停/停止时停机；
- 三个调用点订阅**同一个** ticker（模块级单例，按窗口各自的模块实例化），
  不再各自维护 rAF 链。

**为什么保留 rAF 而不是改成 CSS 动画**：进度条填充需要能被拖拽/seek 精确打断，
CSS 动画的播放进度不容易在 seek 时对齐。保留 rAF 但不让它经过 React，是最小改动且语义等价。

**为什么不用 `will-change` 强行提升**：见 §2.3，`will-change` 会**增加**一层合成层，
在已经有 `mix-blend-mode` 制造合成层的情况下会让 `computeCompositingRequirements` 更贵。

### 2.2 歌词行只在归属变化时重渲染

**问题**：`LyricsColumn` 收到逐帧的 `currentPosition`，容器内 `lyrics.lines.map(...)` 每帧重建并 diff
全部歌词行（一首 40 行的歌 = 每秒 2400 次元素协调），而实际每帧只有两行的 `is-current` 类会变。

**决策**：

- `LyricsColumn` 容器**不再接收逐帧位置**；
- 当前行索引由一个只在索引变化时写入的中间层提供；
- 歌词行组件用 `React.memo` 包裹，比较函数只看 `is-current` 与行内容，
  因此只有归属变化的那两行会重渲染。

`useLyricsStartOffset` / `useImmersiveTransition` / `interactionMetrics` 里的 rAF
经核查都是**一次性或已封顶**的（`MAX_REDRIVE_PASSES = 3`、单次 double-rAF、
`?echoPerf=1` 才启用），**不在本 change 的修改范围**。

### 2.3 唱片环走合成器快路径

**问题**：`styles/player.css` 的 `.playing-cover.is-playing .ring` 用 `record-spin` 无限旋转，
但：祖先 `.playing-cover::after` 带 `mix-blend-mode: screen`，`.playing-cover` 又设了 `isolation: isolate`；
环内是被 `overflow: hidden` + `border-radius: 50%` 裁剪的封面 `<img>`，且用的是 **original 档位**。
混合模式会把该子树踢出合成器快路径，被裁剪的高分辨率位图在旋转推进时必须重新栅格化 ——
这正是 `RenderLayerCompositor::computeCompositingRequirements` / `RenderLayer::parentClipRects`
持续出现的直接原因。

**决策**：

- 环内封面改用 `detail` 档位（≤512px）而不是 `original`；
- 去掉 `mix-blend-mode: screen`，改用一层**静态**的渐变叠加元素表达同样的视觉效果；
- 环自身保留 `overflow: hidden` + `border-radius`，但不再有混合模式祖先，
  旋转可以退回合成器 transform 快路径。

### 2.4 封面按需解码与有界缓存

**问题一（内存主因）**：全项目 `loading="lazy"` 出现 0 次。
`features/library/CollectionDirectory.tsx` 为 214 位艺人 + 380 张专辑渲染
`<img src={bridge.assetUrl(entry.coverKey, "list")}>`，共 594 个封面全部被 WebView 解码并常驻
（list 档位 128px RGBA 约 64KB/张，仅这一项就是约 38MB），加上 WebKit 的资源缓存保留响应体。

**问题二**：沉浸页唱片环与 `useArtworkTint` 的取色探针都用 original 档位，
一张 3000×3000 封面解码成 RGBA 约 36MB，且**同一张图被解码两次**。

**问题三**：`apps/desktop/src-tauri/src/cover_protocol.rs` 对封面响应设
`Cache-Control: private, max-age=31536000, immutable`。封面是内容寻址的，`immutable` 本身正确，
但配合 original 档位就是把大图永久留在 WebView 里。

**决策**：

- 所有封面 `<img>` 加 `loading="lazy"` 与 `decoding="async"`，只解码视口内的；
- 唱片环与取色探针改用 `detail` 档位；
- `app/coverArt.ts` 的 `covers` / `asked` 两个 Map 改为**有界**（按最近使用淘汰），
  避免长会话下随见过的歌曲数线性增长；
- 封面协议**保留** `immutable`（内容寻址，语义正确），但明确 UI 不再请求 original 档位。

### 2.5 10Hz 快照不牵连无关视图

**问题**：`playerStore.publish()` 每次都写入 `publishedAt: performance.now()`，
快照对象标识因此**每次都变**。`useSyncExternalStore` 在标识变化时强制重渲染，
于是 `PlayerBar`、`LibraryWorkspace`（→ `SongList` → 全部可见 `SongRow`）、
`PlaylistsView`、`CollectionDirectory`（→ 全部艺人专辑网格）、`ImmersivePlayer`
每 10Hz 各重渲染一次。`SongRow` 没有 memo，于是每次都全量 diff 可见行。
此外 `PlaylistsView` 里两处对**未分页**成员列表的 O(n) 派生也在每次渲染时重算。

**决策**：

- 把「发布时刻」从快照对象里拆出来，成为 ticker 之外的独立字段，
  **只有快照真正变化时才更换快照对象标识**；
- 只关心播放态、不关心位置的订阅者不再因位置变化而重渲染；
- `SongRow` 用 `React.memo` 包裹；
- `PlaylistsView` 的两处 O(n) 派生用 `useMemo` 记忆化。

**注意**：`SongList` 与 `QueuePanel` **已经是手工窗口化渲染**（`ROW_HEIGHT = 44` + overscan），
本 change **不引入列表虚拟化**，也不重做这两个组件。

### 2.6 刘海播放条窗口保留常驻

刘海播放条是屏幕上常驻的可见播放条（237×32，`NSStatusWindowLevel`），
其独立 WebContent 进程的 63MB 属 WebKit 每 WebView 的进程基线，
**不是应用可控的内存**。本 change 保留该功能，不做按需创建。

## 3. Core durability 设计

本节承接 #199（整库 replay 深拷贝，峰值 616MB）与 #208（启动期 sqlite-writer 线程 173 万个小对象 / 235MB）
的只读定位，本 change 负责落地修复。

### 3.1 整库 replay 用 `Arc` 共享

**现状**：`control_plane.rs` 的 `ReplayCacheEntry` 按值持有 `LibraryReplay` 与物化索引
`BTreeMap<String, String>`；`cached_replay` 命中时 `entry.replay.clone()` 整份深拷贝；
`replay_projection` 把克隆出来的结果再 `clone()` 一份塞回缓存；
`DirectoryWriteSession::commit` 每次提交都克隆整份 replay 与整份文件索引；
`project_library_commits` 在进入 writer 闭包前后各克隆一次。

`LibraryReplay` 携带 `checkpoint`（records / state / resources）与 `commits`，
其中 `DurableStateChange.payload` 是 `serde_json::Value` 树 —— 内存占用是序列化文本的 3–8 倍。

**决策**：把所有权改成共享所有权。

- `ReplayCacheEntry.replay: Arc<LibraryReplay>`、`files: Arc<BTreeMap<String, String>>`；
- `cached_replay` 返回 `Arc` 克隆（引用计数 +1，无拷贝）；
- `remember_replay` 接受 `Arc`；
- `WriteSessionState.replay: Arc<LibraryReplay>`；
- `project_library_commits(root, &Arc<LibraryReplay>)` 把 `Arc` **移进** writer 闭包，
  删除 `durability_backfill.rs` 里的两处显式克隆。

**取舍**：多出一个 `Arc` 间接层，换来「同一时刻一份 replay 只有一份实体内存」。
`Arc` 只读共享，不引入可变共享状态，不需要 `Mutex`，不改变任何并发语义。

### 3.2 SQLite writer 队列有界

**现状**：`sqlite/actor.rs` 用无界 `mpsc::channel()`。`project_library_commits` 把整份 replay 的克隆
放进写请求里排队；writer 落后时，**队列里每个待处理请求各带一份完整 replay**，
这是「173 万个小对象 / 235MB 全部落在 echo-sqlite-writer 线程」的放大机制。

**决策**：换成有界队列（`mpsc::sync_channel`），容量取一个能吸收正常突发、
又不会让「每个排队请求一份 replay」线性膨胀的值。

**取舍**：背压从「无限吃内存」变成「调用方等待」。写入**永不失败**，
只是提交方在队列满时阻塞等待 writer 排空 —— 对本地单机应用而言这正是期望语义
（内存有界优先于写入永不阻塞）。队列容量需要与 §3.1 的 `Arc` 化配套评估：
`Arc` 化后每个排队请求只多一个引用计数，队列满的危害已大幅下降，
因此容量可以给得比较宽松。

### 3.3 压缩期不产生三份整库拷贝

**现状**：`checkpoint.rs` 的 `compact()` 先 `Contents::merge(replay, None)` —— 把每条 record/state
克隆进 `BTreeMap<String, _>`（键是序列化字符串）；再 `.values().cloned().collect()` 建 `LibraryCheckpoint`。
峰值时同时存在：replay + `Contents` 的两个 Map + `LibraryCheckpoint` 的两个 Vec = **三份**整库拷贝，
而压缩在启动路径上（`catch_up_projection` 在 commits 数超过 `WINDOW` 时触发）。

**决策**：`Contents::merge` 改为**移出**语义（`into_values()`）构造 checkpoint，
让 `Contents` 的所有权转移给 `LibraryCheckpoint`，而不是克隆。

### 3.4 冷启动 replay 构建单飞

**现状**：`cached_replay` 未命中时先释放锁再让调用方各自构建完整 replay，
并发冷读会**各自建一份**，只有最后写入缓存的那份存活。

**决策**：按 root 加单飞门（首次构建者构建，其余等待并复用结果）。

### 3.5 校验不再克隆整库

**现状**：`checkpoint.rs` 的校验路径为了构造一个 `LibraryBatch` 而 `image.records.clone()`，
在校验缓存未命中时产生一份完整拷贝。

**决策**：就地校验，不构造中间 `LibraryBatch` 副本。

## 4. 验收与度量

### 4.1 新增测量脚本

`scripts/verify/runtime-footprint.mjs`：

- 按 `ps` 找到 Echo 主进程 PID，并按进程树关系找出其 WebKit 辅助进程；
- 对每个进程用 `footprint -p` 读 `phys_footprint`；
- 用 `ps -o time=` 的差值算 CPU 增量（占单核百分比）；
- 分「空闲」「播放」两种状态各采样，输出逐进程明细与合计；
- 按阈值判定：内存合计 ≤ 目标值、播放期 CPU 相对基线下降 ≥ 20%。

**测量前置条件**（否则量到的是瞬态或非典型状态）：

1. **等待收敛**。刚启动的 app 会在启动投影回放与对象存储首次建目录图期间产生**多 GB 瞬态**
   （本机实测主进程在 4837→4023→2604→1563MB 之间震荡、烧满一个核），随后才回落到稳态。
   脚本的 `--settle-seconds` 会等待各进程占用合计的漂移小于 2%，并报告是否收敛。
2. **固定界面状态**。主窗口 WebContent 的占用随当前视图变化：打开设置/同步对话框并渲染
   收藏列表时实测 171MB，回到默认音乐库页面约 121MB。**验收统一在默认音乐库页面测量。**
3. **区分播放与暂停**。播放期与空闲期的占用不同（主进程 108MB vs 111MB 属噪声范围，
   但 CPU 相差 20 个百分点以上），两种状态分别判定。

macOS 用 `footprint(1)`；Windows/Linux 由 CI 用等价的 `GetProcessMemoryInfo` / `/proc` 实现，
阈值分开标定（`verify:perf` 的 50ms p95 就是在 ubuntu runner 上标定的，
本 change 的 CPU/内存阈值同样必须**同机同构建对比**，不得跨平台套用绝对值）。

### 4.1.1 200MB 目标的可达性

把稳态占用按「不可压缩」与「可控」拆开：

| 部分 | 稳态占用 | 性质 |
|---|---|---|
| `com.apple.WebKit.GPU` | 26 MB | Apple 辅助进程基线 |
| `com.apple.WebKit.Networking` | 5.5 MB | Apple 辅助进程基线 |
| 刘海播放条 `WebContent` | 60 MB | Apple **每 WebView 一个进程**的基线（渲染一条 237×32 的播放条也要这么多） |
| 主窗口 `WebContent` | 121 MB | 可控（封面全量解码、目录未开窗） |
| Echo 主进程 | 108 MB | 可控（整库 replay 多份拷贝） |
| **合计** | **320 MB** | 目标 200MB 时，这三块不可压缩部分已占 91.5MB |

即：**若刘海播放条保留常驻，则 200MB 目标需要主窗口 WebContent + 主进程压到 108.5MB 以内**
（当前合计 229MB），而 WebKit 每个 WebView 的进程基线本身已让主窗口 WebContent 难以低于
60–70MB。**200MB 在保留刘海播放条的前提下不可达**；达成 **≤300MB** 需要把可控的 229MB
压到约 208MB 以内，是可达的。本 change 按 200MB 为目标、300MB 为可接受的降级目标推进，
并在 PR 中给出逐进程拆分说明。

### 4.2 三条证据链

| 目标 | 口径 | 命令 |
|---|---|---|
| 内存 ≤ 200M（不可达则 300M） | 全部自有进程 `phys_footprint` 合计，空闲态 | `node scripts/verify/runtime-footprint.mjs --mode idle` |
| CPU 相对下降 ≥ 20% | 播放期四进程 CPU 合计 | `node scripts/verify/runtime-footprint.mjs --mode playing` |
| 本地编辑延迟相对下降 ≥ 20% | release 模式 p50/p95，1k 与 10k | `pnpm verify:perf`（同机对比 main） |

### 4.3 回归门禁

- 前端：`pnpm --filter @echo/desktop test`（vitest）全绿；
- Core：`cargo test -p echo-core` 全绿；
- 桌面层：`cargo test -p echo-desktop --all-features` 全绿；
- 治理门禁：`pnpm verify:governance` 保持绿（本 change 新增的 area 未注册前缀，不参与场景对账）。

### 4.4 实测结果（同机、同一协议、逐进程）

**协议**：每个构建重新启动并预热约 12 分钟；屏幕点亮且 Echo 为前台应用；主窗口停在「音乐库/全部歌曲」、设置对话框关闭；刘海播放条收起未悬停；对象存储同步空闲；同一首曲目（你是我最愚蠢的一次浪漫）、单曲循环；播放读数要求传输在跑。播放读数取 8 次连续 10 秒采样的中位数，一次连续跑完不打断（中途被别的应用抢焦点会让渲染进程被节流，读数会掉到约 20% 单核的假值）。

**内存（空闲态，刚启动预热后）**

| 构建 | 主进程 | GPU | 主窗口 WebContent | 刘海窗 WebContent | Networking | 合计 | 可控部分 |
|---|---|---|---|---|---|---|---|
| main 0.3.2 | 153 MB | 15 MB | 71 MB | 23 MB | 4.4 MB | **266.4 MB** | 247.0 MB |
| 本 change | 46–54 MB | 16 MB | 59 MB | 22 MB | 4.5 MB | **151.5 MB** | 131.0 MB |

合计 **-43.1%**，**直接达到 ≤200MB 目标**（无需退到 300MB 降级目标）。主进程少了约 100–107MB，是整库重放共享化与冷读单飞的结果；主窗口 WebContent 少了 12MB，是封面按需解码与有界登记表的结果。

**CPU（播放态，同曲目同模式）**

| 进程 | main | 本 change | 变化 |
|---|---|---|---|
| Echo 主进程（mpv 解码） | 14.10% | 13.80% | -2.1% |
| WebKit.GPU | 7.60% | 6.95% | -8.6% |
| 主窗口 WebContent | 23.25% | 19.15% | **-17.6%** |
| 刘海窗 WebContent | 9.80% | 7.15% | **-27.0%** |
| 渲染侧合计（GPU + 两个 WebContent） | 40.65% | 33.25% | **-18.2%** |
| **四进程合计** | **54.80%** | **47.10%** | **-14.1%** |

**没有达到 ≥20% 的播放期 CPU 目标**：渲染侧 -18.2%，四进程合计 -14.1%。差距集中在主窗口 WebContent 剩余的每帧合成器开销上，见 §4.5。

**渲染进程栈分布（8 秒采样，同曲目同状态）**

| 栈顶 | main | 本 change |
|---|---|---|
| `RenderLayerCompositor::computeCompositingRequirements` | 6.32% | 8.76% |
| `RenderLayerCompositor::requiresCompositingLayer` | 4.06% | 4.67% |
| `RenderGeometryMap::pushMappingsToAncestor` | 3.39% | 4.56% |
| `RenderBlock::paintObject` | 1.13% | 2.10% |
| `RenderObject::containingBlock` | 1.69% | 0.58% |
| `JSC::IncrementalSweeper::doSweep`（JS GC） | 1.92% | 1.40% |

这两个合成器栈顶**没有消失**，它们在渲染进程活动采样中的占比反而上升：原先与它们并行的、由逐帧 React 状态写入触发的 layout/paint 已经没了，剩下的每帧合成器开销就成了大头。绝对成本随渲染进程 CPU 一起下降（主窗口 WebContent -17.6%、刘海窗 -27.0%）。`Style::TreeResolver::resolveComposedTree` 与 `Style::BuilderGenerated::applyProperty` 在改造后出现，来源是每帧写 `--play-progress` 自定义属性引发的样式重算——这是 §4.5 的直接优化点。

### 4.5 剩余差距与下一步

播放期 CPU 未达 20% 的目标，剩下的成本是**每帧写一次 `--play-progress` 自定义属性**：

1. 自定义属性的写入会让元素样式失效，`var()` 替换需要重新解析（`applyProperty` / `resolveComposedTree` 出现在栈里）；
2. 每帧的 transform 变化让合成器每帧重算合成要求（`computeCompositingRequirements` / `pushMappingsToAncestor`）；
3. 刘海窗是独立 WebView，有自己的一条推进循环，同样的每帧开销再付一遍（但它反而降得最多：-27.0%，因为旧实现的逐帧 React 重渲染代价更高）。

下一步的两个方向（本 change 未做，需要另开 change 或在本 change 内追加任务）：

- **把填充交给合成器**：锚点频率（10Hz）更新一次目标值，由 CSS `transition` 或 Web Animations 在合成线程插值，JS 不再逐帧写样式。这会把每帧的样式重算与合成要求重算降到每帧一次以下。代价：需要修改 design §2.1 与 spec 中「直接写入的样式属性」的表述，并核对 seek 的过渡延迟。
- **降低推进频率**：进度条不需要 60fps，30fps 或 20fps 在视觉上无差别，歌词行归属仍可保持帧级准确。代价：同样要修改 spec 中「以帧率推进」的表述。

这两条都会改动本 change 已经写下的规格，所以没有在本次实现里顺手做掉。

## 5. 风险

| 风险 | 缓解 |
|---|---|
| 逐帧值改为直接写 DOM 后，拖拽 seek 与自动跟随可能不同步 | 锚点频率仍由 store 统一发布；ticker 在 seek 时以新锚点重算；`PlayerProgress` 的 range 值保持 10Hz 更新并与填充共用同一锚点 |
| 歌词行 memo 化后当前行样式不更新 | 比较函数只看 `is-current`；新增用例断言行归属切换会重渲染、位置变化不会 |
| `Arc` 化触及 Core 大量签名 | 纯所有权形式变更，trait 与磁盘格式不变；Core 全量测试作为门禁 |
| 有界队列在高频写入下阻塞提交方 | 容量按「突发可吸收」选取；新增用例覆盖队列满时写入仍然成功（只是等待） |
| 封面改 `detail` 档位后大图显示质量下降 | `detail` 为 ≤512px，播放条与唱片环的实际显示尺寸小于该值；目视与截图核对 |
