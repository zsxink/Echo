# 三客户端对象存储同步验收（2026-12-25）

对应任务 6.1（OS-01–10）。在隔离 RustFS 测试桶上运行：

```sh
set -a; . "$HOME/.config/echo/rustfs-test.env"; set +a
cargo test -p echo-desktop --test object_store_three_clients -- --ignored --nocapture
```

- 测试只使用 `echo-sync-test` 桶与随机隔离根前缀 `three-<UUID>/`；普通同步使用 `ECHO_SYNC_TEST_*`，清理使用独立的 `ECHO_SYNC_ADMIN_*`（断言两套凭据不同）。缺少任一必填环境变量会显式 panic 并列出缺失变量；未加载环境时实测立即失败，不静默跳过。
- 本记录与测试输出不包含端点、access key、secret、签名 URL 或凭据文件内容。`ECHO_SYNC_CA_PEM` 为可选 CA 文件；本机未设置。
- 默认 `cargo test -p echo-desktop --test object_store_three_clients` 显示 `1 ignored`，不访问网络；只有 `--ignored` 才执行真实 RustFS 用例。
- 对象存储前缀为 `three-<UUID>/pages`，清理根前缀为 `three-<UUID>/`。生产删除守卫禁止删除 `head.json`；清理客户端绑定父前缀后，列表返回的相对键为 `pages/...`，因此可以在不放宽生产守卫的前提下删除全部对象（含 `pages/head.json`）。
- 测试开始前断言根前缀下对象与未完成 multipart 上传均为空；结束时用清理凭据循环中止上传、删除对象并断言列表为空；任一步失败即测试失败。

## 装配与运行环境

- 本机 macOS（darwin 27.3.0），vendored libmpv 位于 `apps/desktop/src-tauri/vendor/libmpv/macos/libmpv.dylib`。
- 三套完全独立的桌面客户端：各自 `TempDir`、library 目录、SQLite 文件（`echo.sqlite`）、经 `assemble` 构造的 `RootRegistry`/`RootControlPlane`、`MemorySecretStore`、真实 `S3Transport`（CA 从 `ECHO_SYNC_CA_PEM` 读取，未设置时使用系统信任链）、真实 `CoreBackend`/`ObjectStoreRuntime`/`ObjectStoreSyncService`。
- 测试用 `SwitchTransport` 包装真实 `S3Transport`，只负责在线/断网切换与一次丢响应注入；所有传输仍调用真实 `S3Transport`/`S3Client`。
- A 的 `initial_batch_size=2`，3 首种子歌曲分 2 批首发。
- B、C join 下载后执行真实本地扫描（`app.start_scan`）与投影刷新，因此本地元数据、封面、歌词与播放路径均来自实际扫描结果。

## 场景与观察（最终运行）

1. **A 首发并关机**
   - 种子：3 首（flac/mp3/ogg）、1 个喜欢、2 个覆盖层（mp3 标题 `Echo Tone Live` + 定时歌词；ogg 纯文本歌词）、2 个歌单（`Road Trip` 自定义封面 + 3 个成员顺序 mp3/ogg/flac；`Empty Mix` 空歌单）、1 条统计（mp3 播放 2 次）、6 个资源。
   - `initial_scope`：mode=initial、pending=3、published=0、scope_version=1、confirmed_batches=0；确认 outcome=Completed、complete=false；首发 2 批，`head_version=4`、receipts=1；完成后 `Synced` 且 converged。A 关闭 runtime 并丢弃本地归档目录。
2. **B 错峰全量加入**
   - 下载 3 首原件（字节与 fixture 一致），恢复共享 UUID、喜欢、空歌单、成员顺序、`added_at`、歌词（定时/纯文本）、封面、覆盖层与统计。
   - A 种子发布态与远端一致；A/B 逐曲投影完全相等；重启后离线可检索、查看详情/歌词、打开歌单，并以真实 libmpv 播放 3 首下载原件（见下）。
3. **C 错峰全量加入**
   - 同样全量加入并下载原件，A/B/C 投影一致（songs=3、favorites=1、overlays=2、playlists=2、members=3、stats=1、resources=6）；重启离线真实播放 3 首。
4. **断网改歌单，重连传播**
   - B 离线将 `Empty Mix` 改名为 `Empty Mix Offline` 并改为仅含 flac；远端未变；离线同步保留 pending 项。
   - 重连后远端歌单版本 4 → 5、members=1；C 随后同步得到相同结果；B/C SQLite 投影一致。
