# 清洁 dist 真实打包与最终 DMG 验证（本地 macOS，2026-11-30）

## 清洁 dist 证明 hook 构建

1. 删除已存在的 `apps/desktop/dist`（删除后确认不存在）。
2. 直接运行真实打包入口，不手工补前端构建：

   ```sh
   pnpm --filter @echo/desktop tauri build --bundles dmg --target aarch64-apple-darwin
   ```

3. 构建日志显示 Tauri 自己执行了 `beforeBuildCommand`：

   ```
   $ tauri build --bundles dmg --target aarch64-apple-darwin
   Running beforeBuildCommand `pnpm build`
   $ tsc -b && vite build
   ✓ 190 modules transformed.
   dist/index.html   0.62 kB
   ...
   ✓ built in 410ms
   ```

   随后 `Built application at target/aarch64-apple-darwin/release/Echo`，`Bundling Echo.app`，
   以 `identity "-"` ad-hoc 签名，并生成
   `target/aarch64-apple-darwin/release/bundle/dmg/Echo_0.3.2_aarch64.dmg`（exit 0）。

结论：`tauri.conf.json` 的 `beforeBuildCommand: "pnpm build"` 会从清洁状态重建
`apps/desktop/dist`；CI macOS Gate 中原先的重复 `Build frontend for Tauri context`
前置步骤已移除，并由 `scripts/verify/ci-macos-packaging-structure.mjs` 锁定为不得再加回。

## 最终 DMG 只读挂载验证

```sh
node scripts/verify/checks/verify-macos-release-dmg.mjs \
  target/aarch64-apple-darwin/release/bundle/dmg \
  apps/desktop/dist/index.html \
  target/aarch64-apple-darwin/release/bundle/macos/echo-libmpv-report.md
```

通过内容：

- 目录内恰好一个普通 `.dmg`，只读挂载（`hdiutil attach -readonly -nobrowse -noautoopen`）。
- 挂载卷内 `Echo.app` 非符号链接，`codesign --verify --deep --strict` 通过。
- 严格嵌入前端校验：`apps/desktop/dist` 的 5 个资源嵌入在被挂载的 App 可执行文件中。
- `inspectMacApp`：文件关联、arm64 架构、原生依赖、rpath、FFmpeg 链接、
  冷启动/热启动单实例交接全部通过。
- 对挂载卷内 App 运行 `pnpm verify:task -- 1.10 9.7`，两项均通过（来源/签名/ABI/架构/
  符号纯度/依赖闭包/Gate 基线）。
- 结束后成功 detach；DMG 字节未变化，SHA-256
  `fe76bca997ae5b9d98dc00ff52181ca6229588bda45f34948f5888aec7670dc5`。

## 环境干扰记录

首次运行在同一 DMG 上停在 `cold app exited early: 0`：正在运行的
`/Applications/Echo.app`（v0.3.1）持有 `/tmp/com_zsxink_echo_si.sock`，挂载包的新实例
把启动请求交给该实例后按单实例语义退出 0。该运行不记为通过。经用户同意临时退出并重开
`/Applications/Echo.app` 后，同一验证入口完整通过。此为环境干扰，不是包内容失败。

## 边界与失败路径

- `node --test scripts/verify/checks/verify-macos-release-dmg.test.mjs`：8/8 通过
  （缺失/多 DMG、符号链接、无 App、无签名、旧嵌入、Gate 失败、字节被改写均失败并 detach）。
- 目标注入全部通过：`ci-structure/macos-frontend-prebuilt`（新增）、
  `ci-structure/macos-package-no-main`、`ci-structure/macos-package-release-uses-staged-app`、
  `ci-structure/embedded-step-missing`、`ci-cache/gate-restores-debug-key`、
  `ci-cache/release-key-shared-with-native-gate`、`ci-cache/second-cache-step-in-job`、
  `ci-cache/gate-cache-not-main-only`。
- `pnpm verify:governance` 通过（含上述 Node 回归测试与嵌入前端检查）。

## 未宣称的范围

本证据是本地 macOS 打包与只读挂载验证，使用 ad-hoc 签名；未验证远端 release 的真实
Developer ID 签名/公证/上传路径，也未把本地替身当作远端发布 Gate 通过。
