# Luma 设计规范

[返回首页](../README.md) · [菜单与设置](#菜单与设置) · [macOS 窗口背景](#macos-窗口背景) · [Windows 窗口背景](#windows-窗口背景) · [实机验收](development.md#实机验收)

## 菜单与设置

在 macOS 菜单栏和 Windows 托盘菜单中，最上面只放已开启的「开始截图」和「局域网快传」。快捷键显示在右侧的系统快捷键栏，随用户改键同步更新。组合键被占用时保留可点击的菜单入口，隐藏未成功注册的按键，在设置中提示冲突。

- 有可用的最近截图时，「复制上次截图路径」放在操作区下方，与「打开文件夹」同组。
- 两项功能都开启时，「打开文件夹」展开「截图文件夹」和「快传接收文件夹」。只开启一项时，直接打开对应目录。两项都关闭时，菜单只显示「设置…」和「退出 Luma」。
- 快传面板右上角用于选择设备、配对和解除配对。功能开关统一放在设置中。关闭面板继续后台收发，关闭快传则停止监听，保留配对和有效的断点。用户可在面板明确取消任务。

| 设置页 | 内容 | 关闭后的行为 |
| --- | --- | --- |
| 通用 | 截图、局域网快传、开机启动三个独立开关 | 关闭功能会隐藏对应的菜单入口并注销快捷键。开机启动单独保留。 |
| 截图 | 开始截图的快捷键、颜色、保存位置、自动清理和 Mac 录屏权限 | 关闭截图会暂停清理并隐藏「发送上次截图」。已保存的图片和设置保留。 |
| 快传 | 打开面板的快捷键、剪贴板直发、拖文件到屏幕右侧打开快传、接收位置 | 可分别关闭直发和拖放触发。关闭快传会停止设备发现、收发和边缘检测，再次开启时恢复原有偏好。 |

三个快捷键分别可改。macOS 即时保存，Windows 点击「保存设置」后统一应用。

| 操作 | macOS 默认键 | Windows 默认键 | 触发结果 |
| --- | --- | --- | --- |
| 开始截图 | ⌥A | Alt+A | 进入截图选区。 |
| 打开快传面板 | ⌥⇧S | Alt+Shift+S | 只显示面板，等用户拖入或粘贴。 |
| 剪贴板直发 | ⌥S | Alt+S | 发送给在线的默认设备。没有可用设备时打开面板提示选择。 |

拖放设置使用「拖文件到屏幕右侧打开快传」，并写明「默认设备在线时，拖到面板上松手即发」。关闭这项设置后，仍能用快捷键打开面板并拖入文件。

## 设置与快传共用背景

macOS 和 Windows 分别采用本机的默认应用外观。**同一台电脑上，设置窗口与快传面板的外层底色相同，设置分组与快传中央拖放区的底色也相同。** 两个平台使用相同的分层规则，实际颜色由各自的系统提供。

- 窗口边距、快传标题区和底部操作区使用系统背景原色。图标中的米白色只用于品牌资源。
- 普通模式下，分组和拖放区在窗口底色上叠加 3.5% 的系统前景色。搜索、配对、传输和等待续传都保持这一层级。
- 切换外观时，已打开的窗口原位更新。窗口重新显示时使用当前外观。保留未保存的输入、传输状态和用户选定的截图边框色、标注色。

## macOS 窗口背景

设置窗口和快传面板共用 [WindowColors](../apps/macos/Sources/WindowColors.swift)。使用动态系统颜色，随 macOS 外观变化。

| 区域 | 共用颜色 | 使用方式 |
| --- | --- | --- |
| 设置窗口、快传面板外层 | `WindowColors.background` | 使用系统 `NSColor.windowBackgroundColor`，覆盖标题、边距和底部操作区。 |
| 设置分组、快传中央拖放区 | `WindowColors.panel` | 在窗口底色上叠加 3.5% 不透明度的系统 `labelColor`。浅色下略深，深色下略亮。 |

快传的无边框 `NSPanel` 保留透明底，让圆角外侧透出桌面。圆角内部由 SwiftUI 绘制窗口背景。拖入有效内容时，只有拖放区临时高亮。移出或松手后恢复分组底色。

| 浅色外观 | 深色外观 |
| --- | --- |
| <img src="images/drop-light.png" width="368" alt="macOS 浅色快传面板"> | <img src="images/drop-dark.png" width="368" alt="macOS 深色快传面板"> |
| <img src="images/settings-light.png" width="518" alt="macOS 浅色通用设置"> | <img src="images/settings-dark.png" width="518" alt="macOS 深色通用设置"> |
| <img src="images/quick-light.png" width="518" alt="macOS 浅色快传设置"> | <img src="images/quick-dark.png" width="518" alt="macOS 深色快传设置"> |

另见截图设置的[浅色预览](images/capture-light.png)和[深色预览](images/capture-dark.png)。

### 验收

在 Mac 上运行 `make ui-test`。测试覆盖菜单分组、开关持久化、热键冲突与释放。它会在同一个快传面板上切换浅色与深色，分别对比设置和快传的窗口边距、分组空白处。两处取样均应与对应的设置区域一致。可在 `build/test-drop-search.png` 和 `build/test-drop-search-dark.png` 查看渲染结果。

## Windows 窗口背景

Windows 10 和 11 上，设置窗口和快传面板共用一份 [WindowColors](../apps/windows/src/theme.rs)。当 Windows 的「默认 Windows 模式」和「默认应用模式」分别设置时，以**默认应用模式**为准。

| 区域 | 颜色来源与行为 |
| --- | --- |
| 设置窗口、快传面板外层 | 取 `UISettings.GetColorValue(Background)`。设置标题栏由系统绘制，支持时通过 `DWMWA_USE_IMMERSIVE_DARK_MODE` 同步深浅外观。 |
| 设置分组、快传中央拖放区 | 在系统背景上混入 3.5% 的 `Foreground`。分隔线与输入框也由这对系统色派生。选中的标签、已开启的开关、保存按钮和传输进度优先使用系统强调色。 |
| 文字与操作控件 | 正文使用系统前景色。快捷键、复选框、时间单位和保存按钮应保持可读，保留原生键盘操作和焦点提示。 |
| 对比度主题 | 优先使用系统 `COLOR_WINDOW` 和 `COLOR_WINDOWTEXT` 原色。取消分组混色，用轮廓区分层级，原生控件由系统绘制。 |

[系统颜色适配](../apps/windows/src/theme/system.rs)按微软的 [Win32 主题指南](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/ui/apply-windows-themes)读取配色。`ColorValuesChanged` 或系统主题、颜色和设置变更通知会触发主线程刷新。绘制时只使用缓存，颜色变化才重绘两个窗口。若无法读取 WinRT 系统色，使用 Win32 窗口与文字色，并在能读取 `AppsUseLightTheme` 时匹配应用模式。

[绘制模块](../apps/windows/src/canvas.rs)用 Direct2D 绘制插画、按钮和圆角，用 DirectWrite 测量和排版。首次使用绘制设备时先在屏幕外检查文字和圆角。文字缺失或边缘未平滑时使用 [GDI 兼容绘制](../apps/windows/src/canvas/fallback.rs)。绘制过程中设备丢失时用 GDI 重画整帧，下一帧重新检测。

窗口和输入框保留原生行为。快传面板支持 Tab / Shift+Tab 切换操作、回车或空格执行。绘制和点击共用布局边界，跨屏时根据新 DPI 加载图标。按下到松开期间如果配对请求、收件设备或取消目标发生变化，原点击失效。详见[快传通知与 Windows 绘制](transfer-ui-proposal.md)。

### 兼容绘制预览

| 浅色外观 | 深色外观 |
| --- | --- |
| <img src="images/windows-drop-light.png" width="368" alt="Windows 浅色快传面板"> | <img src="images/windows-drop-dark.png" width="368" alt="Windows 深色快传面板"> |
| <img src="images/windows-settings-light.png" width="510" alt="Windows 浅色通用设置"> | <img src="images/windows-settings-dark.png" width="510" alt="Windows 深色通用设置"> |
| <img src="images/windows-quick-light.png" width="510" alt="Windows 浅色快传设置"> | <img src="images/windows-quick-dark.png" width="510" alt="Windows 深色快传设置"> |

另见截图设置的[浅色预览](images/windows-capture-light.png)和[深色预览](images/windows-capture-dark.png)。

以上预览来自 Wine 虚拟显示器上的 Win32 客户区测试，使用 GDI 兼容绘制、200% 缩放和文泉驿正黑替代字体。Direct2D 效果、实际字体和系统标题栏需在 Windows 桌面上核对。

### 验收

在 Windows 上运行 `cargo test --locked -p luma-windows`。[窗口绘制测试](../apps/windows/src/host/tests.rs)在 100%、125%、150%、175% 和 200% 缩放下检查窗口和分组底色、控件文字、快传插画的连续性以及配对按钮的点击边界。设置环境变量 `LUMA_TEST_IMAGES` 为已有目录的绝对路径即可导出预览。

1. 同时打开设置和快传，在 Windows「个性化 → 颜色」切换应用的浅色与深色模式。两处背景应同步更新，快捷键和清理时间应清晰可读。检查支持深色标题栏的系统是否同步切换。
2. 将 Luma 收回托盘，切换应用外观后重新打开两个窗口。检查窗口配色和未保存的输入，确认无需重启。
3. 启用对比度主题，检查两处窗口底色、分组轮廓及键盘焦点是否清晰。关闭对比度主题后应恢复当前应用外观。
4. 两端分别测试只开截图、只开快传、两项都开和两项都关。核对菜单项、文件夹目的地和快捷键是否对应。重启后检查开关及自定义快捷键是否保留。
5. 传输中关闭快传，验证配对、断点和已接收的文件得到保留。重新开启后，检查仍在保留期内的任务能否自动续传。
