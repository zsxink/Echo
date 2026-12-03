## 1. 实现及回归

- [x] 1.1 先用确定性洗牌复现，再在共同点歌入口初始化新队列的随机轮。
- [x] 1.2 验证当前项、跨前后候选、首个待播与实际推进、优先区与非随机行为。

## 2. 交付

- [x] 2.1 运行 `cargo fmt --all --check`、`cargo test -p echo-desktop`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`。
- [x] 2.2 同步主规格、`openspec validate --all --strict`、归档。

## 3. 结果

- 新回归在修复前因待播顺序仍为列表顺序而失败；修复后点中歌曲在中间及末尾的手动/自然推进、优先项去重均通过。
- `echo-desktop` 本地测试 561 通过、1 忽略；格式和全工作区 Clippy 通过。OpenSpec 使用项目锁定的 1.13.0 验证。
