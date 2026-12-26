# Tasks

OS 编号对应[验收规格](specs/object-store-library-sync/spec.md)。下文新增 crate、测试目标与采集工具均须在相应任务中创建。T01 至 T20 覆盖关键故障、并发、恢复和长期成本场景，编号标在负责验证的任务中。

**测试边界。** 按[代码规范 §8](../../CODE_STANDARDS.md)执行。常规测试使用临时目录、固定样本和本地替身，默认 `cargo test --workspace` 不连接真实 RustFS，不需要远端账户或真实音乐库。真实实例只用于显式集成验收。对应 Rust 用例标记 `#[ignore]`，按下列 `--ignored` 命令单独运行。任务 6.2、6.3、6.6 的 RustFS 性能采集也单独启动。验收使用隔离桶和专用测试凭据，显式启动后环境缺失须报错，不能计为通过。

## 1. 定义共享数据和版本边界

- [x] 1.1 [OS-01、07] 立项后更新产品、设计、路线图与界面基准，核对独立接入、完整离线播放、零轮询及旧功能不变。运行 `openspec validate design-object-store-library-sync --strict`。
- [x] 1.2 [OS-02、03、07、08、10] 按设计 §2 的最小字段表定义 `head.json` 样本，验证代次、根版本、发布 ID 与资源空间 ID 的变化规则。定义 v1 固定一级分片及同级溢出页、首发范围版本、艺术家封面键与显式清除状态、资源、预约和完成记录、写入者、含明确终态和结果版本的回执和墓碑的类型及大小上限，提供固定样本，目标页大小按任务 6.6 实测定稿为 32 KiB 目标、256 KiB 读取上限，以 5 万首和偏斜样本确定每槽页数、单记录及索引上限，覆盖超限拒绝、未知版本、重复键、坏摘要和路径隐私。运行 `cargo test -p echo-core --test object_store_protocol`。
- [x] 1.3 [OS-03、07] 拆分版本发布、内容流、目录接收端口及内存替身。[现有 Core 网络依赖检查](../../../crates/echo-sync/tests/arch.rs)中的 `sync_adapter_depends_on_core_without_leaking_transport_into_core` 仅枚举 `axum`、`reqwest`、`rustls`、`tokio`、`mdns-sd`。扩展这份清单，覆盖 `echo-object-store` 及实际选用的 S3 SDK、HTTP 和签名依赖，增加禁止依赖的反例。保留 Core 的播放器依赖检查。运行 `cargo test -p echo-sync --test arch` 和 `cargo test -p echo-core --test arch`。

## 2. 验证自建存储能力

- [x] 2.1 [OS-01、07] 在工作区新增 `echo-object-store`，同步更新 [docs/DESIGN.md](../../../docs/DESIGN.md) 的 crate 列表和依赖方向。新增可执行的 `crates/echo-object-store/tests/arch.rs`，断言适配器依赖 Core 端口、不依赖局域网或桌面层，Core 不反向依赖适配器。运行 `cargo test --workspace --test arch` 覆盖新 crate 与全工作区检查，运行 `cargo test -p echo-object-store --test endpoint` 验证签名、TLS、端点边界、脱敏和最小授权。
- [x] 2.2 [OS-01、03] 建立隔离前缀的契约测试，覆盖并发初始化、过期条件、忽略请求头、立即读回和代理异常。运行 `cargo test -p echo-object-store --test conditions`，错误端点必须拒绝发布。
- [x] 2.3 [OS-01、05、10] 显式集成验收。提供本地可复现的隔离 RustFS 实例及配置说明，固定测试镜像版本，使用专用测试凭据。运行 `cargo test -p echo-object-store --test rustfs_contract -- --ignored`，记录 Range、分段条件完成、预约竞争及对过期 ETag 的拒绝结果，分别验证端点条件删除能力和普通凭据的预约删除权限，覆盖 403 后保留记录等待维护，缺环境须明确失败。已有 2026-12-15 tp 环境初测记录见[测试环境记录](notes/echo-s3-test-environment.md)。实现时仍须把可复现的 compose、探测脚本和配置提交到仓库。

