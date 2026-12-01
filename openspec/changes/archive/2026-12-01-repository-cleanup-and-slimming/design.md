# Design

## Context

见 `proposal.md` 的 Why。当前仓库已通过功能验收，清理不改变任何用户可见行为。约束：

- `AGENT.md` 要求每项变更先有 GitHub Issue、独立分支和关联 PR；本 change 与 issue 一一对应，实施完成后先归档再提 PR。
- `openspec/CODE_STANDARDS.md` 要求重构任务列出待删除的替代实现、无消费者导出、失效测试替身或登记资产，并用引用检查、静态检查和测试证明清理完成。
- 归档证据受 `openspec/specs/engineering-governance/spec.md` 约束：已跟踪的验收资产不得在清理中直接删除；`paths-ignore` 不得包含门禁输入。
- 本 change 不改变规格行为，`.openspec.yaml` 设置 `skip_specs: true`，不创建 delta spec。

## Goals / Non-Goals

**Goals:**

- 用一个 change、一个分支、一个 PR 完成全部低风险清理，删除项均能给出零引用证据。
- 工作树减少未接线 UI、无消费者符号、孤儿资产与未使用依赖；注释只修误导、去重、去装饰，不牺牲契约信息。
- 一次性文档离开活跃 `docs/`，但内容与历史链接仍可复核。
- equalizer 归档 change 总大小从 16.03 MiB（含 6 个保留文件 148,822 B）降到约 2.4 MiB：15.81 MiB 压缩对象预计生成约 2.1 MiB 压缩包，净减约 13.7 MiB；同时保留所有门禁读取文件和可验证的 SHA-256 清单。
- 明确区分「可提交的清理」与「本地 Git 运维」：`git gc` 不进入提交，也不重写历史。

**Non-Goals:**

- 不改变产品行为、UI 入口语义、IPC 契约、SQLite schema、同步协议或公开 Rust API。
- 不删除测试代码（`SyncToolbar.test.tsx` 随其组件移除除外），不降低测试覆盖或放宽门禁。
- 不删除 LFS 管理的 `libmpv-2.dll`、vendored 二进制或 `platform-libmpv-supply-chain` 约束的资产。
- 不做 `git filter-repo` / 强制推送；不清理 reflog 之外的 Git 历史。
- 不处理审计中标记为「疑似预留」但缺少零引用证明的符号（见「保留项」）。

## Decisions

### D1. 单一 change + `skip_specs`

全部清理合并为一个 change，避免多个 PR 重复触发完整治理门禁；同时满足用户「一个 issue、一个变更」的要求。由于删除的 UI 入口均有替代实现、其余为文档/注释/资产整理，规格行为不变，使用 `skip_specs: true` 而不是虚构 delta 需求。

替代方案：按档位拆成 7 个 change。放弃原因是每个 change 都要独立走 propose/apply/archive/PR，行政成本高于清理收益。

### D2. 删除判据

每个待删项必须同时满足：

1. 全仓 `rg --fixed-strings` 在代码、脚本、测试、规格、文档中零消费（仅声明处除外）；
2. 不是规格要求的唯一入口，或替代入口已有测试覆盖；
3. 不被 `scripts/verify/`、`.github/workflows/` 或架构测试硬编码引用；
4. 删除后可通过编译、clippy、前端测试、场景对账与治理门禁。

审计中已确认的删除项：

