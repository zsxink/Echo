# Echo — 本地音乐播放器 设计规格

> 状态：已批准（2026-08-01）
> 来源：`/grill-me` 结构化访谈的 12 项决定，全部由用户拍板
> 角色分工：用户出判断和取舍，AI 出代码/审查/文档

---

## 1. 定位

一个**本地优先**（local-first）的多平台音乐播放器，自用软件、无账号体系。

- 核心价值：本地曲库 + 内置封面/歌词展示 + 歌单；局域网主设备多端同步属于二期。
- 平台矩阵（按优先级）：
  1. 桌面：macOS / Windows / Linux（Tauri 2 + React + TypeScript + Vite）
  2. 移动：Android / iOS（Flutter + Rust Binding），**iOS 最后做**

---

## 2. 架构与技术栈

```
┌─────────────────────────────────────────────┐
│        桌面 UI（Tauri 2 + React + TypeScript） │
│            播放层: 桌面 mpv                    │
└───────────────┬─────────────────────────────┘
                │ 同一进程内 / Tauri commands、events
┌───────────────▼─────────────────────────────┐
│            Rust Core（纯逻辑，全平台通用）      │
│  · SQLite 曲库 · 资料库扫描 · 标签解析(lofty)    │
│  · blake3 哈希 · 元数据覆盖层 · 同步基础数据形状 │
│  · 版本化对象资料 · 墓碑删除                    │
└───────────────┬─────────────────────────────┘
                │ flutter_rust_bridge → Dart；必要时 UniFFI → Kotlin / Swift
┌───────────────▼─────────────────────────────┐
│       移动端: Flutter + media_kit (libmpv)    │
│       Android 通知栏/锁屏/后台播放; iOS 最后   │
└─────────────────────────────────────────────┘
```

**铁律：音频播放永不进 Core。** 桌面用 mpv，移动用 media_kit。Core 保持纯逻辑，使其可经 Tauri 或移动端 Binding 复用。

### 2.1 技术选型

| 范围                                  | 选型                      | 责任与理由                                                           |
| ------------------------------------- | ------------------------- | -------------------------------------------------------------------- |
| 桌面应用壳                            | Tauri 2                   | 打包 macOS、Windows、Linux，并以 Rust 直接调用 Core。                |
| 桌面 UI                               | React + TypeScript + Vite | 构建曲库表格、虚拟列表、搜索、播放状态和浮层等高交互界面。           |
| 共享业务核心                          | Rust workspace            | 承担 SQLite 资料库、扫描、索引、同步和冲突裁决；不依赖 UI 或播放器。 |
| 桌面播放                              | mpv / libmpv              | 由桌面适配层管理播放、队列和事件，不进入共享 Core。                  |
| 移动应用                              | Flutter + media_kit       | 后续实现 Android 与 iOS 的原生体验及后台播放。                       |
| Flutter 与 Rust 通信                  | flutter_rust_bridge       | 直接生成 Dart ↔ Rust 桥接；不把 Pigeon 作为 Rust Core 的主 Binding。 |
| 原生 Kotlin / Swift Binding（如需要） | UniFFI                    | 仅在未来需要直接提供 Android 或 iOS 原生接口时生成。                 |

### 2.2 Rust Core 的依赖边界

| 能力                         | 推荐依赖                                    |
| ---------------------------- | ------------------------------------------- |
| 异步、局域网 HTTPS（仅二期） | `tokio`、`reqwest`、`rustls`                |
| 音乐标签与封面解析           | `lofty`                                     |
| 内容哈希                     | `blake3`                                    |
| 数据模型与 JSON              | `serde`、`serde_json`                       |
| 本地资料库                   | `rusqlite` + SQLite（启用 FTS5）            |
| UUID 与时间                  | `uuid`、`time`                              |
| 临时文件与原子写入           | `tempfile`                                  |
| 错误分层                     | `thiserror`（库边界）、`anyhow`（应用边界） |

Core 不引入 Tauri、mpv、Flutter、HTTP 或发现协议依赖。一期不装配同步网络客户端；二期桌面端由 `echo-sync` 提供 LAN HTTPS、发现与客户端/服务端适配，并经 Core 端口访问同步用例。S3/WebDAV 不属于二期局域网范围。对象存储采用独立协议和适配器，复用 Core 的资料库提交边界。

### 2.3 仓库结构

