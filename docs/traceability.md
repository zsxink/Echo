# 0.1.0 场景级需求追踪

## 完成规则

- 本表逐项覆盖 specs 中的全部 Scenario；稳定 ID 不得复用，标题调整时保留原 ID。
- 场景 ID 由 spec 标题派生；每行必须给出可执行验收命令，且该场景在 `scripts/verify/scenario-commands.mjs` 的 `SCENARIOS` 中声明非空 `evidence`（命令可执行 + 证据可观测）。人工举证由 `docs/native-attestation-playbook.md` 与 `artifacts/native-attestations/<ID>.log` 承担，字段与判定见 `check-native-attestation.mjs`。
- 每行给出实际验收命令。`pnpm verify:scenario -- --all` 必须比较 specs、此表与场景清单的 ID 集合完全相等，并逐项执行；命令按域聚合后逐条断言 evidence 目标在输出中被观测到，缺失、重复、无命令、无证据、证据未观测或失败均返回非零。
- 当前基线：183 个 Requirement，759 个 Scenario（modernize-desktop-ui-and-themes 新增 13 个 Requirement / 41 个 Scenario（AT-R01–AT-R07、DAS-R31、IL-R13–IL-R17）；#222 自动维护索引损坏修复新增 6 个 Requirement / 38 个 Scenario（LD-R19–LD-R22、PLL-R08–PLL-R09）；#168 沉浸式播放器展开后歌词定位新增 1 个 Requirement / 5 个 Scenario；#85 沉浸式播放器显隐与歌词专注过渡新增 1 个 Requirement / 5 个 Scenario；#162 Rust 全量复核新增 9 个 Scenario（LL-R01-S06、LL-R02-S08、LL-R03-S06/S07、LL-R05-S03、LL-R07-S05、LL-R08-S04、LD-R06-S03、DP-R01-S04）；#118 歌曲行歌手/专辑链接新增 1 个 Requirement / 6 个 Scenario，壳层导航目标新增 1 个 Requirement / 4 个 Scenario，播放栏与沉浸式播放器各新增 1 个 Scenario；#152 收藏同步投影新增 1 个 Requirement / 6 个 Scenario；#117 窗口文件投放新增 3 个 Requirement / 23 个 Scenario；0.1.0 归档后含 sync-foundation 6、原生对话框 5、导航计数 8、歌单搜索/定位/导入入口 24、三平台许可证齐全 1、平台播放后端缺失 1、歌单新建焦点 2、macOS 原生应用菜单 9、封面缩略图档位与首访非阻塞 2、播放快照分层下发 16、封面载荷受控与预览回收 9、内嵌封面解码与 MIME 约束 5、封面原件内容真实性校验 8、封面选图预览受控缩略图 5；#192 局域网同步非阻塞化在 `library-durability` 新增 1 个 Requirement / 9 个 Scenario；make-lan-sync-non-blocking 归档补充「退出等待有上限」、LD-14、LD-15 共 3 个 Requirement / 10 个 Scenario；compact-operation-receipts 新增 1 个 Requirement / 4 个 Scenario；#213 持久状态的常驻形态改为原始字节新增 1 个 Requirement / 7 个 Scenario）。`lan-library-sync` 尚未登记 area 前缀，其场景不计入本基线，也不参与 `reconcile-scenarios.mjs` 的三方对账；`object-store-library-sync` 已同步到正式规格 `openspec/specs/object-store-library-sync/spec.md`（10 Requirement / 70 Scenario），尚未登记 area 前缀，其场景不计入本基线，也不参与 `reconcile-scenarios.mjs` 的三方对账，按该 change 的任务 OS-01–OS-10 与 6.1–6.6 验证。见[对象存储同步场景追溯](../openspec/changes/archive/2026-12-26-design-object-store-library-sync/notes/object-store-scenario-traceability.md)。Requirement 计数只用于审计，不再用整行继承代替场景映射。

## appearance-themes

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| AT-R01-S01 | 内置双主题与旧主题升级 | 首次启动使用默认主题 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R01-S01` |
| AT-R01-S02 | 内置双主题与旧主题升级 | 选择方寸律动 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R01-S02` |
| AT-R01-S03 | 内置双主题与旧主题升级 | 旧主题值升级 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R01-S03` |
| AT-R01-S04 | 内置双主题与旧主题升级 | 内置主题不可被覆盖 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R01-S04` |
| AT-R02-S01 | 声明式主题定义必须驱动全部视觉表面 | 切换主题立即生效 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R02-S01` |
| AT-R02-S02 | 声明式主题定义必须驱动全部视觉表面 | 组件共享语义定义 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R02-S02` |
| AT-R02-S03 | 声明式主题定义必须驱动全部视觉表面 | 封面取色失败 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R02-S03` |
| AT-R03-S01 | 沉浸背景风格必须作为独立本机偏好 | 默认背景风格 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R03-S01` |
| AT-R03-S02 | 沉浸背景风格必须作为独立本机偏好 | 切换深邃背景 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R03-S02` |
| AT-R03-S03 | 沉浸背景风格必须作为独立本机偏好 | 重启恢复背景风格 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R03-S03` |
| AT-R04-S01 | 主题选择必须在本机持久化并安全恢复 | 重启恢复方寸律动 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R04-S01` |
| AT-R04-S02 | 主题选择必须在本机持久化并安全恢复 | 未知主题 ID | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R04-S02` |
| AT-R04-S03 | 主题选择必须在本机持久化并安全恢复 | 未来版本外观偏好 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R04-S03` |
| AT-R04-S04 | 主题选择必须在本机持久化并安全恢复 | 音乐库与同步隔离 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R04-S04` |
| AT-R05-S01 | 主题可读性与产品语义必须受保护 | 不同封面下的文字可读性 | 9.1–9.8 | Gate | `pnpm verify:scenario -- AT-R05-S01` |
| AT-R05-S02 | 主题可读性与产品语义必须受保护 | 语义状态跨主题 | 9.1–9.8 | Gate | `pnpm verify:scenario -- AT-R05-S02` |
| AT-R05-S03 | 主题可读性与产品语义必须受保护 | 系统减少动画 | 9.1–9.8 | Gate | `pnpm verify:scenario -- AT-R05-S03` |
| AT-R06-S01 | 主题定制说明必须支持后续声明式扩展 | 查阅主题结构 | 9.1–9.8 | Gate | `pnpm verify:scenario -- AT-R06-S01` |
| AT-R06-S02 | 主题定制说明必须支持后续声明式扩展 | 按文档验证新主题 | 9.1–9.8 | Gate | `pnpm verify:scenario -- AT-R06-S02` |
| AT-R06-S03 | 主题定制说明必须支持后续声明式扩展 | 文档与实现同步 | 9.1–9.8 | Gate | `pnpm verify:scenario -- AT-R06-S03` |
| AT-R07-S01 | 本期主题操作仅限内置选择 | 查看外观设置 | 9.1–9.8 | React | `pnpm verify:scenario -- AT-R07-S01` |
| AT-R07-S02 | 本期主题操作仅限内置选择 | 检查主题相关系统权限 | 9.1–9.8 | Gate | `pnpm verify:scenario -- AT-R07-S02` |
| AT-R07-S03 | 本期主题操作仅限内置选择 | 后续编辑能力入口 | 9.1–9.8 | Gate | `pnpm verify:scenario -- AT-R07-S03` |

## ci-release-pipeline

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| CRP-R01-S01 | API tag 触发发布 | 语义化 tag 触发构建 | 13.9 | Gate | `pnpm verify:scenario -- CRP-R01-S01` |
| CRP-R01-S02 | API tag 触发发布 | 版本不匹配时拒绝发布 | 13.9 | Gate | `pnpm verify:scenario -- CRP-R01-S02` |
| CRP-R01-S03 | API tag 触发发布 | 手动触发 | 13.9 | Gate | `pnpm verify:scenario -- CRP-R01-S03` |
| CRP-R02-S01 | 三平台产物矩阵 | macOS 产物 | 13.9 | Gate | `pnpm verify:scenario -- CRP-R02-S01` |
| CRP-R02-S02 | 三平台产物矩阵 | Windows 产物 | 13.9 | Gate | `pnpm verify:scenario -- CRP-R02-S02` |
| CRP-R02-S03 | 三平台产物矩阵 | Linux 产物 | 13.9 | Gate | `pnpm verify:scenario -- CRP-R02-S03` |
| CRP-R03-S01 | 产物完整性校验 | 校验清单随发布物上传 | 13.9 | Gate | `pnpm verify:scenario -- CRP-R03-S01` |
| CRP-R03-S02 | 产物完整性校验 | 缺失产物导致失败 | 13.9 | Gate | `pnpm verify:scenario -- CRP-R03-S02` |
| CRP-R04-S01 | 第三方许可证随发布物提供 | 许可证说明随包上传 | 13.9 | Gate | `pnpm verify:scenario -- CRP-R04-S01` |
| CRP-R04-S02 | 第三方许可证随发布物提供 | 三平台许可齐全 | 13.9 | Gate | `pnpm verify:scenario -- CRP-R04-S02` |
| CRP-R05-S01 | 发布为 GitHub Release | 资产汇总到 tag 对应 Release | 13.9 | Gate | `pnpm verify:scenario -- CRP-R05-S01` |
| CRP-R05-S02 | 发布为 GitHub Release | 重复触发不产生重复 Release | 13.9 | Gate | `pnpm verify:scenario -- CRP-R05-S02` |

