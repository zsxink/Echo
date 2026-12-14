# Tasks

## 1. 失败测试与批量确认核心

- [x] 1.1 在 `crates/echo-core/src/infrastructure/sqlite/sync/durability/tests/` 增加确定性回归测试：用真实 `RootControlPlane` 准备 6 条连续 mutation，调用批量 stage + 批量发布，断言 `echo/transactions` 仅新增 2 个操作目录、全部 commit `published`、对象投影正确。验证：先确认该测试在实现前因缺少批量 API 而失败。
- [x] 1.2 在 `crates/echo-core/src/application/ports/sync.rs` 新增 `HostBatchConfirmationPort`（`stage_confirmation_batch`、`mark_published_batch`，共 2 个方法）及批次条目类型。
- [x] 1.3 抽取单条 staging 的纯事务阶段 helper，供 `stage_confirmation_at` 与 `stage_confirmation_batch` 共用；批量只在尾部执行一次 `commit_projection`，operation 身份由整批候选内容确定性派生。
- [x] 1.4 实现 `mark_published_batch`：连续前缀/摘要链校验、`sync_inbox` 批次标记、聚焦 ledger 增量、失败回退完整导出。
- [x] 1.5 在 `application/sync.rs` 新增 `ConfirmHostMutationBatch`（`execute_batch`、`publish_staged`），保持检查点先推进、SQL 发布后提交的顺序。

验证：`cargo test -p echo-core sync::durability::tests`、`cargo test -p echo-core application::sync`。

## 2. 桌面接线与恢复

- [x] 2.1 `NativeSyncProvisioner::confirm_local` 改为按 512 条一批执行 `ConfirmHostMutationBatch::execute_batch`，保留每批前的拒绝推进、候选 root 校验、changed_at 冻结、OutOfOrder 重锚与批量结果拒绝记录。
- [x] 2.2 `recover_checkpoint` 用 `publish_staged` 一次发布当前 `pending_publications(512)`，循环至空；保持 `validate_startup_head` 与最终 checkpoint == latest published 校验。
- [x] 2.3 为批量路径增加拒绝、`already_deleted`、乱序重锚、崩溃后恢复的定向测试（可复用现有 `host_publication` / `missing_publications` fixture）。

验证：`cargo test -p echo-desktop sync_provisioner`、`cargo test -p echo-desktop sync_runtime`。

## 3. 全量验证与本地安装

- [x] 3.1 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`。
- [x] 3.2 `cargo test -p echo-core`、`cargo test -p echo-sync`、`cargo test -p echo-desktop`。
- [x] 3.3 `pnpm verify:governance`（或项目规定的等价门禁）确认规模/架构/场景登记未回退。
- [ ] 3.4 重新构建 release `Echo.app` 并安装到 `/Applications/Echo.app`，首次启动主机验证秒级进入运行状态。
- [x] 3.5 更新本 change 任务勾选，同步/归档 OpenSpec change，提交并推送分支，创建关联 Issue #188 的 PR。

## 验证证据

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通过。
- `cargo test -p echo-core` 1070 passed / 2 ignored；`cargo test -p echo-sync`、`cargo test -p echo-desktop` 通过；`cargo test -p echo-app` 185 passed / 3 ignored。
- `pnpm verify:governance` 全绿（含覆盖率 ≥90%、嵌入前端新鲜度）。
- 0.3.2 release `Echo.app` 已构建并安装到 `/Applications/Echo.app`；3.4 的首次主机 GUI 点击验证因 macOS 锁屏无法执行。等价回归为 `echo-app` 集成测试 `host_start_publishes_a_large_frozen_baseline_in_batches`：600 条冻结基线经两批 stage + 两批发布完成，目录操作仅新增 4 个。
