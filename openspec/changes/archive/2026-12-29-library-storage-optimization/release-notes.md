## 音乐库自动维护

本版本引入音乐库自动维护，降低控制面数据长期堆积，并提供记录健康诊断。自动维护不会修改 `media/` 中的音频文件，也不会管理 operations 数据。

### 新功能

- 启动恢复后执行一次自动维护，之后每小时执行一次；每次重新读取当前音乐库配置。
- 保留最近 10 个完整 checkpoints，并删除更早的旧 checkpoints；不完整 checkpoints 始终保留。
- 超过 30 天的 tombstones 只有在当前授权设备的同步水位均已覆盖目标版本时才会删除；对象存储同步或缺少确认水位时保留。
- 对超过 30 天的 pending mutations 生成诊断和建议，不自动删除数据。
- 清理从未收藏过的冗余 favorites；保留当前收藏和取消收藏历史。
- 修复 playlist-items 缺失的 `added_at`，并检测缺少 song 或 playlist 的孤立记录。
- 新增数据格式、身份、引用完整性和存储用量检查。
- 维护报告写入音乐库的 `echo/state/cleanup-reports/`。

### 配置与诊断

自动维护默认开启，可在 `echo/manifest.json` 的 `maintenance_config` 中调整保留策略、pending 超时和 records 优化。当前不提供维护管理界面或维护环境变量；说明见：

- `docs/maintenance.md`
- `docs/configuration.md`
- `docs/architecture/auto-maintenance.md`

### 已知限制

- 对象存储同步没有可证明全部设备已应用的全局水位，因此相关 tombstones 不会自动删除。
- pending 超时诊断不会猜测网络、设备离线或冲突根因；证据不足时显示 `unknown`。
- 孤立记录只诊断，不自动删除。
- operations 数据不属于本功能的管理范围。

### 升级提示

旧音乐库缺少 `maintenance_config` 时会自动使用默认值，不需要执行数据迁移。第一次维护前建议保留完整备份；完整备份必须同时包含 `media/` 与 `echo/`。
