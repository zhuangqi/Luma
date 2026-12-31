# Luma 开发指南

[返回首页](../README.md) · [macOS](#macos) · [Windows x64](#windows-x64) · [交叉编译](#在-mac-上构建-windows-版本) · [代码和边界](#代码和边界) · [实机验收](#实机验收)

## 构建与测试

只需使用 Luma 时，可直接[下载发布版](../README.md#下载与安装)。从源码构建需要 Git 和稳定版 Rust（1.85 或更新版本）。克隆后，在项目根目录执行构建和测试命令。

```sh
git clone https://github.com/zhuangqi/Luma.git
cd Luma
```

默认检出 `main`。要构建 v0.1.0，在克隆后运行 `git switch --detach v0.1.0`。该标签不含 `make lint`、`make windows-lint` 和 Windows 启动脚本。在 Windows 上请使用下方的[手动构建命令](#手动构建与测试)。

### macOS

安装 Apple Command Line Tools，使用 Swift 5.9 或更新版本。运行 `make run` 构建并打开 `build/Luma.app`。应用目标架构与本机 CPU 一致。[Makefile](../Makefile) 优先使用 `.toolchain/cargo/bin/cargo`，该文件不存在时使用环境中的 Rust 工具链。

| 命令 | 用途 |
| --- | --- |
| `make macos` | 只构建应用，输出到 `build/Luma.app`。 |
| `make lint` | 检查 Rust 格式并运行当前平台的 Clippy。 |
| `make core-test` | 运行 Rust 工作区测试，对应 `cargo test --locked --workspace`。 |
| `make test` | 运行工作区测试，构建应用并执行 Swift 回归测试，覆盖 C 接口、渲染、PNG、文件登记、偏好设置与录屏权限。 |
| `make ui-test` | 在已登录的 macOS 桌面测试菜单、快捷键、权限提示和深浅色布局。使用合成画面、临时快捷键和独立剪贴板，预览输出到 `build/test-*.png`。 |
| `make transfer-test` | 包含默认跳过的快传测试，覆盖设备发现、配对、断线、进程退出、重启续传和取消。设备发现用例需要回环组播。 |

测量快传时可在已配置 Cargo 的终端运行 `LUMA_TEST_MIB=256 LUMA_TEST_FILES=2000 cargo test --locked --release -p luma-transfer -- --include-ignored --nocapture --test-threads=2`。测试使用临时目录，在回环接口上传输大文件和 2,000 个小文件。吞吐量仅供同机比较。发现设备的用例需要系统允许回环组播。

#### 本地签名与调试

新项目默认使用临时签名，重新构建后可能需要[重新授权录屏](usage.md#mac-录屏权限)。为保持签名稳定，可在 Git 忽略的 `.toolchain/signing-identity` 中写入一行代码签名证书名称或指纹。也可运行 `make macos SIGN_IDENTITY="证书名称"` 指定签名。

已有开发者签名时，配置缺失或无效会阻止静默降级。本地构建不会请求 Apple 时间戳或提交公证。调试时只启动项目中的 `build/Luma.app`，避免用同一应用标识运行多个版本。

### Windows x64

安装 Rust、MSVC 和 Windows SDK。在 PowerShell 中运行 [run.ps1](../run.ps1) 即可启动或重启当前工作区的 Luma。

```powershell
.\run.ps1
```

脚本先在 `target\restart` 编译。构建成功后才请求当前会话中从本项目 `target\release\Luma.exe` 启动的实例退出，替换文件并重新启动。运行 `.\run.ps1 -WhatIf` 仍会编译，但只预览退出、替换和启动操作。

#### 手动构建与测试

在 Visual Studio 开发者 PowerShell 中确认 `rc.exe` 可用。若当前项目的 Luma 正在运行，先从托盘退出，避免构建时无法替换可执行文件。

```powershell
cargo build -p luma-windows --release --locked
.\target\release\Luma.exe
```

运行工作区测试。第二条命令还会执行需要回环组播的快传测试。

```powershell
cargo test --locked --workspace
cargo test --locked -p luma-transfer -- --include-ignored --nocapture
```

### 在 Mac 上构建 Windows 版本

安装 [LLVM-MinGW](https://github.com/mstorsjo/llvm-mingw/releases)，将其 `bin` 目录加入 `PATH` 或用 `LLVM_MINGW_BIN` 指向该目录。为 Make 使用的 Rust 工具链安装目标平台后构建。

```sh
rustup target add x86_64-pc-windows-gnullvm
make windows
```

[交叉编译脚本](../scripts/cross-windows.sh) 会将图标同步到 `apps/windows/Luma.ico`，输出未签名的 `build/Luma.exe`。更换图标时，按[图标说明](../assets/README.md)替换原稿，再执行 `make macos windows`。

在同一交叉编译环境运行 `make windows-lint` 可检查 Windows 专用代码和测试。两个检查目标使用 Clippy，`make lint` 还需要 rustfmt。Windows 客户端测试使用合成截图比对移动预览与导出像素，并在临时目录验证清理时间和策略切换。

## 代码和边界

macOS 和 Windows 的设置窗口、快传面板都跟随各自系统的浅色或深色外观。菜单层级、快捷键、背景用色和验收方法见 [Luma 设计规范](design.md)。

| 路径 | 内容 |
| --- | --- |
| [`crates/luma-core/src/session.rs`](../crates/luma-core/src/session.rs) | 以截图物理像素为基准的几何模型、笔迹与操作历史 |
| [`crates/luma-core/src/store.rs`](../crates/luma-core/src/store.rs) | 安全创建文件、登记、到期调度与所有权核对 |
| [`crates/luma-core/include/luma.h`](../crates/luma-core/include/luma.h) | Swift 使用的 C ABI |
| [`crates/luma-transfer`](../crates/luma-transfer) | 设备发现、配对、TLS 直连、独立文本队列、加密任务记录和跨重启续传 |
| [`apps/macos`](../apps/macos) | SwiftUI 设置、Carbon 全局快捷键、ScreenCaptureKit 和分层 AppKit 画布 |
| [`apps/windows`](../apps/windows) | Win32、Direct2D 与 DirectWrite 界面、WinRT 接收通知、GDI 单帧抓取、GDI+ 标注和后台 PNG 编码 |
| [`assets`](../assets) | 图标原稿和生成说明 |

首版每次选区限于一台显示器。Mac 允许在任一显示器框选，Windows 捕获触发时鼠标所在的显示器。对受系统保护的窗口可能得到空白内容。Windows 使用 SDR 输出，HDR 和混合缩放仍需实机验证。

两端的[提取文字](usage.md#提取文字)共用 [DeepSeek OCR 客户端](../crates/luma-core/src/ocr.rs)。密钥优先从系统凭据存储读取，其次是环境变量和用户目录下的 `.env`。从项目的 `target/debug`、`target/release` 或 `build/Luma.app` 运行时，最后还会检查仓库根目录的 `.env` 中的 `DEEPSEEK_API_KEY`。密钥仅在运行时读取，请勿打包或提交。

截图翻译使用[版面识别](../crates/luma-core/src/ocr/inline.rs)定位文字，在本地采样底色和字色，再按编号批量翻译。Windows 用 GDI、macOS 用 Core Text 在原始像素尺寸下排版。译图和标注分层保存到完成截图时。提取文字窗口只翻译编辑区内的文字。

当前源码支持悬停预览、单击选窗和拖动框选。窗口列表每次截图只取一次，详见[自动框选窗口的实现与验收](window-selection-proposal.md)。

### 设备发现与断点续传

- [设备发现](../crates/luma-transfer/src/discovery.rs)　两端共用 mDNS 监听和设备表。打开面板或进入等待续传时会主动查询，2 秒内的重复请求合并。面板打开或有传输任务时每 8 秒重启一轮查询，后台空闲时每 60 秒一轮。每轮内由 mDNS 自动重试。收到离线通知时立即移除地址，未收到回复时在后续轮次检查，至少保留 12 秒。地址变化会唤醒续传队列并通知界面，不改变配对和默认目标。
- [连接与重试](../crates/luma-transfer/src/resume.rs)　每条发送流保持 8 MiB 的确认窗口，每 2 MiB 确认一次。网络短暂中断可从内存继续。断线重试从 0.4 秒逐步退避到 8 秒，发现新地址可提前重连。
- [文件校验](../crates/luma-transfer/src/files.rs)　大文件按 4 MiB 分段校验，首段后每到 16 MiB 边界保存断点，正常退出时再保存最后一个完整段。重开时直接定位到断点并核对末段。异常退出留下多余数据或临时文件元数据变化时，会额外复核已保存部分。
- [任务记录](../crates/luma-transfer/src/journal.rs)　任务和断点保留 7 天。存储位置与恢复条件见[使用指南](usage.md#断网退出或重启后自动续传)。

## 实机验收

### 截图与设置

1. 在普通文本编辑器内触发截图，反向拖选区域，在框内画两个矩形并用画笔写字，撤销和重做。确认后在终端粘贴路径，再到绘图应用粘贴图片。用路径打开文件，检查两张图的方向、颜色和标注一致，均无工具栏和遮罩。点「复制上次截图路径」后检查只剩文本。
2. 再次截图，按 Esc。确认原剪贴板内容和截图目录均未被改变。
3. 选一个未占用的组合键并重新启动，确认新键生效。录制一个已占用的组合键，确认应用提示错误。
4. 在独立的测试账户里用一分钟保留期保存两张测试截图，修改其中一张，确认仅未修改的截图进入废纸篓或回收站。
5. 在不同缩放的双屏上，分别验证像素尺寸、拖动边界、工具栏位置、全屏应用和 Esc 退出。

### 跨设备快传

1. 两台电脑打开快传，先拒绝一次配对请求。两端均使用 `main` 时，同时发起配对，确认两边显示相同的验证码。配对后互换发送端，用中英文文本、截图、粘贴的图片、重名文件、嵌套目录和大文件测试。传输中发送文本并验证文件内容，取消时确认不会留下冒充完整文件的半成品。
2. 在 Finder 和资源管理器拖文件到右边缘，确认浮窗出现后释放即可发送。关闭浮窗测试直发和后台接收，重启确认默认设备不变，断开网络和解除配对后确认不会误发。
3. 在两端分别发起一次大文件夹传输。传输中断开 Wi-Fi，待浮窗显示等待状态后恢复网络。确认无需点按即可继续，已完成的文件没有重复副本，最终文件摘要与源文件相同。重复测试，在等待时取消，确认联网后不会恢复已取消的任务。
4. 在大文件传输中分别退出发送端、接收端和两端，再次打开后检查恢复进度、文件摘要和同名副本。两端开启「开机启动」，重启登录并恢复网络，确认无需打开浮窗。传输中排队图片，确认重启后能按顺序送达，未复制的文本仍可复制。
5. 按[接收通知验收步骤](transfer-ui-proposal.md#实机验收)测试两端的通知、历史消息点击和关闭快传后的行为。
6. 先退出默认设备上的 Luma，保持本机快传面板打开。启动另一台电脑的快传，确认面板提示在线数量且默认目标不变。再启动默认设备上的 Luma，确认面板自动恢复可发送状态，无需重新打开面板。交换两端重复一次。