```text
apps/
  desktop/        # Tauri 2 + React + TypeScript UI
  mobile/         # Flutter（第三、四期）
crates/
  echo-core/      # 模型、用例端口、SQLite 资料库与同步持久化适配器
  echo-sync/      # LAN 协议、发现/配对、客户端/服务端与资源传输
  echo-object-store/ # S3 对象存储适配器，通过 Core 端口接入
  echo-desktop/   # Tauri 命令、事件与 mpv 适配

apps/desktop/
  src/             # React/TypeScript presentation and feature modules
  src-tauri/       # Tauri application shell, permissions, packaging and native assets
```

`echo-sync` 承担局域网协议边界：LAN HTTPS、发现与配对、客户端/服务端、同步传输及资源传输；它通过 `echo-core` 定义的 application ports 访问用例，不拥有 Core 的 SQLite schema 或事务。`echo-core` 的 SQLite 同步适配器位于 `infrastructure/sqlite/sync/`，由 `SqliteDatabase`、writer actor 与事务协调器统一承载。桌面壳层负责装配 `echo-sync` adapter 与 Core ports，不把传输表示暴露给 React 或 Core domain。

`apps/desktop/src-tauri` 属于桌面平台壳层：它负责 Tauri 装配、权限与原生资源，
不得承载 Core 领域规则；这些规则仍由 `crates/echo-core` 提供。

#### 当前桌面运行时的依赖与所有权

```text
React 主窗口 / 刘海窗口
  │ Tauri commands / events / asset protocols
  ▼
echo-app (apps/desktop/src-tauri，平台组合根)
  ├─► echo-desktop (桌面运行时、IPC DTO、播放器与平台适配)
  │      └─► echo-core
  ├─► echo-sync (配对、发现、传输，可按 feature 装配)
  │      └─► echo-core (同步应用端口)
  ├─► echo-object-store (S3 签名、传输与条件请求)
  │      └─► echo-core (对象存储应用端口)
  └─► echo-core (组合根装配)

echo-core：application → domain；infrastructure 实现 application ports
```

| 概念 | 持有者 / 权威来源 | 跨边界方式 |
| --- | --- | --- |
| 导航、应用弹层 | React `app/useAppShell.ts` | `App.tsx` 组装页面与交互 |
| 播放会话、队列、音频输出 | `echo-desktop` 的播放器协调器与 actor，libmpv 负责音频输出 | IPC 命令和事件，React `player/playerStore.ts` 保存渲染快照 |
| 曲库身份、扫描、编辑与查询 | `echo-core` 的 domain / application，SQLite adapter 持有 schema、迁移及写入协调 | application ports，桌面桥接与同步适配器通过各自契约调用 |
| 曲库计数及前端查询刷新 | React library 模块读取后端投影，`libraryCounts.ts` 持有计数快照 | 曲库变更事件触发读模型更新 |
| 持久化协议与历史兼容 | `echo-core` 的 library commit / recovery 与 SQLite projection | 以 `library-durability-protocol.md` 及对应 OpenSpec 为准，逐写入路径核对 |
| IPC 类型 | `echo-desktop/src/ipc` 的 Rust DTO 与生成器 | `apps/desktop/src/ipc/ipc-types.generated.ts` 是生成产物 |
| 自建对象存储 | `echo-object-store` 实现 Core 的 `VersionStore`，独立处理 HTTPS 证书验证、S3 SigV4 请求签名和条件读写 | 仅通过 Core 端口交换已核验的版本与资源，禁止依赖局域网和桌面层 |
| 局域网信任与同步 | `echo-sync` 定义协议、配对和传输，Tauri 壳层持有同步运行时和重试并装配平台凭据，Core 持有业务同步持久化 | 版本化协议、配对及 Core 应用端口 |
| 界面样式与术语 | 视觉事实来源为 `docs/prototype/echo-desktop-player.html`，术语见 `docs/interface-terminology.md`，主题定义见 `docs/theme-customization.md`；运行时样式由 `apps/desktop/src/styles/` 提供 | 语义 token、CSS 自定义属性与原型漂移门禁 |
| 配置、日志和错误 | Cargo / pnpm / Tauri 的各自组合边界，Core 的分层错误，`LOGGING.md` 的诊断与隐私规则 | 平台与语言边界各自转换错误 |
| 构建与约束 | Cargo、前端工具配置和 `scripts/verify` 登记表 | `.github/workflows` 按平台与检查段运行 |

### 2.3.1 对象存储同步边界

对象存储采用独立于局域网的版本化协议。Core 持有身份映射、合并、批次回执、增量计划及恢复规则。

`echo-object-store` 通过 Core 端口提供 S3 条件请求、分页和资源传输。桌面组合根管理安全凭据、事件触发的单轮任务及取消。

