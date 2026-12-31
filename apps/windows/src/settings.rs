mod controls;
mod shortcuts;
use crate::{
    graphics::*,
    theme::WindowColors,
    windows_io::{wide, Library},
};
pub use shortcuts::{Action, Config};
use shortcuts::{Bindings, ACTIONS};
use std::{
    fs,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{LibraryLoader::GetModuleHandleW, Registry::*},
    UI::{
        Controls::{Dialogs::*, *},
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::*,
    },
};

pub const START: u32 = 100;
pub const APPLY: u32 = 101;
pub const FOLDER: u32 = 102;
pub const SETTINGS: u32 = 103;
pub const QUIT: u32 = 104;
pub const COPY: u32 = 105;
pub(super) const KEY: u32 = 110;
const AMOUNT: u32 = 111;
pub(super) const UNITS: u32 = 112;
const UNIT_NAMES: [&str; 4] = ["永不", "分钟后", "小时后", "天后"];
pub const BORDER_COLOR: u32 = 113;
pub const INK_COLOR: u32 = 114;
pub const RESET_COLORS: u32 = 115;

pub(super) const LOGIN: u32 = 116;
pub(super) const TAB_GENERAL: u32 = 120;
pub(super) const TAB_CAPTURE: u32 = 121;
pub(super) const TAB_TRANSFER: u32 = 122;
pub(super) const CAPTURE_ON: u32 = 123;
pub(super) const TRANSFER_ON: u32 = 124;
pub(super) const EDGE_ON: u32 = 125;
pub(super) const DIRECT_ON: u32 = 126;
pub(super) const PANEL_KEY: u32 = 127;
pub(super) const DIRECT_KEY: u32 = 128;
pub(super) const OCR_KEY: u32 = 129;
const INBOX_FOLDER: u32 = crate::quick_drop::INBOX;

fn is_toggle(id: u32) -> bool {
    matches!(id, LOGIN | CAPTURE_ON | TRANSFER_ON | EDGE_ON | DIRECT_ON)
}
fn is_tab(id: u32) -> bool {
    (TAB_GENERAL..=TAB_TRANSFER).contains(&id)
}
fn is_hotkey(id: u32) -> bool {
    matches!(id, KEY | PANEL_KEY | DIRECT_KEY)
}
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "Luma.ScreenCapture";

unsafe fn login_registered() -> Result<bool, ()> {
    let mut bytes = 0;
    match RegGetValueW(
        HKEY_CURRENT_USER,
        wide(RUN_KEY).as_ptr(),
        wide(RUN_NAME).as_ptr(),
        RRF_RT_REG_SZ,
        null_mut(),
        null_mut(),
        &mut bytes,
    ) {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        _ => Err(()),
    }
}

unsafe fn set_login(enabled: bool) -> Result<(), &'static str> {
    let key = wide(RUN_KEY);
    let name = wide(RUN_NAME);
    let status = if enabled {
        let exe = std::env::current_exe().map_err(|_| "无法获取 Luma 路径。")?;
        let mut command = std::ffi::OsString::from("\"");
        command.push(exe);
        command.push("\"");
        let data = crate::windows_io::wpath(std::path::Path::new(&command));
        if data.len() > 260 {
            return Err("开机启动路径过长，请将 Luma 移到较短的路径。");
        }
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    } else {
        RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr())
    };
    if status == ERROR_SUCCESS || (!enabled && status == ERROR_FILE_NOT_FOUND) {
        Ok(())
    } else {
        Err("无法更改开机启动设置，请检查当前用户的注册表权限。")
    }
}

