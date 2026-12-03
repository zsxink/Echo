# Tasks

## 1. 流程准备

- [ ] 1.1 创建中文 GitHub Issue，标题形如「修复：局域网同步导致启动慢、设置卡顿与客户端界面阻塞」，正文写明三个症状（主机端启动慢、打开设置卡、Windows 从设备端界面卡且事务多）、本 change 的实测证据（启动日志间隔 0.2–0.78 s → 2.91–31.43 s；`verified_files::verify` 1,528 ms / 11,304 文件；`advance_rejected_local_mutations` 408 行 16.9 ms 且在逐条确认循环内被重复调用）与验收标准（见 `specs/`）。验证：issue 中可查到编号并被回填到本 change。
- [ ] 1.2 从 `main` 切出独立分支 `fix/make-lan-sync-non-blocking`，并确认未直接改动 `main`。验证：`git branch --show-current` 输出该分支，且 `git log main..HEAD` 为空。
- [ ] 1.3 在 issue 正文中回填分支名、change 名 `make-lan-sync-non-blocking` 与本文件的任务清单链接。验证：issue 正文包含三者。

## 2. 启动及同步分段计时（先测量，再改行为）

- [ ] 2.1 在 `apps/desktop/src-tauri/src/main.rs` 的 `wire_composition` 内为 `assemble`、启动恢复、恢复会话建立三段各加一处 `tracing::info` 计时，字段只含阶段名与毫秒数，不得包含绝对路径或文件内容。验证：`cargo test -p echo-app` 通过，且新计时事件出现在诊断日志文件中。
- [ ] 2.2 核对新增日志字段是否符合 `docs/LOGGING.md` §2.1 的字段约定；如引入新字段名，补充该表。验证：`docs/LOGGING.md` 的字段表与实际 `tracing` 字段一致。
- [ ] 2.3 在**打包版**（非 `tauri dev` 的 debug 构建）上采集一次启动计时，并把分段耗时贴到 issue，明确「同步会话恢复占多少」是实测还是推断。验证：issue 中有打包版的分段耗时数据，并标注了构建形态。

- [ ] 2.4 为写者入队等待、执行、SQLite 事务、远端页纯链校验和目录提交分别记录时长，标明媒体或元数据路径及批量大小。按设计中的性能验收协议在行为改动前采集打包版基线，记录两类积压的吞吐、收藏与查询延迟以及播放表现。验证：issue 包含试验条件、样本和各阶段统计，日志字段通过 2.2 的核对。

## 3. 恢复状态查询只读持久化水位

- [ ] 3.1 在 `crates/echo-core/src/application/ports/durability.rs` 的 `LibraryDurabilityPort` 上新增只读方法，返回资料库持久化头部序号；语义与 `LibraryReplay::head()` 一致（取覆盖检查点序号与活动事务标记序号的最大值）。验证：新增端口方法的默认实现与文件系统实现都存在，`cargo test -p echo-core --all-features` 通过。
- [ ] 3.2 在 `crates/echo-core/src/infrastructure/filesystem/durability.rs` 实现该方法：只读取覆盖检查点与各活动事务的 `committed.json` 标记，**不解析 redo 正文、不校验物化字节、不写目录**。验证：新增单元测试断言该方法不调用 `verified_files::verify`，且在存在未物化提交时仍返回正确序号；`cargo test -p echo-core --all-features durability` 通过。
- [ ] 3.3 在 `crates/echo-desktop/src/runtime/services/recovery.rs` 的 `library_recovery_status` 中改用新方法取代 `durable.recover(root)?.head()`。验证：新增测试断言只读查询不产生目录写入、不推进水位、不新增提交；`cargo test -p echo-desktop --all-features recovery` 通过。
- [ ] 3.4 在 `apps/desktop/src-tauri/src/commands.rs` 把 `library_recovery_status` 由同步 `pub fn` 改为异步命令（磁盘 IO 走后台执行），保持 DTO 与错误语义不变。验证：`cargo test -p echo-app` 通过，IPC 契约测试（生成的 `ipc-types.generated.ts`）无变化。

