# Proposal

## Why

#212 交付了渲染层后，空闲态五个自有进程的物理占用合计仍停在 264.4MB（`main` e4bfee63 打包构建，
同机同协议两段均值），离 ≤200MB 的目标还差 64MB；那一轮刻意回退了 Core 侧的改动，把内存问题
留给本 change。

定位（本 change 的前置调查，issue #213）确认了最大单项：**持久状态以解析态常驻内存**。
真实资料库（484 首歌、1,984 条记录）的覆盖检查点里有 34,686 条 `DurableStateChange`，
序列化文本合计 70.8MB，一旦反序列化成 `serde_json::Value` 就膨胀到 **315.3MB**
（4.6×，5,212,235 次分配，均摊 9,089 B/条）。实测主进程 `leaks` 报
**2,083,327 个节点 / 284,629 KB 存活**，且这个存活堆在逐分钟采样中几乎不变。
这与曲库规模无关，只与历史编辑次数成正比：34,686 条里有 22,795 条（66%）是局域网同步留下的
每-mutation 历史（pending 6,158、pending_disposition 6,158、receipt 5,684、sync_ledger 4,795）。

同一份数据在提交路径上还要再付一次：每次提交前的容量预检会把整份重放克隆一遍、把整库 JSON
序列化进一个 ~71MB 的缓冲，再逐分片重复编码一次。这既是常驻内存的来源，也是 #209 编辑延迟的
来源。

**顺带查清了一件事**：物理占用与存活堆是两个口径。同一进程、存活堆几乎不变时，
`phys_footprint` 在两分钟内 76MB → 101MB → 316MB 地波动（启动瞬态峰值 1,109MB）。
因此本 change 的收益以**存活堆**为主口径判定，物理占用只作辅助并记录波动区间。

## What Changes

- **L2 — 持久状态常驻形态**：把 `DurableStateChange.payload` 的常驻表示从「解析后的 JSON 树」
  改为「规范化的原始 JSON 字节」，需要结构时再按需解析。字节、提交摘要、检查点内容摘要因此
  不变（载荷字节与今天 `serde_json::Value` 的重序列化结果逐字节相同，且反序列化时也做规范化，
  不依赖「磁盘上一定存着规范字节」）；常驻量从 315.3MB 降到序列化文本的量级（同一份数据
  70.8MB）。实现上用领域层的 `StatePayload` 包装承载，而不是直接暴露
  `serde_json::value::RawValue`（后者没有 `PartialEq`/`Eq`，而持久状态的可派生态需要它们）。
- **L1 — 容量预检改为只计数**：把每次提交前的整库克隆 + 整库序列化改为「按引用合并 + 只计数的
  写入端」，逐分片限额语义与今天完全等价（每片 ≤ 4MiB、合计 ≤ 128MiB），但不再产生任何
  整库字节缓冲，也不再克隆 payload。
- **不改同步协议语义、不改磁盘格式**：SQLite 投影、局域网同步、对象存储同步读取的仍是同一批
  事实，字段与摘要不变。
- **非目标**：
  - 不裁剪 pending / pending_disposition / receipt / sync_ledger 的历史事实（L3）。L2 之后常驻量
    仍随历史编辑次数线性增长，只是每条从 ~9KB 降到 ~2KB。
  - 不清理磁盘：`state/operations/` 4.8GB、961 个分片里 404 个陈旧副本、39,593 个物化副本
    都不在本 change 处理。
  - 不改 `runtime-footprint` 的测量协议与阈值口径（目标 200MB / 降级 300MB 不变）。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

- `library-durability`：
  - 新增需求「持久状态的常驻形态不得是解析态」——覆盖 L2 引入的不变量（原始字节、
    按需解析、摘要不变）。
  - 修改需求 LD-14「物化与检查点发布的成本随增量而非全库」——补上提交前容量预检这条
    每提交全库成本路径（L1）。

## Impact

- **代码**：
  - `crates/echo-core/src/domain/library/durability/payload.rs`（新增）：`StatePayload` 领域包装。
  - `crates/echo-core/src/domain/library/durability.rs` 与 `durability/` 下的
    `state.rs`、`confirmed.rs`、`receipt.rs`、`adoption.rs`（含 `adoption/decision.rs`）、
    `publication.rs`、`artist_cover.rs`、`frozen.rs`：payload 类型、构造、按需解析的校验，
    以及相等性改按规范字节比较。
  - `crates/echo-core/src/domain/object_store/`：`journal.rs` 的 `Fact::decode` 由
    `from_value(payload.clone())` 改为对原始字节解码；`journal/{replay,artist,capture,deletion}.rs`
    与 `identity.rs` 的取值改为按需解析。
  - `crates/echo-core/src/infrastructure/sqlite/`：`durability_projection/**`
    （`sync_state/**`、`retained/**`、`confirmation.rs`）与 `sync/durability.rs`、
    `sync/durability/{publication,page}.rs`：投影侧取值改为按需解析；3 处**就地修改载荷**的
    调用点改为「解析 → 修改 → 重新规范化」。
  - `crates/echo-core/src/application/`：`scan/durable.rs`、`import/batch.rs`、`delete/intent.rs`、
    `object_store/**`、`recover/mod.rs`、`trash.rs`。
  - `crates/echo-desktop/src/runtime/player/recorder.rs`、`apps/desktop/src-tauri`、
    `crates/echo-sync`、`crates/echo-object-store`：读取或构造 payload 的调用点。
  - `crates/echo-core/src/infrastructure/filesystem/durability/checkpoint.rs`：`Contents::merge` 改为
    按引用合并；`preflight_capacity` 改为只计数。
  - `crates/echo-core/src/infrastructure/filesystem/durability/snapshot.rs`：`leaves` / `preflight`
    增加只计数的分片测量。
  - `crates/echo-core/src/infrastructure/filesystem/portable_migration.rs`：新增只计数的 JSON 写入端。
  - 合计约 **70+ 处生产调用点**（含测试替身），是本 change 的主要工作量。
- **依赖**：工作区 `serde_json` 需显式开启 `raw_value` feature（当前只由 axum/tauri 传递开启，
  `cargo test -p echo-core` 单独构建时没有）。不新增 crate，`Cargo.lock` 不变（feature 不进锁文件）。
- **协议与磁盘**：不变。既有资料库的检查点摘要、提交摘要、SQLite 投影都必须继续通过校验。
- **测量**：`scripts/verify/runtime-footprint.mjs` 与
  `scripts/verify/runtime-footprint-thresholds.json` 的协议与阈值不变；本 change 的收益以
  同一轮、同协议的 A/B 实测判定，主口径为存活堆（引用 issue #213）。
