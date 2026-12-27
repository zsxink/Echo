# Design

## Context

三处 main 红的成因互不相同，修复手段也必须分开看：

- 覆盖率门只在 main 跑（PR 的 `Governance static gates` 作业会跑，但它内部的 `Run coverage gate` 步骤带 `if: github.event_name != 'pull_request'`），所以本地数字是唯一的先行凭证。`cargo llvm-cov -p echo-core --all-features --ignore-filename-regex application/testing --fail-under-lines 90` 在 Linux runner 上是 61131 行 / 6163 未覆盖（89.92%），同一命令在 macOS 上是同样的 61131 行 / 6055 未覆盖（90.12%）。差额 108 行全部落在对象存储、目录扫描与同步领域等**与本次改动无关**的文件上，属于既有平台差异；只要按「CI 未覆盖 = 本地未覆盖 + 平台差额」外推，就能预估合并后的门禁结果。
- Windows clippy 只在 Windows 编译的分支上出现，PR 阶段无法用 macOS 的 clippy 复现。该作业还有**第二个被掩盖的失败**：`echo-object-store` 编译失败会让 cargo 中止构建，依赖它的 `echo-desktop` 测试目标根本没被编译；`object_store_budget` 用 `libc::getrusage`，而 `libc` 是 `cfg(unix)` dev-dependency，Windows 上编不过。因此验证不能只看那两条 lint，必须跑一次 `--target x86_64-pc-windows-gnu` 的全工作区 clippy，让构建走到依赖图末端。
- macOS 墙钟断言是既有 flake：2026-12-14 的 main（#211 之前）就已经有 `manual cycle was never admitted` 失败。

## Goals / Non-Goals

**Goals:**

- 让 main 的三道门（覆盖率、clippy、桌面测试）重新变绿，且覆盖率在门禁命令下有可见余量而不是刚好压线。
- 新增测试只覆盖**可达**的错误分支：不可达的防御分支（`DurableStateChange::validate` 已经先行拦截的缺 `frozen` 载荷、`validate()` 已经强制的 Library 命名空间与 ResourceLocation 绑定、`songs` 唯一约束已经排除的路径冲突）不写测试，也不靠删代码凑数。
- 桌面端的产品预算保持不变：`EXIT_STOP_TIMEOUT` 仍是 5s，只放宽**测试断言**的余量。

**Non-Goals:**

- 不清理对象存储、扫描与同步领域的既有覆盖率缺口（那是另一批文件与另一条 issue 的范围）。
- 不修改同步协议语义、持久化格式或数据库结构。
- 不为通过门禁而给业务代码加 `#[allow]`、删错误分支或改变产品超时预算。

## Decisions

**决定一：补测试而不是改门禁。** 覆盖率门是仓库对 Core 行覆盖率 ≥90% 的承诺（CODE_STANDARDS §8）。缺口来自 #211/#214 新增代码的未覆盖错误分支，补测试既修复门禁又固定这些分支的语义。替代方案是放宽 `--fail-under-lines` 或把新代码排除出报告——两者都会削弱既有承诺，不采纳。

**决定二：用门禁原命令在本地测量，并按平台差额外推 CI。** 门禁命令排除 `application/testing/`（测试替身），若本地测量不排除，61131 行会变成 66401 行，结论完全不同。外推规则：CI 未覆盖 = 本地未覆盖 + 既有平台差额（108 行，全部在本次未触碰的文件上）。据此，本次改动后本地为 61382 行 / 5939 未覆盖 = 90.32%，预估 CI 为 61382 行 / 6047 未覆盖 = 90.15%，比门槛高 0.15pp（约 90 行余量）。

**决定三：`sync_dir` 的两个 clippy lint 按设计静音，而不是改签名。** 非 Unix stub 与 unix 变体共用 `StoreResult<()>` 签名；`missing_const_for_fn` 建议改成 `const fn`，`unnecessary_wraps` 建议去掉 `Result`——两者都会破坏 unix 变体与调用点的共同契约。因此在该 stub 上加 `#[allow(...)]` 并写明理由。替代方案（把 stub 拆成不同签名）会引入平台差异的 API，不采纳。

