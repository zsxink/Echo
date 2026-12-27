# Proposal

## Why

2026-12-26 在 macOS arm64、打包版 0.3.2（`baf06fcc`）上对 Echo 桌面端做了运行时开销实测，
结论是：**当前应用的资源开销与「本地优先音乐播放器」这一产品定位不相称，而且开销集中在两处可定位的代码路径上。**

实测基线（统一用 `footprint -p <pid>` 的 `phys_footprint`；`ps` 的 RSS 恒定 1.9–2.3GB，
是分配器已释放但未回收的可回收页被计入 RSS，不是活跃内存，参见 #199 / #208）：

| 状态 | 主进程 | WebKit.GPU | WebContent（主窗口） | WebContent（刘海条） | Networking | 合计 | 合计 CPU |
|---|---|---|---|---|---|---|---|
| 播放 + 同步上传中 | 229–337 MB | 85 MB | 181 MB | 64–132 MB | 6 MB | 570–735 MB | ≈50% 单核 |
| 播放，同步暂停 | 211–238 MB | 80 MB | 181 MB | 64 MB | 6 MB | ≈550 MB | 48% 单核 |
| 空闲（播放与同步均暂停） | 111 MB | 29 MB | 171 MB | 63 MB | 6 MB | **374 MB** | **2.05% 单核** |

> **口径更正（2026-12-27）**：上表是在**对象存储分支** `baf06fcc` 上测的，其中「播放 + 同步上传中」
> 一行还落在同步轮次里，不是 `main` 的读数，因此**不能**直接与本分支对比。本 change 的权威对比
> 是 `main` 的打包构建与本分支打包构建在同机、同一协议下的 A/B/A/B，读数见
> design §4.4。上表仍然成立的是它指出的
> 两处代码根因（渲染层逐帧重绘、Core 整库深拷贝），这两条与用哪个构建测无关。

> **口径更正二（2026-12-27，合并对象存储之后）**：本 change 开始之后，对象存储同步
> （`e4bfee63`）合入了 `main`。它把整库重放里的持久状态撑到 **34,686 条**
> （存活约 281MB），`main` 的空闲态占用因此从 154.5–160.5MB 升到 **272.4 / 256.4MB**。
> 因此：
> - **权威基线改为 `main`（`e4bfee63`）**，此前针对 `071d8087` 测得的全部数字作废；
> - **≤200MB 的目标在当前 `main` 上已不可达**（`main` 本身 256–272MB），
>   降级档 ≤300MB 仍然成立；
> - 原计划的 Core 那一半（见下）在合并后实测比 `main` 多约 **230MB** 常驻内存，
>   **已从本 PR 移出**，理由与逐项排查见 design §3.6。

两个关键事实：

1. **CPU 全部由播放期触发，且全部在渲染层。** 空闲态四个进程合计仅 2.05% 单核，播放期却是 48%。
   中间 46 个百分点不是解码开销（主进程那部分是 mpv 在解两个 FLAC），而是**渲染进程持续不断地
   布局与重绘**：`sample` 抓到的 WebContent 栈顶是 `RenderLayerCompositor::computeCompositingRequirements`、
   `RenderGeometryMap::pushMappingsToAncestor`、`RenderBlock::paintObject`、`EventRegionContext::unite`、
   `InlineContentPainter::paint` —— 一条永不休止的渲染循环。

2. **空闲态 374MB 里有 269MB 在 Apple WebKit 的三个辅助进程里**，而应用自己驱动的那部分
   （主进程 111MB + 主窗口 WebContent 171MB = 282MB）同样明显偏高：一个 484 首曲目的应用
   不该在空闲时占掉这么多。

这两条事实各自有明确的代码根因，都能定位到具体文件：

