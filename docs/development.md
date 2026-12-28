# Luma 开发指南

[返回首页](../README.md) · [构建与测试](#构建与测试) · [代码和边界](#代码和边界) · [实机验收](#实机验收)

## 构建与测试

使用[发布版安装包](../README.md#下载与安装)可跳过本节。从源码构建时，两个平台都需要稳定版 Rust 工具链（1.85 或更新版本）。以下命令默认获取主分支源码。

```sh
git clone https://github.com/zhuangqi/Luma.git
cd Luma
```

如需构建与发布版对应的源码，在项目目录运行 `git switch --detach v0.1.0`。

### macOS

安装 Apple Command Line Tools，使用 Swift 5.9 或更新版本。在项目根目录运行以下命令。

```sh
make run       # 构建并打开 build/Luma.app
make test      # 运行核心和 macOS 回归测试
make ui-test   # 在已登录的 macOS 桌面运行界面测试
make transfer-test  # 本机回环测试发现、配对、断线、进程退出、重启续传和取消
```

- 只构建应用可运行 `make macos`。默认使用环境中的 Rust 工具链。若存在 `.toolchain/cargo/bin/cargo`，Make 会优先使用项目本地工具链。
- `make test` 运行 Rust 测试及 Swift 与 Rust 接口、渲染、PNG、文件登记、偏好设置、录屏预检与实际访问不一致等回归测试。`make ui-test` 需要已登录的 macOS 桌面，使用合成画面、临时快捷键和独立剪贴板，并验证深浅色设置窗口在授权、撤销和重新检查时的布局。测试预览位于 `build/test-*.png`。
- 生成的 Mac 应用以本机 CPU 架构为目标。本地身份在 `.toolchain/signing-identity` 中单独指定，内容为一行代码签名证书名称或指纹。此文件被 Git 忽略，不包含私钥。也可使用 `make macos SIGN_IDENTITY="证书名称"` 指定签名。没有配置的新项目默认使用临时签名，重新构建可能需要重新授权。已有开发者签名时，配置缺失或无效会阻止静默降级。本地 `make macos` 不会请求 Apple 时间戳或提交公证。
- 更换图标时替换 `assets/Luma.png` 和菜单栏单色模板 `assets/MenuBar.svg` 后执行 `make macos windows`。构建脚本按图标内容命名 macOS 资源，生成全新的签名应用包和 Windows ICO。调试时请只启动项目中的 `build/Luma.app`，避免用同一个应用标识运行多个版本。

### Windows x64

安装 Rust、MSVC 和 Windows SDK 后，在项目根目录的 PowerShell 中运行以下命令即可启动或重启当前工作区的 Luma。

```powershell
.\run.ps1
```

脚本先在 `target\restart` 编译，成功后才请求旧实例退出并更新 `target\release\Luma.exe`。运行 `.\run.ps1 -WhatIf` 可编译并预览重启操作，保留当前实例。

在安装了 Windows SDK 的 Visual Studio 开发者 PowerShell 中运行以下命令。使用 MSVC 工具链时需有 `rc.exe`。

```powershell
cargo test --locked --workspace
cargo test --locked -p luma-transfer -- --include-ignored --nocapture
cargo build -p luma-windows --release --locked
.\target\release\Luma.exe
```

在 Mac 上交叉编译时，安装 [LLVM-MinGW](https://github.com/mstorsjo/llvm-mingw/releases) 并设置 `LLVM_MINGW_BIN` 指向其 bin 目录，执行 `rustup target add x86_64-pc-windows-gnullvm` 后运行 `make windows`。输出位于 `build/Luma.exe`。当前 Windows 构建未做发行签名。

## 代码和边界

macOS 和 Windows 的设置窗口、快传面板都跟随各自系统的浅色或深色外观。菜单层级、快捷键、背景用色和验收方法见 [Luma 设计规范](design.md)。

| 路径 | 内容 |
| --- | --- |
| `crates/luma-core/src/session.rs` | 以截图物理像素为基准的几何模型、笔迹与操作历史 |
| `crates/luma-core/src/store.rs` | 安全创建文件、登记、到期调度与所有权核对 |
| `crates/luma-core/include/luma.h` | Swift 使用的 C ABI |
| `crates/luma-transfer` | 设备发现、配对、TLS 直连、独立文本队列、加密任务记录和跨重启续传 |
| `apps/macos` | SwiftUI 设置、Carbon 全局快捷键、ScreenCaptureKit 和分层 AppKit 画布 |
| `apps/windows` | Rust 直接调用 Win32、GDI 单帧抓取和 GDI+ 标注，后台 PNG 编码 |
| `assets` | 图标原稿和生成说明 |

首版每次选区限于一台显示器。Mac 允许在任一显示器框选，Windows 捕获触发时鼠标所在的显示器。对受系统保护的窗口可能得到空白内容。Windows 使用 SDR 输出，HDR 和混合缩放仍需实机验证。翻译和 OCR 留待后续版本。

## 实机验收

1. 在普通文本编辑器内触发截图，反向拖选区域，在框内画两个矩形并用画笔写字，撤销和重做。确认后粘贴，并用路径打开文件，检查无工具栏和遮罩。
2. 再次截图，按 Esc。确认原剪贴板内容和截图目录均未被改变。
3. 选一个未占用的组合键并重新启动，确认新键生效。录制一个已占用的组合键，确认应用提示错误。
4. 在独立的测试账户里用一分钟保留期保存两张测试截图，修改其中一张，确认仅未修改的截图进入废纸篓或回收站。
5. 在不同缩放的双屏上，分别验证像素尺寸、拖动边界、工具栏位置、全屏应用和 Esc 退出。
6. 两台电脑打开快传，先拒绝再配对，互换发送端。用中英文文本、截图、粘贴的图片、重名文件、嵌套目录和大文件测试。传输中发送文本并验证文件内容，取消时确认不会留下冒充完整文件的半成品。
7. 在 Finder 和资源管理器拖文件到右边缘，确认浮窗出现后释放即可发送。关闭浮窗测试直发和后台接收，重启确认默认设备不变，断开网络和解除配对后确认不会误发。
8. 在两端分别发起一次大文件夹传输。传输中断开 Wi-Fi，待浮窗显示等待状态后恢复网络。确认无需点按即可继续，已完成的文件没有重复副本，最终文件摘要与源文件相同。重复测试，在等待时取消，确认联网后不会恢复已取消的任务。
9. 在大文件传输中分别退出发送端、接收端和两端，再次打开后检查恢复进度、文件摘要和同名副本。两端开启「开机启动」，重启登录并恢复网络，确认无需打开浮窗。传输中排队图片，确认重启后能按顺序送达，未复制的文本仍可复制。
