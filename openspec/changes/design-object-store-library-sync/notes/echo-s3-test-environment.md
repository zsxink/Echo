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
