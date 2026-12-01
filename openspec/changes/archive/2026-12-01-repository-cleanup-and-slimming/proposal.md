# Proposal

## Why

项目进入 0.3.x 维护期后，仓库里积累了一批不承载行为的资产：从未接线的 UI 组件、无消费者的导出符号与依赖、一次性过程文档、过时的注释坐标，以及占归档 82% 的无门禁引用测量数据。它们不改变产品行为，却持续增加检索、review 和交接成本，并让真实约束淹没在噪音里。

本轮维护窗只做清理，不引入功能；把所有清理合并为一个 issue、一个 OpenSpec change 和一条分支，避免拆成多个小 PR 后重复触发完整治理门禁，也便于用一次引用检查证明删除范围。

## What Changes

- **删除未接线的 UI**：
  - `SyncToolbar.tsx`、`syncToolbar.css`、`SyncToolbar.test.tsx`（仅被自身测试引用；同步状态与配对入口已由 `LanSyncSettings` 承担）。
  - `ImmersiveImport.tsx` 及其专属 CSS（生产零引用；「导入当前临时文件」入口已由常驻 `PlayerBar` 实现并覆盖规格场景）。
- **删除已确认的死代码与孤儿资产**：
  - `scripts/perf/local-edits.mjs`、`docs/prototype/echo-desktop-player.html.artifact.json`。
  - `ThemeDto`、`CloseBehaviorDto`、`cursor_string`、`SongIdRef`、9 个未使用 libmpv 常量、`CRATE_NAME`、`pending_in_order`、`retry_store`、前端 `resetSearchFocus` / `setBridgeFailureReporter` / `persistenceFailureMessage`、孤儿 barrel `features/settings/index.ts`。
  - 两个已失效的 `#[allow]` 属性（`catalog.rs` 的 `keyset`、`main.rs` 的 `drain_pending_opens` re-export），只删属性不删符号。
  - 未使用依赖 `lucide-react`，同步更新锁文件与第三方许可清单。
- **注释卫生**：
  - 修正 36 处过时引用（原型 HTML 行号、`design §115 内置优先`、`docs/DESIGN.md §17`、`docs/PRODUCT.md:34`、已改名的 `ReconcileFsChanges` / `get_song_detail` / `discrete_pause_immediate` / `RecordPlayback` 等）。
  - 合并三个歌单/资料库组件与四个 task 校验脚本中逐字复制的说明段。
  - 删除约 110 行纯装饰分割线（保留标题）；删除少量只复述标识符的 doc 注释。
  - 保留并继续维护 SAFETY、规格追踪标注、公共 API 契约与测试意图注释。
- **文档归位与事实修正**：
  - 把 10 份一次性过程文档移入对应归档 change 的 `evidence/`，并更新所有引用链接；不再新增过程文档。
  - `README.md` / `README.en.md` 的最新发布版本由 v0.3.0 修正为 v0.3.1。
  - 处理 `docs/acceptance/platform-gate-handoff.md` 中 6 行「历史遗留、不在现行 spec」的验收行。
  - `.gitignore` 补充 `.superpowers/` 与 `/.tmp/`。
- **归档证据压缩**：
  - 保留 equalizer 归档中 6 个被门禁读取的文件（5 个 md + `macos-runtime-parameter-recheck-20261008.json`）。
  - 其余 15.81 MiB 无执行引用的探针/矩阵数据打包为确定性的 `evidence-archive.tar.gz`，并附 SHA-256 清单与解包说明；不直接删除已跟踪证据。
- **Git 本地瘦身（运维任务，不产生代码提交）**：在确认无需 reflog 恢复点后，执行 `git reflog expire --expire=now --all` 与 `git gc --prune=now`，回收约 45.24 MiB 不可达对象。

**非目标（明确不做）**：

- 不重写 Git 历史（`filter-repo` / 强制推送），不处理 LFS 管理的 `libmpv-2.dll` 与 vendored 二进制。
- 不删除测试代码（`SyncToolbar.test.tsx` 除外，它随组件一起移除）；不调整既有测试覆盖。
- 不删除受门禁或规格语义保护的「看似死代码」：`media_control.rs`、`OVERRIDE_OBJECT_TYPE`、`KIND_TOMBSTONE`、`ensure_control_plane_writable`、端口/适配器镜像与存档证据中的门禁文件。
- 不改变任何用户可见行为、IPC 契约、SQLite schema、同步协议或公开 Rust API。

## Capabilities

### New Capabilities

（无）

### Modified Capabilities

（无。本 change 为纯清理、重构与文档整理，不改变规格行为；按 OpenSpec 规则在 `.openspec.yaml` 设置 `skip_specs: true`，不虚构 delta 需求。）

## Impact

- **前端**：`apps/desktop/src/app/`、`features/player/`、`features/settings/`、`bridge/`、`styles/`、`apps/desktop/package.json`。
- **Rust**：`crates/echo-desktop/src/ipc/`、`player/`、`crates/echo-core/src/lib.rs`、`domain/catalog.rs`、`apps/desktop/src-tauri/src/main.rs`；无公共 API 与序列化变化。
- **脚本与资产**：`scripts/perf/`、`scripts/verify/ci-macos-package-paths.test.mjs` 的路径夹具、`docs/`、`docs/prototype/`、`openspec/changes/archive/2026-10-13-introduce-audio-effects-equalizer/evidence/`。
- **生成物与门禁**：需要重跑 IPC 生成物漂移检查、`pnpm-lock.yaml` 与 `LICENSES.md` 重生成、`check-scale`、引用检查、场景清单对账与完整治理门禁。`scripts/verify/manifest.json` 只在测试文件路径被删除时按生成器规则更新，不手工编辑场景字段。
- **仓库体积**：工作树减少约 450 行代码、244 KiB 活跃文档；归档减少约 13.7 MiB（保留可复核的压缩包）；本地 Git pack 减少约 45 MiB。LFS 与 vendor 体积不变。
- **流程**：单一 GitHub issue 跟踪；单一分支、单一 PR；实施完成后先归档本 change 再创建 PR。