**决定四：桌面端只放宽断言余量，并保住断言的判别力。** 三个失败分别超出 1.3ms、8ms 与「未在 2s 内被接纳」。处理方式：

- `exit.rs` 的两处「退出不得越过预算」：预算本身不变，余量从 50ms 放宽到 1s / 500ms。测试另有 10s / 1s 的硬上限兜底，因此放宽后仍然能证明「退出没有去 join 那个卡住的等待者」。
- `control_wait.rs` 的 `wait_for_manual`：观测窗口从 2s 放宽到 10s。原失败是「预算在等待者被调度前就到期」，于是根本没有接纳发生，2s 的观测窗口把「慢」误读成「缺」。
- `control_wait.rs` 的「两把锁共享一个预算」判定：原实现用 120ms 的睡眠 + 200ms 的预算 + 280ms 的上限，判别窗口只有 80ms。改为 1s 睡眠 + 3s 预算 + 3.5s 上限，并把计时起点移到**预算起点**（线程内取 `Instant::now()`），这样 runner 晚调度线程只会整体平移，不会缩短测得时长；共享预算在 3s 到期、重启预算在 4s 到期，3.5s 的上限仍能区分二者。

**决定五：unix 专属的测试目标在目标级整体排除，而不是给 Windows 编一个假实现。** `object_store_budget` 采集的是 `getrusage(2)` 的进程 CPU 时间、上下文切换、RSS 与块 I/O，Windows 没有等价设施；给 Windows 写一个返回 0 的替身会让基准「跑得动但量不到东西」，比不跑更危险。该基准不被任何 CI job 调用（只在 `scripts/verify/object-store-budget.mjs` 里由本地 Node 驱动手动跑），因此用 crate 级 `#![cfg(unix)]` 把它整体限定在 unix 上是诚实的做法。替代方案（把 `libc` 提成全平台 dev-dependency 并给 Windows 补 stub）不采纳。

## Risks / Trade-offs

- [放宽后的墙钟断言变弱] → 保留判别性最强的「共享预算」判定并拉开时序窗口；其余两处的余量仍远小于测试自身的硬上限（10s / 1s），无法掩盖「退出被卡住」这一真正要防的失败。
- [本地覆盖率与 CI 仍有 108 行平台差额] → 差额集中在本次未触碰的文件上（对象存储、扫描、同步领域），不随本次改动变化；预估余量 0.15pp 远大于历史波动（#211 合并前 83 行、合并后 108 行，差额来自新增平台相关代码而非测试随机性）。
- [新增测试触及 `DurableStateChange` / `AdoptionState` 的构造细节] → 只用公开构造器与 `scoped()`，不改动任何生产代码路径；每个断言都对应一条注释里写明的语义。
- [测试套件变长] → 新增用例均为毫秒级内存库测试（覆盖率门整体仍在一分钟量级内），桌面端最慢的用例因预算放大到 3s。
- [Windows 上少了 `object_store_budget` 这个测试目标] → 该目标本来就是 unix 专属基准（`getrusage(2)`），Windows 上此前是**编不过**而不是跑不过；它不被任何 CI job 调用，因此没有门禁覆盖损失。
- [交叉编译验证与原生 Windows 仍有差异] → `--target x86_64-pc-windows-gnu` 只保证 `cfg` 层面的判断一致（`cfg(unix)` 为假），链接期与 MSVC 工具链差异不在本次改动范围内；CI 的 `Rust desktop (Windows)` 作业才是最终判据。

## Migration Plan

无迁移：只改测试与一处 clippy allow，不改产品代码路径、协议与磁盘格式。回滚即还原本 PR。

## Open Questions

无。