- 渲染层逐帧写 React state（`playerStore.ts` 的 `useSmoothPosition` 在三个调用点各拉一条 rAF 链）；
- 歌词列表每帧重建全部行（`LyricsColumn.tsx`）；
- 10Hz 的播放器快照因为 `publishedAt: performance.now()` 每次都换对象标识，导致所有订阅视图每 10Hz 重渲染；
- `record-spin` 旋转的是 original 档位封面且祖先带 `mix-blend-mode`，走不了合成器快路径；
- 全项目 `loading="lazy"` 出现 **0 次**，`CollectionDirectory` 一次性渲染 594 个封面 `<img>` 并被 WebKit 全部解码常驻；
- Core 侧 durability 路径对整库 `LibraryReplay` 反复深拷贝，`project_library_commits` 的克隆还会被塞进
  **无界** 的 SQLite writer channel 排队（#199 / #208 已独立定位，本 change 负责落地）。

## What Changes

新增 capability `runtime-footprint`，把「运行时资源占用」变成有规格、可测量、可回归的一等约束：

### 渲染层（本 change 的主要收益来源）

- **逐帧值不再经过 React state。** 平滑播放位置改为「每个窗口一条共享 ticker + 直接写 CSS 自定义属性」，
  组件不再每帧 `useState`；`<input type="range">` 的值与 `aria-valuetext` 降到 10Hz 锚点频率更新。
- **歌词行只在自己成为/离开当前行时重渲染。** 歌词容器不再接收逐帧位置，歌词行组件 memo 化。
- **10Hz 快照不再让无关视图重渲染。** 播放器快照的「发布时刻」与「快照对象标识」解耦；
  只关心播放态、不关心位置的视图不再因为位置变化而重渲染。
- **封面按需解码与分级获取。** 所有封面 `<img>` 加 `loading="lazy"` / `decoding="async"`；
  沉浸页唱片环与取色探针改用 `detail` 档位，不再解码 original 原图；封面缓存登记表改为有界。

### Core durability 路径（承接 #199 / #208 的定位）—— **已从本 PR 移出**

> 以下四项已实现、已测试、已测量；对象存储同步合入 `main` 后，
> 同机 A/B/A/B 实测显示含这一半的构建比 `main` 多约 **230MB** 常驻内存
> （两个构建的启动工作量与存活堆完全相同），因此移出本 PR，留待后续 change。
> 逐项排查与结论见 design §3.6。

- **整库 replay 用 `Arc` 共享，不再按值深拷贝。** 缓存条目、写入会话、投影入口持有 `Arc<LibraryReplay>`，
  `project_library_commits` 把 `Arc` 移进 writer 闭包，删除两处显式克隆。
- **SQLite writer 队列有界。** 无界 `mpsc::channel` 换成有界队列，排队中的写请求不再各带一份完整 replay。
- **压缩期不再产生三份整库拷贝。** `Contents::merge` 的结果以「移出」而非「克隆」方式构造 checkpoint。
- **冷启动 replay 构建单飞。** 并发冷读共用一次构建，不再各自建一份完整 replay。

### 可验证性

- 新增 `scripts/verify/runtime-footprint.mjs`：对运行中的桌面端采集各进程 `phys_footprint` 与 CPU 增量，
  按阈值判定，作为本 change 的验收命令；同一台机器上对比 `main` 与本分支。

## Capabilities

### New Capabilities

- `runtime-footprint`: 运行时资源占用的行为约束——渲染层不得产生逐帧 React 重渲染、
  高频播放器快照不得让无关视图重渲染、封面必须按需解码且不得常驻整库原图、
  资源占用必须可测量并可回归。

### Modified Capabilities

（无。本次变更不修改任何既有行为语义：播放语义、库数据格式、同步协议与对象存储契约均保持不变。）

## Impact

