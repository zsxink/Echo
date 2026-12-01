# Equalizer 归档证据压缩包

> 2026-12-01 仓库瘦身时生成。原 89 份探针 JSON（16,575,061 B）无执行引用，
> 压缩为确定性 `tar.gz`；门禁实际读取的
> `macos-runtime-parameter-recheck-20261008.json` 保持原位。

## 保留在原位

- `macos-runtime-parameter-recheck-20261008.json`：`task-audio-effects-evidence.mjs`、
  `audio-effects-evidence-selftest.mjs`、`injection-governance.mjs` 读取。
- 本目录的 `evidence-archive.tar.gz`、两个 SHA-256 清单与本文件。

change 根目录的 `design.md`、`native-gate.md`、`tasks.md`、`review-and-tuning.md`、
`review-and-fixes.md`、`proposal.md`、`prd.md`、`review-prompt-dsp-expert.md`
不在压缩范围内；其中对 `evidence/*.json` 的历史引用，除本文件与归档清单外，
均指压缩包内同名条目。

## 压缩内容（89 个文件，16,575,061 B）

- `evidence/` 根下 11 个探针 JSON（不含 runtime-parameter 文件）
- `macos-pcm-matrix-20261003/`：25 个文件（2026-10-03 多采样率响应/压力矩阵）
- `macos-stepped-sine-20261009/`：53 个文件（2026-10-09 逐频正弦扫频报告）

逐文件清单见 `evidence-archive.files.sha256`（路径相对于本目录）。

## 解包

```sh
cd openspec/changes/archive/2026-10-13-introduce-audio-effects-equalizer/evidence
tar -xzf evidence-archive.tar.gz
```

解包会在当前目录重建两个子目录与 11 个根级 JSON；不会覆盖保留下来的
runtime-parameter 文件。

## 校验

```sh
cd openspec/changes/archive/2026-10-13-introduce-audio-effects-equalizer/evidence
shasum -a 256 -c evidence-archive.sha256
tar -xzf evidence-archive.tar.gz
shasum -a 256 -c evidence-archive.files.sha256
```

## 生成方式

仓库外一次性 Python 3 脚本（未提交）：`git ls-files` 取待压缩集合，按相对路径排序；
`tarfile` 逐条设置 `mtime=0`、`uid=gid=0`、`uname=gname=""`，外层
`gzip.GzipFile(mtime=0)`。连续生成两次字节一致。
