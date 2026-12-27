# 持久状态常驻量与读取代价实测（2026-12-27）

对应任务 1.2、1.4、2.8、2.9。测量对象是本机的真实资料库
`~/Music/音乐库/echo`（只读打开，锚点与分片都不写入）。

## 工具

`crates/echo-core/examples/durable_state_residency.rs`（计数分配器 + 计时）：

```sh
cargo run --release -p echo-core --example durable_state_residency -- ~/Music/音乐库/echo
```

工具读 `state/coverage-checkpoint.json` 的 `state_snapshot`，遍历它引用的
256 个分片，把 34,792 条事实分别按三种形态各持有一遍，报告每种形态的存活
堆字节与构建耗时。三种形态的**信封部分完全相同**（`kind` / `id` / `key` 用
真实的 `StateKind` / `Uuid` / `StateKey` 类型），只有载荷的持有形态不同：

| 形态 | 载荷的持有形态 |
|---|---|
| `parsed` | `serde_json::Value` 解析树（改造前） |
| `canonical` | 规范 JSON 字节（当前实现：`Value` → `to_string`） |
| `raw` | 读到的原始字节（`Box<RawValue>`，不建树） |

工具另外测两段生产路径：

- `production`：读入分片 → 算整库内容摘要 → 逐条校验事实（冷启动与严格恢复
  付的代价）；
- `preflight` / `replay clone` / `serialize`：每次提交付的代价（容量预检、
  提交后刷新 replay 缓存、整库序列化）。

## A/B 对照（同一台机器、同一份工具源码、独占运行）

对照分支是改造前的提交 `209a44c5`（独立 worktree
`/Users/xian/Project/music/echo-213-pre`），工具源码逐字相同，唯一差别是
`DurableStateChange.payload` 的类型。

下表是**评审修复之后**的同轮复测（2026-12-27，两次运行前后相邻、互不重叠）。

### 持有形态

| 形态 | 改造前 | 本分支 |
|---|---:|---:|
| `parsed` | 258,753,712 B / 111.6 ms | 258,753,712 B / 129.0 ms |
| `canonical`（= 生产路径的持有形态） | 258,753,712 B / 109.1 ms | **71,295,938 B / 180.1 ms** |
| `raw` | 71,295,938 B / 90.3 ms | 71,295,938 B / 89.8 ms |

分片在磁盘上合计 70,911,232 B（70.9 MB），每条事实平均 2,038 B。

### 生产读取路径（读入 + 内容摘要 + 逐条校验）

| | 改造前 | 本分支 | 变化 |
|---|---:|---:|---:|
| 耗时 | 295.6 ms | 399.4 ms | **+103.8 ms** |
| 常驻 | 249,249,521 B（249.2 MB） | **61,730,627 B（61.7 MB）** | **-187.5 MB（-75%）** |
| 内容摘要 | `16f1925861f1154509ce44638d3dbd2b2dd93d52344380395b62af956c8f658e` | `16f1925861f1154509ce44638d3dbd2b2dd93d52344380395b62af956c8f658e` | **逐字节相同** |

评审修复把「规范化不再重解析」（`to_raw_value`）之后，读入增量从 **+128.1 ms
降到 +103.8 ms**；剩下的增量就是「解析 + 重新序列化」相对「只解析」的那一次序列化。

### 每次提交的代价

| | 改造前 | 本分支 | 变化 |
|---|---:|---:|---:|
| 容量预检（克隆 + 序列化整库） | 72.1 ms / 243.2 MB | **15.1 ms / 56.7 MB** | **-79%** |
| 提交后刷新 replay 缓存（深拷贝整份 replay） | 32.6 ms / 243.2 MB | **5.3 ms / 56.7 MB** | **-84%** |
| 整库序列化 | 37.0 ms | 9.7 ms | -74% |

> 上表的「容量预检」与「replay 缓存」是**代理口径**（克隆 + 序列化整库）：
> 工具源码在两个分支上逐字相同，测的是「载荷形态改变后，同样的工作量便宜多少」。
> 真实的 `preflight_capacity` 已经是「借用合并 + 只计数」，连克隆都没有，
> 因此分支侧的真实代价**低于**表中的 15.1 ms。

