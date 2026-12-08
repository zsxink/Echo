# engineering-governance Specification

## Purpose
定义 Echo 仓库的工程治理契约：把代码规范与架构规范转成可被自动门禁验证的需求，使分层越界、静态检查失效、门禁静默通过与规格追溯断裂在提交与发布前显式失败，而不是留待下一次人工审计发现。

## Requirements

### Requirement: main 分支变更必须经过 Issue 与 Pull Request

`main` MUST 配置为受保护分支。每项变更 MUST 有对应的 GitHub Issue，并在独立分支上实施；变更 MUST 通过关联该 Issue 的 Pull Request 合并到 `main`。任何人（包括仓库管理员）MUST NOT 直接向 `main` 推送、强推或删除该分支。

#### Scenario: 未关联 Issue 的变更请求合并

- **WHEN** 一个 Pull Request 未关联对应的 GitHub Issue
- **THEN** 它不符合仓库变更流程，MUST NOT 合并

#### Scenario: 变更直接推送到 main

- **WHEN** 任意用户（包括管理员）尝试直接推送、强推或删除 `main`
- **THEN** GitHub 分支保护拒绝该操作

#### Scenario: 变更通过 Pull Request 合并

- **WHEN** 变更在独立分支上完成，Pull Request 关联了对应 Issue，且满足仓库门禁
- **THEN** 变更可以通过 Pull Request 合并到 `main`

### Requirement: 分层边界与领域规则归属

系统 MUST 由共享 Core 单一提供与平台无关的领域规则，包括资料库视图或歌单到有序播放上下文的解析、歌曲到其资料库内绝对位置的解析，以及播放会话恢复时对各项可用性的裁决。平台层（桌面端、应用壳与后续移动端）MUST 只承担输入输出、平台能力与适配，不得为达成同一结果自行重新实现上述规则。

平台层为完成调用而做的类型转换、命令编排与错误映射不视为重复实现；判定重复实现的标准是"存在同一领域决策的第二处独立实现"。

#### Scenario: 领域规则在 Core 之外出现第二处实现

- **WHEN** 平台层新增了一段可独立改变同一领域决策结果的逻辑（例如自行计算视图顺序、自行拼接资料库内绝对位置、自行裁决恢复项的去留）
- **THEN** 架构守卫失败并指出该文件与判定理由，提交被拒绝

#### Scenario: 多端对同一输入得到一致结果

- **WHEN** 同一个资料库视图或歌单在不同端按同一输入建立播放上下文
- **THEN** 各端得到相同的条目顺序与相同的选中项解析结果，且该结果由 Core 的同一实现产生

#### Scenario: 平台层只做适配时的判定

- **WHEN** 平台层的改动仅涉及反序列化、参数校验、错误映射或调用 Core 用例
- **THEN** 架构守卫不将该改动判为重复实现，不予阻断

### Requirement: 架构守卫的对称性与自证

系统 MUST 为 workspace 内每个 crate 提供架构守卫测试，并对全部 crate 生效。守卫 MUST 同时约束两个方向：Core 不得依赖平台与播放器实现，平台层不得承载领域规则。守卫 MUST 包含能拒绝合成违规的自证用例——一个从未拒绝过任何输入的守卫不得被视为有效。

#### Scenario: 新增 crate 未纳入守卫

- **WHEN** workspace 新增一个 crate 而架构守卫未覆盖它
- **THEN** 守卫失败并列出未被覆盖的 crate

#### Scenario: 守卫被削弱为永真

- **WHEN** 守卫的检测逻辑被改为对任何输入都通过
- **THEN** 守卫自带的自证用例失败

#### Scenario: Core 引入平台依赖

- **WHEN** Core 的依赖清单或源码中出现对平台框架、播放器实现或界面框架的依赖
- **THEN** 守卫失败并指出具体依赖与位置

#### Scenario: 违规不以上述形式出现

- **WHEN** 违规没有写成被扫描的前缀形式，而是行内全限定路径或其他等价写法
- **THEN** 守卫能够拒绝它；守卫无法覆盖的写法 MUST 在守卫中以已知盲区显式记录，不得默认视为已覆盖

### Requirement: 静态检查配置的继承与收窄

系统 MUST 让每个 crate 继承 workspace 统一的静态检查配置；任一 crate MUST NOT 在 crate 级丢弃 workspace 的检查集合。确需放宽某项检查时，放宽 MUST 收窄到实际需要它的最小模块，并附安全或必要性说明。

#### Scenario: crate 级丢弃 workspace 检查

- **WHEN** 某个 crate 以 crate 级配置覆盖或绕开 workspace 的静态检查集合
- **THEN** 门禁失败并指出该 crate

#### Scenario: 需要放宽的模块被收窄

- **WHEN** 某个模块确需放宽某项检查并已在模块级声明与记录前提
- **THEN** 该模块通过，且同一 crate 内其余模块仍受 workspace 完整检查约束

### Requirement: 门禁不得静默通过

任何验证命令 MUST 在实际未验证任何东西时失败。按过滤器或名称选择的测试 MUST 断言至少执行一项，登记的命令 MUST 指向真实目标。验收命令 MAY 聚合，但每个场景 MUST 声明至少一项可定位、实际执行且与其 THEN 行为直接相关的证据，聚合不得弱化逐场景校验。场景或任务 MAY 显式委托验收，静态门禁 MUST 核验所委托 gate 在 `ci.yml` 中的执行位置。依赖审计 MUST 每次执行一次 Cargo 本地策略检查，策略失败 MUST 阻断。在线公告扫描 MAY 在 PR 跳过，但 MUST 在推送到 `main` 及定时任务实际执行，跳过 MUST 明示，执行分层 MUST 可静态校验。

