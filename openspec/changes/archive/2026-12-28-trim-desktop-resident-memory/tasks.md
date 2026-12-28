## 1. 内存与清理

- [x] 1.1 共享检查点，合并借用校验，流式计算摘要，补充固定摘要和分配回归验证。
- [x] 1.2 按分片处理快照发布，移除 SQLite 重试的全量字符串暂存和无引用代码，覆盖失败与兼容路径。
- [x] 1.3 在已有物理占用测量中补充主进程 RSS，按对照结果优化桌面常驻内存。

## 2. 验证

- [x] 2.1 运行 cargo fmt --all --check、cargo clippy --workspace --all-targets --all-features -- -D warnings、cargo test -p echo-core --lib、cargo test -p echo-desktop --lib 和 git diff --check。
- [x] 2.2 运行 pnpm --filter @echo/desktop build 和 echo-app release 构建，用 ps、vmmap 与 node scripts/verify/runtime-footprint.mjs 对比相同曲库前后结果，记录峰值与稳定值。