## 4. 同步周期改走增量追赶

- [ ] 4.1 在 `crates/echo-core/src/application/library_recovery.rs` 为同步周期引入增量追赶入口，调用端口上已有的 `catch_up_projection`（`verify_materialized_files = false`），而不是 `recover`。验证：新增测试断言同步周期路径不执行全库物化字节校验；`cargo test -p echo-core --all-features library_recovery` 通过。
- [ ] 4.2 在 `apps/desktop/src-tauri/src/sync_provisioner/saved_state.rs` 把同步周期使用的主机/从设备两侧追赶切到 4.1 的增量入口；用户显式恢复入口（`retry_library_projection`）保持严格语义不变。验证：新增桌面测试断言同步周期不触发严格恢复、显式恢复仍触发；`cargo test -p echo-app sync_provisioner` 通过。

## 5. 已终结记录检查移出逐条确认循环

- [ ] 5.1 在 `apps/desktop/src-tauri/src/sync_provisioner.rs` 的 `confirm_local` 中移除逐条 mutation 循环体内的 `advance_rejected_local_mutations()` 调用，只在进入循环前执行一次（必要时在批与批之间重做）。验证：新增测试断言一批 N 条待确认变更时该扫描的执行次数不随 N 增长；`cargo test -p echo-app sync_provisioner` 通过。
- [ ] 5.2 确认被拒绝记录的生命周期未被改变：仍然只由新的 mutation 取代，不复活为 `pending`，来源游标仍按连续已终结行推进。验证：`cargo test -p echo-core --all-features sync_queue` 通过，既有拒绝语义测试保持绿。

## 6. 缩短客户端同步占用写者的时间

- [ ] 6.1 把从设备侧发布单个媒体文件的完整路径（`resource_publication.rs` 的 `prepare` → `stage` → `resume`/`publish_item` → `journal.finish`）写进模块注释，逐段标明它是写事务、目录可靠提交还是媒体 IO，并标注目录提交当前发生在 SQLite 写锁持有期间。验证：注释与 `crates/echo-core/src/infrastructure/sqlite/sync/remote_resources.rs`、`sqlite/sync/durability/commit.rs` 的实际调用顺序一致。
- [ ] 6.2 在后台发布路径提交目录，释放目录串行边界后再排队落库，按 D5 复核目录提交依据、当前绑定、发布声明与状态。验证：用可控的刷盘阻塞点证明此时没有 SQLite 写事务且独立写者请求可以完成；覆盖并发解绑或声明替换、目录已提交但落库前退出，以及重放无重复资源；`cargo test -p echo-core --all-features sync::remote_resources` 与 `cargo test -p echo-app sync_provisioner` 通过。
- [ ] 6.3 把结果落库按既有批次边界（`RESOURCE_PUBLICATION_BATCH_OBJECTS`）聚合：目录提交仍按对象保留，结果落库由每批一次事务承载；实现上参考 `sync/sync_apply.rs` 的「一个 IMMEDIATE 事务内应用多个远端提交」写法。验证：新增测试断言一批 N 个对象只产生一次落库事务，且对象顺序与可恢复语义不变；`cargo test -p echo-app sync_provisioner::tests::batch_publication` 通过。
- [ ] 6.4 收敛同一份媒体字节的整文件哈希次数：当前 `verify_complete`、`stage_stream`、`publish_item` 的两次比对、`resume` 终验与 `cleanup_completed_staging` 各自整文件哈希一次。验证：新增测试断言单份字节在一轮发布中的整体读取次数有固定上限，且哈希结果与既有校验结论一致；`cargo test -p echo-app sync_provisioner` 通过。
- [ ] 6.5 确认断点续传与崩溃恢复语义不变：每个媒体文件仍有独立目录提交与可恢复 journal，重放不产生第二份资源，目录已提交而结果未落库时重启可由目录事实补齐。验证：`cargo test -p echo-app sync_provisioner::tests::embedded_resources` 与既有续传/缓存测试通过。

