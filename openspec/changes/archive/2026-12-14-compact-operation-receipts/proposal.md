## Why

资料库检查点已覆盖历史提交，但按操作 ID 重试仍需要完整原文。大量历史确认回执可占用数 GiB。需要在保留可恢复性和所有设备身份的前提下回收冗余存储。

## What Changes

- 提供离线预览、显式压缩和还原工具。对已覆盖且压缩有实际收益的回执进行无损替换。
- 为选择压缩的目录声明本地 manifest v4。此后写入新回执时采用相同策略，日常同步不扫描历史目录。
- 保留逐操作查询、校验、原始字节和全部资源证据。禁止按年龄删除回执，禁止重写媒体、同步协议和数据库。

## Capabilities

### Modified Capabilities

- `library-durability` 扩展 LD-09 的兼容与回退机制。

## Impact

影响 Echo Core 的目录格式与文件适配器以及离线命令。遵循 docs/PRODUCT.md、docs/DESIGN.md、docs/ROADMAP.md 与 openspec/CODE_STANDARDS.md。LAN 协议版本及界面保持不变。
