mod cleanup;
mod ocr;
use crate::{
    dispatch::dispatch,
    editor::{Decision, Editor},
    notifications::{self, Notifications},
    quick_drop::{self, DropPanel},
    settings::*,
    theme::system::{SystemTheme, COLORS_CHANGED},
    windows_io::*,
};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    ptr::{null, null_mut},
    sync::mpsc,
};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_SINGLETHREADED};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::DwmFlush, Gdi::*},
    System::{
        Com::*,
        DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener},
        LibraryLoader::GetModuleHandleW,
    },
    UI::{
        Accessibility::*, Controls::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*,
        WindowsAndMessaging::*,
    },
};

const TRAY: u32 = WM_APP + 1;
const PREPARE: usize = 1;
const EXPIRY: usize = 2;
const PASTE_TARGET: u32 = WM_APP + 45;
#[cfg(not(test))]
const MAIN_CLASS: &str = "Luma.Capture.Settings.1";
// Keep offscreen tests out of the launcher's single-instance lookup.
#[cfg(test)]
const MAIN_CLASS: &str = "Luma.Capture.Settings.Test";
const OVERLAY_CLASS: &str = "Luma.Capture.Overlay.1";

thread_local! {
    static APP:RefCell<Option<App>>=const{RefCell::new(None)};
    static THEME_DIRTY:Cell<bool>=const{Cell::new(false)};
    static DROP_DIRTY:Cell<bool>=const{Cell::new(false)};
    static PASTE_HOST:Cell<HWND>=const{Cell::new(null_mut())};
}

unsafe extern "system" fn foreground_changed(
    _: HWINEVENTHOOK,
    _: u32,
    _: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    let host = PASTE_HOST.get();
    if !host.is_null() {
        PostMessageW(host, PASTE_TARGET, 0, 0);
    }
}

fn terminal_class(class: &[u8]) -> bool {
    matches!(
        class,
        b"ConsoleWindowClass" | b"CASCADIA_HOSTING_WINDOW_CLASS"
    )
}

unsafe fn terminal_in_front() -> bool {
    let mut class = [0u8; 128];
    let len = GetClassNameA(
        GetForegroundWindow(),
        class.as_mut_ptr(),
        class.len() as i32,
    );
    len > 0 && terminal_class(&class[..len as usize])
}

struct ActiveShot {
    saved: SavedShot,
    as_path: bool,
}

