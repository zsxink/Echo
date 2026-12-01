# Tasks

> 关联 issue：[#182](https://github.com/zsxink/Echo/issues/182)。分支：`chore/repository-cleanup-and-slimming`。
> 本清单只做清理，不新增功能；每个删除项都必须先通过零引用检查。

## 1. 基线与删除证据

- [x] 1.1 创建分支 `chore/repository-cleanup-and-slimming`，记录清理前的 Rust 基线：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-targets --all-features`。验证：三条命令在未修改的工作树上全部 exit 0；结果摘要记入 PR 草稿。
- [x] 1.2 记录清理前的桌面前端与仓库门禁基线：`pnpm --filter @echo/desktop typecheck`、`pnpm --filter @echo/desktop lint`、`pnpm --filter @echo/desktop test`、`node scripts/verify/reconcile-scenarios.mjs`、`node scripts/verify/check-scale.mjs`。验证：全部 exit 0；失败项先单独修复或在 PR 中记录为既有问题，不能带入删除噪音。
- [x] 1.3 对 design D2 的每个删除项执行零引用证明，并把命令与输出记入 PR 描述（不新增过程文档）。验证：`rg -n 'SyncToolbar|syncToolbar' apps/desktop/src scripts/verify docs openspec/specs --glob '!**/SyncToolbar*'`、`rg -n 'ImmersiveImport|now-playing-import' apps/desktop/src --glob '!**/ImmersiveImport*'`、`rg -n --fixed-strings 'local-edits.mjs' . --glob '!node_modules' --glob '!.git'`、`rg -n --fixed-strings 'echo-desktop-player.html.artifact.json' . --glob '!node_modules' --glob '!.git'`、`rg -n '\b(ThemeDto|CloseBehaviorDto|cursor_string|SongIdRef|CRATE_NAME|pending_in_order|retry_store)\b' crates apps --glob '*.rs'`、`rg -n 'ffi::(START_FILE|OSD_STRING|INT64|NOMEM|PROPERTY_NOT_FOUND|PROPERTY_FORMAT|PROPERTY_UNAVAILABLE|COMMAND|LOADING_FAILED)\b' crates apps --glob '*.rs'`、`rg -n '\b(resetSearchFocus|setBridgeFailureReporter|persistenceFailureMessage)\b' apps/desktop/src`、`rg -n 'lucide-react' apps/desktop/src scripts` 均只命中声明处或为零（`scripts/release/generate-third-party-notices.mjs` 与 `scripts/verify/checks/task-18.1.mjs` 的既有条目在 4.3 处理）；`apps/desktop/package.json`、`pnpm-lock.yaml`、`LICENSES.md` 是后续任务预期修改的依赖/许可文件，不作为零引用判据。

## 2. 删除未接线 UI

- [x] 2.1 `git rm` 删除 `apps/desktop/src/app/SyncToolbar.tsx`、`apps/desktop/src/app/syncToolbar.css`、`apps/desktop/src/app/SyncToolbar.test.tsx`。验证：`rg -n 'SyncToolbar|syncToolbar' apps/desktop/src scripts/verify docs openspec/specs` 为零；`pnpm --filter @echo/desktop test` 与 `pnpm --filter @echo/desktop typecheck` 通过；`node scripts/verify/reconcile-scenarios.mjs` 通过。
- [x] 2.2 删除 `apps/desktop/src/features/player/ImmersiveImport.tsx`，移除 `styles/app-extras.css` 与 `styles/artwork.css` 中该组件的专属样式块，并清理 `ImmersivePlayer.tsx` 中指向它的注释。验证：`rg -n 'ImmersiveImport|now-playing-import' apps/desktop/src` 为零；`pnpm --filter @echo/desktop lint`、`typecheck`、`test` 均通过。
- [x] 2.3 确认替代入口的行为覆盖仍存在：`pnpm --filter @echo/desktop exec vitest run PlayerBar` 覆盖 `import_current_temporary_file`，`pnpm --filter @echo/desktop exec vitest run SettingsView` 覆盖 `LanSyncSettings` 的配对与状态入口（直接用 `exec vitest run <filter>`，避免 `pnpm test --` 的过滤器转发问题）。验证：两条命令通过，且测试输出包含对应用例；不新增 UI 测试。

## 3. 删除 Rust 死代码

- [x] 3.1 删除 `crates/echo-desktop/src/ipc/dto.rs` 中的 `ThemeDto`、`CloseBehaviorDto`、`cursor_string`、`SongIdRef`；删除 `crates/echo-desktop/src/player/ffi.rs` 中 9 个未使用常量；删除 `CRATE_NAME`、`pending_in_order`、`retry_store`。验证：`rg -n '\b(ThemeDto|CloseBehaviorDto|cursor_string|SongIdRef|CRATE_NAME|pending_in_order|retry_store)\b' crates apps --glob '*.rs'` 与 `rg -n 'ffi::(START_FILE|OSD_STRING|INT64|NOMEM|PROPERTY_NOT_FOUND|PROPERTY_FORMAT|PROPERTY_UNAVAILABLE|COMMAND|LOADING_FAILED)\b' crates apps --glob '*.rs'` 均为零；`cargo fmt --all --check` 与 `cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过。
- [x] 3.2 只删除 `crates/echo-core/src/domain/catalog.rs` 中 `keyset` 的失效 `#[allow(dead_code)]` 与 `apps/desktop/src-tauri/src/main.rs` 中 `drain_pending_opens` re-export 的失效 `#[allow(unused_imports)]`，保留符号本身。验证：`cargo clippy --workspace --all-targets --all-features -- -D warnings` 通过；`cargo test -p echo-core -p echo-desktop --all-targets --all-features` 通过；diff 中只有属性行变化。
- [x] 3.3 运行 Rust 全量回归，确认删除 DTO/常量未破坏跨 crate 使用：`cargo test --workspace --all-targets --all-features`。验证：全部测试通过；无新增 `#[allow]` 或测试跳过。

## 4. 前端死代码、依赖与生成物

- [x] 4.1 删除前端零引用导出 `resetSearchFocus`、`setBridgeFailureReporter`、`persistenceFailureMessage` 与孤儿 barrel `apps/desktop/src/features/settings/index.ts`。验证：`rg -n '\b(resetSearchFocus|setBridgeFailureReporter|persistenceFailureMessage)\b' apps/desktop/src` 为零；`pnpm --filter @echo/desktop typecheck`、`lint`、`test` 通过。
- [x] 4.2 移除未使用依赖：`pnpm --filter @echo/desktop remove lucide-react`，提交更新后的 `pnpm-lock.yaml`。验证：`rg -n 'lucide-react' apps/desktop/src apps/desktop/package.json pnpm-lock.yaml` 为零；`pnpm --filter @echo/desktop build` 通过，确认没有残留模块解析。
- [x] 4.3 更新许可生成器与门禁后重生成清单：从 `scripts/release/generate-third-party-notices.mjs` 的 `NPM_LICENSE_METADATA` 删除 `lucide-react` 条目，把 `scripts/verify/checks/task-18.1.mjs` 的 npm 依赖断言改为只要求仍存在的 `@material/material-color-utilities`；运行 `node scripts/release/generate-third-party-notices.mjs` 与 `node scripts/verify/checks/task-18.1.mjs`。验证：门禁 exit 0；`rg -n 'lucide' . --glob '!node_modules' --glob '!.git' --glob '!openspec/changes/archive/**' --glob '!openspec/changes/repository-cleanup-and-slimming/**'` 为零；`git diff -- LICENSES.md apps/desktop/src-tauri/vendor/libmpv/THIRD-PARTY-NOTICES.txt` 只包含 `lucide-react` 相关行的移除。
- [x] 4.4 重生成 IPC TypeScript 并检查契约无漂移：`pnpm --filter @echo/desktop generate:ipc`，随后 `git diff --exit-code -- apps/desktop/src/ipc/ipc-types.generated.ts`。验证：diff 为空（生成器硬编码主题/关闭行为联合类型，预期不因 DTO 删除而变化）；若非空，保留生成结果并在 PR 说明原因，不手改生成文件。

## 5. 注释卫生

- [x] 5.1 按 design D6 修正过时坐标：19 处 `§115`、5 处 `echo-desktop-player.html:<行号>`、`error.rs` 的 `DESIGN.md §17`、`commands_file_open.rs` 的 `PRODUCT.md:34`，以及 `dto.rs` 的 `get_song_detail`、`application/mod.rs` 的 `ReconcileFsChanges`、`tests_snapshot.rs` 的旧测试名、`recording.rs` 的 `RecordPlayback`、`App.tsx` 的一期范围叙述。验证：`rg -n '§115|echo-desktop-player\.html:[0-9]+|DESIGN\.md §17|PRODUCT\.md:34' crates apps docs --glob '!openspec/changes/repository-cleanup-and-slimming/**'` 为零；相关文件中的旧符号名只保留在正确的新名称引用中；`cargo fmt --all --check` 通过。
- [x] 5.2 合并 `PlaylistsView.tsx`、`CollectionDirectory.tsx`、`LibraryWorkspace.tsx` 的复制说明，以及四个 task 校验脚本的重复理由块；删除约 110 行纯装饰分割线与 6 条只复述标识符的英文 doc。验证：每个保留段落只出现一次（`rg -c` 对比修改前后）；触碰文件中 `rg -n '^\s*//\s*-{10,}\s*$'` 为零；`RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps` 通过；`pnpm --filter @echo/desktop typecheck`、`lint` 通过。
- [x] 5.3 运行受注释/文档断言影响的门禁，确认门禁在解析前剥离注释且没有按原文匹配：`node scripts/verify/checks/audio-effects-doc-claims.mjs`、`node scripts/verify/checks/task-audio-effects-evidence.mjs`、`node scripts/verify/check-verification-validity.mjs`。验证：三条命令 exit 0。

## 6. 文档归位与事实修正

- [x] 6.1 用 `git mv` 迁移 design D5 的 10 份一次性文档到对应归档 change 的 `evidence/`（为两个 CI 归档新建 `evidence/`），同步修改文档内部相对链接与状态头，并更新 design 列出的引用点；将 `scripts/verify/ci-macos-package-paths.test.mjs:10` 的路径夹具改为迁移后的真实路径。验证：`node --test scripts/verify/ci-macos-package-paths.test.mjs` 通过；除本 change 规划文档外，`rg -n 'docs/ci-pipeline-review-2026-10-28\.md|docs/superpowers/(plans|specs)/2026-11-(02|16|17)-|docs/legacy-compat-removal-plan\.md|docs/local-journal-async-projection-design\.md|docs/verification/journal-spike-|docs/acceptance/lan-sync-two-pc-test\.md' . --glob '!node_modules' --glob '!.git' --glob '!openspec/changes/repository-cleanup-and-slimming/**'` 为零；`node scripts/verify/check-archived-gates.mjs` 通过。
- [x] 6.2 修正文档事实：`README.md` / `README.en.md` 的最新发布版本由 v0.3.0 改为 v0.3.1（当前最新 Release 为 v0.3.1，工作区版本 0.3.2 尚未发布）；从 `docs/acceptance/platform-gate-handoff.md` 删除 6 行标记为「不在现行 spec 中」的历史场景行，并把 `docs/arch-standards-remaining.md:257` 的示例场景替换为 `LE-R05-S01`（已在 `docs/traceability.md` 与 `manifest.json` 中解析）。验证：`rg -n 'platform-gate-handoff' scripts/verify .github` 为零，确认没有门禁把该文档当作覆盖率矩阵输入；`rg -n 'v0\.3\.0' README.md README.en.md` 为零；`rg -n 'LE-R05-S0[456]|SFI-R06-S0[345]' docs` 为零；`node scripts/verify/run-scenario.mjs LE-R05-S01` 可识别该场景。
- [x] 6.3 在 `.gitignore` 增加 `.superpowers/` 与 `/.tmp/`。验证：`git check-ignore -v .superpowers/probe .tmp/probe` 两条均命中新增规则，且 `git status --short` 不显示这两类目录。

## 7. equalizer 归档证据压缩

- [x] 7.1 用仓库外的一次性 Python 3 脚本（不提交）生成确定性压缩包：`tarfile` 按相对路径排序写入，逐条设置 `mtime=0`、`uid=gid=0`、`uname=gname=""`，外层 `gzip.GzipFile(mtime=0)`；先用 `git ls-files` 确认待压缩对象为 design D4 的 89 个文件 / 16,575,061 B。产物为 `evidence/evidence-archive.tar.gz`、`evidence/evidence-archive.sha256`、`evidence/evidence-archive.files.sha256`（逐文件 SHA-256，路径相对于 `evidence/`）与 `evidence/ARCHIVE.md`（保留清单、解包与校验命令）。验证：连续生成两次到两个临时目录，`cmp` 两个 `.tar.gz` 字节一致；`tar -tzf` 列出 89 个文件；在 `evidence/` 下 `shasum -a 256 -c evidence-archive.sha256` 通过。
- [x] 7.2 用 `git rm` 删除 89 个已打包原件，保留 5 个 md 与 `evidence/macos-runtime-parameter-recheck-20261008.json` 原位。验证：`find openspec/changes/archive/2026-10-13-introduce-audio-effects-equalizer/evidence -maxdepth 1 -type f` 只剩运行时证据、压缩包、两个哈希清单与 `ARCHIVE.md`；`rg -n 'macos-pcm-matrix-20261003|macos-stepped-sine-20261009' . --glob '!node_modules' --glob '!.git' --glob '!**/ARCHIVE.md' --glob '!**/*.sha256' --glob '!openspec/changes/repository-cleanup-and-slimming/**'` 为零（逐文件清单本身必须包含归档路径，故与 `ARCHIVE.md` 一样排除）；`node scripts/verify/checks/task-audio-effects-evidence.mjs`、`node scripts/verify/checks/audio-effects-evidence-selftest.mjs`、`node scripts/verify/injection-governance.mjs` 通过。
- [x] 7.3 做解包回验：解压到新的临时目录，运行 `shasum -a 256 -c <repo>/.../evidence-archive.files.sha256`，确认 89 个文件全部匹配、无绝对路径或 `..` 条目，结束后删除临时目录。验证：校验输出无 FAILED；`git status --short` 只显示预期的文档迁移、证据删除与新增压缩产物。

## 8. 集成验证与交付

- [x] 8.1 运行全量 Rust 与桌面前端集成验证：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-targets --all-features`、`pnpm --filter @echo/desktop typecheck`、`pnpm --filter @echo/desktop lint`、`pnpm --filter @echo/desktop test`、`pnpm --filter @echo/desktop build`。验证：全部 exit 0。首次治理门禁在 clippy 阶段发现两处 task 5.2 遗留的 `doc_markdown`（链接定义行被改成未加反引号的 `crate::…` 路径）；加反引号后单独复跑 clippy 通过，随后治理门禁内的 fmt/clippy/test 全部通过。
- [x] 8.2 运行仓库级门禁：`node scripts/verify/reconcile-scenarios.mjs`、`node scripts/verify/check-scale.mjs`、`node scripts/verify/check-archived-gates.mjs`、`node scripts/verify/checks/task-18.1.mjs`、`node scripts/verify/checks/check-embedded-frontend.mjs`（需先完成 8.1 的构建），最后独占运行 `pnpm verify:governance`。验证：逐条 exit 0（reconcile 647=647=647，scale 通过，archived gates PASS，18.1 通过，embedded-frontend 5 assets）；治理门禁运行期间不并行执行其他 cargo/rg/node 扫描（5 秒墙钟断言对并发敏感），整门 exit 0（16:15:28 结束，含 coverage ≥90% 与 scenario evidence 647/702/531）。
- [x] 8.3 验证 OpenSpec 产物：`openspec validate repository-cleanup-and-slimming --strict`、`openspec validate --archived`、`openspec status --change repository-cleanup-and-slimming`。验证：strict 通过，`tasks` 之外无缺失产物，`skip_specs: true` 使 `specs` 保持 skipped；archived 与 HEAD 基线逐项对比无新增失败——7 个既有归档 change 因历史未完成任务保持红，未勾选任务数与 HEAD 完全一致（20/1/4/1/11/3/2），本 change 迁入的 `evidence/` 未新增校验错误。
- [x] 8.4 汇总体积与范围证据：`git diff --shortstat`（代码/文档行数）、`du -sb` 对比 equalizer evidence 压缩前后、`git count-objects -vH`（本地对象，仅记录，不把 `git gc` 结果混入提交）。验证：非证据文件改动 163 files / +237 / −1,251（其中代码与文档合计约 1,488 行；高于 proposal 的「约 450 行」是因为还包含删除的死 UI 组件、孤儿测试与 194 条分隔线）；equalizer evidence 由 16,593,601 B 降至 2,115,236 B（减少 14,478,365 B ≈ 13.81 MiB，与 13.7 MiB 预期一致；压缩包本身 2,084,406 B）；`git count-objects -vH` 记录 in-pack 76.88 MiB、2 packs——proposal 的 45.24 MiB 是预期可回收的不可达对象估计，`git gc` 按 Workflow follow-up 在合并后执行，不进入本 PR。数据写入 PR 描述。

## Workflow follow-up

- 在实现、验证和 review 完成后归档本 change（`openspec archive repository-cleanup-and-slimming`），再创建关联 issue #182 的 PR；PR 描述使用中文并附 8.2/8.3 的验证输出。
- 合并后由维护者确认无需 reflog/悬空提交恢复点，再在本地执行 `git reflog expire --expire=now --all && git gc --prune=now`；记录实际回收体积。该步骤不进入 PR，也不重写远端历史。