- [ ] 6.6 将 `sync_apply.rs` 的纯链校验移到写者请求之前，同一份已校验数据交给事务应用。保持空页读连接路径，在事务内复核当前绑定、持久游标与重放记录，并原子提交远端数据和游标。验证：测试坏页不进入写者，校验后绑定或游标变化仍由事务正确处理，完全一致的重放、分叉和回滚语义保持正确；`cargo test -p echo-core --all-features sync_apply` 通过。

## 7. 设置界面只挂载已激活面板

- [ ] 7.1 把 `apps/desktop/src/features/settings/SettingsView.tsx` 中用 `hidden` 属性切换的面板改为条件渲染，只挂载当前激活的面板。验证：新增组件测试断言切换到「同步」时通用面板的 `library_recovery_status` 未被调用；`pnpm --filter @echo/desktop test -- --run SettingsView` 通过。
- [ ] 7.2 逐个核对被改为按需挂载的面板的副作用清理：轮询定时器与事件订阅必须在卸载时清理，不得泄漏或重复注册。验证：新增组件测试断言反复切换面板后定时器数量不增长；`pnpm --filter @echo/desktop test -- --run` 通过。
- [ ] 7.3 把 `apps/desktop/src-tauri/src/sync_commands.rs` 的 `sync_conflicts` 改为异步命令，并把逐条冲突的单查询改为批量查询；`apps/desktop/src/features/sync/SyncConflictsPanel.tsx` 的冲突正文序列化结果做记忆化。验证：新增测试断言冲突条数增加时数据库查询次数不随之线性增长；`cargo test -p echo-app` 与 `pnpm --filter @echo/desktop test -- --run SyncConflictsPanel` 通过。

## 8. 播放计数上报改走增量追赶

- [ ] 8.1 在 `crates/echo-desktop/src/runtime/player/recorder.rs` 的 `CorePlaybackRecorder::attempt` 中，把两处 `directory.recover(entry.root)`（证明阶段与计数后二次证明阶段）改为调用 4.1 新增的增量追赶入口，不触发严格恢复。验证：新增测试断言播放计数路径不执行全库物化字节校验；`cargo test -p echo-desktop --all-features recorder` 通过。
- [ ] 8.2 确认增量路径对尚未投影的播放事件的处理语义：若增量视图里还看不到该 session，按既有 `PlaybackRetryReason::NotSaved` / `SavedPendingProjection` 退避重试，不产生重复计数、不误判为永久失败。验证：新增测试模拟「事件写入后立即查询」与「已投影后查询」两种时序，断言最终都能收敛且不重复计数；`cargo test -p echo-desktop --all-features recorder` 通过。
- [ ] 8.3 确认用户显式恢复路径（`retry_library_projection`）与启动路径不受影响，仍走严格 `recover`。验证：既有严格恢复相关测试保持绿；新增一条断言用户显式恢复入口未被本任务改动覆盖。

## 9. Windows 物化文件校验复用已验证的祖先目录

- [ ] 9.1 在 `crates/echo-core/src/infrastructure/filesystem/durability/verified_files.rs` 的 `#[cfg(not(unix))]` 分支中，按 `BTreeMap` 已排序的路径顺序复用公共前缀的祖先目录验证结果（不重复调用 `symlink_metadata` / `canonicalize`），结构对齐 `#[cfg(unix)]` 分支的 `stack`；不引入新依赖或 unsafe 代码。验证：新增单元测试断言同一祖先目录在一次 `verify` 调用内只被解析一次；`cargo test -p echo-core --all-features verified_files` 在 Windows 上通过。
- [ ] 9.2 核实 `std::os::windows::fs::MetadataExt`（`file_index` / `volume_serial_number`）在目标工具链与目标文件系统（含网络盘）上的可用性，用于复用前的目录身份核验；若不可用，记录退化方案（路径匹配 + 收尾统一复核）并更新 D10 的 Open Question。验证：设计文档（`design.md` D10）包含最终选型结论。
- [ ] 9.3 为 Windows 分支补一个与现有 `#[ignore] compare_checkpoint_verification_paths` 对等的基准测试，采集改造前后的耗时对比，贴到 issue。验证：基准测试可重复运行，数据已记录。
- [ ] 9.4 在 `verify()` 返回前对本次调用涉及的全部祖先目录做一次收尾复核（对齐 Unix 分支 `before_audit` 之后的二次核验），防止目录在校验窗口内被替换。验证：新增测试模拟校验期间目录被重命名/替换，断言校验失败而不是静默通过。

