# 截图时自动框选窗口

进入截图时立即高亮鼠标下最靠前的应用窗口，移动鼠标切换高亮，单击选中，直接拖动仍可自由框选。选中后沿用现有的标注、边框调整、移动和保存操作。

首版只匹配顶层窗口和独立对话框。比如浏览器被聊天窗口挡住一角，鼠标放在浏览器露出的部分，会框出浏览器在当前屏幕内的矩形，导出的图片仍包含挡住它的聊天窗口。若要得到无遮挡的浏览器内容，需要单独捕获窗口图像，连同预览底图和坐标一起切换，属于另一项能力。

## 数据从哪里来

沿用[一次触发只捕获一帧](usage.md#截图保存位置)的约定。在隐藏 Luma 界面后、显示截图遮罩前，紧邻抓帧操作取一次窗口列表。窗口位置与屏幕像素可能存在短暂时间差，抓帧后固定这份列表。鼠标移动只查内存，避免命中置顶遮罩或让选框追着后台已移动的窗口跑。列表为空或读取失败时照常手动框选。

| 层 | 输入与职责 | 输出 |
| --- | --- | --- |
| 原生采集 | 读取顶层窗口的层级和边界，过滤自身、桌面、系统栏、隐藏及最小化窗口。逐屏求交，换算成原图像素 | 每张冻结图配一份从前到后排列的矩形列表。窗口句柄、标题、进程信息均不进入核心 |
| [共享 Session](../crates/luma-core/src/session.rs) | 按顺序找第一个包含指针的矩形，区分单击和拖动，统一提交选区 | 临时预览和原有 `area` 分开提供 |
| 原生编辑器 | 用预览矩形绘制亮区和轮廓。只用正式选区控制手柄、工具栏、标注和完成操作 | 继续按 `area` 从冻结图裁剪并合成标注 |

## 核心手势

直接把高亮写入 `area` 会让 `Session::hit` 在选区内部返回 `MOVE` 或 `DRAW`，用户就无法从窗口内部开始框选。为此，`Session` 单独保存候选列表，按下时用 `Gesture::PendingWindow(origin, rect)` 锁定目标。

| 输入 | 行为 |
| --- | --- |
| 显示遮罩、空闲移动或按 N 重选 | 无正式选区时按当前指针预览。离开画布就清除高亮。重选保留本帧候选，切换到 V 移动已有选区时不触发匹配 |
| 鼠标按下 | 用实际按下点重新命中，避免依赖上一次移动事件。命中则锁定起点和候选，未命中直接走原有 `Gesture::Select` |
| 按住移动 | 以 3 个逻辑像素乘 `scale` 作为容差。任一轴超过容差，立即从原始按下点开始手动框选。本次手势即使拖回起点也不再选窗 |
| 松开 | 保留 `up` 先调用 `drag` 的顺序，确保只收到按下和松开也能处理拖动。仍在等待单击时才提交锁定矩形。两种有效选区共用清空笔迹和重做历史、进入矩形工具的逻辑 |
| 已有选区 | 保留工具栏、边角调整、V 移动、双击完成、全屏和取消的现有优先级。仅悬停时按回车不保存 |

候选按左闭右开、上闭下开命中，避免相邻窗口共享一列像素。现有 `Rect::contains` 包含右边和下边，保留给编辑手势。候选先裁到画布内，丢弃非有限值和不足 2 × 2 像素的矩形。

Windows 直接调用 Rust。macOS 通过 [luma.h](../crates/luma-core/include/luma.h) 和 [ffi.rs](../crates/luma-core/src/ffi.rs) 的两个入口调用同一逻辑，保留 `LumaState` 的布局。

```c
void luma_set_window_rects(LumaSession *s, const LumaRect *rects, size_t count);
LumaRect luma_window_preview(const LumaSession *s, LumaPoint p);
```

初始化时同步复制矩形，数量为零时允许空指针。查询在等待单击时返回锁定矩形，空闲且无选区时按点查找，其他情况返回空矩形。界面只缓存上次绘制的预览，候选未变时跳过重绘。按下、拖动和松开继续用现有接口。

## 平台接入

### Windows

- [App::freeze](../apps/windows/src/host.rs) 已在显示遮罩前调用 [Editor::capture](../apps/windows/src/editor.rs)。在 `Surface::freeze` 附近收集触发截图时鼠标所在屏的候选，保留 `from_surface` 用于离屏测试。
- [窗口采集模块](../apps/windows/src/editor/windows.rs) 用 [GetTopWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-gettopwindow) 和 [GW_HWNDNEXT](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getwindow) 从前到后遍历一次，跳过已销毁的窗口。遇到重复句柄、覆盖整屏的有效候选或达到 4096 次上限时提前停止。
- 排除 [DWMWA_CLOAKED](https://learn.microsoft.com/en-us/windows/win32/api/dwmapi/ne-dwmapi-dwmwindowattribute) 窗口。优先用 `DWMWA_EXTENDED_FRAME_BOUNDS` 取得可见边框，失败才回退到 [GetWindowRect](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getwindowrect)，后者可能包含隐形缩放边框。在现有 PerMonitorV2 上下文中统一到物理像素，减去 `screen.left/top`，支持负原点，避免再次乘 DPI。
- 初次显示和重选时按当前光标位置预览。`Editor::event` 接收空闲移动和离开事件，候选切换时只请求重绘新旧矩形及受影响的提示区。`paint` 复用亮区和描边，[Surface::export](../apps/windows/src/graphics.rs) 只读取冻结图和笔迹。

### macOS

- [Screens.capture](../apps/macos/Sources/Screen.swift) 从 `SCShareableContent` 取出可选的 [SCWindow.windowID](https://developer.apple.com/documentation/screencapturekit/scwindow/windowid)。后台查询 Core Graphics 的[屏上窗口列表](https://developer.apple.com/documentation/coregraphics/cgwindowlistoption/optiononscreenonly)，保留匹配 ID 的窗口及其前后顺序。查询和抓屏并行，各屏共用一次查询的结果。每屏投影遇到覆盖整屏的候选就停止。
- [窗口边界](https://developer.apple.com/documentation/coregraphics/kcgwindowbounds) 与 [CGDisplayBounds](https://developer.apple.com/documentation/coregraphics/cgdisplaybounds(_:)) 使用同一套全局左上坐标。求交后减去显示器原点，再按实际图宽、图高与显示器宽、高的比例分别换算两轴。对四条边取整后相减求宽高，避免混用 AppKit 的全局坐标和原图像素。
- [App.present](../apps/macos/Sources/App.swift) 为每屏建立画布。用跟踪区域接收非主窗口的移入、移出和移动事件。初始只预览指针所在屏，跨屏移动时清掉旧预览。悬停不要调用 `onActivate`，该回调会重置另一屏已有的选区和标注。将激活保留给实际按下和全屏操作。
- [CaptureView](../apps/macos/Sources/Overlay.swift) 在 `mouseMoved` 和进出画布时更新预览，`refresh` 只让遮罩、描边读取预览。保留 [CanvasModel.snapshot](../apps/macos/Sources/CaptureModel.swift) 的有效选区与空闲检查。

## 测试与实机验收

1. **共享核心**　用合成矩形验证前后遮挡、共边、空列表、单击抖动、反向拖选、越界后回拖、只有按下与松开、N 重选，以及已有选区的移动和重做。无候选时原测试应全部通过。
2. **Windows**　[Editor 离屏测试](../apps/windows/src/editor.rs)核对仅预览时无法保存、单击后可标注、输出像素无高亮边框。实机覆盖负原点副屏、125% 和 150% 缩放、最大化窗口、置顶对话框和任务栏。
3. **macOS**　[Verify.swift](../apps/macos/Tests/Verify.swift) 的合成事件测试核对两倍像素导出。实机验证不同缩放双屏、跨屏窗口只选当前屏部分、跨屏悬停不清除标注，以及退出后原剪贴板不变。
