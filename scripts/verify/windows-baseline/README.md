# Windows 基线辅助脚本

这些脚本在 2026-12-05 的 Windows 局域网同步性能基线测量中临时使用，随后原样（或仅修正用法注释）归档。它们不是产品路径代码，也不改变协议、数据格式或测量场景。

| 文件 | 用途 |
| --- | --- |
| `run-direct.mjs` | 绕过 `scripts/verify/run-lan-sync-baseline.mjs` 的单命令 60 分钟上限，直接执行一个 cargo 测试，并镜像 runner 的 JSON 字段。仅用于分析超时场景（本次为 S3-10k），不作为常规入口 |
| `compare.mjs` | 读取已提交的 Windows 原始 JSON，与 macOS 基线文档中的数值按同字段对照，输出比值表 |
| `probes/query-throttle.ps1` | 查询进程 EcoQoS / 电源节流状态（诊断用） |
| `probes/tcp-latency-probe.ps1` | 回环 TCP 往返延迟探针（诊断用） |
| `probes/disk-probe.ps1` | 临时目录磁盘读写探针（诊断用） |
| `probes/dump-settings-uia.ps1` | 尝试读取 Windows 设置界面的 UI Automation 树（诊断用；本机未成功） |
| `probes/set-power-overlay.ps1` | 调用 `powrprof!PowerSetActiveOverlayScheme` 设置 AC/DC 电源模式覆盖（**会修改系统电源设置**；仅诊断用，运行前请确认参数） |

## 用法

在仓库根目录：

```text
node scripts/verify/windows-baseline/compare.mjs
node scripts/verify/windows-baseline/compare.mjs --evidence <证据目录>
```

`compare.mjs` 默认读取 `docs/verification/evidence/lan-sync-baseline-2026-12-05-windows`。

```text
node scripts/verify/windows-baseline/run-direct.mjs \
  --id <场景 ID> --out <输出目录> \
  --env "A=B;C=D" \
  -- <命令与参数>
```

`--env` 的键值对用 `;` 分隔，值内可含逗号。输出 `<id>.json` 与 `<id>.log`。

## 边界

- 所有测量夹具都在 `tempfile` 临时目录内构造；没有读取或修改真实用户资料库或媒体。
- `run-direct.mjs` 的 3 小时超时只是外层保护；它不会让被测场景变快或变慢。
- 这些脚本不进入产品构建。
