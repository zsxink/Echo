# Tasks

> 顺序按依赖排列；每组实现任务后附验证命令。引用 issue #213。
> 场景 ID 是位置派生的：新增 Requirement 必须追加在 `library-durability` 规格**末尾**
> （本次为 `LD-R18-*`），新增场景追加在所属 Requirement **末尾**
> （LD-14 的新场景为 `LD-R15-S04`、`LD-R15-S05`）。

## 1. 基线复测与不变量固定

- [x] 1.1 复测基线（引用 #213）：同机、同协议记录 `main`（e4bfee63）打包构建的
  - 五个自有进程的 `phys_footprint` 合计与主进程单项（`scripts/verify/runtime-footprint.mjs` 的
    既有协议：预热 8 分钟、Echo 前台、同步空闲、传输暂停）；
  - 主进程 `leaks <pid>` 的存活堆字节与节点数，以及 `phys_footprint_peak`；
  - **启动瞬态与稳态两个口径都要记**：实测主进程 `phys_footprint` 在启动后一度达 440MB、
    峰值 1,109MB，两分钟后回落到 76MB，而同一时刻 `leaks` 仍报 283,704KB 存活 —— 物理占用
    与存活堆是两个口径，收益判定必须写明取哪一个；
  - 主进程存活堆中「持久状态解析态」的占比（用 1.2 的工具归因）。
  记录到 `notes/` 下的本 change 测量记录里。
- [x] 1.2 把「持久状态解析态的常驻量」做成可复现的仓库工具（独立小 crate 或脚本）：
  读锚点 → 遍历快照分片 → 用计数分配器分别量出「解析态堆占用」与「序列化字节」，
  输出条目数、每条均摊字节与膨胀倍数。当前基线（真实资料库，484 首歌）：
  34,686 条 / 70.8MB 序列化 / 315.3MB 解析态 / 5,212,235 次分配 / 9,089 B 每条。
  运行命令登记进 `scripts/verify/manifest.json` 的任务表。
- [x] 1.3 固定摘要基线：构造一份持久状态 fixture（嵌套对象、数组、Unicode、数字、`null`、
  空对象、空数组），记录改造前 `LibraryBatch::digest` 与 `LibraryCheckpoint::content_hash`
  的期望值，作为回归测试常量（design §4 D1 的 I1/I3）。
- [x] 1.4 记录既有资料库的可读性基线：用当前真实资料库记录覆盖检查点摘要、提交摘要与
  SQLite `library_recovery_records` 的行数，作为改造后逐项比对的参照。

## 2. L2：持久状态的常驻形态改为原始字节（RF-01）

- [x] 2.1 工作区 `Cargo.toml` 的 `serde_json` 显式开启 `raw_value`：
  `serde_json = { version = "1", features = ["raw_value"] }`。当前该 feature 只由
  axum/tauri 传递开启，`cargo test -p echo-core` 单独构建时不在那棵依赖树里，必须显式声明。
  验证：`cargo tree -e features -i serde_json` 能看到 `echo-core` 依赖 `serde_json feature "raw_value"`；
  `Cargo.lock` 不应变化（feature 不进锁文件），`git diff --stat Cargo.lock` 输出为空。
- [x] 2.2 新增 `crates/echo-core/src/domain/library/durability/payload.rs`：
  `StatePayload`（持规范化原始 JSON 字节），提供 `from_value` / `from_raw` / `value` /
  `decode::<T>` / `get` / 唯一的修改入口；实现 `Serialize`（原样输出字节）、`Deserialize`
  （**解析后重新规范化**，不原样捕获磁盘字节）、`Clone` / `Debug` / `PartialEq` / `Eq`。
  写明 design §4 D1 的 I1/I1'/I4 不变式。
  单测：字节等价于 `serde_json::to_string(&value)`；非规范键序 / 多余空白的输入被规范化为
  同一字节；非法 JSON 被拒绝；相等性等价于结构相等。
- [x] 2.3 `crates/echo-core/src/domain/library/durability.rs`：`DurableStateChange.payload`
  改为 `StatePayload`；`new` / `scoped` 改为按规范字节封装（`scoped` 先在 `Value` 上插入
  `state_key` 再封装）；`validate` 改为按需解析。
- [x] 2.4 领域校验改为按需解析：`durability/state.rs`、`adoption.rs`（含 `adoption/decision.rs`）、
  `publication.rs`、`artist_cover.rs`；`domain/object_store/journal.rs`（`Fact::decode`）与
  `journal/{replay,artist,capture,deletion}.rs`、`domain/object_store/identity.rs`。
  `from_value(payload.clone())` 一律改为 `payload.decode()`（去掉一次子树克隆）。
  **清点结论**：`confirmed.rs`、`receipt.rs`、`frozen.rs` 本来就只读 `&Value` 局部变量，
  没有需要改造的调用点，未改动。