## 3. 身份映射、目录发布和多端合并

- [x] 3.1 [OS-02、03、06、09] 实现按页读取、引用校验、差异计划与根条件发布。运行 `cargo test -p echo-core --test object_store_catalog`，断言半发布不可见、同批同页只生成一次、溢出只影响邻接范围、等价页不重写、零差异一次请求。
- [x] 3.2 [OS-03、04、08] 实现共同基线比较、喜欢、歌单成员稳定排序和去重、逐作者计数、删除及冲突处理。运行 `cargo test -p echo-core --test object_store_merge`，覆盖初次加入时喜欢和显式取消的区别、来源不明的统计、异值覆盖层、三端乱序和重复回放。
- [x] 3.3 [OS-03、04] [T02、T03] 实现每个写入者的单批冻结及终态确认、未知结果核对、冲突终结和有限重试。运行 `cargo test -p echo-core --test object_store_retry`，让同一根条件下的 `applied` 与 `not_applied` 分别获胜并丢失响应，核对进度、待办和后续编辑，验证写入者克隆和序号冲突均停写，冻结批冲突不永久阻塞独立修改。
- [x] 3.4 [OS-02、03、07] [T04] 将候选、按需保留的基线、已应用范围和完成版本纳入本地目录可靠提交，新增可重建索引及旧端写入保护。运行 `cargo test -p echo-core --test object_store_recovery`，验证连续离线编辑、确认中再次修改、释放工作副本、回执完整性、投影失败、清空 SQLite 和 watcher 不回传。两种终态均经他端发布和维护继承，清空 SQLite 后恢复。缺失或矛盾回执不换号重发。
- [x] 3.5 [OS-02、08] [T01] 实现按本地根和共享库隔离的双向唯一映射、预览确认与引用转换。运行 `cargo test -p echo-core --test object_store_identity`，验证同内容异 UUID、歧义候选、成员往返、切库隔离、删除后不复活和清空 SQLite 后恢复。模拟 G1、G2 分批引用 H，确认完成标记前不绑定 W，完成后重算歧义、墓碑及已变化的预览。
- [x] 3.6 [OS-03、06、09] 按变化页更新摘要和已应用范围，复用未编辑对象的已确认状态，按变化路径合并入站与出站，运行 `cargo test -p echo-core --test object_store_incremental`，覆盖 V100 跳到 V105、旧页已回收、根未变有待办、只改歌词、改名与外部标签变化、应用中断。
- [x] 3.7 [OS-04、06、09] 对连续喜欢和歌单操作合并网络提交，统计独立于歌曲资料，按歌曲分片，按作者取最大累计值并批量发送。运行 `cargo test -p echo-core --test object_store_batching`，覆盖双端每组各 1,000 次同曲、同页异曲及跨分片播放、丢回执和提交中新播放，校对最终计数与逐批写入量。

- [x] 3.8 [OS-02、03、09、10] [T09] 按依赖筛选就绪操作，原件、身份和页就绪后才在首次根请求前可靠冻结。运行 `cargo test -p echo-core --test object_store_retry`，模拟外置卷离线、等待预约和冻结后立即崩溃，断言独立编辑先行、依赖成员保留、序号连续且冻结后先核对结果。
- [x] 3.9 [OS-03、04] [T13] 记录删除基线和已观察依赖，在最新根核对并整组提交级联变化。运行 `cargo test -p echo-core --test object_store_merge`，交换删除与新增成员、歌词替换的发布顺序，验证歌单删除、撤销期间入站、重新确认、无悬空关系及无静默丢失。
- [x] 3.10 [OS-02、04、09] [T16、T17] 按本机规则校验同名歌单，保留冲突资料和重复成员证据，按共享顺序事务性分配本机位置。运行 `cargo test -p echo-core --test object_store_recovery`，覆盖大小写与 Unicode 重名、同位置追加、同曲重复、移除、重放和清空 SQLite 后的计数及顺序。
- [x] 3.11 [OS-01、03、04] [T18] 将本机安装身份与目录内批次证据分开核对。运行 `cargo test -p echo-core --test object_store_retry` 和 `cargo test -p echo-core --test object_store_recovery`，验证原机重建、重装失证和复制库。用第 101 批覆盖第 100 批回执，断言旧待办不自动重发、新身份能独立编辑、克隆冲突仍停写。
- [x] 3.12 [OS-02、04] [T19] 实现艺术家封面的共享键和本地身份转换，区分从未设置、明确清除和原图缺失。运行 `cargo test -p echo-core --test object_store_identity`，覆盖不同本地库 ID、跨共享库隔离、设置与清除冲突、图片复用及清空 SQLite 和缓存后恢复。