| 类别 | 项目 | 位置 | 证据 |
|---|---|---|---|
| UI | `SyncToolbar` + CSS + 专属测试 | `apps/desktop/src/app/SyncToolbar.tsx`、`app/syncToolbar.css`、`SyncToolbar.test.tsx` | 生产代码零 import；同步状态与配对入口由 `LanSyncSettings` 承担；规格未提该组件 |
| UI | `ImmersiveImport` + 专属 CSS | `features/player/ImmersiveImport.tsx`、`styles/app-extras.css:352-370`、`styles/artwork.css:141-157` | 生产零 import；`PlayerBar` 的 `import_current_temporary_file` 已覆盖 `desktop-playback` 临时项导入场景 |
| 脚本 | `local-edits.mjs` | `scripts/perf/local-edits.mjs` | package/workflows/docs/scripts 零引用 |
| 资产 | 原型渲染侧车 | `docs/prototype/echo-desktop-player.html.artifact.json` | 全仓零引用 |
| Rust | `ThemeDto`、`CloseBehaviorDto`、`cursor_string`、`SongIdRef` | `crates/echo-desktop/src/ipc/dto.rs:631-665` | 零引用；主题/关闭行为的活类型在 `platform/local_state`，TS 联合类型由 `ipc/generate.rs:255-256` 硬编码 |
| Rust | 9 个未使用 libmpv 常量 | `crates/echo-desktop/src/player/ffi.rs` | 按限定名零引用：`START_FILE`、`OSD_STRING`、`INT64`、`NOMEM`、`PROPERTY_NOT_FOUND`、`PROPERTY_FORMAT`、`PROPERTY_UNAVAILABLE`、`COMMAND`、`LOADING_FAILED`；实施时用限定名复核，避免误删同名普通词 |
| Rust | `CRATE_NAME`、`pending_in_order`、`retry_store` | `crates/echo-core/src/lib.rs:45`、`player/queue/ordering.rs:21`、`runtime/player/recorder.rs:65` | 零引用 |
| Rust | 两个失效 `#[allow]` | `domain/catalog.rs:276`、`apps/desktop/src-tauri/src/main.rs:681` | `keyset` 已被 `infrastructure/sqlite/query.rs:114` 使用；`drain_pending_opens` 已被 `commands_file_open.rs:98` 使用；只删属性 |
| 前端 | `resetSearchFocus`、`setBridgeFailureReporter`、`persistenceFailureMessage`、`features/settings/index.ts` | `app/searchFocus.ts:28`、`bridge/index.ts:223`、`bridge/libraryPersistence.ts:79`、`features/settings/index.ts` | 全仓零引用；`App.tsx` 与 `useAppShell.ts` 直接 import 真实模块 |
| 依赖 | `lucide-react` | `apps/desktop/package.json:23` | `apps/desktop/src` 零 import；`Icon.tsx` 使用内联 SVG |

### D3. UI 行为保持

`SyncToolbar` 与 `ImmersiveImport` 从未接入生产树。删除前再次确认：

- `rg -n 'SyncToolbar|syncToolbar' apps/desktop/src scripts tests docs openspec/specs --glob '!**/SyncToolbar*'` 为零；
- `rg -n 'ImmersiveImport|now-playing-import' ...` 仅剩注释与 CSS；
- `PlayerBar.test.tsx` 中 `import_current_temporary_file` 用例仍覆盖临时项导入转换；
- `LanSyncSettings` 的配对码与状态轮询用例仍覆盖同步设置入口。

删除 `SyncToolbar.test.tsx` 前检查 `scripts/verify/scenario-commands.mjs` 与 `manifest.json` 是否引用该文件；当前审计为零引用。若有引用，按生成器规则更新，不手工改场景字段。

### D4. equalizer 归档证据压缩

保留（门禁读取，共 148,822 B）：

- `design.md`、`native-gate.md`、`tasks.md`、`review-and-tuning.md`、`review-and-fixes.md`
- `evidence/macos-runtime-parameter-recheck-20261008.json`（`injection-governance.mjs`、`task-audio-effects-evidence.mjs`、`audio-effects-evidence-selftest.mjs`）

压缩（无执行引用，16,575,061 B，共 89 个文件，`git ls-files` 复核）：

- `evidence/` 根下 11 个 probe JSON（不含 runtime-parameter 文件）
- `evidence/macos-pcm-matrix-20261003/`（25 文件）
- `evidence/macos-stepped-sine-20261009/`（53 文件）

产物：

- `evidence/evidence-archive.tar.gz`：确定性打包（路径排序、mtime=0、uid/gid=0、gzip mtime=0）。
- `evidence/evidence-archive.sha256`：压缩包 SHA-256。
- `evidence/evidence-archive.files.sha256`：解包后逐文件 SHA-256，用于复核内容未变。
- `evidence/ARCHIVE.md`：说明压缩原因、保留清单、解包命令 `tar -xzf evidence-archive.tar.gz` 与校验命令。

实现方式：macOS 自带的 `/usr/bin/tar` 是 bsdtar 3.5.3，不支持 GNU 的 `--sort`、`--mtime`、`--owner` 等确定性参数，因此不依赖系统 tar。使用仓库外的一次性 Python 3 脚本（不提交）：按相对路径排序，`tarfile` 逐条设置 `mtime=0`、`uid=gid=0`、`uname=gname=""`，外层用 `gzip.GzipFile(mtime=0)`；连续生成两次用 `cmp` 比较压缩包字节一致。

选择仓内压缩而非删除：`engineering-governance` 要求已跟踪验收资产不得在清理中删除；选择仓内压缩而非外置：当前没有已确定的对象存储/Release 载体，外置会引入新的可用性依赖。压缩只减少工作树与 HEAD 树体积；历史 blob 仍在 pack 中，符合「不重写历史」的非目标。