#### Scenario: 过滤器未命中任何测试

- **WHEN** 某条验证命令的过滤器因拼写错误或测试改名而未命中任何测试
- **THEN** 该命令失败并报告零匹配，而不是以成功退出

#### Scenario: 登记的命令指向不存在的目标

- **WHEN** 某场景或任务登记的验证命令指向不存在的测试、检查脚本或测试文件
- **THEN** 门禁失败并指出该登记项

#### Scenario: 检查无法被证明会失败

- **WHEN** 某个检查从未在注入违规时失败过，或其断言强度未经证明
- **THEN** 该检查被视为有效性未知并列入待证明清单，MUST NOT 被当作已生效的门禁计入覆盖；新增检查 MUST 同时提交"注入违规即失败"的可复现证明

#### Scenario: 已登记的验收资产从未被解析

- **WHEN** 仓库中存在被登记为验收资产、但没有任何脚本读取其内容的内容
- **THEN** 该资产被判定为未生效并列入处置清单，不计入门禁覆盖

#### Scenario: 聚合场景的证据目标不存在

- **WHEN** 某个场景声明的验收证据指向不存在的测试名、测试文件或检查脚本
- **THEN** 门禁失败并指出该场景标识与其缺失的证据目标，而不是因聚合命令本身成功而放行

#### Scenario: 聚合场景的证据未被实际执行

- **WHEN** 某场景声明的验收证据属于聚合命令的域，但该证据在本次执行的输出中一次也未出现
- **THEN** 门禁失败并指出该场景标识与未被观测到的证据，而不是以"批量命令已通过"结案

#### Scenario: 聚合掩盖了场景与证据的对应关系

- **WHEN** 一条聚合命令同时承载多个场景，而其中某个场景的证据被移除或改指向别的测试，且没有其他门禁能发现这一变化
- **THEN** 该场景的证据校验失败，使聚合不得成为稀释逐场景验收的通道
- **AND** 每一条证据 MUST 对应仓库中真实存在、在聚合命令输出中被观测到执行且与场景 THEN 行为直接相关的目标。仅凭命令带有过滤器或场景列在该批量命令下，MUST NOT 计为已验证。

#### Scenario: 新增场景未声明证据

- **WHEN** 新增一个场景并登记了聚合域命令，但没有声明其验收证据
- **THEN** 门禁失败并指出该场景标识，不允许以"落在某个批量命令范围内"作为登记方式

#### Scenario: 委托的 gate 在持续集成中不存在

- **WHEN** 某场景或任务声明其验收委托给某个 gate
- **THEN** 静态门禁确认该 gate 在持续集成中有执行位置；若不存在，门禁失败并指出该声明

#### Scenario: PR 跳过依赖审计在线半

- **WHEN** 一次 Pull Request 运行依赖审计
- **THEN** 离线半真实执行，在线公告扫描跳过，且日志打印显式 note 说明在线半未执行

#### Scenario: 依赖审计在线时不重复执行本地策略

- **WHEN** 依赖审计在线运行，且本地策略检查通过
- **THEN** Cargo licenses、bans、sources 只执行一次，在线阶段仍执行 Cargo advisories、cargo-audit 和 pnpm 生产依赖审计
- **AND** 每次运行的离线半只执行一次 Cargo licenses、bans 和 sources，政策失败 MUST 阻断。在线阶段 MUST 只追加一次 Cargo advisories 检查，并保留 cargo-audit、pnpm 生产依赖审计、许可清单、忽略项和已有网络错误处理。

#### Scenario: 在线扫描从 main 与定时任务同时消失

- **WHEN** 依赖审计的在线半既不在 `main` 上执行，也没有定时任务承载它
- **THEN** 结构门禁失败并指出该缺口，而不是把 PR 跳过当作永久豁免

#### Scenario: 分层退化为永久跳过

- **WHEN** 在线扫描的执行条件被写成常量假值或被删除，使其在任何事件与任何定时任务上都不再执行
- **THEN** 结构门禁失败并指出该执行条件，而不是让跳过 note 掩盖未执行的事实
- **AND** 结构门禁 MUST 校验在线扫描的执行条件、其在 `main` 与定时任务中的真实执行位置，以及 PR 跳过时显式 note 的存在性。

### Requirement: 作为场景验收命令的检查必须自带可执行的失败证明

在 `scripts/verify/scenario-commands.mjs` 以自包含检查脚本（`node scripts/verify/checks/<…>.mjs`）承担验收时，该脚本 MUST 登记至少一条可执行的注入证明，真实违反该场景 THEN 所依赖的条件并使脚本退出非 0。委托子进程的豁免 MUST 按断言判定，覆盖委托而不覆盖脚本自身断言。委托部分的退出码传播继续由静态规则覆盖。仅断言编译成功或结构性 token 存在性的检查 MUST NOT 单独承担场景验收。

#### Scenario: 场景命令指向无注入条目的检查

- **WHEN** 某条场景的验收命令指向一个自包含检查脚本，而该脚本在注入证明套件中没有条目
- **THEN** 治理门禁失败并指出该场景标识与脚本路径，不允许「先登记命令、事后补证明」

#### Scenario: 混合形态的检查被整体豁免

- **WHEN** 某检查既调用子进程、又在自身内部做断言，而完整性判定因「文件里出现子进程调用」将其整体归入豁免桶
- **THEN** 该判定失败并列出那些内部断言未被证明的检查；豁免 MUST 只覆盖其委托部分

#### Scenario: 检查无法证伪其场景