S3 适配器仅连接已配置的 HTTPS 源站、桶及专用前缀，支持路径寻址和虚拟主机寻址。私有服务可显式添加受信 CA，始终校验主机名。阻塞请求只在同步工作线程执行，禁用重定向与隐式重试。普通同步和定向修复凭据不允许删除原件或目录页，清理另行授权。

共享根以条件写发布目录页和批次终态，资源按完整 BLAKE3 与长度复用。首次建库独占发布，完成后多端通过短期预约协调缺失资源。完整离线版本须在资源落盘、目录提交与投影追平后确认。普通同步不轮询、不逐曲探测；维护与定向修复由用户显式发起。凭据仅存系统安全存储。详细协议与恢复规则见对象存储同步变更。

### 2.4 封面资产协议

封面通过 `cover://` 自定义协议读取，URL 形如 `cover://<key>?s=list|detail|original`：

- `s=list` 是缺省档（128 px 最长边），用于歌曲行、歌单卡、目录卡、歌曲菜单、播放栏与队列；`s=detail` 是 512 px 档，仅用于歌单编辑预览；`s=original` 只由沉浸播放页显式请求。
- 缺省、未知、空值或重复的 `s` 按第一个值解析，无法识别时回落 `list`，**绝不回落原图**。协议在剥离 query/fragment 之前解析档位；`s` 只选择缓存读取路径，不参与 key 白名单、长度上限或文件系统路径构造。
- 缩略图按需生成并落盘复用；缓存仍按内容哈希寻址，磁盘布局与 `original.bin`/`mime.txt` 不变，不做格式转换。首次生成在阻塞线程上执行，按 `(key, 档位)` 单飞合并，原子写保证半成品不可见。
- 封面缓存 GC（`DiskCoverCache::gc`）在启动装配时执行：先整目录删除未引用条目，再按容量上限回收**被引用条目内的可重建缩略图**（512 px 档优先、按占用降序、达到上限即停）。原图与 `mime.txt` 属于被引用资产本身，永不因容量被删除；被淘汰的缩略图在下次请求时沿用既有按需生成路径重建。若被引用原图自身已超上限，GC 保留全部缩略图并记录结构化日志，不做反复的无效淘汰。详见 `openspec/specs/cover-cache-capacity/spec.md`。
- 成功响应带 `Cache-Control: private, max-age=31536000, immutable`（内容寻址使其字节不可变）；CSP 仍只放行 `img-src`/`media-src` 的 `cover:`，未知或畸形 key 仍返回 404。
- 沉浸页的封面 URL 同时用于 `<img>` 与 `artworkPalette` 的主色提取，必须走 `original`，以保持 origin-clean 像素读取。
- 封面**写入**（歌单/艺人封面）与 `cover://` 读取协议无关：WebView 通过 Tauri command 以 base64 字符串传递原图字节，桌面壳在 command 边界解码为 `&[u8]` 后交给 Core；编码不参与 `$s` 档位选择、缓存寻址或磁盘布局。
- 封面**选图预览**同样不经过 `cover://` 读取路径：WebView 把所选原图的 base64 载荷交给桌面壳的预览命令，壳层在内存中按 `s=detail` 档位（512 px）生成受控 JPEG 缩略图并以 `data:` 图像返回；预览不落盘、不进封面缓存、不改动档位协议与内容寻址，WebView 不解码原图像素。该解码只服务于一次性预览、带内存分配上限；写入校验与预览共用 `echo_core::application::SUPPORTED_COVER_MIMES` 这一份 MIME 白名单常量。CSP 与下述 LD-12 的「写入校验只读取容器头」边界保持不变。
- Core 在把用户选择的封面字节写入资料库原件之前 MUST 校验：体积上限与 MIME 白名单保持不变，且实际容器格式与声明 MIME 一致、容器头可解析出有效尺寸；校验只读取容器头，不做整幅像素解码。拒绝发生在 durable 写入之前，不写缓存、不替换已保存封面；从目录读取原件时复用同一校验，既有无效原件只报明确校验错误，不清理、不回填。详见 `openspec/specs/library-durability/spec.md` 的 `LD-12`。
- 平台壳 `cover_protocol.rs` 的 `cover_media_type` 只负责读取侧 `Content-Type` 嗅探：无法识别的字节仍以 `application/octet-stream` 返回，不参与写入校验，也不与 Core 的「声明一致」判定合并。

---

## 3. 同步基础与二期模型（无账号体系）