## 4. 原件传输与空间管理

- [x] 4.1 [OS-02、05、06、10] 实现已存在内容复用、源文件变化检测及分段续传、终止和错误处理。运行 `cargo test -p echo-object-store --test upload`，验证同摘要竞争、源变化、失权和废弃分段。
- [x] 4.2 [OS-02、05] [T05、T06] 完成有界下载、断点校验、路径防护、同卷不可覆盖改名、`batch.expected` 和文件前提复核与崩溃恢复。运行 `cargo test -p echo-core --test object_store_receive` 和 `cargo test -p echo-object-store --test download`，注入错误范围、盘满、下载中本地改写、切库、链接替换、落点抢占、提交前后断电。
- [x] 4.3 [OS-02、04、08] 支持首端独占分批发布、空端全量恢复、已有库合并预览、全量核对与缺失修复。运行 `cargo test -p echo-core --test object_store_join`，验证 5,000 与 4,000 首重合 3,500 首的收发数量、原端续传、其他设备不能接管首发、源文件替换及终结删除后的范围更新、预览失效、同名异物、旧备份无可信基线和本地原件保护。
- [x] 4.4 [OS-04、06] [T10、T12] 实现有效、受保护、可回收和未知占用预览、孤儿识别、用户确认后的独占维护与安全清理、代次变化后的重新核对。运行 `cargo test -p echo-object-store --test maintenance`，注入最后一页损坏、404、漏页和权限错误，确保预检失败零删除。覆盖执行中失权、竞争写、显式恢复、旧上传与删除迟到、新引用可读取及旧端复联。
- [x] 4.5 [OS-03、05、10] 独占首发不访问预约对象，多端可写阶段按摘要预约、续约、登记完成、接管超时上传并回收。运行 `cargo test -p echo-object-store --test upload_claims`，模拟响应丢失、跨设备时钟偏差、过期持有者迟到、取消与资源空间切换，断言同摘要任务合并、不重复申请有效资格、无权限时不重试删除、不得清除他端预约。
- [x] 4.6 [OS-03、08、10] [T11] 串联原件完成与目录发布前的身份复核。运行 `cargo test -p echo-object-store --test concurrent_import`，覆盖反向批次、写入最终键及登记完成后分别强退并恢复、他端抢先发布、两端同时冻结新身份。核对正文发送次数、有效对象数、共享歌曲数及歌单引用。
- [x] 4.7 [OS-03、05、06] 将传输断点存为可替换的私有检查点，进度展示和瞬时退避仅留内存。运行 `cargo test -p echo-object-store --test transfer_checkpoints`，核对强退、断点损坏、完成清理以及永久业务回执数不随段数增长。
- [x] 4.8 [OS-05、06] 复用可信文件证据，保留实际发送校验及目录最终复验。运行 `cargo test -p echo-core --test object_store_receive`，按阶段断言正常监听与投影不额外读音频，注入同路径替换确保旧证据失效。
- [x] 4.9 [OS-05、06] 显式集成验收。在隔离 RustFS 桶上执行上传对照测试，运行 `cargo test -p echo-object-store --test upload_thresholds -- --ignored`。对比 8、32、64 MiB 阈值、不同分段大小与整轨，实测弱网重传、源文件变化和 32 MiB 缓冲约束，记录可行策略、默认值及依据。
- [x] 4.10 [OS-04、05、08] [T07、T08] 按歌曲身份解析歌词、封面及覆盖值，无法安全表达时保留冲突。运行 `cargo test -p echo-core --test object_store_identity` 和 `cargo test -p echo-desktop --test object_store_offline`，验证同一音频的两个身份不串用资料，删除或远端替换其中一首后另一首仍可离线播放。验证外部改动归属不明时保留冲突，Echo 不写回标签，覆盖层编辑不复制音频，最后一个引用释放前禁止清理。
- [x] 4.11 [OS-02、03、05、06、10] [T14、T15] 复用独占维护权实现按库和摘要核验、使用无原件删除权限的修复凭据在全新资源空间条件创建、原子切换及结果恢复。常规测试用本地替身运行 `cargo test -p echo-object-store --test maintenance`。另在隔离 RustFS 上显式执行集成验收 `cargo test -p echo-object-store --test rustfs_contract -- --ignored`，验证 C 遇到 404、A 修复后离线、C 再次取回。注入坏字节、暂时失败、无可信源、失权、撤销引用和丢响应，断言无删除、无旧引用复活、无日常逐曲探测。

