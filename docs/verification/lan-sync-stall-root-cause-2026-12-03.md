# LAN 同步卡顿根因测量 — 2026-12-03

> 状态：已测量，未修复。本文只记录证据、根因与建议方向；修复须经 OpenSpec propose 流程，本文不构成规格。

## 结论

同步期间整台 Windows 机器发卡，根因是 **资料库 `echo/` 目录的耐久层文件访问次数过多**，被本机偏慢的文件系统元数据操作放大。

- 本机一次 `symlink_metadata`、`canonicalize`、`File::open` 或 `metadata` 调用约 **0.3–0.4 ms**，临时目录与真实资料库路径一致。偏慢的外部原因没有做对照实验确认。
- 每读一个文件都要走一遍 `RootRegistry::resolve_relative`，它对路径**每一级**各做一次 `symlink_metadata` 和一次 `canonicalize`（`crates/echo-core/src/infrastructure/filesystem/registry.rs:74`）。一次解析实测 **3.6–6.4 ms**。
- 严格恢复要校验检查点里的全部 1,771 个已物化文件，Windows 没有复用父目录句柄的实现（见下）。单次严格恢复实测 **17.5–20 s**。

受影响的不只是同步：严格恢复的调用方还包括播放计数上报、删除意图、扫描收尾与启动。

## 测量对象

| 项 | 值 |
| --- | --- |
| 分支 / 提交 | `fix/lan-sync-first-host-start` @ `ea37990` |
| 构建 | `target/debug`（`echo-core` 在 dev profile 下为 `opt-level = 2`） |
| 平台 | Windows 11 Home 10.0.26300 |
| 角色 | 从设备，已应用主机提交至 seq 1069 |
| 待发队列 | 空 |
| 耐久目录规模 | 142 个事务，1,771 个状态文件，约 16 MB |

测量在资料库 `echo/` 目录的**副本**上进行，运行后删除；真实资料库未改动，测量程序未提交。

## 实测数据

在同一副本上，通过真实的 `RootControlPlane` 端口测量：

| 操作 | 耗时 | 事务数 |
| --- | ---: | ---: |
| 严格恢复 `recover`（两次） | 20.0 s / 17.5 s | 142 |
| 追赶 `catch_up_projection`（两次） | 5.1 s / 3.7 s | 142 |
| 读事务链 `projection_replay` | 2.5–2.6 s | 142 |
| 单次路径解析 `resolve_relative` | 3.6 ms（3 级）/ 6.4 ms（5 级） | — |

单个文件系统调用的微基准（每个 2,000 次）：

| 调用 | 临时目录副本 | 真实资料库路径 |
| --- | ---: | ---: |
| `symlink_metadata` | 0.32–0.36 ms | 0.34 ms |
| `canonicalize` | 0.38–0.40 ms | 0.38 ms |
| `metadata` | 0.34–0.38 ms | 0.41 ms |
| `File::open` | 0.29–0.40 ms | 0.34 ms |

## 调用路径

**每个从设备同步周期**（`apps/desktop/src-tauri/src/sync_provisioner/saved_state.rs:23`）：

```text
synchronize_peer
└─ recover_saved_sync_state
   └─ RetryLibraryOperation::catch_up
      └─ durability.recover(root)                  // 严格恢复
         └─ begin_edit(verify_materialized_files = true)
            └─ verified_files::verify               // 1,771 个文件逐个解析路径
```

**每个远端提交之后**（`crates/echo-core/src/infrastructure/sqlite/sync/durability/commit.rs:326`）：`project_directory_head` 在非 `Remote` 来源时调用 `durability.recover(root)`；`Remote` 来源走 `projection_replay`（仅读链，约 2.5 s）。

