# Echo 对象存储测试环境（2026-12-15）

## 运行实例

- 服务端：`readest-rustfs`，镜像 `rustfs/rustfs:1.0.7`，S3 API `127.0.0.1:9000`，console `9001`。
- 数据卷：`readest_rustfs-data`（Docker root `/var/lib/docker`，`/` 盘约 70 GB 可用）。
- `readest-files` 桶保持原样；Echo 测试使用独立桶 `echo-sync-test`。

## Echo 测试凭据

- 普通用户：`echo-sync-test`，策略 `echo-sync-test-rw`（可读写、可分段，但无 `DeleteObject`）。
- 清理用户：`echo-sync-test-admin`，策略 `echo-sync-test-admin`（含 `DeleteObject`）。
- 两个策略都只允许 `arn:aws:s3:::echo-sync-test` 及其对象，不能访问 `readest-files`。
- 凭据文件：
  - tp：`~/.config/echo-sync-test/credentials.env`
  - 本机：`~/.config/echo/rustfs-test.env`
  - 权限均为 `600`，未进入仓库。

## 测试端点

当前可用（容器化 nginx，复用 `read-tp` 证书）：

- Endpoint：`https://read-tp.zsxink.qzz.io:9443`
- Region：`us-east-1`
- Bucket：`echo-sync-test`
- 容器：`echo-s3-proxy`，`nginx:1.28-alpine`，`--restart unless-stopped`
- 配置：`~/echo-s3-proxy.conf`（副本：`notes/echo-s3-proxy-container.conf`）
- 说明：tp 上没有免密 sudo，无法直接写 `/etc/nginx`；先用 Docker 端口映射提供测试端点。host nginx 草案见 `notes/echo-s3-tp.nginx.conf`，待 DNS/证书和 sudo 可用后替换。

## 已验证

- RustFS 1.0.7 条件写：`If-None-Match: *`、`If-Match`、并发竞争、`CompleteMultipartUpload` 条件完成、`Range + If-Match`、`DeleteObject If-Match`。
- 经 nginx/TLS 9443 从 Mac 实测：
  - 普通用户 PUT 200、GET 200、DELETE 403。
  - 管理员 DELETE 204。
  - 普通用户访问 `readest-files` 403。
- 临时探测桶均已清理，`echo-sync-test` 当前为空。

## 2.3 显式契约验收

运行入口为 [probe.sh](../../../../scripts/verify/rustfs/probe.sh)。普通工作区测试跳过真实请求。验收读入明确导出的测试配置，只允许 `echo-sync-test` 桶，拒绝相同的写入与清理账户。每次生成独立的 `contract-<UUID>/` 前缀，只操作该前缀下本次新建的探测键、随机资源空间中的预约和本次申请的分段。代理须透传 Host、查询串与全部签名请求头。

### 使用已部署实例

在仓库根目录执行。配置文件保存在仓库外，权限设为 600。不要启用命令跟踪或把配置贴进日志。

```sh
(
  set -a
  . "$HOME/.config/echo/rustfs-test.env"
  set +a
  scripts/verify/rustfs/probe.sh --configured
)
```

必填项为 `ECHO_SYNC_ENDPOINT`（HTTPS 服务源）、`ECHO_SYNC_REGION`、`ECHO_SYNC_BUCKET`、`ECHO_SYNC_TEST_ACCESS_KEY`、`ECHO_SYNC_TEST_SECRET_KEY`、`ECHO_SYNC_ADMIN_ACCESS_KEY`、`ECHO_SYNC_ADMIN_SECRET_KEY`。使用私有证书时另设 `ECHO_SYNC_CA_PEM` 为可信 CA 文件路径。普通账户使用[最小写入策略](../../../../scripts/verify/rustfs/writer.json)，清理账户仅另外允许在本测试桶删除对象。缺少必填项时显式命令失败。

### 另起一次性本地环境

需要 Docker Compose v2、OpenSSL、curl 和 Rust 工具链。运行 `scripts/verify/rustfs/probe.sh --local`。脚本使用独立项目名、临时存储和随机生成的专用密钥，启动 [RustFS 1.0.7、rc v0.1.38 和 nginx 1.28.0-alpine](../../../../scripts/verify/rustfs/compose.yaml)。初始化容器创建桶和两个独立权限用户。仅向本机回环地址映射随机 HTTPS 端口，证书仅在本次进程中受信任，退出后清理独立项目及临时证书。该模式不读取 tp 的部署凭据。

### 2026-12-15 实测

在 tp 测试桶经 nginx/TLS 执行 `cargo test -p echo-object-store --test rustfs_contract -- --ignored`，并用 `--configured` 脚本复跑，均通过。结果如下。

| 项目 | 观察 |
| --- | --- |
| 并发写、过期条件 | 相同旧 ETag 的两个替换仅一个成功，立即读回胜者，重复创建和过期替换均被拒绝 |
| 分段 | 创建分段，传入一个末段，按 `If-None-Match: *` 完成；再次提交不同分段到相同键被拒，终止多余上传 |
| 范围 | 对胜者使用 `Range: bytes=5-` 与 `If-Match` 返回 206，范围、总长、ETag 和字节一致，过期条件被拒 |
| 预约竞争 | 两个独立写入者按缺失条件申请同一摘要，仅一个成功；条件更新后旧 ETag 不能改写或删除新版本 |
| 权限 | 普通账户条件删除返回 403，原预约和 ETag 仍可读，无重试。清理账户按当前 ETag 删除返回 204，随后 HEAD 返回 404 |

未提供 `ECHO_SYNC_BUCKET` 的显式命令按预期失败。当前 Mac 未安装 Docker，本次本地复现配置完成了 shell、YAML 和策略 JSON 语法检查，未在该 Mac 启动 Compose。上述实测均来自已部署的 tp 实例。

## 4.11 定向修复验收（2026-12-25）

在 tp 测试桶的随机隔离前缀上显式执行：

```sh
set -a; . "$HOME/.config/echo/rustfs-test.env"; set +a
cargo test -p echo-object-store --test rustfs_contract -- --ignored --nocapture
```

`repair_404_then_offline_consumer_retry_without_delete_or_probes` 通过，连同既有契约测试共 2 项通过。场景与观察：

| 项目 | 观察 |
| --- | --- |
| 消费端 404 | 清理凭据删除旧物理键后，普通消费者读取当前目录得到旧键并遭遇 404；保存的修复失败上下文记录库、代次、根版本、摘要、长度、旧键和原因 |
| A 修复与离线 | A 使用普通写入凭据（无原件删除权限）和可信本地源，先只读检查，再取得独占修复维护权，在全新预留资源空间条件创建并原子切换；A 随后离线，不再参与 |
| 无删除与无旧引用复活 | 修复只持有读取、条件创建和发布端口；本地替身测试在所有注入路径断言未发 DELETE。真实端点验证普通写入凭据删除旧键被拒、旧键保持缺失、旧资源空间被普通发布拒绝重新登记，其他完好原件键和所有写入者回执保持不变，且无预约或探针键残留 |
| C 再次取回 | C 重新加载当前目录，直接解析到修复后的新物理键，只读取该新键一次并校验字节；真实端点确认无预约或探针键残留，本地替身测试进一步断言修复前后的普通读取均无逐曲 HEAD/探测 |
| 清理 | 结束时删除本次随机前缀下全部对象并断言桶内对象数为零；测试使用随机 `repair-<UUID>/pages` 库前缀，清理凭据覆盖其父前缀，以便在不放宽适配器禁止删除 `head.json` 约束的前提下完成清理 |
