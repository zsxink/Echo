# Design

## 1. 背景与基线

### 1.1 问题定位（issue #213）

真实资料库（`~/Music/音乐库/echo`，484 首歌、1,984 条记录）的覆盖检查点里共有 **34,686 条
`DurableStateChange`**。这些事实以 256 个快照分片落盘，序列化文本合计 **70.8MB**；
一旦反序列化成 `serde_json::Value`，实测占用 **315.3MB**（4.6× 膨胀，5,212,235 次分配，
均摊 9,089 B/条）。

按事实种类分布（条数 / 载荷序列化字节）：

| kind | 条数 | 载荷 MB | 说明 |
|---|---:|---:|---|
| pending | 6,158 | 10.70 | 局域网同步的每-mutation 待确认事实 |
| pending_disposition | 6,158 | 4.65 | 同上，处置结果 |
| receipt | 5,684 | 8.67 | 每-mutation 回执 |
| sync_ledger | 4,795 | 16.59 | 每-mutation 账本 |
| object_store | 5,177 | 3.32 | 对象存储事实 |
| confirmed | 4,036 | 10.24 | 已确认绑定 |
| playback_event | 2,623 | 0.52 | 播放事件 |
| claim / cursor | 55 | 0.02 | 认领与游标 |

34,686 条里有 **22,795 条（66%）是局域网同步留下的每-mutation 历史**。曲库内容本身只有
1,984 条记录、637KB 载荷。**常驻量与曲库规模无关，只与历史编辑次数成正比**：

- 全表导出：`infrastructure/sqlite/sync/durability.rs::export_sync_state_scoped` 对
  `sync_mutations` / `sync_inbox` / `sync_object_versions` / `sync_commits` 无 LIMIT、无 TTL 导出；
- 只增不减：`filesystem/durability/checkpoint.rs::Contents::merge` 用 `insert` 覆盖，
  从不删除被取代的旧事实；
- 命名空间乘数：每条事实按其命名空间再乘一份。

### 1.2 持有点与实测

唯一常驻持有点是 `filesystem/control_plane.rs::RootControlPlane.replay_cache`
（按 `LibraryRootId` 缓存一份 `LibraryReplay`，进程级常驻）。此外：

- `checkpoint::load` 读到锚点后还要 `image.records.clone()`、
  `validation.state.clone_from(&image.state)`、`validation.resources.clone_from(&image.resources)`
  —— 整库再克隆一份；
- `control_plane.rs::cached_replay` / `remember_replay` 每次都 clone 整个 replay；
- 峰值至少 2 份（常驻一份 + 校验克隆一份），加上提交路径的整库克隆（见 1.3）。

实测（打包构建 `Echo.app`，本机，真实资料库，启动后）：

| 指标 | 读数 | 口径 |
|---|---:|---|
| 主进程存活堆 | **284,629 KB**（278 MB） | `leaks <pid>`，2,083,327 个节点 |
| 主进程存活堆（两分钟后） | 283,704 KB（2,083,631 个节点） | 同上，几乎不变 |
| 主进程 `phys_footprint` | **440 MB → 76 MB** | `footprint -p <pid>`，同一进程、存活堆不变，两分钟内回落 |
| 主进程 `phys_footprint_peak` | 1,109 MB | 启动瞬态峰值 |
| 主进程 RSS | ~2.0 GB | 分配器保留页假象，不作口径 |

**三个口径必须分开看**：存活堆（`leaks`）说明「多少字节仍被持有」，物理占用
（`phys_footprint`）说明「多少页此刻在内存里」，峰值说明「最坏时刻占多少」。
本机实测显示，同一进程、存活堆几乎不变（283.8MB 上下）时，物理占用在两分钟内
**76MB → 101MB → 316MB** 地波动 —— 页面在宿主与进程之间反复进出。

对照 #212 记录的 `main` 基线（e4bfee63，同机同协议、8 分钟预热后的空闲态）：
五个自有进程合计 272.4 / 256.4 MB，其中 Rust 主进程 160.0 / 144.0 MB。**两次读数不在同一
状态下取得**（启动瞬态 vs. 预热后稳态），本 change 的收益因此 MUST 以同一轮、同协议的 A/B
实测判定，不预设数字（见 §7）；两个口径（存活堆 / 物理占用）的收益必须分别报告。

