# Changelog

本项目按版本记录用户可见变更、重要改进和已知限制。

## 未发布

### 音乐库自动维护

- 新增每份音乐库可配置的自动维护周期：启动恢复后立即执行一次，之后每小时执行一次。
- 自动清理超出保留数量的完整 checkpoints；空 chunk、序号缺口等不完整 checkpoints 始终保留。
- 自动清理超过保留期的 tombstones，并验证当前授权设备的 durable applied checkpoint；无法证明所有设备同步、使用对象存储或记录缺少确认元数据时保留。
- 识别超时 pending mutations 并生成处理建议，不自动删除 pending 数据。
- 清理从未收藏过的冗余 favorites；修复 playlist-items 缺失的 `added_at`；检测缺少 song 或 playlist 的孤立记录。
- 新增数据格式、身份、引用完整性和存储用量检查，以及只读 `maintenance_diagnostics` IPC 接口。
- 维护报告写入音乐库的 `echo/state/cleanup-reports/`；配置和完整使用说明见 [自动维护指南](docs/maintenance.md) 与 [配置参考](docs/configuration.md)。