- **WHEN** 某检查只断言编译成功或结构性 token 存在性，无法在其守卫的条件被真实违反时失败
- **THEN** 该检查不得作为该场景的验收命令；必须改用能证伪场景 THEN 子句的命令，或把该场景明确降级为人工举证并在举证手册中写出可执行步骤

#### Scenario: 注入条目只违反脚本自身的输入

- **WHEN** 注入证明条目的机制是让脚本收到格式非法的输入（而非让仓库真实违反该检查守卫的条件）
- **THEN** 该条目不计为有效证明，检查的有效性仍为未知

### Requirement: 规格追溯的完整性与阻断

系统 MUST 保证规格、追溯记录与场景清单三方一致：三方数量 MUST 相等，场景标识 MUST 逐一对应，且每个已登记场景 MUST 有可执行的验证命令。对账 MUST 以非零结果阻断后续流程。每个规格领域 MUST 纳入登记表——未被登记的领域必须使门禁失败，而不是被静默排除在追溯体系之外。

#### Scenario: 三方数量不一致

- **WHEN** 规格、追溯记录与场景清单的数量不相等
- **THEN** 对账失败、以非零结果退出，并使发布门禁失败

#### Scenario: 场景缺少验证命令

- **WHEN** 某个已登记场景没有对应的可执行命令
- **THEN** 对账失败并指出该场景标识

#### Scenario: 新增规格领域未登记

- **WHEN** 引入一个新的规格领域目录而未将其加入登记表
- **THEN** 门禁失败并指出该领域，而不是静默忽略其全部场景

### Requirement: CI status checks use stable platform names

持续集成与发布构建矩阵 MUST 为每个受支持平台提供明确标识，并用它构造不含 runner label 的 job 显示名。runner label 仅用于选择环境，更新时同一 job 的平台语义显示名 MUST 保持不变。矩阵校验 MUST 在平台标识与 runner 映射缺失或错误时失败。job 的平台覆盖 MUST 由实际检查决定。平台无关的前端质量检查 MUST 仅在 Linux 执行一次，macOS / Windows 的前端构建覆盖 MUST 由 Rust 矩阵分片的 Tauri 上下文构建保留。前端 job 显示名 MUST 为 `Frontend (Linux)`。

#### Scenario: CI 检查名不泄露 runner label

- **WHEN** Rust 的三平台 CI 矩阵与 Frontend 的 Linux CI 矩阵运行
- **THEN** 检查名分别按 job 类型与平台显示（例如 `Rust (macOS)`、`Frontend (Linux)`），且不显示 `xcode-27`、`ubuntu-latest` 或 `windows-latest`

#### Scenario: 前端矩阵被收敛为单平台

- **WHEN** 一次改动把前端质量检查收敛为只在 Linux 上执行，且 macOS / Windows 的前端构建仍由 Rust 矩阵分片执行
- **THEN** 结构门禁通过；若收敛后前端 job 的显示名丢失平台标识，或 Rust 矩阵分片不再构建前端，结构门禁失败并指出缺口
- **AND** 前端质量检查包含 `format:check` / `lint` / `typecheck` / `vitest` / `build`，运行在平台无关的 jsdom 与 Node 工具链上，MUST NOT 为 macOS / Windows 重复建立前端质量 job。

#### Scenario: 发布构建检查名不泄露 runner label

- **WHEN** macOS、Windows、Linux 发布构建矩阵运行
- **THEN** 检查名分别显示 `Build (macOS)`、`Build (Windows)`、`Build (Linux)`，而 runner label 只用于执行环境选择

#### Scenario: Runner label 更新不改变平台检查名

- **WHEN** 某平台的 runner label 被替换，但该矩阵的平台映射保持正确
- **THEN** 该平台面向维护者的检查名保持不变

#### Scenario: 缺失或错误的平台映射被门禁拒绝

- **WHEN** CI 或发布矩阵缺少某受支持平台条目，或平台标识映射到错误的 runner
- **THEN** 对应 workflow 结构门禁以非零状态失败并指出不满足的平台映射

### Requirement: 代码与抽象规模上限

单个源文件 MUST NOT 超过 1000 行；超过 MUST 拆分。生成代码、产品原型与编译产物除外。单一公开接口 MUST NOT 超过 6 个方法；超过 MUST 按调用方能力拆分。确需保留的超限项 MUST 显式登记在白名单中，白名单 MUST 只减不增。

#### Scenario: 新增超限文件或接口

- **WHEN** 新增或扩展出一个超过上限的源文件或公开接口，且未登记在白名单
- **THEN** 规模门禁失败并指出该文件或接口

#### Scenario: 白名单被扩大

- **WHEN** 一次改动向白名单新增条目
- **THEN** 门禁失败；收缩白名单则通过

#### Scenario: 拆分保持公共入口稳定

- **WHEN** 一个超限文件或接口被拆分
- **THEN** 既有调用方无需修改其导入路径或调用形式

### Requirement: 跨边界契约的生成与漂移守卫

跨边界调用的命令契约 MUST 由生成器产出并纳入版本控制，且 MUST 有漂移门禁保证手工声明与生成物一致。每个跨边界命令的返回值 MUST 是具体类型；MUST NOT 以未知类型或动态对象作为返回值契约。

#### Scenario: 手工契约与生成物不一致

- **WHEN** 手工维护的调用契约与生成物不一致
- **THEN** 漂移门禁失败

#### Scenario: 命令返回未知类型

- **WHEN** 某个跨边界命令的返回值契约仍是未知类型
- **THEN** 契约门禁失败并列出该命令

#### Scenario: 命令返回值变化