## desktop-app-shell

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| DAS-R01-S01 | 首次启动必须建立本机工作区 | 首次选择有效目录 | 4.1, 7.1, 10.3, 13.2 | Core/React/E2E | `pnpm verify:scenario -- DAS-R01-S01` |
| DAS-R01-S02 | 首次启动必须建立本机工作区 | 取消选择目录 | 4.1, 7.1, 10.3, 13.2 | Core/React/E2E | `pnpm verify:scenario -- DAS-R01-S02` |
| DAS-R01-S03 | 首次启动必须建立本机工作区 | 选择不可用目录 | 4.1, 7.1, 10.3, 13.2 | Core/React/E2E | `pnpm verify:scenario -- DAS-R01-S03` |
| DAS-R01-S04 | 首次启动必须建立本机工作区 | 已有本机配置再次启动 | 4.1, 7.1, 10.3, 13.2 | Core/React/E2E | `pnpm verify:scenario -- DAS-R01-S04` |
| DAS-R02-S01 | 应用框架必须提供稳定的目录入口 | 从侧边导航切换资料库视图 | 10.4, 12.3 | React/E2E | `pnpm verify:scenario -- DAS-R02-S01` |
| DAS-R02-S02 | 应用框架必须提供稳定的目录入口 | 视图或资料库为空 | 10.4, 12.3 | React/E2E | `pnpm verify:scenario -- DAS-R02-S02` |
| DAS-R02-S03 | 应用框架必须提供稳定的目录入口 | 进入多选模式 | 10.4, 12.3 | React/E2E | `pnpm verify:scenario -- DAS-R02-S03` |
| DAS-R02-S04 | 应用框架必须提供稳定的目录入口 | 右键和键盘打开批量菜单 | 4.1, 7.1, 10.3, 13.2 | Core/React/E2E | `pnpm verify:scenario -- DAS-R02-S04` |
| DAS-R02-S05 | 应用框架必须提供稳定的目录入口 | 访问一期明确排除的入口 | 10.4, 12.3 | React/E2E | `pnpm verify:scenario -- DAS-R02-S05` |
| DAS-R02-S06 | 应用框架必须提供稳定的目录入口 | 标题栏条承载设置与导入 | 4.1, 7.1, 10.3, 13.2 | Native/Gate | `pnpm verify:scenario -- DAS-R02-S06` |
| DAS-R02-S07 | 应用框架必须提供稳定的目录入口 | 指针悬停标题栏操作 | 4.1, 7.1, 10.3, 13.2 | Native/Gate | `pnpm verify:scenario -- DAS-R02-S07` |
| DAS-R02-S08 | 应用框架必须提供稳定的目录入口 | 键盘访问标题栏操作 | 4.1, 7.1, 10.3, 13.2 | Core/React/E2E | `pnpm verify:scenario -- DAS-R02-S08` |
| DAS-R02-S09 | 应用框架必须提供稳定的目录入口 | 便于点击标题栏操作 | 4.1, 7.1, 10.3, 13.2 | Native/Gate | `pnpm verify:scenario -- DAS-R02-S09` |
| DAS-R02-S10 | 应用框架必须提供稳定的目录入口 | 保持搜索框外观 | 4.1, 7.1, 10.3, 13.2 | Native/Gate | `pnpm verify:scenario -- DAS-R02-S10` |
| DAS-R02-S11 | 应用框架必须提供稳定的目录入口 | 在同步设置中找到主要控制 | 3.10, 3.14 | React | `pnpm verify:scenario -- DAS-R02-S11` |
| DAS-R02-S12 | 应用框架必须提供稳定的目录入口 | 设置按主题模块浏览 | 3.10 | React | `pnpm verify:scenario -- DAS-R02-S12` |
| DAS-R02-S13 | 应用框架必须提供稳定的目录入口 | 设置显示音乐库完整本地路径 | 3.10 | React | `pnpm verify:scenario -- DAS-R02-S13` |
| DAS-R02-S14 | 应用框架必须提供稳定的目录入口 | 查看当前播放快捷键 | — | React | `pnpm verify:scenario -- DAS-R02-S14` |
| DAS-R02-S15 | 应用框架必须提供稳定的目录入口 | 关于页展示品牌 | — | React | `pnpm verify:scenario -- DAS-R02-S15` |
| DAS-R03-S01 | 标题栏导入入口所有视图可用 | 歌单视图导入可用 | 5.1, 5.2 | React | `pnpm verify:scenario -- DAS-R03-S01` |
| DAS-R03-S02 | 标题栏导入入口所有视图可用 | 歌手/专辑视图导入可用 | 5.1, 5.2 | React | `pnpm verify:scenario -- DAS-R03-S02` |
| DAS-R03-S03 | 标题栏导入入口所有视图可用 | 只读资目录禁用导入 | 5.2 | React | `pnpm verify:scenario -- DAS-R03-S03` |
| DAS-R04-S01 | 主题与本机偏好必须持久化且可回退 | 切换主题 | 7.6, 10.1 | Desktop/React | `pnpm verify:scenario -- DAS-R04-S01` |
| DAS-R04-S02 | 主题与本机偏好必须持久化且可回退 | 下次启动恢复主题 | 7.6, 10.1 | Desktop/React | `pnpm verify:scenario -- DAS-R04-S02` |
| DAS-R04-S03 | 主题与本机偏好必须持久化且可回退 | 偏好不可保存或值非法 | 7.6, 10.1 | Desktop/React | `pnpm verify:scenario -- DAS-R04-S03` |
| DAS-R04-S04 | 主题与本机偏好必须持久化且可回退 | 刘海播放器偏好按平台与硬件呈现 | 10.1 | React | `pnpm verify:scenario -- DAS-R04-S04` |
| DAS-R04-S05 | 主题与本机偏好必须持久化且可回退 | 刘海偏好与不可用状态互不覆盖 | 10.1 | React | `pnpm verify:scenario -- DAS-R04-S05` |
| DAS-R05-S01 | 主窗口关闭行为必须符合用户选择并保留播放状态 | 选择退出应用 | 7.6, 9.6, 13.5 | Desktop/Native | `pnpm verify:scenario -- DAS-R05-S01` |
| DAS-R05-S02 | 主窗口关闭行为必须符合用户选择并保留播放状态 | 选择后台运行 | 7.6, 9.6, 13.5 | Desktop/Native | `pnpm verify:scenario -- DAS-R05-S02` |
| DAS-R05-S03 | 主窗口关闭行为必须符合用户选择并保留播放状态 | 关闭期间存在未完成初始化 | 7.6, 9.6, 13.5 | Desktop/Native | `pnpm verify:scenario -- DAS-R05-S03` |
| DAS-R06-S01 | 系统托盘与菜单栏入口必须提供一致的后台控制 | 从平台入口显示主窗口 | 9.3, 13.5 | Desktop/Native | `pnpm verify:scenario -- DAS-R06-S01` |
| DAS-R06-S02 | 系统托盘与菜单栏入口必须提供一致的后台控制 | 从平台入口控制播放 | 9.3, 13.5 | Desktop/Native | `pnpm verify:scenario -- DAS-R06-S02` |
| DAS-R06-S03 | 系统托盘与菜单栏入口必须提供一致的后台控制 | 托盘或菜单栏初始化失败 | 9.3, 13.5 | Desktop/Native | `pnpm verify:scenario -- DAS-R06-S03` |
| DAS-R07-S01 | 应用必须保证单实例与文件打开唤醒 | 重复启动应用 | 7.1, 9.1, 9.2 | Desktop/Native | `pnpm verify:scenario -- DAS-R07-S01` |
| DAS-R07-S02 | 应用必须保证单实例与文件打开唤醒 | 系统文件关联触发打开 | 7.1, 9.1, 9.2 | Desktop/Native | `pnpm verify:scenario -- DAS-R07-S02` |
| DAS-R07-S03 | 应用必须保证单实例与文件打开唤醒 | 首实例尚未就绪 | 7.1, 9.1, 9.2 | Desktop/Native | `pnpm verify:scenario -- DAS-R07-S03` |
| DAS-R07-S04 | 应用必须保证单实例与文件打开唤醒 | 前端监听器晚于文件打开请求就绪 | — | Gate | `pnpm verify:scenario -- DAS-R07-S04` |
| DAS-R07-S05 | 应用必须保证单实例与文件打开唤醒 | 运行中收到文件打开请求 | — | Gate | `pnpm verify:scenario -- DAS-R07-S05` |
| DAS-R07-S06 | 应用必须保证单实例与文件打开唤醒 | 伴随窗口不构成第二个实例 | — | Desktop | `pnpm verify:scenario -- DAS-R07-S06` |
| DAS-R08-S01 | 窄屏布局与浮层关闭必须可预测 | 打开和关闭窄屏侧边栏 | 10.4, 12.1, 12.3 | React/E2E | `pnpm verify:scenario -- DAS-R08-S01` |
| DAS-R08-S02 | 窄屏布局与浮层关闭必须可预测 | 窗口从宽屏变为窄屏 | 10.4, 12.1, 12.3 | React/E2E | `pnpm verify:scenario -- DAS-R08-S02` |
| DAS-R08-S03 | 窄屏布局与浮层关闭必须可预测 | 浮层点击外部 | 10.4, 12.1, 12.3 | React/E2E | `pnpm verify:scenario -- DAS-R08-S03` |
| DAS-R08-S04 | 窄屏布局与浮层关闭必须可预测 | 再次点击播放队列触发控件 | 10.4, 12.1, 12.3 | React | `pnpm verify:scenario -- DAS-R08-S04` |
| DAS-R08-S05 | 窄屏布局与浮层关闭必须可预测 | 触发控件状态与可访问名称 | 10.4, 12.1, 12.3 | React | `pnpm verify:scenario -- DAS-R08-S05` |
| DAS-R08-S06 | 窄屏布局与浮层关闭必须可预测 | 再次点击触发控件不触发外部动作 | 10.4, 12.1, 12.3 | React | `pnpm verify:scenario -- DAS-R08-S06` |
| DAS-R08-S07 | 窄屏布局与浮层关闭必须可预测 | 仍可点击真正外部区域关闭 | 10.4, 12.1, 12.3 | React | `pnpm verify:scenario -- DAS-R08-S07` |
| DAS-R08-S08 | 窄屏布局与浮层关闭必须可预测 | 音效入口与队列互斥 | 10.4, 12.1, 12.3 | React | `pnpm verify:scenario -- DAS-R08-S08` |
| DAS-R08-S09 | 窄屏布局与浮层关闭必须可预测 | 音效标签尺寸一致 | 10.4, 12.1, 12.3 | React | `pnpm verify:scenario -- DAS-R08-S09` |
| DAS-R09-S01 | 键盘焦点与 Escape 行为必须可访问 | 键盘遍历应用壳 | 11.8, 12.1, 12.2 | React/E2E | `pnpm verify:scenario -- DAS-R09-S01` |
| DAS-R09-S02 | 键盘焦点与 Escape 行为必须可访问 | Escape 关闭最上层浮层 | 11.8, 12.1, 12.2 | React/E2E | `pnpm verify:scenario -- DAS-R09-S02` |
| DAS-R09-S03 | 键盘焦点与 Escape 行为必须可访问 | 使用辅助技术 | 11.8, 12.1, 12.2 | React/E2E | `pnpm verify:scenario -- DAS-R09-S03` |
| DAS-R09-S04 | 键盘焦点与 Escape 行为必须可访问 | 触发控件内部化不影响键盘路径 | 11.8, 12.1, 12.2 | React | `pnpm verify:scenario -- DAS-R09-S04` |
| DAS-R09-S05 | 键盘焦点与 Escape 行为必须可访问 | 音效 Tab 离开 | 11.8, 12.1, 12.2 | React | `pnpm verify:scenario -- DAS-R09-S05` |
| DAS-R09-S06 | 键盘焦点与 Escape 行为必须可访问 | 音效内模态对话框 | 11.8, 12.1, 12.2 | React | `pnpm verify:scenario -- DAS-R09-S06` |
| DAS-R09-S07 | 键盘焦点与 Escape 行为必须可访问 | 外部点击关闭音效保留焦点 | 11.8, 12.1, 12.2 | React | `pnpm verify:scenario -- DAS-R09-S07` |
| DAS-R10-S01 | 三平台壳行为必须可验证且不依赖网络 | 离线启动 | 1.5, 7.7, 9.8, 13.5, 13.7, 13.8 | Security/Native | `pnpm verify:scenario -- DAS-R10-S01` |
| DAS-R10-S02 | 三平台壳行为必须可验证且不依赖网络 | 跨平台验证 | 1.5, 7.7, 9.8, 13.5, 13.7, 13.8 | Security/Native | `pnpm verify:scenario -- DAS-R10-S02` |
| DAS-R11-S01 | 目录与导入文件选择必须由系统原生对话框提供 | 从欢迎界面打开原生目录选择器 | wire 1.1–1.8 | Desktop/Shell | `pnpm verify:scenario -- DAS-R11-S01` |
| DAS-R11-S02 | 目录与导入文件选择必须由系统原生对话框提供 | 取消原生目录选择 | wire 1.4 | Desktop/Shell | `pnpm verify:scenario -- DAS-R11-S02` |
| DAS-R11-S03 | 目录与导入文件选择必须由系统原生对话框提供 | WebView 不接触文件系统路径 | wire 1.7, 3.1 | Desktop/Shell | `pnpm verify:scenario -- DAS-R11-S03` |
| DAS-R12-S01 | 欢迎/初始化界面必须占满工作区 | 未配置时显示完整初始化页 | wire 2.1–2.2 | React | `pnpm verify:scenario -- DAS-R12-S01` |
| DAS-R12-S02 | 欢迎/初始化界面必须占满工作区 | 资料库不可用时显示完整状态页 | wire 2.1–2.2 | React | `pnpm verify:scenario -- DAS-R12-S02` |
| DAS-R13-S01 | 后台播放生命周期完整性 | 关闭窗口后继续后台播放 | — | Gate | `pnpm verify:scenario -- DAS-R13-S01` |
| DAS-R13-S02 | 后台播放生命周期完整性 | 从后台入口退出 | — | Gate | `pnpm verify:scenario -- DAS-R13-S02` |
| DAS-R14-S01 | Echo 应用名称一致性 | 可见应用身份一致 | — | Gate | `pnpm verify:scenario -- DAS-R14-S01` |
| DAS-R15-S01 | macOS 菜单栏传输控制与应用身份 | 从常驻菜单栏控制传输 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R15-S01` |
| DAS-R15-S02 | macOS 菜单栏传输控制与应用身份 | 紧凑控件按点击位置隔离动作 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R15-S02` |
| DAS-R15-S03 | macOS 菜单栏传输控制与应用身份 | 状态栏控制视觉验收 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R15-S03` |
| DAS-R15-S04 | macOS 菜单栏传输控制与应用身份 | Echo 图标打开单例窗口 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R15-S04` |
| DAS-R15-S05 | macOS 菜单栏传输控制与应用身份 | 重复点击不创建多个窗口 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R15-S05` |
| DAS-R15-S06 | macOS 菜单栏传输控制与应用身份 | 打包后的身份显示 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R15-S06` |
| DAS-R16-S01 | 应用禁用 WebView 默认右键菜单 | 在应用工作区右键 | 4.1, 7.1, 10.3, 13.2 | Native/Gate | `pnpm verify:scenario -- DAS-R16-S01` |
| DAS-R17-S01 | Background close exits macOS native fullscreen before hiding the main window | Close the main window from native fullscreen | — | Native/Gate | `pnpm verify:scenario -- DAS-R17-S01` |
| DAS-R17-S02 | Background close exits macOS native fullscreen before hiding the main window | Reopen after closing from native fullscreen | — | Native/Gate | `pnpm verify:scenario -- DAS-R17-S02` |
| DAS-R17-S03 | Background close exits macOS native fullscreen before hiding the main window | Background close while windowed | — | Native/Gate | `pnpm verify:scenario -- DAS-R17-S03` |
| DAS-R18-S01 | macOS 原生应用菜单与状态项右键菜单 | 中文菜单替换默认英文菜单 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R18-S01` |
| DAS-R18-S02 | macOS 原生应用菜单与状态项右键菜单 | 从菜单导入音乐文件 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R18-S02` |
| DAS-R18-S03 | macOS 原生应用菜单与状态项右键菜单 | 从菜单选择资料库目录与重新扫描 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R18-S03` |
| DAS-R18-S04 | macOS 原生应用菜单与状态项右键菜单 | 菜单播放控制三处一致 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R18-S04` |
| DAS-R18-S05 | macOS 原生应用菜单与状态项右键菜单 | 菜单播放模式勾选态一致 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R18-S05` |
| DAS-R18-S06 | macOS 原生应用菜单与状态项右键菜单 | 菜单视图切换与搜索聚焦 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R18-S06` |
| DAS-R18-S07 | macOS 原生应用菜单与状态项右键菜单 | 菜单退出保存播放会话 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R18-S07` |
| DAS-R18-S08 | macOS 原生应用菜单与状态项右键菜单 | 状态项右键菜单补齐 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R18-S08` |
| DAS-R18-S09 | macOS 原生应用菜单与状态项右键菜单 | 菜单动作映射可验证且不影响其他平台 | — | Rust | `pnpm verify:scenario -- DAS-R18-S09` |
| DAS-R19-S01 | Windows 无边框窗口与自绘窗口控件 | Windows 无原生标题栏且内容从顶边开始 | — | Desktop/Native | `pnpm verify:scenario -- DAS-R19-S01` |
| DAS-R19-S02 | Windows 无边框窗口与自绘窗口控件 | 自绘窗口控件三键可用且图标随状态切换 | — | React | `pnpm verify:scenario -- DAS-R19-S02` |
| DAS-R19-S03 | Windows 无边框窗口与自绘窗口控件 | 双击拖拽区最大化与还原 | — | Rust | `pnpm verify:scenario -- DAS-R19-S03` |
| DAS-R19-S04 | Windows 无边框窗口与自绘窗口控件 | 非 Windows 不渲染自绘控件 | — | React | `pnpm verify:scenario -- DAS-R19-S04` |
| DAS-R19-S05 | Windows 无边框窗口与自绘窗口控件 | 窗口命令权限最小且配置不漂移 | — | Rust | `pnpm verify:scenario -- DAS-R19-S05` |
| DAS-R20-S01 | 封面资产协议必须按显示档位提供受控图像 | 列表类视图请求 128px 档 | issue-111 | React/Core | `pnpm verify:scenario -- DAS-R20-S01` |
| DAS-R20-S02 | 封面资产协议必须按显示档位提供受控图像 | 歌单封面预览请求 512px 档 | issue-111 | React | `pnpm verify:scenario -- DAS-R20-S02` |
| DAS-R20-S03 | 封面资产协议必须按显示档位提供受控图像 | 沉浸式播放器显式请求原图 | issue-111 | React/Rust | `pnpm verify:scenario -- DAS-R20-S03` |
| DAS-R20-S04 | 封面资产协议必须按显示档位提供受控图像 | 缺省或未知档位安全回落 | issue-111 | Rust | `pnpm verify:scenario -- DAS-R20-S04` |
| DAS-R20-S05 | 封面资产协议必须按显示档位提供受控图像 | 档位不得绕过 key 校验 | issue-111 | Rust | `pnpm verify:scenario -- DAS-R20-S05` |
| DAS-R20-S06 | 封面资产协议必须按显示档位提供受控图像 | 封面响应可长期缓存 | issue-111 | Rust | `pnpm verify:scenario -- DAS-R20-S06` |
| DAS-R20-S07 | 封面资产协议必须按显示档位提供受控图像 | 缩略图失败不产生半成品 | issue-111 | Core | `pnpm verify:scenario -- DAS-R20-S07` |
| DAS-R20-S08 | 封面资产协议必须按显示档位提供受控图像 | 旧缓存条目按需补齐 | issue-111 | Core | `pnpm verify:scenario -- DAS-R20-S08` |
| DAS-R21-S01 | 首访缩略图生成不得阻塞 WebView 主线程 | 首访缩略图不占用主线程 | issue-111 | Desktop/Native | `pnpm verify:scenario -- DAS-R21-S01` |
| DAS-R21-S02 | 首访缩略图生成不得阻塞 WebView 主线程 | 同一封面的并发首访只生成一次 | issue-111 | Core | `pnpm verify:scenario -- DAS-R21-S02` |
| DAS-R21-S03 | 首访缩略图生成不得阻塞 WebView 主线程 | 生成失败不阻塞后续请求 | issue-111 | Core | `pnpm verify:scenario -- DAS-R21-S03` |
| DAS-R22-S01 | 封面字节必须以受控载荷传递 | 选封面载荷不摊平字节 | issue-113 | React | `pnpm verify:scenario -- DAS-R22-S01` |
| DAS-R22-S02 | 封面字节必须以受控载荷传递 | 解码后字节与所选图片一致 | issue-113 | Rust | `pnpm verify:scenario -- DAS-R22-S02` |
| DAS-R22-S03 | 封面字节必须以受控载荷传递 | 歌单与艺人封面使用同一编码 | issue-113 | Rust | `pnpm verify:scenario -- DAS-R22-S03` |
| DAS-R22-S04 | 封面字节必须以受控载荷传递 | 超过上限的封面被拒绝 | issue-113 | React | `pnpm verify:scenario -- DAS-R22-S04` |
| DAS-R22-S05 | 封面字节必须以受控载荷传递 | 不受支持的封面类型被拒绝 | issue-113 | Core | `pnpm verify:scenario -- DAS-R22-S05` |
| DAS-R22-S06 | 封面字节必须以受控载荷传递 | 载荷损坏时不覆盖已保存封面 | issue-113 | Rust | `pnpm verify:scenario -- DAS-R22-S06` |
| DAS-R23-S01 | 封面预览的临时资源必须被回收 | 重新选图释放旧预览资源 | issue-113 | React | `pnpm verify:scenario -- DAS-R23-S01` |
| DAS-R23-S02 | 封面预览的临时资源必须被回收 | 关闭对话框释放预览资源 | issue-113 | React | `pnpm verify:scenario -- DAS-R23-S02` |
| DAS-R23-S03 | 封面预览的临时资源必须被回收 | 预览展示用户所选封面 | issue-113 | React | `pnpm verify:scenario -- DAS-R23-S03` |
| DAS-R24-S01 | 封面缩略图必须解码已声明的图片格式 | WebP 内嵌封面生成列表缩略图 | issue-134 | Core | `pnpm verify:scenario -- DAS-R24-S01` |
| DAS-R24-S02 | 封面缩略图必须解码已声明的图片格式 | WebP 内嵌封面生成详情缩略图 | issue-134 | Core | `pnpm verify:scenario -- DAS-R24-S02` |
| DAS-R25-S01 | 封面选图预览必须使用受控尺寸的缩略图 | 大像素图片预览只解码受控尺寸缩略图 | issue-133 | Rust | `pnpm verify:scenario -- DAS-R25-S01` |
| DAS-R25-S02 | 封面选图预览必须使用受控尺寸的缩略图 | 预览生成不写磁盘 | issue-133 | Rust | `pnpm verify:scenario -- DAS-R25-S02` |
| DAS-R25-S03 | 封面选图预览必须使用受控尺寸的缩略图 | 超出像素分配上限的图片被拒绝 | issue-133 | Rust | `pnpm verify:scenario -- DAS-R25-S03` |
| DAS-R25-S04 | 封面选图预览必须使用受控尺寸的缩略图 | 缩略图生成失败可恢复 | issue-133 | React | `pnpm verify:scenario -- DAS-R25-S04` |
| DAS-R25-S05 | 封面选图预览必须使用受控尺寸的缩略图 | 小图不被放大 | issue-133 | Rust | `pnpm verify:scenario -- DAS-R25-S05` |

| DAS-R26-S01 | 窗口级文件投放必须提供进入与离开反馈 | 拖入受支持音频出现反馈 | issue-117 | React | `pnpm verify:scenario DAS-R26-S01` |
| DAS-R26-S02 | 窗口级文件投放必须提供进入与离开反馈 | 拖离或取消后反馈消失 | issue-117 | React | `pnpm verify:scenario DAS-R26-S02` |
| DAS-R26-S03 | 窗口级文件投放必须提供进入与离开反馈 | 反馈层不遮挡窗口控件与拖拽条 | issue-117 | React | `pnpm verify:scenario DAS-R26-S03` |
| DAS-R26-S04 | 窗口级文件投放必须提供进入与离开反馈 | 沉浸模式与既有浮层下投放 | issue-117 | React | `pnpm verify:scenario DAS-R26-S04` |
| DAS-R26-S05 | 窗口级文件投放必须提供进入与离开反馈 | 减少动画设置下保留状态变化 | issue-117 | React | `pnpm verify:scenario DAS-R26-S05` |
| DAS-R27-S01 | 松手投放必须立即播放且只接受受支持的单个音频文件 | 单文件松手即播 | issue-117 | Desktop/React | `pnpm verify:scenario DAS-R27-S01` |
| DAS-R27-S02 | 松手投放必须立即播放且只接受受支持的单个音频文件 | 与双击打开同语义 | issue-117 | Desktop/React | `pnpm verify:scenario DAS-R27-S02` |
| DAS-R27-S03 | 松手投放必须立即播放且只接受受支持的单个音频文件 | 非音频文件可读拒绝 | issue-117 | Desktop | `pnpm verify:scenario DAS-R27-S03` |
| DAS-R27-S04 | 松手投放必须立即播放且只接受受支持的单个音频文件 | 文件夹可读拒绝 | issue-117 | Desktop | `pnpm verify:scenario DAS-R27-S04` |
| DAS-R27-S05 | 松手投放必须立即播放且只接受受支持的单个音频文件 | 混合投放部分拒绝 | issue-117 | Desktop | `pnpm verify:scenario DAS-R27-S05` |
| DAS-R27-S06 | 松手投放必须立即播放且只接受受支持的单个音频文件 | 不扩权限面 | issue-117 | Gate | `pnpm verify:scenario DAS-R27-S06` |
| DAS-R27-S07 | 松手投放必须立即播放且只接受受支持的单个音频文件 | 资料库只读或不可用时仍可播 | issue-117 | Desktop/Gate | `pnpm verify:scenario DAS-R27-S07` |
| DAS-R28-S01 | 投放路径与到达时机必须与文件打开通道一致 | 特殊字符文件名不被二次解码 | issue-117 | React | `pnpm verify:scenario DAS-R28-S01` |
| DAS-R28-S02 | 投放路径与到达时机必须与文件打开通道一致 | 监听器未就绪时到达的投放 | issue-117 | Desktop | `pnpm verify:scenario DAS-R28-S02` |
| DAS-R28-S03 | 投放路径与到达时机必须与文件打开通道一致 | 三平台行为一致 | issue-117 | Desktop/Gate | `pnpm verify:scenario DAS-R28-S03` |
| DAS-R29-S01 | 一次性聚合导航目标与来源记录 | 侧边栏切换清除未消费目标 | issue-118 | React | `pnpm verify:scenario DAS-R29-S01` |
| DAS-R29-S02 | 一次性聚合导航目标与来源记录 | 目标只消费一次 | issue-118 | React | `pnpm verify:scenario DAS-R29-S02` |
| DAS-R29-S03 | 一次性聚合导航目标与来源记录 | 直接进入目录不产生来源记录 | issue-118 | React | `pnpm verify:scenario DAS-R29-S03` |
| DAS-R29-S04 | 一次性聚合导航目标与来源记录 | 来源记录支持返回 | issue-118 | React | `pnpm verify:scenario DAS-R29-S04` |
| DAS-R30-S01 | 桌面界面文字选中 | 普通组件和可编辑或可复制内容分别处理 | issue-197 | React | `pnpm verify:scenario -- DAS-R30-S01` |