5. **重连后 B、C 并发导入同一新文件**
   - B/C 各自导入同一 m4a（16,000 字节，摘要 `1e5171f6`），本地 UUID 不同；各自创建/修改 `B Side`、`C Side` 歌单，然后同时触发同步。
   - 首轮 `B=synced@11`、`C=synced@10`；收敛到单一共享歌曲 `c0ee29d5`（winner=C；B 本地 UUID `b2fc52b4` 保留并映射到共享 UUID）。
   - 仅一次受保护原件上传：`upload_calls=1`、`upload_bytes=16000`；远端 1 首歌、1 个 Audio 资源。
   - claim `1e5171f6` 状态 Complete，owner=B（实际上传方，不等于共享 UUID 胜者）；completion_etag 与最终对象一致；admin 列表可见 claim 与原始对象；普通同步凭据 `delete_claim` 返回 `Denied`。
   - B/C 各自歌单修改均保留（`B Side` 含 flac+共享新歌，`C Side` 含 ogg+共享新歌）；胜者与远端完全一致，败者仅保留自身本地 `added_at`（容差集合）。
6. **丢响应后恢复**
   - B 加入 mp3 到 `B Side` 并记录 flac 播放；注入一次发布响应丢失后同步：客户端得到 Network 失败且 `frozen_batch=true`，服务端实际已应用（flac 计数 `(B,1)`、`B Side` 3 个成员、回执 Applied）。
   - C 同时记录 mp3 播放（mp3 计数 A(2)+C(1)=3）并把 `C Side` 改名为 `C Side Edited`。
   - B 下一轮从冻结批/回执恢复（`frozen_batch=5`、`receipt_version=12`），不重复成员或计数、不覆盖 C 的并发改名；双方最终逻辑一致（`b_side_members=3`、`flac_plays=1`、`mp3_plays=3`、`c_side_edited=true`）。
7. **再次断网**
   - B 离线可检索、查看歌词、编辑并真实播放 4 首（含并发导入的新歌）；离线新建 `Pending Offline` 并加入 mp3；离线同步保留 pending。
   - 重连后发布（版本 14），最终远端与 B/C 本地收敛。
8. **逐曲摘要与逻辑关系对比**
   - 最终远端 / A 发布内容 / B 本地 / C 本地：songs=4、favorites=1、overlays=2、playlists=5、members=10、stats=2、resources=7、receipts=3。
   - 逐曲校验：可用性、相对路径、喜欢、播放数、标题/艺人/专辑、封面标记、歌词内容；歌单名称/成员数/成员集合、`Road Trip` 顺序、自定义封面 key 与自动封面 key；搜索结果。B 与 C 投影完全相等；A 种子内容与远端对应字段一致（除后续预期编辑）。
9. **清理与耗时**
   - 清理输出：`objects_deleted=123 uploads_aborted=0 cleanup_elapsed_ms=7267`；清理后对象列表与 multipart 上传列表均为空（断言通过，零残留）。
   - 验收主体 `acceptance elapsed_ms=81729`；`cargo test` 总耗时 89.06s（`test result: ok. 1 passed; 0 failed; 0 ignored`）。

## 真实播放证据（macOS）

方式：使用 vendored libmpv 与真实 `PlayerActor::spawn_mpv`（`ECHO_MPV_EXTRA_OPTIONS=ao=null`），通过生产 `PlayerController::resolver` 解析客户端 SQLite 中下载后的本地原件；`LoadLibrarySong` 后等待 `Playing` 且解码出 `duration > 0`，再在播放中 `Seek(0.4)`，要求 `Playing` 且实时 position 落入 `[0.35, 0.65]`（不接受仅乐观发布的目标值），最后切换下一首并干净关闭 actor。

| 客户端/阶段 | 曲数 | 解码时长 (s) | seek 位置 (s) | 达到 Playing | 耗时 (ms) |
| --- | ---: | --- | --- | --- | ---: |
| B 离线重启（join 后） | 3 | 1.00 / 1.00 / 1.00 | 0.40 / 0.40 / 0.40 | 全部 true | 204 |
| C 离线重启（join 后） | 3 | 1.00 / 1.00 / 1.00 | 0.40 / 0.40 / 0.40 | 全部 true | 207 |
| B 第二次断网 | 4 | 1.00 / 1.00 / 1.00 / 1.00 | 0.40 / 0.40 / 0.40 / 0.40 | 全部 true | 203 |

