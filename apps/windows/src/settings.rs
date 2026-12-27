use crate::{
    graphics::*,
    windows_io::{wide, Library},
};
use std::{
    fs,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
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
const KEY: u32 = 110;
const AMOUNT: u32 = 111;
const UNITS: u32 = 112;
pub const BORDER_COLOR: u32 = 113;
pub const INK_COLOR: u32 = 114;
pub const RESET_COLORS: u32 = 115;

// Row origins in logical pixels, shared by the native controls and GDI drawing.
const ROW: i32 = 68;
const KEY_ROW: i32 = 20;
const COLORS_ROW: i32 = KEY_ROW + ROW;
const FOLDER_ROW: i32 = COLORS_ROW + ROW + 14;
const RETENTION_ROW: i32 = FOLDER_ROW + ROW;
const FOOTER: i32 = RETENTION_ROW + ROW + 18;
pub const SETTINGS_WIDTH: i32 = 510;
pub const SETTINGS_HEIGHT: i32 = FOOTER + 34 + 20;

#[derive(Clone, Copy)]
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

#[derive(Clone, Copy)]
pub struct Config {
    pub key: u32,
    amount: u32,
    unit: u32,
    pub colors: Colors,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            key: VK_A as u32 | (HOTKEYF_ALT << 8),
            amount: 7,
            unit: 0,
            colors: Colors::default(),
        }
    }
}
impl Config {
    fn load(lib: &Library) -> Option<Self> {
        let txt = fs::read_to_string(lib.private.join("preferences")).ok()?;
        let mut v = txt.split_whitespace().map(|s| s.parse::<u32>().ok());
        let c = Self {
            key: v.next()??,
            amount: v.next()??,
            unit: v.next()??,
            // Earlier releases stored just the shortcut, count and time unit.
            colors: Colors {
                border: v
                    .next()
                    .flatten()
                    .filter(|n| *n <= 0xffffff)
                    .unwrap_or(Colors::default().border),
                ink: v
                    .next()
                    .flatten()
                    .filter(|n| *n <= 0xffffff)
                    .unwrap_or(Colors::default().ink),
            },
        };
        (c.valid() && c.amount > 0 && c.amount <= 9999 && c.unit < 4).then_some(c)
    }
    fn valid(self) -> bool {
        let mods = self.mods();
        let vk = (self.key & 255) as u16;
        (mods & (MOD_CONTROL | MOD_ALT) != 0)
            && vk != 0
            && !(mods == MOD_CONTROL
                && matches!(vk, VK_C | VK_V | VK_A | VK_X | VK_Z | VK_S | VK_W))
    }
    fn mods(self) -> u32 {
        let flags = self.key >> 8;
        let mut out = 0;
        if flags & HOTKEYF_ALT != 0 {
            out |= MOD_ALT;
        }
        if flags & HOTKEYF_SHIFT != 0 {
            out |= MOD_SHIFT;
        }
        if flags & HOTKEYF_CONTROL != 0 {
            out |= MOD_CONTROL;
        }
        out
    }
    pub fn ttl(self) -> u64 {
        self.amount as u64 * [0, 60, 3600, 86400][self.unit as usize]
    }
    unsafe fn register(self, hwnd: HWND, id: i32) -> bool {
        RegisterHotKey(hwnd, id, self.mods() | MOD_NOREPEAT, self.key & 255) != 0
    }
}