## 10. 主机确认路径改走增量追赶

- [ ] 10.1 在 `crates/echo-core/src/infrastructure/sqlite/sync/durability/commit.rs` 的 `project_directory_head` 中，把非 `Remote` 来源（`ChangeOrigin::HostConfirmation`）的 `durability.recover(root)` 改为 `catch_up_projection`（`verify_materialized_files = false`，保留 materialization），使确认批次不在写事务内做整库物化字节校验。验证：新增测试断言主机确认路径不执行全库物化字节校验、仍推进水位与投影；`cargo test -p echo-core --all-features sync::durability` 通过。
- [ ] 10.2 核对 `durability.commit` 在 `HostConfirmation` 路径上的严格恢复入口（`begin_edit(..., verify_materialized_files = true, ...)`）：确认批次只保留目录 journal 提交与 materialization，不重复审计既有字节；若 `commit` 内部无法区分来源，通过端口参数或新增入口区分，不在调用方绕过。验证：`cargo test -p echo-core --all-features durability` 与 `cargo test -p echo-app sync_provisioner` 通过。
- [ ] 10.3 确认 LD-02/LD-06 语义不变：启动与用户显式恢复仍走严格 `recover`；同步周期与主机确认使用增量路径。验证：既有严格恢复测试保持绿；新增断言主机确认与同步周期不触发严格恢复、显式恢复仍触发。
- [ ] 10.4 在 2.4 的计时中显式区分主机确认批次（`stage_confirmation_at` / `mark_published`），在打包版主机上采集一次 512 条积压的确认耗时，作为 10.1 改造前后的对照。验证：issue 中有主机角色打包版的分段耗时数据与构建形态。

## 11. 集成验证

- [ ] 11.1 运行格式化与静态检查：`cargo fmt --all --check` 与 `cargo clippy --workspace --all-targets --all-features -- -D warnings` 均通过。
- [ ] 11.2 运行受影响 crate 的完整测试：`cargo test -p echo-core --all-features`、`cargo test -p echo-desktop --all-features`、`cargo test -p echo-app` 全部通过；若本机资源允许再跑 `cargo test --workspace`，失败时先核对基线再判断是否为本次引入。
- [ ] 11.3 运行前端检查：`pnpm --filter @echo/desktop format:check`、`lint`、`typecheck`、`test -- --run`、`build` 全部通过。
- [ ] 11.4 运行项目治理门禁：`pnpm verify:governance` 通过；若因测试文件路径或模块层级变化导致门禁失败，回填新路径后重跑，并区分本次引入与既有基线问题。
- [ ] 11.5 运行规格校验：`openspec validate --all --strict` 通过。
- [ ] 11.6 在打包版上复测一次：启动到首屏可交互的耗时、打开设置到可交互的耗时、同步期间本地收藏写入的响应、播放计数上报的平均耗时，确认与 2.3 的基线数据形成对照，并把结果贴到 issue。

- [ ] 11.7 按设计中的性能验收协议在新版打包版复跑 2.4，核对媒体及纯元数据耗时、两类同步写者执行 P95、收藏保存与曲库查询 P95 和持续播放表现，并复验在线增量传播。验证：issue 记录原始样本、前后对照及逐项达标结论。

## Workflow follow-up

- 同步本 change 的 delta spec（`lan-library-sync`、`library-durability`）到 `openspec/specs/` 对应能力。
- 按 `openspec-archive-change` 流程归档本 change；归档完成前不创建 PR。
- 创建关联上述 Issue 的中文 Pull Request，PR 正文附上 2.3 / 2.4 / 11.6 / 11.7 的计时对照与各验证命令的通过证据；不直接推送 `main`。