- **本地优先**：任何设备本地可独立读写。一期仅将逻辑变更预写入离线 outbox，不建立连接或上传；二期才增量传输。
- **本地数据库与同步协议分离**：每台设备用 SQLite 保存其本地资料库；主设备通过经认证的 LAN HTTPS 提供媒体与版本化 JSON 变更记录，绝不直接上传或合并 `echo.db`。
- **单主汇聚**：一份曲库绑定一个 `(library_id, authority_id, epoch)`；一个主设备服务多个从设备，不自动选主或故障转移。
- **传输策略（二期）**：先全量下载再播。队列指向本地文件，播放前"保证文件在盘上"（缺失则下载）。**不做流式。**
- **首次同步（二期）**：绑定主库 `library_id`，从固定日志水位快照恢复版本化对象资料，再校验并关联媒体、追平快照后的增量；缺失媒体保留原 UUID 并标记为不可用。现行规则接受已有 Echo 本地资料库，先保留本地目录/portable 记录/媒体并排队本地对象，再验证和合并主机快照；失败或取消不清除本地数据。以 `openspec/specs/lan-library-sync/spec.md` 为准，不使用旧的“目标目录必须为空”口径。**不做流式按需拉取。**
- **完整双向副本（二期）**：从设备可离线编辑，恢复连接后向主设备提交；主设备按确认序裁决并向其他从设备传播。各端不上传或下载 SQLite 文件。
- **配对码绑定（协议版本 2）**：配对码通过 SPAKE2（RFC 9382）绑定到当次 TLS 通道：配对码不上线（请求 DTO 不携带 code），只有持有码的一方能与主机派生出同一会话密钥，中继无法同时冒充两端。主机再用会话密钥对自身证书 DER 做 keyed hash 证明，设备在验证该证明通过后才固定 SPKI。`PROTOCOL_VERSION` 由 1 推进到 2，配对响应新增必填字段由 serde 缺省拒绝，旧客户端会得到明确的版本不匹配失败而非静默降级；已配对设备升级后需重新配对。

### 冲突与删除

- **删除**：墓碑（tombstone），墓碑本身也同步，删除才能跨端传播。
- **冲突裁决**：同一存活对象按主设备 durable commit 序采用最后确认者胜；base 不一致时保留冲突副本。
- **时钟**：每条 mutation 在入队时冻结变更时间戳（Unix 毫秒，`sync_mutations.created_at` → wire `changed_at_ms`）；同对象较新时间戳胜出，时间戳相同则保留主机当前值。`commit_seq` 与 `object_version` 负责主日志完整性、幂等和基线追踪。

### 身份与去重

- **UUID**：歌曲、歌单和歌单成员均有稳定内部标识。歌单与播放队列只保存逻辑 UUID；播放器经歌曲 UUID 查找记录，再由资料库根目录与规范化相对路径定位实际音频文件。
- **blake3 全文件哈希**：用于跨端去重、同步及识别改名或移动后的同一文件；扫描时计算并缓存，文件变更后重新计算。
- **音乐键不兜底** `(artist, album, title, duration)`：标签被改 → 哈希变，此时旧记录保持 missing、新文件获得新 UUID。相似标签不足以证明同一身份，按音乐键合并会改写用户已提交的收藏与歌单引用，因此扫描不做该启发式（LD-05）。

---

## 4. 曲库与扫描