**推论**：≤200MB 的判定当前取的是「某一刻的物理占用」，而物理占用本身在 ±240MB 的幅度里
波动。因此本 change 的收益判定 MUST 以**存活堆**为主口径（稳定、可归因），
物理占用作为辅助口径，并记录波动区间。

### 1.3 提交路径上的第二笔账

`filesystem/durability/transaction.rs::commit_edit` 在发布任何提交标记之前调用
`checkpoint::preflight_capacity`（`checkpoint.rs:492`），它每次提交都：

1. `Contents::merge(replay, Some(batch))` —— **把整份重放克隆一遍**（含全部 payload 解析树）；
2. `portable::encode(&(&records, &states, &resources), LIMIT)` —— **把整库序列化成 ~71MB 缓冲**，
   只为判断是否超过 128MiB 安全限额；
3. `snapshot::preflight(&contents.states/records/resources)` —— **再按分片编码一遍**（合计同样
   ~71MB 流量），逐片比对 4MiB、合计比对 128MiB；
4. `materialized_files.clone()` —— 克隆物化索引，再逐条插入本批新增项。

这既是常驻内存的来源，也是 issue #209「编辑延迟」的来源。LD-14 要求「物化与检查点发布的
成本随增量而非全库」，当前实现没有满足。

## 2. 目标与非目标

### 目标

- **G1**：持久状态在进程内以原始字节形态常驻，同一份 34,686 条事实的常驻量从 315.3MB 降到
  序列化文本的量级（~70.8MB）。
- **G2**：每次提交前的容量预检不再克隆整份持久状态，也不再生成整库 JSON 缓冲；限额判定
  与改造前完全等价。
- **G3**：提交摘要、检查点内容摘要、落盘字节、SQLite 投影语义全部不变；既有资料库继续
  可读、可校验。
- **G4**：以同一轮同协议的 A/B 实测给出收益口径（issue #213）。

### 非目标

- **NG1**：不裁剪 pending / pending_disposition / receipt / sync_ledger 的历史事实（L3）。
  G1 之后常驻量仍随历史编辑次数线性增长，只是每条从 ~9KB 降到 ~2KB。
- **NG2**：不做磁盘清理。`state/operations/` 4.8GB、961 个分片里 404 个陈旧副本、39,593 个
  物化副本都不在本 change。
- **NG3**：不改同步协议语义、不改磁盘格式、不改 SQLite schema、不改 LAN 同步的传输格式。
- **NG4**：不改 `runtime-footprint` 的测量协议与阈值口径。
- **NG5**：不引入新的第三方 crate。

## 3. 分层、依赖方向与适用规范

| 关注点 | 落点 | 层级 |
|---|---|---|
| 持久状态的常驻形态与按需解析 | `domain/library/durability/` | Domain |
| 提交摘要与检查点摘要的不变量 | `domain/library/durability/`、`domain/library/portable.rs` | Domain |
| 容量预检的合并与计数 | `infrastructure/filesystem/durability/` | Infrastructure |
| 快照分片的测量 | `infrastructure/filesystem/durability/snapshot.rs` | Infrastructure |
| 只计数的 JSON 写入端 | `infrastructure/filesystem/portable_migration.rs` | Infrastructure |

依赖方向保持 `Infrastructure → Domain`：新增的 `StatePayload` 只依赖 `serde_json`，不依赖
文件系统、SQLite 或 UI；`serde_json::value::RawValue` 是 serde_json 自带类型，不引入新 crate。

适用规范条款：§2.1（新增 `payload.rs` 模块，单文件规模）、§3.1/§3.2（领域类型不外泄基础设施
概念，解析按需发生）、§4.1/§4.2（fmt/clippy、错误类型）、§5（目录是唯一持久事实来源，投影
可重建）、§8（测试与交付门槛）、§9（Core 公共 API 变化须写明兼容影响，摘要/恢复语义变化
须写明兼容与迁移方案）。

## 4. 决策

### D1：持久状态的常驻形态（L2）

**决策**：`DurableStateChange.payload` 的类型从 `serde_json::Value` 改为领域包装
`StatePayload`，其内部持有一段**规范化的原始 JSON 字节**。需要结构化内容时按需解析。