## desktop-playback

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| DP-R01-S01 | 桌面音频播放 | 播放资料库歌曲 | 8.1–8.4, 8.12 | Desktop/Native | `pnpm verify:scenario -- DP-R01-S01` |
| DP-R01-S02 | 桌面音频播放 | 文件不可用 | 8.1–8.4, 8.12 | Desktop/Native | `pnpm verify:scenario -- DP-R01-S02` |
| DP-R01-S03 | 桌面音频播放 | 平台播放后端缺失 | 9.7 | Gate | `pnpm verify:scenario -- DP-R01-S03` |
| DP-R01-S04 | 桌面音频播放 | 系统刚启动时的播放会话初始化 | issue-162 | Desktop | `node scripts/verify/run-scenario.mjs DP-R01-S04` |
| DP-R02-S01 | 播放队列 | 从曲库开始播放 | 8.5, 8.6, 11.2 | Desktop/React | `pnpm verify:scenario -- DP-R02-S01` |
| DP-R02-S02 | 播放队列 | 视图播放重建队列数量 | — | Gate | `pnpm verify:scenario -- DP-R02-S02` |
| DP-R02-S03 | 播放队列 | 当前项始终置顶 | 8.5, 8.6, 11.2 | Desktop/React | `pnpm verify:scenario -- DP-R02-S03` |
| DP-R02-S04 | 播放队列 | 加入队列 | 8.5, 8.6, 11.2 | Desktop/React | `pnpm verify:scenario -- DP-R02-S04` |
| DP-R02-S05 | 播放队列 | 下一首播放 | — | Gate | `pnpm verify:scenario -- DP-R02-S05` |
| DP-R02-S06 | 播放队列 | 连续下一首播放 | — | Gate | `pnpm verify:scenario -- DP-R02-S06` |
| DP-R02-S07 | 播放队列 | 下一首播放同一首去重 | 8.5, 8.6, 11.2 | Desktop/React | `pnpm verify:scenario -- DP-R02-S07` |
| DP-R02-S08 | 播放队列 | 提升不重复展开普通待播 | — | Gate | `pnpm verify:scenario -- DP-R02-S08` |
| DP-R02-S09 | 播放队列 | 优先区物理连续 | — | Gate | `pnpm verify:scenario -- DP-R02-S09` |
| DP-R02-S10 | 播放队列 | 优先区重复副本清理 | — | Gate | `pnpm verify:scenario -- DP-R02-S10` |
| DP-R02-S11 | 播放队列 | 去重判据不覆盖普通入队 | — | Gate | `pnpm verify:scenario -- DP-R02-S11` |
| DP-R02-S12 | 播放队列 | 优先区消费 | — | Gate | `pnpm verify:scenario -- DP-R02-S12` |
| DP-R02-S13 | 播放队列 | 清空队列 | — | Gate | `pnpm verify:scenario -- DP-R02-S13` |
| DP-R02-S14 | 播放队列 | 会话恢复的优先区 | — | Gate | `pnpm verify:scenario -- DP-R02-S14` |
| DP-R02-S15 | 播放队列 | 随机模式从点中的歌曲开始 | — | Gate | `pnpm verify:scenario -- DP-R02-S15` |
| DP-R03-S01 | 播放队列面板展示 | 队列显示歌曲信息 | — | Gate | `pnpm verify:scenario -- DP-R03-S01` |
| DP-R03-S02 | 播放队列面板展示 | 队列超过八首 | — | Gate | `pnpm verify:scenario -- DP-R03-S02` |
| DP-R03-S03 | 播放队列面板展示 | 队列不超过八首 | — | Gate | `pnpm verify:scenario -- DP-R03-S03` |
| DP-R03-S04 | 播放队列面板展示 | 沉浸模式尺寸一致 | — | Gate | `pnpm verify:scenario -- DP-R03-S04` |
| DP-R03-S05 | 播放队列面板展示 | 面板按可视行渲染 | 6.4, 6.5 | React | `pnpm verify:scenario -- DP-R03-S05` |
| DP-R03-S06 | 播放队列面板展示 | 滚动可达全部条目 | 6.4, 6.5 | React | `pnpm verify:scenario -- DP-R03-S06` |
| DP-R03-S07 | 播放队列面板展示 | 队列变化后可见窗口不空白 | — | React | `pnpm verify:scenario -- DP-R03-S07` |
| DP-R04-S01 | 播放模式与传输控制 | 基础传输控制 | 8.6, 8.8, 11.1 | Desktop/React | `pnpm verify:scenario -- DP-R04-S01` |
| DP-R04-S02 | 播放模式与传输控制 | 列表循环导航 | — | Gate | `pnpm verify:scenario -- DP-R04-S02` |
| DP-R04-S03 | 播放模式与传输控制 | 随机播放导航 | — | Gate | `pnpm verify:scenario -- DP-R04-S03` |
| DP-R04-S04 | 播放模式与传输控制 | 单曲循环的自然结束与手动下一首 | — | Gate | `pnpm verify:scenario -- DP-R04-S04` |
| DP-R04-S05 | 播放模式与传输控制 | 切换播放模式 | 8.6, 8.8, 11.1 | Desktop/React | `pnpm verify:scenario -- DP-R04-S05` |
| DP-R04-S06 | 播放模式与传输控制 | 定位和音量 | 8.6, 8.8, 11.1 | Desktop/React | `pnpm verify:scenario -- DP-R04-S06` |
| DP-R05-S01 | 播放错误处理 | 单曲加载失败 | 8.7, 11.2 | Desktop/React | `pnpm verify:scenario -- DP-R05-S01` |
| DP-R05-S02 | 播放错误处理 | 单曲循环中的加载失败 | 8.7, 11.2 | Desktop/React | `pnpm verify:scenario -- DP-R05-S02` |
| DP-R05-S03 | 播放错误处理 | 资料库不可用期间播放 | 8.7, 11.2 | Desktop/React | `pnpm verify:scenario -- DP-R05-S03` |
| DP-R06-S01 | 加载尝试必须重置进度事实 | 被拒绝的加载不残留上次时长 | — | Gate | `pnpm verify:scenario -- DP-R06-S01` |
| DP-R06-S02 | 加载尝试必须重置进度事实 | 库内歌曲解析失败同样清空 | — | Gate | `pnpm verify:scenario -- DP-R06-S02` |
| DP-R06-S03 | 加载尝试必须重置进度事实 | 进入 Loading 时不携带旧进度 | — | Gate | `pnpm verify:scenario -- DP-R06-S03` |
| DP-R06-S04 | 加载尝试必须重置进度事实 | 加载成功后的进度仍连续 | — | Gate | `pnpm verify:scenario -- DP-R06-S04` |
| DP-R07-S01 | 临时播放项边界 | 打开资料库外文件 | 9.2, 11.7 | Desktop/Native | `pnpm verify:scenario -- DP-R07-S01` |
| DP-R07-S02 | 临时播放项边界 | 临时项执行持久化操作 | 9.2, 11.7 | Desktop/Native | `pnpm verify:scenario -- DP-R07-S02` |
| DP-R07-S03 | 临时播放项边界 | 临时项导入后转换为库内歌曲 | 8.1–8.4, 8.12 | Desktop/Native | `pnpm verify:scenario -- DP-R07-S03` |
| DP-R07-S04 | 临时播放项边界 | 临时项导入失败不改变播放身份 | 8.1–8.4, 8.12 | Desktop/Native | `pnpm verify:scenario -- DP-R07-S04` |
| DP-R07-S05 | 临时播放项边界 | 一次打开或投放多个文件按序成一条队列 | issue-117 | Desktop | `pnpm verify:scenario DP-R07-S05` |
| DP-R07-S06 | 临时播放项边界 | 库内与库外混合保持输入顺序 | issue-117 | Desktop | `pnpm verify:scenario DP-R07-S06` |
| DP-R07-S07 | 临时播放项边界 | 多文件打开替换当前队列与随机轮 | issue-117 | Desktop | `pnpm verify:scenario DP-R07-S07` |
| DP-R07-S08 | 临时播放项边界 | 系统打开多个文件同样不再丢失 | issue-117 | Desktop/React | `pnpm verify:scenario DP-R07-S08` |
| DP-R08-S01 | 播放统计 | 达到播放阈值 | 3.9, 8.10 | Core/Desktop | `pnpm verify:scenario -- DP-R08-S01` |
| DP-R08-S02 | 播放统计 | 未达到阈值或 seek 作弊 | 3.9, 8.10 | Core/Desktop | `pnpm verify:scenario -- DP-R08-S02` |
| DP-R09-S01 | 会话恢复 | 正常恢复 | 7.6, 8.9 | Desktop | `pnpm verify:scenario -- DP-R09-S01` |
| DP-R09-S02 | 会话恢复 | 部分歌曲不可用 | 7.6, 8.9 | Desktop | `pnpm verify:scenario -- DP-R09-S02` |
| DP-R09-S03 | 会话恢复 | 文件关联覆盖普通恢复 | — | Gate | `pnpm verify:scenario -- DP-R09-S03` |
| DP-R10-S01 | 媒体键与快捷键 | 使用媒体键 | 9.4, 11.8 | Desktop/React/Native | `pnpm verify:scenario -- DP-R10-S01` |
| DP-R10-S02 | 媒体键与快捷键 | 使用应用快捷键 | 9.4, 11.8 | Desktop/React/Native | `pnpm verify:scenario -- DP-R10-S02` |
| DP-R11-S01 | 后台与托盘控制 | 关闭窗口退出 | 9.3, 9.6 | Desktop/Native | `pnpm verify:scenario -- DP-R11-S01` |
| DP-R11-S02 | 后台与托盘控制 | 关闭窗口后台运行 | 9.3, 9.6 | Desktop/Native | `pnpm verify:scenario -- DP-R11-S02` |
| DP-R11-S03 | 后台与托盘控制 | 托盘控制 | — | Gate | `pnpm verify:scenario -- DP-R11-S03` |
| DP-R12-S01 | 三天播放历史与回退 | 列表循环上一首 | — | Gate | `pnpm verify:scenario -- DP-R12-S01` |
| DP-R12-S02 | 三天播放历史与回退 | 三天内回退 | — | Gate | `pnpm verify:scenario -- DP-R12-S02` |
| DP-R12-S03 | 三天播放历史与回退 | 历史跨重启 | — | Gate | `pnpm verify:scenario -- DP-R12-S03` |
| DP-R12-S04 | 三天播放历史与回退 | 过期或失效历史 | — | Gate | `pnpm verify:scenario -- DP-R12-S04` |
| DP-R12-S05 | 三天播放历史与回退 | 删除回滚保留历史 | — | Gate | `pnpm verify:scenario -- DP-R12-S05` |
| DP-R13-S01 | 非沉浸播放模式视觉语义 | 非沉浸模式切换为随机播放 | — | Gate | `pnpm verify:scenario -- DP-R13-S01` |
| DP-R13-S02 | 非沉浸播放模式视觉语义 | 主题切换期间保持随机模式 | — | Gate | `pnpm verify:scenario -- DP-R13-S02` |
| DP-R14-S01 | 播放位置的本机会话持久化 | 退出后恢复播放位置 | — | Gate | `pnpm verify:scenario -- DP-R14-S01` |
| DP-R14-S02 | 播放位置的本机会话持久化 | 持久化位置超出有效范围 | — | Gate | `pnpm verify:scenario -- DP-R14-S02` |
| DP-R15-S01 | 播放上下文的解析归属与顺序语义 | 从超过单页上限的资料库视图开始播放 | — | Core | `pnpm verify:scenario -- DP-R15-S01` |
| DP-R15-S02 | 播放上下文的解析归属与顺序语义 | 从"最近"视图开始播放 | — | Gate | `pnpm verify:scenario -- DP-R15-S02` |
| DP-R15-S03 | 播放上下文的解析归属与顺序语义 | 从歌单开始播放 | — | Core | `pnpm verify:scenario -- DP-R15-S03` |
| DP-R15-S04 | 播放上下文的解析归属与顺序语义 | 选中项已不在上下文中 | — | Core | `pnpm verify:scenario -- DP-R15-S04` |
| DP-R16-S01 | 无有效当前歌曲时选择初始待播放项 | 重新打开已有资料库 | — | Gate | `pnpm verify:scenario -- DP-R16-S01` |
| DP-R16-S02 | 无有效当前歌曲时选择初始待播放项 | 上次播放歌曲被外部删除 | — | Gate | `pnpm verify:scenario -- DP-R16-S02` |
| DP-R16-S03 | 无有效当前歌曲时选择初始待播放项 | 资料库为空 | — | Gate | `pnpm verify:scenario -- DP-R16-S03` |
| DP-R16-S04 | 无有效当前歌曲时选择初始待播放项 | 有效播放会话优先恢复 | — | Gate | `pnpm verify:scenario -- DP-R16-S04` |
| DP-R17-S01 | 初始待播放项不得改变播放设置 | 兜底选择保持用户播放设置 | — | Gate | `pnpm verify:scenario -- DP-R17-S01` |
| DP-R18-S01 | 播放进度视觉同步 | 播放期间进度同步 | 11.8 | React | `pnpm verify:scenario -- DP-R18-S01` |
| DP-R18-S02 | 播放进度视觉同步 | 暂停、恢复与 seek | 11.8 | React | `pnpm verify:scenario -- DP-R18-S02` |
| DP-R19-S01 | 播放快照与队列投影的分层下发 | 位置流只承载传输状态 | 4.1, 4.2, 4.7 | Desktop/Native | `pnpm verify:scenario -- DP-R19-S01` |
| DP-R19-S02 | 播放快照与队列投影的分层下发 | 队列修订号变化时整份下发队列投影 | 4.2, 4.3, 4.7 | Desktop/Native | `pnpm verify:scenario -- DP-R19-S02` |
| DP-R19-S03 | 播放快照与队列投影的分层下发 | 队列修订号未变化时不重复下发 | 4.2, 4.3, 4.7 | Desktop/Native | `pnpm verify:scenario -- DP-R19-S03` |
| DP-R19-S04 | 播放快照与队列投影的分层下发 | 位置推进不触发队列投影 | 4.2, 4.7 | Desktop/Native | `pnpm verify:scenario -- DP-R19-S04` |
| DP-R20-S01 | 队列修订号的单调性 | 队列内容变化推进修订号 | 2.2, 2.5 | Desktop/Native | `pnpm verify:scenario -- DP-R20-S01` |
| DP-R20-S02 | 队列修订号的单调性 | 切歌推进修订号 | 2.2, 2.5 | Desktop/Native | `pnpm verify:scenario -- DP-R20-S02` |
| DP-R20-S03 | 队列修订号的单调性 | 模式与失败集合变化推进修订号 | 2.4 | Desktop/Native | `pnpm verify:scenario -- DP-R20-S03` |
| DP-R20-S04 | 队列修订号的单调性 | 队列整体替换不使修订号归零 | 2.3 | Desktop/Native | `pnpm verify:scenario -- DP-R20-S04` |
| DP-R20-S05 | 队列修订号的单调性 | 播放位置推进不推进修订号 | 2.2, 2.5 | Desktop/Native | `pnpm verify:scenario -- DP-R20-S05` |
| DP-R21-S01 | 队列投影的构造复杂度上界 | 大队列的投影构造保持在预算内 | 3.1, 3.2 | Desktop/Native | `pnpm verify:scenario -- DP-R21-S01` |
| DP-R21-S02 | 队列投影的构造复杂度上界 | 投影顺序与内容不变 | 3.1, 3.3 | Desktop/Native | `pnpm verify:scenario -- DP-R21-S02` |
| DP-R22-S01 | 队列投影的初始同步与漂移恢复 | 前端就绪后获得完整队列 | 4.6, 6.2 | React | `pnpm verify:scenario -- DP-R22-S01` |
| DP-R22-S02 | 队列投影的初始同步与漂移恢复 | 过期修订号被忽略 | 6.1, 6.2 | React | `pnpm verify:scenario -- DP-R22-S02` |
| DP-R22-S03 | 队列投影的初始同步与漂移恢复 | 同步与事件先后到达不产生回退 | 6.2 | React | `pnpm verify:scenario -- DP-R22-S03` |
| DP-R23-S01 | 桌面播放中的定位过渡 | 正在播放时定位 | issue-102 | Desktop/Native | `pnpm verify:scenario -- DP-R23-S01` |
| DP-R23-S02 | 桌面播放中的定位过渡 | 过渡中再次定位 | issue-102 | Desktop/Native | `pnpm verify:scenario -- DP-R23-S02` |
| DP-R23-S03 | 桌面播放中的定位过渡 | 暂停或静音时定位 | issue-102 | Desktop/Native | `pnpm verify:scenario -- DP-R23-S03` |
| DP-R23-S04 | 桌面播放中的定位过渡 | 过渡中改变播放意图或音量 | issue-102 | Desktop/Native | `pnpm verify:scenario -- DP-R23-S04` |
| DP-R23-S05 | 桌面播放中的定位过渡 | 定位或保护失败 | issue-102 | Desktop/Native | `pnpm verify:scenario -- DP-R23-S05` |

