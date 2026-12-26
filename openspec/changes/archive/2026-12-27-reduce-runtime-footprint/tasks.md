## 1. 测量基线与测量入口

- [x] 1.1 固定测量口径：以 `footprint -p <pid>` 的 `phys_footprint` 为唯一判定依据，`vmmap -summary` 的 "Physical footprint" 与 `ps` 的 RSS 只作对照输出。**测量协议（基线与候选必须完全一致）**：每个构建重新启动并预热 8 分钟后才测量；屏幕点亮且 **Echo 是前台应用**（不是前台时 WebKit 会节流 rAF，同一个构建退到后台后读到约 30% 而不是约 63%，后台读数不算播放读数）；主窗口停在「音乐库/全部歌曲」且设置对话框关闭；刘海播放条收起未悬停；**对象存储同步必须处于空闲态**（同步轮次会重读整条 journal 链并抬高约 12 个百分点，轮次中的读数不可比）；同一首曲目、单曲循环；播放读数要求传输在跑，空闲读数要求传输已暂停；播放读数取 8 次连续 10 秒采样，一次连续跑完不打断。**main 基线**（macOS arm64，打包版 0.3.2 @ `071d8087`，484 首曲库 / 14GB 媒体，同一协议，main 与本分支交替两轮）：空闲态合计 160.5 / 154.5MB（可控 141.0 / 135.0MB），CPU 0.50% 单核；播放态合计 58.9–63.2% 单核（两段中位 62.90% / 60.10%）。**基线必须是 `main` 的打包构建**，不能在对象存储分支（`baf06fcc`）上测——本分支与对象存储分支都从 `071d8087` 分出，把后者当基线等于把它自己的对象存储开销算到本分支头上（此前记录的 266.4MB / 47.75% 因此作废）
- [x] 1.2 新增 `scripts/verify/runtime-footprint.mjs`：按进程树定位 Echo 自有的 5 个进程，逐个读 `phys_footprint`，用 `ps -o time=` 的差值算 CPU 增量，输出逐进程明细与合计；支持 `--mode idle` 与 `--mode playing`；支持 `--json` 输出供 CI 消费
- [x] 1.3 阈值判定：空闲态合计 ≤ 目标值（首选 200MB，不可达则 300MB）；播放期 CPU 合计相对基线 62.95% 下降 ≥ 20%。阈值按平台分文件存放，**不得跨平台套用绝对值**（同 `verify:perf` 的 50ms p95 在 ubuntu runner 标定）
- [x] 1.4 用 `node scripts/verify/runtime-footprint.mjs --mode idle` 对当前构建跑通，确认能正确识别进程并输出明细；把该命令登记为本 change 的验收入口

## 2. 渲染层：共享推进循环（RF-01）

- [x] 2.1 在 `apps/desktop/src/player/` 新增模块级共享推进循环：持有唯一 `requestAnimationFrame` 链与订阅者集合，每帧计算平滑位置并**直接写目标元素的 CSS 自定义属性**；仅在播放状态为「正在播放」时运行，暂停/停止时停机
- [x] 2.2 改造 `apps/desktop/src/player/playerStore.ts` 的 `useSmoothPosition`：移除逐帧 `useState` 写入，改为订阅共享循环；移除因 `position` 每 10Hz 变化导致的 rAF 链拆建（依赖只保留播放状态与锚点）
- [x] 2.3 改造 `apps/desktop/src/features/player/PlayerProgress.tsx`：平滑填充走 CSS 自定义属性驱动；受控 `<input type="range">` 的 `value` 与 `aria-valuetext` 改为锚点频率更新
- [x] 2.4 改造 `apps/desktop/src/features/player/ImmersivePlayer.tsx` 的 `SmoothLyricsColumn` 与 `apps/desktop/src/features/notch/NotchPlayer.tsx`：订阅同一条共享循环，不再各自建立 rAF 链
- [x] 2.5 补前端断言：播放期间不产生逐帧 React 渲染、窗口内只有一条推进循环、暂停后循环停机、范围输入按锚点频率更新；运行 `pnpm --filter desktop test -- --run` 确认通过

## 3. 渲染层：歌词行记忆化（RF-02）