## 结论

1. **常驻量目标达成**：同一份资料库的持久状态从 249.2 MB 的解析态降到
   61.7 MB，恰好等于序列化文本的量级（膨胀 3.65× → 0.87×）。这与 §1.1 里
   「34,686 条 / 315.3 MB / 4.6×」的定位结论一致（本次多出 106 条事实，
   且口径是计数分配器的净存活字节，不含分配器自身的页开销）。

2. **摘要在真实资料库上逐字节不变**：整库内容摘要在改造前后完全相同
   （`16f19258…f658e`）。这是比固定 fixture 更强的证据 —— 34,792 条真实事实
   的规范字节没有一条发生漂移，既有资料库不需要迁移。

3. **`canonical` 与 `raw` 的存活字节逐字节相等**（71,295,938 B）。这说明
   磁盘上的载荷字节**已经是规范形式** —— 每条事实的规范文本长度与原始长度
   完全相同，一条不差。这是「既有资料库不需要迁移」的直接证据。

4. **CPU 的账要分开算**：
   - 冷启动/严格恢复的整库读取 **+103.8 ms**（多一次「解析 → 重新序列化」）；
   - 每次提交的容量预检与 replay 缓存刷新合计 **-84 ms**（代理口径；
     真实预检不再克隆整库，实际更多），整库序列化再省 **-27 ms**。
   - 一次提交就把读取的代价抵掉；两次提交起净收益为正。而内存是每次提交、
     每次读取都省下的 187.5 MB。

## 决策：读入仍然规范化（不改成 `raw`）

`raw` 与 `canonical` 的**内存完全相同**，差别只在读回 CPU 与一条不变量：

- `raw` 的成立前提是「磁盘上的载荷字节一定是规范形式」。今天成立（上面的
  读数逐条相等），但那是一个**外部假设**：任何非本仓库写出的载荷字节都会
  让提交摘要与检查点摘要漂移，既有资料库直接读不出来。
- `canonical` 把「字节是规范形式」做成无条件不变量（design D1 的 I1'），
  代价是每次整库读取多一次序列化。

摘要漂移的后果是「既有资料库读不出来」—— 不可逆的数据可用性事故。因此
保留规范化。

若后续实测（任务 6.1/6.4）显示冷启动 CPU 仍不达标，可回到本节：改用 `raw`
并加一条**回退校验** —— 先用原始字节算摘要；摘要不匹配时再把载荷规范化后
重算一次，仍不匹配才算损坏。这样「非规范字节」与「真的损坏」被区分开，
规范化只作为兜底路径存在。

## 评审修复

实现完成后由评审代理逐条检查（10 条发现，3 条高危），逐条处理如下：

| 评审发现 | 处理 |
|---|---|
| **高** 载荷不是 JSON 对象时，坏事实的判定从永久 `Conflict` 变成瞬时 `Unavailable` | `require_state_key` 把解码失败映射回 `Conflict`（与改造前逐字一致）；「坏事实 = 可重试」是错误的语义 |
| **高** 投影路径把「缺 frozen / disposition 体」从 `Storage` 改成 `Conflict` | 新增 `decode_required_field`：缺字段算作解码失败，回到原来的 `Storage` |
| **高** `retained/resource_publication.rs` 为每张收据解析**全部**保留事实的载荷（N×M 次解析） | 先用键（`StateTarget::ResourceLocation { object }` 与命名空间）收窄，再读载荷 |
| 中 `StatePayload::get` 整份解析并克隆子树 | 改为只解命名字段（`decode_field`），其余字段跳过 |
| 中 `complete_confirmations` 把全部账本载荷解析成 Value 并整张常驻 | 账本按规范字节留在映射里，只在继承五个字段时按需解码 |
| 中 `scoped` 每次 3 次解析 + 2 次序列化 | 规范化复用序列化器输出后，降到 1 次序列化 + 1 次解析 |
| 中 `journal::fact_name` 从 O(1) 变成扫整份载荷 | 保留：它**不建树**（其余字段跳过），代价只是扫描 |
| 中 读路径从 1 遍变成 3 遍 | 规范化改用 `serde_json::value::to_raw_value`（内部 `from_owned`，不重解析），读路径回到 2 遍 |
| **中** 载荷嵌套深于 JSON 读取器的上限时，`value()` / `mutate()` / `scoped()` 会 **panic**（改造前的 `scoped` 在内存里的 `Value` 上就地改字段，从不重新解析，没有这个失败面） | 读路径改为可失败：`StatePayload::try_value() -> Result<Value, Error>`，`mutate` 用它，读不回来的事实报**永久冲突**而不是让进程退出；新增回归测试 `library_durability_a_payload_deeper_than_the_reader_accepts_is_reported` |
| 低 design §5.1 的漂移声明 | 更正（`frozen.rs` 实际未改；`checkpoint::load` 的校验克隆仍在，但克隆的是字节不是树） |
| 低 字节相等 vs 结构相等 | 记录：唯一分歧是 `-0.0` 与 `0.0`，而持久状态载荷不含浮点数 |