- **WHEN** 某个命令的参数或返回类型发生变更
- **THEN** 生成物随生成器更新，调用点因类型检查失败而必须同步调整

### Requirement: 构建纯净性、门禁可执行性与工具链一致

仅用于测试的替身、桩与测试数据库 MUST 以条件编译或特性开关门控，MUST NOT 进入默认生产构建。核心门禁集 MUST 在持续集成中执行，并 MUST 能在干净检出上直接运行；发布门禁 MUST NOT 依赖仓库之外的手工产物。持续集成与本地构建 MUST 使用仓库钉住的同一工具链版本，使构建可复现。

#### Scenario: 测试替身进入默认构建

- **WHEN** 默认构建的产物中包含仅用于测试的替身或桩
- **THEN** 构建纯净性门禁失败并指出该文件

#### Scenario: 干净检出上运行发布门禁

- **WHEN** 在一个刚克隆且未做过任何手工准备的检出上运行发布门禁
- **THEN** 门禁能完整执行，不因缺少仓库外文件而中止

#### Scenario: 核心门禁未接入持续集成

- **WHEN** 核心门禁集未被持续集成执行
- **THEN** 该缺口被视为交付阻断项，而不是可接受状态

#### Scenario: 持续集成使用与仓库钉住不同的工具链

- **WHEN** 持续集成安装并激活的编译器版本与仓库钉住的版本不一致
- **THEN** 该不一致被指出并对齐到仓库钉住的版本，避免出现"本地钉住、持续集成浮动"而削弱可复现构建

### Requirement: 跨边界调用的失败必须被处理

界面层 MUST 显式处理跨边界调用的失败：要么向用户呈现可理解的反馈，要么上报到可观测通道；MUST NOT 静默丢弃。调用点 MUST 能区分"需要结果"与"不等待结果"两种意图，后者也 MUST 以显式方式吞掉并记录错误，而不是以裸丢弃表达。

#### Scenario: 跨边界调用失败但无人知晓

- **WHEN** 一次跨边界调用失败，包括调用的命令或处理器不存在
- **THEN** 用户看到可理解的反馈，或该失败被记录；MUST NOT 出现"用户点了但毫无反应且没有任何记录"

#### Scenario: 以不等待结果的方式发起调用

- **WHEN** 调用点不需要该调用的结果
- **THEN** 写法必须显式表达已吞掉错误；裸丢弃失败的门禁拒绝该写法

### Requirement: 应用状态的单一原语与模块公开入口

应用状态 MUST 通过统一的共享原语暴露，保持一致的订阅与快照契约；MUST NOT 用模块级可变全局状态作为跨模块状态载体。每个功能模块 MUST 通过公开入口暴露对外契约，跨模块引用 MUST 只指向公开入口；测试基建 MUST NOT 依赖功能模块的内部文件。

#### Scenario: 新增状态模块引入第二种订阅契约

- **WHEN** 新增一个状态模块，而它具有与既有共享原语不同的订阅或快照契约
- **THEN** 门禁失败并指出现有原语；新增状态必须复用既有原语

#### Scenario: 跨模块引用内部文件

- **WHEN** 一个功能模块引用了另一功能模块的内部文件而非其公开入口
- **THEN** 门禁失败并指出该引用

#### Scenario: 测试基建依赖功能模块内部

- **WHEN** 测试基建或测试初始化代码直接引用功能模块的内部文件
- **THEN** 门禁失败；该能力必须由公开入口或共享原语提供

### Requirement: OpenSpec change 必须在创建 Pull Request 前同步并归档
每项通过 OpenSpec 管理的变更 MUST 在创建 Pull Request 前完成实现任务和规定验证。存在 delta spec 时 MUST 先将其同步到对应主规格并验证同步结果，然后归档 change；没有 delta spec 时 MUST 在创建 Pull Request 前归档 change。未归档的 change MUST NOT 进入 Pull Request 创建阶段。

#### Scenario: 存在 delta spec 的变更准备提交 Pull Request
- **WHEN** OpenSpec change 的实现任务和规定验证均已完成且存在 delta spec
- **THEN** 维护者先同步 delta 到主规格并验证，再归档 change，之后才创建 Pull Request

#### Scenario: 没有 delta spec 的变更准备提交 Pull Request
- **WHEN** OpenSpec change 的实现任务和规定验证均已完成且没有 delta spec
- **THEN** 维护者先归档 change，之后才创建 Pull Request

#### Scenario: change 尚未归档
- **WHEN** 维护者准备创建 Pull Request 但对应 OpenSpec change 仍在活动目录
- **THEN** 交付流程要求先完成必要的规格同步和归档，Pull Request 模板明确提示该状态

### Requirement: 归档与文档一致性

变更归档前 MUST 确认其任务已全部完成；确需遗留的任务 MUST 显式登记为延期或从范围中移除，MUST NOT 在未勾选状态下静默归档。面向维护者的架构与模块说明 MUST 只引用真实存在的模块、入口或检查；文档与实现不一致 MUST 在审查阶段被修正。

#### Scenario: 存在未完成任务时归档

- **WHEN** 一次变更仍含未勾选任务而尝试归档
- **THEN** 归档被拒绝，并指出未完成的任务项

#### Scenario: 文档引用不存在的模块

- **WHEN** 架构说明或模块注释引用了仓库中不存在的模块、目录或入口
- **THEN** 该不一致被指出并修正，使说明与实现一致

### Requirement: 代码变更的规格复核与残留清理