**Windows 上的文件校验**（`crates/echo-core/src/infrastructure/filesystem/durability/verified_files.rs:13`）：`#[cfg(not(unix))]` 版本对每个文件调用一次 `portable::read`，即一次完整的 `resolve_relative`。文件头注释写明目标是 "without resolving the same parent directories thousands of times"，Unix 版本用 `openat` 加目录句柄栈实现了这一点，Windows 版本没有对应实现。

## 与现象的对应

对真实资料库目录的只读检查（时间为本机本地时间）：

| 观察到的事实 | 对应现象 |
| --- | --- |
| 12:58–13:22 写入 130 多个事务，12:59–13:05 约每分钟 12–20 个 | 每个周期占用目录写锁，其余落盘写排队，表现为整台应用发卡 |
| 其中 139 个来源为 `remote`、各带一条 `resource_location` 状态，每个 2–3 KB | 每首到达的歌各触发一个远端耐久事务，表现为传输慢 |
| 两个约 2 MB 的事务（12:09、14:21，1,851 条记录） | 全量导出，与启动慢的时间吻合 |
| `echo/tmp` 下有 33 个未清理的暂存目录 | 未追查来源 |

## 尚未确认的点

- **偏慢的外部原因**：测量时 Defender 实时保护关闭，进程列表中有 `HipsDaemon`、`HipsTray`、`wsctrlsvc`。安全软件的文件过滤驱动是合理推断，**未做对照实验**（如对资料库目录设置排除项后重测）。
- **会话意图为 `stopped`**：数据库中同步意图为 `stopped`，但 14:22 仍有事务写入。未区分是之后手动停止，还是停止后仍有周期在运行。
- **一首 56 MB 的 FLAC 停在 `Planned` 阶段**：其 claim 未释放。未在代码中追到卡住的原因，也未确认它是否每周期重试。
- **未测**：主机角色的确认路径、发布构建下的数字、macOS / Linux 上的同一测量。
- **因果链未闭合**：本文证实了单次操作的耗时与调用频次，未在运行中的应用里把周期耗时与界面掉帧直接对应。

## 建议方向

按预期收益排序。每项都需先建 Issue 并走 OpenSpec propose。

1. **Windows 上复用已校验的父目录**。在单次校验内按排序后的路径复用父目录的校验结果，对齐 Unix 版本已有的做法。这是代码侧最大的收益，且同时改善所有严格恢复的调用方。
2. **已追平的周期跳过严格恢复**。从设备每个周期都付一次严格恢复；可依据事务目录指纹（`transactions_fingerprint` 已存在）在无变化时跳过。
3. **播放计数上报不触发严格恢复**。`crates/echo-desktop/src/runtime/player/recorder.rs:105` 每条上报调用一次严格恢复，需要与播放事件落盘同样可靠的更窄替代。
4. **查明卡住的 FLAC 发布**。确认其是否每个周期重试并触发额外事务。
5. **环境侧验证**。对资料库目录设置安全软件排除项后重测第 1 节的微基准，以确认外部放大的比例。

## 验收建议

修复应以本文的测量方法为基线，目标值在对应的 OpenSpec change 中确定：

- 严格恢复耗时与资料库文件数的关系应为每文件常数级的文件系统调用，实测随 1,000 / 10,000 文件近似线性且斜率显著下降。
- 空闲同步周期在已追平、无远端新提交时，不得产生新的耐久事务，且不占用目录写锁超过约 1 秒（对齐 `lan-library-sync` 规格的约 1 秒发现延迟与空闲 CPU 低于单核 1%）。
- 微基准程序应保留为可重复的基准测试，而不是一次性测量。

## Scope and limits

测量使用临时目录下的副本，不含媒体文件，只有 `echo/` 目录。单次测量各跑 1–3 次，未做统计分布。测量程序调用的是公开端口方法，未经过完整的同步周期，因此周期内的网络与 SQLite 部分不在本文数字之内。日志文件（`logs/echo-2026-12-03.log`）中没有任何 sync 报错，本文的结论全部来自目录时间戳、事务内容与副本测量。
