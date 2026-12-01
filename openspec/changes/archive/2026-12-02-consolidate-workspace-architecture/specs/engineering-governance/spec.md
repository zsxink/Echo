## ADDED Requirements

### Requirement: 桌面生产渲染代码通过 IPC 桥接访问 Tauri

桌面渲染端的生产代码 MUST 通过桌面 IPC 桥接访问 Tauri JavaScript API。前端 Lint MUST 检查生产源码的直接导入、再导出，以及指定静态字面量模块名的动态导入。原生桥接实现和用于模拟原生接口的测试夹具允许访问 Tauri API。

#### Scenario: 渲染模块绕过桥接加载 Tauri

- **WHEN** 生产渲染模块在桥接实现之外直接导入、再导出或通过静态字面量加载 Tauri API
- **THEN** 前端 Lint MUST 失败并指出对应源码

### Requirement: 桌面静态值依赖保持无环

桌面生产 TypeScript 模块的相对静态值导入和再导出依赖图 MUST 保持无环。明确的类型导入不形成运行时边。

#### Scenario: 库与歌单公共入口形成依赖环

- **WHEN** 新增相对静态值导入或再导出形成闭环
- **THEN** 前端测试门禁 MUST 失败并报告环中的依赖路径

### Requirement: PR 规模豁免相对目标提交只减不增

PR 规模门禁 MUST 比较工作树的有效豁免和豁免上限与目标提交中各自对应的清单。无法读取目标基线时，PR 检查 MUST 失败。

#### Scenario: 同一次 PR 同时扩张两份规模清单

- **WHEN** 同一条规模豁免同时添加到有效清单和豁免上限
- **THEN** 规模门禁 MUST 失败并报告相对目标提交新增的条目
