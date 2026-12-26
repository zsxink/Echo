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
**刘海播放条窗口即使只渲染一条 237×32 的播放条也要占 23MB**（同机 `main` 与本分支一致），
这是 Apple 的进程模型决定的，本 change 不试图消除它，只在验收口径里如实拆分。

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
其独立 WebContent 进程的 23MB 属 WebKit 每 WebView 的进程基线，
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

1. **等待收敛**。刚启动的 app 会在启动投影回放期间产生**多 GB 瞬态**
   （本机在对象存储分支上实测主进程在 4837→4023→2604→1563MB 之间震荡、烧满一个核；
   本分支不含对象存储代码，瞬态量级不同但同样需要等待），随后才回落到稳态。
   脚本的 `--settle-seconds` 会等待各进程占用合计的漂移小于 2%，并报告是否收敛。
2. **固定界面状态**。主窗口 WebContent 的占用随当前视图变化：打开设置/同步对话框并渲染
   收藏列表时明显高于回到默认音乐库页面。**验收统一在默认音乐库页面测量。**
3. **区分播放与暂停**。播放期与空闲期的占用相差在噪声范围内，但 CPU 相差 20 个百分点以上，
   两种状态分别判定。

macOS 用 `footprint(1)`；Windows/Linux 由 CI 用等价的 `GetProcessMemoryInfo` / `/proc` 实现，
阈值分开标定（`verify:perf` 的 50ms p95 就是在 ubuntu runner 上标定的，
本 change 的 CPU/内存阈值同样必须**同机同构建对比**，不得跨平台套用绝对值）。

### 4.1.1 200MB 目标的可达性

把稳态占用按「不可压缩」与「可控」拆开（**同机、同一协议**，空闲态、预热 8 分钟后）：

| 部分 | main（071d8087） | 本分支 | 性质 |
|---|---|---|---|
| `com.apple.WebKit.GPU` | 15 MB | 15 MB | Apple 辅助进程基线 |
| `com.apple.WebKit.Networking` | 4.5 MB | 4.5 MB | Apple 辅助进程基线 |
| 刘海播放条 `WebContent` | 23 MB | 23 MB | Apple **每 WebView 一个进程**的基线（渲染一条 237×32 的播放条也要这么多） |
| 主窗口 `WebContent` | 68–69 MB | 67 MB | 可控（封面解码、目录未开窗） |
| Echo 主进程 | 49–51 MB | 43 MB | 可控（整库 replay 多份拷贝） |
| **合计** | **154.5–160.5 MB** | **152.5 MB** | |

**≤200MB 在保留刘海播放条的前提下是可达的**：WebKit 三块辅助进程合计约 42.5MB 是不可压缩的，
可控部分（主窗口 WebContent + 主进程）在 main 上是 117–120MB、本分支是 110MB，
离 200MB 还有约 40MB 余量。

> **口径更正（2026-12-27）**：本节最初写作「合计 320MB、200MB 不可达」，那组读数取自
> **对象存储分支** `baf06fcc` 的实例（刘海条 WebContent 60MB、主窗口 121MB、主进程 108MB），
> 既不是 `main`，也不是与本分支同机同协议的 A/B，因此**不能用来判断 200MB 是否可达**，
> 该结论作废。权威读数见 §4.4 的 A/B/A/B。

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

### 4.4 实测结果（同机、同一协议、A/B/A/B 交替）

**基线是 `main`（071d8087）**。对象存储分支（`baf06fcc`）与本分支都从 `071d8087` 分出，
本分支不含对象存储代码——拿那个构建当基线，等于把它自己的对象存储开销算到本分支头上。

**协议**：每个构建重新启动并预热 8 分钟；屏幕点亮（`caffeinate -di`）且 **Echo 是前台应用**
（不是前台时 WebKit 会节流 rAF，同一个构建读到约 30% 而不是约 63%，这种读数不是播放读数）；
主窗口停在「音乐库/全部歌曲」、设置对话框关闭；刘海播放条收起未悬停；对象存储同步空闲；
同一首曲目（你是我最愚蠢的一次浪漫）、单曲循环；播放读数要求传输在跑；播放读数取
8 次连续 10 秒采样，一次连续跑完不打断。四个段交替进行（main → 本分支 → main → 本分支）。

