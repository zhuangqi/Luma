use crate::{
    dispatch::dispatch,
    editor::{Decision, Editor},
    settings::*,
    windows_io::*,
};
use std::{
    cell::RefCell,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::mpsc,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{
        Dwm::DwmFlush,
        Gdi::*,
        GdiPlus::{GdiplusShutdown, GdiplusStartup, GdiplusStartupInput},
    },
    System::{Com::*, LibraryLoader::GetModuleHandleW},
    UI::{Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};

const TRAY: u32 = WM_APP + 1;
const PREPARE: usize = 1;
const EXPIRY: usize = 2;
const MAIN_CLASS: &str = "Luma.Capture.Settings.1";
const OVERLAY_CLASS: &str = "Luma.Capture.Overlay.1";

thread_local! {
    static APP:RefCell<Option<App>>=const{RefCell::new(None)};
}

unsafe fn message(hwnd: HWND, text: &str) {
    MessageBoxW(
        hwnd,
        wide(text).as_ptr(),
        wide("Luma").as_ptr(),
        MB_OK | MB_ICONWARNING,
    );
}
fn into_array(dst: &mut [u16], text: &str) {
    let n = dst.len() - 1;
    for (d, c) in dst.iter_mut().take(n).zip(text.encode_utf16()) {
        *d = c;
    }
}
struct App {
    settings: Settings,
    lib: Library,
    overlay: HWND,
    editor: Option<Editor>,
    previous: HWND,
    icon: HICON,
    taskbar: u32,
    busy: bool,
    preparing: bool,
    latest: Option<PathBuf>,
    tx: mpsc::Sender<Result<luma_core::Saved, String>>,
    rx: mpsc::Receiver<Result<luma_core::Saved, String>>,
}
impl App {
    fn hwnd(&self) -> HWND {
        self.settings.hwnd
    }
    unsafe fn tray(&self, cmd: u32, msg: Option<&str>) -> bool {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd(),
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        into_array(&mut data.szTip, "Luma · 截图与标注");
        if let Some(text) = msg {
            data.uFlags = NIF_INFO;
            into_array(&mut data.szInfoTitle, "Luma");
            into_array(&mut data.szInfo, text);
            data.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
        }
        Shell_NotifyIconW(cmd, &data) != 0
    }
    unsafe fn show(&self) {
        if self.editor.is_none() {
            ShowWindow(self.hwnd(), SW_SHOWNORMAL);
            SetForegroundWindow(self.hwnd());
            InvalidateRect(self.hwnd(), null(), 0);
        }
    }
    unsafe fn menu(&mut self) {
        let menu = CreatePopupMenu();
        let item = |id, text: &str| {
            AppendMenuW(menu, MF_STRING, id as usize, wide(text).as_ptr());
        };
        item(START, "开始截图");
        if self.latest.as_ref().is_some_and(|p| p.is_file()) {
            item(COPY, "复制上次截图路径");
        }
        item(FOLDER, "打开截图文件夹");
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        item(SETTINGS, "设置…");
        item(QUIT, "退出 Luma");
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        SetForegroundWindow(self.hwnd());
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            self.hwnd(),
            null(),
        );
        DestroyMenu(menu);
        PostMessageW(self.hwnd(), WM_NULL, 0, 0);
        if id != 0 {
            PostMessageW(self.hwnd(), WM_COMMAND, id as usize, 0);
        }
    }
    unsafe fn sweep(&mut self) {
        KillTimer(self.hwnd(), EXPIRY);
        let ttl = self.settings.config.ttl();
        if ttl == 0 {
            return;
        }
        let report = luma_core::sweep(&self.lib.root, &self.lib.receipts(), ttl, |p| recycle(p));
        if report.next_secs > 0 {
            let ms = report.next_secs.saturating_mul(1000).min(86400000) as u32;
            SetTimer(self.hwnd(), EXPIRY, ms, None);
        }
    }
    unsafe fn start(&mut self) {
        if self.busy || self.preparing || self.editor.is_some() {
            return;
        }
        let fg = GetForegroundWindow();
        self.previous = if fg == self.hwnd() { null_mut() } else { fg };
        let visible = IsWindowVisible(self.hwnd()) != 0;
        ShowWindow(self.hwnd(), SW_HIDE);
        if visible {
            self.preparing = true;
            SetTimer(self.hwnd(), PREPARE, 150, None);
        } else {
            self.freeze();
        }
    }
    unsafe fn freeze(&mut self) {
        self.preparing = false;
        DwmFlush();
        let Some(editor) = Editor::capture(self.settings.config.colors) else {
            message(
                self.hwnd(),
                "无法读取当前显示器，请检查是否处于受保护的桌面。",
            );
            return;
        };
        let r = editor.screen;
        self.editor = Some(editor);
        SetWindowPos(
            self.overlay,
            HWND_TOPMOST,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_SHOWWINDOW,
        );
        SetForegroundWindow(self.overlay);
        SetFocus(self.overlay);
        InvalidateRect(self.overlay, null(), 0);
    }
    unsafe fn close_editor(&mut self, save: bool) {
        let Some(editor) = self.editor.take() else {
            return;
        };
        if GetCapture() == self.overlay {
            ReleaseCapture();
        }
        ShowWindow(self.overlay, SW_HIDE);
        if !self.previous.is_null() && IsWindow(self.previous) != 0 {
            SetForegroundWindow(self.previous);
        }
        if !save {
            return;
        }
        let Some((pixels, w, h)) = editor.shot.export(editor.model.area, &editor.model.strokes)
        else {
            message(self.hwnd(), "无法合成截图。");
            return;
        };
        self.busy = true;
        let hwnd = self.hwnd() as usize;
        let tx = self.tx.clone();
        let lib = self.lib.clone();
        std::thread::spawn(move || {
            let result = lib.save(&pixels, w, h).map_err(|e| e.to_string());
            if tx.send(result).is_ok() {
                // Wake an idle UI thread. The channel owns the result.
                PostMessageW(hwnd as HWND, WM_NULL, 0, 0);
            }
        });
    }
    unsafe fn saved(&mut self) {
        let Ok(result) = self.rx.try_recv() else {
            return;
        };
        self.busy = false;
        match result {
            Ok(saved) => {
                let copied = copy_path(self.hwnd(), &saved.path);
                self.latest = Some(saved.path);
                let text = if !copied {
                    "已保存。剪贴板暂不可用，可从托盘菜单重新复制。"
                } else if !saved.tracked {
                    "已复制路径。这张截图未能登记，将自动保留。"
                } else {
                    "已复制文件路径，按 Ctrl+V 粘贴。"
                };
                self.tray(NIM_MODIFY, Some(text));
                self.sweep();
            }
            Err(e) => message(self.hwnd(), &format!("无法保存截图。\n{e}")),
        }
    }
    unsafe fn command(&mut self, w: usize) {
        self.settings.set_unit(w);
        match (w & 0xffff) as u32 {
            START => self.start(),
            APPLY => match self.settings.apply(&self.lib) {
                Ok(true) => {
                    self.sweep();
                    ShowWindow(self.hwnd(), SW_HIDE);
                }
                Ok(false) => {}
                Err(e) => message(self.hwnd(), e),
            },
            SETTINGS => self.show(),
            id @ (BORDER_COLOR | INK_COLOR | RESET_COLORS) if w >> 16 == BN_CLICKED as usize => {
                self.settings.choose_color(id)
            }
            FOLDER => {
                if !self.lib.open(self.hwnd()) {
                    message(self.hwnd(), "无法打开图片文件夹。");
                }
            }
            COPY => {
                if let Some(path) = &self.latest {
                    if !path.is_file() || !copy_path(self.hwnd(), path) {
                        message(self.hwnd(), "文件已移动或剪贴板不可用。");
                    }
                }
            }
            QUIT if !self.busy => {
                self.tray(NIM_DELETE, None);
                PostQuitMessage(0);
            }
            _ => {}
        }
    }
    unsafe fn handle(&mut self, h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        if msg == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            if h == self.hwnd() {
                self.settings.paint(dc);
            } else if let Some(e) = &self.editor {
                e.paint(dc, ps.rcPaint);
            }
            EndPaint(h, &ps);
            return Some(0);
        }
        if msg == WM_ERASEBKGND {
            return Some(1);
        }
        if h == self.overlay {
            if matches!(
                msg,
                WM_LBUTTONDOWN
                    | WM_LBUTTONUP
                    | WM_RBUTTONDOWN
                    | WM_MOUSEMOVE
                    | WM_LBUTTONDBLCLK
                    | WM_KEYDOWN
                    | WM_SYSKEYDOWN
                    | WM_CANCELMODE
                    | WM_CAPTURECHANGED
                    | WM_DISPLAYCHANGE
                    | WM_CLOSE
            ) {
                if let Some(e) = &mut self.editor {
                    match e.event(h, msg, w, l) {
                        Decision::Keep => {}
                        Decision::Close => self.close_editor(false),
                        Decision::Save => self.close_editor(true),
                    }
                }
                return Some(0);
            }
            if msg == WM_ACTIVATEAPP && w == 0 && self.editor.is_some() {
                self.close_editor(false);
                return Some(0);
            }
            return None;
        }
        match msg {
            WM_HOTKEY if w as i32 == self.settings.hot_id => self.start(),
            WM_TIMER if w == PREPARE => {
                KillTimer(h, w);
                if self.preparing {
                    self.freeze();
                }
            }
            WM_TIMER if w == EXPIRY => self.sweep(),
            WM_TIMECHANGE => self.sweep(),
            WM_POWERBROADCAST if w == 18 => self.sweep(),
            WM_DISPLAYCHANGE => self.close_editor(false),
            WM_CLOSE => {
                ShowWindow(h, SW_HIDE);
            }
            WM_COMMAND => self.command(w),
            WM_DPICHANGED if l != 0 => self
                .settings
                .resize((w & 0xffff) as u32, *(l as *const RECT)),
            TRAY => match l as u32 {
                WM_LBUTTONUP => self.show(),
                WM_RBUTTONUP => self.menu(),
                _ => {}
            },
            _ if msg == self.taskbar && msg != 0 => {
                self.tray(NIM_ADD, None);
            }
            _ => return None,
        }
        Some(0)
    }
}