**为什么是领域包装而不是直接用 `RawValue`**：

- `serde_json::value::RawValue` 在 1.0.157 里**只实现了 `Clone` / `Debug` / `Display` /
  `Serialize` / `Deserialize` / `Default`，没有 `PartialEq` / `Eq` / `Hash`**。而
  `DurableStateChange`、`LibraryBatch`、`LibraryCommit` 都派生了 `Eq`/`PartialEq`，
  直接换类型会编译不过，也无处安放「相等应该怎么定义」。
- 「字节必须规范化」是一条领域不变量，应该只有领域层的一个入口能保证它；
- 解析按需发生的访问面（取值、解码成具体类型）属于领域语义，不该让每个调用点各自知道
  `serde_json::value::RawValue` 的存在。

**不变式**：

- **I1（规范化）**：`StatePayload` 的字节 == 同一事实用 `serde_json::Value` 重序列化后的字节。
  成立依据：`serde_json` 的 `Value::Object` 用 `BTreeMap` 存储对象键，工作区**未开启**
  `preserve_order`（`cargo tree -e features -i serde_json` 只有 `default`/`std`/`alloc`），
  因此 `to_string` 的输出与插入顺序无关，唯一，且 `to_string(to_string(v).parse()) == to_string(v)`
  幂等。
- **I1'（无条件规范化）**：`StatePayload` 的**两个**入口都做规范化 ——
  `from_value(Value)` 直接序列化；**反序列化实现也走 `Value` 再序列化**，
  而不是原样捕获磁盘字节。这样「字节是规范形式」不依赖「磁盘上一定存着规范字节」这个
  外部假设，既有资料库即便存了非规范字节也只是被规范化，不会让摘要漂移。
  规范化复用**序列化器自己的输出**（`serde_json::value::to_raw_value`，内部走
  `RawValue::from_owned`），不再把已经生成的文本重新解析一遍做校验 ——
  因此读入路径是「解析 + 序列化」两次遍历，对「今天读入时的解析 + 常驻」，
  净增量恰好是一次序列化。
- **I2（落盘一致）**：写路径落盘的载荷字节 == `StatePayload` 的字节。写路径先由 `Value`
  生成规范字节再封装，落盘时 `StatePayload` 原样输出该字节。
- **I3（摘要不变）**：`LibraryCommit::calculate_digest` 与 `LibraryCheckpoint::content_hash`
  都经 `PortableSerialize` 的 blanket impl（`serde_json::to_string(self)`）。
  配合 I1'，`StatePayload` 的 `Serialize` 原样输出的正是今天那份规范字节，
  **摘要逐字节不变**。注意今天的摘要哈希的是「解析后重新序列化的规范形式」，
  不是磁盘原始字节 —— 若直接用 `RawValue` 的原样输出，摘要会静默切换成「哈希磁盘字节」，
  从而与既有提交记录里保存的摘要不一致（既有测试 `durability/tests.rs` 里固定了旧摘要
  `68910618ffce…`）。
- **I4（相等性等价）**：`StatePayload` 的相等是字节比较。因 I1'，字节相等 ⟺ 结构相等，
  与今天 `Value` 的结构相等等价（数字字面量差异在 `Value` 里本就是不同的 `Number`，
  两边一致；唯一的例外是 `-0.0` 与 `0.0` —— 二者在 `Value` 里相等、规范字节不同，
  而持久状态载荷不含浮点数）。

**接口**：

- 构造：`StatePayload::from_value(&Value) -> Self`（序列化成规范字节）、
  `StatePayload::from_raw(&str) -> Result<Self, Error>`（校验是合法 JSON 后规范化）；
- 访问：`try_value(&self) -> Result<Value, Error>`（按需解析）、`decode<T: DeserializeOwned>(&self) -> Result<T, Error>`
  （按需解成具体类型）、`decode_field<T>(&self, field) -> Result<Option<T>, Error>`
  （只解命名字段、其余字段跳过，不建整棵树）、`decode_required_field<T>(&self, field) -> Result<T, Error>`
  （缺失即解码失败，让调用方按「坏事实」而不是「没这个字段」上报）、
  `get(&self, field) -> Option<Value>`（按需取字段）；