- [x] 3.1 改造 `apps/desktop/src/features/player/LyricsColumn.tsx`：容器不再接收逐帧 `currentPosition`；当前行索引改由只在索引变化时产生新引用的中间层提供
- [x] 3.2 歌词行组件用 `React.memo` 包裹，比较函数只看行内容与是否为当前行
- [x] 3.3 补前端断言：位置推进不重建歌词行、当前行切换只影响相关两行、歌词容器属性不含逐帧位置；运行 `pnpm --filter desktop test -- --run` 确认通过

## 4. 渲染层：快照身份解耦（RF-03）

- [x] 4.1 改造 `apps/desktop/src/player/playerStore.ts` 的 `publish()`：发布时刻与快照内容分离存放，只有快照内容真正变化时才更换快照对象标识
- [x] 4.2 `apps/desktop/src/features/library/SongList.tsx` 的 `SongRow` 用 `React.memo` 包裹；`apps/desktop/src/features/playlists/PlaylistsView.tsx` 对未分页成员列表的两处线性派生改用 `useMemo`
- [x] 4.3 补前端断言：位置变化不触发无关视图重渲染、快照发布时可见曲目行不重渲染、快照内容变化仍然生效；运行 `pnpm --filter desktop test -- --run` 确认通过

## 5. 渲染层：封面按需解码与有界缓存（RF-04）

- [x] 5.1 为全部封面 `<img>` 增加 `loading="lazy"` 与 `decoding="async"`（`features/library/CollectionDirectory.tsx`、`features/playlists/PlaylistsView.tsx`、`features/player/`、`app/`），确认视口外封面不被请求与解码
- [x] 5.2 `apps/desktop/src/features/player/ImmersivePlayer.tsx` 的唱片环与 `apps/desktop/src/features/player/useArtworkTint.ts` 的取色探针改用 `detail` 档位，不再请求 `original` 档位
- [x] 5.3 `apps/desktop/src/app/coverArt.ts` 的 `covers` / `asked` 登记表改为有界（按最近使用淘汰），新增上限常量与淘汰逻辑
- [x] 5.4 `apps/desktop/src-tauri/src/cover_protocol.rs` 保留内容寻址语义正确的 `immutable`，并在注释中写明「UI 不再请求 original 档位」这一约束来源
- [x] 5.5 补前端断言：视口外封面未解码、唱片环请求受限档位、登记表条目数不超过上限；运行 `pnpm --filter desktop test -- --run` 确认通过

## 6. 渲染层：合成器快路径（RF-05）

- [x] 6.1 改造 `apps/desktop/src/styles/player.css`：移除 `.playing-cover::after` 的 `mix-blend-mode: screen`，改为静态渐变叠加层表达同样视觉效果；确认唱片环不再有混合模式祖先
- [x] 6.2 核对 `apps/desktop/src/styles/library.css` 与 `apps/desktop/src/styles/notch.css` 的 `playing-bars` 无限动画未被混合模式或滤镜祖先包裹；若有则按同样方式改造
- [x] 6.3 用 `sample` 对比改造前后 WebContent 进程的栈顶分布（同曲目、同播放模式、Echo 前台、8 秒采样）。**结论与任务原先的预期相反**：`computeCompositingRequirements` 与 `pushMappingsToAncestor` 并未消失，它们在渲染进程活动采样中的占比反而从 6.32%→8.76%、3.39%→4.56% —— 原先与它们并行的、由逐帧 React 状态写入触发的 layout/paint 已经消失，剩下的每帧合成器开销就成了大头；绝对成本随渲染进程 CPU 一起下降（主窗口 WebContent -17.6%、刘海窗 -27.0%）。改造后新出现 `Style::TreeResolver::resolveComposedTree` 与 `Style::BuilderGenerated::applyProperty`，来源是每帧写 `--play-progress` 自定义属性引发的样式重算，已记入 design §4.5 作为下一步优化点

## 7. Core：整库 replay 共享化（RF-06）

- [x] 7.1 `crates/echo-core/src/infrastructure/filesystem/control_plane.rs`：`ReplayCacheEntry.replay` 改为 `Arc<LibraryReplay>`、`files` 改为 `Arc<BTreeMap<String, String>>`；`cached_replay` 返回 `Arc` 克隆，`remember_replay` 接受 `Arc`
- [x] 7.2 `crates/echo-core/src/infrastructure/filesystem/durability.rs`：`WriteSessionState.replay` 改为 `Arc<LibraryReplay>`，两处重新赋值点相应调整
- [x] 7.3 `crates/echo-core/src/infrastructure/sqlite/durability_backfill.rs`：`project_library_commits` 入参改为 `&Arc<LibraryReplay>`，把 `Arc` 移入写入闭包，删除闭包内外的两处显式克隆
- [x] 7.4 补 Core 断言：缓存命中不复制整库重放、投影写入不再排队多份重放、写入会话与缓存共享同一份内容；运行 `cargo test -p echo-core` 确认通过

