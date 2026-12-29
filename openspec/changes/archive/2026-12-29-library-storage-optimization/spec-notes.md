# Delta Specs

本 change 主要涉及内部存储优化和维护机制，不引入用户可见的功能需求变更。因此没有传统意义上的 delta specs。

相关的技术规格说明在以下文件中：

- **设计文档**: `../design.md` - 详细的架构设计、模块结构、API 定义
- **任务列表**: `../tasks.md` - 79 个详细任务，包含文件路径和实现要点

如需添加用户可见的存储管理功能（如前端界面），应在后续的独立 change 中定义相应的 delta specs。

## 相关配置项

存储优化功能引入以下配置参数，这些配置的行为规格：

### `library.storage.operations_retention_days`
- **类型**: u32
- **默认值**: 90
- **行为**: 保留最近 N 天的 operations，更早的 operations 在 maintenance 周期中被标记为可清理
- **约束**: 必须 >= 7（至少保留 1 周）

### `library.storage.checkpoint_retention_count`
- **类型**: u32
- **默认值**: 10
- **行为**: 保留最近 N 个完整 checkpoint，更早的 checkpoint 被标记为可清理
- **约束**: 必须 >= 3（至少保留 3 个 checkpoint）

### `library.storage.pending_timeout_days`
- **类型**: u32
- **默认值**: 30
- **行为**: pending 状态超过 N 天的 mutations 被标记为疑似卡住，生成诊断报告
- **约束**: 必须 >= 7

### `library.storage.tombstone_retention_days`
- **类型**: u32
- **默认值**: 90
- **行为**: 保留最近 N 天的 tombstones，更早的且所有设备已确认的被标记为可清理
- **约束**: 必须 >= 30（确保多设备同步有足够时间）

### `library.storage.auto_cleanup_enabled`
- **类型**: bool
- **默认值**: false
- **行为**: 是否在 maintenance 周期中自动执行清理，false 时只手动触发
- **约束**: 首次启用前建议运行诊断工具

### `library.storage.cleanup_mode`
- **类型**: enum { "delete", "archive" }
- **默认值**: "delete"
- **行为**: 
  - "delete": 直接删除过期数据
  - "archive": 归档到压缩文件（未来版本支持）
- **约束**: "archive" 模式需要指定 archive_path

### `library.storage.backup_before_cleanup`
- **类型**: bool
- **默认值**: true
- **行为**: 清理前是否生成备份 tarball
- **约束**: 需要有足够磁盘空间存放备份

## 命令行接口规格

### `echo-cli storage plan`
```bash
echo-cli storage plan [OPTIONS]

生成清理计划，不执行实际清理

OPTIONS:
  --config <PATH>    配置文件路径
  --output <PATH>    输出计划 JSON 文件路径
  --verbose          显示详细信息

EXIT CODES:
  0: 成功生成计划
  1: 配置错误
  2: 读取存储失败
```

### `echo-cli storage cleanup`
```bash
echo-cli storage cleanup [OPTIONS]

执行清理操作

OPTIONS:
  --plan <PATH>      使用指定的清理计划文件
  --config <PATH>    配置文件路径
  --dry-run          模拟运行，不实际删除
  --no-backup        跳过备份步骤（不推荐）
  --verbose          显示进度信息

EXIT CODES:
  0: 清理成功
  1: 配置错误
  2: 读取存储失败
  3: 清理失败（部分成功）
```

### `echo-cli storage diagnose`
```bash
echo-cli storage diagnose [OPTIONS]

诊断存储状态，生成分析报告

OPTIONS:
  --output <PATH>    输出报告文件路径（默认 stdout）
  --format <TYPE>    输出格式: text, json, markdown
  --check-orphans    检测孤立记录
  --verbose          显示详细信息

EXIT CODES:
  0: 诊断完成
  1: 读取存储失败
```

## 维护行为规格

当 `auto_cleanup_enabled = true` 时，清理在 maintenance 周期中自动执行：

1. **触发条件**: 每次 maintenance 周期（通常每小时一次）
2. **执行顺序**:
   - 生成清理计划
   - 保存计划到 `state/cleanup-plans/`
   - 验证同步状态
   - 执行清理（如果计划非空）
   - 保存报告到 `state/cleanup-reports/`
3. **错误处理**: 清理失败不阻塞 maintenance 其他任务
4. **性能约束**: 
   - 清理在后台低优先级线程执行
   - 单次清理不超过 5 分钟
   - 单次删除文件数不超过 1000
5. **日志**: 清理操作记录到标准日志和专用清理日志

## 同步语义保证

清理操作必须维护以下同步语义：

1. **因果一致性**: 不删除被其他 operations 依赖的 operations
2. **设备协同**: 只删除所有已知设备都已确认的 operations
3. **tombstone 传播**: 保留足够时间让所有设备接收删除操作
4. **pending 恢复**: 不删除可能被恢复的 pending mutations

## 测试覆盖要求

每个清理模块必须通过以下测试场景：

1. **单设备场景**: 清理后应用功能正常
2. **多设备场景**: 清理不影响其他设备同步
3. **边界条件**: 空目录、全部可清理、全部不可清理
4. **错误恢复**: 部分失败、权限错误、磁盘满
5. **性能测试**: 10000+ 文件的清理性能、内存使用
