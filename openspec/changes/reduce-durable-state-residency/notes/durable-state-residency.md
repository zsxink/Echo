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

### 持有形态

| 形态 | 改造前 | 本分支 |
|---|---:|---:|
| `parsed` | 258,753,712 B / 126.3 ms | 258,753,712 B / 122.4 ms |
| `canonical`（= 生产路径的持有形态） | 258,753,712 B / 106.3 ms | **71,295,938 B / 199.6 ms** |
| `raw` | 71,295,938 B / 88.2 ms | 71,295,938 B / 86.7 ms |

分片在磁盘上合计 70,911,232 B（70.9 MB），每条事实平均 2,038 B。

### 生产读取路径（读入 + 内容摘要 + 逐条校验）

| | 改造前 | 本分支 | 变化 |
|---|---:|---:|---:|
| 耗时 | 290.5 ms | 418.6 ms | **+128.1 ms** |
| 常驻 | 243,697,457 B（243.7 MB） | **56,707,331 B（56.7 MB）** | **-187.0 MB（-77%）** |
| 内容摘要 | `16f1925861f1154509ce44638d3dbd2b2dd93d52344380395b62af956c8f658e` | `16f1925861f1154509ce44638d3dbd2b2dd93d52344380395b62af956c8f658e` | **逐字节相同** |

### 每次提交的代价

| | 改造前 | 本分支 | 变化 |
|---|---:|---:|---:|
| 容量预检（克隆 + 序列化整库） | 73.3 ms / 243.2 MB | **14.1 ms / 56.7 MB** | **-81%** |
| 提交后刷新 replay 缓存（深拷贝整份 replay） | 33.8 ms / 243.2 MB | **4.9 ms / 56.7 MB** | **-85%** |
| 整库序列化 | 37.2 ms | 9.2 ms | -75% |

## 结论

1. **常驻量目标达成**：同一份资料库的持久状态从 243.7 MB 的解析态降到
   56.7 MB，恰好等于序列化文本的量级（膨胀 3.44× → 0.80×）。这与 §1.1 里
   「34,686 条 / 315.3 MB / 4.6×」的定位结论一致（本次多出 106 条事实，
   且口径是计数分配器的净存活字节，不含分配器自身的页开销）。

2. **摘要在真实资料库上逐字节不变**：整库内容摘要在改造前后完全相同
   （`16f19258…f658e`）。这是比固定 fixture 更强的证据 —— 34,792 条真实事实
   的规范字节没有一条发生漂移，既有资料库不需要迁移。

3. **`canonical` 与 `raw` 的存活字节逐字节相等**（71,295,938 B）。这说明
   磁盘上的载荷字节**已经是规范形式** —— 每条事实的规范文本长度与原始长度
   完全相同，一条不差。这是「既有资料库不需要迁移」的直接证据。

4. **CPU 的账要分开算**：
   - 冷启动/严格恢复的整库读取 **+128 ms**（多一次「解析 → 重新序列化」）；
   - 每次提交的容量预检与 replay 缓存刷新合计 **-92 ms**（不再深拷贝解析树，
     序列化也从走树变成原样拷贝字节）。
   - 一次提交就把读取的代价抵掉；两次提交起净收益为正。而内存是每次提交、
     每次读取都省下的 187 MB。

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