## 8. Core：有界写入队列（RF-07）

- [x] 8.1 `crates/echo-core/src/infrastructure/sqlite/actor.rs`：把无界 `mpsc::channel()` 换成有界队列，容量取「能吸收正常突发、且不因排队请求各带一份重放而线性膨胀」的值，并在注释中写明容量依据
- [x] 8.2 补 Core 断言：队列达到上限时写入仍然成功（提交方等待而非失败）、连续提交超过容量的请求全部持久化无丢失；运行 `cargo test -p echo-core` 确认通过

## 9. Core：压缩与校验不产生整库副本（RF-08）

- [x] 9.1 `crates/echo-core/src/infrastructure/filesystem/durability/checkpoint.rs`：`compact()` 改为以移出语义构造检查点（`Contents` 的所有权转移给 `LibraryCheckpoint`），不再 `.values().cloned().collect()`
- [x] 9.2 同一文件的校验路径改为就地校验，不再为校验构造整库 `LibraryBatch` 副本
- [x] 9.3 补 Core 断言：压缩期间不同时存在多份完整记录与状态副本、校验不构造整库副本；运行 `cargo test -p echo-core` 确认通过

## 10. Core：冷启动单飞（RF-09）

- [x] 10.1 `crates/echo-core/src/infrastructure/filesystem/control_plane.rs`：为 `cached_replay` 的冷读路径按 root 加单飞门，并发冷读共用一次构建（单飞门本身放在 `control_plane/replay_flight.rs`，文件访问许可放在 `control_plane/access_guard.rs`，以满足单文件 ≤1000 行的规模门）
- [x] 10.2 补 Core 断言：并发冷读只发生一次完整构建；运行 `cargo test -p echo-core` 确认通过

## 11. 验收与回归

