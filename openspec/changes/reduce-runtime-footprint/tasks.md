## 1. 测量基线与测量入口

- [x] 1.1 固定测量口径：以 `footprint -p <pid>` 的 `phys_footprint` 为唯一判定依据，`vmmap -summary` 的 "Physical footprint" 与 `ps` 的 RSS 只作对照输出。**测量协议（基线与候选必须完全一致）**：每个构建重新启动并预热约 12 分钟后才测量；屏幕点亮且 Echo 为前台应用（屏幕熄灭时 WebKit 会节流 rAF，同一个构建熄屏下读到 38.2% 单核、点亮后 ~47.8% 单核，熄屏读数不算播放读数）；主窗口停在「音乐库/全部歌曲」且设置对话框关闭；刘海播放条收起未悬停；**对象存储同步必须处于空闲态**（同步轮次会重读整条 journal 链并抬高约 12 个百分点，轮次中的读数不可比）；同一首曲目（归期）、随机播放开启；播放读数要求传输在跑，空闲读数要求传输已暂停。**main 基线**（macOS arm64，打包版 0.3.2 @ `baf06fcc`，484 首曲库 / 14GB 媒体，同一协议）：刚启动空闲态合计 266.4MB（可控部分 247.0MB），CPU 0.75% 单核；播放态合计 297.4–299.4MB，CPU 47.25–47.88% 单核（中位数 47.75%）。长时间运行的实例空闲态会进一步降到 245.3MB，但比较基准取刚启动的读数
- [x] 1.2 新增 `scripts/verify/runtime-footprint.mjs`：按进程树定位 Echo 自有的 5 个进程，逐个读 `phys_footprint`，用 `ps -o time=` 的差值算 CPU 增量，输出逐进程明细与合计；支持 `--mode idle` 与 `--mode playing`；支持 `--json` 输出供 CI 消费
- [x] 1.3 阈值判定：空闲态合计 ≤ 目标值（首选 200MB，不可达则 300MB）；播放期 CPU 合计相对基线 48% 下降 ≥ 20%。阈值按平台分文件存放，**不得跨平台套用绝对值**（同 `verify:perf` 的 50ms p95 在 ubuntu runner 标定）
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

- [x] 10.1 `crates/echo-core/src/infrastructure/filesystem/control_plane.rs`：为 `cached_replay` 的冷读路径按 root 加单飞门，并发冷读共用一次构建
- [x] 10.2 补 Core 断言：并发冷读只发生一次完整构建；运行 `cargo test -p echo-core` 确认通过

## 11. 验收与回归

- [ ] 11.1 `cargo test -p echo-core`、`cargo test -p echo-desktop --all-features`、`pnpm --filter desktop test -- --run` 全绿
- [ ] 11.2 `pnpm verify:governance` 保持绿（本 change 新增 area 未注册前缀，不参与 `reconcile-scenarios.mjs` 的三方对账；确认 673 条基线未被改动）
- [x] 11.3 打包桌面端并实测：空闲态 `phys_footprint` 合计 **151.5MB**（可控部分 131.0MB），**达到 ≤200MB 目标**，无需退到 300MB 降级目标。同机 main 基线为 266.4MB（可控 247.0MB），合计 **-43.1%**。逐进程明细（main → 本分支）：主进程 153MB → 46–54MB；GPU 15MB → 16MB；主窗口 WebContent 71MB → 59MB；刘海窗 WebContent 23MB → 22MB；Networking 4.4MB → 4.5MB
- [ ] 11.4 同机对比 `main` 与本分支的播放期 CPU 合计（同曲目「你是我最愚蠢的一次浪漫」、单曲循环、Echo 前台、8 次连续 10 秒采样取中位数）：**54.80% → 47.10%，相对下降 14.1%，未达 20% 目标**。渲染侧（GPU + 两个 WebContent）40.65% → 33.25%，**-18.2%**；主窗口 WebContent -17.6%、刘海窗 WebContent -27.0%、GPU -8.6%；主进程 mpv 解码 14.10% → 13.80%（-2.1%，本就不在改动范围内）。差距集中在每帧写 `--play-progress` 引发的样式重算与合成要求重算，原因与下一步见 design §4.5
- [ ] 11.5 同机对比 `main` 与本分支的 `pnpm verify:perf`（1k 与 10k 两个规模），确认 p50 与 p95 相对下降 ≥ 20%，并注明该门禁阈值在 macOS 上整体越线属预期、判定以同机对比为准。基线已在 `baf06fcc`（打包版 0.3.2）采集：1k 歌 favorite p50 28.8/p95 40.7ms、create_playlist 30.8/38.8ms、add_to_playlist 31.8/37.6ms、remove_from_playlist 31.2/36.4ms；10k 歌 favorite 36.7/47.2ms、create_playlist 51.0/58.2ms、add_to_playlist 50.9/60.8ms、remove_from_playlist 50.7/58.6ms。已核对该基线所测路径（`crates/echo-desktop/src/runtime/services`、`crates/echo-desktop/tests/local_edit_performance.rs`、`crates/echo-core/src/application/library`、`crates/echo-core/src/infrastructure/sqlite` 的投影与 backfill）在 `main` 与 `baf06fcc` 之间**逐字节相同**（差异全部是 object-store 新增模块），故该基线可直接作为 `main` 基线使用
- [ ] 11.6 确认播放语义、库数据格式、同步协议与对象存储契约均未改变；刘海播放条功能保留且常驻

## 12. 规格同步与归档

- [ ] 12.1 把 `specs/runtime-footprint/spec.md` 的 delta 同步到 `openspec/specs/runtime-footprint/spec.md`，确认 `node scripts/verify/spec-scenarios.mjs --check` 的基线数不变（该 area 未注册前缀，不计入基线）
- [ ] 12.2 运行 `pnpm exec openspec validate reduce-runtime-footprint --strict` 与 `pnpm exec openspec validate --archived`，确认两项均通过
- [ ] 12.3 归档本 change，PR 描述使用中文，引用 issue #209，并附上逐进程内存明细、CPU 对比与 `verify:perf` 对比数据
