## 1. 基线
- [x] 1.1 用 ps、vmmap 和 node scripts/verify/runtime-footprint.mjs 复核主进程及各 WebKit 进程的播放基线。
## 2. 优化
- [x] 2.1 优化桌面渲染与常驻开销，验证 pnpm --filter @echo/desktop build、类型检查与相关测试。
- [x] 2.2 按实测减少常驻曲库数据，使用 cargo fmt --all --check、cargo clippy --workspace --all-targets --all-features -- -D warnings 与相关 cargo test 验证。
## 3. 验收
- [x] 3.1 用打包的 Release 构建复测全部自有进程和播放记账，记录峰值、稳定值及限制，运行 git diff --check 和 macOS 签名检查。
## 4. 播放期间持续低于 200 MiB
- [x] 4.1 对比同一构建的内存分配参数，检查整组占用、CPU 和恢复耗时，选择有实测收益的配置。
- [x] 4.2 降低常驻与播放过程中的额外分配，保留原有交互、播放记账和曲库校验。
- [x] 4.3 用独立 Release 包重复长于上轮的播放测量，报告整组中位数、P95、峰值和低于 200 MiB 的样本占比，检查构建与回归测试。
- [x] 4.4 在 macOS 主窗口复用播放内容，验证位置更新、完整快照回退及切歌时序。
- [x] 4.5 按需分配媒体格式探测缓冲区，复核打包依赖、实际多格式解码及两轮完整单曲循环内存数据。