- **资料库根目录**：用户选择一个本地目录（例如 `/Users/xian/Music/我的音乐`）。受管理媒体只位于 `media/`，控制面位于 `echo/`；扫描仅递归 `media/`，忽略根目录其余内容（包括 `echo/tmp/`）。旧的根目录艺人布局不受支持，须新建资料库或重新导入。
- **扫描与监听**：启动扫描建立或校验资料库记录，运行时监听根目录的新增、删除、移动和修改；并提供手动重新扫描以处理丢失的系统事件。根目录不可用时保留记录并标记不可用，暂停相关扫描、导入与播放。
- **媒体目录形态与路径采样**：`media/` 本身不得是符号链接——扫描入口用 `symlink_metadata`（不跟随链接）检查，发现是链接即按资料库不可用处理并保留既有记录，绝不静默跟随到库外。watcher 以待处理事件的真实路径拼写采样文件状态（保留原始大小写），折叠后的 identity 只用于把同一文件的不同大小写变体合并为一条待处理记录。
- **打开资料库先接续再扫描**：正常的可写候选库先执行接续。v3 目录先恢复提交链，按原 UUID 投影目录事实，并接续提交链未覆盖的历史对象，然后扫描未登记媒体。遇到无法识别的控制面格式时，保留已有投影供只读浏览并跳过扫描。只读目录和待加入的副本按各自入口处理。
- **导入按钮**：用户选择新音频后，Echo 解析标签并复制到 `media/歌手/歌手 - 歌曲名.扩展名`。同目录、同基础文件名的 `.lrc` 一并复制并重命名为相同的目标基础文件名。若目标已存在相同 BLAKE3 的文件，跳过复制；若仅文件名冲突则追加 ` (2)`、` (3)` 等编号，绝不覆盖。
- **导入的提交边界**：暂存使用 `echo/tmp/<operation-id>/`。目录先保存稳定的歌曲身份和导入凭据。媒体发布后校验 BLAKE3、解析标签，再提交歌曲对象和资源证据，最后更新本机投影。已发布但未收尾的操作沿用原有 ID 恢复。
- **文件定位与重关联**：歌曲记录保存资料库逻辑 ID 与以 `media/` 开头的规范化相对路径；例如 `media/周杰伦/周杰伦 - 晴天.flac`。相对路径未变化时直接关联原 UUID；原路径消失而新路径的 BLAKE3 与该记录相同时，更新 `relative_path` 并保留 UUID。扫描遇到已存在的相同 BLAKE3 内容时不创建第二条歌曲记录。歌单及播放队列只引用 UUID，不保存文件路径。
- **系统直接打开**：注册支持格式的文件关联。系统传入资料库外音频路径时，创建仅存于内存的 `TemporaryPlaybackItem`，解析该文件的内嵌信息及同名 `.lrc` 后播放，不写入 SQLite、歌单、播放统计或同步队列；资料库内文件则解析为已有歌曲 UUID。
- **扫描解析**：优先读取音频文件内嵌的标签、封面与歌词；无内嵌歌词时，读取同目录、同基础文件名的 `.lrc` 侧车文件。用户编辑形成的覆盖层在展示时优先于这两类来源。文件内嵌的 ReplayGain 2.0 / R128 响度标签属于扫描派生的逐曲元数据：随歌曲行提交到本机查询投影，不写回音频文件、不进入可携带记录或同步载荷，各设备由同一媒体字节自行解析。
- **元数据修改**："仅保存到 Echo"只写进覆盖层（override），**不动文件本体**；外部程序修改文件时，下一次扫描重新解析内嵌数据和 hash，但不覆盖用户尚存的覆盖层。
- **一期后的歌曲编辑**："写回歌曲文件"为显式操作，支持在资料库根目录内移动歌曲，并编辑内嵌歌词、封面和其他元数据。写回时先在临时文件完成修改与重新解析校验，再原子替换源文件；成功后清除对应字段的覆盖层。移动时同名 `.lrc` 侧车文件随之移动并重命名，更新 `relative_path`，保留歌曲 UUID，歌单和播放队列无需改写；写回后重新计算 hash，该歌下次同步需重新上传。
- **收藏**：`is_favorite` 是歌曲记录的可同步字段；“喜欢的音乐”视图由该字段派生，跨设备保持一致。

### 桌面界面行为（以桌面原型为准）

视觉事实来源为 `docs/prototype/echo-desktop-player.html`，主题字段、token 和扩展约束见 [主题定制架构](theme-customization.md)。

- 全部歌曲可按最近添加、歌曲名称、歌手、专辑、播放次数排序；歌手和专辑目录分别可按名称或歌曲数量排序。
- 工作区顶栏高 52px，仅包含面包屑、搜索和设置；导入入口位于所有资料库与歌单视图共享的资料库工具区。
- 外观仅提供“黑胶沉浸”（默认）与“方寸律动”两套内置主题。主题定义封面形态、尺寸档位和排版签名，选择立即预览并保存在本机；不提供主题编辑或导入导出。
- 沉浸背景偏好独立提供“素白”（默认）与“深邃”，可与任一主题组合。主题 ID 与背景偏好存入版本化本机外观槽，不进入 portable 记录或同步载荷。
- 当前歌曲可进入沉浸式播放器；歌词当前行随播放进度定位，支持专用按钮切换歌词专注阅读，并在无歌词时显示空状态。
- 同步设置首页使用局域网与对象存储概览卡，详情弹窗一次只挂载一个实例；状态投影、配置与危险操作沿用对应同步规格。
- 完整音量归一化编辑器位于设置通用页，音效浮层只保留开启状态说明；本机归一化偏好与扫描派生的逐曲响度标签保持分离。
- 窄屏下侧边栏由菜单按钮开合并配遮罩；排序、歌曲操作菜单与队列可由点击外部或 Escape 关闭，沉浸式播放器由收起按钮或 Escape 关闭。

---

## 5. 存储（SQLite 本地资料库）

