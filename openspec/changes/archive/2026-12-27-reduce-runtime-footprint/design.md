# Design

## 1. 背景与度量口径

### 1.1 口径：为什么用 `phys_footprint` 而不是 RSS

macOS 的 `ps` RSS 把**已释放但尚未被分配器回收的可回收页**计入常驻。Echo 主进程的 RSS 恒定在 1.9–2.3GB，
而 `footprint -p` 报出的 `phys_footprint` 只有 136–160MB（空闲态）；`vmmap` 显示 `DefaultMallocZone`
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
**刘海播放条窗口即使只渲染一条 237×32 的播放条也要占 22–23MB**（同机 `main` 与本分支一致），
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
其独立 WebContent 进程的 22–23MB 属 WebKit 每 WebView 的进程基线，
**不是应用可控的内存**。本 change 保留该功能，不做按需创建。

## 3. Core durability 设计（**已回退，留作后续 change 的材料**）

本节承接 #199（整库 replay 深拷贝，峰值 616MB）与 #208（启动期 sqlite-writer 线程 173 万个小对象 / 235MB）
的只读定位。原计划在本 change 内落地修复，实现已完成并测量过；
但**对象存储同步（`e4bfee63`，在本 change 开始之后合入 main）改变了结论**，
这一半因此从 PR 中移出，理由与证据见 §3.6。

### 3.1 整库 replay 用 `Arc` 共享（原方案）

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

### 3.2 SQLite writer 队列有界（原方案）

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

### 3.3 压缩期不产生三份整库拷贝（原方案）

**现状**：`checkpoint.rs` 的 `compact()` 先 `Contents::merge(replay, None)` —— 把每条 record/state
克隆进 `BTreeMap<String, _>`（键是序列化字符串）；再 `.values().cloned().collect()` 建 `LibraryCheckpoint`。
峰值时同时存在：replay + `Contents` 的两个 Map + `LibraryCheckpoint` 的两个 Vec = **三份**整库拷贝，
而压缩在启动路径上（`catch_up_projection` 在 commits 数超过 `WINDOW` 时触发）。

**决策**：`Contents::merge` 改为**移出**语义（`into_values()`）构造 checkpoint，
让 `Contents` 的所有权转移给 `LibraryCheckpoint`，而不是克隆。

### 3.4 冷启动 replay 构建单飞（原方案）

**现状**：`cached_replay` 未命中时先释放锁再让调用方各自构建完整 replay，
并发冷读会**各自建一份**，只有最后写入缓存的那份存活。

**决策**：按 root 加单飞门（首次构建者构建，其余等待并复用结果）。

### 3.5 校验不再克隆整库（原方案）

**现状**：`checkpoint.rs` 的校验路径为了构造一个 `LibraryBatch` 而 `image.records.clone()`，
在校验缓存未命中时产生一份完整拷贝。

**决策**：就地校验，不构造中间 `LibraryBatch` 副本。

### 3.6 为什么这一半没有随本 PR 交付

对象存储同步合入 main 之后，重放里多了一份**对象存储的持久状态**：
本机实测 `LibraryCheckpoint.state` 有 **34,686 条 `DurableStateChange`**
（`records` 1,922 条、`resources` 49 条、`commits` 12 条、物化索引 36,704 条），
整库重放的存活内存因此达到 **281 MB**。以 `main`（`e4bfee63`）打包构建为基线、
同机同协议 A/B/A/B 交替测量：

| 构建 | 空闲态总占用 | Rust 主进程 |
|---|---|---|
| main（两轮） | 257.5 / 278.4 MB | 143 / 164 MB |
| 含 Core 改动的本分支（两轮） | 480.4 / 517.4 MB | 368 / 406 MB |

> 上表是「Core 那一半被判定移出时」那一轮 A/B 的读数，与最终交付前的 A/B（main 272.4 / 256.4MB，
> 见 §4.4）不是同一轮测量。两轮之间 `main` 自身相差 14–21MB，落在 §4.4 记录的页级记账波动内 ——
> 这本身也说明：**跨轮次的绝对值不能互相比较，只有同轮同协议的 A/B 才可比。**