### D5. 一次性文档归位

| 文档 | 目标位置（归档 change 的 `evidence/`） |
|---|---|
| `docs/ci-pipeline-review-2026-10-28.md` | `2026-11-02-ci-pr-under-10-min/evidence/` |
| `docs/superpowers/plans/2026-11-02-ci-pr-under-10-min.md` | 同上 |
| `docs/superpowers/specs/2026-11-02-ci-pr-under-10-min-design.md` | 同上 |
| `docs/superpowers/plans/2026-11-17-ci-runtime-under-10-min.md` | `2026-11-17-ci-runtime-under-10-min/evidence/` |
| `docs/superpowers/specs/2026-11-16-ci-runtime-compression-design.md` | 同上 |
| `docs/legacy-compat-removal-plan.md` | `2026-10-31-enforce-library-first-durability/evidence/` |
| `docs/local-journal-async-projection-design.md` | 同上 |
| `docs/verification/journal-spike-1000.json` | 同上 |
| `docs/verification/journal-spike-10000.json` | 同上 |
| `docs/acceptance/lan-sync-two-pc-test.md` | `2026-10-20-introduce-lan-library-sync/evidence/` |

迁移后引用更新点：

- `docs/arch-standards-remaining.md:397`（ci-pipeline-review 新路径）
- `openspec/changes/archive/2026-11-02-ci-pr-under-10-min/proposal.md:45`、`design.md:6,308`
- `openspec/changes/archive/2026-11-17-ci-runtime-under-10-min/proposal.md:35`、`design.md:5`
- `openspec/changes/archive/2026-10-31-enforce-library-first-durability/proposal.md:45`、`tasks.md:468`
- `openspec/changes/archive/2026-11-01-retire-generated-scenario-manifests/proposal.md:54,89`、`design.md:152`、`tasks.md:22`
- `scripts/verify/ci-macos-package-paths.test.mjs:10` 的路径夹具：若它只验证分类逻辑而不读文件，改为注释说明「历史路径」或更新为新路径；不得留下会读取不存在文件的测试。

迁移文档内部链接同步调整：`local-journal-async-projection-design.md` 的 `verification/journal-spike-*.json` 改为同目录相对链接；`legacy-compat-removal-plan.md` 的状态头改为「已由 `300f1b17` 执行完毕，作为归档证据保留」；`local-journal` 状态头注明「已由 `900187de` 落地为 `application/library_projection_worker`」。

### D6. 注释清理边界

只做三类：

1. **修坐标**：19 处 `§115 内置优先`（`docs/DESIGN.md` 无 §115）改为引用 `docs/interface-terminology.md` 或删除章节号；5 处 `echo-desktop-player.html:<行号>` 改为符号名 `lyricsCard` / `setLyricsFocus` / `alignDesktopLyricsRegion`；`error.rs` 的 `DESIGN.md §17`、`commands_file_open.rs` 的 `PRODUCT.md:34`、`dto.rs` 的 `get_song_detail`、`application/mod.rs` 的 `ReconcileFsChanges`、`tests_snapshot.rs` 的旧测试名、`recording.rs` 的 `RecordPlayback`、`App.tsx` 的一期范围叙述一并修正。
2. **去重**：三个组件（`PlaylistsView.tsx:104-130`、`CollectionDirectory.tsx:156-182`、`LibraryWorkspace.tsx:72-98`）保留一份说明，其余改为一行引用；四个 task 校验脚本的重复理由块收敛为一句。
3. **去装饰**：保留分节标题，删除标题上下的纯 `-----` 规则线（约 110 行）；删除 6 条只复述类型名的英文 doc（`LrcLyricsParser`、`LoftyMetadataReader`、`SortDirection`、`MemoryCoverCache`、`MemoryOperationJournal`、`MARKER_FORMAT_VERSION`）。

保留：`SAFETY` / `# Safety`、规格与 task 追踪标注、公共 trait / port 的契约与 `# Errors`、测试意图说明、中文 UI 术语标签。删除前后用 `rg` 确认门禁脚本不按注释原文断言；已知门禁在解析前剥离注释。

### D7. 依赖、生成物与许可