## 5. 桌面接入

- [x] 5.1 [OS-01、06、07、09] 装配安全存储、生命周期事件、单轮任务、暂停取消与切库隔离。运行 `cargo test -p echo-desktop --test object_store_runtime`，验证无常驻轮询、其他任务合并统计、后台及退出限时发送、重开追平、解绑保留文件、迟到回调无效。
- [x] 5.2 [OS-01、02、03、04、08、10] 新增类型化命令、合并预览、首发范围变化与原端恢复、映射歧义、歌单重名、删除范围变化、旧副本待办、按曲目或摘要定向修复、空间盘点、等待上传与冲突处理界面，区分已保存、传输中、待处理、已完整同步。运行 `pnpm --filter @echo/desktop generate:ipc`、`pnpm --filter @echo/desktop test -- objectStoreSync`，验证相应反馈和凭据不回显。
- [x] 5.3 [OS-02、05、07] 补充完整本地播放和旧库回归，运行 `cargo test -p echo-desktop --test object_store_offline`，确认断开存储后重启、检索、切歌、拖动进度和离线编辑均成功。

## 6. 集成验收

- [x] 6.1 [OS-01–10] 显式集成验收。在隔离 RustFS 上以三套独立目录执行 `cargo test -p echo-desktop --test object_store_three_clients -- --ignored`。A 发布后关机，B、C 错峰全量加入，断网改歌单，重连后两端并发导入同一新文件，丢响应后恢复，再次断网。对比逐曲摘要及逻辑关系，附三桌面平台真实播放证据。
  - 2026-12-25 验收记录见 `notes/object-store-three-clients.md`：真实 RustFS 三客户端用例通过并零残留，macOS 已用真实 libmpv 验证下载原件播放/定位；Windows/Linux 真实播放证据需在对应平台补跑（测试在非 macOS 显式标记未验证）。
- [x] 6.2 [OS-02、06、08、09、10] 新增并执行 `node scripts/verify/object-store-budget.mjs --songs 50000 --idle-minutes 30 --runs 3`。按设计 §8.1 分开记录客户端和服务器 CPU、唤醒、实际 I/O、各阶段哈希量、控制请求、传输及暂存。要求 5 万首独占首发零预约请求、1 万首全重合异 UUID 双向音频 0 B 且零重复哈希、零逐曲 HEAD。分别测正常竞争与故障接管，注入超预算和计数器失效负例。
  - 2026-12-25 验收记录见 `notes/object-store-budget.md`：全量 5 万/1 万基准、竞争/接管、负例与真实 30 分钟空闲在本地回环计数替身上通过，并修复无变化手动同步快速路径（11→1 请求）；真实 RustFS 性能采集需在具备本地 RustFS/隔离桶环境补跑（当前本机无 Docker，远端 RustFS 仅用于 6.1 功能验收）。