每台设备的 Echo 应用数据目录保存一个 `echo.db`，用于本机查询投影及设备运行状态。已提交且在协议覆盖范围内的用户对象以完整音乐库目录为事实来源。离线备份须同时保留 `media/` 与整个 `echo/`，操作步骤见 [目录提交协议](library-durability-protocol.md) 与 [恢复说明](lan-sync-recovery.md)。旧 SQLite 独有事实的抢救受历史证据约束，跨设备综合恢复及性能指标按对应验收方案记录。仅备份 `media/` 会丢失目录内保存的对象身份与用户关系。

`echo.db` 的核心表如下：

| 表                             | 主要内容                                                                                   |
| ------------------------------ | ------------------------------------------------------------------------------------------ |
| `library_roots`                | 资料库逻辑 ID、本机绝对路径与扫描状态；同步时只使用逻辑 ID，绝不上传本机绝对路径。         |
| `songs`                        | `uuid`、根目录 ID、相对路径、BLAKE3、解析出的标签、封面/歌词引用、收藏和播放统计。         |
| `song_overrides`               | 用户编辑但未写回音频文件的标题、封面、歌词等覆盖值。                                       |
| `playlists` / `playlist_songs` | 歌单与歌曲 UUID 引用；`playlist_songs` 按追加顺序保存。                                    |
| `tombstones`                   | 已删除逻辑对象的版本化墓碑。                                                               |
| `sync_state` / `sync_outbox`   | 本地同步游标及待确认的逻辑变更；凭据由平台安全存储管理。                                   |
| `operation_journal`            | 导入、写回和移动等跨文件系统与 SQLite 的可恢复操作步骤。                                   |

`songs` 对 `(library_root_id, relative_path)` 建唯一索引，对 `blake3_hash`、艺人、专辑和添加时间建立查询索引；歌曲名、艺人、专辑等文本检索使用 SQLite FTS5。目录提交与 SQLite 投影具有各自的提交边界。SQLite 事务保证本地投影的一致性，目录提交链和稳定操作 ID 支持重新投影与恢复。

### 5.1 同步存储边界

- **本机 SQLite**：仅本机读写，不作为同步文件上传。
- **用户资料库目录**：`media/` 保存受管理音频与 `.lrc`。完整备份还包括整个 `echo/` 中的对象、提交、恢复状态和被引用资源。具体路径与版本见 [目录提交协议](library-durability-protocol.md)。
- **局域网 JSON 变更记录（二期）**：经认证的主设备传输已确认对象资料及媒体文件；记录包含类型化对象身份、稳定事件身份、主确认序列和载荷。设备应用到自己的 SQLite，并以文件校验完成媒体关联。

新建资料库使用 v3 manifest，v1/v2 manifest 按历史布局读取。对象文件的 v1 扁平记录与 v2 envelope 有独立的版本规则。目录写入围栏、迁移、墓碑及未知格式的规则以 [目录提交协议](library-durability-protocol.md) 为准。

同步 JSON 是网络协议格式，而不是本地数据库。变更经主设备逐对象确认，不会因为直接覆盖 SQLite 文件而丢失另一台设备的修改。

例如，歌曲路径或元数据发生变更时，`sync_outbox` 可生成如下远端同步载荷：

```json
{
  "object_type": "song",
  "operation": "upsert",
  "uuid": "550e8400-e29b-41d4-a716-446655440000",
  "local_revision": 42,
  "payload": {
    "relative_path": "media/周杰伦/周杰伦 - 晴天.flac",
    "blake3_hash": "7a3fa9...c91",
    "title": "晴天",
    "artist": "周杰伦"
  }
}
```

### 5.2 资料库操作示例

用户选择的资料库根目录：

```text
/Users/xian/Music/我的音乐/
```

已有歌曲被扫描时，Echo 不移动文件：

```text
/Users/xian/Music/我的音乐/
  media/
    周杰伦/
      周杰伦 - 晴天.flac
      周杰伦 - 晴天.lrc
  echo/
    manifest.json
    records/
    tmp/                 # only local import recovery; never scanned/synced
```

对应的歌曲记录与歌单引用在 SQLite 中保存。逻辑字段关系如下：

```sql
INSERT INTO songs (
  uuid, library_root_id, relative_path, blake3_hash,
  title, artist, lyrics_source
) VALUES (
  '550e8400-e29b-41d4-a716-446655440000',
  'primary-library',
  'media/周杰伦/周杰伦 - 晴天.flac',
  '7a3fa9...c91',
  '晴天',
  '周杰伦',
  'sidecar_lrc'
);

INSERT INTO playlist_songs (playlist_uuid, song_uuid, position) VALUES
  ('2b9f7a22-0000-4000-a000-000000000001',
   '550e8400-e29b-41d4-a716-446655440000', 1);
```

