## Why

Echo #197：操作按钮、导航和列表时会误选界面文字。逐组件修补容易漏掉新组件和独立播放器窗口。

## What Changes

- 主窗口和刘海播放器应用共享的默认不可选规则。
- 编辑控件和明确标记为可复制的内容仍允许选中；保留歌曲多选、焦点和键盘操作。

## Capabilities

### Modified Capabilities

- `desktop-app-shell`：桌面文字选中规则。

## Impact

仅桌面 WebView 样式和需要复制内容的标记；无平台、协议或播放行为改动。
