# Luma

Luma 是一款常驻 macOS 菜单栏或 Windows 托盘的截图工具。框选、标注、按回车，Luma 会把截图保存为 PNG，并将**文件的绝对路径**复制到剪贴板，方便直接粘贴到终端、编辑器或聊天窗口。

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/settings-dark.png">
  <img src="docs/images/settings-light.png" width="518" alt="Luma 的 macOS 设置窗口，可调整全局截图快捷键、默认颜色和自动清理时间">
</picture>

## 开始使用

首次使用请先按[构建与测试](#构建与测试)中的步骤从源码构建。

**macOS 14 及以上**　打开 `build/Luma.app`。按 ⌥A，或点菜单栏的眠猫图标，选择「开始截图」。首次截图时，Luma 会通过 ScreenCaptureKit 按需请求访问。关闭设置窗口后，仍可从菜单栏打开设置或退出。

**Windows 10 / 11 x64**　运行 `target\release\Luma.exe`，在 Mac 上交叉编译的版本位于 `build/Luma.exe`。左键点托盘图标打开设置，右键打开快捷菜单。关闭设置窗口后，Luma 驻留托盘。若默认按键已被其他工具使用，请在设置里录制新组合键，再点「保存设置」。

1. 用快捷键或菜单栏、托盘菜单中的「开始截图」冻结画面。拖动鼠标框选区域。
2. 松开后默认进入矩形工具。继续拖动可画多个空心矩形。选颜色或点粗细按钮会保留当前工具。
3. 按 B 自由绘画，按 R 切回矩形。拖选区边框或角点调整大小，按 V 后可拖动整个选区。
4. 按回车或点「完成」。PNG 保存成功后，Luma 自动复制文件绝对路径。把焦点放在输入框，按 ⌘V 或 Ctrl+V 粘贴纯文本。菜单还可复制当前运行期间最近一次保存的路径。

| 操作 | macOS | Windows |
| --- | --- | --- |
| 默认全局截图键 | ⌥A | Alt+A |
| 选中整个显示器 | ⌘A | Ctrl+A |
| 矩形 / 画笔 / 移动选区 | R / B / V | R / B / V |
| 撤销 / 重做 | ⌘Z / ⇧⌘Z | Ctrl+Z / Ctrl+Shift+Z |
| 重新框选并清除标注 | N | N |
| 隐藏或显示工具栏 | Tab | Tab |
| 完成并复制路径 | Return / ⌘C | Enter / Ctrl+C |
| 取消本次截图 | Esc / 鼠标右键 | Esc / 鼠标右键 |

## 设置和清理

- macOS 点按设置中的快捷键，按下新组合键即可保存。Esc 取消录制。使用 ⌘、⌥、⌃ 中至少一种修饰键。Windows 使用带 Ctrl 或 Alt 的组合键。
- 「默认颜色」可独立设置选区边框、矩形和画笔共用的初始标注色。选区默认为白色细线，自动搭配对比描边。选区线、控制点、尺寸和工具栏不会写入 PNG。标注默认红色。截图时临时切换工具栏颜色只对本次生效。Mac 自动保存设置，Windows 需要点「保存设置」。
- macOS 保存到 `~/Pictures/Luma`，Windows 保存到用户的「图片」已知文件夹下的 `Luma`。路径以实际系统目录为准。macOS 保存期间正常退出会等待写入完成，写入失败时会取消退出并提示错误。
- 全新配置默认「永不」。可按分钟、小时、天指定保留时间。时间从每张截图创建时算起。更短的保留期可能让旧截图立即到期，应用会在生效前请求确认。
- 到期时仅尝试将本应用登记、名称和文件元数据仍匹配的截图移到废纸篓或回收站。用户移入的同名格式文件、移出目录的文件、符号链接、大小或修改时间有变化的文件会被跳过。Windows 仅对可用回收站的本地固定磁盘执行清理。清理记录存放在 `~/Library/Application Support/Luma/Receipts` 或 `%LOCALAPPDATA%\Luma\Receipts`。
- 清理记录写入失败时，已保存的 PNG 会保留，之后也不会自动清理。macOS 更改保留时间时会停止旧任务，剩余文件按新设置处理。已经交给系统移至废纸篓的文件不会自动还原。
- 退出应用后不会有额外进程执行清理。再次启动或电脑唤醒时补查到期项。需要长期保存的截图请复制或移动到其他目录。清理后旧路径将失效。
- 仅在用户触发时捕获一帧，文件及标注留在本机。若图片目录由系统的网盘服务同步，文件也会遵循该目录的同步规则。

## Mac 录屏权限

- 打开设置和切回 Luma 时只做系统预检。系统已允许录屏或检查成功时，设置页会自动收起权限提示。权限待确认时，可在设置底部点「检查权限」，也可直接用快捷键或菜单栏发起截图。单独检查权限不会截取或保存画面。
- 若显示「录屏权限未生效」，点「系统设置」，在「隐私与安全 → 录屏与系统录音」中开启 Luma。返回后若提示已消失，可以直接截图。若仍有提示，点「重新检查」或「重启 Luma」后再试。
- 如果刚更换签名，列表中已开的开关可能对应旧版本。重启仍无效时，仅移除旧的 Luma 条目，重新添加项目里的 `build/Luma.app`，按系统提示开启并重启。应用不会读写隐私数据库或重置其他应用的授权。
- 开发期间保持应用标识和签名身份稳定。苹果技术支持说明了[临时签名与隐私权限的问题](https://developer.apple.com/forums/thread/751658)。

## 构建与测试

两个平台都需要稳定版 Rust 工具链（1.85 或更新版本）。先获取项目源码。

```sh
git clone https://github.com/zhuangqi/Luma.git
cd Luma
```

### macOS

安装 Apple Command Line Tools，使用 Swift 5.9 或更新版本。在项目根目录运行以下命令。

```sh
make run       # 构建并打开 build/Luma.app
make test      # 运行核心和 macOS 回归测试
make ui-test   # 在已登录的 macOS 桌面运行界面测试
```

- 只构建应用可运行 `make macos`。默认使用环境中的 Rust 工具链。若存在 `.toolchain/cargo/bin/cargo`，Make 会优先使用项目本地工具链。
- `make test` 运行 Rust 测试及 Swift 与 Rust 接口、渲染、PNG、文件登记、偏好设置、录屏预检与实际访问不一致等回归测试。`make ui-test` 需要已登录的 macOS 桌面，使用合成画面、临时快捷键和独立剪贴板，并验证深浅色设置窗口在授权、撤销和重新检查时的布局。测试预览位于 `build/test-*.png`。
- 生成的 Mac 应用以本机 CPU 架构为目标。本地身份在 `.toolchain/signing-identity` 中单独指定，内容为一行代码签名证书名称或指纹。此文件被 Git 忽略，不包含私钥。也可使用 `make macos SIGN_IDENTITY="证书名称"` 指定签名。没有配置的新项目默认使用临时签名，重新构建可能需要重新授权。已有开发者签名时，配置缺失或无效会阻止静默降级。此构建用于本机，未向 Apple 发送时间戳或公证请求。
- 更换图标时替换 `assets/Luma.png` 和菜单栏单色模板 `assets/MenuBar.svg` 后执行 `make macos windows`。构建脚本按图标内容命名 macOS 资源，生成全新的签名应用包和 Windows ICO。调试时请只启动项目中的 `build/Luma.app`，避免用同一个应用标识运行多个版本。

### Windows x64

在安装了 Windows SDK 的 Visual Studio 开发者 PowerShell 中运行以下命令。使用 MSVC 工具链时需有 `rc.exe`。

```powershell
cargo test --locked --workspace
cargo build -p luma-windows --release --locked
.\target\release\Luma.exe
```

在 Mac 上交叉编译时，安装 [LLVM-MinGW](https://github.com/mstorsjo/llvm-mingw/releases) 并设置 `LLVM_MINGW_BIN` 指向其 bin 目录，执行 `rustup target add x86_64-pc-windows-gnullvm` 后运行 `make windows`。输出位于 `build/Luma.exe`。当前 Windows 构建未做发行签名。

## 代码和边界

| 路径 | 内容 |
| --- | --- |
| `crates/luma-core/src/session.rs` | 以截图物理像素为基准的几何模型、笔迹与操作历史 |
| `crates/luma-core/src/store.rs` | 安全创建文件、登记、到期调度与所有权核对 |
| `crates/luma-core/include/luma.h` | Swift 使用的 C ABI |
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