涉及生产代码、架构边界或跨边界契约的 OpenSpec change MUST 在 design 与受影响 capability spec 中记录适用的代码规范和架构规范、所属层级、依赖方向、兼容性影响及可执行验证命令。实现前 MUST 基于当前 HEAD 复核规格与实现；审计数值、模块路径和行为结论 MUST 可由命令重跑，不得把已失效的快照当作施工前提。重构或迁移完成后 MUST 清理被替代的实现、无定义模块之外消费者的导出、失效测试替身与不再被解析的登记资产；确有保留必要时 MUST 记录消费者或白名单理由。

#### Scenario: 新增或修改生产代码

- **WHEN** 一个 change 新增或修改生产代码、架构边界或跨边界契约
- **THEN** 其 design 与受影响 capability spec 明确列出适用规范、层级和依赖方向、兼容性影响、验证命令及待清理残留；缺少任一项不得进入实施

#### Scenario: 规格与当前实现不一致

- **WHEN** 实施前复核发现规格中的行为、路径、数量或架构结论与当前 HEAD 不一致
- **THEN** 先以可复跑证据修正规格和任务，再实施代码；不得按过期结论施工

#### Scenario: 重构后存在残留实现

- **WHEN** 新实现已替代旧实现，而旧模块、导出、测试替身或登记资产不再有有效消费者
- **THEN** 该残留被删除，或以明确消费者与保留理由登记；引用检查、静态检查和相关测试证明结果一致

### Requirement: CI 执行分层与结构完整性

CI MUST 按事件分层。默认检查不得同时从 PR 与 `main` 消失，唯一的按需例外是 task 12.5 及其产物，手动入口 MUST 保留。PR MUST 跑 Linux workspace 的格式、Clippy、全量测试、registry、static 和各平台 Gate；`main` MUST 补跑 Windows/macOS 全量测试、格式、Clippy 及 coverage。各平台 Gate 在 PR 上 MUST 编译并测试平台代码。除覆盖条件不同或作为前置输入外，同一检查 MUST NOT 重复执行。场景委托 MUST 显式登记且可定位。结构门禁 MUST 核验事件分层、测试分片、缓存形态及写入条件、性能测量入口、task 与 section 覆盖、注入证明边界和文档忽略清单。

#### Scenario: PR 与 main 的分层覆盖

- **WHEN** 一次 Pull Request 运行持续集成
- **THEN** Linux 的 `fmt` / `clippy`、Linux 全量 workspace 测试与各平台 Gate 实际执行；Windows / macOS 的全量 workspace 测试、`fmt` 与 `clippy` 可以跳过
- **WHEN** 同一变更推送到 `main` 后运行持续集成
- **THEN** Windows / macOS 的全量 workspace 测试、`fmt` 与 `clippy` 实际执行，而不是保持 skipped

#### Scenario: 检查从 PR 与 main 同时消失

- **WHEN** 某个默认检查（不包括明示按需的 task 12.5）在 Pull Request 上被跳过，且 `main` 上也没有执行它的 job 或 step
- **THEN** 结构门禁失败并指出该检查，而不是把分层当作删除检查的通道
- **AND** 除明示按需的 task 12.5 外，在 PR 跳过的任何默认检查 MUST 在 `main` 真实执行并由结构门禁断言。

#### Scenario: 已被其他 job 覆盖的检查被重复执行

- **WHEN** 某个 job 重新加入一条已被其他 job 在相同平台、相同 checkout 上执行的检查（例如在 `release-gate` 重新加入完整 `cargo test --workspace --all-targets --all-features`）
- **THEN** 结构门禁失败并指出该重复步骤，而不是让配额继续被同一份检查消耗两次
- **AND** 只有再次执行覆盖了不同平台、feature 形态或运行环境时才允许重复。供其他检查使用的前置构建不算重复门禁，其失败阻断该 job 的真实检查，例如 Rust 分片为 `generate_context!` 构建的 `apps/desktop/dist`。

#### Scenario: 同一 job 内重复执行同一测试套件

- **WHEN** 一个 job 内的两个 task gate 以同一形态运行同一个测试套件，且其中一份缺少另一份的 skip 防护或运行环境准备
- **THEN** 较弱的一份 MUST 被删除；结构门禁 MUST 断言该套件在该 job 内只被一份 gate 运行

#### Scenario: 场景委托指向不存在的 gate

- **WHEN** 某个场景声明 `delegatedTo: "workspace-test"` 或 `"frontend-test"`，但 `ci.yml` 中不存在对应的完整测试命令
- **THEN** 结构门禁失败并指出该委托 gate，而不是让场景以「已委托」之名跳过
- **AND** 委托 MUST 由场景登记项显式声明，不得从命令形态推断。默认执行的委托 gate MUST 在 `ci.yml` 有可定位且与场景登记域一致的命令。`workspace-test` 对应 Linux `rust` job 的 `cargo test --workspace --all-targets --all-features`，`frontend-test` 对应 `frontend` job 的完整 Vitest 套件。

#### Scenario: task 分片遗漏或重复

- **WHEN** 各 task 分片的 task 列表并集不等于全部未归档且有 CI 执行位置的 task，或某个 task 同时出现在两个分片
- **THEN** 结构门禁失败并指出缺失或重复的 task

#### Scenario: 归档 task 仍被要求执行

- **WHEN** 某个 task 被标记 `archived: true`，但其 manifest 归档理由没有指出承载其断言的 gate，或该 gate 在 `ci.yml` 中不存在
- **THEN** 结构门禁失败并指出该 task 与缺失的承载 gate
- **AND** 标记 `archived: true` 的 task MUST NOT 被要求出现在任务分片中。其断言 MUST 由真实执行的 workspace test、frontend test 或平台 Gate 承载，manifest 的归档理由 MUST 指出该 gate。

#### Scenario: governance section 无执行位置