// Row origins in logical pixels, shared by the native controls and GDI drawing.
const ROW: i32 = 66;
const KEY_ROW: i32 = 60;
const COLORS_ROW: i32 = KEY_ROW + ROW;
const COLOR_BUTTON_TOP: i32 = COLORS_ROW + 18;
const BORDER_BUTTON_LEFT: i32 = 257;
const INK_BUTTON_LEFT: i32 = 350;
const FOLDER_ROW: i32 = COLORS_ROW + ROW + 14;
const RETENTION_ROW: i32 = FOLDER_ROW + ROW;
const OCR_ROW: i32 = RETENTION_ROW + ROW;
const FOOTER: i32 = RETENTION_ROW + ROW + 18;
pub const SETTINGS_WIDTH: i32 = 510;
pub const SETTINGS_HEIGHT: i32 = FOOTER + 34 + 20;
const CONTENT_LEFT: i32 = 38;
const CONTENT_RIGHT: i32 = SETTINGS_WIDTH - CONTENT_LEFT;
const BUTTON_WIDTH: i32 = 112;
const BUTTON_LEFT: i32 = CONTENT_RIGHT - BUTTON_WIDTH;
const CONTROL_HEIGHT: i32 = 32;
const CONTROL_TOP: i32 = (ROW - CONTROL_HEIGHT) / 2;
const KEY_WIDTH: i32 = 188;
const DIRECT_KEY_TOP: i32 = COLORS_ROW + ROW;
const DIRECT_KEY_HEIGHT: i32 = CONTROL_HEIGHT + 14;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Colors {
    pub border: u32,
    pub ink: u32,
}
impl Default for Colors {
    fn default() -> Self {
        Self {
            border: 0xffffff,
            ink: 0xff514c,
        }
    }
}