- 修改：`mutate<F>(self, edit) -> Result<Self, Error>` —— **唯一的修改入口**，
  「解析 → 修改 → 重新规范化」，不允许外部直接改字节；
- 领域规则：`DurableStateChange::scoped` 仍以 `Value` 接收（先插入 `state_key` 再封装），
  `DurableStateChange::validate` 内部按需解析。

**读路径为什么是可失败的**：JSON 读取器拒绝嵌套过深的文档（上限 128 层）。规范化
把文档变成文本后，文本可能比读取器能接受的更深 —— 只在**程序化**构造出这种文档时
才会发生（局域网协议把载荷深度限制在 64，磁盘读入的文档受读取器自己的上限约束）。
改造前 `scoped` 直接在内存里的 `Value` 上插入字段，从不重新解析，因此没有这个失败
面。现在 `try_value` / `mutate` 都返回错误：读不回来的事实被**报告**（永久冲突），
而不是让进程在 panic 里退出。

**影响面（按需改造的调用点）**：

领域层（`domain/library/durability/`）：

| 位置 | 今天的用法 | 改后 |
|---|---|---|
| `durability.rs::DurableStateChange::validate` | `payload.get("state_key")`、`from_value(payload.get("frozen"))` | 按需解析后取字段 |
| `durability.rs::DurableStateChange::scoped` | `payload.as_object_mut().insert("state_key", …)` | 先在 `Value` 上插入再封装 |
| `durability/state.rs::validate_payload` | `payload.get("schema")` 等 | 解析一次后复用 |
| `durability/{publication,artist_cover}.rs` | `from_value(payload.clone())`、`payload["x"]` | `payload.decode()` / 解析后取值 |
| `durability/adoption/decision.rs` | `payload["frozen"]`、`payload.get("sequence")` | 同上 |
| `durability/artist_cover.rs::from_change` | `from_value(payload.clone())` | `payload.decode()`，去掉一次克隆 |
| `domain/object_store/journal.rs::Fact::decode` | `from_value(payload.clone())` | `payload.decode()`，去掉一次克隆 |
| `domain/object_store/{identity.rs, journal/{replay,artist,capture,deletion}.rs}` | `payload["body"]["fact"]`、`payload.pointer(...)` | 解析后取值 |

SQLite 投影层（`infrastructure/sqlite/`）：`durability_projection/sync_state/**`、
`durability_projection/retained/**`、`durability_projection/confirmation.rs`、
`sync/durability.rs`、`sync/durability/publication.rs`、`sync/durability/page.rs`
—— 全部是 `payload.get(...)` / `payload["x"]` / `from_value(payload.clone())`。

应用层（`application/`）：`scan/durable.rs`、`import/batch.rs`、`delete/intent.rs`、
`object_store/**`、`recover/mod.rs`、`trash.rs`；以及 `crates/echo-desktop` 的
`runtime/player/recorder.rs`。

**规模**：约 70+ 处生产调用点，其中 3 处会**就地修改**载荷
（`durability.rs::scoped`、`sync/durability.rs::complete_confirmations`、
`sync/durability/publication.rs::matches_staged`），必须「解析 → 修改 → 重新规范化」。

**代价与取舍**：

- 校验路径从「解析一次并保留」变成「解析一次并丢弃」。今天的 `from_value` 需要先克隆子树，
  新的 `decode` 直接解析原始字节，**单条成本不升反降**；总 CPU 由「解析 + 常驻」变成
  「解析 + 丢弃」，常驻收益即为净收益。
- **错误分类保持不变**：载荷不是 JSON 对象、缺 `state_key`、缺 `frozen` / `disposition`
  体，这些坏事实的判定与改造前逐条一致 —— 永久性冲突仍是 `Conflict`（或投影路径原本的
  `Storage`），不被降级成瞬时的 `Unavailable`（那是「重试可能好」的语义，坏事实重试不会好）。
  投影路径用 `decode_required_field` 把「缺字段」也算成解码失败，从而回到原来的错误类别。
