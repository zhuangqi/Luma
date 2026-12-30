# Luma

Luma 是一款常驻 macOS 菜单栏和 Windows 托盘的截图与局域网快传工具。截图后可把 PNG 的绝对路径粘贴到终端或编辑器，也可以把原图、文件夹或文本直接发给另一台电脑。快传支持断点续传，无需注册账号。

[使用指南](docs/usage.md) · [构建与测试](docs/development.md) · [设计规范](docs/design.md) · [所有版本](https://github.com/zhuangqi/Luma/releases)

## 下载与安装

| 系统 | [v0.1.0](https://github.com/zhuangqi/Luma/releases/tag/v0.1.0) | 安装 |
| --- | --- | --- |
| macOS 14 及以上（Apple 芯片） | [下载 DMG](https://github.com/zhuangqi/Luma/releases/download/v0.1.0/Luma-0.1.0-macOS-arm64.dmg) | 将 Luma 拖入「应用程序」后打开。已签名并通过 Apple 公证。 |
| Windows 10 / 11（x64） | [下载 EXE](https://github.com/zhuangqi/Luma/releases/download/v0.1.0/Luma-0.1.0-Windows-x64-Setup.exe) | 运行安装程序。安装包未签名，系统可能提示发布者未知。 |

安装前可[核对 SHA-256 校验值](docs/usage.md#校验安装包)。首次在 Mac 上截图时，请按提示[授予录屏权限](docs/usage.md#mac-录屏权限)。

## 快速上手

| 操作 | macOS | Windows |
| --- | --- | --- |
| [开始截图](docs/usage.md#截图与标注) | ⌥A | Alt+A |
| [打开快传面板](docs/usage.md#首次配对) | ⌥⇧S | Alt+Shift+S |
| [直接发送剪贴板内容](docs/usage.md#发送与接收) | ⌥S | Alt+S |

**截图并粘贴**　框选区域，按需画框或按 B 切换画笔，按回车保存。当前源码版在识别到的独立终端里粘贴 PNG 的绝对路径，在其他窗口粘贴图片。需要纯文本路径时，点「复制上次截图路径」。v0.1.0 安装包只复制路径。截图默认保存在「图片」下的 `Luma` 文件夹。

**首次快传**　在同一局域网的两台电脑上打开「设置 → 通用」，开启「局域网快传」，Windows 还需点「保存设置」。两端都打开快传面板，在一端点「选择设备」。六位验证码一致时，在两端确认配对。之后把文件拖进面板即可发送，接收方可在「下载」下的 `Luma` 文件夹找到它。

**发送刚截的图**　截图后保持剪贴板内容不变，按直发键即可把 **PNG 文件** 发给默认设备。若已复制其他内容，请在快传面板点「发送上次截图」。
