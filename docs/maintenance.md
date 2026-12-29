# 音乐库自动维护

Echo 的自动维护用于限制本地音乐库控制面数据持续增长，并提供记录健康诊断。维护只处理当前活动音乐库的 `echo/` 目录，不扫描或删除 `media/` 中的音频，也不管理 operations 数据。

## 运行时机与范围

桌面端在启动恢复通过后执行一次维护，之后每小时执行一次。每次维护都会重新读取活动音乐库及其配置，因此切换音乐库后不会继续沿用上一个库的路径或配置。

以下情况不执行清理：

- 没有活动音乐库，或音乐库缺少可读取的 `echo/manifest.json`；
- 启动恢复处于只读状态，或本地活动 admission 已关闭；
- `auto_maintenance_enabled` 为 `false`；
- 配置值未通过校验。

维护在独立阻塞线程中运行，退出时停止接收新周期并等待当前周期结束。单项维护失败不会触发音频重建或音乐库切换。

## 各类数据的处理规则

### Checkpoints

Echo 的 checkpoint 系统使用**分片存储**（sharded storage）：

- Checkpoint 数据被分为 256 个 shards（分片），每个 shard 的内容哈希作为文件名
- 活跃的 shard 哈希记录在 `materialized-checkpoint.json` 和 `coverage-checkpoint.json` 中
- 当 shard 内容更新时，会生成新的哈希文件，旧文件成为孤立文件（orphaned chunks）
- 自动维护会清理超过 `checkpoint_orphan_min_age_hours`（默认 24 小时）的孤立文件

**预期效果**：
- 每次清理约 2-5MB 孤立文件
- Checkpoint 总大小保持稳定（60-80MB）
- 不会影响活跃的 checkpoint 数据

### Tombstones

超过 `tombstone_retention_days` 的记录还必须证明同步安全，才会被删除：

- **未配置 LAN 或对象存储同步**：按单机音乐库处理，可以清理超过保留期的 tombstones。
- **LAN host**：每个当前授权 peer 的 durable applied checkpoint 都必须覆盖 tombstone 的 `object_version`。授权代次、绑定、checkpoint digest 和 published prefix 都会校验。
- **LAN replica**：持久化的 host cursor 必须覆盖 tombstone 的 `object_version`。
- **对象存储同步**：当前没有可证明所有设备都已应用的全局水位，因此配置过对象存储的音乐库不会自动删除 tombstones。

旧版 v1 记录缺少确认元数据、设备水位缺失、绑定不一致或任何设备尚未覆盖目标版本时，记录都会保留。不会仅凭文件时间删除多设备 tombstones。

### Pending mutations

- 扫描 `echo/state/pending/` 中超过 `pending_timeout_days` 的项目。
- 只生成超时诊断和处理建议，不自动删除 pending 数据。
- 当前诊断可以确认超时和文件年龄；无法从内容证明具体根因时，原因保持 `unknown`，不会猜测为网络或设备故障。

### Records 数据质量

当 `optimize_records_quality` 为 `true` 时：

- 删除 `revision = 0` 且 `is_favorite = false` 的冗余 favorite 记录；执行前会重新读取，避免覆盖分析后的新修改。
- 保留当前已收藏记录，以及 `revision > 0` 的取消收藏历史。
- 修复 playlist-item 的 `added_at = 0` 或缺失值：优先使用 `hlc.wall_secs * 1000`，无法使用时回退到文件 mtime。已有非零时间不会改写。
- 时间戳修复保留 v1/v2 外层格式和 sync metadata，通过临时文件替换；记录发生变化时放弃该条更新。
- 检测缺少 song 的 favorites、play-stats，以及缺少 playlist 的 playlist-items。孤立记录只报告，不自动删除。

## 配置

配置位于音乐库的 `echo/manifest.json` 顶层 `maintenance_config` 字段。旧 manifest 缺少该字段时使用默认值。

```json
{
  "maintenance_config": {
    "auto_maintenance_enabled": true,
    "checkpoint_retention_count": 10,
    "tombstone_retention_days": 30,
    "pending_timeout_days": 30,
    "optimize_records_quality": true
  }
}
```

建议先备份 manifest，并在 Echo 退出后编辑，重新启动后让维护线程重新读取配置。详细约束见 [配置参考](configuration.md)。

当前实现不支持通过 `ECHO_MAINTENANCE_*` 环境变量覆盖这些值，也不使用 `library.storage.*` 配置节。

## 报告与健康诊断

每次自动维护的报告写入：

```text
<音乐库>/echo/state/cleanup-reports/maintenance-<秒>-<纳秒>.json
```

报告包含各类清理数量、释放字节数、pending 超时统计、时间戳修复数量、孤立记录及总耗时。日志只应包含必要的结构化结果，不应写入完整用户文件路径或同步凭据。

桌面端还提供只读 IPC command `maintenance_diagnostics`，参数为当前活动库的逻辑 `root` ID，返回：

- 格式和引用健康检查；
- 各 record 类型、checkpoint chunks 和 pending 的文件数与字节数；
- 逻辑库 ID 和库内相对路径，不返回本机绝对路径。

本 change 不提供用户可见的维护管理界面，也不提供自动修复孤立记录或手动删除 pending 的入口。

## 常见问题

### 如何完全停用自动维护？

将 `auto_maintenance_enabled` 改为 `false`。维护线程仍存在于桌面运行时，但不会扫描清理，也不会创建新的维护报告。

### 为什么 checkpoints 没有降到保留数量？

不完整 checkpoints 不会被自动删除。检查是否存在空 chunk、序号缺口或无法读取的文件；恢复证据完整之前，Echo 优先保留数据。

### 为什么多设备 tombstones 一直保留？

确认每个在线 peer 都已完成同步，并检查设备授权是否更新过。缺少水位、绑定改变、使用对象存储同步或记录只有 v1 数据时，Echo 无法证明删除安全，会继续保留。

### 孤立记录会自动清理吗？

不会。孤立记录需要用户确认业务关系后再处理，自动维护只生成诊断。

### 可以直接删除 pending 文件吗？

不建议。pending 可能代表尚未确认的用户修改。先根据报告检查同步状态和设备连接，不要把它当作普通缓存清理。
