## 1. 实现

- [ ] 1.1 实现版本围栏、限长编解码和回执读写、碰撞与清理路径。
- [ ] 1.2 实现有锁离线压缩和还原、只读预览并更新兼容说明。

## 2. 验证

- [ ] 2.1 覆盖原文一致、受损数据、故障恢复、操作幂等、旧格式与还原，使用隔离目录复验。
- [ ] 2.2 运行 cargo fmt --all -- --check、cargo clippy -p echo-core --all-targets --all-features -- -D warnings、cargo test -p echo-core --all-features --all-targets、openspec validate compact-operation-receipts --strict。