- **投影路径不能按需解析到零成本**：投影要在一堆保留事实里找匹配项，而匹配条件写在
  **载荷**里。`retained/resource_publication.rs` 的收据 → 位置匹配因此改成先用**键**
  （`StateTarget::ResourceLocation { object }` 与 `StateNamespace::Library`）收窄，
  再读载荷 —— 否则每张收据都要把全部保留事实的载荷解析一遍（N×M 次解析）。
  代价：一条「载荷说是位置事实、键却不是」的损坏事实会被跳过而不是报错（今天会报冲突）。
- `DurableStateChange.payload` 是 Core 的公开字段，类型变化属于 §9 的「Core 公共 API 变化」，
  影响面覆盖 crates/echo-core、crates/echo-sync、crates/echo-object-store、
  crates/echo-desktop、apps/desktop/src-tauri（见 §5.1）。

### D2：容量预检改为只计数（L1）

**决策**：`preflight_capacity` 改为「按引用合并 + 只计数」，不克隆值、不生成整库缓冲。

- `Contents` 拆成借用视图：键仍是 `storage_key()` / `object_key()` 的计算结果（与今天同样
  每条一次 `String` 分配），**值改为引用**。合并语义不变（后写覆盖先写）。
- `portable_migration.rs` 增加 `measure<T: Serialize>(value: &T, limit: usize) -> Result<usize, Error>`：
  用只计数的 `std::io::Write` 实现喂 `serde_json::to_writer`，**不保存字节**；超限的错误类别
  与 `encode` 一致。
- `snapshot.rs` 的 `leaves` 拆成「产出字节」与「只测量」两个入口：`publish_reusing` 仍要字节，
  `preflight` 改为逐分片 `measure`，每片单独与 4MiB 比较、合计与 128MiB 比较 —— 与今天的
  `leaves()` 判定等价。
- `materialized_files.clone()` 改为借用视图 + 只插入本批新增项。

**等价性论证**：

- 整库限额：今天 `encode(&(&records, &states, &resources), LIMIT)` 对三段合并视图计字节；
  改后 `measure` 对**同一结构**（`BTreeMap` 键序一致、引用序列化等同于值）计字节，
  计数逐字节相同，限额判定不变。
- 分片限额：今天的 `leaves()` 是「编码整片 → 比较 `bytes.len()`」，改后是「只计数整片 →
  比较计数」，判定等价。
- `Contents::merge` 今天的 `insert` 覆盖语义保留；重复键检测本来就不在这里（在
  `LibraryBatch::validate`），不受影响。

**收益**：每次提交消除 34,686 条事实的克隆（~315MB 量级的瞬时分配）、~71MB 的整库 JSON
缓冲、以及逐分片重复编码的 ~71MB 流量。这是 #209 编辑延迟的直接来源。

### D3：协议与磁盘格式不变

- 落盘字节不变（I2）；检查点内容摘要不变（I3）；提交摘要不变（I3）。
- 既有资料库无需迁移即可读取：`Coverage` 锚点、快照分片、提交正文、SQLite 投影全部按今天的
  格式解释。
- **今天摘要哈希的是什么**：`LibraryCommit::calculate_digest` / `LibraryCheckpoint::content_hash`
  经 `PortableSerialize` 的 blanket impl 做 `serde_json::to_string` —— 哈希的是
  **解析后重新序列化的规范形式**，不是磁盘原始字节，且 `LibraryCommit::validate` 在读回时
  会重算并比对，既有测试里固定了旧摘要常量。因此「字节是规范形式」必须做成**无条件不变量**
  （I1'：反序列化也规范化），而不是依赖「所有写者都用 `to_string`」这一外部假设。
- 兼容性风险集中在「摘要与相等性」两处，由 I1'/I4 与专门的回归测试兜底（§6 R1/R2）。

### D4：依赖变更

工作区 `serde_json` 显式开启 `raw_value` feature：

```toml
serde_json = { version = "1", features = ["raw_value"] }
```

- 现状：该 feature 目前只由 axum / tauri / serialize-to-javascript 传递开启。
  `cargo test -p echo-core` 单独构建 echo-core 时不在这棵依赖树里，**必须显式声明**，
  否则单独构建会编译失败。
- 不新增 crate，`Cargo.lock` 不变（feature 不进锁文件），许可清单（task 18.1）不受影响。

## 5. 影响面

### 5.1 代码

