# Proposal

## Why

在相同的 484 首曲库上，完成播放计数后主进程物理占用约 130 MiB，加上 WebKit 后约 308 MiB。跟进 #199、#208、#209，目标为常规播放期间整个应用约 200 MiB。

## What Changes

- 减少播放期间主窗口与刘海播放器持续保留的内存，缩减播放记账时常驻的曲库数据。
- 用相同窗口、相同曲库与歌曲分别测量主进程及所有 WebKit 辅助进程，独立验证播放进度和播放计数。

## Capabilities

沿用 runtime-footprint、desktop-playback、macos-notch-player 和 library-durability 的产品行为。仅优化实现与测量，不修改同步、持久化格式和默认偏好。

## Impact

按 PRODUCT、DESIGN、ROADMAP 和界面原型约束保留现有入口。Core 独立于 UI，桌面实现承担平台优化。不关闭用户功能，不修改已安装版本与用户曲库。