- [x] 2.5 投影与应用层改造：`infrastructure/sqlite/durability_projection/**`
  （`sync_state/**`、`retained/**`、`confirmation.rs`）、`infrastructure/sqlite/sync/durability.rs`、
  `sync/durability/{publication,page}.rs`、`application/{scan,import,delete,object_store,recover}/**`、
  `application/trash.rs`、`crates/echo-desktop/src/runtime/player/recorder.rs`、
  `apps/desktop/src-tauri`。
  **3 处就地修改载荷**（`durability.rs::scoped`、`sync/durability.rs::complete_confirmations`、
  `sync/durability/publication.rs::matches_staged`）统一走「解析 → 修改 → 重新规范化」。
- [x] 2.6 跨 crate 调用点收尾：`crates/echo-desktop`、`apps/desktop/src-tauri` 中构造或读取
  `DurableStateChange.payload` 的位置（含 `infrastructure/sqlite/sync/durability.rs` 的导出路径）。
  **清点结论**：`crates/echo-sync` 与 `crates/echo-object-store` 里没有 `DurableStateChange`
  的调用点 —— `echo-sync` 的 `payload` 是 LAN 协议的 `MutationPayload`（`serde_json::Value`），
  与本次改动的持久状态载荷无关，**不在这条路径上**；`echo-object-store` 完全不碰 `payload`。
  两个 crate 的编译通过即证明它们的边界未受影响。
  验证：`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过，
  且 `rg -n "payload" --type rust crates/ apps/` 中不再有把 `DurableStateChange.payload`
  当 `serde_json::Value` 直接使用的残留（其余 `payload.get(...)` 命中的都是**已解析**的
  `&Value` 局部变量或 LAN mutation 的载荷，不属本条）。
- [x] 2.7 摘要与相等性回归测试：固定 fixture 的 `LibraryBatch::digest`、
  `LibraryCheckpoint::content_hash`、`LibraryCommit::calculate_digest` 与 1.3 的期望值一致；
  「操作身份复用但载荷不同」仍被判为不等；同一事实的两种构造路径（内存构造 / 从磁盘读回）
  字节相同。
- [x] 2.8 常驻量回归测试：用计数分配器加载一份覆盖检查点，断言每条事实的均摊内存与
  其序列化字节同量级（不再出现 ~4.6× 膨胀）。该测试同时作为场景
  `LD-R18-S03 常驻占用与序列化字节同量级` 的 evidence。
- [x] 2.9 校验路径的 CPU 回归：测量冷启动与严格恢复的耗时（改造前后同机对比），
  确认「解析后丢弃」没有把 CPU 推到不可接受的范围；若回退，先在消费点合并重复解析，
  不回到常驻解析态。
- [x] 2.10 评审修复（把评审提出的行为回归与 CPU 回归逐条修掉）：
  - **错误分类回归**：载荷不是 JSON 对象 / 缺 `state_key` 的坏事实，判定回到改造前的
    永久性 `Conflict`（投影路径的缺体事实回到原来的 `Storage`），不再被降级成瞬时的
    `Unavailable`；
  - **投影侧 O(N×M)**：`retained/resource_publication.rs` 的收据 → 位置匹配改成先用键收窄
    再读载荷，不再为每张收据解析全部保留事实的载荷；
  - **`get` 不再整份解析**：改为只解命名字段（`decode_field`），跳过其余字段；
  - **`complete_confirmations` 不再常驻解析树**：账本事实按规范字节留在映射里，
    只在继承五个字段时按需解码；
  - **规范化复用序列化器输出**：改用 `serde_json::value::to_raw_value`，读入路径少一次
    校验性重解析（3 次遍历 → 2 次）。

## 3. L1：容量预检改为只计数（RF-02）

- [x] 3.1 `crates/echo-core/src/infrastructure/filesystem/portable_migration.rs`：新增
  `measure<T: Serialize>(value: &T, limit: usize) -> Result<usize, Error>` —— 只计数的
  `std::io::Write` 实现喂 `serde_json::to_writer`，不保存字节；超限的错误类别与 `encode` 一致。
  单测：`measure` 与 `encode` 的字节数在多组输入上完全相等。
- [x] 3.2 `crates/echo-core/src/infrastructure/filesystem/durability/snapshot.rs`：`leaves`
  拆出只测量的入口；`preflight` 改为逐分片只测量（每片单独比对分片限额、合计比对总额限），
  判定与今天等价，且不再产出分片字节。
- [x] 3.3 `crates/echo-core/src/infrastructure/filesystem/durability/checkpoint.rs`：
  `Contents` 改为持有值的**引用**的借用视图（键仍按今天的方式计算并分配）；
  `preflight_capacity` 改为「借用合并 + `measure` 计数」，不再克隆整份持久状态，
  不再生成整库 JSON 缓冲。合并语义（后写覆盖先写）与限额判定保持不变。
- [x] 3.4 物化索引不再整份克隆：`materialized_files` 改为借用视图，只插入本批新增项。
- [x] 3.5 限额等价性回归测试：构造超过分片限额与合计限额的两组输入，断言预检以与改造前
  相同的错误失败，且不发布任何提交标记（场景 `LD-R15-S05`）。
- [x] 3.6 预检不克隆的证据测试：用计数分配器断言一次提交的容量预检不再按全库规模分配
  （场景 `LD-R15-S04`）。

## 4. 验证

- [x] 4.1 `cargo fmt --all --check`
- [x] 4.2 `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- [x] 4.3 `cargo test -p echo-core --all-features`、`cargo test -p echo-desktop --all-features`、
  `cargo test -p echo-app --all-features`、`cargo test -p echo-sync --all-features`、
  `cargo test -p echo-object-store --all-features`