**含 Core 改动的一侧比 main 多约 230 MB 常驻内存**，与「这一 change 要压内存」直接冲突。
逐项排查（全部为实测，非推断）：

| 排查项 | 方法 | 结果 |
|---|---|---|
| 是不是 Core 改动造成的 | 把 `crates/` 整体回退到 main、只留渲染层改动后重新打包测量 | Rust 主进程 **137 MB**，与 main 的 140 MB 一致 ⇒ **是 Core 改动造成的** |
| 是不是工作量不同 | 在两个构建里插桩统计启动期的 `chain` / `begin_edit` / `remember_replay` 次数与数据规模 | 完全相同（3 / 2 / 2 次；records 1922、state 34686、resources 49、commits 12、files 36704） |
| 是不是存活堆更大 | `leaks` 直接读两个进程 | 完全相同（281 MB、2,070,996 个节点 / 2,065,245 个节点） |
| 是不是读路径缓存把整库重放钉住了 | 关掉读路径的缓存发布后重新测量 | 仍为 392 MB，**不是** |
| 是不是共享重放本身 | 缓存改为发布一份新拷贝（main 的写法）后重新测量 | 399 MB，**不是** |
| 是不是会话结束时重发布缓存 | 去掉 `DirectoryWriteSession::drop` 的重发布后重新测量 | 390 → 363 MB，只占 27 MB，**不是主因** |

剩下的差异完全落在 malloc 堆的**页级记账**上，而不是存活数据量上：
main 的 `Malloc Small` 是 **105 MB dirty + 1474 MB reclaimable**，
本分支是 **330 MB dirty + 757 MB reclaimable** —— 两者存活数据一样多，
但 main 的那一份落在可回收页里。main 在启动期会**多分配约 500 MB 临时内存**
（它的校验路径要克隆那 34,686 条持久状态），这份额外压力让内核得以回收/压缩
那些页；本分支省掉了这次克隆，于是同样的存活数据留在常驻页里。
两个进程都没有压缩内存（`top` 的 `CMPRS` 均为 0B），所以这更像是
**页回收时机**的差异，而不是「谁需要更多内存」。

**结论**：这一半在合入对象存储之后，**既没有缩小存活堆，也没有带来任何常驻内存收益**
（存活堆由对象存储的持久状态决定，与 `Arc` 共享无关），
却让本分支的常驻占用比 main 高约 230 MB。因此把它从 PR 中移出：
这一 change 只交付渲染层，Core 那一半另开 change 处理，
而真正要解决的是**对象存储持久状态把整库重放撑到 281 MB** 这件事
（那是对象存储功能自己的问题，见 §4.5）。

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

把稳态占用按「不可压缩」与「可控」拆开（**同机、同一协议**，空闲态、预热 8 分钟后，
基线为 `main` = `e4bfee63` 的打包构建）：

| 部分 | main（两轮） | 本分支（两轮） | 性质 |
|---|---|---|---|
| `com.apple.WebKit.GPU` | 15.0 MB | 15.0 MB | Apple 辅助进程基线 |
| `com.apple.WebKit.Networking` | 4.4 MB | 4.4 / 4.5 MB | Apple 辅助进程基线 |
| 刘海播放条 `WebContent` | 22.0 MB | 23.0 MB | Apple **每 WebView 一个进程**的基线（渲染一条 237×32 的播放条也要这么多） |
| 主窗口 `WebContent` | 71.0 MB | 68.0 / 70.0 MB | 可控（封面解码、目录未开窗） |
| Echo 主进程（Rust） | 144.0 / 160.0 MB | 136.0 / 137.0 MB | **整库重放的常驻实体**（见 §4.5） |
| **合计** | **256.4 / 272.4 MB** | **247.4 / 248.5 MB** | |
| 可控部分 | 237.0 / 253.0 MB | 228.0 / 229.0 MB | |

**≤200MB 在当前 `main` 上不可达**（`main` 自身就是 256–272MB），**≤300MB 的降级档成立**
（本分支 247–249MB）。

