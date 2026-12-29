# Proposal

## Why

Echo 0.3.2 的 macOS 主进程实测 RSS 646 MiB。覆盖检查点的重复拷贝、全量序列化与 SQLite 恢复临时表会推高峰值，释放后的页仍可计入 RSS。跟进 #199、#208、#209。

## What Changes

- 削减恢复、播放记账与编辑中的整库副本，在同机 484 首曲库上以主进程稳定 RSS 约 200 MiB 为目标，同时报告物理占用与峰值。
- 删除重复校验装配、批量中间缓冲和无引用的旧实现。保留目录审计、全部用户功能和历史格式兼容。

## Capabilities

本次为内部性能重构。沿用 library-durability 与 runtime-footprint 的已有行为和验收口径，增加 RSS 观测，不更改产品契约。

## Impact

按 PRODUCT、DESIGN、ROADMAP 维持 Core 与桌面层分离。影响 Rust 资料库恢复、目录及 SQLite 适配器、桌面内存测量。不修改用户原库或已安装应用，不改变界面和同步协议。