评审之后新增的测量见下面两节。

## 编辑延迟（#209，任务 6.3）

口径：`pnpm verify:perf`（`scripts/verify/run-release-edit-latency.mjs`），
release 构建，本机 macOS **独占**运行（两次运行前后相邻、互不重叠）。
基线 = 改造前的应用代码（`209a44c5`，独立 worktree + 独立 target 目录），
本分支 = 评审修复后的当前代码。

**50 ms 的 p95 阈值是在 ubuntu runner 上标定的**：本机 macOS 上**两边都超标**
（基线 10000 首的 create_playlist p95 = 50.2 ms，remove = 51.2 ms），
所以判定口径是**同机 A/B 的相对差**，不是绝对阈值。

`directory_commit` 的 p95（毫秒）：

| 规模 | 操作 | 基线 | 本分支 | 变化 |
|---|---|---:|---:|---:|
| 1000 首 | add_to_playlist | 38.5 | 31.9 | **-17.2%** |
| 1000 首 | create_playlist | 39.2 | 28.9 | **-26.3%** |
| 1000 首 | remove_from_playlist | 35.2 | 29.5 | **-16.2%** |
| 1000 首 | favorite | 31.2 | 26.2 | **-16.1%** |
| 10000 首 | add_to_playlist | 48.5 | 44.2 | **-8.9%** |
| 10000 首 | create_playlist | 50.2 | 48.4 | **-3.7%** |
| 10000 首 | remove_from_playlist | 51.2 | 48.2 | **-5.7%** |
| 10000 首 | favorite | 41.6 | 31.5 | **-24.4%** |

**判定：编辑延迟没有回退，八项全部更快。** 收益来自容量预检不再克隆整库、
replay 缓存刷新不再深拷贝解析树（见上面的「每次提交的代价」）。

## 打包构建 A/B 实测（任务 6.1、6.2）

两个构建：

- **基线** = `209a44c5`（应用代码与 `main`（e4bfee63）逐字相同，只有 openspec
  提案文件不同），打包于
  `echo-213-pre-target/aarch64-apple-darwin/release/bundle/macos/Echo.app`；
- **本分支** = `perf/reduce-durable-state-residency`，打包于
  `target/aarch64-apple-darwin/release/bundle/macos/Echo.app`。

协议（两个构建逐字相同）：资料库 `~/Music/音乐库` 已注册且为主动资料库；启动后
停在「音乐库 / 全部歌曲」（484 首）；预热 4 分钟后连续取 3 个样本、间隔 30 秒；
每个样本测全部 5 个自有进程的 `vmmap -summary` 物理占用，并对主进程取
`leaks` 的存活堆。测量用 `notes/measure-footprint.mjs`（原始输出见
`notes/footprint-ab-ab.log`）。