pub struct Settings {
    pub hwnd: HWND,
    pub config: Config,
    pending_colors: Colors,
    login_at_open: Option<bool>,
    page: u32,
    bindings: Bindings,
    pub show_on_launch: bool,
    font: Font,
    note: Font,
    dpi: u32,
    children: Vec<(HWND, [i32; 4])>,
}
impl Settings {
    fn px(&self, n: i32) -> i32 {
        (n * self.dpi as i32 + 48) / 96
    }
    unsafe fn add(&mut self, id: u32, kind: &str, text: &str, r: [i32; 4], style: u32) -> HWND {
        let h = CreateWindowExW(
            0,
            wide(kind).as_ptr(),
            wide(text).as_ptr(),
            WS_VISIBLE | WS_TABSTOP | WS_CHILD | style,
            self.px(r[0]),
            self.px(r[1]),
            self.px(r[0] + r[2]) - self.px(r[0]),
            self.px(r[1] + r[3]) - self.px(r[1]),
            self.hwnd,
            id as usize as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        SendMessageW(h, WM_SETFONT, self.font.0 as usize, 1);
        if is_hotkey(id) || id == UNITS || is_toggle(id) || is_tab(id) {
            windows_sys::Win32::UI::Shell::SetWindowSubclass(
                h,
                Some(controls::field_proc),
                id as usize,
                0,
            );
        }
        self.children.push((h, r));
        h
    }
    pub unsafe fn new(hwnd: HWND, lib: &Library) -> Self {
        let (config, loaded) = Config::load(lib);
        let dpi = GetDpiForWindow(hwnd).max(96);
        let bindings = Bindings::default().prepare(hwnd, Config::default(), config);
        let conflict = bindings.conflict(config);
        let mut s = Self {
            hwnd,
            config,
            pending_colors: config.colors,
            login_at_open: None,
            page: TAB_GENERAL,
            bindings,
            show_on_launch: conflict.is_some() || !loaded,
            dpi,
            font: Font::new(((14 * dpi + 48) / 96) as i32, 500),
            note: Font::new(((12 * dpi + 48) / 96) as i32, 400),
            children: vec![],
        };
        for (i, title) in ["通用", "截图", "快传"].into_iter().enumerate() {
            let style =
                (BS_AUTORADIOBUTTON | BS_PUSHLIKE) as u32 | if i == 0 { WS_GROUP } else { 0 };
            s.add(
                TAB_GENERAL + i as u32,
                "BUTTON",
                title,
                [129 + i as i32 * 86, 14, 80, 32],
                style,
            );
        }
        for (id, title, y, on) in [
            (CAPTURE_ON, "启用截图", KEY_ROW, config.capture),
            (TRANSFER_ON, "启用快传", COLORS_ROW, config.transfer),
            (LOGIN, "开机启动", FOLDER_ROW, false),
            (DIRECT_ON, "直发", COLORS_ROW, config.direct),
            (EDGE_ON, "拖放快传", DIRECT_KEY_TOP, config.edge),
        ] {
            let w = 100;
            let h = s.add(
                id,
                "BUTTON",
                title,
                [CONTENT_RIGHT - w, y + 18, w, 30],
                BS_AUTOCHECKBOX as u32 | WS_GROUP,
            );
            SendMessageW(h, BM_SETCHECK, on as usize, 0);
        }
        for action in ACTIONS {
            let top = match action {
                Action::Capture | Action::Panel => KEY_ROW + CONTROL_TOP,
                Action::Direct => DIRECT_KEY_TOP,
            };
            let r = [CONTENT_RIGHT - KEY_WIDTH, top, KEY_WIDTH, CONTROL_HEIGHT];
            let key = s.add(action.control(), "msctls_hotkey32", "", r, 0);
            SendMessageW(key, HKM_SETHOTKEY, config.keys[action as usize] as usize, 0);
        }
        let button = |top| [BUTTON_LEFT, top, BUTTON_WIDTH, CONTROL_HEIGHT];
        s.add(
            INBOX_FOLDER,
            "BUTTON",
            "打开文件夹",
            button(RETENTION_ROW + CONTROL_TOP),
            0,
        );
        s.add(
            BORDER_COLOR,
            "BUTTON",
            "选区",
            [BORDER_BUTTON_LEFT, COLOR_BUTTON_TOP, 56, CONTROL_HEIGHT],
            0,
        );
        s.add(
            INK_COLOR,
            "BUTTON",
            "标注",
            [INK_BUTTON_LEFT, COLOR_BUTTON_TOP, 56, CONTROL_HEIGHT],
            0,
        );
        s.add(
            RESET_COLORS,
            "BUTTON",
            "重置",
            [418, COLOR_BUTTON_TOP, 54, CONTROL_HEIGHT],
            0,
        );
        s.add(
            FOLDER,
            "BUTTON",
            "打开文件夹",
            button(FOLDER_ROW + CONTROL_TOP),
            0,
        );
        s.add(
            OCR_KEY,
            "BUTTON",
            "配置 API Key",
            button(OCR_ROW + CONTROL_TOP),
            0,
        );
        let amount = s.add(
            AMOUNT,
            "EDIT",
            &config.amount.to_string(),
            [294, RETENTION_ROW + 24, 56, 20],
            ES_NUMBER as u32 | ES_CENTER as u32,
        );
        SendMessageW(amount, EM_SETLIMITTEXT, 4, 0);
        let units = s.add(
            UNITS,
            "COMBOBOX",
            "",
            [364, RETENTION_ROW + 19, 108, 176],
            CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
        );
        for option in UNIT_NAMES {
            SendMessageW(units, CB_ADDSTRING, 0, wide(option).as_ptr() as isize);
        }
        SendMessageW(units, CB_SETCURSEL, config.unit as usize, 0);
        EnableWindow(amount, (config.unit != 0) as i32);
        s.add(
            APPLY,
            "BUTTON",
            "保存设置",
            button(FOOTER),
            BS_DEFPUSHBUTTON as u32,
        );
        s.align_retention_fields();
        s.select_page(match conflict {
            Some(Action::Capture) => TAB_CAPTURE,
            Some(_) => TAB_TRANSFER,
            None => TAB_GENERAL,
        });
        s
    }

    pub unsafe fn record_hotkey(&self, action: Action) -> bool {
        let focus = GetFocus();
        if GetForegroundWindow() != self.hwnd
            || focus.is_null()
            || !is_hotkey(GetDlgCtrlID(focus) as u32)
        {
            return false;
        }
        SendMessageW(
            focus,
            HKM_SETHOTKEY,
            self.config.keys[action as usize] as usize,
            0,
        );
        true
    }
    pub unsafe fn release_keys(&self) {
        self.bindings.release_except(self.hwnd, Bindings::default());
    }
    pub fn hot_action(&self, id: i32) -> Option<Action> {
        self.bindings.action(id)
    }
    pub unsafe fn shortcut_label(&self, action: Action) -> Option<String> {
        self.bindings
            .active(action)
            .then(|| controls::shortcut_label(self.config.keys[action as usize]))
    }
    unsafe fn checked(&self, id: u32) -> bool {
        SendDlgItemMessageW(self.hwnd, id as i32, BM_GETCHECK, 0, 0) == BST_CHECKED as isize
    }
    unsafe fn direct_height(&self) -> i32 {
        if self.page == TAB_TRANSFER && self.checked(DIRECT_ON) {
            DIRECT_KEY_HEIGHT
        } else {
            0
        }
    }
    fn footer(&self, direct_height: i32) -> i32 {
        match self.page {
            TAB_GENERAL => FOOTER - ROW,
            TAB_CAPTURE => FOOTER + ROW,
            _ => FOOTER + direct_height,
        }
    }

    pub(super) unsafe fn select_page(&mut self, page: u32) {
        self.page = page;
        let extra = self.direct_height();
        let footer = self.footer(extra);
        let dpi = self.dpi as i32;
        let p = |n| (n * dpi + 48) / 96;
        for (h, r) in &mut self.children {
            let id = GetDlgCtrlID(*h) as u32;
            if is_tab(id) {
                SendMessageW(*h, BM_SETCHECK, usize::from(id == page), 0);
                continue;
            }
            let top = match id {
                APPLY => footer,
                EDGE_ON => DIRECT_KEY_TOP + extra + 18,
                INBOX_FOLDER => RETENTION_ROW + extra + CONTROL_TOP,
                _ => r[1],
            };
            if r[1] != top {
                r[1] = top;
                MoveWindow(
                    *h,
                    p(r[0]),
                    p(top),
                    p(r[0] + r[2]) - p(r[0]),
                    p(top + r[3]) - p(top),
                    0,
                );
            }
            if id != APPLY {
                let visible = match id {
                    CAPTURE_ON | TRANSFER_ON | LOGIN => page == TAB_GENERAL,
                    PANEL_KEY | DIRECT_ON | EDGE_ON | INBOX_FOLDER => page == TAB_TRANSFER,
                    DIRECT_KEY => extra > 0,
                    _ => page == TAB_CAPTURE,
                };
                if id == DIRECT_KEY {
                    EnableWindow(*h, visible as i32);
                }
                ShowWindow(*h, if visible { SW_SHOWNA } else { SW_HIDE });
            }
        }
        let mut frame = RECT::default();
        let mut client = RECT::default();
        GetWindowRect(self.hwnd, &mut frame);
        GetClientRect(self.hwnd, &mut client);
        let delta = p(footer + 54) - client.bottom;
        if delta != 0 {
            SetWindowPos(
                self.hwnd,
                null_mut(),
                0,
                0,
                frame.right - frame.left,
                frame.bottom - frame.top + delta,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        RedrawWindow(
            self.hwnd,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN,
        );
    }
    pub unsafe fn handle_control(&mut self, w: usize) -> bool {
        let id = (w & 0xffff) as u32;
        if w >> 16 == BN_CLICKED as usize && is_tab(id) {
            self.select_page(id);
            return true;
        }
        if w >> 16 == BN_CLICKED as usize && is_toggle(id) {
            if id == DIRECT_ON {
                self.select_page(self.page);
            }
            InvalidateRect(self.hwnd, null(), 0);
            return true;
        }
        self.set_unit(w);
        false
    }
    // Native edit and combo boxes choose different content heights. Center
    // the editable line within the same 30-dip surface as the dropdown.
    unsafe fn align_retention_fields(&self) {
        let p = |n| self.px(n);
        let amount = GetDlgItem(self.hwnd, AMOUNT as i32);
        let units = GetDlgItem(self.hwnd, UNITS as i32);
        let dc = GetDC(amount);
        let line = self.font.measure(dc, "0").cy.clamp(p(14), p(26));
        ReleaseDC(amount, dc);
        MoveWindow(
            amount,
            p(294),
            p(RETENTION_ROW + 19) + (p(30) - line) / 2,
            p(56),
            line,
            1,
        );
        let mut bounds = RECT::default();
        GetWindowRect(units, &mut bounds);
        let item = SendMessageW(units, CB_GETITEMHEIGHT, usize::MAX, 0);
        let delta = p(30) - (bounds.bottom - bounds.top);
        if item > 0 && delta != 0 {
            SendMessageW(units, CB_SETITEMHEIGHT, usize::MAX, item + delta as isize);
        }
    }
    pub unsafe fn refresh_login(&mut self) {
        let state = login_registered().ok();
        self.login_at_open = state;
        let control = GetDlgItem(self.hwnd, LOGIN as i32);
        EnableWindow(control, state.is_some() as i32);
        SendMessageW(control, BM_SETCHECK, state.unwrap_or(false) as usize, 0);
    }
    pub unsafe fn resize(&mut self, dpi: u32, frame: RECT) {
        self.dpi = dpi;
        self.font = Font::new(self.px(14), 500);
        self.note = Font::new(self.px(12), 400);
        SetWindowPos(
            self.hwnd,
            null_mut(),
            frame.left,
            frame.top,
            frame.right - frame.left,
            frame.bottom - frame.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        for (h, r) in &self.children {
            SendMessageW(*h, WM_SETFONT, self.font.0 as usize, 1);
            MoveWindow(
                *h,
                self.px(r[0]),
                self.px(r[1]),
                self.px(r[0] + r[2]) - self.px(r[0]),
                self.px(r[1] + r[3]) - self.px(r[1]),
                1,
            );
        }
        self.align_retention_fields();
        InvalidateRect(self.hwnd, null(), 1);
    }
    pub unsafe fn set_unit(&self, w: usize) {
        if w & 65535 == UNITS as usize && w >> 16 == CBN_SELCHANGE as usize {
            let unit = SendDlgItemMessageW(self.hwnd, UNITS as i32, CB_GETCURSEL, 0, 0);
            let amount = GetDlgItem(self.hwnd, AMOUNT as i32);
            EnableWindow(amount, (unit > 0) as i32);
            InvalidateRect(amount, null(), 1);
            InvalidateRect(GetDlgItem(self.hwnd, UNITS as i32), null(), 0);
        }
    }
    pub unsafe fn choose_color(&mut self, id: u32) {
        if id == RESET_COLORS {
            self.pending_colors = Colors::default();
        } else {
            let target = if id == BORDER_COLOR {
                &mut self.pending_colors.border
            } else {
                &mut self.pending_colors.ink
            };
            let mut custom = [
                0xffffff,
                0xff514c,
                0xffcd31,
                0x26d990,
                0x3095ff,
                0x172032,
                0xff8950,
                0xb290ff,
                0xf0f0f0,
                0xeb4570,
                0xff914c,
                0xbbee65,
                0x307dff,
                0x000000,
                self.config.colors.border,
                self.config.colors.ink,
            ]
            .map(bgr);
            let mut dialog = CHOOSECOLORW {
                lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
                hwndOwner: self.hwnd,
                rgbResult: bgr(*target),
                lpCustColors: custom.as_mut_ptr(),
                Flags: CC_RGBINIT | CC_FULLOPEN,
                ..Default::default()
            };
            if ChooseColorW(&mut dialog) == 0 {
                return;
            }
            *target = bgr(dialog.rgbResult);
        }
        InvalidateRect(self.hwnd, null(), 0);
    }
    pub unsafe fn apply(&mut self, lib: &Library) -> Result<bool, &'static str> {
        let keys = ACTIONS.map(|a| {
            SendDlgItemMessageW(self.hwnd, a.control() as i32, HKM_GETHOTKEY, 0, 0) as u32
        });
        let unit = SendDlgItemMessageW(self.hwnd, UNITS as i32, CB_GETCURSEL, 0, 0) as u32;
        let mut amount = GetDlgItemInt(self.hwnd, AMOUNT as i32, null_mut(), 0);
        let capture = self.checked(CAPTURE_ON);
        if unit == 0 || (!capture && !(1..=9999).contains(&amount)) {
            amount = self.config.amount;
        }
        let mut next = Config {
            keys,
            amount,
            unit,
            colors: self.pending_colors,
            capture,
            transfer: self.checked(TRANSFER_ON),
            direct: self.checked(DIRECT_ON),
            edge: self.checked(EDGE_ON),
        };
        // A partial keystroke should never prevent turning a feature off.
        for action in ACTIONS {
            let i = action as usize;
            if next.shortcut(action).is_none() && !shortcuts::valid(keys[i]) {
                next.keys[i] = self.config.keys[i];
                SendDlgItemMessageW(
                    self.hwnd,
                    action.control() as i32,
                    HKM_SETHOTKEY,
                    next.keys[i] as usize,
                    0,
                );
            }
        }
        next.validate()?;
        if unit > 3 || !(1..=9999).contains(&amount) {
            return Err("请填写 1 到 9999 之间的保留时间。");
        }
        if next.ttl() > 0 && (self.config.ttl() == 0 || next.ttl() < self.config.ttl()) {
            let r = MessageBoxW(
                self.hwnd,
                wide("此规则也会用于以前保存的截图，已经到期的截图将移至回收站。继续吗？").as_ptr(),
                wide("更改自动清理时间").as_ptr(),
                MB_OKCANCEL | MB_ICONINFORMATION,
            );
            if r != IDOK {
                return Ok(false);
            }
        }
        let prepared = self.bindings.prepare(self.hwnd, self.config, next);
        if let Some(action) = prepared.conflict(next) {
            prepared.release_except(self.hwnd, self.bindings);
            self.select_page(if action == Action::Capture {
                TAB_CAPTURE
            } else {
                TAB_TRANSFER
            });
            return Err(action.conflict());
        }
        if next.save(lib).is_err() {
            prepared.release_except(self.hwnd, self.bindings);
            return Err("无法保存设置，请检查本地应用数据目录。");
        }
        self.bindings.release_except(self.hwnd, prepared);
        self.bindings = prepared;
        self.config = next;
        InvalidateRect(self.hwnd, null(), 1);
        if let Some(original) = self.login_at_open {
            let enabled = SendDlgItemMessageW(self.hwnd, LOGIN as i32, BM_GETCHECK, 0, 0) == 1;
            if enabled == original {
                return Ok(true);
            }
            if let Err(error) = set_login(enabled) {
                self.refresh_login();
                MessageBoxW(
                    self.hwnd,
                    wide(error).as_ptr(),
                    wide("其他设置已保存").as_ptr(),
                    MB_ICONWARNING,
                );
            }
        }
        Ok(true)
    }
    pub unsafe fn paint(&self, dc: HDC, colors: WindowColors) {
        let p = |i| self.px(i);
        let r = |x, y, w, h| rect(p(x), p(y), p(x + w) - p(x), p(y + h) - p(y));
        let WindowColors {
            ink,
            note: secondary,
            rule,
            ..
        } = colors;
        let mut client = RECT::default();
        GetClientRect(self.hwnd, &mut client);
        let heading = Font::new(p(14), 600);
        let extra = self.direct_height();
        let edge_row = DIRECT_KEY_TOP + extra;
        let inbox_row = RETENTION_ROW + extra;
        crate::canvas::paint(dc, client, |canvas| {
            canvas.fill(client, colors.background);
            let group = |y, bottom, separators: &[i32]| {
                let height = bottom - y;
                if colors.high_contrast {
                    canvas.rounded(r(20, y, 470, height), rule, p(11));
                }
                canvas.rounded(r(21, y + 1, 468, height - 2), colors.panel, p(10));
                for &separator in separators {
                    canvas.fill(
                        rect(
                            p(CONTENT_LEFT),
                            p(separator),
                            p(CONTENT_RIGHT) - p(CONTENT_LEFT),
                            1,
                        ),
                        rule,
                    );
                }
            };
            let row = |y, title: &str, note: &str, width| {
                canvas.label(
                    &heading,
                    title,
                    r(CONTENT_LEFT, y + 11, width, 23),
                    ink,
                    DT_LEFT,
                );
                canvas.label(
                    &self.note,
                    note,
                    r(CONTENT_LEFT, y + 35, width, 20),
                    secondary,
                    DT_LEFT,
                );
            };
            let hint = match self.page {
                TAB_GENERAL => {
                    group(KEY_ROW, COLORS_ROW + ROW, &[COLORS_ROW]);
                    group(FOLDER_ROW, FOLDER_ROW + ROW, &[]);
                    row(KEY_ROW, "截图", "框选屏幕、标注并复制图片路径", 325);
                    row(COLORS_ROW, "局域网快传", "在同一局域网收发文件和文本", 325);
                    row(FOLDER_ROW, "开机启动", "登录后自动在托盘运行 Luma", 325);
                    if self.config.transfer && !self.checked(TRANSFER_ON) {
                        "快传将暂停收发，重新开启后自动续传"
                    } else {
                        "保存后，菜单和快捷键会随开关同步更新"
                    }
                }
                TAB_TRANSFER => {
                    group(KEY_ROW, edge_row + ROW, &[COLORS_ROW, edge_row]);
                    group(inbox_row, inbox_row + ROW, &[]);
                    row(KEY_ROW, "打开快传面板", "拖入文件或按 Ctrl+V 发送", 232);
                    row(
                        COLORS_ROW,
                        "剪贴板直发",
                        "直接发送剪贴板内容给默认设备",
                        324,
                    );
                    if extra > 0 {
                        canvas.label(
                            &self.font,
                            "直发快捷键",
                            r(CONTENT_LEFT, DIRECT_KEY_TOP, 232, CONTROL_HEIGHT),
                            ink,
                            DT_LEFT,
                        );
                    }
                    row(
                        edge_row,
                        "拖文件到屏幕右侧打开快传",
                        "默认设备在线时，拖到面板上松手即发",
                        324,
                    );
                    row(inbox_row, "接收位置", "下载  /  Luma", 304);
                    if !self.checked(TRANSFER_ON) {
                        "快传已关闭，可在「通用」中开启"
                    } else {
                        "关闭面板仍可接收。关闭快传后暂停收发。"
                    }
                }
                _ => {
                    group(KEY_ROW, COLORS_ROW + ROW, &[COLORS_ROW]);
                    group(FOLDER_ROW, OCR_ROW + ROW, &[RETENTION_ROW, OCR_ROW]);
                    row(KEY_ROW, "开始截图", "点击右侧，按下新的快捷键", 232);
                    row(COLORS_ROW, "默认颜色", "选区边框不会出现在截图中", 186);
                    row(FOLDER_ROW, "保存位置", "图片  /  Luma", 310);
                    row(OCR_ROW, "提取文字", "T 提取文字，Shift + T 翻译选区", 310);
                    row(
                        RETENTION_ROW,
                        "自动清理",
                        "到期移至回收站，保留已修改的截图",
                        238,
                    );
                    let mut amount = r(290, RETENTION_ROW + 19, 64, 30);
                    if colors.high_contrast {
                        canvas.rounded(amount, ink, p(7));
                        InflateRect(&mut amount, -p(1), -p(1));
                    }
                    canvas.rounded(amount, colors.control, p(6));
                    // Inset in physical pixels so fractional DPI can't shift the inner circle.
                    let radius = p(10);
                    let stroke = p(1);
                    let cy = (p(COLOR_BUTTON_TOP) + p(COLOR_BUTTON_TOP + CONTROL_HEIGHT)) / 2;
                    for (left, color) in [
                        (BORDER_BUTTON_LEFT, self.pending_colors.border),
                        (INK_BUTTON_LEFT, self.pending_colors.ink),
                    ] {
                        let cx = p(left) - p(18);
                        let circle = |r| rect(cx - r, cy - r, 2 * r, 2 * r);
                        canvas.rounded(circle(radius), colors.note, radius);
                        canvas.rounded(circle(radius - stroke), color, radius - stroke);
                    }
                    if self.checked(CAPTURE_ON) {
                        "独立终端粘贴路径，其他窗口粘贴图片"
                    } else {
                        "截图已关闭，可在「通用」中开启"
                    }
                }
            };
            let (hint, color) = self
                .bindings
                .conflict(self.config)
                .map_or((hint, secondary), |a| (a.conflict(), colors.error));
            canvas.label(
                &self.note,
                hint,
                r(
                    CONTENT_LEFT,
                    self.footer(extra),
                    BUTTON_LEFT - CONTENT_LEFT - 12,
                    CONTROL_HEIGHT,
                ),
                color,
                DT_LEFT,
            );
        });
    }
}