差口落在 Rust 主进程上，而不是渲染层：Apple 的三个辅助进程
（GPU + Networking + 刘海播放条）合计约 **42.4MB** 是不可压缩的（刘海播放条按用户决定保留常驻），
主窗口 WebContent 还要给封面解码留出空间。要在保留刘海播放条的前提下进到 200MB，
「Rust 主进程 + 主窗口 WebContent」必须压到 **157.6MB** 以内，
当前是 205.5–231.0MB —— 即主进程要从 136–160MB 降到 60MB 量级。
这只能由「不要把持久状态以解析态常驻内存」解决（§4.5），渲染层做不到。

> **口径更正（2026-12-27）**：本节最初写作「合计 320MB、200MB 不可达」，那组读数取自
> **对象存储分支** `baf06fcc` 的实例（刘海条 WebContent 60MB、主窗口 121MB、主进程 108MB），
> 既不是 `main`，也不是与本分支同机同协议的 A/B，因此**不能用来判断 200MB 是否可达**，
> 该结论作废；随后按旧基线 `071d8087` 改写成「200MB 可达」，同样作废 ——
> 对象存储合入 `main` 之后基线已变成 `e4bfee63`。权威读数见 §4.4 的 A/B/A/B。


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

**基线是 `main`（`e4bfee63`）的打包构建。** 本分支的 `crates/` 与它**逐字节一致**
（`git diff origin/main --stat -- crates/` 输出为空），两个构建的差异只在渲染层，
因此这是同一份 Rust 代码在两套前端下的对比。

**协议**：每个构建重新启动并预热 8 分钟；屏幕点亮（`caffeinate -di`）且 **Echo 是前台应用**
（不是前台时 WebKit 会节流 rAF，同一个构建退到后台会读到约 30% 而不是约 63%，这种读数不是播放读数）；
主窗口停在「音乐库/全部歌曲」、设置对话框关闭；刘海播放条收起未悬停；对象存储同步空闲；
同一首曲目（你是我最愚蠢的一次浪漫）、单曲循环；播放读数要求传输在跑；播放读数取
8 次连续 10 秒采样，一次连续跑完不打断。四个段交替进行（main → 本分支 → main → 本分支）。
全部 32 个样本都带 `playing=true transportActive=true audioFileOpen=true`，每段结束都复核
「Echo 仍是前台应用」。

**内存（空闲态，8 分钟预热后，单位 MB）**

| 构建 | Rust 主进程 | GPU | 主窗口 WebContent | 刘海窗 WebContent | Networking | **合计** | 可控部分 |
|---|---|---|---|---|---|---|---|
| main-1 | 160.0 | 15.0 | 71.0 | 22.0 | 4.4 | **272.4** | 253.0 |
| main-2 | 144.0 | 15.0 | 71.0 | 22.0 | 4.4 | **256.4** | 237.0 |
| 本分支-1 | 137.0 | 15.0 | 68.0 | 23.0 | 4.4 | **247.4** | 228.0 |
| 本分支-2 | 136.0 | 15.0 | 70.0 | 23.0 | 4.5 | **248.5** | 229.0 |

合计 **264.4MB（main 两段均值）→ 248.0MB（本分支两段均值）**，相对下降 **6.2%**。

**这 16MB 里只有约 2MB 可以归因于本 change。** Rust 主进程从 152.0MB（两段均值）降到
136.5MB，而两个构建的 `crates/` 逐字节相同、启动工作量相同、存活堆相同 ——
`main` 自己两段就读出了 160.0 与 144.0MB（**同一构建、同一协议，16MB 的波动**）。
这 15.5MB 落在**同一构建的运行间波动**之内，是 malloc 页记账（dirty / reclaimable 分布）
的差异，机制与 §3.6 相同，**不能记作本 change 的收益**。
可归因的部分是主窗口 WebContent **71.0MB → 69.0MB**（封面按需解码 + 限定档位 + 有界登记表），
代价是刘海窗 WebContent 22.0MB → 23.0MB。