// A control can also be repainted synchronously from a modal message.
// If the host is busy the native procedure still owns all input and painting.
pub(crate) fn with_settings<R>(
    paint: impl FnOnce(&Settings, crate::theme::WindowColors) -> R,
) -> Option<R> {
    APP.with(|slot| {
        let guard = slot.try_borrow().ok()?;
        let app = guard.as_ref()?;
        Some(paint(&app.settings, app.theme.colors))
    })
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
    theme: SystemTheme,
    notifications: Option<Notifications>,
    balloon_command: Cell<Option<u32>>,
    drop_panel: DropPanel,
    settings: Settings,
    lib: Library,
    overlay: HWND,
    editor: Option<Editor>,
    previous: HWND,
    icon: HICON,
    taskbar: u32,
    busy: bool,
    quit_after_save: bool,
    cleanup: cleanup::Cleanup,
    preparing: bool,
    latest: Option<PathBuf>,
    clipboard_shot: Option<ActiveShot>,
    tx: mpsc::Sender<Result<SavedShot, String>>,
    rx: mpsc::Receiver<Result<SavedShot, String>>,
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
        into_array(&mut data.szTip, "Luma · 截图与快传");
        if let Some(text) = msg {
            self.balloon_command.set(None);
            data.uFlags = NIF_INFO;
            into_array(&mut data.szInfoTitle, "Luma");
            into_array(&mut data.szInfo, text);
            data.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
        }
        Shell_NotifyIconW(cmd, &data) != 0
    }
    unsafe fn show(&mut self) {
        if self.editor.is_none() {
            if IsWindowVisible(self.hwnd()) == 0 {
                self.settings.refresh_login();
            }
            ShowWindow(self.hwnd(), SW_SHOWNORMAL);
            SetForegroundWindow(self.hwnd());
            InvalidateRect(self.hwnd(), null(), 0);
        }
    }
    unsafe fn build_menu(&self) -> HMENU {
        let menu = CreatePopupMenu();
        let item = |parent, id, text: &str| {
            AppendMenuW(parent, MF_STRING, id as usize, wide(text).as_ptr());
        };
        let action = |id, title: &str, slot| {
            let label = match self.settings.shortcut_label(slot) {
                Some(key) => format!("{title}\t{}", key.replace(" + ", "+")),
                None => title.into(),
            };
            item(menu, id, &label);
        };
        let config = self.settings.config;
        if config.capture {
            action(START, "开始截图", Action::Capture);
        }
        if config.transfer {
            action(quick_drop::OPEN, "局域网快传", Action::Panel);
        }
        if config.capture || config.transfer {
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            if config.capture && self.latest.as_ref().is_some_and(|p| p.is_file()) {
                item(menu, COPY, "复制上次截图路径");
            }
            if config.capture && config.transfer {
                let folders = CreatePopupMenu();
                item(folders, FOLDER, "截图文件夹");
                item(folders, quick_drop::INBOX, "快传接收文件夹");
                AppendMenuW(
                    menu,
                    MF_POPUP,
                    folders as usize,
                    wide("打开文件夹").as_ptr(),
                );
            } else {
                item(
                    menu,
                    if config.capture {
                        FOLDER
                    } else {
                        quick_drop::INBOX
                    },
                    "打开文件夹",
                );
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
        }
        item(menu, SETTINGS, "设置…");
        item(menu, QUIT, "退出 Luma");
        menu
    }
    unsafe fn menu(&mut self) {
        let menu = self.build_menu();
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
        self.cleanup
            .refresh(self.hwnd(), &self.lib, self.settings.config.ttl());
    }
    unsafe fn start(&mut self) {
        if !self.settings.config.capture || self.busy || self.preparing || self.editor.is_some() {
            return;
        }
        let fg = GetForegroundWindow();
        self.previous = if fg == self.hwnd() { null_mut() } else { fg };
        let viewer_visible = ocr::hide_for_capture();
        let visible = viewer_visible
            || IsWindowVisible(self.hwnd()) != 0
            || IsWindowVisible(self.drop_panel.hwnd) != 0;
        self.drop_panel.hide();
        ShowWindow(self.hwnd(), SW_HIDE);
        if visible && SetTimer(self.hwnd(), PREPARE, 150, None) != 0 {
            self.preparing = true;
        } else {
            self.freeze();
        }
    }
    unsafe fn freeze(&mut self) {
        self.preparing = false;
        if !self.settings.config.capture {
            ocr::restore_after_capture();
            return;
        }
        DwmFlush();
        let Some(editor) = Editor::capture(self.settings.config.colors) else {
            ocr::restore_after_capture();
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
        if let Some(editor) = &mut self.editor {
            editor.refresh_pointer(self.overlay);
        }
        InvalidateRect(self.overlay, null(), 0);
    }
    unsafe fn close_editor(&mut self, save: bool) {
        let Some(editor) = self.editor.take() else {
            return;
        };
        if GetCapture() == self.overlay {
            ReleaseCapture();
        }
        KillTimer(self.overlay, crate::graphics::SHIMMER);
        ShowWindow(self.overlay, SW_HIDE);
        ocr::restore_after_capture();
        let previous = std::mem::replace(&mut self.previous, null_mut());
        if !previous.is_null() && IsWindow(previous) != 0 {
            SetForegroundWindow(previous);
        }
        if !save {
            return;
        }
        let Some((pixels, w, h)) = editor.export() else {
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
    unsafe fn update_paste_target(&mut self) {
        let owner = self.hwnd();
        let Some(active) = &mut self.clipboard_shot else {
            return;
        };
        let sequence = self.drop_panel.shot_sequence;
        if !self.settings.config.capture || !current_shot(owner, sequence) {
            self.clipboard_shot = None;
            return;
        }
        let as_path = terminal_in_front();
        if active.as_path == as_path {
            return;
        }
        if copy_shot(owner, &active.saved, as_path, Some(sequence)) {
            self.drop_panel.remember_shot();
            active.as_path = as_path;
        }
    }
    unsafe fn saved(&mut self) {
        let Ok(result) = self.rx.try_recv() else {
            return;
        };
        self.busy = false;
        let quit = std::mem::take(&mut self.quit_after_save);
        match result {
            Ok(saved) => {
                let as_path = terminal_in_front();
                let copied = copy_shot(self.hwnd(), &saved, as_path, None);
                let tracked = saved.tracked;
                self.latest = Some(saved.path.clone());
                self.clipboard_shot = None;
                let text = if copied {
                    self.drop_panel.remember_shot();
                    self.clipboard_shot = Some(ActiveShot { saved, as_path });
                    "已复制截图，在终端粘贴路径，其他窗口粘贴图片。"
                } else {
                    self.drop_panel.shot_sequence = 0;
                    "已保存。剪贴板暂不可用，可从托盘菜单复制路径。"
                };
                if tracked {
                    self.tray(NIM_MODIFY, Some(text));
                } else {
                    self.tray(
                        NIM_MODIFY,
                        Some(&format!("{text}这张截图未能登记，将自动保留。")),
                    );
                }
                if quit {
                    self.command(QUIT as usize);
                } else if tracked {
                    self.cleanup
                        .schedule(self.hwnd(), self.settings.config.ttl());
                }
            }
            Err(e) => message(self.hwnd(), &format!("无法保存截图。\n{e}")),
        }
    }
    unsafe fn command(&mut self, w: usize) {
        if self.settings.handle_control(w) {
            return;
        }
        match (w & 0xffff) as u32 {
            START => self.start(),
            quick_drop::OPEN
                if self.settings.config.transfer && self.editor.is_none() && !self.preparing =>
            {
                if let Err(e) = self.drop_panel.show(false) {
                    message(self.hwnd(), &e.to_string())
                }
            }
            quick_drop::INBOX => {
                if let Err(e) = self.drop_panel.open_inbox() {
                    message(self.hwnd(), &e.to_string())
                }
            }
            APPLY => match self.settings.apply(&self.lib) {
                Ok(true) => {
                    if !self.settings.config.capture {
                        self.clipboard_shot = None;
                    }
                    if let Err(e) = self.drop_panel.configure(&self.settings) {
                        message(self.hwnd(), &e.to_string());
                    }
                    self.sweep();
                    ShowWindow(self.hwnd(), SW_HIDE);
                }
                Ok(false) => {}
                Err(e) => message(self.hwnd(), e),
            },
            SETTINGS => self.show(),
            OCR_KEY if w >> 16 == BN_CLICKED as usize => self.configure_ocr(),
            id @ (BORDER_COLOR | INK_COLOR | RESET_COLORS) if w >> 16 == BN_CLICKED as usize => {
                self.settings.choose_color(id)
            }
            FOLDER => {
                if !self.lib.open(self.hwnd()) {
                    message(self.hwnd(), "无法打开图片文件夹。");
                }
            }
            COPY if self.settings.config.capture => {
                if let Some(path) = &self.latest {
                    if !path.is_file() || !copy_path(self.hwnd(), path) {
                        message(self.hwnd(), "文件已移动或剪贴板不可用。");
                    } else {
                        self.clipboard_shot = None;
                        self.drop_panel.remember_shot();
                    }
                }
            }
            QUIT if self.busy => self.quit_after_save = true,
            QUIT => {
                self.tray(NIM_DELETE, None);
                PostQuitMessage(0);
            }
            _ => {}
        }
    }
    unsafe fn handle(&mut self, h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        if h == self.drop_panel.hwnd {
            return match self.drop_panel.event(
                msg,
                w,
                l,
                if self.settings.config.capture {
                    self.latest.as_deref()
                } else {
                    None
                },
                self.theme.colors,
            ) {
                Ok(value) => value,
                Err(e) => {
                    self.tray(NIM_MODIFY, Some(&e.to_string()));
                    Some(0)
                }
            };
        }
        if msg == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            if h == self.hwnd() {
                self.settings.paint(dc, self.theme.colors);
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
            if msg == WM_TIMER && w == crate::graphics::SHIMMER {
                if let Some(e) = self.editor.as_ref().filter(|e| e.ocr.is_some()) {
                    let dc = GetDC(h);
                    e.loading_frame(dc);
                    ReleaseDC(h, dc);
                }
                return Some(0);
            }
            // The editor sets its cursor on pointer moves and tool changes.
            // Don't reset it to the class crosshair before every mouse move.
            if msg == WM_SETCURSOR && l as u16 == HTCLIENT as u16 && self.editor.is_some() {
                return Some(1);
            }
            if matches!(
                msg,
                WM_LBUTTONDOWN
                    | WM_LBUTTONUP
                    | WM_RBUTTONDOWN
                    | WM_MOUSEMOVE
                    | WM_MOUSELEAVE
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
                        Decision::Ocr => self.start_ocr(false),
                        Decision::Translate => self.start_ocr(true),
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
            PASTE_TARGET | WM_CLIPBOARDUPDATE => self.update_paste_target(),
            COLORS_CHANGED => {}
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN
            | WM_NOTIFY => return self.settings.control_message(msg, w, l, self.theme.colors),
            quick_drop::UPDATE => {}
            WM_HOTKEY => {
                if let Some(action) = self.settings.hot_action(w as i32) {
                    if self.settings.record_hotkey(action) {
                        return Some(0);
                    }
                    match action {
                        Action::Capture => self.start(),
                        Action::Panel => self.command(quick_drop::OPEN as usize),
                        Action::Direct
                            if self.editor.is_none()
                                && !self.preparing
                                && GetForegroundWindow() != self.hwnd() =>
                        {
                            let latest = if self.settings.config.capture {
                                self.latest.as_deref()
                            } else {
                                None
                            };
                            if let Err(e) = self.drop_panel.paste(latest) {
                                self.tray(NIM_MODIFY, Some(&e.to_string()));
                            }
                        }
                        _ => {}
                    }
                }
            }
            WM_TIMER if w == quick_drop::EDGE && self.editor.is_none() && !self.preparing => {
                self.drop_panel.check_edge()
            }
            WM_TIMER if w == PREPARE => {
                KillTimer(h, w);
                if self.preparing {
                    self.freeze();
                }
            }
            WM_TIMER if w == EXPIRY => self.sweep(),
            WM_TIMECHANGE => self.sweep(),
            WM_ENDSESSION if w != 0 => self.drop_panel.stop(),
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
                NIN_BALLOONUSERCLICK => {
                    if let Some(command) = self.balloon_command.take() {
                        self.command(command as usize);
                    }
                }
                NIN_BALLOONTIMEOUT | NIN_BALLOONHIDE => self.balloon_command.set(None),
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
    // A modal dialog can dispatch these while APP is already borrowed. The
    // outer dispatch drains the flag on return, including while in the tray.
    if matches!(
        msg,
        COLORS_CHANGED | WM_THEMECHANGED | WM_SYSCOLORCHANGE | WM_SETTINGCHANGE
    ) || (msg == WM_SHOWWINDOW && w != 0)
        || (msg == WM_POWERBROADCAST && w == 18)
    {
        THEME_DIRTY.set(true);
    }
    if msg == quick_drop::UPDATE {
        DROP_DIRTY.set(true);
    }
    let result = APP.with(|slot| {
        dispatch(
            slot,
            |app| app.handle(h, msg, w, l),
            |app| {
                if THEME_DIRTY.replace(false) {
                    let was_high_contrast = app.theme.colors.high_contrast;
                    app.theme.refresh(app.settings.hwnd, app.drop_panel.hwnd);
                    if was_high_contrast != app.theme.colors.high_contrast {
                        app.settings
                            .sync_hotkey_frames(app.theme.colors.high_contrast);
                    }
                }
                if app.busy {
                    app.saved();
                }
                app.poll_ocr();
                if app
                    .cleanup
                    .poll(app.hwnd(), &app.lib, app.settings.config.ttl())
                {
                    app.tray(NIM_MODIFY, Some("部分截图暂时无法移至回收站，稍后会重试。"));
                }
                if DROP_DIRTY.replace(false) {
                    let (feedback, arrivals) = app.drop_panel.refresh();
                    if !feedback.is_empty() {
                        app.tray(NIM_MODIFY, Some(&feedback));
                    }
                    for arrival in arrivals {
                        if app
                            .notifications
                            .as_mut()
                            .and_then(|n| n.show(&arrival))
                            .is_none()
                        {
                            // Legacy balloons have no per-notification arguments.
                            // Only offer a fixed destination, never the last file.
                            use luma_core::transfer::Arrival;
                            let (message, command) = match arrival {
                                Arrival::Files { message, .. } => (message, quick_drop::INBOX),
                                Arrival::Text { message } => (message, quick_drop::OPEN),
                            };
                            if app.tray(NIM_MODIFY, Some(&message)) {
                                app.balloon_command.set(Some(command));
                            }
                        }
                    }
                }
                while let Some(action) = app.notifications.as_ref().and_then(Notifications::next) {
                    match action {
                        notifications::Action::Panel => app.command(quick_drop::OPEN as usize),
                        notifications::Action::Inbox(item) => {
                            if !app.drop_panel.reveal(&item) {
                                app.command(quick_drop::INBOX as usize);
                            }
                        }
                    }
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
    let theme = SystemTheme::new(h);
    let settings = Settings::new(h, &lib);
    settings.sync_hotkey_frames(theme.colors.high_contrast);
    let mut drop_panel = DropPanel::new(h, instance, icon, Some(procedure), &lib);
    if let Err(e) = drop_panel.configure(&settings) {
        message(h, &e.to_string())
    }
    let taskbar = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
    let (tx, rx) = mpsc::channel();
    Some(App {
        notifications: None,
        balloon_command: Cell::new(None),
        theme,
        drop_panel,
        settings,
        lib,
        overlay,
        editor: None,
        previous: null_mut(),
        icon,
        taskbar,
        busy: false,
        quit_after_save: false,
        cleanup: cleanup::Cleanup::default(),
        preparing: false,
        latest: None,
        clipboard_shot: None,
        tx,
        rx,
    })
}

pub unsafe fn run() {
    let activated = notifications::startup();
    let existing = FindWindowW(wide(MAIN_CLASS).as_ptr(), null());
    if !existing.is_null() {
        if activated {
            return;
        }
        PostMessageW(existing, WM_COMMAND, SETTINGS as usize, 0);
        return;
    }
    let Some(lib) = Library::new() else {
        message(null_mut(), "无法访问用户图片文件夹。");
        return;
    };
    let Some(graphics) = crate::graphics::GdiPlus::start() else {
        message(null_mut(), "无法启动绘图组件。");
        return;
    };
    let com = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32);
    InitCommonControlsEx(&INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_HOTKEY_CLASS | ICC_STANDARD_CLASSES,
    });
    let winrt = RoInitialize(RO_INIT_SINGLETHREADED).is_ok();
    if let Some(mut app) = init(GetModuleHandleW(null()), lib) {
        let h = app.hwnd();
        app.notifications = Notifications::connect(h);
        let show = !app.tray(NIM_ADD, None) || (app.settings.show_on_launch && !activated);
        APP.with(|slot| *slot.borrow_mut() = Some(app));
        PASTE_HOST.set(h);
        AddClipboardFormatListener(h);
        let foreground_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            null_mut(),
            Some(foreground_changed),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        if show {
            PostMessageW(h, WM_COMMAND, SETTINGS as usize, 0);
        }
        PostMessageW(h, WM_TIMER, EXPIRY, 0);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if ocr::dialog_key(&msg) {
                continue;
            }
            if IsWindowVisible(h) != 0
                && (msg.hwnd == h || IsChild(h, msg.hwnd) != 0)
                && IsDialogMessageW(h, &msg) != 0
            {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !foreground_hook.is_null() {
            UnhookWinEvent(foreground_hook);
        }
        RemoveClipboardFormatListener(h);
        PASTE_HOST.set(null_mut());
        APP.with(|slot| {
            if let Some(mut app) = slot.borrow_mut().take() {
                app.drop_panel.stop();
                drop(app.theme);
                DestroyWindow(app.drop_panel.hwnd);
                app.settings.release_keys();
                DestroyWindow(app.overlay);
                DestroyWindow(h);
            }
        });
    } else {
        message(null_mut(), "无法创建 Luma 窗口。");
    }
    if winrt {
        RoUninitialize();
    }
    drop(graphics);
    if com >= 0 {
        CoUninitialize();
    }
}
#[cfg(test)]
mod tests;