- **WHEN** `ci-governance.mjs` 声明的某个 section 在 `ci.yml` 中没有执行位置
- **THEN** 结构门禁失败并指出该 section，而不是让该段检查静默不执行
- **AND** governance 的每个 section MUST 在 `ci.yml` 中有执行位置。场景委托或显式手动递延 MUST 指向真实执行的 gate，并区分默认自动执行与仅可手动执行。

#### Scenario: coverage 在 PR 上被跳过

- **WHEN** coverage 步骤被移到 main-only，但 `main` 上没有执行 `--sections=coverage` 的步骤，或其 PR 跳过条件缺失
- **THEN** 结构门禁失败并指出 coverage 的缺失执行位置或错误分层
- **AND** coverage MAY 在 PR 跳过，MUST 在推送到 `main` 时执行。结构门禁 MUST 验证 main-only 执行条件与命令。PR 的 registry 与 static 检查仍须执行。

#### Scenario: CI 结构被重命名或移动

- **WHEN** 承载 task 分片、governance section 或平台 Gate 的 job / step 被删除、重命名或移动，导致结构断言无法定位它
- **THEN** 结构门禁失败并指出缺失的 job / step

#### Scenario: main 上的 workspace 测试分片覆盖

- **WHEN** 一次推送到 `main` 的持续集成运行 Rust 矩阵
- **THEN** macOS / Windows 的每个测试分片都实际执行，且各分片包列表的并集等于全部 workspace 包
- **AND** Windows / macOS 的全量 workspace 测试 MAY 按包分片执行。分片只能在 PR 跳过，全部 MUST 在 `main` 真实执行。合并为一个 `--workspace` 分片时，包并集 MUST 保持不变。

#### Scenario: 分片遗漏 workspace 包或在 main 上被跳过

- **WHEN** 某个测试分片的包列表被删减，或某个分片在 `main` 上被跳过，导致分片并集不再覆盖全部 workspace 包
- **THEN** 结构门禁失败并指出未覆盖的包或未执行的分片

#### Scenario: clippy 收窄到单个包

- **WHEN** 某平台的 `clippy` 以单包选择或非 workspace 形态执行，或 main 上的 macOS / Windows `clippy` 被删除
- **THEN** 结构门禁失败并指出该平台，而不是把覆盖收缩当作分片优化
- **AND** 三平台的 Clippy MUST 使用 workspace 形态。Linux 在 `rust` job 的 `workspace` 分片执行，macOS / Windows 在 main-only 的 `rust-desktop` job 执行。

#### Scenario: rust 矩阵缓存写者形态与缓存不一致

- **WHEN** 某个写入共享缓存的 `rust` 或 `rust-desktop` 分片在保存缓存之前执行了与缓存 key 固定形态不一致的 cargo 调用（例如 `clippy` 位于 `Test` 之后，或出现 `--lib` 等不同 target 选择）
- **THEN** 结构门禁失败并指出该分片与不一致的 cargo 形态
- **AND** 写入共享缓存的 `rust` 与 `rust-desktop` 分片最后一条构建型 cargo 调用 MUST 使用缓存 key 对应的形态。Linux `workspace` 及 macOS / Windows `desktop` 分片均为 `cargo test --workspace --all-targets --all-features`。之后 MAY 执行同形态的 `-- --list`，保存前不得执行不同 feature、target 选择或 check 形态的 cargo 调用。
- **AND** macOS 完整打包的 release 产物 MUST 使用独立 key `macos-desktop-release`，固定形态为 release profile 的 `tauri build --bundles app --target aarch64-apple-darwin`。不得与 debug workspace 测试缓存混用，也不得在同一 job 内以多个缓存步骤重复归档 `target/`。该 key 仅由 `main` 写入，结构门禁 MUST 断言写者、读者与形态。

#### Scenario: governance-static 的 job 私有缓存不受形态约束

- **WHEN** `governance-static` 以 coverage 插桩形态作为其最后一次**构建型** cargo 调用并保存到 `governance-static` 缓存 key
- **THEN** 该 job 不因形态与 `rust` 矩阵分片不同而失败；结构门禁确认该 key 只被 `governance-static` 与定时依赖审计 workflow 读取，没有任何 `rust` 矩阵分片或其他 job 以它为读者

#### Scenario: Linux runner 更新预装工具链

- **WHEN** runner 更新预装的默认 Rust，而 Echo 项目钉住的工具链、编译环境与依赖均未改变
- **THEN** 两组 Linux Rust 缓存均不因预装版本变化更换缓存键；配置缺失或位置错误被结构门禁阻断，Pull Request 仍不得写入缓存
- **AND** `linux-workspace` 与 `governance-static` 两组 Linux Rust 缓存 MUST 使用只含项目钉住工具链的专用 Rustup home。各组读写方 MUST 在安装工具链与恢复缓存前使用同一配置，缓存身份继续区分真实的工具链、编译环境与依赖变化，仅由 `main` 写入。结构门禁 MUST 验证共享配置与步骤顺序。

#### Scenario: Pull Request 写入缓存

- **WHEN** 非 `main` 的 run 中任一 job 的缓存步骤允许保存缓存
- **THEN** 结构门禁失败并指出该 job，而不是让 PR 缓存继续占用配额

#### Scenario: 性能场景从 PR 与 main 同时消失