**≤200MB 在当前 `main` 上不可达（`main` 自身 256–272MB），≤300MB 的降级档成立（247–249MB）。**

**CPU（播放态，8 次连续 10 秒采样，单位 % 单核）**

| 段 | 原始样本 | 中位数 |
|---|---|---|
| main-1 | 59.10, 61.80, 58.10, 58.20, 58.40, 56.50, 58.60, 58.70 | 58.50% |
| main-2 | 55.80, 63.80, 57.80, 58.40, 57.70, 57.70, 58.70, 58.10 | 57.95% |
| 本分支-1 | 25.00, 24.80, 33.00, 23.80, 24.20, 25.30, 26.00, 25.60 | 25.15% |
| 本分支-2 | 25.40, 35.30, 24.40, 25.00, 32.10, 24.00, 24.40, 24.10 | 24.70% |

两轮方向一致，合计 **-57.2%**（main 两段均值 58.23% → 本分支 24.93%），**远超 ≥20% 的目标**。

逐进程（每段中位数）：

| 进程 | main-1 / main-2 | 本分支-1 / 本分支-2 | 变化 |
|---|---|---|---|
| Echo 主进程（mpv 解码 + IPC） | 14.85 / 15.20% | 10.35 / 10.30% | **-31%** |
| WebKit.GPU | 9.60 / 9.00% | 2.40 / 2.25% | **-75%** |
| 主窗口 WebContent | 20.75 / 21.15% | 6.60 / 6.45% | **-69%** |
| 刘海窗 WebContent | 13.00 / 12.45% | 5.65 / 5.60% | **-56%** |
| Networking | 0% | 0% | — |
| **合计** | **58.50 / 57.95%** | **25.15 / 24.70%** | **-57%** |

**成本来自哪里**：改造前主窗口 WebContent 的 20.75% 里，逐帧 React 渲染（RF-01/02/03）与
逐帧写 `--play-progress` 引发的样式重算各占一半——改造后（但仍是逐帧写样式）的中间读数是
19.0%，把样式写入降到锚点频率（RF-10）后降到 6.6%。合成器侧的 GPU 进程同步从 9.0–9.6%
降到 2.25–2.40%：主线程不再每帧改样式，合成器就没有每帧的重算与重栅格化。

主进程那部分（14.85–15.20% → 10.30–10.35%）**没有单独做采样归因**：两个构建解的是同一首
曲目，mpv 的解码开销不变，减少的是该进程里非解码的工作（事件循环 / IPC）。
可以确认的是，前端不再逐帧重渲染后，渲染层与 Rust 之间的位置更新往返也不再被逐帧放大。

### 4.5 剩余差距与下一步

**本地编辑延迟：本 change 不再改动这条路径，它与 `main` 相同。**
本 PR 交付的代码只落在渲染层：`crates/` 与 `main`（`e4bfee63`）**逐字节一致**，
`apps/desktop/src-tauri/src/cover_protocol.rs` 的差异只是一处注释。
编辑延迟完全发生在 Rust 侧（`directory_commit` → journal 落盘 → 投影），
因此这条指标在当前交付物上与 `main` 不可区分 —— 上一轮实测到的 1.4%–8.7% 改善
来自**已回退**的 Core 那一半（共享重放 + 免拷贝），该 half 按 §3.6 移出本 PR，
那组数字不再代表本 PR 的交付物。**≥20% 的编辑延迟目标未达成。**

真正值得改的两处按整库规模增长的检查已经定位清楚，但都属于 Core 路径，留给后续 change：

1. `crates/echo-core/src/infrastructure/filesystem/durability/transaction.rs:61` 的
   `checkpoint::preflight_capacity`——为了做一次 128MiB 容量预检，每次提交都克隆整库
   record、把整库序列化两遍、再克隆并序列化整库物化索引（`checkpoint.rs:504-526`）。
   这是提交关键路径上唯一的 O(N)，10k 规模实测 12–29ms（随提交链长度增长）；把它改成 O(changed)
   需要在 `Coverage`/`Checkpoint` 里持久化已发布镜像的字节数并 bump 格式版本，
   **涉及磁盘格式变更**，因此不在本 change 内做。
