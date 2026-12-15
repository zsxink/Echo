# Tasks

本清单供草案获批后实施。OS 编号对应[验收规格](specs/object-store-library-sync/spec.md)。下文新增 crate、测试目标与采集工具均须在相应任务中创建。当前仅进行规格校验。

## 1. 定义共享数据和版本边界

- [ ] 1.1 [OS-01、07] 立项后更新产品、设计、路线图与界面基准，核对独立接入、完整离线播放、零轮询及旧功能不变。运行 `openspec validate design-object-store-library-sync --strict`。
- [ ] 1.2 [OS-02、07、08、10] 定义 v1 固定一级分片及同级溢出页、首发范围版本、资源、预约和完成记录、写入者、回执和墓碑的类型及大小上限，提供固定样本，以 5 万首和偏斜样本确定每槽页数、单记录及索引上限，覆盖超限拒绝、未知版本、重复键、坏摘要和路径隐私。运行 `cargo test -p echo-core --test object_store_protocol`。
- [ ] 1.3 [OS-03、07] 拆分版本发布、内容流、目录接收端口及内存替身，增加 Core 无网络与播放器依赖的架构断言。运行 `cargo test -p echo-core --test arch`。

## 2. 验证自建存储能力

- [ ] 2.1 [OS-01、07] 在工作区新增独立 echo-object-store 适配器与分层测试，验证签名、TLS、端点边界、脱敏和最小授权。运行 `cargo test -p echo-object-store --test arch` 及 `cargo test -p echo-object-store --test endpoint`。
- [ ] 2.2 [OS-01、03] 建立隔离前缀的契约测试，覆盖并发初始化、过期条件、忽略请求头、立即读回和代理异常。运行 `cargo test -p echo-object-store --test conditions`，错误端点必须拒绝发布。
- [ ] 2.3 [OS-01、05、10] 增加本地可复现的 RustFS 测试环境和配置说明，固定测试镜像版本，使用专用测试凭据。运行 `cargo test -p echo-object-store --test rustfs_contract -- --ignored`，记录 Range、分段条件完成、预约竞争及对过期 ETag 的拒绝结果，分别记录条件删除能力与不支持时的回收路径，缺环境须明确失败。已有 2026-12-15 tp 环境初测记录见[测试环境记录](notes/echo-s3-test-environment.md)；实现时仍须把可复现的 compose、探测脚本和配置提交到仓库。

## 3. 身份映射、目录发布和多端合并

- [ ] 3.1 [OS-02、03、06、09] 实现按页读取、引用校验、差异计划与根条件发布。运行 `cargo test -p echo-core --test object_store_catalog`，断言半发布不可见、同批同页只生成一次、溢出只影响邻接范围、等价页不重写、零差异一次请求。
- [ ] 3.2 [OS-03、04、08] 实现共同基线比较、喜欢、歌单成员稳定排序和去重、逐作者计数、删除及冲突处理。运行 `cargo test -p echo-core --test object_store_merge`，覆盖初次加入时喜欢和显式取消的区别、来源不明的统计、异值覆盖层、三端乱序和重复回放。
- [ ] 3.3 [OS-03、04] 实现单写入者批次确认、未知结果核对、冲突终结和有限重试。运行 `cargo test -p echo-core --test object_store_retry`，验证回执丢失后他端再次发布、写入者克隆和序号冲突均不重复生效，冻结批冲突不永久阻塞独立修改。
- [ ] 3.4 [OS-02、03、07] 将候选、按需保留的基线、已应用范围和完成版本纳入本地目录可靠提交，新增可重建索引及旧端写入保护。运行 `cargo test -p echo-core --test object_store_recovery`，验证连续离线编辑、确认中再次修改、释放工作副本、回执完整性、投影失败、清空 SQLite 和 watcher 不回传。
- [ ] 3.5 [OS-02、08] 实现按本地根和共享库隔离的双向唯一映射、预览确认与引用转换。运行 `cargo test -p echo-core --test object_store_identity`，验证同内容异 UUID、歧义候选、成员往返、切库隔离、删除后不复活和清空 SQLite 后恢复。
- [ ] 3.6 [OS-03、06、09] 按变化页更新摘要和已应用范围，复用未编辑对象的已确认状态，按变化路径合并入站与出站，运行 `cargo test -p echo-core --test object_store_incremental`，覆盖 V100 跳到 V105、旧页已回收、根未变有待办、只改歌词、改名与文件写回、应用中断。
- [ ] 3.7 [OS-04、06、09] 对连续喜欢和歌单操作合并网络提交，统计按作者和歌曲独立分片、累计后批量发送。运行 `cargo test -p echo-core --test object_store_batching`，覆盖 1,000 次同曲及跨分片播放、丢回执和提交中新播放，校对最终计数与逐批写入量。

## 4. 原件传输与空间管理