## immersive-lyrics

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| IL-R01-S01 | 常驻播放栏必须始终提供当前播放与基础控制 | 开始播放歌曲 | 10.4, 11.1 | React/E2E | `pnpm verify:scenario -- IL-R01-S01` |
| IL-R01-S02 | 常驻播放栏必须始终提供当前播放与基础控制 | 播放项没有封面 | 10.4, 11.1 | React/E2E | `pnpm verify:scenario -- IL-R01-S02` |
| IL-R01-S03 | 常驻播放栏必须始终提供当前播放与基础控制 | 当前播放结束 | 10.4, 11.1 | React/E2E | `pnpm verify:scenario -- IL-R01-S03` |
| IL-R01-S04 | 常驻播放栏必须始终提供当前播放与基础控制 | 播放栏歌手链接 | issue-118 | React | `pnpm verify:scenario -- IL-R01-S04` |
| IL-R02-S01 | 播放栏的传输控制与播放模式必须可预测 | 切换播放模式 | 8.6, 8.8, 11.1 | Desktop/React | `pnpm verify:scenario -- IL-R02-S01` |
| IL-R02-S02 | 播放栏的传输控制与播放模式必须可预测 | 静音后恢复 | 8.6, 8.8, 11.1 | Desktop/React | `pnpm verify:scenario -- IL-R02-S02` |
| IL-R02-S03 | 播放栏的传输控制与播放模式必须可预测 | 播放器命令失败 | 8.6, 8.8, 11.1 | Desktop/React | `pnpm verify:scenario -- IL-R02-S03` |
| IL-R03-S01 | 沉浸式播放器必须展示封面、元信息并保持基础控制 | 展开沉浸式播放器 | 11.3 | React/E2E | `pnpm verify:scenario -- IL-R03-S01` |
| IL-R03-S02 | 沉浸式播放器必须展示封面、元信息并保持基础控制 | 播放项切换期间保持沉浸模式 | 11.3 | React/E2E | `pnpm verify:scenario -- IL-R03-S02` |
| IL-R03-S03 | 沉浸式播放器必须展示封面、元信息并保持基础控制 | 窄屏沉浸模式 | 11.3 | React/E2E | `pnpm verify:scenario -- IL-R03-S03` |
| IL-R03-S04 | 沉浸式播放器必须展示封面、元信息并保持基础控制 | 沉浸式播放器中的歌手与专辑链接 | issue-118 | React | `pnpm verify:scenario -- IL-R03-S04` |
| IL-R04-S01 | 歌词来源优先级必须可见且一致 | 多个来源同时存在 | 4.5, 11.5 | Core/React | `pnpm verify:scenario -- IL-R04-S01` |
| IL-R04-S02 | 歌词来源优先级必须可见且一致 | 仅有内嵌歌词 | 4.5, 11.5 | Core/React | `pnpm verify:scenario -- IL-R04-S02` |
| IL-R04-S03 | 歌词来源优先级必须可见且一致 | 仅有同名 LRC | 4.5, 11.5 | Core/React | `pnpm verify:scenario -- IL-R04-S03` |
| IL-R04-S04 | 歌词来源优先级必须可见且一致 | 歌词来源读取失败 | 4.5, 11.5 | Core/React | `pnpm verify:scenario -- IL-R04-S04` |
| IL-R05-S01 | 带时间戳歌词必须随播放进度同步 | 正常同步与换行 | 4.5, 11.4 | Core/React | `pnpm verify:scenario -- IL-R05-S01` |
| IL-R05-S02 | 带时间戳歌词必须随播放进度同步 | 点击歌词 seek | 4.5, 11.4 | Core/React | `pnpm verify:scenario -- IL-R05-S02` |
| IL-R05-S03 | 带时间戳歌词必须随播放进度同步 | 时间戳超出歌曲范围或顺序异常 | 4.5, 11.4 | Core/React | `pnpm verify:scenario -- IL-R05-S03` |
| IL-R06-S01 | 无时间戳歌词与无歌词状态必须明确 | 仅有纯文本歌词 | 4.5, 11.5 | Core/React | `pnpm verify:scenario -- IL-R06-S01` |
| IL-R06-S02 | 无时间戳歌词与无歌词状态必须明确 | 没有歌词 | 4.5, 11.5 | Core/React | `pnpm verify:scenario -- IL-R06-S02` |
| IL-R06-S03 | 无时间戳歌词与无歌词状态必须明确 | 切换到无歌词歌曲 | 4.5, 11.5 | Core/React | `pnpm verify:scenario -- IL-R06-S03` |
| IL-R07-S01 | 歌词专注模式必须支持进入、阅读与退出 | 进入歌词专注阅读 | 11.6 | React/E2E | `pnpm verify:scenario -- IL-R07-S01` |
| IL-R07-S02 | 歌词专注模式必须支持进入、阅读与退出 | 专注模式中控制播放 | 11.6 | React/E2E | `pnpm verify:scenario -- IL-R07-S02` |
| IL-R07-S03 | 歌词专注模式必须支持进入、阅读与退出 | 退出专注模式 | 11.6 | React/E2E | `pnpm verify:scenario -- IL-R07-S03` |
| IL-R08-S01 | 歌词滚动、浮层与焦点不得互相遮挡 | 手动滚动歌词 | 11.6, 12.1 | React/E2E | `pnpm verify:scenario -- IL-R08-S01` |
| IL-R08-S02 | 歌词滚动、浮层与焦点不得互相遮挡 | 恢复跟随当前行 | 11.6, 12.1 | React/E2E | `pnpm verify:scenario -- IL-R08-S02` |
| IL-R08-S03 | 歌词滚动、浮层与焦点不得互相遮挡 | 播放队列浮层覆盖 | 11.6, 12.1 | React/E2E | `pnpm verify:scenario -- IL-R08-S03` |
| IL-R09-S01 | 沉浸式歌词体验必须适配减少动画与三平台 | 减少动画偏好 | 11.3, 12.3, 12.4 | React | `pnpm verify:scenario -- IL-R09-S01` |
| IL-R09-S02 | 沉浸式歌词体验必须适配减少动画与三平台 | 跨平台离线歌词播放 | 11.3, 12.3, 12.4, 13.5 | React/Native | `pnpm verify:scenario -- IL-R09-S02` |
| IL-R09-S03 | 沉浸式歌词体验必须适配减少动画与三平台 | 暂停时停止旋转 | 11.3, 12.4 | React/CSS | `pnpm verify:scenario -- IL-R09-S03` |
| IL-R10-S01 | 沉浸式歌词起点必须随歌曲信息块几何持续对齐 | 切歌后歌词起点重新对齐 | fix-lyrics-start-offset-remeasure 1.1, 2.1 | React/E2E | `pnpm verify:scenario -- IL-R10-S01` |
| IL-R10-S02 | 沉浸式歌词起点必须随歌曲信息块几何持续对齐 | 信息块高度事后变化时重算偏移 | fix-lyrics-start-offset-remeasure 1.1, 2.1 | React/E2E | `pnpm verify:scenario -- IL-R10-S02` |
| IL-R10-S03 | 沉浸式歌词起点必须随歌曲信息块几何持续对齐 | 窗口缩放后重算偏移 | fix-lyrics-start-offset-remeasure 1.1, 2.1 | React/E2E | `pnpm verify:scenario -- IL-R10-S03` |
| IL-R10-S04 | 沉浸式歌词起点必须随歌曲信息块几何持续对齐 | 旧偏移尚未重新布局时重算偏移 | fix-lyrics-offset-stale-measurement 1.1, 1.3 | React/E2E | `pnpm verify:scenario -- IL-R10-S04` |
| IL-R11-S01 | 沉浸式播放器显隐与歌词专注切换必须连续且可降级 | 展开时从当前播放区连续入场 | issue-85 | React/E2E | `pnpm verify:scenario -- IL-R11-S01` |
| IL-R11-S02 | 沉浸式播放器显隐与歌词专注切换必须连续且可降级 | 收起时延迟卸载并恢复触发点 | issue-85 | React/E2E | `pnpm verify:scenario -- IL-R11-S02` |
| IL-R11-S03 | 沉浸式播放器显隐与歌词专注切换必须连续且可降级 | 歌词专注阅读连续切换 | issue-85 | React/E2E | `pnpm verify:scenario -- IL-R11-S03` |
| IL-R11-S04 | 沉浸式播放器显隐与歌词专注切换必须连续且可降级 | 减少动画下即时显隐 | issue-85 | React/E2E | `pnpm verify:scenario -- IL-R11-S04` |
| IL-R11-S05 | 沉浸式播放器显隐与歌词专注切换必须连续且可降级 | 过渡中切歌或反向操作 | issue-85 | React/E2E | `pnpm verify:scenario -- IL-R11-S05` |
| IL-R12-S01 | 沉浸式播放器展开后的歌词定位必须基于稳定几何 | 宽屏展开后定位当前行 | issue-168 | React/E2E | `pnpm verify:scenario -- IL-R12-S01` |
| IL-R12-S02 | 沉浸式播放器展开后的歌词定位必须基于稳定几何 | 暂停状态下展开同样定位 | issue-168 | React/E2E | `pnpm verify:scenario -- IL-R12-S02` |
| IL-R12-S03 | 沉浸式播放器展开后的歌词定位必须基于稳定几何 | 入场期间歌词到达 | issue-168 | React/E2E | `pnpm verify:scenario -- IL-R12-S03` |
| IL-R12-S04 | 沉浸式播放器展开后的歌词定位必须基于稳定几何 | 切歌、重新展开与退出专注后重新对齐 | issue-168 | React/E2E | `pnpm verify:scenario -- IL-R12-S04` |
| IL-R12-S05 | 沉浸式播放器展开后的歌词定位必须基于稳定几何 | 减少动画下立即定位 | issue-168 | React/E2E | `pnpm verify:scenario -- IL-R12-S05` |

## library-durability

> 登记 area 前缀 `LD`（change `enforce-library-first-durability`）。主规格目录
> `openspec/specs/library-durability/` 已建立并同步 delta，本段参与
> `reconcile-scenarios.mjs` 的三方计数；`LD-*` 场景与
> scenario-commands 登记由该 change 任务 10.3 落地。

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| LD-R01-S01 | 本地音乐库权威提交 | 本地写入失败 | 3.1, 3.2 | Core | `pnpm verify:scenario -- LD-R01-S01` |
| LD-R01-S02 | 本地音乐库权威提交 | 目录已提交而投影失败 | 4.2a, 6.1 | Core | `pnpm verify:scenario -- LD-R01-S02` |
| LD-R01-S03 | 本地音乐库权威提交 | SQLite 投影滞后时连续本地编辑 | 13.1, 13.2 | Core | `pnpm verify:scenario -- LD-R01-S03` |
| LD-R01-S04 | 本地音乐库权威提交 | 收藏写入返回后立即回读已是新值 | issue-152 | Core | `pnpm verify:scenario -- LD-R01-S04` |
| LD-R01-S05 | 本地音乐库权威提交 | 收藏的投影失败仍报告为已保存待投影 | issue-152 | Core | `pnpm verify:scenario -- LD-R01-S05` |
| LD-R01-S06 | 本地音乐库权威提交 | 收藏写入只追平增量投影 | issue-152 | Core | `pnpm verify:scenario -- LD-R01-S06` |
| LD-R02-S01 | 多对象提交与中断恢复 | 级联删除写到一半崩溃 | 3.3, 6.4 | Core | `pnpm verify:scenario -- LD-R02-S01` |
| LD-R02-S02 | 多对象提交与中断恢复 | 丢失 SQLite 后重放 | 4.3 | Core | `pnpm verify:scenario -- LD-R02-S02` |
| LD-R02-S03 | 多对象提交与中断恢复 | 提交结果不确定 | 3.2, 3.3 | Core | `pnpm verify:scenario -- LD-R02-S03` |
| LD-R02-S04 | 多对象提交与中断恢复 | 较旧操作延迟重放 | 2.1, 3.3 | Core | `pnpm verify:scenario -- LD-R02-S04` |
| LD-R02-S05 | 多对象提交与中断恢复 | 本地提交后对象文件材料化失败 | 3.3, 5.3 | Core | `pnpm verify:scenario -- LD-R02-S05` |
| LD-R03-S01 | 全新环境离线重建 | 本地与同步来源混合恢复 | 4.1, 4.3 | Core | `pnpm verify:scenario -- LD-R03-S01` |
| LD-R03-S02 | 全新环境离线重建 | 部分媒体缺失 | 4.3, 7.6 | Core | `pnpm verify:scenario -- LD-R03-S02` |
| LD-R04-S01 | 支持格式的只读兼容 | 读取旧格式记录 | 1.2, 2.3 | Core | `pnpm verify:scenario -- LD-R04-S01` |
| LD-R04-S02 | 支持格式的只读兼容 | 旧记录含无法解释的关系 | 1.2, 4.5 | Core | `pnpm verify:scenario -- LD-R04-S02` |
| LD-R05-S01 | 运行期间不得自动改写身份 | 运行期间发现身份冲突 | 2.4, 7.2 | Core | `pnpm verify:scenario -- LD-R05-S01` |
| LD-R06-S01 | 不完整资料不得被静默破坏 | 新协议投影遇到悬空关系 | 4.5 | Core | `pnpm verify:scenario -- LD-R06-S01` |
| LD-R06-S02 | 不完整资料不得被静默破坏 | 控制面含损坏记录 | 4.3, 4.4 | Core | `pnpm verify:scenario -- LD-R06-S02` |
| LD-R06-S03 | 不完整资料不得被静默破坏 | 恢复读取既有投影失败 | issue-162 | Core | `node scripts/verify/run-scenario.mjs LD-R06-S03` |
| LD-R07-S01 | 已确认基线与待确认资料分别恢复 | 离线改歌单后重装 | 7.7 | Core | `pnpm verify:scenario -- LD-R07-S01` |
| LD-R07-S02 | 已确认基线与待确认资料分别恢复 | 主机账本不可验证 | 7.3, 7.7 | Core | `pnpm verify:scenario -- LD-R07-S02` |
| LD-R07-S03 | 已确认基线与待确认资料分别恢复 | ACK 丢失后重装并重新配对 | 7.6, 7.7 | Core | `pnpm verify:scenario -- LD-R07-S03` |
| LD-R08-S01 | 资源原件与实际位置可恢复 | 歌单封面脱离应用缓存恢复 | 6.2, 9.3 | Core | `pnpm verify:scenario -- LD-R08-S01` |
| LD-R08-S02 | 资源原件与实际位置可恢复 | 同步媒体使用不可变版本路径 | 7.4 | Core | `pnpm verify:scenario -- LD-R08-S02` |
| LD-R09-S01 | 格式读取兼容与一致备份边界 | 支持的旧格式保持只读兼容 | 1.2, 1.4, 3.6 | Core | `pnpm verify:scenario -- LD-R09-S01` |
| LD-R09-S02 | 格式读取兼容与一致备份边界 | 旧程序打开新协议目录 | 1.4, 3.6 | Core | `pnpm verify:scenario -- LD-R09-S02` |
| LD-R09-S03 | 格式读取兼容与一致备份边界 | 只保留 media | 3.6, 8.3 | Core | `pnpm verify:scenario -- LD-R09-S03` |
| LD-R10-S01 | 分层与交付契约 | 可执行验证 | 10.3, 10.5 | Gate | `pnpm verify:scenario -- LD-R10-S01` |
| LD-R11-S01 | 音乐库恢复状态排除单机同步状态 | 单机启动存在旧同步投影 | 7.9 | Core | `pnpm verify:scenario -- LD-R11-S01` |
| LD-R12-S01 | 自定义封面原件写入前必须确认内容真实性 | 伪图片在保存阶段被拒绝 | issue-132 | Core | `pnpm verify:scenario -- LD-R12-S01` |
| LD-R12-S02 | 自定义封面原件写入前必须确认内容真实性 | 声明类型与实际格式不一致被拒绝 | issue-132 | Core | `pnpm verify:scenario -- LD-R12-S02` |
| LD-R12-S03 | 自定义封面原件写入前必须确认内容真实性 | 容器头损坏被拒绝 | issue-132 | Core | `pnpm verify:scenario -- LD-R12-S03` |
| LD-R12-S04 | 自定义封面原件写入前必须确认内容真实性 | 三种合法格式均可保存并展示 | issue-132 | Core | `pnpm verify:scenario -- LD-R12-S04` |
| LD-R12-S05 | 自定义封面原件写入前必须确认内容真实性 | 歌单与艺人封面共用同一校验 | issue-132 | Core | `pnpm verify:scenario -- LD-R12-S05` |
| LD-R12-S06 | 自定义封面原件写入前必须确认内容真实性 | 校验只读取容器头 | issue-132 | Core | `pnpm verify:scenario -- LD-R12-S06` |
| LD-R12-S07 | 自定义封面原件写入前必须确认内容真实性 | 既有体积与白名单语义不变 | issue-132 | Core | `pnpm verify:scenario -- LD-R12-S07` |
| LD-R12-S08 | 自定义封面原件写入前必须确认内容真实性 | 既有无效原件与历史缓存-only 封面的兼容 | issue-132 | Core | `pnpm verify:scenario -- LD-R12-S08` |
| LD-R13-S01 | 恢复与投影代价按增量计 | 读取恢复状态不校验物化字节 | 3.2, 3.3 | Core/Desktop | `pnpm verify:scenario -- LD-R13-S01` |
| LD-R13-S02 | 恢复与投影代价按增量计 | 同步周期不触发严格恢复 | 4.1, 4.2 | Desktop | `pnpm verify:scenario -- LD-R13-S02` |
| LD-R13-S03 | 恢复与投影代价按增量计 | 播放计数上报不触发严格恢复 | 8.1, 8.2 | Desktop | `pnpm verify:scenario -- LD-R13-S03` |
| LD-R13-S04 | 恢复与投影代价按增量计 | 主机确认不触发严格恢复 | 10.1, 10.3 | Core | `pnpm verify:scenario -- LD-R13-S04` |
| LD-R13-S05 | 恢复与投影代价按增量计 | 严格恢复仍由启动与显式恢复承担 | 10.3, 12.4 | Core/Desktop | `pnpm verify:scenario -- LD-R13-S05` |
| LD-R13-S06 | 恢复与投影代价按增量计 | 只读查询不改变资料库状态 | 3.3 | Desktop | `pnpm verify:scenario -- LD-R13-S06` |
| LD-R13-S07 | 恢复与投影代价按增量计 | 重放缓存命中时不重读快照分片 | 12.3, 12.4, 12.5 | Core | `pnpm verify:scenario -- LD-R13-S07` |
| LD-R13-S08 | 恢复与投影代价按增量计 | 复用的重放结果与完整重读等价 | 12.2, 12.6 | Core | `pnpm verify:scenario -- LD-R13-S08` |
| LD-R13-S09 | 恢复与投影代价按增量计 | 只读重放不因缓存获得写能力 | 12.3, 12.4 | Core | `pnpm verify:scenario -- LD-R13-S09` |
| LD-R14-S01 | 退出等待有上限 | 已准入操作及时释放 | 14.1–14.2 | Core/Desktop | `pnpm verify:scenario -- LD-R14-S01` |
| LD-R14-S02 | 退出等待有上限 | 已准入操作未在上限内释放 | 14.1–14.2 | Core/Desktop | `pnpm verify:scenario -- LD-R14-S02` |
| LD-R14-S03 | 退出等待有上限 | 切换资料库沿用同一顺序 | 14.3 | Desktop | `pnpm verify:scenario -- LD-R14-S03` |
| LD-R14-S04 | 退出等待有上限 | 资料库切换等待超时 | 14.3 | Core | `pnpm verify:scenario -- LD-R14-S04` |
| LD-R14-S05 | 退出等待有上限 | 准入关闭后的后台重试 | 14.6 | Desktop | `pnpm verify:scenario -- LD-R14-S05` |
| LD-R15-S01 | LD-14 物化与检查点发布的成本随增量而非全库 | 每批一次材料化发布 | 16.2 | Core | `pnpm verify:scenario -- LD-R15-S01` |
| LD-R15-S02 | LD-14 物化与检查点发布的成本随增量而非全库 | 压缩不再造成长空转 | 18.2 | Core | `pnpm verify:scenario -- LD-R15-S02` |
| LD-R15-S03 | LD-14 物化与检查点发布的成本随增量而非全库 | 恢复语义不变 | 16.2 | Core | `pnpm verify:scenario -- LD-R15-S03` |
| LD-R15-S04 | LD-14 物化与检查点发布的成本随增量而非全库 | 提交前的容量预检不整库克隆 | 3.3, 3.6 | Core | `pnpm verify:scenario -- LD-R15-S04` |
| LD-R15-S05 | LD-14 物化与检查点发布的成本随增量而非全库 | 容量预检的限额判定不变 | 3.5 | Core | `pnpm verify:scenario -- LD-R15-S05` |
| LD-R16-S01 | LD-15 在线日志回收保留可信恢复证据 | 常规恢复发现已回收前缀 | 24.5 | Core | `pnpm verify:scenario -- LD-R16-S01` |
| LD-R16-S02 | LD-15 在线日志回收保留可信恢复证据 | SQLite 丢失或显式可信重建 | 24.5 | Core | `pnpm verify:scenario -- LD-R16-S02` |
| LD-R17-S01 | 可逆的操作回执压缩 | 只读预览与历史压缩 | compact 1.1–2.3 | Core | `pnpm verify:scenario -- LD-R17-S01` |
| LD-R17-S02 | 可逆的操作回执压缩 | 中断与损坏 | compact 1.1–2.3 | Core | `pnpm verify:scenario -- LD-R17-S02` |
| LD-R17-S03 | 可逆的操作回执压缩 | 恢复 v3 | compact 1.2–2.3 | Core | `pnpm verify:scenario -- LD-R17-S03` |
| LD-R17-S04 | 可逆的操作回执压缩 | 离线优化已有压缩回执 | compact 1.3–2.3 | Core | `pnpm verify:scenario -- LD-R17-S04` |
| LD-R18-S01 | 持久状态的常驻形态不得是解析后的 JSON 树 | 既有检查点的摘要不变 | 2.7 | Core | `pnpm verify:scenario -- LD-R18-S01` |
| LD-R18-S02 | 持久状态的常驻形态不得是解析后的 JSON 树 | 提交的载荷字节不变 | 2.7 | Core | `pnpm verify:scenario -- LD-R18-S02` |
| LD-R18-S03 | 持久状态的常驻形态不得是解析后的 JSON 树 | 常驻占用与序列化字节同量级 | 2.8 | Core | `pnpm verify:scenario -- LD-R18-S03` |
| LD-R18-S04 | 持久状态的常驻形态不得是解析后的 JSON 树 | 需要结构时按需解析 | 2.4, 2.8 | Core | `pnpm verify:scenario -- LD-R18-S04` |
| LD-R18-S05 | 持久状态的常驻形态不得是解析后的 JSON 树 | 非法载荷可诊断失败 | 2.2, 2.8 | Core | `pnpm verify:scenario -- LD-R18-S05` |
| LD-R19-S01 | LD-16 自动维护写入的目录权威提交与索引一致性 | 维护移除经目录提交同步删除磁盘文件与索引项 | 3.1, 3.2 | Core | `pnpm verify:scenario -- LD-R19-S01` |
| LD-R19-S02 | LD-16 自动维护写入的目录权威提交与索引一致性 | 维护不得绕过目录提交直接删除或改写被索引文件 | 5.2, 5.6 | Core | `pnpm verify:scenario -- LD-R19-S02` |
| LD-R19-S03 | LD-16 自动维护写入的目录权威提交与索引一致性 | 提交标记发布前中断保留原文件与原索引 | 3.4 | Core | `pnpm verify:scenario -- LD-R19-S03` |
| LD-R19-S04 | LD-16 自动维护写入的目录权威提交与索引一致性 | 提交标记后索引发布前中断由重放收敛到同一结果 | 3.4 | Core | `pnpm verify:scenario -- LD-R19-S04` |
| LD-R19-S05 | LD-16 自动维护写入的目录权威提交与索引一致性 | 磁盘或索引摘要偏离期望时拒绝移除并保留原件 | 3.2 | Core | `pnpm verify:scenario -- LD-R19-S05` |
| LD-R19-S06 | LD-16 自动维护写入的目录权威提交与索引一致性 | 索引或磁盘单侧存在且摘要可核对的目标可安全收敛 | 3.1, 3.2 | Core | `pnpm verify:scenario -- LD-R19-S06` |
| LD-R19-S07 | LD-16 自动维护写入的目录权威提交与索引一致性 | 目录已提交而投影失败保留操作身份并可重试 | 4.1, 4.2 | Core | `pnpm verify:scenario -- LD-R19-S07` |
| LD-R19-S08 | LD-16 自动维护写入的目录权威提交与索引一致性 | 冲突或非法的移除声明在发布前被拒绝 | 2.1, 2.2 | Core | `pnpm verify:scenario -- LD-R19-S08` |
| LD-R19-S09 | LD-16 自动维护写入的目录权威提交与索引一致性 | 维护提交与投影的分层与交付验收契约 | 2.2, 5.6, 7.7 | Core | `pnpm verify:scenario -- LD-R19-S09` |
| LD-R20-S01 | LD-17 墓碑与被压制记录的覆盖快照一致性 | 墓碑不被后续非墓碑记录覆盖 | 3.3, 4.2 | Core | `pnpm verify:scenario -- LD-R20-S01` |
| LD-R20-S02 | LD-17 墓碑与被压制记录的覆盖快照一致性 | 墓碑保留时退休被压制记录文件不影响墓碑 | 3.3, 5.5, 6.4 | Core | `pnpm verify:scenario -- LD-R20-S02` |
| LD-R20-S03 | LD-17 墓碑与被压制记录的覆盖快照一致性 | 满足保留期与设备确认的墓碑经提交退休 | 5.5, 6.4 | Core | `pnpm verify:scenario -- LD-R20-S03` |
| LD-R20-S04 | LD-17 墓碑与被压制记录的覆盖快照一致性 | 同步证据不足或未确认的墓碑保持保留 | 5.2 | Core | `pnpm verify:scenario -- LD-R20-S04` |
| LD-R20-S05 | LD-17 墓碑与被压制记录的覆盖快照一致性 | 墓碑字节在计划后变化时拒绝删除并报告 | 5.5 | Core | `pnpm verify:scenario -- LD-R20-S05` |
| LD-R20-S06 | LD-17 墓碑与被压制记录的覆盖快照一致性 | 墓碑退休在增量追赶与覆盖压缩后结果一致 | 4.2, 5.5 | Core | `pnpm verify:scenario -- LD-R20-S06` |
| LD-R21-S01 | LD-18 Pending 与处置成对回收且不破坏历史分配证据 | 默认关闭自动清理时仅诊断不删除 | 5.2, 5.5 | Core | `pnpm verify:scenario -- LD-R21-S01` |
| LD-R21-S02 | LD-18 Pending 与处置成对回收且不破坏历史分配证据 | 已终态且有独立凭证的配对记录在同一提交成对移除 | 5.5 | Core | `pnpm verify:scenario -- LD-R21-S02` |
| LD-R21-S03 | LD-18 Pending 与处置成对回收且不破坏历史分配证据 | 单侧缺失或非终态处置不成对删除 | 5.2 | Core | `pnpm verify:scenario -- LD-R21-S03` |
| LD-R21-S04 | LD-18 Pending 与处置成对回收且不破坏历史分配证据 | 无类型键或旧证据命名空间的记录不自动回收 | 5.2 | Core | `pnpm verify:scenario -- LD-R21-S04` |
| LD-R21-S05 | LD-18 Pending 与处置成对回收且不破坏历史分配证据 | 回收年龄按冻结时刻而非文件修改时间判定 | 5.2 | Core | `pnpm verify:scenario -- LD-R21-S05` |
| LD-R21-S06 | LD-18 Pending 与处置成对回收且不破坏历史分配证据 | 成对提交失败或崩溃时不遗留持久半对状态 | 5.4, 5.5 | Core | `pnpm verify:scenario -- LD-R21-S06` |
| LD-R22-S01 | LD-19 Checkpoint 分片孤儿回收复用双根引用图单一实现 | 被任一持久根引用的分片不被回收 | 6.3 | Core | `pnpm verify:scenario -- LD-R22-S01` |
| LD-R22-S02 | LD-19 Checkpoint 分片孤儿回收复用双根引用图单一实现 | 无引用且内容摘要匹配的分片被回收并如实计数 | 6.1, 6.3 | Core | `pnpm verify:scenario -- LD-R22-S02` |
| LD-R22-S03 | LD-19 Checkpoint 分片孤儿回收复用双根引用图单一实现 | 未引用分片损坏或存在未知证据时全部保留并报错 | 6.3 | Core | `pnpm verify:scenario -- LD-R22-S03` |
| LD-R22-S04 | LD-19 Checkpoint 分片孤儿回收复用双根引用图单一实现 | 孤儿分片回收在排他写边界内对缺失根保守处理 | 6.3 | Core | `pnpm verify:scenario -- LD-R22-S04` |
| LD-R22-S05 | LD-19 Checkpoint 分片孤儿回收复用双根引用图单一实现 | 重复实现与无消费者导出按规范清理完毕 | 5.2, 7.1–7.3 | Core | `pnpm verify:scenario -- LD-R22-S05` |
| LD-R22-S06 | LD-19 Checkpoint 分片孤儿回收复用双根引用图单一实现 | 遗留配置字段不驱动独立的孤儿删除规则 | 5.1, 6.3 | Core | `pnpm verify:scenario -- LD-R22-S06` |

