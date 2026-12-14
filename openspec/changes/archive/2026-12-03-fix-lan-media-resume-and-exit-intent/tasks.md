# Tasks

## 1. 保护传输缓存恢复状态

- [x] 1.1 在 `apps/desktop/src-tauri/src/sync_provisioner/tests/cache_cleanup.rs` 增加周期边界缓存测试：用真实 `FileResourceStore` 完成一个小资源，验证失败结果（`Err(SyncRuntimeError::Busy)`）保留完整 checkpoint 与 `.blob`，成功结果（`Ok(())`）才清理分区。验证：先运行 `cargo test -p echo-app sync_provisioner::tests::cache_cleanup` 确认新增测试在旧实现上失败；实现 1.3 后同一命令通过。
- [x] 1.2 在 `cache_cleanup.rs` 增加 host 启动前取消测试：优先将 host 取消清理决策抽成与 peer 共用的可单测函数；若需要完整分支覆盖，则用 `LanMergeFixture` 的 host 数据库构造独立 `NativeSyncProvisioner`（不硬改 peer 夹具），预置完整资源后调用 `sync_now_cancellable(SyncRole::Host, cancelled=true)`，断言返回 `Busy` 且资源仍可 `verify_complete`。验证：先确认旧实现下该测试失败；实现 1.3 后同一测试通过。
- [x] 1.3 在 `peer_sync.rs` 提取并调用周期清理函数，使 `clear_binding` 只在 `merge_peer_library` 返回 `Ok(())` 时执行；同时移除 `provisioner_trait.rs` 中 host 启动前取消分支的 `clear_binding`。验证：`cargo test -p echo-app sync_provisioner::tests::cache_cleanup -- --nocapture` 全部通过，且 `cargo test -p echo-app sync_provisioner::tests::embedded_resources` 仍通过。

## 2. 媒体发布改为有界批次

- [x] 2.1 在 `apps/desktop/src-tauri/src/sync_provisioner/tests/batch_publication.rs` 新增回归测试（并在 `tests.rs` 注册模块）：通过 `LanMergeFixture` 创建超过 `RESOURCE_PUBLICATION_BATCH_OBJECTS` 的歌曲资源（至少 18 首），主机故意缺少排序后第二批次的一个资源；调用 `merge_peer_library` 后断言返回资源不可用错误、第一批对象已从 `pending_remote_resource_sets` 消失、仅后一批对象仍待发布。验证：先运行 `cargo test -p echo-app sync_provisioner::tests::batch_publication` 确认旧实现下“0 对象发布”使断言失败；完成 2.2 后通过。
- [x] 2.2 在 `sync_provisioner.rs` 定义 `RESOURCE_PUBLICATION_BATCH_OBJECTS: usize = 16`，将 `peer_publication.rs::publish_remote_resources` 改为按对象块执行：块内沿用两路并发暂存，块内按原对象顺序逐对象发布，再进入下一块；同步改写“整页暂存”的注释为批次语义。验证：`cargo test -p echo-app sync_provisioner::tests::batch_publication -- --nocapture` 通过，且 `cargo test -p echo-app sync_provisioner::tests::embedded_resources` 通过。
- [x] 2.3 检查 `publish_remote_resources` 的所有调用点（`merge_peer_library` 的三处）在批次失败后仍返回原错误、成功返回 `Ok`，并确认对象全局顺序没有改变。验证：`cargo test -p echo-app sync_provisioner::tests::merge_cycle` 与 `cargo test -p echo-app sync_provisioner::tests::missing_publications` 全部通过。

## 3. 正常退出保留会话意图

- [x] 3.1 在 `apps/desktop/src-tauri/src/sync_runtime/tests/session_intent.rs` 增加测试：`shutdown()` 后数据库意图仍为 `Enabled`；用同一数据库和 `fail_on_start: false` 的 `IntentProvisioner` 重新构造 runtime，`restore_saved_session()` 返回已启动状态并调用一次 peer provisioning。验证：先运行 `cargo test -p echo-app sync_runtime::tests::session_intent::shutdown_preserves_enabled_intent_and_relaunch_restores` 确认旧实现失败；完成 3.2 后通过。
- [x] 3.2 移除 `sync_runtime/shutdown.rs` 中持久化 `SyncSessionIntent::Stopped` 的数据库写入及相关导入，保留退出栅栏与 worker 停止/回收逻辑。验证：`cargo test -p echo-app sync_runtime::tests::session_intent` 全部通过，且 `cargo test -p echo-app sync_runtime::tests::handoff` 通过。
- [x] 3.3 更新 `sync_runtime/tests/handoff.rs` 中 `shutdown_rejects_all_start_and_restore_paths_before_enabling_intent` 与 `shutdown_serializes_with_admitted_provisioning_and_its_enabled_intent` 的退出后意图断言：由 `Stopped` 改为 `Enabled`，并确认测试名称与断言语义一致。验证：`cargo test -p echo-app sync_runtime::tests::handoff` 全部通过。
- [x] 3.4 复跑显式停止/暂停/解除同步的既有意图测试，确认只有用户动作会写入 `Stopped` / `Paused`。验证：`cargo test -p echo-app sync_runtime::tests::session_intent` 中 `explicit_stop_persists_stopped_intent`、`pause_persists_paused_intent`、`leave_persists_stopped_intent` 全部通过。

## 4. 集成验证与一致性

- [x] 4.1 运行格式化与静态检查：`cargo fmt --all --check` 与 `cargo clippy --workspace --all-targets --all-features -- -D warnings` 均通过。
- [x] 4.2 运行受影响 crate 的完整测试：`cargo test -p echo-app` 通过；若本机资源允许，再运行 `cargo test --workspace` 确认无跨 crate 回归（本变更不修改 Core/echo-sync 代码，失败时先核对基线）。
- [x] 4.3 运行项目治理门禁：`pnpm verify:governance` 通过；若失败，区分本次改动引入与既有环境/基线问题并记录证据。
- [x] 4.4 运行 OpenSpec 校验：`openspec validate fix-lan-media-resume-and-exit-intent --strict` 通过，并确认 `specs/` 不存在（`skip_specs: true` 的零 delta 声明有效）。

## Workflow follow-up

- 创建或关联中文 GitHub Issue（本仓库要求每项变更先有 Issue），在独立分支 `fix/lan-media-resume-and-exit-intent` 上提交。
- 完成实现和验证后，先按 openspec-archive-change 流程归档本 change（无 delta spec，归档后 `specs/` 仍应为空），再创建关联 Issue 的中文 Pull Request。
- PR 合并前确认工作树只包含本 change 相关文件与必要的生成物更新。