2. `crates/echo-core/src/infrastructure/sqlite/durability_projection/validation.rs:60`
   的后台投影每趟都对**整条提交链**重做 `commit.validate()`（含 seed commit 的 10,000 条
   record），实测 10k 规模后台投影 33.2ms、1k 规模 8.5ms（4 倍增长），而走 suffix 路径的
   前台投影恒定在 2.3–2.6ms。改成只校验水位以上的提交，格式与恢复语义都不变，
   是最便宜的一笔，但属于持久化路径的语义调整，需要单独评审，因此也不在本 change 内做。

**内存：≤200MB 在当前 `main` 上不可达，降级档 ≤300MB 成立。**
把空闲态占用按「不可压缩」与「可控」拆开（§4.4 的逐进程明细），
可以看到 200MB 目标差在**主进程**上，而不在渲染层：

| 部分 | 本分支实测 | 性质 | 能否由本 change 压缩 |
|---|---|---|---|
| `com.apple.WebKit.GPU` + `Networking` | 15.0 + 4.4 MB | Apple 辅助进程基线 | 否 |
| 刘海播放条 `WebContent` | 23.0 MB | Apple **每 WebView 一个进程**的基线 | 否（功能按用户决定保留常驻） |
| 主窗口 `WebContent` | 69.0 MB | 可控（封面解码、目录未开窗） | 是（本 change 已压下约 2MB） |
| Echo 主进程（Rust） | 136.5 MB | **整库重放的常驻实体** | 否（本 change 不改 Core） |

Apple 的三块辅助进程合计 **42.4MB** 是不可压缩的；主窗口 WebContent 即使压到零也不现实。
要在保留刘海播放条的前提下进到 200MB，「Rust 主进程 + 主窗口 WebContent」必须 ≤157.6MB，
当前是 205.5MB —— 即**主进程要从 136.5MB 降到 60MB 量级**，渲染层补不上这 48MB。

主进程为什么这么重：对象存储同步把 **34,686 条 `DurableStateChange`** 放进了整库 checkpoint，
每条的 `payload` 是一棵 `serde_json::Value` 树（内存占用是序列化文本的 3–8 倍），
整库重放的存活堆因此达到 **281MB**（§3.6）。这是**对象存储功能自己的问题**，
不是 `Arc` 共享与否的问题，所以本 change 的 Core 那一半再怎么改都压不下来。

后续 change 的正确切入点因此是「**不要把持久状态以解析态常驻内存**」，
而不是「少拷贝几份」：
- 让 checkpoint 的 `state` 在内存里保持序列化形态（原始字节/字符串），
  只在投影重建时按批解析、用完即弃；
- 或把可重建的投影状态从 journal 的 checkpoint 里移出，改由 SQLite 侧承担，
  checkpoint 只保留增量。

两者都会触及磁盘格式或持久化语义，需要独立评审与独立的 change。
若主进程因此降到 60MB 量级，合计将落在 **170MB 上下**，≤200MB 才会重新变成可达目标。


## 5. 风险

| 风险 | 缓解 |
|---|---|
| 逐帧值改为直接写 DOM 后，拖拽 seek 与自动跟随可能不同步 | 锚点频率仍由 store 统一发布；ticker 在 seek 时以新锚点重算；`PlayerProgress` 的 range 值保持 10Hz 更新并与填充共用同一锚点 |
| 歌词行 memo 化后当前行样式不更新 | 比较函数只看 `is-current`；新增用例断言行归属切换会重渲染、位置变化不会 |
| 封面改 `detail` 档位后大图显示质量下降 | `detail` 为 ≤512px，播放条与唱片环的实际显示尺寸小于该值；目视与截图核对 |

> Core durability 那一半（`Arc` 共享、有界写入队列、压缩期免拷贝、冷读单飞）曾列有
> 「触及 Core 大量签名」「有界队列在高频写入下阻塞提交方」两条风险，二者随该 half 一起
> 移出本 PR（design §3.6），相应风险表条目一并移除；后续 change 重新评估。