## library-experience

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| LE-R01-S01 | 资料库视图 | 切换全部歌曲 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R01-S01` |
| LE-R01-S02 | 资料库视图 | 切换最近添加 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R01-S02` |
| LE-R01-S03 | 资料库视图 | 切换喜欢的音乐 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R01-S03` |
| LE-R01-S04 | 资料库视图 | 切换歌手或专辑目录 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R01-S04` |
| LE-R01-S05 | 资料库视图 | 切换视图清空搜索 | fix-view-switch-search-carryover 2.2 | React | `pnpm verify:scenario -- LE-R01-S05` |
| LE-R01-S06 | 资料库视图 | 切换歌手或专辑目录清空搜索 | fix-view-switch-search-carryover 2.3 | React | `pnpm verify:scenario -- LE-R01-S06` |
| LE-R02-S01 | 资料库搜索 | 搜索多个字段 | 3.6, 3.7, 6.2, 10.5 | Core/React/Perf | `pnpm verify:scenario -- LE-R02-S01` |
| LE-R02-S02 | 资料库搜索 | 搜索聚合目录 | 3.6, 3.7, 6.2, 10.5 | Core/React/Perf | `pnpm verify:scenario -- LE-R02-S02` |
| LE-R02-S03 | 资料库搜索 | 搜索词为空 | 3.6, 3.7, 6.2, 10.5 | Core/React/Perf | `pnpm verify:scenario -- LE-R02-S03` |
| LE-R02-S04 | 资料库搜索 | 搜索无结果 | 3.6, 3.7, 6.2, 10.5 | Core/React/Perf | `pnpm verify:scenario -- LE-R02-S04` |
| LE-R02-S05 | 资料库搜索 | 切换活动资料库后查询 | — | Gate | `pnpm verify:scenario -- LE-R02-S05` |
| LE-R03-S01 | 全部歌曲排序 | 选择排序字段 | 3.8, 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R03-S01` |
| LE-R03-S02 | 全部歌曲排序 | 按专辑排序 | 1.x, 2.x | React | `pnpm verify:scenario -- LE-R03-S02` |
| LE-R03-S03 | 全部歌曲排序 | 既有歌手排序术语 | 2.x | React | `pnpm verify:scenario -- LE-R03-S03` |
| LE-R03-S04 | 全部歌曲排序 | 排序值相同 | 3.8, 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R03-S04` |
| LE-R03-S05 | 全部歌曲排序 | 非全部歌曲视图排序 | 3.8, 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R03-S05` |
| LE-R03-S06 | 全部歌曲排序 | 重启后恢复全部歌曲排序 | 2.x | React | `pnpm verify:scenario -- LE-R03-S06` |
| LE-R04-S01 | 歌曲收藏 | 收藏歌曲 | 6.3, 10.6 | Core/React | `pnpm verify:scenario -- LE-R04-S01` |
| LE-R04-S02 | 歌曲收藏 | 取消收藏 | 6.3, 10.6 | Core/React | `pnpm verify:scenario -- LE-R04-S02` |
| LE-R05-S01 | 收藏事实时间真实性 | 标记喜欢 | 13.9, 13.13 | Core/Native | `pnpm verify:scenario -- LE-R05-S01` |
| LE-R05-S02 | 收藏事实时间真实性 | 取消后再次收藏 | 13.9, 13.13 | Core/Native | `pnpm verify:scenario -- LE-R05-S02` |
| LE-R05-S03 | 收藏事实时间真实性 | 收藏时间按当前时区呈现 | 13.9, 13.13 | Core/Native | `pnpm verify:scenario -- LE-R05-S03` |
| LE-R06-S01 | 歌曲操作与详情 | 打开歌曲操作菜单 | 6.4, 8.11, 10.6, 10.8 | Core/Desktop/React | `pnpm verify:scenario -- LE-R06-S01` |
| LE-R06-S02 | 歌曲操作与详情 | 打开多选操作菜单 | 6.4, 8.11, 10.6, 10.8 | Core/Desktop/React | `pnpm verify:scenario -- LE-R06-S02` |
| LE-R06-S03 | 歌曲操作与详情 | 查看歌曲详情 | 6.4, 8.11, 10.6, 10.8 | Core/Desktop/React | `pnpm verify:scenario -- LE-R06-S03` |
| LE-R06-S04 | 歌曲操作与详情 | 删除当前播放歌曲 | 6.4, 8.11, 10.6, 10.8, 9.5 | Core/Desktop/React | `pnpm verify:scenario -- LE-R06-S04` |
| LE-R06-S05 | 歌曲操作与详情 | 打开本地目录 | 6.4, 8.11, 10.6, 10.8 | Core/Desktop/React | `pnpm verify:scenario -- LE-R06-S05` |
| LE-R06-S06 | 歌曲操作与详情 | 删除歌曲 | 6.4, 8.11, 10.6, 10.8, 5.8, 13.3 | Core/Desktop/React | `pnpm verify:scenario -- LE-R06-S06` |
| LE-R06-S07 | 歌曲操作与详情 | 应用不重启时完成回收站最终化 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R06-S07` |
| LE-R06-S08 | 歌曲操作与详情 | 系统回收站暂时失败后重试 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R06-S08` |
| LE-R06-S09 | 歌曲操作与详情 | 回收站结果无法证明 | 6.4, 8.11, 10.6, 10.8, 5.8, 13.3 | Core/Desktop/React | `pnpm verify:scenario -- LE-R06-S09` |
| LE-R06-S10 | 歌曲操作与详情 | 回收站目标受路径边界保护 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R06-S10` |
| LE-R06-S11 | 歌曲操作与详情 | 再次点击歌曲操作入口 | 6.4, 8.11, 10.6, 10.8 | Desktop/React | `pnpm verify:scenario -- LE-R06-S11` |
| LE-R06-S12 | 歌曲操作与详情 | 多选状态下再次点击行入口 | 6.4, 8.11, 10.6, 10.8 | Desktop/React | `pnpm verify:scenario -- LE-R06-S12` |
| LE-R06-S13 | 歌曲操作与详情 | 右键打开的菜单由指针交互收起 | 6.4, 8.11, 10.6, 10.8 | Desktop/React | `pnpm verify:scenario -- LE-R06-S13` |
| LE-R07-S01 | 视图内歌曲多选 | 选择和取消选择歌曲 | 4.10, 10.3, 10.7 | Core/React | `pnpm verify:scenario -- LE-R07-S01` |
| LE-R07-S02 | 视图内歌曲多选 | 聚合目录不显示多选 | 4.10, 10.3, 10.7 | Core/React | `pnpm verify:scenario -- LE-R07-S02` |
| LE-R07-S03 | 视图内歌曲多选 | 聚合详情支持全选 | 4.10, 10.3, 10.7 | Core/React | `pnpm verify:scenario -- LE-R07-S03` |
| LE-R07-S04 | 视图内歌曲多选 | 多选模式右键未选中歌曲 | 4.10, 10.3, 10.7 | Core/React | `pnpm verify:scenario -- LE-R07-S04` |
| LE-R07-S05 | 视图内歌曲多选 | 右键已选中歌曲保留选集 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R07-S05` |
| LE-R07-S06 | 视图内歌曲多选 | 全选当前已加载歌曲 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R07-S06` |
| LE-R07-S07 | 视图内歌曲多选 | 跨分页保留选择 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R07-S07` |
| LE-R07-S08 | 视图内歌曲多选 | 查询上下文改变 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R07-S08` |
| LE-R07-S09 | 视图内歌曲多选 | 虚拟列表中的选择 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R07-S09` |
| LE-R08-S01 | 批量歌曲操作与结果反馈 | 批量收藏 | 3.8, 10.6, 12.5 | Core/React/Perf | `pnpm verify:scenario -- LE-R08-S01` |
| LE-R08-S02 | 批量歌曲操作与结果反馈 | 批量加入歌单 | 3.8, 10.6, 12.5 | Core/React/Perf | `pnpm verify:scenario -- LE-R08-S02` |
| LE-R08-S03 | 批量歌曲操作与结果反馈 | 歌单视图批量移除 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R08-S03` |
| LE-R08-S04 | 批量歌曲操作与结果反馈 | 批量播放队列操作 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R08-S04` |
| LE-R08-S05 | 批量歌曲操作与结果反馈 | 批量删除并撤回 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R08-S05` |
| LE-R08-S06 | 批量歌曲操作与结果反馈 | 批量删除遇到不可删除项 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R08-S06` |
| LE-R08-S07 | 批量歌曲操作与结果反馈 | 只读根目录 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R08-S07` |
| LE-R08-S08 | 批量歌曲操作与结果反馈 | 批量操作失败 | 6.1, 10.5 | Core/React | `pnpm verify:scenario -- LE-R08-S08` |
| LE-R09-S01 | 资料库状态反馈 | 初次加载 | nav 1.1–2.5, 4.1–4.5 | Core/Desktop/React | `pnpm verify:scenario -- LE-R09-S01` |
| LE-R09-S02 | 资料库状态反馈 | 资料库为空 | nav 2.1, 4.2 | Core/React | `pnpm verify:scenario -- LE-R09-S02` |
| LE-R09-S03 | 资料库状态反馈 | 资料库不可用 | nav 2.1–2.3 | Core | `pnpm verify:scenario -- LE-R09-S03` |
| LE-R09-S04 | 资料库状态反馈 | 加载或扫描失败 | nav 1.1, 2.3 | Core | `pnpm verify:scenario -- LE-R09-S04` |
| LE-R10-S01 | 大曲库浏览 | 浏览大量歌曲 | nav 4.2–4.4 | React | `pnpm verify:scenario -- LE-R10-S01` |
| LE-R10-S02 | 大曲库浏览 | 搜索或排序后保持定位 | nav 4.4 | React | `pnpm verify:scenario -- LE-R10-S02` |
| LE-R11-S01 | 资料库视图计数 | 未打开过的视图也显示计数 | nav 1.1–2.5, 4.1–4.5 | Core/Desktop/React | `pnpm verify:scenario -- LE-R11-S01` |
| LE-R11-S02 | 资料库视图计数 | 计数不受分页影响 | nav 2.1, 4.2 | Core/React | `pnpm verify:scenario -- LE-R11-S02` |
| LE-R11-S03 | 资料库视图计数 | 计数与视图定义一致 | nav 2.1–2.3 | Core | `pnpm verify:scenario -- LE-R11-S03` |
| LE-R11-S04 | 资料库视图计数 | 最近添加上限 | nav 1.1, 2.3 | Core | `pnpm verify:scenario -- LE-R11-S04` |
| LE-R12-S01 | 分页歌曲列表显示匹配总数 | 打开未加载完的全部歌曲 | 1.x, 2.x | React | `pnpm verify:scenario -- LE-R12-S01` |
| LE-R12-S02 | 分页歌曲列表显示匹配总数 | 打开未加载完的喜欢的音乐 | 1.x, 2.x | React | `pnpm verify:scenario -- LE-R12-S02` |
| LE-R12-S03 | 分页歌曲列表显示匹配总数 | 搜索结果跨越多个分页 | 1.x | Core | `pnpm verify:scenario -- LE-R12-S03` |
| LE-R12-S04 | 分页歌曲列表显示匹配总数 | 加载后续页 | 1.x, 2.x | React | `pnpm verify:scenario -- LE-R12-S04` |
| LE-R12-S05 | 分页歌曲列表显示匹配总数 | 非分页列表 | 2.x | React | `pnpm verify:scenario -- LE-R12-S05` |
| LE-R13-S01 | 计数失效与刷新 | 在其他视图切换收藏后计数更新 | nav 4.2–4.4 | React | `pnpm verify:scenario -- LE-R13-S01` |
| LE-R13-S02 | 计数失效与刷新 | 导入与删除后计数更新 | nav 4.4 | React | `pnpm verify:scenario -- LE-R13-S02` |
| LE-R13-S03 | 计数失效与刷新 | 播放栏导入后所有已挂载视图刷新 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R13-S03` |
| LE-R13-S04 | 计数失效与刷新 | 刷新期间不显示空白 | nav 4.2–4.3 | React | `pnpm verify:scenario -- LE-R13-S04` |
| LE-R13-S05 | 计数失效与刷新 | 资料库不可用时 | nav 4.2 | React | `pnpm verify:scenario -- LE-R13-S05` |
| LE-R14-S01 | 首次导入后资料库与播放栏显示选中歌曲 | 导入第一首歌曲 | — | Gate | `pnpm verify:scenario -- LE-R14-S01` |
| LE-R14-S02 | 首次导入后资料库与播放栏显示选中歌曲 | 首次导入失败 | — | Gate | `pnpm verify:scenario -- LE-R14-S02` |
| LE-R14-S03 | 首次导入后资料库与播放栏显示选中歌曲 | 已有歌曲时继续导入 | — | Gate | `pnpm verify:scenario -- LE-R14-S03` |
| LE-R15-S01 | 常驻播放栏临时歌曲导入 | 导入进行中保护按钮 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R15-S01` |
| LE-R15-S02 | 常驻播放栏临时歌曲导入 | 导入完成刷新列表和计数 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R15-S02` |
| LE-R15-S03 | 常驻播放栏临时歌曲导入 | 导入未提交 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R15-S03` |
| LE-R16-S01 | 歌曲音质徽标 | 显示 SQ 徽标 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R16-S01` |
| LE-R16-S02 | 歌曲音质徽标 | 显示 HQ 徽标 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R16-S02` |
| LE-R16-S03 | 歌曲音质徽标 | 不显示徽标 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R16-S03` |
| LE-R16-S04 | 歌曲音质徽标 | 同时满足 SQ 与 HQ 条件 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R16-S04` |
| LE-R16-S05 | 歌曲音质徽标 | 徽标不影响行操作 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R16-S05` |
| LE-R16-S06 | 歌曲音质徽标 | 旧歌曲即时生效 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R16-S06` |
| LE-R17-S01 | 歌曲行提供一致的下一首播放与操作菜单入口 | 行内加号下一首播放 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R17-S01` |
| LE-R17-S02 | 歌曲行提供一致的下一首播放与操作菜单入口 | 普通模式右键歌曲行 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R17-S02` |
| LE-R17-S03 | 歌曲行提供一致的下一首播放与操作菜单入口 | 多选模式右键歌曲行 | 6.1, 10.5 | Native/Gate | `pnpm verify:scenario -- LE-R17-S03` |
| LE-R18-S01 | 歌单内搜索 | 在歌单内搜索 | 1.x–3.x | React | `pnpm verify:scenario -- LE-R18-S01` |
| LE-R18-S02 | 歌单内搜索 | 清空歌单搜索 | 1.x–3.x | React | `pnpm verify:scenario -- LE-R18-S02` |
| LE-R18-S03 | 歌单内搜索 | 歌单搜索无结果 | 1.x–3.x | React | `pnpm verify:scenario -- LE-R18-S03` |
| LE-R18-S04 | 歌单内搜索 | 歌单搜索不影响其他歌单 | 1.x–3.x | React | `pnpm verify:scenario -- LE-R18-S04` |
| LE-R18-S05 | 歌单内搜索 | 歌单搜索结果跨页加载 | fix-playlist-search-pagination 1.1–1.3 | React | `pnpm verify:scenario -- LE-R18-S05` |
| LE-R18-S06 | 歌单内搜索 | 歌单搜索到达末页后停止续页 | fix-playlist-search-pagination 1.2, 2.2 | React | `pnpm verify:scenario -- LE-R18-S06` |
| LE-R18-S07 | 歌单内搜索 | 搜索条件变化重置分页 | fix-playlist-search-pagination 1.1 | React | `pnpm verify:scenario -- LE-R18-S07` |
| LE-R18-S08 | 歌单内搜索 | 迟到的旧条件结果不得显示 | fix-playlist-search-pagination 1.1, 2.3 | React | `pnpm verify:scenario -- LE-R18-S08` |
| LE-R18-S09 | 歌单内搜索 | 歌单搜索标题显示完整命中数 | fix-playlist-search-pagination 1.2, 2.1 | React | `pnpm verify:scenario -- LE-R18-S09` |
| LE-R19-S01 | 定位当前播放歌曲 | 定位到正在播放的歌曲 | 4.x | React | `pnpm verify:scenario -- LE-R19-S01` |
| LE-R19-S02 | 定位当前播放歌曲 | 视图无正在播放歌曲 | 4.x | React | `pnpm verify:scenario -- LE-R19-S02` |
| LE-R19-S03 | 定位当前播放歌曲 | 播放歌曲不属于当前视图 | 4.x | React | `pnpm verify:scenario -- LE-R19-S03` |
| LE-R19-S04 | 定位当前播放歌曲 | 定位目标位于列表末尾 | 4.x | React | `pnpm verify:scenario -- LE-R19-S04` |
| LE-R19-S05 | 定位当前播放歌曲 | 最近添加视图定位 | 4.x | Native | `pnpm verify:scenario -- LE-R19-S05` |
| LE-R20-S01 | 歌单选择器加载归属状态 | 归属查询进行中 | 3.3 | React | `pnpm verify:scenario -- LE-R20-S01` |
| LE-R20-S02 | 歌单选择器加载归属状态 | 归属查询失败并继续添加 | 3.3 | React | `pnpm verify:scenario -- LE-R20-S02` |
| LE-R20-S03 | 歌单选择器加载归属状态 | 批量模式说明 | 3.3 | React | `pnpm verify:scenario -- LE-R20-S03` |
| LE-R20-S04 | 歌单选择器加载归属状态 | 无变化不反馈成功 | 3.3 | React | `pnpm verify:scenario -- LE-R20-S04` |
| LE-R21-S01 | 收藏与批量操作以音乐库持久结果为反馈 | 收藏已保存而投影失败 | 6.1, 8.2 | Core | `pnpm verify:scenario -- LE-R21-S01` |
| LE-R21-S02 | 收藏与批量操作以音乐库持久结果为反馈 | 收藏命令低延迟验收 | 13.4, 13.5 | Desktop/Release | `pnpm verify:scenario -- LE-R21-S02` |
| LE-R21-S03 | 收藏与批量操作以音乐库持久结果为反馈 | 收藏未保存 | 6.1, 8.2 | Core | `pnpm verify:scenario -- LE-R21-S03` |
| LE-R21-S04 | 收藏与批量操作以音乐库持久结果为反馈 | 批量收藏部分已保存 | 6.1, 8.2, 13.4 | React | `pnpm verify:scenario -- LE-R21-S04` |
| LE-R21-S05 | 收藏与批量操作以音乐库持久结果为反馈 | 已保存待投影不被当作失败重试 | 4.2a, 6.1 | Core | `pnpm verify:scenario -- LE-R21-S05` |
| LE-R21-S06 | 收藏与批量操作以音乐库持久结果为反馈 | 收藏写入返回后界面已是新值 | issue-152 | React | `pnpm verify:scenario -- LE-R21-S06` |
| LE-R21-S07 | 收藏与批量操作以音乐库持久结果为反馈 | 收藏保存与即时读模型一致 | issue-174 | Desktop | `pnpm verify:scenario -- LE-R21-S07` |
| LE-R22-S01 | 收藏计数不得因重复操作重复累加 | 同一首歌连续两次喜欢只计一次 | issue-152 | React | `pnpm verify:scenario -- LE-R22-S01` |
| LE-R22-S02 | 收藏计数不得因重复操作重复累加 | 取消收藏回退一次增量 | issue-152 | React | `pnpm verify:scenario -- LE-R22-S02` |
| LE-R23-S01 | 歌曲行与歌曲详情中的歌手/专辑链接 | 点击行内歌手链接 | issue-118 | React | `pnpm verify:scenario -- LE-R23-S01` |
| LE-R23-S02 | 歌曲行与歌曲详情中的歌手/专辑链接 | 点击行内专辑链接 | issue-118 | React | `pnpm verify:scenario -- LE-R23-S02` |
| LE-R23-S03 | 歌曲行与歌曲详情中的歌手/专辑链接 | 键盘激活行内链接 | issue-118 | React | `pnpm verify:scenario -- LE-R23-S03` |
| LE-R23-S04 | 歌曲行与歌曲详情中的歌手/专辑链接 | 多选模式下链接仍可导航 | issue-118 | React | `pnpm verify:scenario -- LE-R23-S04` |
| LE-R23-S05 | 歌曲行与歌曲详情中的歌手/专辑链接 | 未知元数据保持纯文本 | issue-118 | React | `pnpm verify:scenario -- LE-R23-S05` |
| LE-R23-S06 | 歌曲行与歌曲详情中的歌手/专辑链接 | 歌曲详情对话框中的链接 | issue-118 | React | `pnpm verify:scenario -- LE-R23-S06` |