| 模块 | 改动 |
|---|---|
| `domain/library/durability/payload.rs`（新增） | `StatePayload` 类型与 I1/I1'/I4 的单元测试 |
| `domain/library/durability.rs` | `DurableStateChange.payload` 类型、构造（`new`/`scoped`）、校验入口 |
| `domain/library/durability/{state,publication,artist_cover}.rs`、`durability/adoption/decision.rs` | 按需解析的结构化校验；相等性改按规范字节比较 |
| `domain/object_store/journal.rs` 及 `journal/{replay,artist,capture,deletion}.rs`、`object_store/identity.rs` | `Fact::decode` 等改为对原始字节解码/取值 |
| `infrastructure/sqlite/durability_projection/**`（`sync_state/**`、`retained/**`、`confirmation.rs`） | 投影侧取值改为按需解析；`retained.rs` 写入 `envelope_json` 的字节保持不变 |
| `infrastructure/sqlite/sync/durability.rs`、`sync/durability/{publication,page}.rs` | 导出路径按规范字节封装；3 处就地修改载荷改为「解析 → 修改 → 重新规范化」 |
| `application/{scan,import,delete,object_store,recover}/**`、`application/trash.rs` | 取值与相等性改为按需解析 |
| `crates/echo-desktop`（`runtime/player/recorder.rs`）、`apps/desktop/src-tauri` | 读取 `DurableStateChange.payload` 的调用点 |
| `infrastructure/filesystem/durability/checkpoint.rs` | 借用合并视图；`preflight_capacity` 只计数 |
| `infrastructure/filesystem/durability/snapshot.rs` | `leaves` 拆出只测量的分片入口 |
| `infrastructure/filesystem/portable_migration.rs` | `measure`（只计数写入端） |

### 5.2 治理登记

- `docs/traceability.md`：新增场景行与基线计数（场景 ID 是位置派生的，新 Requirement 必须
  追加在 `library-durability` 规格末尾，新场景追加在所属 Requirement 末尾）。
- `scripts/verify/scenario-commands.mjs`：每个新场景 ID 必须有命令与 evidence 条目。
- `scripts/verify/manifest.json`：由 `gen-scenario-manifests.mjs` 生成，不手工编辑。

## 6. 风险与对策

| 风险 | 影响 | 对策 |
|---|---|---|
| R1 摘要漂移 | 既有资料库读不出来、提交被拒 | I1'/I3 把「字节是规范形式」做成无条件不变量（反序列化也规范化），而不是依赖「磁盘上一定存着规范字节」；固定 fixture 的摘要回归测试（与改造前同值），并保留既有固定旧摘要的测试 |
| R2 相等性从结构相等变为字节相等 | 操作幂等判定误判不等 | I4；构造路径强制规范化；补一条「非规范键序/多余空白」的构造用例 |
| R3 反序列化时多一次规范化序列化 | 冷启动与恢复变慢 | 今天的读入本来就要解析，净增量是一次序列化；测量冷启动与恢复耗时（tasks 2.9）；出现回退时按「单条解析结果在消费点内复用」处理，不回到常驻解析态 |
| R4 热路径重复解析 | 播放/同步路径 CPU 上升 | 实现前先清点消费者；把重复解析收敛到消费点一次解析 |
| R5 Core 公开字段类型变化 | 跨 crate 编译失败 | 一次性清点全部调用点（§5.1），编译期暴露；不保留双形态过渡层 |
| R6 就地修改载荷的 3 处调用点 | 改写后字节不再是规范形式 | 这 3 处统一走「解析 → 修改 → 重新规范化」，并在 `StatePayload` 上提供唯一的修改入口，不允许外部直接改字节 |
| R7 借用视图的键分配仍是 O(全库) | 每次提交仍有约 1.4MB 瞬时分配 | 相对今天的 ~386MB 已是两个数量级的改进；进一步优化（缓存 storage_key）需要改磁盘格式，超出本 change |
| R8 `checkpoint::load` 的校验仍要克隆整库 | 冷启动多一次整库拷贝 | 克隆的是**规范字节**（~71MB）而不是解析树（今天 ~315MB），量级已降 4.4 倍；彻底消除需要把 `LibraryBatch::validate` 改成借用式签名，超出本 change |

## 7. 测量与验收口径