- [x] 11.1 `cargo test -p echo-core`（1184 条）、`cargo test -p echo-desktop --all-features`（551 条）、`pnpm --filter desktop test -- --run`（70 个文件 / 651 条）全绿；`cargo clippy --all-features --all-targets -- -D warnings` 与 `cargo fmt --all -- --check` 干净
- [x] 11.2 `pnpm verify:governance` 绿（本 change 新增 area 未注册前缀，不参与 `reconcile-scenarios.mjs` 的三方对账；门禁报告 `673 scenarios, manifest drift: 0`，基线未被改动）。本地复现需用干净 worktree 作 `ECHO_SCALE_ROOT`（本仓库 `.tmp/` 的 20 万+ 文件会让 `check-scale.mjs` 递归爆栈）。期间规模门报出 `control_plane.rs: 1048 lines exceeds 1000`，已把单飞门与文件访问许可拆到 `control_plane/replay_flight.rs` 与 `control_plane/access_guard.rs`，文件回落到 986 行
- [x] 11.3 打包桌面端并同机实测空闲态 `phys_footprint`。**基线是 `main`（071d8087）的打包构建**，不是对象存储分支（`baf06fcc`）——本分支与对象存储分支都从 `071d8087` 分出，拿后者当基线等于把它自己的对象存储开销算到本分支头上（此前记录的 266.4MB 与 -43.1% 因此作废）。协议：每轮重新启动、预热 8 分钟、空闲态读数，main 与本分支交替两轮。合计 **160.5 / 154.5MB → 152.5 / 152.5MB，相对下降 3.2%**；可控部分 141.0 / 135.0MB → 133.0 / 133.0MB。逐进程明细（main → 本分支）：主进程 49–51MB → 43MB；GPU 15MB → 15MB；主窗口 WebContent 68–69MB → 67MB；刘海窗 WebContent 23MB → 23MB；Networking 4.5MB → 4.5MB。**≤200MB 的目标 `main` 本身已经满足**（本机口径），本 change 再压下约 5MB
- [x] 11.4 同机对比 `main` 与本分支的播放期 CPU 合计（同曲目「你是我最愚蠢的一次浪漫」、单曲循环、Echo 前台且全程不抢焦点、8 次连续 10 秒采样一次跑完，main → 分支 → main → 分支交替两轮）：**main 两段中位 62.90% / 60.10% → 分支两段中位 33.30% / 34.20%，合计相对下降 45.1%，达到 ≥20% 目标**。逐进程（main → 分支）：Echo 主进程（mpv 解码）16.4–16.8% → 14.1%（-16%）；WebKit.GPU 6.9–8.9% → 2.5–2.6%（**-66%**）；主窗口 WebContent 22.1–22.6% → 9.0–9.7%（**-58%**）；刘海窗 WebContent 13.9–14.3% → 6.9–7.4%（**-50%**）。收益来源：逐帧 React 渲染（RF-01/02/03）与逐帧写 `--play-progress` 的样式重算（RF-10）都去掉了，主线程不再每帧改样式，合成器因此不再每帧重算合成要求
- [x] 11.5 同机对比 `main` 与本分支的 `pnpm verify:perf`（1k 与 10k 两个规模，release 构建，100 样本/操作）。**基线必须是 `main`（071d8087）的构建**——此前记录的「main 基线」测的是对象存储分支 `baf06fcc`，作废。本次 `main` 与本分支**各跑两轮**取均值（`ECHO_PERF_SONGS=1000/10000 SAMPLES=100`，走 `scripts/verify/run-release-edit-latency.mjs` 官方入口），原始记录：`/tmp/verify_perf_main_run1.log`、`/tmp/verify_perf_main_run2.log`、`/tmp/verify_perf_branch_run1.log`、`/tmp/verify_perf_branch_run2.log`。对比结果：

  **10000 首**

  | 操作 | 指标 | main | 本分支 | 变化 |
  |---|---|---|---|---|
  | favorite | op p50 | 35.11 ms | 32.05 ms | **-8.7%** |
  | favorite | directory_commit p50 | 30.47 ms | 29.32 ms | -3.8% |
  | create_playlist | op p50 | 55.92 ms | 53.43 ms | -4.5% |
  | create_playlist | directory_commit p50 | 50.15 ms | 51.63 ms | +3.0% |
  | create_playlist | background_projection p50 | 38.77 ms | 36.01 ms | **-7.1%** |
  | add_to_playlist | op p50 | 54.53 ms | 53.77 ms | -1.4% |
  | add_to_playlist | directory_commit p50 | 48.85 ms | 51.98 ms | +6.4% |
  | add_to_playlist | background_projection p50 | 40.68 ms | 37.77 ms | **-7.2%** |
  | remove_from_playlist | op p50 | 54.75 ms | 53.21 ms | -2.8% |
  | remove_from_playlist | directory_commit p50 | 49.32 ms | 51.43 ms | +4.3% |
  | remove_from_playlist | background_projection p50 | 40.17 ms | 37.25 ms | **-7.3%** |

  **1000 首**

  | 操作 | 指标 | main | 本分支 | 变化 |
  |---|---|---|---|---|
  | favorite | op p50 | 29.54 ms | 29.83 ms | +1.0% |
  | create_playlist | op p50 | 35.05 ms | 33.51 ms | -4.4% |
  | add_to_playlist | op p50 | 35.12 ms | 33.44 ms | -4.8% |
  | remove_from_playlist | op p50 | 35.36 ms | 33.34 ms | -5.7% |
  | create_playlist | background_projection p50 | 10.46 ms | 9.42 ms | **-10.0%** |
  | remove_from_playlist | background_projection p50 | 12.89 ms | 11.79 ms | -8.5% |

  **噪声口径**：`main` 自身两轮之间的 p50 抖动是 0.3%–3.8%，**p95 的抖动最大到 77%**——
  p95 在这个测量里不可用于判定回归，只有 p50 可用。

  **结论：本地编辑延迟未达 ≥20% 目标。** 操作级 p50 的改善是 1.4%–8.7%（1k 是 -4.4%…-5.7% 与 +1.0%），
  离 20% 差一个量级。分解看：走后台投影的三个操作，后台投影本身快了 5.5%–10%，
  但**提交路径（`directory_commit`）的 p50 慢了 3.0%–6.4%**，两者相抵后操作级只剩 1.4%–4.5% 的改善；
  走前台投影的 favorite 没有这个抵消，p50 改善 8.7%。
  50ms 的 p95 门禁在 macOS 上 10k 规模整体越线属预期（阈值在 ubuntu runner 标定）。
  根因与下一步见 design §4.5