- **WHEN** 默认 CI 执行，或有人删掉定时/手动入口的实际计时命令
- **THEN** 默认 workspace 保留导入、收藏与歌单行为测试；独立入口遗漏命令会被结构门禁阻断
- **AND** 导入可见性、持久化保存确认与歌单维护的快速正确性测试 MUST 在 PR 与 `main` 的 workspace 测试执行。独立定时及手动入口 MUST 在 Release 下运行 1,000 与 10,000 首规模，分别记录收藏、创建歌单、添加及移除成员的命令和目录提交耗时。区分收藏同步投影与歌单后台投影，无后台阶段 MUST 标为不适用。四类命令 p95 在两种规模 MUST 严格小于 50 ms。

#### Scenario: PR 仅修改已审核的样式或说明文档

- **WHEN** 一次已触发的默认 CI 处理只改样式的 PR
- **THEN** 仍运行 workspace 正确性；重型计时与 task 12.5 不进入默认 CI，文档路径仍按原规则处理

#### Scenario: PR 性能相关性无法排除或触发 main CI

- **WHEN** 默认 Release gate 运行而未执行独立计时
- **THEN** 两条本地编辑时延场景明确记为未运行，并从通过分母扣除；不得由默认性能 job 虚报通过
- **AND** 结构门禁 MUST 验证本地编辑计时的执行入口与 Release 报告选项。

#### Scenario: 性能场景与 task gate 共享 job 时保存缓存

- **WHEN** 重型本地编辑计时被重新加入默认 job 或独立计时写入共享 Rust 缓存
- **THEN** 结构门禁失败并指出该配置

#### Scenario: 注入证明套件被重新加回 PR

- **WHEN** `ci.yml` 中任一 job 的步骤执行 `injection-suite.mjs`
- **THEN** 结构门禁失败并指出该 job，而不是让门禁自身的 mutation 测试重新占用 PR 配额
- **AND** 注入证明套件 MAY 作为本地命令维护，结构门禁 MUST 保留对 proof 登记的静态校验。

#### Scenario: 纯文档 PR 触发全量 CI

- **WHEN** `paths-ignore` 清单新增或删除了条目，或包含一个门禁输入文件
- **THEN** 结构门禁失败并指出该条目，而不是让文档提交继续消耗全量 CI 或让门禁输入被跳过
- **AND** 纯文档变更 MAY 通过 `paths-ignore` 跳过 CI。忽略清单 MUST 固定为已审计集合，不得包含门禁输入，例如 `docs/traceability.md`、`docs/acceptance/PRD-matrix.md`、`docs/LOGGING.md`、`docs/native-attestation-playbook.md`，以及被 gate 读取的 `README.md`、归档 OpenSpec 证据与 `artifacts/` 记录。

#### Scenario: 50k 基准仅按需执行

- **WHEN** 默认 PR 或 main CI 运行
- **THEN** 不执行 task 12.5 或同等 50k 基准、不上传其产物；release gate 将 LE-R07-S01 精确记为未运行的手动递延，不计入通过或由默认 job 覆盖

- **WHEN** 用户手动触发 50k benchmark 流程或显式运行本地 task 12.5
- **THEN** 运行原真实 50k 测量并检查原预算，生成同格式 JSON；手动 GitHub 流程在缺失产物时失败并在成功时上传

- **WHEN** 删除手动入口、增加非手动触发、删掉命令或上传，或将 benchmark 重新加入默认 CI
- **THEN** 治理结构门禁失败

### Requirement: 公开错误类型可进入错误链

从公开函数返回的错误类型 MUST 实现 `Display` 与 `std::error::Error`，使调用方能够以 `?` 传播、向用户呈现原因，并把它接入既有错误链。错误类型 MUST 保持可穷举匹配的既有形态（具体枚举而非不透明包装），MUST NOT 为了满足该要求而改为字符串或动态错误。

`Display` 文本 MUST 说明失败的语义类别，MUST NOT 只重复类型名，也 MUST NOT 包含敏感数据。该要求适用于共享 Core 中跨 crate 可见的领域错误；仅在同一模块内使用的内部错误不受此约束。

#### Scenario: 领域错误从公开函数返回

- **WHEN** 一个共享 Core 的公开函数以领域错误枚举失败，调用方希望用 `?` 把该失败并入自己的错误类型
- **THEN** 该领域错误实现 `std::error::Error` 与 `Display`，可直接被传播与呈现，无需调用方逐变体手写映射

#### Scenario: 新增变体时下游编译失败

- **WHEN** 一个已被调用方匹配的公开错误枚举新增变体
- **THEN** 下游必须显式处理新变体，MUST NOT 因错误类型被包装成不透明字符串而静默漏处理

#### Scenario: 错误文本不泄露敏感信息

- **WHEN** 领域错误被记录到日志或展示给用户
- **THEN** `Display` 输出只说明失败类别，不包含配对码、凭据、绝对路径或文件内容

### Requirement: 已归档门禁与本地临时产物的清理

已归档 task gate 在断言由其他检查承载且无任何执行引用时，脚本 MUST 从工作树移除。仍有执行消费者的脚本 MUST 保留，并在治理清单中记录消费者与理由。归档状态、治理清单与 CI 配置的说明 MUST 一致且无悬空路径。清理 MUST NOT 改变 CI 实际检查集合、平台覆盖或断言强度。本地临时产物 MUST NOT 登记为交付资产或计入覆盖。本地清理 MUST NOT 删除被版本控制跟踪的验收资产。可复跑引用检查及治理门禁 MUST 证明移除项无执行引用、保留例外有消费者、清单与配置无悬空路径。

#### Scenario: 归档且无执行引用的脚本被移除

- **WHEN** 某 task 标记为 archived，其验证命令不被持续集成、治理 runner 或注入治理证明中的任何执行入口引用
- **THEN** 该 task 对应的门禁脚本从交付工作树移除，且实际执行的检查集合保持不变

#### Scenario: 归档但仍有消费者的脚本被保留