- **构建**：打包构建（`pnpm build` + tauri bundle），与基线同一台机器、同一协议。
- **协议**（沿用 `scripts/verify/runtime-footprint.mjs` 的既有口径）：预热 8 分钟；屏幕点亮；
  Echo 处于前台；主窗口停在「音乐库/全部歌曲」；刘海播放条收起未悬停；对象存储同步空闲；
  同一首曲目、单曲循环；空闲读数要求传输暂停。
- **分段**：A/B/A/B 交替（基线构建 → 本分支构建 → 基线构建 → 本分支构建），每段独立启动。
- **指标**：五个自有进程的 `phys_footprint` 合计与主进程单项；主进程 `leaks` 存活堆与节点数；
  空闲态合计是否落进 200MB（目标）/ 300MB（降级档）。
- **主口径**：**存活堆**（`leaks`）。它是稳定量，能归因到「持久状态解析态」这一项；
  物理占用在同一进程上实测会在 76–316MB 之间波动（§1.2），单点采样不足以判定收益。
  物理占用作为辅助口径，必须同时记录采样时刻与波动区间。
- **编辑延迟**（#209）：以 `scripts/verify/release-edit-latency.mjs` 的既有口径测提交到
  可见的延迟分布，与基线同轮对比。
- **反例纪律**：同一构建跨轮 16MB 的波动不记作收益；跨轮绝对值不可比，只有同轮同协议
  的 A/B 可比。

### 7.1 进程内实测（同机 A/B，真实资料库）

对照实现是改造前的提交 `209a44c5`，测量工具源码逐字相同（见
`notes/durable-state-residency.md`）。对象是本机真实资料库的 34,792 条事实 /
70.9 MB 分片。

| 项 | 改造前 | 本分支 | 变化 |
|---|---:|---:|---:|
| 常驻（生产路径持有整库） | 249.2 MB | **61.7 MB** | **-187.5 MB（-75%）** |
| 整库内容摘要 | `16f19258…f658e` | `16f19258…f658e` | **逐字节相同** |
| 冷启动/严格恢复的整库读取 | 295.6 ms | 399.4 ms | +103.8 ms |
| 每次提交的容量预检（代理口径） | 72.1 ms | **15.1 ms** | **-79%** |
| 每次提交刷新 replay 缓存（代理口径） | 32.6 ms | **5.3 ms** | **-84%** |
| 整库序列化 | 37.0 ms | 9.7 ms | -74% |

**R3 的实测结论**：读入多一次序列化让整库读取慢了 103.8 ms（评审修复把规范化
改成复用序列化器输出、去掉一次重解析之后，从 128.1 ms 降下来），但每次提交
省下 84 ms（预检 + replay 缓存刷新不再深拷贝解析树，序列化从走树变成原样
拷贝字节），一次提交即抵平，两次提交起净收益为正；而 187.5 MB 是每次提交、
每次读取都省下的常驻量。这与 R3 的对策一致 —— 回退路径（不回到常驻解析态）
没有被触发。

**编辑延迟（#209，任务 6.3）**：`pnpm verify:perf` 的 release 口径，本机 macOS 独占运行。
50 ms 的 p95 阈值是在 ubuntu runner 上标定的，**本机两边都超标**（基线 10000 首
create_playlist p95 = 50.2 ms），因此判定口径是同机 A/B 的相对差：

| 规模 | 操作 | 基线 p95 | 本分支 p95 | 变化 |
|---|---|---:|---:|---:|
| 1000 首 | add_to_playlist | 38.5 ms | 31.9 ms | -17.2% |
| 1000 首 | create_playlist | 39.2 ms | 28.9 ms | -26.3% |
| 1000 首 | remove_from_playlist | 35.2 ms | 29.5 ms | -16.2% |
| 1000 首 | favorite | 31.2 ms | 26.2 ms | -16.1% |
| 10000 首 | add_to_playlist | 48.5 ms | 44.2 ms | -8.9% |
| 10000 首 | create_playlist | 50.2 ms | 48.4 ms | -3.7% |
| 10000 首 | remove_from_playlist | 51.2 ms | 48.2 ms | -5.7% |
| 10000 首 | favorite | 41.6 ms | 31.5 ms | -24.4% |

**八项全部更快，没有回退。**