- **受影响模块**：
  - `apps/desktop/src/player/`（播放器 store 与位置订阅）
  - `apps/desktop/src/features/player/`（播放进度条、歌词列、沉浸式播放器、封面取色）
  - `apps/desktop/src/features/library/`、`apps/desktop/src/features/playlists/`（目录与列表的封面渲染）
  - `apps/desktop/src/app/coverArt.ts`（封面登记表）
  - `apps/desktop/src/styles/`（唱片环与播放条动画的合成路径）
  - `apps/desktop/src-tauri/src/cover_protocol.rs`（封面响应缓存策略）
  - `scripts/verify/`（新增资源占用测量脚本与阈值）
  - ~~`crates/echo-core/src/infrastructure/filesystem/`、`crates/echo-core/src/infrastructure/sqlite/`~~
    （Core 那一半已移出本 PR，见 design §3.6）
- **分层与依赖方向**：前端改动全部在 Presentation 层，不新增跨层依赖，
  不改变任何 Port 签名、trait 边界、磁盘格式、IPC 契约或同步协议。
- **兼容性**：交付内容不改变任何对外契约；播放语义、库数据格式、局域网同步协议与
  对象存储契约均保持不变。
- **非目标**：
  - 不引入列表虚拟化库 —— `SongList` 与 `QueuePanel` 已是手工窗口化渲染，不需要也不应该重做；
  - 不关闭刘海播放器功能（用户可见的常驻播放条），其 23MB 属 WebKit 每 WebView 的进程基线；
  - 不改播放语义、库数据格式、对象存储契约与局域网同步协议；
  - 不把 Apple WebKit 辅助进程的固定基线当作应用可控内存。
- **场景登记**：本 capability 为新增 area，未注册 `AREA_PREFIX` 前缀，
  其场景不计入 `docs/traceability.md` 的 673 条基线，也不参与 `reconcile-scenarios.mjs` 的三方对账
  （与 `object-store-library-sync`、`lan-library-sync` 同一处理方式），因此本次变更不影响场景对账门禁。

## 验收目标

1. **内存**：全部 Echo 自有进程（主进程 + 2 个 WebContent + GPU + Networking）空闲态
   `phys_footprint` 合计 **≤ 200MB**；若受 Apple WebKit 每 WebView 进程基线限制无法达成，
   降级为 **≤ 300MB**，并在 PR 中给出逐进程拆分与不可压缩部分的说明。
2. **CPU**：播放期四个进程合计 CPU **相对下降 ≥ 20%**（基线取同机 `main`（`e4bfee63`）打包构建的
   播放期中位数 58.23% 单核），空闲态不得劣化。
3. **本地编辑延迟**：release 模式 `verify:perf` 的 p50 与 p95 **相对下降 ≥ 20%**，
   与**同机 main 基线**对比（该门禁的 50ms p95 阈值在 ubuntu runner 上标定，
   本机 macOS 10k 规模整体越线属预期，**不得把绝对阈值当回归**）。
4. 三项验收各有可复现命令，测量脚本纳入仓库。

> **验收结论（2026-12-27，见 design §4.4/§4.5）**：
> - **CPU 目标达成**：播放期四进程合计相对 `main`（`e4bfee63`）下降 **57.2%**
>   （58.23% → 24.93% 单核），远超 ≥20% 的要求；
> - **内存**：≤200MB 在当前 `main` 上不可达（`main` 自身 256–272MB），
>   降级档 ≤300MB 成立（本分支 247–249MB）。
>   但**可归因于本 change 的收益只有主窗口 WebContent 的约 2MB** —— 合计里那 15.5MB 的
>   Rust 主进程差异落在**同一构建的运行间波动**之内（`main` 自己两段就读出 160.0 与 144.0MB），
>   不计入本 change 的收益；
> - **本地编辑延迟目标未达成**：本 PR 交付的代码只落在渲染层，`crates/` 与 `main` 逐字节一致，
>   编辑延迟与 `main` 不可区分。根因已定位到两处按整库规模增长的检查，
>   修复要么改动磁盘格式、要么改动持久化语义，需要另开 change。
