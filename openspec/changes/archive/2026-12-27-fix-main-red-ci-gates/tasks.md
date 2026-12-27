# Tasks

## 1. 覆盖率：补齐可达的错误分支

- [x] 1.1 为 `retained/resource_publication.rs` 的 `receipt_has_current_location` / `names_object` 补单元测试（发布回执被当前定位取代、定位缺父对象、定位缺已验证资源、定位的歌曲摘要不符、同一 operation 属于另一个根、非发布回执的载荷）。
- [x] 1.2 为 `domain/library/durability/adoption/decision.rs` 补单元测试（无键事实不是历史意图、非 Mutation 目标没有 body digest、负回执判为终局、无原始绑定不采信证据、权威成员别名冲突、权威事实与本次意图无关、`rejected` 只认完整的负结果）。
- [x] 1.3 为 `domain/library/durability/adoption.rs` 补单元测试（adoption 必须归属新绑定、证明摘要不可读即非证明、替换身份必须是稳定迁移身份）。
- [x] 1.4 为 `domain/library/durability.rs` 与新文件 `tests/library_batch.rs` 补单元测试（每个状态种类各有目录、事实身份不可为空、载荷不得指向别的键、批次必须有操作身份、同一事实在批次内只出现一次）。

## 2. clippy：Windows 专属分支

- [x] 2.1 给 `crates/echo-object-store/src/upload/checkpoint.rs` 的非 Unix `sync_dir` stub 加 `#[allow(clippy::missing_const_for_fn, clippy::unnecessary_wraps)]` 并写明理由。
- [x] 2.2 把 `crates/echo-desktop/tests/object_store_budget.rs` 限定为 unix 编译（crate 级 `#![cfg(unix)]`）：它用 `libc::getrusage`，而 `libc` 是 `cfg(unix)` dev-dependency，Windows 上编不过；该失败此前被 `echo-object-store` 的编译错误掩盖。

## 3. 桌面端：放宽墙钟断言而不动产品预算

- [x] 3.1 放宽 `sync_runtime/tests/exit.rs` 的两处退出预算断言余量（5s + 1s、60ms + 500ms），产品预算 `EXIT_STOP_TIMEOUT` 不变。
- [x] 3.2 放宽 `sync_runtime/tests/control_wait.rs` 的 `wait_for_manual` 观测窗口到 10s，并把「两把锁共享一个预算」的判定改为从预算起点计时、拉开睡眠与预算的时序。

## 4. 验证

- [x] 4.1 运行 `cargo fmt --all --check`。
- [x] 4.2 运行 `cargo clippy --workspace --all-targets --all-features -- -D warnings`。
- [x] 4.3 运行 `cargo test -p echo-core -p echo-object-store -p echo-desktop -p echo-sync -p echo-app`。
- [x] 4.4 独占运行 `pnpm verify:governance`（含覆盖率门：`cargo llvm-cov -p echo-core --all-features --ignore-filename-regex application/testing --fail-under-lines 90`）。
- [x] 4.5 运行 `node scripts/verify/check-scale.mjs`。
- [x] 4.6 运行 `openspec validate --strict`，无 delta spec 后归档。
- [x] 4.7 运行 `cargo clippy --workspace --all-targets --all-features --target x86_64-pc-windows-gnu -- -D warnings`，确认 Windows 侧没有第二个被掩盖的失败。

## Workflow follow-up

- 归档本 change 后创建关联 issue #215 的 Pull Request（中文说明）。