pub struct Settings {
    pub hwnd: HWND,
    pub config: Config,
    pending_colors: Colors,
    pub hot_id: i32,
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
    unsafe fn add(
        &mut self,
        id: u32,
        kind: &str,
        text: &str,
        r: [i32; 4],
        style: u32,
        ex: u32,
    ) -> HWND {
        let h = CreateWindowExW(
            ex,
            wide(kind).as_ptr(),
            wide(text).as_ptr(),
            WS_VISIBLE | WS_TABSTOP | WS_CHILD | style,
            self.px(r[0]),
            self.px(r[1]),
            self.px(r[2]),
            self.px(r[3]),
            self.hwnd,
            id as usize as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        SendMessageW(h, WM_SETFONT, self.font.0 as usize, 1);
        self.children.push((h, r));
        h
    }
    pub unsafe fn new(hwnd: HWND, lib: &Library) -> Self {
        let loaded = Config::load(lib);
        let config = loaded.unwrap_or_default();
        let dpi = GetDpiForWindow(hwnd).max(96);
        let registered = config.register(hwnd, 1);
        let mut s = Self {
            hwnd,
            config,
            pending_colors: config.colors,
            hot_id: if registered { 1 } else { 0 },
            show_on_launch: !registered || loaded.is_none(),
            dpi,
            font: Font::new((14 * dpi / 96) as i32, 500),
            note: Font::new((12 * dpi / 96) as i32, 400),
            children: vec![],
        };
        let key = s.add(
            KEY,
            "msctls_hotkey32",
            "",
            [284, KEY_ROW + 19, 188, 30],
            0,
            WS_EX_CLIENTEDGE,
        );
        SendMessageW(key, HKM_SETHOTKEY, config.key as usize, 0);
        s.add(
            BORDER_COLOR,
            "BUTTON",
            "选区",
            [257, COLORS_ROW + 18, 56, 32],
            0,
            0,
        );
        s.add(
            INK_COLOR,
            "BUTTON",
            "标注",
            [350, COLORS_ROW + 18, 56, 32],
            0,
            0,
        );
        s.add(
            RESET_COLORS,
            "BUTTON",
            "重置",
            [418, COLORS_ROW + 18, 54, 32],
            0,
            0,
        );
        s.add(
            FOLDER,
            "BUTTON",
            "打开文件夹",
            [360, FOLDER_ROW + 18, 112, 32],
            0,
            0,
        );
        let amount = s.add(
            AMOUNT,
            "EDIT",
            &config.amount.to_string(),
            [290, RETENTION_ROW + 19, 64, 30],
            ES_NUMBER as u32 | ES_CENTER as u32,
            WS_EX_CLIENTEDGE,
        );
        SendMessageW(amount, EM_SETLIMITTEXT, 4, 0);
        let units = s.add(
            UNITS,
            "COMBOBOX",
            "",
            [364, RETENTION_ROW + 19, 108, 176],
            CBS_DROPDOWNLIST as u32 | WS_VSCROLL,
            0,
        );
        for option in ["永不", "分钟后", "小时后", "天后"] {
            SendMessageW(units, CB_ADDSTRING, 0, wide(option).as_ptr() as isize);
        }
        SendMessageW(units, CB_SETCURSEL, config.unit as usize, 0);
        EnableWindow(amount, (config.unit != 0) as i32);
        s.add(
            APPLY,
            "BUTTON",
            "保存设置",
            [374, FOOTER, 116, 34],
            BS_DEFPUSHBUTTON as u32,
            0,
        );
        s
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
                self.px(r[2]),
                self.px(r[3]),
                1,
            );
        }
        InvalidateRect(self.hwnd, null(), 1);
    }
    pub unsafe fn set_unit(&self, w: usize) {
        if w & 65535 == UNITS as usize && w >> 16 == CBN_SELCHANGE as usize {
            let unit = SendDlgItemMessageW(self.hwnd, UNITS as i32, CB_GETCURSEL, 0, 0);
            EnableWindow(GetDlgItem(self.hwnd, AMOUNT as i32), (unit > 0) as i32);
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
        let key = SendDlgItemMessageW(self.hwnd, KEY as i32, HKM_GETHOTKEY, 0, 0) as u32;
        let unit = SendDlgItemMessageW(self.hwnd, UNITS as i32, CB_GETCURSEL, 0, 0) as u32;
        let mut amount = GetDlgItemInt(self.hwnd, AMOUNT as i32, null_mut(), 0);
        if unit == 0 {
            amount = self.config.amount;
        }
        let Colors { border, ink } = self.pending_colors;
        let next = Config {
            key,
            amount,
            unit,
            colors: self.pending_colors,
        };
        if !next.valid() {
            return Err("请使用含 Ctrl 或 Alt 的组合键，并避开 Ctrl+V 等常用快捷键。");
        }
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
        let replace = self.config.key != key || self.hot_id == 0;
        let id = if self.hot_id == 1 { 2 } else { 1 };
        if replace && !next.register(self.hwnd, id) {
            return Err("该组合键已被占用，原快捷键仍然有效。");
        }
        let pending = lib.private.join("preferences.tmp");
        if fs::create_dir_all(&lib.private)
            .and_then(|_| fs::write(&pending, format!("{key} {amount} {unit} {border} {ink}")))
            .and_then(|_| fs::rename(&pending, lib.private.join("preferences")))
            .is_err()
        {
            if replace {
                UnregisterHotKey(self.hwnd, id);
            }
            return Err("无法保存设置，请检查本地应用数据目录。");
        }
        if replace {
            if self.hot_id != 0 {
                UnregisterHotKey(self.hwnd, self.hot_id);
            }
            self.hot_id = id;
        }
        self.config = next;
        InvalidateRect(self.hwnd, null(), 1);
        Ok(true)
    }
    pub unsafe fn paint(&self, dc: HDC) {
        let p = |i| self.px(i);
        let r = |x, y, w, h| rect(p(x), p(y), p(w), p(h));
        const INK: u32 = 0x252425;
        const NOTE: u32 = 0x706961;
        const RULE: u32 = 0xe5ded5;
        let mut client = RECT::default();
        GetClientRect(self.hwnd, &mut client);
        fill(dc, client, 0xf8f1e7);
        for y in [KEY_ROW, FOLDER_ROW] {
            rounded(dc, r(20, y, 470, 2 * ROW), RULE, p(14));
            rounded(dc, r(21, y + 1, 468, 2 * ROW - 2), 0xfffdf9, p(13));
            fill(dc, r(38, y + ROW, 434, 1), RULE);
        }
        for (y, title, note) in [
            (KEY_ROW, "全局截图快捷键", "点按右侧，按下新的快捷键"),
            (COLORS_ROW, "默认颜色", "选区边框不会出现在截图中"),
            (FOLDER_ROW, "保存位置", "图片  /  Luma"),
            (
                RETENTION_ROW,
                "自动清理",
                "到期移至回收站，保留已修改的截图",
            ),
        ] {
            label(dc, &self.font, title, r(38, y + 11, 180, 23), INK, DT_LEFT);
            label(dc, &self.note, note, r(38, y + 36, 236, 20), NOTE, DT_LEFT);
        }
        for (x, color) in [
            (229, self.pending_colors.border),
            (322, self.pending_colors.ink),
        ] {
            rounded(dc, r(x, COLORS_ROW + 24, 20, 20), 0xb8b0a7, p(10));
            rounded(dc, r(x + 1, COLORS_ROW + 25, 18, 18), color, p(9));
        }
        let (hint, color) = if self.hot_id == 0 {
            ("快捷键冲突，请修改后保存", 0xa33b24)
        } else {
            ("截图后自动复制文件路径，按 Ctrl+V 粘贴", NOTE)
        };
        label(dc, &self.note, hint, r(22, FOOTER, 340, 34), color, DT_LEFT);
    }
}
