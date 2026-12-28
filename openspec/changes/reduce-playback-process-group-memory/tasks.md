## 1. 基线
- [x] 1.1 用 ps、vmmap 和 node scripts/verify/runtime-footprint.mjs 复核主进程及各 WebKit 进程的播放基线。
## 2. 优化
- [ ] 2.1 优化桌面渲染与常驻开销，验证 pnpm --filter @echo/desktop build、类型检查与相关测试。
- [ ] 2.2 按实测减少常驻曲库数据，使用 cargo fmt --all --check、cargo clippy --workspace --all-targets --all-features -- -D warnings 与相关 cargo test 验证。
## 3. 验收
- [ ] 3.1 用打包的 Release 构建复测全部自有进程和播放记账，记录峰值、稳定值及限制，运行 git diff --check 和 macOS 签名检查。