**内存（空闲态，8 分钟预热后）**

| 构建 | 主进程 | GPU | 主窗口 WebContent | 刘海窗 WebContent | Networking | 合计 | 可控部分 |
|---|---|---|---|---|---|---|---|
| main（两轮） | 49 / 51 MB | 15 MB | 69 / 68 MB | 23 MB | 4.5 MB | **160.5 / 154.5 MB** | 141.0 / 135.0 MB |
| 本分支（两轮） | 43 MB | 15 MB | 67 MB | 23 MB | 4.5 MB | **152.5 / 152.5 MB** | 133.0 / 133.0 MB |

合计 **-3.2%**（main 两轮中位 157.5MB → 本分支 152.5MB）。**≤200MB 的目标 main 本身已经
满足**，本 change 再压下约 5MB：主进程 49MB → 43MB（整库重放共享化与冷读单飞），
主窗口 WebContent 69MB → 67MB（封面按需解码与有界登记表）。

> issue #209 里记的 374MB 与 266.4MB 是在**对象存储分支**上测的（且 374MB 那次同步轮次正在跑），
> 与 `main` 的读数不是同一口径，不能直接比较。

**CPU（播放态，8 次连续 10 秒采样）**

| 段 | 原始样本（% 单核） | 中位数 |
|---|---|---|
| main-1 | 63.20, 62.90, 62.90, 63.10, 62.70, 63.10, 62.80, 62.50 | 62.90% |
| main-2 | 58.90, 62.00, 59.40, 61.30, 60.50, 60.10, 60.00, 59.80 | 60.10% |
| 本分支-1 | 34.20, 33.20, 33.30, 32.60, 33.70, 33.20, 32.00, 33.30 | 33.30% |
| 本分支-2 | 34.40, 34.30, 34.20, 33.20, 34.00, 34.50, 34.00, 33.10 | 34.20% |

两轮方向一致，合计 **-45.1%**（main 两段中位 61.5% → 本分支 33.75%），**超过 ≥20% 的目标**。

逐进程（两段中位数）：

| 进程 | main | 本分支 | 变化 |
|---|---|---|---|
| Echo 主进程（mpv 解码） | 16.4–16.8% | 14.1% | -16% |
| WebKit.GPU | 6.9–8.9% | 2.5–2.6% | **-66%** |
| 主窗口 WebContent | 22.1–22.6% | 9.0–9.7% | **-58%** |
| 刘海窗 WebContent | 13.9–14.3% | 6.9–7.4% | **-50%** |
| **合计** | **58.9–63.2%** | **32.0–34.5%** | **-45%** |

**成本来自哪里**：改造前主窗口 WebContent 的 23% 里，逐帧 React 渲染（RF-01/02/03）与
逐帧写 `--play-progress` 引发的样式重算各占一半——改造后（但仍是逐帧写样式）的中间读数是
19.0%，把样式写入降到锚点频率（RF-10）后降到 9.7%。合成器侧的 GPU 进程同步从 7–9% 降到
2.5%：主线程不再每帧改样式，合成器就没有每帧的重算与重栅格化。

### 4.5 剩余差距与下一步

**本地编辑延迟只改善了 1.4%–8.7%，没有达到 ≥20% 的目标**（逐项数据见 tasks 11.5）。
分解来看：走后台投影的三个操作，后台投影本身快了 5.5%–10%，但**提交路径
（`directory_commit`）的 p50 慢了 3.0%–6.4%**；两者相抵后操作级只剩 1.4%–4.5% 的改善。
走前台投影的 favorite 没有这个抵消，p50 改善 8.7%。

对提交路径做了分段计时（每个构建各跑两轮，10k 规模、100 样本/操作）：

| 提交阶段 | main | 本分支 |
|---|---|---|
| 预检（容量预检 + 摘要 + 前置条件） | 预检阶段的 p75 是 29.41 / 29.42 ms | 31.66 / 31.89 ms |
| 发布（journal 落盘 + fsync） | 16.86 / 17.30 ms | 17.26 / 17.43 ms |
| 收尾（track / materialize / 压缩） | p50 0.01 ms | p50 0.01 ms |
| 缓存刷新（`remember_replay`） | 1.69 ms | **0.08 ms**（共享引用代替深拷贝） |

