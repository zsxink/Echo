# Proposal

## Why

main 在 PR #214 合并后三处红，且都是「合并后才在 main 暴露」的形态：

- **覆盖率门**：`Governance static gates` 的 `cargo llvm-cov -p echo-core --all-features --fail-under-lines 90` 报 89.92%，差约 50 行够不到门槛。这门在 PR #211（对象存储）合并时就已经转红（89.98%），#214 的持久状态原始字节改动把它再压低 0.06pp；两者的新增代码都有未覆盖的错误分支。
- **Windows clippy**：`Rust desktop (Windows)` 在 `crates/echo-object-store/src/upload/checkpoint.rs` 的非 Unix `sync_dir` stub 上报 `missing_const_for_fn` 与 `unnecessary_wraps`。这两个 lint 只在 Windows 编译的分支上出现，PR 的 CI 不跑 Windows 作业，因此一直拖到 main。该作业日志显示 `could not compile echo-object-store (lib) due to 2 previous errors` 后构建即中止，**依赖它的 `echo-desktop` 测试目标从未被编译**；其中 `object_store_budget` 用 `libc::getrusage` 采集进程 CPU 与 RSS，而 `libc` 是 `cfg(unix)` dev-dependency，Windows 上编不过。只修前两个 lint，这第二个失败会紧接着暴露，main 仍然红。
- **macOS 墙钟断言**：`Rust desktop (macOS)` 的三个同步运行时测试在加载的 runner 上超出 5s/60ms 预算几毫秒到几十毫秒（`shutdown took 5.051286541s`、`exit took 118.305375ms`、`manual cycle was never admitted`）。同样的失败在 2026-12-14 的 main（#211 之前）就已存在，属既有 flake，不是 #214 引入。

## What Changes

- 为 `retained/resource_publication.rs` 新增的 `receipt_has_current_location` / `names_object` 与其所在投影的库位置分支补单元测试：发布回执被当前定位取代、定位缺少父对象/已验证资源/摘要不符、同一 operation 被另一个根发布等路径。
- 为 `domain/library/durability` 的 adoption 决策与校验、`LibraryBatch` 校验补单元测试：负回执（无序列号）判为终局、无原始绑定不采信证据、权威别名冲突、替换身份必须是稳定迁移身份、事实身份为空、载荷指向别的键、批次内同一事实出现两次。
- 给 `crates/echo-object-store/src/upload/checkpoint.rs` 的非 Unix `sync_dir` stub 加 `#[allow(clippy::missing_const_for_fn, clippy::unnecessary_wraps)]`：两个 lint 的建议各自都会改变 unix 变体与调用点共用的签名，因此按设计静音，而不是改签名。
- 把 `crates/echo-desktop/tests/object_store_budget.rs` 这个测试目标限定为 unix 编译（`#![cfg(unix)]`）：它依赖 `getrusage(2)`，Windows 没有对应设施，而 `libc` 也只在 unix 上可用。该基准不被任何 CI job 调用，unix 侧行为不变。
- 放宽 `apps/desktop/src-tauri/src/sync_runtime/tests/` 三处墙钟断言的容差：产品预算（`EXIT_STOP_TIMEOUT = 5s`）不变，只把断言余量放宽到能吸收 10ms 控制轮询切片与加载 runner 的调度抖动；「队列预算在两把锁之间共享」的判定改为从预算起点计时，并把两把锁的时序拉开到 1s，使断言仍能区分「预算被重启」。
- 不改产品行为、协议语义、磁盘格式与数据库结构。

## Capabilities

不新增或变更能力。本 change 只修复 CI 门禁与测试断言，遵循既有 engineering-governance 规格（纯工程修复，`skip_specs: true`）。

## Impact

- `crates/echo-core/src/infrastructure/sqlite/durability_projection/retained/resource_publication.rs` 及其 `tests/` 子模块：只新增测试。
- `crates/echo-core/src/domain/library/durability/adoption.rs`、`adoption/decision.rs`、`durability.rs`、`tests/library_batch.rs`：只新增测试。
- `crates/echo-object-store/src/upload/checkpoint.rs`：新增两个 clippy allow，不改签名与行为。
- `crates/echo-desktop/tests/object_store_budget.rs`：测试目标新增 crate 级 `#![cfg(unix)]`，Windows 上不再编译该目标；unix 侧代码与运行方式不变。
- `apps/desktop/src-tauri/src/sync_runtime/tests/exit.rs`、`tests/control_wait.rs`：只放宽测试断言的墙钟容差。
- 无 API、协议、数据库、IPC 或运行时行为变化；无新增依赖。
