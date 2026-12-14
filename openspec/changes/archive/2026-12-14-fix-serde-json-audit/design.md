# Design

## 决策

- 使用 `cargo update -p serde --precise 1.0.230` 与 `cargo update -p serde_json --precise 1.0.157` 精确更新锁定条目，保持 `Cargo.lock` 最小差异；dry-run 已确认只影响 `serde`、`serde_core`、`serde_derive` 和 `serde_json` 四个包。
- 不新增直接依赖，不放宽 cargo-deny 的漏洞与撤回检查，不增加忽略项。
- `serde 1.0.230` 与 `serde_json 1.0.157` 的 `rust-version` 均为 1.71，兼容仓库工具链；无接口、数据迁移或运行时行为变化。
- 现有 Core、桌面壳与治理层依赖方向不变；不涉及分层、抽象边界或设计模式调整。