| 轮次 | 构建 | 5 进程 `phys_footprint` 合计 | 主进程 `phys_footprint` | 主进程存活堆 | 存活堆节点数 |
|---|---|---:|---:|---:|---:|
| A1 | 基线 | 263.3 MB | 144.8 MB | 283,163 KB（276.5 MB） | 2,081,848 |
| B1 | 本分支 | 217.0 MB | 97.1 MB | 87,684 KB（85.6 MB） | 238,718 |
| A2 | 基线 | 259.8 MB | 139.6 MB | 282,996 KB（276.4 MB） | 2,080,162 |
| B2 | 本分支 | 217.8 MB | 98.6 MB | 87,835 KB（85.8 MB） | 236,971 |

**判定（主口径：存活堆）**

- 主进程存活堆 **276.5 MB → 85.7 MB，-190.8 MB（-69.0%）**；节点数
  -88.6%。这与进程内实测的 -187.7 MB（243.7 → 56.7 MB）吻合 —— 差额是主进程
  里除持久状态以外的部分。
- 主进程 `phys_footprint` 142.2 MB → 97.9 MB（-44.3 MB）；5 进程合计
  261.6 MB → 217.4 MB（-44.2 MB）。物理占用的降幅小于存活堆，因为释放的是
  解析树这种可回收内存，WebContent 等辅助进程各自的页开销不变。
- 5 进程合计 **217.4 MB**：落进 300MB 降级档，**未落进 200MB 目标**。剩余
  ~120MB 在四个 WebKit 辅助进程里（渲染器、GPU、网络），与持久状态无关，
  属于渲染层口径（#212 已单独处理）。
- 两轮各自复现：基线两轮相差 3.5MB（物理占用）/ 0.2MB（存活堆），本分支两轮
  相差 1.5MB / 0.2MB，收益远在噪声之外。

**既有资料库在四次测量后逐项不变**（这是任务 1.4 的对照项）：

| 项 | 测量前 | 四轮测量后 |
|---|---|---|
| 覆盖检查点摘要 | `0613f503…a822b` | `0613f503…a822b` |
| 提交摘要 | `7520d302…1d6c4` | `7520d302…1d6c4` |
| 库提交序号 | 4,845 | 4,845 |
| 持久状态事实数 / 字节 | 34,792 / 70,911,232 | 34,792 / 70,911,232 |
| SQLite `library_recovery_records` | 18,214 | 18,214 |

两个构建读的是**逐字相同**的既有资料库，摘要与事实数一条不差。

## 既有资料库基线（任务 1.4）

对象：`~/Music/音乐库/echo`（本机真实资料库，只读）。改造前后逐项比对：

| 项 | 值 |
|---|---|
| 库 ID | `69aa7cac-9b4a-406a-b4ac-39af600750ce` |
| 库提交序号 | 4,845 |
| 覆盖检查点摘要（锚点 `digest`） | `0613f503b50b1dfd4f49e0285b21b003c90118e9ba21c73eac83213472fa822b` |
| 提交摘要（锚点 `head_digest`） | `7520d3028917da3e776161d15a5d5c203e9e66424b264c737ca738519ee1d6c4` |
| 持久状态事实数 | 34,792（256 个分片 / 70,911,232 B） |
| SQLite `library_recovery_records` 行数 | 18,214 |

改造后的核对方式：用本分支的打包构建打开同一个资料库，确认锚点摘要与提交
摘要不变、`library_recovery_records` 行数不变（投影可重建），并用上面的测量
工具确认整库内容摘要仍是 `16f19258…f658e`。

## 复现

```sh
# 本分支
cargo run --release -p echo-core --example durable_state_residency -- ~/Music/音乐库/echo

# 改造前对照（独立 worktree，工具源码逐字相同）
git worktree add /Users/xian/Project/music/echo-213-pre 209a44c5
cp crates/echo-core/examples/durable_state_residency.rs \
   /Users/xian/Project/music/echo-213-pre/crates/echo-core/examples/
cd /Users/xian/Project/music/echo-213-pre
CARGO_TARGET_DIR=/Users/xian/Project/music/echo-213-pre-target \
  cargo run --release -p echo-core --example durable_state_residency -- ~/Music/音乐库/echo
```

对照 worktree 的 `Cargo.toml` 需要临时给 `serde_json` 打开 `raw_value`
（只影响 `raw` 那一段测量，不影响被测代码路径）。