- `lucide-react` 通过包管理器移除，更新 `pnpm-lock.yaml`。
- 从 `scripts/release/generate-third-party-notices.mjs` 的 `NPM_LICENSE_METADATA` 删除 `lucide-react` 条目；同步把 `scripts/verify/checks/task-18.1.mjs` 中要求 `LICENSES.md` 同时包含两个 npm 依赖的断言收敛为只要求仍存在的 `@material/material-color-utilities`，否则删除依赖后门禁会按旧清单报红。
- 重新生成 `LICENSES.md` 与 `THIRD-PARTY-NOTICES.txt`（`scripts/release/generate-third-party-notices.mjs`）并运行 task-18.1 的新鲜度检查。
- 删除 `ThemeDto` / `CloseBehaviorDto` 后重新生成 IPC TypeScript；生成器当前硬编码这两个联合类型，预期 `git diff` 为空；若非空，按生成物规则接受生成结果，不手改。
- 行数下降后运行 `scripts/verify/check-scale.mjs`；`scale-allowlist.json` 只减不增，不清理其中的历史路径。

### D8. Git 运维与提交分离

`git reflog expire --expire=now --all && git gc --prune=now` 只影响本地对象库，不能由 PR 携带。任务中标记为「维护者本地执行」，执行前确认无需 reflog/悬空提交恢复点。预计回收 45.24 MiB；不改 refs、不强制推送。归档压缩与历史改写是两件事，后者明确不做。

### D9. 保留项

| 保留项 | 原因 |
|---|---|
| `crates/echo-desktop/src/platform/media_control.rs` | `task-9.4.mjs` 硬编码字符串并执行该模块测试，属门禁保护 |
| `main.rs` 的 `drain_pending_opens` re-export | `task-9.1.mjs` 硬编码引用；只删 `#[allow]` |
| `OVERRIDE_OBJECT_TYPE`、`KIND_TOMBSTONE`、`ensure_control_plane_writable` | 设计/规格预留或语义守卫 |
| `pending_pairing_requests`、`deny_pairing_request` 等疑似预留 API | 无零引用证明其永久无用，留待产品决定 |
| `fixtures/`、`scripts/verify/`、`scripts/release/`、`docs/prototype/` 活跃资产 | 被门禁、测试或生成器引用 |
| `docs/verification/` 其余验收记录 | 归档 change 或门禁硬编码引用 |

## Risks / Trade-offs

- **迁移文档导致链接悬空** → 迁移后用 `rg` 搜索旧路径，要求活跃文档与归档文档均零命中；运行 `openspec validate --archived` 与治理门禁。
- **压缩包使历史复核多一步** → 提供 `ARCHIVE.md`、逐文件哈希清单与解包命令；保留门禁读取文件在原位。
- **误删同名符号或门禁保护代码** → 删除前用限定名（模块前缀）复核；对 `COMMAND`、`PROPERTY_FORMAT` 这类普通词只匹配 FFI 模块限定名；保留项清单固定在 design 中。
- **IPC/许可生成物漂移** → 删除后立即重新生成并检查 `git diff`；许可清单由生成器更新。
- **行数下降触发 scale 基线失败** → 先跑 `check-scale`，只允许基线下降；不手工调整 allowlist。
- **测试路径被 manifest 引用** → 删除 `SyncToolbar.test.tsx` 前检查 `scenario-commands.mjs` 与 `manifest.json`；若存在引用，按生成器重生成。
- **`git gc` 丢失恢复点** → 作为独立运维任务，执行前人工确认；不进入 PR。
- **注释清理触发文档警告** → 运行 `cargo doc --workspace --no-deps`（或至少 clippy `-D warnings`）检查 intra-doc 链接；门禁脚本解析前剥离注释，风险低。

## Migration Plan

1. 建立分支与 issue 关联，记录基线：`cargo fmt --check`、clippy、前后端测试、`reconcile-scenarios`、`check-scale`。
2. 按 D2 删除 UI、死代码、孤儿资产与依赖；每类删除后立即做零引用检查与对应栈测试。
3. 按 D6 修注释，按 D5 迁移文档并更新链接。
4. 按 D4 生成压缩包、哈希清单与说明，删除 bulk 原件并做解包回验；跑 audio-effects 与 injection 门禁。
5. 更新 README、handoff 文档与 `.gitignore`。
6. 跑全量验证与治理门禁，更新任务勾选；归档本 change 后创建 PR。
7. 合并后由维护者本地执行 D8 的 `git gc`，记录回收结果。

回滚：代码与文档删除均可 `git revert`；归档证据压缩包可用 `tar -xzf` 原样恢复，逐文件哈希用于确认恢复完整。`git gc` 不可回滚 reflog，但可通过远端/协作者副本恢复 refs，且不涉及工作树。
