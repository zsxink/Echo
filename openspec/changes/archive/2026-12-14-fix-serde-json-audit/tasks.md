# Tasks

## 1. 修复

- [x] 使用 Cargo 精确更新 `serde` 与 `serde_json`，检查锁文件只变化版本和校验和。
- [x] 按生成物需要同步第三方许可清单。

## 2. 验证

- [x] 运行在线依赖审计 `pnpm verify:task -- 1.7`。
- [x] 运行许可清单门禁 `pnpm verify:task -- 18.1`。
- [x] 运行 `openspec validate --strict`，无 delta spec 后归档。