- [x] 4.4 `pnpm --filter @echo/desktop test -- --run`
- [x] 4.5 `node scripts/verify/check-scale.mjs`（单文件 ≤1000 行；新增 `payload.rs` 后
  `durability.rs` 不得继续增长）
- [x] 4.6 `pnpm verify:governance`（**必须独占运行**：并行 cargo、甚至只读扫描都会让
  5 秒墙钟断言挂）
- [x] 4.7 `openspec validate --specs --strict`（27 passed）与 `openspec validate reduce-durable-state-residency --strict`

## 5. 场景与追溯登记

- [x] 5.1 `docs/traceability.md`：新增 5 个场景行（`LD-R18-S01`–`LD-R18-S05`）与
  `LD-R15-S04`、`LD-R15-S05`；更新基线计数（Requirement +1、Scenario +7）。
  验证：`node scripts/verify/spec-scenarios.mjs --check`
- [x] 5.2 `scripts/verify/scenario-commands.mjs`：为 7 个新场景 ID 各补一条
  `command` + `evidence`（evidence 指向 2.2/2.7/2.8/3.5/3.6 里新增的测试名，
  运行时必须在命令输出中被观察到）。
  验证：`node scripts/verify/check-scenario-command-proof.mjs`
- [x] 5.3 `node scripts/verify/gen-scenario-manifests.mjs --write` 重新生成
  `scripts/verify/manifest.json`（生成物不手工编辑），再跑 `node scripts/verify/reconcile-scenarios.mjs`。

## 6. 测量与验收

- [x] 6.1 打包构建，按本 change 的测量工具
  `notes/measure-footprint.mjs` 的协议做 A/B 交替（基线构建 = `209a44c5`，其应用代码与
  `main`（e4bfee63）逐字相同 → 本分支构建），记录五进程 `phys_footprint` 合计、
  主进程单项、主进程 `leaks` 存活堆与节点数。**只有同轮同协议可比**；同一构建跨轮 16MB
  的波动不记作收益。
- [x] 6.2 判定：**主口径是存活堆**（`leaks`）——它稳定、可归因；物理占用（`phys_footprint`）
  实测会在 76–316MB 之间波动，单点采样不足以判定，必须同时记录采样时刻与波动区间。
  报告三项：空闲态五进程合计是否落进 200MB（目标）/ 300MB（降级档）；主进程存活堆的下降量；
  「持久状态解析态」在存活堆中的占比变化（用 1.2 的工具）。
- [x] 6.3 编辑延迟（#209）：用 `pnpm verify:perf` 的既有口径测提交到可见的延迟分布，
  与基线同轮对比。**结果：八项全部更快**（1000 首 -16%~-26%，10000 首 -3.7%~-24.4%），
  详见 `notes/durable-state-residency.md` 的「编辑延迟」一节。50 ms 的绝对阈值是在
  ubuntu runner 上标定的，本机 macOS 基线与分支都超标，因此判定用同机相对差。
- [x] 6.4 把实测结论写回 `design.md` 与本 change 的测量记录，明确哪些收益可归因、
  哪些落在测量噪声内。**结论**：常驻量 -187.5 MB（进程内实测，两轮打包构建复现）、
  编辑延迟八项全部更快；唯一回退是冷启动整库读取 +103.8 ms（读入多一次序列化，
  一次提交即抵平），其余波动都在测量噪声内。

## 7. 归档

- [x] 7.1 `openspec sync` 把 delta spec 合并进 `openspec/specs/library-durability/spec.md`，
  **确认新增 Requirement 落在文件末尾**（`LD-R18`），既有 Requirement 与场景的编号不变。
- [ ] 7.2 `openspec validate --specs --strict` 通过后归档本 change。
- [ ] 7.3 归档完成后提 PR，关联 issue #213。