播放器通过 `primary-library` 与相对路径找到实际文件；歌单不保存绝对路径：

```text
/Users/xian/Music/我的音乐/
  + media/周杰伦/周杰伦 - 晴天.flac
  = /Users/xian/Music/我的音乐/media/周杰伦/周杰伦 - 晴天.flac
```

从资料库外导入时，Echo 复制而不移动源文件。例如：

```text
源文件：/Users/xian/Downloads/晴天.flac
目标：  /Users/xian/Music/我的音乐/media/周杰伦/周杰伦 - 晴天.flac
```

若源文件同目录存在 `晴天.lrc`，目标为：

```text
/Users/xian/Music/我的音乐/media/周杰伦/周杰伦 - 晴天.lrc
```

若目标文件名已存在但内容不同，Echo 不覆盖原文件，而是导入为：

```text
/Users/xian/Music/我的音乐/media/周杰伦/周杰伦 - 晴天 (2).flac
```

若 BLAKE3 与资料库内已有歌曲相同，则视为重复导入：不复制文件、不新建 UUID，并提示用户已存在。若用户在 Finder 中将已收录歌曲改名或移动，下一次监听或重新扫描会按 hash 重关联并只更新路径：

```text
变更前：media/周杰伦/周杰伦 - 晴天.flac
变更后：media/收藏/周杰伦 - 晴天.flac
UUID：  550e8400-e29b-41d4-a716-446655440000（不变）
```

从系统文件管理器直接打开资料库外文件时，Echo 创建临时播放项：

```text
双击：/Users/xian/Downloads/demo.mp3
结果：播放 demo.mp3，可展示内嵌信息和 demo.lrc
不做：写入 songs、加入歌单、增加播放次数、进入同步队列
```

后续移动歌曲时，音频与同名 `.lrc` 一起移动，歌曲 UUID 不变。例如：

```text
移动前：media/周杰伦/周杰伦 - 晴天.flac
移动后：media/收藏/周杰伦 - 晴天.flac
```

Echo 只更新该 UUID 的 `relative_path`；所有歌单、收藏和播放队列仍引用同一个 UUID。编辑写回内嵌封面、歌词或元数据后，Echo 重新解析文件并更新其哈希。

---

## 6. 排序模型（第 12 项决定）

| 对象                 | 排序方式                                 | 存储 / 同步                                  |
| -------------------- | ---------------------------------------- | -------------------------------------------- |
| 歌单列表（歌单之间） | 当前原型未定义手动排序                   | 暂不实现排序交互                             |
| 歌单内歌曲           | 追加到队尾                               | 稳定成员 UUID + 追加顺序键；删除保留成员墓碑 |
| 所有歌曲视图         | 最近添加、歌曲名称、歌手、专辑、播放次数 | 本机偏好按视图保存                           |
| 歌手与专辑目录       | 各自按名称或歌曲数量升序/降序            | 本机偏好按目录分别保存，不同步               |

歌单手动排序若后续立项，采用原子 UUID 数组 + 版本号；在当前原型范围内不作为功能实现。

---

## 7. 构建路线图（用户 + AI 结对）

**Phase 0 — 地基（1–2 周）**

- 建立 Rust workspace，创建 `echo-core` 与 `echo-desktop` crate
- SQLite schema、迁移与记录模型（songs/playlists/playlist_songs/song_overrides/tombstones/sync_outbox/operation_journal）
- 资料库根目录扫描、文件监听、相对路径定位、blake3 哈希 + 标签解析（`lofty`：MP3/FLAC/MP4 封面、歌词）
- 单元测试 ≥ 90% —— 这是 AI 可无限量产、且是后面所有层的信任锚

**Phase 1 — 桌面端能听歌（3–4 周）**

- Tauri 2 + React + TypeScript + Vite UI 骨架，Rust Core 进进程
- mpv 绑定、资料库根目录选择与扫描、本地曲库浏览 + 搜索
- 导入按钮：按默认 `media/歌手/歌手 - 歌曲名.扩展名` 格式复制新歌曲及其同名 `.lrc`
- 导入暂存与恢复、重名处理、手动重新扫描和资料库不可用状态
- 系统文件关联：双击资料库外音频创建临时播放项，不添加至资料库
- 全部歌曲排序（最近添加、歌曲名称、歌手、专辑、播放次数）、歌手/专辑目录排序、播放队列（指向文件）、歌单 CRUD、封面/歌词展示
- 里程碑：Mac/Win/Linux 扫描或导入资料库、系统双击直接播放、搜索、排序、播放、建歌单 —— **不碰同步，且不实现全选批量逻辑**

