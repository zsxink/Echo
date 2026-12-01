## 1. 基线与已有批次复核

- [x] 1.1 确认隔离分支基线、产品兼容约束和当前有效的 CI 路径。补齐架构地图、依赖图、状态所有权、技术方案、重复实现和规范偏离清单。
- [x] 1.2 将已落地的规模棘轮、曲库去环、排序偏好、LAN 提交摘要、同步状态和桌面监听生命周期关联到提交、真实调用方和回归证据，并登记遗留项。

## 2. 桌面和 IPC 边界

- [x] 2.1 对照 Tauri 注册表和 serde 命名核对普通命令参数、响应、事件名及载荷。迁移语义重复的定义和所有使用者，删除冗余入口，并验证生成物或相应契约。
  - 同步状态事件名已迁移为 Rust IPC 常量并生成给前端（`9c4aeac`）。同步命令、切库、运行时通知和测试夹具都已迁移。
  - `echo-app` 的 `ipc_registration` 测试对照 Tauri bootstrap 实际注册表和生成回包映射，当前各 84 项，缺失、额外及重复名称均会失败。前端现有类型断言继续核对回包与参数映射的键集。
  - 文件打开事件名和前端只读路径数组类型由 IPC 生成器提供。原生发射和前端订阅均引用契约，9.1 静态门禁校验实际调用位置，路径批次、字面百分号和就绪握手由回归测试覆盖。
  - 本轮逐条核对 84 条注册命令的参数键名与序列化键：键名无拼写错误。修复三处真实偏差——`SongLyrics` 缺 camelCase 导致纯文本歌词与解析诊断从未到达界面（`crates/echo-core/src/application/detail.rs` 补 `rename_all` 并加断言）、封面命令 `bytes`/`mime` 与原生 `Option<String>` 对齐为可选、`set_theme`/`set_close_behavior` 改用生成的 `Theme`/`CloseBehavior`；删除原生侧无发射方的 `library://status` 两处死订阅。
  - 未迁移部分（普通命令参数生成化、DTO 的手写 TS 镜像、7 处事件名字面量、平行事件分类法、视图/排序/播放器动作词表）登记到 #185。
- [x] 2.2 核对 UI 组件、设计 token、路由、状态和缓存所有权，分批消除已证实的重复实现与依赖越界。
  - 三处逐字复制的单曲菜单状态机收敛为 `features/library/menuAnchor.ts`，三处复制的批量编排收敛为 `features/library/useBatchSongActions.ts`；宿主只保留视图相关的注入点（refresh / onLibraryChanged / onAddToPlaylist / 歌单移除）。既有集成用例（菜单同入口关闭与换入口切换、批量收藏部分失败、批量删除撤销、歌单与目录侧批量）全部通过。
  - 样式：原型已含 coral/turquoise 别名主题块，抽取脚本又追加一份，`tokens.css` 里同一段声明出现两次——脚本不再追加，按原型逐字生成（`prototype-css-drift` 门禁通过）；音效页签引用了从未定义的 `--font-sans`，原型与 `effects.css` 改用 `--font-body`；音效面板（文字 ×）与设置面板（图标）此前共用 `.settings-close` 且两处定义互相覆盖，拆为 `.effects-close` 与 `.settings-close`。
  - 未做（登记在 #185）：`player.css` 与 `effects.css` 之间整套音效面板样式的重复（原型抽取层与应用自持层各一份，取值已漂移）、`responsive.css` 与 `artwork.css` 的 `--player-*` 重复、`.queue-cover-b/.queue-cover-c`（应用侧无引用但原型演示 markup 在用）、wine/green 旧主题别名与 coral/turquoise 的手工同步、前端封面缓存无上限。
- [x] 2.3 运行 `pnpm --dir apps/desktop typecheck`、`lint`、`format:check`、`test`、`build` 和 `pnpm verify:task -- 13.1`，验证既有桌面行为与门禁的正反例。
  - 在 `e676a5f5` 产品代码基线上通过类型检查、Lint、格式检查、63 个测试文件共 611 项测试及生产构建。浏览器任务 13.1 通过 PRD A1–A14 非平台流程。
  - ESLint 对静态导入、再导出、字符串及无插值模板动态导入进行了 16 次正反例验证。应用和 feature 的 8 个旁路用法被拒，桥接入口和测试夹具的 8 个用法获准。
  - 依赖检查接受单向静态再导出，拒绝同一对模块构成的环并报告完整路径。临时探针已清理。

## 3. Core 和基础设施边界

- [x] 3.1 追踪曲库、播放及同步的写入入口到事务、投影、重试和恢复，列出每条路径的权威数据、兼容契约和失败语义，核查四个宽 trait 的真实调用方。
  - 三条主线的写入入口、权威数据、事务边界与恢复出口逐条记录在 `docs/arch-standards-remaining.md`「本轮审计结论 → 3.1」。共同形状：目录是权威事实、SQLite 是可重建读模型，写入统一「先目录提交、后投影」，失败语义为「已保存，待恢复／待投影」，不回滚目录。
  - 四个宽 trait 共 47 个方法做了方法级调用矩阵：13 个在生产代码零调用，但其中 11 个是测试夹具的唯一播种入口（如 `PlaylistRepository::add_member`、`ControlPlanePort::write_record_envelope`）。按本变更决策 5，只有拆出内聚且能完成迁移的能力时才改接口，故本轮不删方法、不拆接口，豁免保持不变；拆分方案登记到 #185。