- [ ] 4.1 [OS-02、05、06、10] 实现已存在内容复用、源文件变化检测及分段续传、终止和错误处理。运行 `cargo test -p echo-object-store --test upload`，验证同摘要竞争、源变化、失权和废弃分段。
- [ ] 4.2 [OS-02、05] 完成有界下载、断点校验、路径防护、同卷发布与崩溃恢复。运行 `cargo test -p echo-core --test object_store_receive` 和 `cargo test -p echo-object-store --test download`，注入错误范围、盘满、链接替换、提交前后断电。
- [ ] 4.3 [OS-02、04、08] 支持首端独占分批发布、空端全量恢复、已有库合并预览、全量核对与缺失修复。运行 `cargo test -p echo-core --test object_store_join`，验证 5,000 与 4,000 首重合 3,500 首的收发数量、原端续传、其他设备不能接管首发、源文件替换及终结删除后的范围更新、预览失效、同名异物、旧备份无可信基线和本地原件保护。
- [ ] 4.4 [OS-04、06] 实现有效、受保护、可回收和未知占用预览、孤儿识别、用户确认后的独占维护与安全清理、代次变化后的重新核对。运行 `cargo test -p echo-object-store --test maintenance`，覆盖竞争写、维护中断、迟到删除、旧端复联和误删保护。
- [ ] 4.5 [OS-03、05、10] 独占首发不访问预约对象，多端可写阶段按摘要预约、续约、登记完成、接管超时上传并回收。运行 `cargo test -p echo-object-store --test upload_claims`，模拟响应丢失、跨设备时钟偏差、过期持有者迟到、取消与空间切换，断言不得清除他端预约。
- [ ] 4.6 [OS-03、08、10] 串联原件完成与目录发布前的身份复核。运行 `cargo test -p echo-object-store --test concurrent_import`，覆盖反向批次、原件已就绪但尚未发布、两端同时冻结新身份。核对正文发送次数、有效对象数、共享歌曲数及歌单引用。
- [ ] 4.7 [OS-03、05、06] 将传输断点存为可替换的私有检查点，进度展示和瞬时退避仅留内存。运行 `cargo test -p echo-object-store --test transfer_checkpoints`，核对强退、断点损坏、完成清理以及永久业务回执数不随段数增长。
- [ ] 4.8 [OS-05、06] 复用可信文件证据，保留实际发送校验及目录最终复验。运行 `cargo test -p echo-core --test object_store_receive`，按阶段断言正常监听与投影不额外读音频，注入同路径替换确保旧证据失效。
- [ ] 4.9 [OS-05、06] 建立隔离桶上传对照测试，运行 `cargo test -p echo-object-store --test upload_thresholds -- --ignored`。对比 8、32、64 MiB 阈值、不同分段大小与整轨，实测弱网重传、源文件变化和 32 MiB 缓冲约束，记录可行策略、默认值及依据。

## 5. 桌面接入

- [ ] 5.1 [OS-01、06、07、09] 装配安全存储、生命周期事件、单轮任务、暂停取消与切库隔离。运行 `cargo test -p echo-desktop --test object_store_runtime`，验证无常驻轮询、其他任务合并统计、后台及退出限时发送、重开追平、解绑保留文件、迟到回调无效。
- [ ] 5.2 [OS-01、02、04、08、10] 新增类型化命令、合并预览、首发范围变化与原端恢复、映射歧义、空间盘点、等待上传与冲突处理界面，区分已保存、传输中、待处理、已完整同步。运行 `pnpm --filter @echo/desktop generate:ipc`、`pnpm --filter @echo/desktop test -- objectStoreSync`，验证相应反馈和凭据不回显。
- [ ] 5.3 [OS-02、05、07] 补充完整本地播放和旧库回归，运行 `cargo test -p echo-desktop --test object_store_offline`，确认断开存储后重启、检索、切歌、拖动进度和离线编辑均成功。

## 6. 集成验收

- [ ] 6.1 [OS-01–10] 在隔离 RustFS 上以三套独立目录执行 `cargo test -p echo-desktop --test object_store_three_clients -- --ignored`。A 发布后关机，B、C 错峰全量加入，断网改歌单，重连后两端并发导入同一新文件，丢响应后恢复，再次断网。对比逐曲摘要及逻辑关系，附三桌面平台真实播放证据。
- [ ] 6.2 [OS-02、06、08、09、10] 新增并执行 `node scripts/verify/object-store-budget.mjs --songs 50000 --idle-minutes 30 --runs 3`。按设计 §8.1 分开记录客户端和服务器 CPU、唤醒、实际 I/O、各阶段哈希量、控制请求、传输及暂存。要求 5 万首独占首发零预约请求、1 万首全重合异 UUID 双向音频 0 B 且零重复哈希、零逐曲 HEAD。分别测正常竞争与故障接管，注入超预算和计数器失效负例。
- [ ] 6.3 [OS-05、06、09] 执行 `node scripts/verify/object-store-budget.mjs --scenario sustained --runs 3`，对比逐次与批量提交 1,000 次播放后的计数、根写入、目录字节和回执增长。重复断网、删除再加入和显式维护，覆盖不支持预约条件删除及开启桶版本控制，盘点预约、孤儿、历史版本、断点和未完成分段。
- [ ] 6.4 [OS-07] 运行 `cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --test arch`、`cargo test --workspace`、`cargo build --workspace`，验证既有模块保持可用。
- [ ] 6.5 [OS-07] 分别运行 `pnpm --filter @echo/desktop format:check`、`pnpm --filter @echo/desktop lint`、`pnpm --filter @echo/desktop typecheck`、`pnpm --filter @echo/desktop test` 和 `pnpm --filter @echo/desktop build`。登记场景追溯并运行 `pnpm verify:governance` 和 `openspec validate design-object-store-library-sync --strict`。

首版暂不实现首次建库跨设备接管、定时全桶维护或历史压缩。单资源预约超时接管与手动安全回收仍需验收。

## Workflow follow-up

- 仅在实现完成且验收证据齐备后同步正式规格、核对场景追溯并归档。此草案不创建 Issue、PR 或发布记录。
