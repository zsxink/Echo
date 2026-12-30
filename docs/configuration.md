# 配置参考

## 音乐库维护配置

自动维护配置保存在每份音乐库的 `echo/manifest.json` 中，字段名为顶层 `maintenance_config`。它不是应用级共享配置：切换音乐库后，维护线程使用新库自己的配置。

以下为字段片段，不是完整 manifest；`format_version`、`library_id` 和 `written_by_app_version` 必须保持原值。

```json
{
  "maintenance_config": {
    "auto_maintenance_enabled": true,
    "checkpoint_retention_count": 10,
    "checkpoint_orphan_min_age_hours": 24,
    "tombstone_retention_days": 30,
    "pending_timeout_days": 30,
    "auto_cleanup_timeout_pending": false,
    "pending_auto_cleanup_days": 90,
    "optimize_records_quality": true
  }
}
```

### 字段

| 字段 | 类型 | 默认值 | 约束与行为 |
| --- | --- | --- | --- |
| `auto_maintenance_enabled` | boolean | `true` | 是否执行自动维护。设为 `false` 时不清理、不生成新维护报告。 |
| `checkpoint_retention_count` | unsigned integer | `10` | 最小 `3`。兼容保留字段；分片孤儿回收不按 checkpoint 数量删除。 |
| `checkpoint_orphan_min_age_hours` | unsigned integer | `24` | 最小 `1`。仅兼容保留，不再控制删除规则；孤儿分片回收统一由双根引用图与内容摘要决定。 |
| `tombstone_retention_days` | unsigned integer | `30` | 最小 `7`。只有超过保留期、路径已入物化索引且满足设备同步确认条件的 typed tombstones 才可经 durable 提交退休。 |
| `pending_timeout_days` | unsigned integer | `30` | 最小 `7`。超过该时间（按 `frozen_at_ms`）的 pending 项进入只读诊断。 |
| `auto_cleanup_timeout_pending` | boolean | `false` | 是否允许成对回收符合条件的 pending/disposition。默认只诊断不删除。 |
| `pending_auto_cleanup_days` | unsigned integer | `90` | 启用 `auto_cleanup_timeout_pending` 时最小 `60`。按 `frozen_at_ms` 判定年龄，且要求终态处置与独立回执/账本证明。 |
| `optimize_records_quality` | boolean | `true` | 是否执行只读记录质量与孤立引用审计；不删除 favorite，不修复/推断 `added_at`。 |

`maintenance_config` 整体缺失，或其中某个字段缺失时，对应字段使用默认值。无效 JSON、负数、浮点数、超出 `u32` 范围的值或低于最小保留约束的配置不会被视为有效维护配置。

### 修改方法

1. 退出 Echo，备份 `echo/manifest.json`。
2. 只修改 `maintenance_config`，保留其他 manifest 字段。
3. 检查 JSON 格式和上述最小值。
4. 重新启动 Echo。

维护线程会在每个周期重新读取配置，但不建议在 Echo 运行时直接编辑 manifest，以免与其他控制面写入竞争。配置校验失败时，本次维护周期在清理前停止；错误会进入桌面日志。

### 与同步配置的关系

维护配置不开启、关闭或选择同步目标。Tombstone 退休会读取现有 LAN 配置、授权 peers 和 applied checkpoints：

- 没有任何 LAN 或对象存储配置时，按单机音乐库处理；
- LAN host/replica 必须提供覆盖目标 `object_version` 的有效水位；
- 只要存在对象存储配置，当前实现就无法证明全设备同步完成，因此保留 tombstones。

### 当前不支持的配置形式

以下名称出现在早期设计草案中，但当前实现不读取它们，设置后不会生效：

- `library.storage.*` 或 `[library.maintenance]` 配置节；
- `ECHO_MAINTENANCE_ENABLED`、`ECHO_CHECKPOINT_RETENTION_COUNT`、`ECHO_TOMBSTONE_RETENTION_DAYS`、`ECHO_PENDING_TIMEOUT_DAYS` 等环境变量；
- `operations_retention_days`、`cleanup_mode`、`archive_path`、`backup_before_cleanup` 字段。

## 维护输出位置

维护报告目录固定为音乐库内的 `echo/state/cleanup-reports/`，当前没有自定义输出路径的配置项。报告字段和运行规则见 [自动维护指南](maintenance.md)。离线索引修复工具通过命令行参数指定备份目录与目标库，不读取维护配置。