- [x] 3.2 对照配置、日志及隐私、授权、缓存、测试与工具链的实际入口，分批合并同语义权威。涉及数据迁移或产品契约的事项登记到对应议题。
  - 已修：渲染端与 Rust Core 统一为同一 FNV-1a 64 位摘要与同一归一化（跨端 tag 可关联，两端各以固定摘要断言）；`infrastructure/filesystem/adapter.rs` 的 fsync 日志不再打印完整绝对路径；桥接失败上报改走统一日志助手（不再裸 `console.error`）；诊断目录名收敛为 `echo_core::logging::diagnostics_dir_name()` 唯一常量并由桌面 runtime 使用；CI 里 12 处硬编码的 pnpm 版本已删除（`pnpm/action-setup@v4` 省略 `version` 时读取 `packageManager`）；Rust 侧的 pin 必须留在 workflow（`dtolnay/rust-toolchain` 的 `toolchain` 输入必填，不读 `rust-toolchain.toml`），改为由门禁保证一致——`check-toolchain` 校验每个 workflow 的 pin 与 `rust-toolchain.toml` 的 channel 相同，并配套注入证明 `toolchain/workflow-pin-drift`；注入证明脚本同步改为读取 pin；`rust-toolchain.toml` 中「与 `Cargo.toml` `rust-version` 同步」的错误说明已修正。
  - 未合并部分（权限表三份拷贝与 notch 守卫、诊断模式路径映射未实现、三个平行诊断出口、同步缓存淘汰权威、前端封面缓存无上限、版本声明其余重复）登记到 #185；其中诊断模式属产品契约，按变更约定另议。
- [x] 3.3 执行 `cargo fmt --all --check`、`cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` 与 `cargo test --locked --workspace --all-targets --all-features`，按影响补充兼容与平台证据。
  - 在 `991368cf` 基线使用 Rust 1.98.1、Apple Silicon macOS 通过格式检查和零警告 Clippy。工作区全量测试 32 个目标，1943 项通过，9 项按配置忽略。
  - 实测包含 IPC 生成物一致性、LAN v2 固定摘要、v1 拒绝、SQLite 与传输摘要一致、关闭或暂停资料库切换、原生播放烟测。Linux／Windows、真实分发包和跨设备恢复的验收证据另按对应平台及发布门禁记录。

## 4. 规格追溯与验收

- [x] 4.1 登记三项治理门禁的场景编号、拒绝证据和 CI 路径，验证渲染端桥接旁路、静态值依赖环以及两份豁免同时扩张均能触发各自门禁。
- [x] 4.2 关联 GitHub Issue，同步规格与场景登记，运行 `pnpm exec openspec validate --all --strict` 和 `pnpm verify:governance`。逐项核验全库目标并按仓库规则归档后准备 PR。
  - 关联主议题 #184（本变更）与遗留项 #185（参数生成化、DTO 手写镜像、事件契约剩余部分、词汇表统一、权限表三份拷贝、诊断模式路径映射、缓存权威等）。
  - 规格同步：主规格 `openspec/specs/engineering-governance/spec.md` 在归档时接收本变更的三条 Requirement（渲染端 IPC 桥接边界、静态值依赖无环、PR 规模豁免只减不增）；`engineering-governance` 不在场景注册表的前缀表内（`scripts/verify/spec-scenarios.mjs` 的 `AREA_PREFIX`），因此三条场景按变更级登记在本文件，产品场景三方对账保持 `spec 647 = trace 647 = manifest 647`。
  - 门禁：`pnpm exec openspec validate --all --strict` 28 项全过；`pnpm verify:governance` 全绿（含 quality-core 的 fmt/clippy/测试、registry/static 段、注入证明、构建纯净性、覆盖率 ≥90%、嵌入前端新鲜度）。


### 变更级场景登记

以下编号与本变更规格增量对应。现行产品场景注册表按 `scripts/verify/spec-scenarios.mjs` 的能力前缀范围对账，工程治理场景在变更级记录。实测基线为 `503b0407`。

| 场景 | CI 路径 | 可复跑失败证据 |
| --- | --- | --- |
| CWA-R01-S01 渲染模块绕过桥接加载 Tauri | `frontend → Lint → pnpm --filter @echo/desktop lint` | 用 ESLint 的 `lintText` 在 `src/app/boundaryProbe.ts` 分别注入静态导入、再导出、字符串和无插值模板动态导入，四种均报定位错误。桥接入口的同样输入通过。 |
| CWA-R02-S01 库与歌单公共入口形成依赖环 | `frontend → Test → src/test/moduleDependencies.test.ts` | 在生产 src 临时加入 a、b 两模块，单向再导出通过；互相再导出使同一测试失败并输出 a → b → a。 |
| CWA-R03-S01 同一次 PR 同时扩张两份规模清单 | `governance-static → registry,static → check-scale.mjs` | `node scripts/verify/injection-suite.mjs --only scale/simultaneous-expansion` 正向对照通过，注入两表扩张时命中相对于目标提交的新增条目拒绝。 |

现行 647 个产品场景对账一致，CI 结构检查通过，注入后工作树还原。