- [x] 11.6 确认播放语义、库数据格式、同步协议与对象存储契约均未改变；刘海播放条功能保留且常驻。逐项核对（对 `main` = 071d8087 全量 diff）：

  | 契约面 | 结论 | 依据 |
  |---|---|---|
  | 播放语义 | **未变** | 无 serde 结构体/字段变更，无 Tauri command 签名变更，`ipc-types.generated.ts` 未改动；改动只落在播放路径的内存布局与渲染节奏上 |
  | 库磁盘格式 | **未变** | 磁盘上的路径字面量逐字未改；checkpoint digest 可证明相同（`BTreeMap::into_values()` 保持 `values().cloned()` 的顺序，digest 输入序列不变） |
  | 局域网同步协议 | **未变** | `crates/echo-sync` 的 diff 为空；`sqlite/sync/durability/commit.rs` 只有一处 `Arc` 解引用 |
  | 对象存储契约 | **未变（本分支无对象存储代码，vacuously）** | 本分支不含对象存储实现；与对象存储分支合并时该契约由对方保证 |
  | 刘海播放条 | **保留且常驻** | 按用户决定保留常驻；功能代码未删 |

  两处用户可感知的差异（均已在 spec 中写明）：位置上报节奏改为 10Hz 锚点（CSS 填充仍按帧插值，视觉不差）；沉浸封面档位 `original` → `detail`。

## 12. 规格同步与归档

- [x] 12.1 把 `specs/runtime-footprint/spec.md` 的 delta 同步到 `openspec/specs/runtime-footprint/spec.md`（新增 capability，同时给 delta 补上 `## Purpose`，主 spec 的 Purpose 与之一致）。确认 `node scripts/verify/spec-scenarios.mjs --check` 的基线数不变：`ok: 673 spec-derived scenario IDs match traceability.md`（该 area 未注册前缀，不计入基线）
- [x] 12.2 运行 `pnpm exec openspec validate reduce-runtime-footprint --strict`（`Change 'reduce-runtime-footprint' is valid`）与 `pnpm exec openspec validate --archived`。`--archived` 全量是 95 passed / 9 failed，9 个失败全部是**既有** change 的未完成任务（`2026-10-13-introduce-audio-effects-equalizer` 等），在 `main`（071d8087）上跑出同样的 95/9，与本 change 无关
- [x] 12.3 归档本 change，PR 描述使用中文，引用 issue #209，并附上逐进程内存明细、CPU 对比与 `verify:perf` 对比数据

## 13. 渲染层：进度填充按锚点频率写入（RF-10）

§4.4 的实测把剩余成本定位到「每帧写一次 `--play-progress`」：该写入让浏览器每帧重算
进度填充元素的样式与合成要求（栈顶 `Style::TreeResolver::resolveComposedTree`、
`Style::BuilderGenerated::applyProperty`、`RenderLayerCompositor::computeCompositingRequirements`、
`RenderGeometryMap::pushMappingsToAncestor`）。填充只需要表达「该走到哪」，
两次写入之间浏览器自己合成，因此把写入频率降到锚点发布频率即可。

- [x] 13.1 `apps/desktop/src/player/positionTicker.ts`：`--play-progress` 的写入频率从每帧降到锚点发布频率（`STYLE_WRITE_INTERVAL_MS = 100`）；位置跳变（seek、换曲）时立即写入，不等下一个发布间隔；订阅时与暂停/停止时仍然立即画出
- [x] 13.2 补前端断言：一秒的帧只产生约十次样式写入；位置跳变时立即写入；运行 `pnpm --filter desktop test -- --run` 确认通过（70 个文件 / 651 条）
- [x] 13.3 重新打包并同机实测：对比 `main` 与本分支的播放期 CPU 合计（同一曲目、单曲循环、Echo 前台、8 次连续 10 秒采样一次跑完，main → 分支 → main → 分支交替两轮），**main 两段中位 62.90% / 60.10% → 分支两段中位 33.30% / 34.20%，相对下降 45.1%，超过 ≥20% 目标**。逐进程：主窗口 WebContent 22.1–22.6% → 9.0–9.7%、刘海窗 WebContent 13.9–14.3% → 6.9–7.4%、GPU 6.9–8.9% → 2.5–2.6%。改动前（但已去掉逐帧 React 渲染）的中间读数是主窗口 19.0%，降频样式写入后是 9.7%，与「逐帧样式写入是主窗口剩余大头」的判断一致