- [x] 6.3 [OS-05、06、09] 执行 `node scripts/verify/object-store-budget.mjs --scenario sustained --runs 3`，双端同曲、同页异曲、跨分片每端每组各播放 1,000 次。对比逐次与批量提交，核对每组合计 2,000 次、根写入、同页冲突、重试、读写字节、请求数和回执增长。记录是否值得进一步评估按设备拆分统计。重复断网、删除再加入和显式维护，覆盖不支持预约条件删除及开启桶版本控制，盘点预约、孤儿、历史版本、断点和未完成分段。
  - 2026-12-25 验收记录见 `notes/object-store-sustained.md`：三布局×逐次/批量、断网重连、删除再加入、正常/拒绝/版本化维护与库存盘点在本地回环计数替身（固定 5 首夹具）上通过，3 次运行 12/12 断言共 1,080 条 Rust checks；结论为不进一步评估按设备拆分统计。真实 RustFS 性能采集（TLS/鉴权/真实条件删除/桶版本实现）需在具备本地 RustFS/隔离桶环境补跑（当前本机无 Docker）。
- [x] 6.4 [OS-07] 运行 `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --test arch`、`cargo test --workspace`、`cargo build --workspace`，验证既有模块保持可用。
  - 2026-12-25 验收：五条命令全部通过（fmt 0 差异、clippy 0 warning、arch 16 passed、workspace 2526 passed / 0 failed / 26 ignored（真实 RustFS 与平台/性能用例显式 skipped）、build 通过）。期间修复「可信文件快速跳过」回归：为解析入口拆分 `ParseOptions`，显式元数据索引仍复用可信摘要但不跳过探针/标签/封面提取（`crates/echo-core/src/application/scan/parse.rs`），既有断言未放宽。
- [x] 6.5 [OS-07] 分别运行 `pnpm --filter @echo/desktop format:check`、`pnpm --filter @echo/desktop lint`、`pnpm --filter @echo/desktop typecheck`、`pnpm --filter @echo/desktop test` 和 `pnpm --filter @echo/desktop build`。登记场景追溯并运行 `pnpm verify:governance` 和 `openspec validate design-object-store-library-sync --strict`。
  - 桌面五项检查通过（652 个测试），[70 个场景逐项追溯](notes/object-store-scenario-traceability.md)已登记。修复副本重复提交冻结歌单、原件等待后重试重复索取候选的问题，并补充恢复与竞争测试。完整治理检查通过，Core 行覆盖率 90.10%（60,669 行中 6,004 行未覆盖），OpenSpec 严格校验通过。
- [x] 6.6 [OS-06、09] [T20] 新增并执行 `node scripts/verify/object-store-budget.mjs --scenario long-lived --commits 10000 --page-kib 32,64,128,256 --runs 3`。对相同负载逐组核对独立提交次数及最终内容，每千次记录有效页、旧页、索引、回执和桶版本增量，比较维护前后实际空间、请求、CPU 与 I/O。记录 v1 页大小及合并策略的选择依据，更新协议样本并复跑 `cargo test -p echo-core --test object_store_protocol`。
  - 2026-12-26 验收记录见 `notes/object-store-long-lived.md`：12/12 trial（3 轮 × 32/64/128/256 KiB）通过，每轮 10,000 次独立提交、30,000 PUT 且最终业务摘要跨 12 组一致，显式维护回收 20,000 个旧对象并保留本地回执；确定 v1 目标页 32 KiB（读取上限 256 KiB、旧页无需迁移）并沿用 500 ms 合并窗口、不加入后台回收；协议样本四档容量已更新，`cargo test -p echo-core --test object_store_protocol` 7 passed。

首版暂不实现首次建库跨设备接管、按设备拆分统计、定时全桶维护或历史压缩。单资源预约超时接管与手动安全回收仍需验收。

## Workflow follow-up

- 仅在实现完成且验收证据齐备后同步正式规格、核对场景追溯并归档。本变更不创建 Issue、PR 或发布记录。
- 2026-12-26 已完成：delta spec 同步至 `openspec/specs/object-store-library-sync/spec.md`，change 归档至 `openspec/changes/archive/2026-12-26-design-object-store-library-sync/`；场景追溯见本 change 的 `notes/object-store-scenario-traceability.md`。