## local-library

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| LL-R01-S01 | 单一资料库根目录与本地持久化 | 选择根目录并建立资料库 | 3.1, 4.1, 10.3 | Core/Desktop/E2E | `pnpm verify:scenario -- LL-R01-S01` |
| LL-R01-S02 | 单一资料库根目录与本地持久化 | 安全切换活动根目录 | 3.1, 4.1, 10.3 | Core/Desktop/E2E | `pnpm verify:scenario -- LL-R01-S02` |
| LL-R01-S03 | 单一资料库根目录与本地持久化 | 切换根目录失败 | 3.1, 4.1, 10.3 | Core/Desktop/E2E | `pnpm verify:scenario -- LL-R01-S03` |
| LL-R01-S04 | 单一资料库根目录与本地持久化 | 本机数据库丢失后重新选择同一目录 | 15.2, 15.3 | Core | `pnpm verify:scenario -- LL-R01-S04` |
| LL-R01-S05 | 单一资料库根目录与本地持久化 | 投影滞后时读己之写 | 13.1, 13.2 | Core | `pnpm verify:scenario -- LL-R01-S05` |
| LL-R01-S06 | 单一资料库根目录与本地持久化 | 根目录代际值异常时不崩溃 | issue-162 | Core | `node scripts/verify/run-scenario.mjs LL-R01-S06` |
| LL-R02-S01 | 扫描、监听与手动重扫 | 首次扫描发现支持文件 | 4.7, 4.9, 4.10 | Core/Infrastructure | `pnpm verify:scenario -- LL-R02-S01` |
| LL-R02-S02 | 扫描、监听与手动重扫 | 忽略不支持文件 | 4.7, 4.9, 4.10 | Core/Infrastructure | `pnpm verify:scenario -- LL-R02-S02` |
| LL-R02-S03 | 扫描、监听与手动重扫 | 忽略控制面目录 | — | Gate | `pnpm verify:scenario -- LL-R02-S03` |
| LL-R02-S04 | 扫描、监听与手动重扫 | 不兼容旧资料库布局 | — | Gate | `pnpm verify:scenario -- LL-R02-S04` |
| LL-R02-S05 | 扫描、监听与手动重扫 | 监听外部新增和修改 | 4.7, 4.9, 4.10 | Core/Infrastructure | `pnpm verify:scenario -- LL-R02-S05` |
| LL-R02-S06 | 扫描、监听与手动重扫 | 从设置页手动重新扫描 | 3.1, 4.1, 10.3 | Core/Desktop/E2E | `pnpm verify:scenario -- LL-R02-S06` |
| LL-R02-S07 | 扫描、监听与手动重扫 | 没有活动资料库时不能重扫 | 3.1, 4.1, 10.3 | Core/Desktop/E2E | `pnpm verify:scenario -- LL-R02-S07` |
| LL-R02-S08 | 扫描、监听与手动重扫 | 大小写敏感文件系统上的新增与修改事件 | issue-162 | Core/Infrastructure | `node scripts/verify/run-scenario.mjs LL-R02-S08` |
| LL-R03-S01 | 一期格式与内容解析矩阵 | 解析内嵌数据 | 1.6, 4.3–4.5, 8.12 | Core/Desktop/Native | `pnpm verify:scenario -- LL-R03-S01` |
| LL-R03-S02 | 一期格式与内容解析矩阵 | 解析同名 LRC 侧车 | 1.6, 4.3–4.5, 8.12 | Core/Desktop/Native | `pnpm verify:scenario -- LL-R03-S02` |
| LL-R03-S03 | 一期格式与内容解析矩阵 | 文件损坏或标签异常 | 1.6, 4.3–4.5, 8.12 | Core/Desktop/Native | `pnpm verify:scenario -- LL-R03-S03` |
| LL-R03-S04 | 一期格式与内容解析矩阵 | m4a 内嵌标签解析 | 3.1, 4.1, 10.3 | Core/Desktop/E2E | `pnpm verify:scenario -- LL-R03-S04` |
| LL-R03-S05 | 一期格式与内容解析矩阵 | wav 无标签兜底 | 3.1, 4.1, 10.3 | Core/Desktop/E2E | `pnpm verify:scenario -- LL-R03-S05` |
| LL-R03-S06 | 一期格式与内容解析矩阵 | 深度嵌套容器不使进程崩溃 | issue-162 | Core/Infrastructure | `node scripts/verify/run-scenario.mjs LL-R03-S06` |
| LL-R03-S07 | 一期格式与内容解析矩阵 | 极端时间轴数值不崩溃 | issue-162 | Core/Infrastructure | `node scripts/verify/run-scenario.mjs LL-R03-S07` |
| LL-R04-S01 | 稳定身份、哈希与路径重关联 | 原地重扫保持身份 | 3.2, 4.8, 13.4 | Core/Infrastructure | `pnpm verify:scenario -- LL-R04-S01` |
| LL-R04-S02 | 稳定身份、哈希与路径重关联 | 移动或改名后重关联 | 3.2, 4.8, 13.4 | Core/Infrastructure | `pnpm verify:scenario -- LL-R04-S02` |
| LL-R04-S03 | 稳定身份、哈希与路径重关联 | 相同内容出现在两个路径 | 3.2, 4.8, 13.4 | Core/Infrastructure | `pnpm verify:scenario -- LL-R04-S03` |
| LL-R04-S04 | 稳定身份、哈希与路径重关联 | 音乐键不得触发身份合并 | 3.2, 4.8, 13.4 | Core/Infrastructure | `pnpm verify:scenario -- LL-R04-S04` |
| LL-R05-S01 | SQLite 检索与曲库排序 | 搜索并排序 | 3.1–3.8 | Infrastructure | `pnpm verify:scenario -- LL-R05-S01` |
| LL-R05-S02 | SQLite 检索与曲库排序 | 重启后数据可用 | 3.1–3.8 | Infrastructure | `pnpm verify:scenario -- LL-R05-S02` |
| LL-R05-S03 | SQLite 检索与曲库排序 | 多语句投影写入中断 | issue-162 | Infrastructure | `node scripts/verify/run-scenario.mjs LL-R05-S03` |
| LL-R06-S01 | 生效元数据、封面和歌词优先级 | 覆盖层优先展示 | 2.2, 4.5, 4.6 | Core/Infrastructure | `pnpm verify:scenario -- LL-R06-S01` |
| LL-R06-S02 | 生效元数据、封面和歌词优先级 | 外部修改不覆盖用户值 | 2.2, 4.5, 4.6 | Core/Infrastructure | `pnpm verify:scenario -- LL-R06-S02` |
| LL-R07-S01 | 资料库不可用与删除恢复 | 根目录不可用 | 5.7–5.10, 8.11, 10.3, 10.8 | Core/Desktop/React/Native | `pnpm verify:scenario -- LL-R07-S01` |
| LL-R07-S02 | 资料库不可用与删除恢复 | 删除歌曲后关联可见 | 5.7–5.10, 8.11, 10.3, 10.8 | Core/Desktop/React/Native | `pnpm verify:scenario -- LL-R07-S02` |
| LL-R07-S03 | 资料库不可用与删除恢复 | 删除歌曲后可重新导入 | 5.7–5.10, 8.11, 10.3, 10.8 | Core/Desktop/React/Native | `pnpm verify:scenario -- LL-R07-S03` |
| LL-R07-S04 | 资料库不可用与删除恢复 | 文件恢复 | 5.7–5.10, 8.11, 10.3, 10.8 | Core/Desktop/React/Native | `pnpm verify:scenario -- LL-R07-S04` |
| LL-R07-S05 | 资料库不可用与删除恢复 | 无扩展名音频的歌词兄弟路径 | issue-162 | Core | `node scripts/verify/run-scenario.mjs LL-R07-S05` |
| LL-R08-S01 | 跨平台路径、隐私与性能约束 | Unicode 和平台路径 | 4.2, 7.7, 12.5–12.7, 13.4 | Security/Perf/Native | `pnpm verify:scenario -- LL-R08-S01` |
| LL-R08-S02 | 跨平台路径、隐私与性能约束 | 扫描期间继续使用界面 | 4.2, 7.7, 12.5–12.7, 13.4 | Security/Perf/Native | `pnpm verify:scenario -- LL-R08-S02` |
| LL-R08-S03 | 跨平台路径、隐私与性能约束 | 不泄露本机路径 | 4.2, 7.7, 12.5–12.7, 13.4, 1.8, 7.8 | Security/Perf/Native | `pnpm verify:scenario -- LL-R08-S03` |
| LL-R08-S04 | 跨平台路径、隐私与性能约束 | media 目录本身是符号链接 | issue-162 | Core/Infrastructure | `node scripts/verify/run-scenario.mjs LL-R08-S04` |
| LL-R09-S01 | 导入事实时间真实性与时区呈现 | 真实导入时间 | 5.5, 13.9, 13.13 | Core/Native | `pnpm verify:scenario -- LL-R09-S01` |
| LL-R09-S02 | 导入事实时间真实性与时区呈现 | 重复或重扫不改写时间 | 5.5, 13.9, 13.13 | Core/Native | `pnpm verify:scenario -- LL-R09-S02` |
| LL-R09-S03 | 导入事实时间真实性与时区呈现 | 当前时区转换 | 5.5, 13.9, 13.13 | Core/Native | `pnpm verify:scenario -- LL-R09-S03` |
| LL-R10-S01 | 扫描与监听先保存资料库身份 | 首次扫描后重装 | 5.2, 5.4 | Core | `pnpm verify:scenario -- LL-R10-S01` |
| LL-R10-S02 | 扫描与监听先保存资料库身份 | 移动或标签修改后恢复 | 5.2 | Core | `pnpm verify:scenario -- LL-R10-S02` |
| LL-R10-S03 | 扫描与监听先保存资料库身份 | 控制面写失败 | 3.1, 5.2 | Core | `pnpm verify:scenario -- LL-R10-S03` |
| LL-R10-S04 | 扫描与监听先保存资料库身份 | 只读库和无变化重扫 | 3.1, 5.2 | Core | `pnpm verify:scenario -- LL-R10-S04` |
| LL-R11-S01 | SQLite 投影可替换且不能独占用户数据 | 数据库损坏 | 4.3 | Core | `pnpm verify:scenario -- LL-R11-S01` |
| LL-R11-S02 | SQLite 投影可替换且不能独占用户数据 | 切库恢复失败 | 4.3 | Core | `pnpm verify:scenario -- LL-R11-S02` |
| LL-R12-S01 | 内嵌封面 MIME 声明必须与解码能力一致 | WebP 声明保留为图片 MIME | issue-134 | Core | `pnpm verify:scenario -- LL-R12-S01` |
| LL-R12-S02 | 内嵌封面 MIME 声明必须与解码能力一致 | 不受支持的声明降级为不透明类型 | issue-134 | Core | `pnpm verify:scenario -- LL-R12-S02` |
| LL-R12-S03 | 内嵌封面 MIME 声明必须与解码能力一致 | 已知图片变体全部落入可解码集合 | issue-134 | Core | `pnpm verify:scenario -- LL-R12-S03` |

