# Luma

macOS 和 Windows 上的截图与局域网快传工具。截图后自动复制 PNG 文件路径，方便粘贴到终端、编辑器或聊天窗口。两台电脑之间可直接传文件、文件夹、图片和文本，断网后支持续传。

## 下载与安装

| 系统 | [v0.1.0](https://github.com/zhuangqi/Luma/releases/tag/v0.1.0) | 安装 |
| --- | --- | --- |
| macOS 14 及以上（Apple 芯片） | [下载 DMG](https://github.com/zhuangqi/Luma/releases/download/v0.1.0/Luma-0.1.0-macOS-arm64.dmg) | 将 Luma 拖入「应用程序」后打开。已签名并通过 Apple 公证。 |
| Windows 10 / 11（x64） | [下载 EXE](https://github.com/zhuangqi/Luma/releases/download/v0.1.0/Luma-0.1.0-Windows-x64-Setup.exe) | 运行安装程序。安装包未签名，系统可能提示发布者未知。 |

## 快速上手

**截图**　按 ⌥A（Mac）或 Alt+A（Windows），框选、标注后按回车保存并复制路径。Mac 首次截图需[授予录屏权限](docs/usage.md#mac-录屏权限)。

**快传**　在两台电脑的「设置 → 通用」开启「局域网快传」，Windows 上点「保存设置」。按 ⌥⇧S（Mac）或 Alt+Shift+S（Windows）打开面板，核对六位验证码并配对后，拖入文件或粘贴内容即可发送。

[使用指南](docs/usage.md) · [构建与测试](docs/development.md) · [设计规范](docs/design.md) · [所有版本](https://github.com/zhuangqi/Luma/releases)