预检阶段是唯一的差距来源。进一步拆到 `checkpoint::preflight_capacity` 内部，
两个构建处理的数据**完全相同**（10,098 条 record、10,097 个物化文件），
四个子步骤却一致地慢 10%–20%（merge 4.34→5.03ms、encode 6.12→7.17ms、
snapshot 预检 8.51→9.59ms、物化索引克隆 0.335→0.48ms），且换执行顺序后结论不变
（`main` 跑在第二位时仍更快）。**这是同一段代码在相同数据上的常数级差异，而不是多做了工作**：
本 change 对该函数的改动只有 `Arc` 解引用，以及去掉 `checkpoint::load` / `compact` 里
一次整库拷贝（这两处都只会让它更快）。因此该差异无法归因到本 change 的算法改动，
按「未解释的常数级回归」记录，需要在后续 change 里继续定位（怀疑是堆布局/分配器状态差异）。

**根因已定位到两处按整库规模增长的检查**，它们是这条路径上真正该改的地方：

1. `crates/echo-core/src/infrastructure/filesystem/durability/transaction.rs:61` 的
   `checkpoint::preflight_capacity`——为了做一次 128MiB 容量预检，每次提交都克隆整库
   record、把整库序列化两遍、再克隆并序列化整库物化索引（`checkpoint.rs:504-526`）。
   这是提交关键路径上唯一的 O(N)，10k 规模实测 12–29ms（随提交链长度增长）；把它改成 O(changed) 需要在
   `Coverage`/`Checkpoint` 里持久化已发布镜像的字节数并 bump 格式版本，
   **涉及磁盘格式变更**，因此不在本 change 内做。
2. `crates/echo-core/src/infrastructure/sqlite/durability_projection/validation.rs:60`
   的后台投影每趟都对**整条提交链**重做 `commit.validate()`（含 seed commit 的 10,000 条
   record），实测 10k 规模后台投影 33.2ms、1k 规模 8.5ms（4 倍增长），而走 suffix 路径的
   前台投影恒定在 2.3–2.6ms。改成只校验水位以上的提交，格式与恢复语义都不变，
   是最便宜的一笔，但属于持久化路径的语义调整，需要单独评审，因此也不在本 change 内做。

另外，`crates/echo-core/src/infrastructure/filesystem/control_plane.rs` 的冷读单飞
（RF-09）只在读路径上（`replay_for_read` → `replay_projection(ReadOnly)`），提交路径走
`take_cached_replay`，不经过也不受益于它——它解决的是并发冷读放大，不是单次编辑延迟。

**对象存储恢复路径**是启动期多 GB 瞬态的最可能来源（`Incremental::open` 的严格
`recover()` 会重读整条 journal 链、逐文件校验哈希，并深拷贝一份整库 `LibraryReplay`）。
本分支不含对象存储代码，该问题需要另开 change；RF-06 的共享化会顺带去掉其中一次整库深拷贝。

## 5. 风险

| 风险 | 缓解 |
|---|---|
| 逐帧值改为直接写 DOM 后，拖拽 seek 与自动跟随可能不同步 | 锚点频率仍由 store 统一发布；ticker 在 seek 时以新锚点重算；`PlayerProgress` 的 range 值保持 10Hz 更新并与填充共用同一锚点 |
| 歌词行 memo 化后当前行样式不更新 | 比较函数只看 `is-current`；新增用例断言行归属切换会重渲染、位置变化不会 |
| `Arc` 化触及 Core 大量签名 | 纯所有权形式变更，trait 与磁盘格式不变；Core 全量测试作为门禁 |
| 有界队列在高频写入下阻塞提交方 | 容量按「突发可吸收」选取；新增用例覆盖队列满时写入仍然成功（只是等待） |
| 封面改 `detail` 档位后大图显示质量下降 | `detail` 为 ≤512px，播放条与唱片环的实际显示尺寸小于该值；目视与截图核对 |