**打包构建 A/B（A/B/A/B 交替，同机同协议）**：

| 轮次 | 构建 | 5 进程 `phys_footprint` 合计 | 主进程 `phys_footprint` | 主进程存活堆 | 存活堆节点数 |
|---|---|---:|---:|---:|---:|
| A1 | 基线（= `main` 的应用代码） | 263.3 MB | 144.8 MB | 283,163 KB（276.5 MB） | 2,081,848 |
| B1 | 本分支 | 217.0 MB | 97.1 MB | 87,684 KB（85.6 MB） | 238,718 |
| A2 | 基线 | 259.8 MB | 139.6 MB | 282,996 KB（276.4 MB） | 2,080,162 |
| B2 | 本分支 | 217.8 MB | 98.6 MB | 87,835 KB（85.8 MB） | 236,971 |

- **主口径（存活堆）：276.5 MB → 85.7 MB，-190.8 MB（-69.0%）**，与进程内
  实测的 -187.7 MB 吻合。两轮各自复现（基线两轮差 0.2MB，本分支两轮差
  0.2MB），收益远在噪声之外。
- 辅助口径（物理占用）：主进程 142.2 MB → 97.9 MB；5 进程合计 261.6 MB →
  217.4 MB。降幅小于存活堆，因为释放的是可回收的解析树，辅助进程各自的页
  开销不变。
- **目标判定**：5 进程合计 217.4 MB，落进 300MB 降级档，**未落进 200MB
  目标**。剩余 ~120MB 在四个 WebKit 辅助进程（渲染器 / GPU / 网络）里，与
  持久状态无关。
- 四个构建-测量轮次之后，既有资料库的覆盖检查点摘要、提交摘要、库序号、
  事实数与字节数、`library_recovery_records` 行数**逐项不变**：两个构建读
  的是逐字相同的资料库，摘要一条不差。
- 这四轮测的是评审修复**之前**的构建。评审修复只动错误分类、按需解码的粒度与
  规范化的实现方式，**不改变载荷的持有形态**（规范字节逐条相同），因此上表的
  存活堆与节点数对当前代码仍然成立；受影响的只有读入与投影的 CPU（见 §7.1 上表）。

## 8. 备选方案与否决理由

| 方案 | 结论 | 理由 |
|---|---|---|
| 只少拷贝几份（少克隆、不缓存） | 否决 | 不改变「持有解析态」这个根因；#199 的逐项排查已证明这一族做法救不了常驻内存 |
| 只保留「当前事实」（丢掉历史四类） | 留给 L3 | 能把 315.3MB 降到 ~72.4MB，但要动同步证据链与恢复语义，属另一个 change 的范围 |
| 把 payload 直接换成 `RawValue` | 部分采纳 | 采纳其承载方式，但用领域包装承载，以把「规范化」这条不变量收在领域层 |
| 用 `Arc` 共享整库副本 | 已否决 | #212 实测 +230MB 常驻，比现状更差 |
| 引入自研的 JSON DOM / 压缩存储 | 否决 | 新增复杂度与依赖，收益不如 D1 |

## 9. 兼容与迁移

- **Core 公共 API**：`DurableStateChange.payload` 的公开字段类型变化（§9 要求写明）。
  影响 crate：echo-core、echo-sync、echo-object-store、echo-desktop、echo-app。
  无 IPC / Tauri command / Flutter Binding 变化；无远端协议变化。
- **UUID、哈希、文件路径、导入恢复、墓碑语义**：均不变。摘要字节不变（I3），落盘字节不变
  （I2），恢复与投影路径不变。
- **迁移**：**不需要**。既有资料库按今天的格式解释即可，无需重新生成检查点或重建投影。
- **回退**：改动集中在领域类型与预检实现，回退即恢复今天的 `Value` 形态与克隆式预检；
  磁盘数据在两种形态下都可读。

## 10. 后续

- **L3**：裁剪每-mutation 历史（pending / pending_disposition / receipt / sync_ledger），
  以及 `export_sync_state_scoped` 的全表导出。这是「内存随编辑次数线性增长」的真正解法，
  需要单独评估同步证据链与恢复语义。
- **磁盘侧**：`state/operations/` 4.8GB 与陈旧分片的回收策略。
