## 1. 基线与已有批次复核

- [ ] 1.1 确认隔离分支基线、产品兼容约束和当前有效的 CI 路径。补齐架构地图、依赖图、状态所有权、技术方案、重复实现和规范偏离清单。
- [x] 1.2 将已落地的规模棘轮、曲库去环、排序偏好、LAN 提交摘要、同步状态和桌面监听生命周期关联到提交、真实调用方和回归证据，并登记遗留项。

## 2. 桌面和 IPC 边界

- [ ] 2.1 对照 Tauri 注册表和 serde 命名核对普通命令参数、响应、事件名及载荷。迁移语义重复的定义和所有使用者，删除冗余入口，并验证生成物或相应契约。
- [ ] 2.2 核对 UI 组件、设计 token、路由、状态和缓存所有权，分批消除已证实的重复实现与依赖越界。
- [ ] 2.3 运行 `pnpm --dir apps/desktop typecheck`、`lint`、`format:check`、`test`、`build` 和 `pnpm verify:task -- 13.1`，验证既有桌面行为与门禁的正反例。

## 3. Core 和基础设施边界

- [ ] 3.1 追踪曲库、播放及同步的写入入口到事务、投影、重试和恢复，列出每条路径的权威数据、兼容契约和失败语义，核查四个宽 trait 的真实调用方。
- [ ] 3.2 对照配置、日志及隐私、授权、缓存、测试与工具链的实际入口，分批合并同语义权威。涉及数据迁移或产品契约的事项登记到对应议题。
- [ ] 3.3 执行 `cargo fmt --all --check`、`cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` 与 `cargo test --locked --workspace --all-targets --all-features`，按影响补充兼容与平台证据。

## 4. 规格追溯与验收

- [ ] 4.1 登记三项治理门禁的场景编号、拒绝证据和 CI 路径，验证渲染端桥接旁路、静态值依赖环以及两份豁免同时扩张均能触发各自门禁。
- [ ] 4.2 关联 GitHub Issue，同步规格与场景登记，运行 `pnpm exec openspec validate --all --strict` 和 `pnpm verify:governance`。逐项核验全库目标并按仓库规则归档后准备 PR。