对应共享歌曲短 ID：join 后三首为 `227eb8d1`、`25496c37`、`cdc6490e`；第二次断网新增并发导入歌曲 `c0ee29d5`。

### 平台覆盖与缺口

- **macOS：** 本次已产出上述真实播放证据。
- **Windows / Linux：** 本机无法真实运行，未验证，证据待补。测试在非 macOS 平台会显式返回 `verified=false` 并断言「未验证」，不会伪造通过；需要在对应平台接入真实 RustFS 运行本用例并记录播放结果。
- 现有 CI 平台 Gate 9.7 只校验 libmpv vendor 文件完整性与打包接线；9.8 只驱动 vendored libmpv 做真实 `MpvSys::load`/`Handle` 加载、ABI 版本与命令探针。它们不运行 `object_store_three_clients`，也不覆盖经生产 resolver 打开下载原件的播放路径，因此不能作为三客户端三平台验收通过的依据。

## 验收过程中修复的生产缺陷

1. **首发歌单封面资源路径**：原实现把封面资源构造为 `echo/assets/<digest>`，被 LibraryPath 保留目录规则拒绝。改为复用 durable 资源读取 helper（`join/initial/support.rs::local_asset`）校验长度/摘要后用 `ensure_uploaded` 上传，与 join 上传路径一致。
2. **首发成员规划重复/错配**：原成员循环位于选中歌曲循环内并遍历全部选中集合，且 `song_id` 使用外层变量，导致成员重复与错误归属（`Protocol(invalid or duplicate object-store identity)`）。改为每个选中本地歌曲只生成 `member.song_uuid == local_id` 的一个成员。
3. **join 下载行的扫描 fast-skip**：下载提交写入 trusted 文件证据，但投影行尚无扫描事实；`parse_inner` 的 trusted 分支仅按哈希匹配就 `FastSkip`，导致首次扫描后 format/duration/quality/cover 为空。现在 trusted fast-skip 额外要求 `song.format().is_some()`，未探测行走完整解析（仍复用 trusted digest 避免重复哈希）。
4. **纯文本歌词回读不一致**：`song_lyrics` 的 plain 行原先直接用 `raw_text`（含尾换行）作为 `plain_text`，而 join 侧从共享歌词资源回退时经 `parse_lrc` trim/join，导致 A 与 B/C 投影在同步覆盖层后出现尾换行差异。`lyrics_candidates` 现对 plain 行用 `parse_lrc` 推导 plain 形式，与首次扫描及 override 回退一致。
5. **暂停加载时 duration 未发布**：`duration` 属性事件曾被当作连续属性节流；`time-pos` 重放先占用节流窗口后，暂停加载不会再有 `time-pos` 事件，快照可能一直缺少时长。actor 现将 `duration` 作为离散元数据立即发布，并新增 `duration_publishes_immediately_after_a_throttled_time_pos` 回归测试。

测试侧同时修正：清理根前缀与对象前缀分离（见上）；fixture 标题（`M4A Tone`/`Flac Tone`/`Ogg Tone`）；计数器断言排序，避免依赖随机 UUID 顺序；claim owner 断言为实际上传客户端；真实播放改为播放中加载 + 实时 seek 位置窗口验证。

## 回归与静态检查（本次实际执行）

- 真实 RustFS 三客户端：1 passed，89.06s；清理零残留（见上）。
- 缺少环境变量：显式 panic 并列出 7 个必填变量（0.00s，不访问网络）。
- 默认（无 `--ignored`）：0 passed，1 ignored（不访问网络）。
- `cargo test -p echo-desktop --test object_store_runtime`：20 passed（12.89s）。
- `cargo test -p echo-desktop --test object_store_offline`：10 passed（5.77s）。
- `cargo test -p echo-desktop --test object_store_backend`：17 passed（9.64s）。
- `cargo test -p echo-core --test object_store_join`：13 passed（40.51s）。
- `cargo test -p echo-object-store --test concurrent_import`：10 passed（10.24s）。
- `cargo test --workspace --test arch`：全部 arch 测试二进制通过。
- `cargo test -p echo-desktop --lib player::actor`：118 passed（2.09s）。
- `cargo test -p echo-desktop --test player_smoke`：4 passed（11.00s）。
- `cargo fmt --all --check`：通过。
- `cargo clippy -p echo-desktop -p echo-core -p echo-object-store --all-targets --all-features -- -D warnings`：通过。
- 改动/新增 `.rs` 文件行数均 ≤ 1000。