## phase-one-acceptance

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| PHA-R01-S01 | 一期日常流程验收基线 | 歌单与队列日常流程 | — | Gate | `pnpm verify:scenario -- PHA-R01-S01` |
| PHA-R01-S02 | 一期日常流程验收基线 | 回归质量门 | — | Gate | `pnpm verify:scenario -- PHA-R01-S02` |

## playlist-management

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| PM-R01-S01 | 歌单 CRUD | 创建歌单 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R01-S01` |
| PM-R01-S02 | 歌单 CRUD | 名称无效 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R01-S02` |
| PM-R01-S03 | 歌单 CRUD | 创建提交失败 | — | Gate | `pnpm verify:scenario -- PM-R01-S03` |
| PM-R01-S04 | 歌单 CRUD | 重命名歌单 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R01-S04` |
| PM-R01-S05 | 歌单 CRUD | 删除歌单 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R01-S05` |
| PM-R02-S01 | 歌单查看与成员顺序 | 打开歌单 | 3.2, 6.1, 6.6, 10.9 | Core/React | `pnpm verify:scenario -- PM-R02-S01` |
| PM-R02-S02 | 歌单查看与成员顺序 | 追加后查看 | 3.2, 6.1, 6.6, 10.9 | Core/React | `pnpm verify:scenario -- PM-R02-S02` |
| PM-R03-S01 | 歌单成员添加 | 添加单首歌曲 | 6.6, 10.9 | Core/React | `pnpm verify:scenario -- PM-R03-S01` |
| PM-R03-S02 | 歌单成员添加 | 添加到多个歌单 | 6.6, 10.9 | Core/React | `pnpm verify:scenario -- PM-R03-S02` |
| PM-R03-S03 | 歌单成员添加 | 批量添加到多个歌单 | 6.6, 10.9 | Core/React | `pnpm verify:scenario -- PM-R03-S03` |
| PM-R03-S04 | 歌单成员添加 | 在歌单视图中从单曲菜单添加 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R03-S04` |
| PM-R03-S05 | 歌单成员添加 | 只读歌单视图禁用添加入口 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R03-S05` |
| PM-R03-S06 | 歌单成员添加 | 重复添加 | 6.6, 10.9 | Core/React | `pnpm verify:scenario -- PM-R03-S06` |
| PM-R03-S07 | 歌单成员添加 | 批量添加部分失败 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R03-S07` |
| PM-R04-S01 | 歌单成员移除 | 移除成员 | 6.6, 10.9 | Core/React | `pnpm verify:scenario -- PM-R04-S01` |
| PM-R04-S02 | 歌单成员移除 | 批量移除成员 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R04-S02` |
| PM-R04-S03 | 歌单成员移除 | 批量移除部分失败 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R04-S03` |
| PM-R05-S01 | 失效歌曲成员 | 文件暂时不可用 | 5.9, 6.7, 10.9 | Core/React | `pnpm verify:scenario -- PM-R05-S01` |
| PM-R05-S02 | 失效歌曲成员 | 文件已删除 | 5.9, 6.7, 10.9 | Core/React | `pnpm verify:scenario -- PM-R05-S02` |
| PM-R05-S03 | 失效歌曲成员 | 用户在 Echo 中删除歌曲 | 5.9, 6.7, 10.9 | Core/React | `pnpm verify:scenario -- PM-R05-S03` |
| PM-R05-S04 | 失效歌曲成员 | 删除后仍在撤销窗口内 | 5.9, 6.7, 10.9 | Core/React | `pnpm verify:scenario -- PM-R05-S04` |
| PM-R05-S05 | 失效歌曲成员 | 删除撤销 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R05-S05` |
| PM-R05-S06 | 失效歌曲成员 | 失效歌曲恢复 | 5.9, 6.7, 10.9 | Core/React | `pnpm verify:scenario -- PM-R05-S06` |
| PM-R06-S01 | 歌单异步操作反馈 | 成员移除失败 | — | Gate | `pnpm verify:scenario -- PM-R06-S01` |
| PM-R06-S02 | 歌单异步操作反馈 | 入队失败 | — | Gate | `pnpm verify:scenario -- PM-R06-S02` |
| PM-R06-S03 | 歌单异步操作反馈 | 批量操作结果 | 6.5, 10.9 | Core/React | `pnpm verify:scenario -- PM-R06-S03` |
| PM-R07-S01 | 歌单选择器内新建歌单 | 从选择器创建并添加歌曲 | — | Gate | `pnpm verify:scenario -- PM-R07-S01` |
| PM-R07-S02 | 歌单选择器内新建歌单 | 从选择器创建失败 | — | Gate | `pnpm verify:scenario -- PM-R07-S02` |
| PM-R07-S03 | 歌单选择器内新建歌单 | 点击名称输入框并输入 | 1.1 | Gate | `pnpm verify:scenario -- PM-R07-S03` |
| PM-R07-S04 | 歌单选择器内新建歌单 | 取消新建并返回选择器 | 1.1, 1.2 | Gate | `pnpm verify:scenario -- PM-R07-S04` |
| PM-R08-S01 | 歌单与成员事实时间真实性 | 创建歌单时记录时间 | 6.5, 6.6, 13.9, 13.13 | Core/Native | `pnpm verify:scenario -- PM-R08-S01` |
| PM-R08-S02 | 歌单与成员事实时间真实性 | 加入歌单时记录时间 | 6.5, 6.6, 13.9, 13.13 | Core/Native | `pnpm verify:scenario -- PM-R08-S02` |
| PM-R08-S03 | 歌单与成员事实时间真实性 | 重复加入不重写时间 | 6.5, 6.6, 13.9, 13.13 | Core/Native | `pnpm verify:scenario -- PM-R08-S03` |
| PM-R08-S04 | 歌单与成员事实时间真实性 | 歌单时间按当前时区呈现 | 6.5, 6.6, 13.9, 13.13 | Core/Native | `pnpm verify:scenario -- PM-R08-S04` |
| PM-R09-S01 | 歌单详情搜索 | 歌单详情提供搜索控件 | 1.x, 2.x, 3.x | React | `pnpm verify:scenario -- PM-R09-S01` |
| PM-R09-S02 | 歌单详情搜索 | 歌单详情清空搜索 | 1.x, 2.x, 3.x | React | `pnpm verify:scenario -- PM-R09-S02` |
| PM-R09-S03 | 歌单详情搜索 | 歌单详情搜索结果可续页 | fix-playlist-search-pagination 1.1–1.3, 2.1 | React | `pnpm verify:scenario -- PM-R09-S03` |
| PM-R09-S04 | 歌单详情搜索 | 歌单详情搜索末页不再续页 | fix-playlist-search-pagination 1.2, 2.2 | React | `pnpm verify:scenario -- PM-R09-S04` |
| PM-R09-S05 | 歌单详情搜索 | 歌单切换清空搜索 | fix-view-switch-search-carryover 2.1 | React | `pnpm verify:scenario -- PM-R09-S05` |
| PM-R10-S01 | 歌单内定位当前播放歌曲 | 定位歌单中正在播放的歌曲 | 4.x | React | `pnpm verify:scenario -- PM-R10-S01` |
| PM-R10-S02 | 歌单内定位当前播放歌曲 | 歌单无正在播放歌曲 | 4.x | React | `pnpm verify:scenario -- PM-R10-S02` |
| PM-R11-S01 | 歌单选择器反映单曲归属 | 单曲预选已有歌单 | 3.3 | React | `pnpm verify:scenario -- PM-R11-S01` |
| PM-R11-S02 | 歌单选择器反映单曲归属 | 仅提交新增差集 | 3.3 | React | `pnpm verify:scenario -- PM-R11-S02` |
| PM-R11-S03 | 歌单选择器反映单曲归属 | 未改动选择并确认 | 3.3 | React | `pnpm verify:scenario -- PM-R11-S03` |
| PM-R11-S04 | 歌单选择器反映单曲归属 | 批量选择歌曲 | 3.3 | React | `pnpm verify:scenario -- PM-R11-S04` |
| PM-R12-S01 | 查询单曲的歌单归属 | 查询已有归属 | 3.3 | Core | `pnpm verify:scenario -- PM-R12-S01` |
| PM-R12-S02 | 查询单曲的歌单归属 | 查询无归属歌曲 | 3.3 | Core | `pnpm verify:scenario -- PM-R12-S02` |
| PM-R12-S03 | 查询单曲的歌单归属 | 归属查询失败 | 3.3 | Core | `pnpm verify:scenario -- PM-R12-S03` |
| PM-R13-S01 | 歌单与成员以音乐库持久结果反馈 | 创建空歌单后重装 | 6.1 | Core | `pnpm verify:scenario -- PM-R13-S01` |
| PM-R13-S02 | 歌单与成员以音乐库持久结果反馈 | 多成员提交被中断 | 6.1 | Core | `pnpm verify:scenario -- PM-R13-S02` |
| PM-R13-S03 | 歌单与成员以音乐库持久结果反馈 | 保存与显示更新分离 | 6.1, 8.2 | Core | `pnpm verify:scenario -- PM-R13-S03` |
| PM-R13-S04 | 歌单与成员以音乐库持久结果反馈 | SQLite 落后时连续编辑歌单 | 13.1, 13.2 | Core | `pnpm verify:scenario -- PM-R13-S04` |
| PM-R13-S05 | 歌单与成员以音乐库持久结果反馈 | 歌单命令低延迟验收 | 13.5 | Desktop/Release | `pnpm verify:scenario -- PM-R13-S05` |
| PM-R13-S06 | 歌单与成员以音乐库持久结果反馈 | 删除与取消喜欢不复活 | 6.1, 6.4 | Core | `pnpm verify:scenario -- PM-R13-S06` |
| PM-R13-S07 | 歌单与成员以音乐库持久结果反馈 | 歌单成员增删投影后保持持久结果 | issue-174 | Desktop | `pnpm verify:scenario -- PM-R13-S07` |

