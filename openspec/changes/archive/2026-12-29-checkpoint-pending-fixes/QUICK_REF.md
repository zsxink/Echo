# Checkpoint & Pending 修复 - 快速参考

## 问题总结

### 1. Checkpoint 清理失败
- **预期**：清理 60-65MB 旧 checkpoints
- **实际**：删除 0 个文件
- **原因**：文件命名格式不匹配（哈希命名 vs 预期的前缀命名）

### 2. Pending 堆积
- **当前**：6,371 个 pending，25MB
- **超时**：94 个超过 30 天
- **问题**：只诊断，不清理

## 立即可用：Operations 清理脚本

```bash
# 清理超过 90 天的 operations（默认）
./scripts/cleanup-operations.sh

# 自定义音乐库路径和保留天数
./scripts/cleanup-operations.sh ~/Music/音乐库 90

# 预期节省：约 400-500MB（从 808MB 降至 300-400MB）
```

**使用步骤**：
1. 确保 Echo 应用已关闭
2. 运行脚本，会显示待删除文件数量和空间
3. 确认是否创建备份（建议选 yes）
4. 确认删除
5. 重新启动 Echo

## 需要调查的问题

### Checkpoint 文件结构

**实际文件**：
```
state/checkpoint-chunks/
  f5f79a36d60c35d8897e5f81ec0c408a10bcb31d7c8e62974b07380291ef197a.json
  9dc3d5123d25cbb68e963d442508389352b05ed8fa58196346000ffefa417372.json
  ...
```

**文件内容**：
```json
{
  "media/黄霄雲/黄霄雲 - 星辰大海.flac": {
    "relative_path": "media/黄霄雲/黄霄雲 - 星辰大海.flac",
    "content_hash": "74a74c40b636cb3cc6275193840a97875c2355e0a0fbc71e6a7c64fc069f65a0",
    "byte_length": 44235828
  }
}
```

**需要搞清楚**：
1. ✓ 每个文件包含一个音频文件的元数据
2. ? 哈希是如何生成的（文件名 = hash(什么)）
3. ? 如何判断哪些文件属于同一个 checkpoint
4. ? 如何判断 checkpoint 是否完整
5. ? materialized-checkpoint.json 和 coverage-checkpoint.json 的作用
6. ? 是否可以安全删除旧文件

**代码位置**：
- checkpoint 生成：`crates/echo-core/src/application/object_store/`
- checkpoint 结构：`crates/echo-core/src/domain/object_store/`
- 搜索关键词：`checkpoint-chunks`, `materialized-checkpoint`

### Pending 结构

**需要搞清楚**：
1. Pending 文件的内容格式
2. Pending 何时会被正常清除
3. 超时 pending 是否可以安全删除
4. 是否需要在删除前尝试重新应用

## 修复策略（待确定）

### Checkpoint 清理策略

**方案 1：按时间分组**
```rust
// 同一小时内创建的文件为一组
// 保留最新的 10 组，删除更老的
```

**方案 2：基于元数据**
```rust
// 读取 materialized-checkpoint.json
// 只删除不在元数据中的文件
```

**方案 3：简单保留 N 个**
```rust
// 按 mtime 排序
// 保留最新的 N 个文件（如 100 个）
// 删除更老的
```

### Pending 清理策略

```rust
// 配置项
auto_cleanup_timeout_pending: false  // 默认关闭
pending_auto_cleanup_days: 90        // 90 天后清理

// 清理条件
1. 超过 90 天
2. 不在最近 24 小时修改
3. 文件可读或损坏
```

## 下一步

1. **调查 Checkpoint 结构**（优先）
   - [ ] 阅读 checkpoint 生成代码
   - [ ] 理解文件命名规则
   - [ ] 确定分组和完整性验证方式
   - [ ] 确定安全的清理策略

2. **实现修复**
   - [ ] 修复 CheckpointManager
   - [ ] 添加测试
   - [ ] 在测试音乐库验证

3. **Pending 清理**（可选）
   - [ ] 添加配置选项
   - [ ] 实现清理逻辑
   - [ ] 添加测试

4. **验证和发布**
   - [ ] 在实际音乐库测试
   - [ ] 更新文档
   - [ ] 归档 change

## OpenSpec Change

```bash
# 查看 change 状态
openspec status --change checkpoint-pending-fixes

# 继续编写 design.md 和 tasks.md
# (需要先完成调查)
```
