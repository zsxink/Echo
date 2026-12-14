# Tasks

## 1. 流程准备

- [ ] 1.1 创建中文 GitHub Issue，标题形如「修复：局域网同步导致启动慢、设置卡顿与客户端界面阻塞」，正文写明三个症状（主机端启动慢、打开设置卡、Windows 从设备端界面卡且事务多）、本 change 的实测证据（启动日志间隔 0.2–0.78 s → 2.91–31.43 s；`verified_files::verify` 1,528 ms / 11,304 文件；`advance_rejected_local_mutations` 408 行 16.9 ms 且在逐条确认循环内被重复调用）与验收标准（见 `specs/`）。验证：issue 中可查到编号并被回填到本 change。
- [ ] 1.2 从 `main` 切出独立分支 `fix/make-lan-sync-non-blocking`，并确认未直接改动 `main`。验证：`git branch --show-current` 输出该分支，且 `git log main..HEAD` 为空。
- [ ] 1.3 在 issue 正文中回填分支名、change 名 `make-lan-sync-non-blocking` 与本文件的任务清单链接。验证：issue 正文包含三者。

## 2. 启动分段计时（先测量，再改行为）

- [ ] 2.1 在 `apps/desktop/src-tauri/src/main.rs` 的 `wire_composition` 内为 `assemble`、启动恢复、恢复会话建立三段各加一处 `tracing::info` 计时，字段只含阶段名与毫秒数，不得包含绝对路径或文件内容。验证：`cargo test -p echo-app` 通过，且新计时事件出现在诊断日志文件中。
- [ ] 2.2 核对新增日志字段是否符合 `docs/LOGGING.md` §2.1 的字段约定；如引入新字段名，补充该表。验证：`docs/LOGGING.md` 的字段表与实际 `tracing` 字段一致。
- [ ] 2.3 在**打包版**（非 `tauri dev` 的 debug 构建）上采集一次启动计时，并把分段耗时贴到 issue，明确「同步会话恢复占多少」是实测还是推断。验证：issue 中有打包版的分段耗时数据，并标注了构建形态。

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

## 6. 客户端媒体发布有界批量，目录提交移出写事务

- [ ] 6.1 把从设备侧发布单个媒体文件的完整路径（`resource_publication.rs` 的 `prepare` → `stage` → `resume`/`publish_item` → `journal.finish`）写进模块注释，逐段标明它是写事务、目录可靠提交还是媒体 IO，并标注目录提交当前发生在 SQLite 写锁持有期间。验证：注释与 `crates/echo-core/src/infrastructure/sqlite/sync/remote_resources.rs`、`sqlite/sync/durability/commit.rs` 的实际调用顺序一致。
- [ ] 6.2 把目录可靠提交移出 SQLite 写事务：先完成目录提交，再开事务落库，顺序与 LD-01「目录是唯一持久事实来源、SQLite 是可重建投影」一致。验证：新增测试断言写事务内不再执行目录写入与刷盘；`cargo test -p echo-core --all-features sync::remote_resources` 与 `cargo test -p echo-app sync_provisioner` 通过。
- [ ] 6.3 把结果落库按既有批次边界（`RESOURCE_PUBLICATION_BATCH_OBJECTS`）聚合：目录提交仍按对象保留，结果落库由每批一次事务承载；实现上参考 `sync/sync_apply.rs` 的「一个 IMMEDIATE 事务内应用多个远端提交」写法。验证：新增测试断言一批 N 个对象只产生一次落库事务，且对象顺序与可恢复语义不变；`cargo test -p echo-app sync_provisioner::tests::batch_publication` 通过。
- [ ] 6.4 收敛同一份媒体字节的整文件哈希次数：当前 `verify_complete`、`stage_stream`、`publish_item` 的两次比对、`resume` 终验与 `cleanup_completed_staging` 各自整文件哈希一次。验证：新增测试断言单份字节在一轮发布中的整体读取次数有固定上限，且哈希结果与既有校验结论一致；`cargo test -p echo-app sync_provisioner` 通过。
- [ ] 6.5 确认断点续传与崩溃恢复语义不变：每个媒体文件仍有独立目录提交与可恢复 journal，重放不产生第二份资源，目录已提交而结果未落库时重启可由目录事实补齐。验证：`cargo test -p echo-app sync_provisioner::tests::embedded_resources` 与既有续传/缓存测试通过。

## 7. 设置界面只挂载已激活面板

- [ ] 7.1 把 `apps/desktop/src/features/settings/SettingsView.tsx` 中用 `hidden` 属性切换的面板改为条件渲染，只挂载当前激活的面板。验证：新增组件测试断言切换到「同步」时通用面板的 `library_recovery_status` 未被调用；`pnpm --filter @echo/desktop test -- --run SettingsView` 通过。
- [ ] 7.2 逐个核对被改为按需挂载的面板的副作用清理：轮询定时器与事件订阅必须在卸载时清理，不得泄漏或重复注册。验证：新增组件测试断言反复切换面板后定时器数量不增长；`pnpm --filter @echo/desktop test -- --run` 通过。
- [ ] 7.3 把 `apps/desktop/src-tauri/src/sync_commands.rs` 的 `sync_conflicts` 改为异步命令，并把逐条冲突的单查询改为批量查询；`apps/desktop/src/features/sync/SyncConflictsPanel.tsx` 的冲突正文序列化结果做记忆化。验证：新增测试断言冲突条数增加时数据库查询次数不随之线性增长；`cargo test -p echo-app` 与 `pnpm --filter @echo/desktop test -- --run SyncConflictsPanel` 通过。

## 8. 集成验证

- [ ] 8.1 运行格式化与静态检查：`cargo fmt --all --check` 与 `cargo clippy --workspace --all-targets --all-features -- -D warnings` 均通过。
- [ ] 8.2 运行受影响 crate 的完整测试：`cargo test -p echo-core --all-features`、`cargo test -p echo-desktop --all-features`、`cargo test -p echo-app` 全部通过；若本机资源允许再跑 `cargo test --workspace`，失败时先核对基线再判断是否为本次引入。
- [ ] 8.3 运行前端检查：`pnpm --filter @echo/desktop format:check`、`lint`、`typecheck`、`test -- --run`、`build` 全部通过。
- [ ] 8.4 运行项目治理门禁：`pnpm verify:governance` 通过；若因测试文件路径或模块层级变化导致门禁失败，回填新路径后重跑，并区分本次引入与既有基线问题。
- [ ] 8.5 运行规格校验：`openspec validate --all --strict` 通过。
- [ ] 8.6 在打包版上复测一次：启动到首屏可交互的耗时、打开设置到可交互的耗时、同步期间本地收藏写入的响应，确认与 2.3 的基线数据形成对照，并把结果贴到 issue。

## Workflow follow-up

- 同步本 change 的 delta spec（`lan-library-sync`、`library-durability`）到 `openspec/specs/` 对应能力。
- 按 `openspec-archive-change` 流程归档本 change；归档完成前不创建 PR。
- 创建关联上述 Issue 的中文 Pull Request，PR 正文附上 2.3 / 8.6 的计时对照与各验证命令的通过证据；不直接推送 `main`。