- **WHEN** 某 task 标记为 archived，但其门禁脚本仍被结构门禁或注入治理证明作为防回归消费者引用
- **THEN** 该脚本保留，治理清单记录其消费者与保留理由，不因归档状态被删除
- **AND** 结构门禁和注入治理证明之外的实际执行入口也属于必须保留的消费者。

#### Scenario: 清单或配置指向已移除脚本

- **WHEN** 某脚本已移除，而治理清单的验证命令或持续集成配置的说明仍引用该路径
- **THEN** 引用检查或治理门禁失败并指出该悬空路径，而不是让清单静默保留死条目

#### Scenario: 清理误删仍执行的检查

- **WHEN** 一次归档清理移除了仍被持续集成执行、或仍被其他检查委托的门禁脚本
- **THEN** 治理门禁因检查集合变化而失败，并指出缺失的检查
- **AND** 仍在执行或仍被委托的检查 MUST NOT 因归档清理而消失，清理前后的平台覆盖与断言强度一致。

#### Scenario: 本地临时产物被当作交付资产

- **WHEN** 构建输出、工具临时文件或一次性草稿被登记为验收资产或计入门禁覆盖
- **THEN** 该资产被判定为未生效并列出处置清单，不计入检查覆盖

#### Scenario: 本地清理删除被版本控制的验收资产

- **WHEN** 本地清理操作删除了被版本控制跟踪的验收资产
- **THEN** 该删除被视为越界，资产必须恢复，且清理范围只限于被忽略的本地产物

#### Scenario: 清理结果无法复跑证明

- **WHEN** 归档清理完成后，无法用可复跑检查证明待移除资产无执行引用、保留例外有消费者或清单无悬空路径
- **THEN** 该清理不被视为完成，治理验证失败并指出未证明的项

### Requirement: macOS 完整打包使用独立的 release 形态缓存

macOS 完整打包 MUST 使用与 debug 形态隔离的 release 缓存 key 保存构建产物。该 key MUST 只由 macOS 平台 Gate 读写，MUST 只在 `main` 上写入；Pull Request MUST 只读取 `main` 写入的条目，MUST NOT 保存任何条目。缓存命中 MUST NOT 改变门禁语义：release 构建步骤、1.9、1.10、9.7 与严格嵌入前端校验 MUST 每次真实执行，MUST NOT 以「产物来自缓存」为由跳过。

仓库缓存总量 MUST 保持低于平台上限。缓存键中环境哈希已非当前环境的条目不可达，MUST 在写入新条目前清理，MUST NOT 依赖平台的自动淘汰来腾出空间：淘汰是全仓库最久未访问优先，可能连带删除仍被读取的条目。

#### Scenario: Pull Request 命中 release 缓存

- **WHEN** 一个 Pull Request 运行 macOS 平台 Gate，且 `main` 已写入对应的 release 缓存条目
- **THEN** Gate 恢复依赖产物并只重编工作区 crate 与最终链接，1.9、1.10、9.7 与严格嵌入前端校验仍然真实执行

#### Scenario: Pull Request 不写缓存

- **WHEN** 任意 Pull Request 运行 macOS 平台 Gate
- **THEN** 该 job 不保存任何缓存条目，只读取 `main` 写入的 release 缓存条目

#### Scenario: release 缓存被改回 debug 形态

- **WHEN** macOS 平台 Gate 的缓存步骤被改回 debug 形态的 workspace 测试 key，或该 key 被其它 job 读写，或同一 job 内出现第二个 Rust 缓存步骤
- **THEN** 结构门禁失败并指出该 job 或该 key，而不是让 release 构建继续每次从零开始

#### Scenario: 缓存配额逼近上限

- **WHEN** 仓库缓存条目总量逼近平台上限
- **THEN** 过期且不可达的条目被清理后再写入新条目，而不是让平台自动淘汰仍被读取的条目

### Requirement: 保守分层 macOS 完整打包且严格检查真实发布包

macOS Platform job MUST 保持稳定命名。只有完整 PR 差异能证明所有变更均为已审核的非打包输入路径上的既有普通文件内容改动才 MAY 跳过完整打包，并 MUST 明示未运行，而非判为检查通过。main、审计不充分、未知或混合改动 MUST 执行。macOS Native libmpv smoke MUST 独立执行。执行全包时 MUST 保留 1.9、1.10、9.7 和严格嵌入前端检查。

发布流程 MUST 在发布前检查最终要上传的实际 DMG，并将其中 App 于只读环境下用于签名、文件关联、运行交接、原生依赖和匹配 dist 的嵌入前端检查。验证过程 MUST NOT 重建、重签或验证另一个 App 代替实际产物；不存在、无法启动、签名失败、缺少本轮 dist、非嵌入或旧前端 MUST 失败。测试 launch MUST 隔离 App 数据。

#### Scenario: 仅修改确定无合包影响的文件

- **WHEN** 完整 PR 差异只修改已经审核的既有普通非打包构成文件
- **THEN** 全包步骤及其报告上传不执行，job 报告 skip，独立 native smoke 保留

#### Scenario: 无法证明可以跳过完整打包

- **WHEN** main、未知或混合路径、打包输入变化、异常/无效 Git 数据、重命名、增加或删除出现
- **THEN** 全包准备、构建、原生与前端校验、报告仍然执行

#### Scenario: 真实发布包验收失败

- **WHEN** 实际发布 DMG 或其中 Echo.app 缺失、签名无效、严格嵌入校验失败、文件交接失败或 native gate 失败
- **THEN** 阻断发布，不用重新构建、重签或邻近 staged App 兜底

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