**Phase 2 — 同步引擎（4–6 周）**

- 基于 `sync_outbox` 的 LAN JSON 增量、完整首次同步、墓碑与主确认序裁决
- 扫描或导入时计算 blake3；使用 hash 对媒体文件 diff 与去重
- 实现同步按钮及同步状态反馈；实现全选后的批量操作（具体操作另行定义）
- 里程碑：主设备和至少一台桌面从设备，本地修改经主设备确认后在另一端可见

**Phase 3 — Android（4 周起）**

- Flutter + media_kit；使用 flutter_rust_bridge 调用 Rust Core
- 如未来需要直接暴露 Kotlin / Swift API，再用 UniFFI 生成 Binding
- Android：media_kit + 通知栏/锁屏/后台播放
- 里程碑：Android 可连接既有资料库，完成同步、浏览和本地播放

**Phase 4 — iOS（Android 验收后）**

- Flutter + media_kit，复用同一 Rust Core 与同步协议
- 适配 iOS 媒体权限、后台播放、锁屏控制与系统音频会话
- 里程碑：iOS 与桌面、Android 可稳定共享同一资料库

阶段范围与验收标准以 `docs/ROADMAP.md` 为准。

---

## 8. 已拍板的决定（完整清单）

1. 平台矩阵：桌面 Tauri 2 + React + TypeScript + Vite 先行，移动 Flutter 押后，iOS 最后
2. Rust Core 纯逻辑、全平台通用；音频播放永不进 Core（桌面 mpv / 移动 media_kit）
3. 无账号体系；本地优先；单主局域网汇聚；二期不提供 S3/WebDAV
4. 用户选择外部音乐资料库根目录，Echo 扫描文件但不复制或移动；歌曲以 UUID 作为内部引用，并以根目录加相对路径定位实际文件
5. 身份 = 本地 UUID 为业务引用；根目录 + 相对路径定位文件；blake3 用于去重、同步及识别移动后的文件，相似标签（音乐键）不参与身份合并
6. 元数据修改 = 覆盖层单独存，Echo 不改文件；外部文件变更由扫描重新解析，导出写回标签以后做
7. 删除 = 主确认后的类型化墓碑；冲突 = 变更时间戳 LWW、同时间戳主机胜出并保留冲突副本
8. 传输 = 先全量下载再播；播放前保证文件在盘上
9. 首次同步 = 全量；之后增量 diff
10. 各端保有完整本地副本；从端对象经主设备确认后传播，不把 SQLite 文件作为载荷
11. 构建顺序：Core + 桌面先行，移动押后
12. 排序：全部歌曲支持最近添加、歌曲名称、歌手、专辑、播放次数；歌手和专辑目录分别支持按名称或歌曲数量排序；全选批量操作放二期，歌单手动排序暂不实现

## 桌面音效分层与本机恢复

React 音效面板通过集中类型化 IPC 访问桌面 EffectsService；effects 纯规则模块负责注册表、参数、响应、命名和请求状态机。偏好适配器复用 DesktopStateStore 的原子读改写；播放适配器通过现有 PlayerPort/actor 串行配置 MpvBackend。runtime 装配唯一服务，两种播放器视图和后台窗口共享同一状态。Core 不持有滤镜、效果会话或偏好。

请求 revision 与播放 epoch 区分用户意图和当前环境；只有当前环境的确认可显示 Applied。草稿/请求持久化，实际保护衰减和生效状态重新计算。关闭/重置优先于过期编辑；参数写入失败标记未保存。新增 effects 版本化字段不改变资料库、SQLite 或同步格式，旧用户默认关闭，未知/损坏载荷不自动覆盖。三平台原生 Gate 与发布测量记录位于对应 change 的 native-gate.md。

响度归一化不是预设或 `Payload` 变体：它是用户显式开启的**独立逐曲增益层**，与 EQ/空间处理通过同一前置增益节点叠加。增益公式、来源对齐与钳制留在桌面纯规则模块，播放器只把已算好的 dB 值挂到既有 `volume` 节点；音效旁路时安装仅含格式转换、前置增益与末端保护的最小链，两者都关闭时完全旁路。切歌增益变化复用既有斜坡，不按曲目重建滤镜图。归一化偏好是独立版本化的本机偏好槽；逐曲响度标签是扫描派生的资料库元数据（SQLite 可空列），二者分离且不进入 portable 记录或同步载荷；临时播放项固定按无标签处理。