## portable-library-layout

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| PLL-R01-S01 | 受管理资料库目录布局 | 新资料库导入一首歌曲 | — | Gate | `pnpm verify:scenario -- PLL-R01-S01` |
| PLL-R01-S02 | 受管理资料库目录布局 | 控制面目录不可写 | — | Gate | `pnpm verify:scenario -- PLL-R01-S02` |
| PLL-R01-S03 | 受管理资料库目录布局 | 每种对象种类都有对应目录 | 15.1 | Gate | `pnpm verify:scenario -- PLL-R01-S03` |
| PLL-R01-S04 | 受管理资料库目录布局 | 完整备份包括恢复必需资料 | 2.3, 4.3 | Core | `pnpm verify:scenario -- PLL-R01-S04` |
| PLL-R02-S01 | 可携带对象资料 | 检查资料库控制面 | — | Gate | `pnpm verify:scenario -- PLL-R02-S01` |
| PLL-R02-S02 | 可携带对象资料 | 路径数据被序列化 | — | Gate | `pnpm verify:scenario -- PLL-R02-S02` |
| PLL-R02-S03 | 可携带对象资料 | 同步忽略临时目录 | — | Gate | `pnpm verify:scenario -- PLL-R02-S03` |
| PLL-R02-S04 | 可携带对象资料 | 歌单与成员的变更被材料化 | 15.4 | Gate | `pnpm verify:scenario -- PLL-R02-S04` |
| PLL-R02-S05 | 可携带对象资料 | 播放统计随资料库移动 | 15.4 | Gate | `pnpm verify:scenario -- PLL-R02-S05` |
| PLL-R02-S06 | 可携带对象资料 | 取消收藏不留下悬空记录 | 15.4 | Gate | `pnpm verify:scenario -- PLL-R02-S06` |
| PLL-R02-S07 | 可携带对象资料 | 播放统计幂等身份不进入共享载荷 | 2.5, 6.3 | Core | `pnpm verify:scenario -- PLL-R02-S07` |
| PLL-R02-S08 | 可携带对象资料 | 封面资源原件随歌单恢复 | 6.2 | Core | `pnpm verify:scenario -- PLL-R02-S08` |
| PLL-R03-S01 | 歌曲入库时刻随资料库对象资料携带 | 扫描发现新歌曲写入入库时刻 | — | Gate | `pnpm verify:scenario -- PLL-R03-S01` |
| PLL-R03-S02 | 歌曲入库时刻随资料库对象资料携带 | 手动导入歌曲写入入库时刻 | — | Gate | `pnpm verify:scenario -- PLL-R03-S02` |
| PLL-R03-S03 | 歌曲入库时刻随资料库对象资料携带 | 入库时刻不被后续变更改写 | — | Gate | `pnpm verify:scenario -- PLL-R03-S03` |
| PLL-R04-S01 | 从资料库恢复或接续时还原歌曲入库时刻 | 本机数据库被清除后从资料库恢复保留最近添加顺序 | — | Gate | `pnpm verify:scenario -- PLL-R04-S01` |
| PLL-R04-S02 | 从资料库恢复或接续时还原歌曲入库时刻 | 新设备恢复时入库时刻随歌曲按原 UUID 还原 | — | Gate | `pnpm verify:scenario -- PLL-R04-S02` |
| PLL-R04-S03 | 从资料库恢复或接续时还原歌曲入库时刻 | 打开已有控制面的资料库目录时接续还原入库时刻 | — | Gate | `pnpm verify:scenario -- PLL-R04-S03` |
| PLL-R04-S04 | 从资料库恢复或接续时还原歌曲入库时刻 | 历史对象记录缺入库时刻仍可兼容恢复 | — | Gate | `pnpm verify:scenario -- PLL-R04-S04` |
| PLL-R05-S01 | 新设备资料库重建 | 全新设备恢复完整资料 | 15.3 | Gate | `pnpm verify:scenario -- PLL-R05-S01` |
| PLL-R05-S02 | 新设备资料库重建 | 同步资料先于媒体到达 | 15.3 | Gate | `pnpm verify:scenario -- PLL-R05-S02` |
| PLL-R05-S03 | 新设备资料库重建 | 本机数据库丢失后重开同一资料库 | 15.3 | Gate | `pnpm verify:scenario -- PLL-R05-S03` |
| PLL-R05-S04 | 新设备资料库重建 | 重复打开结果稳定 | 15.3 | Gate | `pnpm verify:scenario -- PLL-R05-S04` |
| PLL-R06-S01 | 控制面存在性与自愈 | 首次启用即建立 manifest | 15.2 | Gate | `pnpm verify:scenario -- PLL-R06-S01` |
| PLL-R06-S02 | 控制面存在性与自愈 | manifest 缺失时自愈 | 15.2 | Gate | `pnpm verify:scenario -- PLL-R06-S02` |
| PLL-R06-S03 | 控制面存在性与自愈 | 控制面不可写时不破坏既有内容 | 15.2 | Gate | `pnpm verify:scenario -- PLL-R06-S03` |
| PLL-R07-S01 | 对象资料接续与对账 | 打开资料库先接续再扫描 | 15.3 | Gate | `pnpm verify:scenario -- PLL-R07-S01` |
| PLL-R07-S02 | 对象资料接续与对账 | 对象资料与媒体不一致 | 15.3 | Gate | `pnpm verify:scenario -- PLL-R07-S02` |
| PLL-R07-S03 | 对象资料接续与对账 | 墓碑优先于陈旧记录 | 15.3 | Gate | `pnpm verify:scenario -- PLL-R07-S03` |
| PLL-R07-S04 | 对象资料接续与对账 | 重复接续结果稳定 | 15.3 | Gate | `pnpm verify:scenario -- PLL-R07-S04` |
| PLL-R07-S05 | 对象资料接续与对账 | 较新的本机身份不被旧记录覆盖 | 15.3 | Gate | `pnpm verify:scenario -- PLL-R07-S05` |
| PLL-R07-S06 | 对象资料接续与对账 | 打开新协议资料库后投影再扫描 | 4.2a, 5.2 | Core | `pnpm verify:scenario -- PLL-R07-S06` |
| PLL-R07-S07 | 对象资料接续与对账 | 读取支持的旧格式 | 2.3 | Core | `pnpm verify:scenario -- PLL-R07-S07` |
| PLL-R07-S08 | 对象资料接续与对账 | 重复投影结果稳定 | 4.2a | Core | `pnpm verify:scenario -- PLL-R07-S08` |
| PLL-R07-S09 | 对象资料接续与对账 | 未解析引用保持原样 | 4.3, 4.5 | Core | `pnpm verify:scenario -- PLL-R07-S09` |
| PLL-R08-S01 | 维护不得删除显式未收藏状态或伪造成员加入时间 | 从未收藏或取消收藏的记录不被维护删除 | 5.5 | Core | `pnpm verify:scenario -- PLL-R08-S01` |
| PLL-R08-S02 | 维护不得删除显式未收藏状态或伪造成员加入时间 | 显式 false 状态在接续投影中保持取消收藏结果 | 5.5 | Core | `pnpm verify:scenario -- PLL-R08-S02` |
| PLL-R08-S03 | 维护不得删除显式未收藏状态或伪造成员加入时间 | 缺失或零加入时间不写入 1970 或推断时间 | 5.5 | Core | `pnpm verify:scenario -- PLL-R08-S03` |
| PLL-R08-S04 | 维护不得删除显式未收藏状态或伪造成员加入时间 | 已知非零加入时间不被改写且审计只读幂等 | 5.5 | Core | `pnpm verify:scenario -- PLL-R08-S04` |
| PLL-R08-S05 | 维护不得删除显式未收藏状态或伪造成员加入时间 | 记录质量检查不改变任何索引记录字节 | 5.5 | Core | `pnpm verify:scenario -- PLL-R08-S05` |
| PLL-R09-S01 | 维护移除与一次性索引修复不破坏对象接续和严格恢复 | 维护移除后接续与重复投影结果稳定 | 6.4 | Core | `pnpm verify:scenario -- PLL-R09-S01` |
| PLL-R09-S02 | 维护移除与一次性索引修复不破坏对象接续和严格恢复 | 维护不删除未被索引或旧格式的历史对象文件 | 5.5, 6.3 | Core | `pnpm verify:scenario -- PLL-R09-S02` |
| PLL-R09-S03 | 维护移除与一次性索引修复不破坏对象接续和严格恢复 | 一次性修复默认只读预览且默认拒绝未确认的真实音乐库 | 8.1, 8.4 | Core | `pnpm verify:scenario -- PLL-R09-S03` |
| PLL-R09-S04 | 维护移除与一次性索引修复不破坏对象接续和严格恢复 | 一次性修复补回与剔除索引项并重算失配摘要 | 8.2, 8.4 | Core | `pnpm verify:scenario -- PLL-R09-S04` |
| PLL-R09-S05 | 维护移除与一次性索引修复不破坏对象接续和严格恢复 | 一次性修复失败自动回滚且可从备份恢复 | 8.3, 8.4 | Core | `pnpm verify:scenario -- PLL-R09-S05` |
| PLL-R09-S06 | 维护移除与一次性索引修复不破坏对象接续和严格恢复 | 一次性修复重复执行幂等且不产生新提交 | 8.4 | Core | `pnpm verify:scenario -- PLL-R09-S06` |

## safe-file-ingestion

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| SFI-R01-S01 | 多选导入与默认目标命名 | 多选文件成功导入 | 5.1, 5.2, 10.10 | Core/React/E2E | `pnpm verify:scenario -- SFI-R01-S01` |
| SFI-R01-S02 | 多选导入与默认目标命名 | 标签缺失和非法字符 | 5.1, 5.2, 10.10 | Core/React/E2E | `pnpm verify:scenario -- SFI-R01-S02` |
| SFI-R01-S03 | 多选导入与默认目标命名 | 无标签 wav 导入 | 5.1, 5.2, 10.10 | Core/React/E2E | `pnpm verify:scenario -- SFI-R01-S03` |
| SFI-R02-S01 | 导入选择过滤器与支持矩阵一致 | 过滤器列出且仅列出支持格式 | 5.4, 10.10 | Core/React | `pnpm verify:scenario -- SFI-R02-S01` |
| SFI-R03-S01 | 同名歌词侧车导入 | 音频与 LRC 一起导入 | 5.2, 5.6 | Core/Infrastructure | `pnpm verify:scenario -- SFI-R03-S01` |
| SFI-R03-S02 | 同名歌词侧车导入 | LRC 不可读 | 5.2, 5.6 | Core/Infrastructure | `pnpm verify:scenario -- SFI-R03-S02` |
| SFI-R04-S01 | BLAKE3 去重与重名编号 | 内容重复 | 5.3–5.5, 13.3 | Core/Fault injection | `pnpm verify:scenario -- SFI-R04-S01` |
| SFI-R04-S02 | BLAKE3 去重与重名编号 | 已删除歌曲允许重新导入 | 5.3–5.5, 13.3 | Core/Fault injection | `pnpm verify:scenario -- SFI-R04-S02` |
| SFI-R04-S03 | BLAKE3 去重与重名编号 | 不可用记录不占用旧目标路径 | 5.3–5.5, 13.3 | Core/Fault injection | `pnpm verify:scenario -- SFI-R04-S03` |
| SFI-R04-S04 | BLAKE3 去重与重名编号 | 同名不同内容 | 5.3–5.5, 13.3 | Core/Fault injection | `pnpm verify:scenario -- SFI-R04-S04` |
| SFI-R05-S01 | 暂存、校验、原子移动与操作日志 | 校验失败不落库 | 5.1, 10.3, 10.10 | Core/React | `pnpm verify:scenario -- SFI-R05-S01` |
| SFI-R05-S02 | 暂存、校验、原子移动与操作日志 | 导入成功原子可见 | 5.1, 10.3, 10.10 | Core/React | `pnpm verify:scenario -- SFI-R05-S02` |
| SFI-R05-S03 | 暂存、校验、原子移动与操作日志 | 导入后无需重新扫描 | 5.1, 10.3, 13.5 | Core/Release | `pnpm verify:scenario -- SFI-R05-S03` |
| SFI-R05-S04 | 暂存、校验、原子移动与操作日志 | 崩溃后恢复 | 5.3–5.5, 13.3 | Core/Fault injection | `pnpm verify:scenario -- SFI-R05-S04` |
| SFI-R05-S05 | 暂存、校验、原子移动与操作日志 | 音频发布后侧车失败 | 5.3–5.5, 13.3 | Core/Fault injection | `pnpm verify:scenario -- SFI-R05-S05` |
| SFI-R05-S06 | 暂存、校验、原子移动与操作日志 | 发布后 watcher 抢先观察 | 5.3–5.5, 13.3, 4.9, 5.5 | Core/Fault injection | `pnpm verify:scenario -- SFI-R05-S06` |
| SFI-R05-S07 | 暂存、校验、原子移动与操作日志 | 音频成功而对象持久化失败 | 3.2, 5.1 | Core | `pnpm verify:scenario -- SFI-R05-S07` |
| SFI-R05-S08 | 暂存、校验、原子移动与操作日志 | 对象成功而数据库投影失败 | 4.2a, 5.1 | Core | `pnpm verify:scenario -- SFI-R05-S08` |
| SFI-R06-S01 | 逐文件结果与资料库不可用反馈 | 混合结果 | 4.2, 7.5, 9.1, 9.2 | Security/Native | `pnpm verify:scenario -- SFI-R06-S01` |
| SFI-R06-S02 | 逐文件结果与资料库不可用反馈 | 导入时根目录断开 | 4.2, 7.5, 9.1, 9.2 | Security/Native | `pnpm verify:scenario -- SFI-R06-S02` |
| SFI-R07-S01 | 源文件、系统关联与安全边界 | 外部文件直接打开 | 9.1, 9.2 | Desktop/Native | `pnpm verify:scenario -- SFI-R07-S01` |
| SFI-R07-S02 | 源文件、系统关联与安全边界 | 活动资料库内文件直接打开 | 9.1, 9.2 | Desktop/Native | `pnpm verify:scenario -- SFI-R07-S02` |
| SFI-R07-S03 | 源文件、系统关联与安全边界 | 非活动旧资料库文件直接打开 | 4.2, 7.5, 9.1, 9.2, 8.9 | Security/Native | `pnpm verify:scenario -- SFI-R07-S03` |
| SFI-R07-S04 | 源文件、系统关联与安全边界 | 源文件保持不变 | 4.2, 7.5, 9.2, 12.7, 5.3 | Security/Native | `pnpm verify:scenario -- SFI-R07-S04` |
| SFI-R07-S05 | 源文件、系统关联与安全边界 | 暂存目录名称与用户内容冲突 | 4.2, 7.5, 9.2, 12.7, 5.3, 5.7 | Security/Native | `pnpm verify:scenario -- SFI-R07-S05` |
| SFI-R07-S06 | 源文件、系统关联与安全边界 | 投放不入库且源文件不变 | issue-117 | Desktop/Gate | `pnpm verify:scenario SFI-R07-S06` |
| SFI-R07-S07 | 源文件、系统关联与安全边界 | 投放后显式导入才入库 | issue-117 | Desktop | `pnpm verify:scenario SFI-R07-S07` |
| SFI-R07-S08 | 源文件、系统关联与安全边界 | 投放路径不二次解码 | issue-117 | React | `pnpm verify:scenario SFI-R07-S08` |
| SFI-R07-S09 | 源文件、系统关联与安全边界 | 文件夹投放不触发扫描或复制 | issue-117 | Desktop | `pnpm verify:scenario SFI-R07-S09` |
| SFI-R08-S01 | 单实例唤醒与重复打开 | 已运行实例接收文件关联 | 9.1, 9.2 | Desktop/Native | `pnpm verify:scenario -- SFI-R08-S01` |
| SFI-R08-S02 | 单实例唤醒与重复打开 | 冷启动文件关联 | 9.1, 9.2 | Desktop/Native | `pnpm verify:scenario -- SFI-R08-S02` |
| SFI-R09-S01 | 操作系统文件打开载荷必须先归一化为本地路径 | 带百分号编码的 file URL 被归一化 | 5.5, 5.10, 13.3, 13.4 | Fault injection/Native | `pnpm verify:scenario -- SFI-R09-S01` |
| SFI-R09-S02 | 操作系统文件打开载荷必须先归一化为本地路径 | 非文件 scheme 被丢弃 | 5.5, 5.10, 13.3, 13.4 | Fault injection/Native | `pnpm verify:scenario -- SFI-R09-S02` |
| SFI-R09-S03 | 操作系统文件打开载荷必须先归一化为本地路径 | 归一化契约由类型强制 | — | Gate | `pnpm verify:scenario -- SFI-R09-S03` |
| SFI-R09-S04 | 操作系统文件打开载荷必须先归一化为本地路径 | 前端不得二次解码 | — | Gate | `pnpm verify:scenario -- SFI-R09-S04` |
| SFI-R09-S05 | 操作系统文件打开载荷必须先归一化为本地路径 | 纵深防御不得被放宽 | — | Gate | `pnpm verify:scenario -- SFI-R09-S05` |
| SFI-R10-S01 | 跨平台路径与恢复后的幂等性 | 跨平台安全命名 | 2.1, 2.2, 13.9, 13.13 | Core/Fault injection | `pnpm verify:scenario -- SFI-R10-S01` |
| SFI-R10-S02 | 跨平台路径与恢复后的幂等性 | 重试导入幂等 | 2.1, 2.2, 13.9, 13.13 | Core/Fault injection | `pnpm verify:scenario -- SFI-R10-S02` |
| SFI-R11-S01 | 受控并发批量导入与非阻塞反馈 | 大批量并发导入 | 2.1, 2.2, 13.9, 13.13 | Core/Fault injection | `pnpm verify:scenario -- SFI-R11-S01` |
| SFI-R11-S02 | 受控并发批量导入与非阻塞反馈 | 无失败结果完成 | 2.1, 2.2, 13.9, 13.13 | Core/Fault injection | `pnpm verify:scenario -- SFI-R11-S02` |
| SFI-R11-S03 | 受控并发批量导入与非阻塞反馈 | 批次包含失败 | 2.1, 2.2, 13.9, 13.13 | Core/Fault injection | `pnpm verify:scenario -- SFI-R11-S03` |
| SFI-R11-S04 | 受控并发批量导入与非阻塞反馈 | 全部项目失败 | 2.1, 2.2, 13.9, 13.13 | Core/Fault injection | `pnpm verify:scenario -- SFI-R11-S04` |
| SFI-R11-S05 | 受控并发批量导入与非阻塞反馈 | 多线程重叠可验证 | 2.1, 2.2, 13.9, 13.13 | Core/Fault injection | `pnpm verify:scenario -- SFI-R11-S05` |
| SFI-R12-S01 | 导入持久化边界通过共享核心验证 | 导入契约回归 | 5.1, 9.5 | Gate | `pnpm verify:scenario -- SFI-R12-S01` |

## sync-foundation

| Scenario ID | Requirement | Scenario | 任务 | 测试层 | 实际验收命令 |
|---|---|---|---|---|---|
| SYN-R01-S01 | 同步基础数据形状（schema 骨架） | 数据形状已就绪且离线边界不变 | 3.10, 3.14, 13.8 | Core/Gate | `pnpm verify:scenario -- SYN-R01-S01` |
| SYN-R01-S02 | 同步基础数据形状（schema 骨架） | 对象级 revision 单调递增 | 3.10 | Core | `pnpm verify:scenario -- SYN-R01-S02` |
| SYN-R02-S01 | 本地变更预写 outbox | 导入与收藏变更是 outbox 条目 | 3.10 | Core | `pnpm verify:scenario -- SYN-R02-S01` |
| SYN-R02-S02 | 本地变更预写 outbox | 预写不产生可操作同步 | 3.14, 13.8 | Core/Gate | `pnpm verify:scenario -- SYN-R02-S02` |
| SYN-R02-S03 | 本地变更预写 outbox | 可撤销意图不成为同步墓碑 | 3.10 | Core | `pnpm verify:scenario -- SYN-R02-S03` |
| SYN-R03-S01 | 墓碑 | 删除产生墓碑 | 3.10 | Core | `pnpm verify:scenario -- SYN-R03-S01` |
| SYN-R04-S01 | 可同步载荷不含本机路径 | 本机绝对路径不进入可同步载荷 | 3.10 | Core | `pnpm verify:scenario -- SYN-R04-S01` |
| SYN-R05-S01 | 同步事件可重试且按类型识别 | 网络重复提交 | 3.10 | Core | `pnpm verify:scenario -- SYN-R05-S01` |
| SYN-R05-S02 | 同步事件可重试且按类型识别 | 远端应用及游标恢复 | 3.10 | Core | `pnpm verify:scenario -- SYN-R05-S02` |
| SYN-R05-S03 | 同步事件可重试且按类型识别 | 迁移与架构验证 | 3.10, 13.9 | Core/Gate | `pnpm verify:scenario -- SYN-R05-S03` |
| SYN-R06-S01 | 本地候选与确认事实独立于 SQLite | 重建 outbox | 7.2 | Core | `pnpm verify:scenario -- SYN-R06-S01` |
| SYN-R06-S02 | 本地候选与确认事实独立于 SQLite | 远端确认后重建 | 7.2, 7.3 | Core | `pnpm verify:scenario -- SYN-R06-S02` |
| SYN-R06-S03 | 本地候选与确认事实独立于 SQLite | v2 本地覆盖值混有旧确认元数据 | 7.2 | Core | `pnpm verify:scenario -- SYN-R06-S03` |
| SYN-R06-S04 | 本地候选与确认事实独立于 SQLite | 单机编辑不创建同步候选 | 7.2, 7.9 | Core | `pnpm verify:scenario -- SYN-R06-S04` |
| SYN-R07-S01 | 新绑定显式接纳旧待确认意图 | 新身份接纳过程被中断 | 7.7 | Core | `pnpm verify:scenario -- SYN-R07-S01` |
| SYN-R07-S02 | 新绑定显式接纳旧待确认意图 | 无法证明旧事件是否已确认 | 7.7 | Core | `pnpm verify:scenario -- SYN-R07-S02` |
| SYN-R07-S03 | 新绑定显式接纳旧待确认意图 | 新作者不能抬高旧作者统计桶 | 7.7 | Core | `pnpm verify:scenario -- SYN-R07-S03` |
| SYN-R08-S01 | 远端应用和派生变更不制造上传回声 | 反复恢复与 watcher | 7.5 | Core | `pnpm verify:scenario -- SYN-R08-S01` |

## 发布审计

1. 运行 `pnpm verify:scenario -- --all`，保存逐场景结果与集合差异报告。
2. P0 文件安全、恢复、路径边界与回收站场景必须是自动故障注入，不得只用人工步骤。
3. 执行 PRD A1–A14、完整质量命令和三平台原生矩阵；任何缺失映射或 P0 失败阻断 0.1.0。