unsafe extern "system" fn procedure(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let result = APP.with(|slot| {
        dispatch(
            slot,
            |app| app.handle(h, msg, w, l),
            |app| {
                if app.busy {
                    app.saved();
                }
            },
        )
    });
    result.unwrap_or_else(|| DefWindowProcW(h, msg, w, l))
}
unsafe fn init(instance: HINSTANCE, lib: Library) -> Option<App> {
    let icon = LoadIconW(instance, std::ptr::without_provenance(1));
    let main_class = wide(MAIN_CLASS);
    let overlay_class = wide(OVERLAY_CLASS);
    for (name, cursor) in [(&main_class, IDC_ARROW), (&overlay_class, IDC_CROSS)] {
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), cursor),
            lpszClassName: name.as_ptr(),
            hIcon: icon,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return None;
        }
    }
    let dpi = GetDpiForSystem();
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: (SETTINGS_WIDTH * dpi as i32 + 48) / 96,
        bottom: (SETTINGS_HEIGHT * dpi as i32 + 48) / 96,
    };
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
    AdjustWindowRectExForDpi(&mut frame, style, 0, 0, dpi);
    let width = frame.right - frame.left;
    let height = frame.bottom - frame.top;
    let h = CreateWindowExW(
        0,
        main_class.as_ptr(),
        wide("Luma 设置").as_ptr(),
        style,
        (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
        (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
        width,
        height,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    if h.is_null() {
        return None;
    }
    let overlay = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        overlay_class.as_ptr(),
        wide("Luma").as_ptr(),
        WS_POPUP,
        0,
        0,
        1,
        1,
        null_mut(),
        null_mut(),
        instance,
        null(),
    );
    if overlay.is_null() {
        return None;
    }
    let settings = Settings::new(h, &lib);
    let taskbar = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
    let (tx, rx) = mpsc::channel();
    Some(App {
        settings,
        lib,
        overlay,
        editor: None,
        previous: null_mut(),
        icon,
        taskbar,
        busy: false,
        preparing: false,
        latest: None,
        tx,
        rx,
    })
}

pub unsafe fn run() {
    let existing = FindWindowW(wide(MAIN_CLASS).as_ptr(), null());
    if !existing.is_null() {
        PostMessageW(existing, WM_COMMAND, SETTINGS as usize, 0);
        return;
    }
    let Some(lib) = Library::new() else {
        message(null_mut(), "无法访问用户图片文件夹。");
        return;
    };
    let com = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
    InitCommonControlsEx(&INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_HOTKEY_CLASS | ICC_STANDARD_CLASSES,
    });
    let mut token = 0;
    let gdip = GdiplusStartupInput {
        GdiplusVersion: 1,
        ..Default::default()
    };
    if GdiplusStartup(&mut token, &gdip, null_mut()) != 0 {
        message(null_mut(), "无法启动绘图组件。");
        return;
    }
    if let Some(app) = init(GetModuleHandleW(null()), lib) {
        let h = app.hwnd();
        let show = !app.tray(NIM_ADD, None) || app.settings.show_on_launch;
        APP.with(|slot| *slot.borrow_mut() = Some(app));
        if show {
            PostMessageW(h, WM_COMMAND, SETTINGS as usize, 0);
        }
        PostMessageW(h, WM_TIMER, EXPIRY, 0);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if IsWindowVisible(h) != 0
                && (msg.hwnd == h || IsChild(h, msg.hwnd) != 0)
                && IsDialogMessageW(h, &msg) != 0
            {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        APP.with(|slot| {
            if let Some(app) = slot.borrow_mut().take() {
                if app.settings.hot_id != 0 {
                    UnregisterHotKey(h, app.settings.hot_id);
                }
                DestroyWindow(app.overlay);
                DestroyWindow(h);
            }
        });
    } else {
        message(null_mut(), "无法创建 Luma 窗口。");
    }
    GdiplusShutdown(token);
    if com >= 0 {
        CoUninitialize();
    }
}
