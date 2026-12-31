use crate::{graphics::*, theme::WindowColors, windows_io::*};
use luma_core::transfer::{Arrival, Hub, Payload, View, MAX_IMAGE, MAX_TEXT};
use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::{DataExchange::*, Memory::*},
    UI::{
        Controls::{Dialogs::*, WM_MOUSELEAVE},
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        Shell::*,
        WindowsAndMessaging::*,
    },
};

pub const OPEN: u32 = 180;
pub const INBOX: u32 = 181;
pub const EDGE: usize = 12;
pub const UPDATE: u32 = WM_APP + 22;
const HIDE: usize = 13;
const WIDTH: i32 = 368;
const HEIGHT: i32 = 310;

unsafe fn drop_paths(h: HDROP) -> Vec<PathBuf> {
    let n = DragQueryFileW(h, u32::MAX, null_mut(), 0);
    if n > 10000 {
        return vec![];
    }
    let mut paths = vec![];
    for i in 0..n {
        let len = DragQueryFileW(h, i, null_mut(), 0);
        if len == 0 || len > 32768 {
            return vec![];
        }
        let mut path = vec![0; len as usize + 1];
        if DragQueryFileW(h, i, path.as_mut_ptr(), len + 1) != len {
            return vec![];
        }
        paths.push(OsString::from_wide(&path[..len as usize]).into());
    }
    paths
}
unsafe fn clipboard(
    h: HWND,
    owner: HWND,
    shot_sequence: u32,
    latest: Option<&Path>,
) -> Option<Payload> {
    if OpenClipboard(h) == 0 {
        return None;
    }
    struct Close;
    impl Drop for Close {
        fn drop(&mut self) {
            unsafe {
                CloseClipboard();
            }
        }
    }
    let _guard = Close;
    let files = GetClipboardData(15);
    if !files.is_null() {
        return Some(Payload::Paths(drop_paths(files)));
    }
    let shot = latest.filter(|_| current_shot(owner, shot_sequence));
    if let Some(path) = shot {
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 && path.is_file() {
            return Some(Payload::Paths(vec![path.to_owned()]));
        }
    }
    clipboard_payload(shot, |format| GetClipboardData(format))
}

pub(super) unsafe fn clipboard_payload(
    shot: Option<&Path>,
    get: impl Fn(u32) -> HANDLE,
) -> Option<Payload> {
    let png = RegisterClipboardFormatW(wide("PNG").as_ptr());
    for format in [png, CF_DIB, CF_UNICODETEXT] {
        if format == 0 {
            continue;
        }
        let data = get(format);
        if data.is_null() {
            continue;
        }
        let len = GlobalSize(data);
        if len == 0 || len > MAX_IMAGE {
            return None;
        }
        let ptr = GlobalLock(data);
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), len);
        let payload = if format == CF_UNICODETEXT {
            let s = std::slice::from_raw_parts(ptr.cast::<u16>(), len / 2);
            let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
            (end <= MAX_TEXT).then(|| Payload::Text(String::from_utf16_lossy(&s[..end])))
        } else if format == png {
            Some(Payload::Image(bytes.to_vec()))
        } else {
            Some(Payload::bitmap(bytes.to_vec(), crate::dib::png))
        };
        GlobalUnlock(data);
        if let (Some(Payload::Text(text)), Some(path)) = (&payload, shot) {
            if path == Path::new(text) {
                return Some(Payload::Paths(vec![path.to_owned()]));
            }
        }
        return payload;
    }
    None
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    Device,
    Close,
    Drop,
    Reject,
    Accept,
    Left,
    Right,
}
// A click may straddle a refresh. The same pixels can turn into a different
// action, or a different pairing prompt, before the button is released.
#[derive(PartialEq, Eq)]
enum Press {
    Pair(Hit, usize),
    Target(Hit, String),
    Copy,
    Cancel(usize),
    Button(Hit),
}
impl Press {
    fn new(hit: Hit, view: &View) -> Self {
        match hit {
            Hit::Accept | Hit::Reject => Self::Pair(hit, view.token),
            Hit::Left if view.texts > 0 => Self::Copy,
            Hit::Left | Hit::Drop => Self::Target(hit, view.target.clone()),
            Hit::Right if view.pending > 0 || view.waiting => Self::Cancel(view.cancel_token),
            _ => Self::Button(hit),
        }
    }
    fn release(self, hit: Option<Hit>, view: &View) -> Option<Hit> {
        hit.filter(|&hit| self == Self::new(hit, view))
    }
}
struct SizedIcon(HICON);
impl Drop for SizedIcon {
    fn drop(&mut self) {
        unsafe {
            DestroyIcon(self.0);
        }
    }
}
pub struct DropPanel {
    sized_icon: Option<SizedIcon>,
    hot: Option<Hit>,
    focus: Option<Hit>,
    pressed: Option<Press>,
    pub shot_sequence: u32,
    watching: bool,
    pub hwnd: HWND,
    owner: HWND,
    icon: HICON,
    dir: PathBuf,
    inbox: Option<PathBuf>,
    hub: Option<Hub>,
    state: View,
    direct_hint: String,
    capture_enabled: bool,
    edge: bool,
    drag: Option<POINT>,
    auto: bool,
    dpi: i32,
}
impl DropPanel {
    pub unsafe fn new(
        owner: HWND,
        instance: HINSTANCE,
        icon: HICON,
        proc: WNDPROC,
        lib: &Library,
    ) -> Self {
        let class = wide("Luma.Transfer.Panel");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: proc,
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            hIcon: icon,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_ACCEPTFILES,
            class.as_ptr(),
            wide("Luma 快传").as_ptr(),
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
        // A window region forces a hard one-bit edge and disables DWM corners.
        // Older desktops keep the thin rectangular frame.
        use windows_sys::Win32::Graphics::Dwm::*;
        let corners = DWMWCP_ROUND;
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&corners as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let dir = lib.private.join("Transfer");
        Self {
            sized_icon: None,
            hot: None,
            focus: None,
            pressed: None,
            hwnd,
            owner,
            icon,
            dir,
            inbox: known(&FOLDERID_Downloads).map(|p| p.join("Luma")),
            hub: None,
            state: View::default(),
            direct_hint: String::new(),
            capture_enabled: true,
            edge: false,
            drag: None,
            auto: false,
            dpi: 96,
            shot_sequence: 0,
            watching: false,
        }
    }
    pub unsafe fn configure(&mut self, settings: &crate::settings::Settings) -> io::Result<()> {
        let config = settings.config;
        self.direct_hint = settings
            .shortcut_label(crate::settings::Action::Direct)
            .map_or_else(
                || "拖入文件或按 Ctrl+V 粘贴发送".into(),
                |key| {
                    format!(
                        "Ctrl+V 粘贴发送    ·    {} 全局直发",
                        key.replace(" + ", "+")
                    )
                },
            );
        self.capture_enabled = config.capture;
        self.edge = config.edge;
        if !config.transfer {
            self.stop();
            return Ok(());
        }
        if !self.edge && self.auto {
            self.hide();
        }
        self.start()?;
        self.update_edge();
        InvalidateRect(self.hwnd, null(), 0);
        Ok(())
    }
    unsafe fn start(&mut self) -> io::Result<()> {
        if self.hub.is_some() {
            return Ok(());
        }
        if self.hwnd.is_null() {
            return Err(io::Error::other("无法创建快传窗口"));
        }
        let inbox = self
            .inbox
            .clone()
            .ok_or_else(|| io::Error::other("无法定位下载文件夹"))?;
        fs::create_dir_all(&self.dir)?;
        let owner = self.owner as usize;
        self.hub = Some(Hub::start(self.dir.clone(), inbox, move || {
            PostMessageW(owner as HWND, UPDATE, 0, 0);
        }));
        PostMessageW(self.owner, UPDATE, 0, 0);
        Ok(())
    }
    pub unsafe fn stop(&mut self) {
        self.hide();
        KillTimer(self.owner, EDGE);
        self.watching = false;
        self.drag = None;
        self.hub = None;
        self.state = View::default();
    }
    unsafe fn release_press(&mut self) -> Option<Press> {
        let press = self.pressed.take()?;
        if GetCapture() == self.hwnd {
            ReleaseCapture();
        }
        Some(press)
    }
    pub unsafe fn hide(&mut self) {
        self.release_press();
        self.auto = false;
        if let Some(h) = &self.hub {
            h.panel(false);
            if self.state.token != 0 {
                h.confirm(self.state.token, false)
            }
            KillTimer(self.hwnd, HIDE);
            ShowWindow(self.hwnd, SW_HIDE);
        }
    }
    fn ready(&self) -> bool {
        self.state
            .peers
            .iter()
            .any(|p| p.trusted && p.online && p.id == self.state.target)
    }
    pub unsafe fn refresh(&mut self) -> (String, Vec<Arrival>) {
        let Some(hub) = &self.hub else {
            return Default::default();
        };
        let next = hub.poll(|text| copy_wide(self.hwnd, &wide(text)));
        if self.state.token != next.token {
            self.focus = None;
            self.hot = None;
            self.release_press();
        }
        self.state = next;
        let msg = std::mem::take(&mut self.state.notice);
        self.update_edge();
        if self.state.auto_hide {
            SetTimer(self.hwnd, HIDE, 850, None);
        } else if self.state.pending > 0
            || self.state.token != 0
            || self.state.waiting
            || self.state.progress >= 0
            || !msg.is_empty()
        {
            KillTimer(self.hwnd, HIDE);
        }
        InvalidateRect(self.hwnd, null(), 0);
        (
            std::mem::take(&mut self.state.feedback),
            std::mem::take(&mut self.state.arrivals),
        )
    }
    unsafe fn update_edge(&mut self) {
        let watch = self.edge && self.ready();
        if watch != self.watching {
            if watch {
                SetTimer(self.owner, EDGE, 100, None);
            } else {
                KillTimer(self.owner, EDGE);
                self.drag = None;
                if self.auto {
                    self.hide();
                }
            }
            self.watching = watch;
        }
    }
    pub unsafe fn reveal(&self, name: &str) -> bool {
        use std::os::windows::fs::MetadataExt;
        let Some(dir) = &self.inbox else { return false };
        if !luma_core::transfer::valid_received_name(name) {
            return false;
        }
        let path = dir.join(name);
        for p in [dir, &path] {
            let Ok(meta) = p.symlink_metadata() else {
                return false;
            };
            if meta.file_attributes() & 0x400 != 0 {
                return false;
            }
        }
        let pidl = ILCreateFromPathW(wpath(&path).as_ptr());
        if pidl.is_null() {
            return false;
        }
        let result = SHOpenFolderAndSelectItems(pidl, 0, null(), 0);
        windows_sys::Win32::System::Com::CoTaskMemFree(pidl.cast());
        result >= 0
    }

    pub unsafe fn open_inbox(&self) -> io::Result<()> {
        let folder = self
            .inbox
            .as_ref()
            .ok_or_else(|| io::Error::other("未找到下载文件夹"))?;
        fs::create_dir_all(folder)?;
        use std::os::windows::fs::MetadataExt;
        let meta = folder.symlink_metadata()?;
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("快传接收文件夹已变更"));
        }
        if ShellExecuteW(
            self.owner,
            wide("open").as_ptr(),
            wpath(folder).as_ptr(),
            null(),
            null(),
            1,
        ) as usize
            <= 32
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    unsafe fn set_dpi(&mut self, dpi: i32) {
        if self.dpi == dpi && self.sized_icon.is_some() {
            return;
        }
        self.dpi = dpi;
        let mut icon = null_mut();
        let side = self.px(28);
        let result = windows_sys::Win32::UI::Controls::LoadIconWithScaleDown(
            windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null()),
            std::ptr::without_provenance(1),
            side,
            side,
            &mut icon,
        );
        self.sized_icon = (result >= 0 && !icon.is_null()).then(|| SizedIcon(icon));
    }
    fn px(&self, v: i32) -> i32 {
        (v * self.dpi + 48) / 96
    }
    // Round shared edges once. A logical column at 125% can be one or two
    // pixels wide depending on its position.
    fn bounds(&self, x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: self.px(x),
            top: self.px(y),
            right: self.px(x + w),
            bottom: self.px(y + h),
        }
    }
    fn pair_buttons(&self) -> [RECT; 2] {
        [
            self.bounds(48, 190, 128, 42),
            self.bounds(192, 190, 128, 42),
        ]
    }
    #[cfg(test)]
    pub(super) fn pair_choice(&mut self, x: i32, y: i32) -> Option<bool> {
        let previous = self.state.token;
        self.state.token = 1;
        let hit = self.hit(POINT { x, y }, false);
        self.state.token = previous;
        match hit {
            Some(Hit::Accept) => Some(true),
            Some(Hit::Reject) => Some(false),
            _ => None,
        }
    }
    pub unsafe fn show(&mut self, edge: bool) -> io::Result<()> {
        if self.hub.is_none() {
            return Err(io::Error::other("请在设置中开启局域网快传"));
        }
        self.auto = edge;
        KillTimer(self.hwnd, HIDE);
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut mi);
        let mut x = GetDpiForSystem();
        let mut y = x;
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        self.set_dpi(x.max(96) as i32);
        let w = self.px(WIDTH);
        let h = self.px(HEIGHT);
        let area = if edge { mi.rcMonitor } else { mi.rcWork };
        let left = if edge {
            area.right - w
        } else {
            (pt.x - w / 2).min(area.right - w - 10).max(area.left)
        };
        let top = (pt.y - h / 2).min(area.bottom - h).max(area.top);
        self.focus = None;
        self.hot = None;
        self.release_press();
        SetWindowPos(
            self.hwnd,
            HWND_TOPMOST,
            left,
            top,
            w,
            h,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
        if !edge {
            SetForegroundWindow(self.hwnd);
            SetFocus(self.hwnd);
        }
        if let Some(h) = &self.hub {
            h.panel(!edge);
            PostMessageW(self.owner, UPDATE, 0, 0);
        }
        InvalidateRect(self.hwnd, null(), 0);
        Ok(())
    }
    pub unsafe fn check_edge(&mut self) {
        if !self.edge || !self.ready() {
            return;
        }
        if GetAsyncKeyState(VK_LBUTTON as i32) >= 0 {
            self.drag = None;
            if self.auto {
                self.auto = false;
                SetTimer(self.hwnd, HIDE, 650, None);
            }
            return;
        }
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        if self.auto {
            let mut r = RECT::default();
            GetWindowRect(self.hwnd, &mut r);
            InflateRect(&mut r, 40, 40);
            if PtInRect(&r, pt) == 0 {
                self.hide()
            }
            return;
        }
        if IsWindowVisible(self.hwnd) != 0 {
            return;
        }
        let origin = *self.drag.get_or_insert(pt);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut mi);
        if pt.x >= mi.rcMonitor.right - 12 && (pt.x - origin.x).abs() + (pt.y - origin.y).abs() > 8
        {
            let _ = self.show(true);
        }
    }
    fn send(&self, payload: Payload) -> io::Result<()> {
        self.hub
            .as_ref()
            .ok_or_else(|| io::Error::other("快传未开启"))?
            .send(payload)
    }
    pub unsafe fn remember_shot(&mut self) {
        self.shot_sequence = GetClipboardSequenceNumber()
    }
    pub unsafe fn paste(&mut self, latest: Option<&Path>) -> io::Result<()> {
        if !self.ready() {
            self.show(false)?;
            return Err(io::Error::other("请先选择在线的已配对设备"));
        }
        if self.state.token != 0 {
            return Err(io::Error::other("请先完成设备配对"));
        }
        let payload = clipboard(self.hwnd, self.owner, self.shot_sequence, latest)
            .ok_or_else(|| io::Error::other("请复制文件、图片或文本"))?;
        self.send(payload)
    }
    unsafe fn choose_file(&self) -> io::Result<()> {
        let mut path = vec![0u16; 32768];
        let mut dialog = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: self.hwnd,
            lpstrFile: path.as_mut_ptr(),
            nMaxFile: path.len() as u32,
            Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_EXPLORER | OFN_ALLOWMULTISELECT,
            ..Default::default()
        };
        if GetOpenFileNameW(&mut dialog) != 0 {
            let mut chunks = path
                .split(|&c| c == 0)
                .take_while(|s| !s.is_empty())
                .map(|s| PathBuf::from(OsString::from_wide(s)));
            if let Some(first) = chunks.next() {
                let mut files = chunks.map(|name| first.join(name)).collect::<Vec<_>>();
                if files.is_empty() {
                    files.push(first)
                }
                self.send(Payload::Paths(files))?;
            }
        }
        Ok(())
    }
    unsafe fn devices(&mut self) -> io::Result<()> {
        let Some(hub) = &self.hub else { return Ok(()) };
        let menu = CreatePopupMenu();
        let item = |id: usize, flags: u32, name: &str| {
            AppendMenuW(menu, flags, id, wide(name).as_ptr());
        };
        item(0, MF_GRAYED, &format!("本机 · {}", self.state.local));
        if self.state.peers.is_empty() {
            item(0, MF_GRAYED, "请在另一台电脑打开快传")
        }
        for (i, p) in self.state.peers.iter().enumerate() {
            let suffix = if !p.trusted {
                "（配对）"
            } else if !p.online {
                "（离线）"
            } else {
                ""
            };
            item(
                i + 100,
                if p.id == self.state.target {
                    MF_CHECKED
                } else {
                    MF_STRING
                },
                &format!("{} · {}{suffix}", p.name, p.id.get(..4).unwrap_or("?")),
            );
        }
        if !self.state.target.is_empty() {
            item(0, MF_SEPARATOR, "");
            item(1, MF_STRING, "解除当前设备配对")
        }
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            self.hwnd,
            null(),
        );
        DestroyMenu(menu);
        match id {
            1 => hub.select(&self.state.target, true)?,
            n if n >= 100 => {
                if let Some(p) = self.state.peers.get((n - 100) as usize) {
                    if p.trusted {
                        hub.select(&p.id, false)?
                    } else {
                        hub.pair(&p.id)?
                    }
                }
            }
            _ => {}
        }
        PostMessageW(self.owner, UPDATE, 0, 0);
        Ok(())
    }
    fn hit_bounds(&self, hit: Hit) -> RECT {
        match hit {
            Hit::Device => self.bounds(145, 10, 175, 34),
            Hit::Close => self.bounds(323, 10, 34, 34),
            Hit::Drop => self.bounds(12, 54, 344, 200),
            Hit::Reject => self.pair_buttons()[0],
            Hit::Accept => self.pair_buttons()[1],
            Hit::Left => self.bounds(15, 262, 175, 36),
            Hit::Right => self.bounds(194, 262, 160, 36),
        }
    }
    fn actions(&self, has_shot: bool) -> impl Iterator<Item = Hit> + '_ {
        [
            Hit::Device,
            Hit::Close,
            Hit::Drop,
            Hit::Reject,
            Hit::Accept,
            Hit::Left,
            Hit::Right,
        ]
        .into_iter()
        .filter(move |hit| match hit {
            Hit::Accept | Hit::Reject => self.state.token != 0,
            Hit::Drop => self.state.token == 0,
            Hit::Left => {
                self.state.texts > 0
                    || (self.state.token == 0 && self.ready() && has_shot && self.capture_enabled)
            }
            _ => true,
        })
    }
    fn hit(&self, point: POINT, has_shot: bool) -> Option<Hit> {
        self.actions(has_shot)
            .find(|&h| unsafe { PtInRect(&self.hit_bounds(h), point) != 0 })
    }
    unsafe fn click(&mut self, hit: Hit, latest: Option<&Path>) -> io::Result<()> {
        let Some(hub) = &self.hub else { return Ok(()) };
        if !self.actions(latest.is_some()).any(|h| h == hit) {
            return Ok(());
        }
        match hit {
            Hit::Close => self.hide(),
            Hit::Device => self.devices()?,
            Hit::Drop if self.ready() => self.choose_file()?,
            Hit::Drop => self.devices()?,
            Hit::Accept | Hit::Reject => hub.confirm(self.state.token, hit == Hit::Accept),
            // The last text may already have been copied while the refresh
            // message is queued. Never turn a second copy into a screenshot send.
            Hit::Left if self.state.texts > 0 => {
                if let Some(text) = hub.text() {
                    if copy_wide(self.hwnd, &wide(&text)) {
                        hub.copied()
                    } else {
                        return Err(io::Error::other("剪贴板暂不可用"));
                    }
                }
            }
            Hit::Left => {
                if let Some(p) = latest {
                    self.send(Payload::Paths(vec![p.into()]))?
                }
            }
            Hit::Right if self.state.pending > 0 || self.state.waiting => {
                hub.cancel_at(self.state.cancel_token)
            }
            Hit::Right => self.open_inbox()?,
        }
        Ok(())
    }
    pub unsafe fn event(
        &mut self,
        msg: u32,
        w: usize,
        l: isize,
        latest: Option<&Path>,
        colors: WindowColors,
    ) -> io::Result<Option<LRESULT>> {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(self.hwnd, &mut ps);
                self.paint(dc, latest.is_some(), colors);
                EndPaint(self.hwnd, &ps);
            }
            WM_ERASEBKGND => return Ok(Some(1)),
            WM_DROPFILES => {
                let files = drop_paths(w as HDROP);
                DragFinish(w as HDROP);
                self.auto = false;
                if self.state.token == 0 {
                    self.send(Payload::Paths(files))?
                }
            }
            WM_KEYDOWN if w == VK_ESCAPE as usize => self.hide(),
            WM_KEYDOWN if w == 0x56 && GetKeyState(VK_CONTROL as i32) < 0 && l & (1 << 30) == 0 => {
                self.paste(latest)?
            }
            WM_DPICHANGED if l != 0 => {
                self.release_press();
                self.set_dpi(((w & 0xffff) as i32).max(96));
                let frame = *(l as *const RECT);
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    frame.left,
                    frame.top,
                    self.px(WIDTH),
                    self.px(HEIGHT),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                InvalidateRect(self.hwnd, null(), 0);
            }
            WM_CAPTURECHANGED | WM_CANCELMODE | WM_KILLFOCUS => {
                self.release_press();
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
                let hit = self.hit(
                    POINT {
                        x: l as i16 as i32,
                        y: (l >> 16) as i16 as i32,
                    },
                    latest.is_some(),
                );
                if self.hot != hit {
                    self.hot = hit;
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.hwnd,
                        ..Default::default()
                    };
                    TrackMouseEvent(&mut track);
                    InvalidateRect(self.hwnd, null(), 0);
                }
                if hit.is_some() {
                    SetCursor(LoadCursorW(null_mut(), IDC_HAND));
                }
                if msg == WM_LBUTTONDOWN {
                    self.pressed = hit.map(|h| Press::new(h, &self.state));
                    if self.pressed.is_some() {
                        SetCapture(self.hwnd);
                    }
                } else if msg == WM_LBUTTONUP {
                    if let Some(h) = self
                        .release_press()
                        .and_then(|p| p.release(hit, &self.state))
                    {
                        self.focus = None;
                        self.click(h, latest)?;
                    }
                }
            }
            WM_MOUSELEAVE => {
                self.hot = None;
                InvalidateRect(self.hwnd, null(), 0);
            }
            WM_KEYDOWN if w == VK_TAB as usize => {
                let mut order: Vec<_> = self.actions(latest.is_some()).collect();
                if GetKeyState(VK_SHIFT as i32) < 0 {
                    order.reverse();
                }
                let i = order
                    .iter()
                    .position(|&h| Some(h) == self.focus)
                    .map_or(0, |i| (i + 1) % order.len());
                self.focus = Some(order[i]);
                InvalidateRect(self.hwnd, null(), 0);
            }
            WM_KEYDOWN
                if (w == VK_RETURN as usize || w == VK_SPACE as usize) && l & (1 << 30) == 0 =>
            {
                if let Some(h) = self.focus {
                    self.click(h, latest)?;
                }
            }
            WM_CLOSE => self.hide(),
            WM_ACTIVATE if w & 65535 == 0 && self.state.token == 0 && !self.auto => self.hide(),
            WM_TIMER if w == HIDE => {
                KillTimer(self.hwnd, HIDE);
                if self.state.token == 0 {
                    self.hide()
                }
            }
            _ => return Ok(None),
        }
        Ok(Some(0))
    }

    #[cfg(test)]
    pub unsafe fn render_fixture(&mut self, colors: WindowColors) -> Surface {
        self.state.progress = -1;
        let surface = Surface::new(self.px(WIDTH), self.px(HEIGHT)).unwrap();
        self.paint(surface.dc, false, colors);
        surface
    }

    unsafe fn paint(&self, screen: HDC, has_shot: bool, colors: WindowColors) {
        let p = |v| self.px(v);
        let r = |x, y, w, h| self.bounds(x, y, w, h);
        let Some(surface) = Surface::new(p(WIDTH), p(HEIGHT)) else {
            return;
        };
        let dc = surface.dc;
        let WindowColors {
            background: paper,
            panel: tint,
            ink,
            note: muted,
            rule: line,
            ..
        } = colors;
        let bold = Font::new(p(16), 650);
        let small = Font::new(p(12), 400);
        let medium = Font::new(p(13), 500);
        crate::canvas::paint(dc, r(0, 0, WIDTH, HEIGHT), |canvas| {
            canvas.fill(r(0, 0, WIDTH, HEIGHT), line);
            canvas.fill(rect(1, 1, surface.w - 2, surface.h - 2), paper);
            if let Some(hit @ (Hit::Device | Hit::Close | Hit::Left | Hit::Right)) = self.hot {
                canvas.rounded(self.hit_bounds(hit), colors.control, p(6));
            }
            canvas.label(&bold, "Luma", r(49, 9, 74, 36), ink, DT_LEFT);
            let peer = self.state.peers.iter().find(|t| t.id == self.state.target);
            let name = peer.map_or("选择设备", |t| &t.name);
            let width = canvas.width(&medium, name).clamp(0, p(131));
            let start = p(296) - width;
            canvas.rounded(
                rect(start - p(15), p(23), p(8), p(8)),
                if self.state.waiting {
                    colors.waiting
                } else if self.ready() {
                    colors.ready
                } else {
                    muted
                },
                p(4),
            );
            canvas.label(&medium, name, r(165, 9, 131, 36), ink, DT_RIGHT);
            canvas.chevron(p(308), p(27), p(4), ink);
            canvas.label(&bold, "×", self.hit_bounds(Hit::Close), muted, DT_CENTER);
            if colors.high_contrast || self.hot == Some(Hit::Drop) {
                canvas.rounded(r(11, 53, 346, 202), colors.accent, p(13));
            }
            canvas.rounded(self.hit_bounds(Hit::Drop), tint, p(12));
            if self.state.token != 0 {
                canvas.label(
                    &medium,
                    "请核对两台电脑显示的验证码",
                    r(22, 79, 324, 30),
                    muted,
                    DT_CENTER,
                );
                if let Some((name, code)) = self.state.prompt.rsplit_once(" · ") {
                    canvas.label(&medium, name, r(22, 108, 324, 28), ink, DT_CENTER);
                    canvas.label(
                        &Font::new(p(24), 650),
                        code,
                        r(22, 137, 324, 38),
                        ink,
                        DT_CENTER,
                    );
                }
                let [reject, accept] = self.pair_buttons();
                canvas.rounded(reject, line, p(11));
                canvas.rounded(
                    r(49, 191, 126, 40),
                    colors.button(self.hot == Some(Hit::Reject), false),
                    p(10),
                );
                canvas.rounded(
                    accept,
                    colors.accent_fill(self.hot == Some(Hit::Accept), false),
                    p(11),
                );
                canvas.label(&medium, "拒绝", reject, ink, DT_CENTER);
                canvas.label(&medium, "一致，配对", accept, paper, DT_CENTER);
            } else {
                canvas.rounded(r(135, 151, 98, 6), line, p(3));
                canvas.fill(r(175, 136, 18, 15), 0xaaa9a5);
                canvas.rounded(r(163, 149, 42, 4), 0x979692, p(2));
                canvas.rounded(r(131, 74, 106, 66), 0x292927, p(7));
                canvas.landscape(r(135, 79, 98, 56));
                canvas.rounded(r(213, 116, 34, 36), colors.accent, p(9));
                canvas.label(
                    &Font::new(p(22), 600),
                    if self.state.waiting { "Ⅱ" } else { "↑" },
                    r(213, 115, 34, 36),
                    paper,
                    DT_CENTER,
                );
                let busy = self.state.waiting || self.state.pending > 0 || self.state.progress >= 0;
                let online = self.state.peers.iter().filter(|p| p.online).count();
                let headline = if busy {
                    &self.state.status
                } else if self.ready() {
                    "拖到这里，松手即发"
                } else if peer.is_some() {
                    "所选设备已离线"
                } else if online == 0 {
                    "正在寻找附近的电脑"
                } else {
                    "已发现附近的电脑"
                };
                canvas.label(&bold, headline, r(22, 168, 324, 30), ink, DT_CENTER);
                let nearby;
                let hint = if self.state.waiting || self.state.progress >= 0 {
                    &self.state.detail
                } else if !busy && !self.ready() && online > 0 {
                    nearby = format!("有 {online} 台电脑在线，点击右上角选择设备");
                    &nearby
                } else if self.state.status.contains("失败") || self.state.status.contains("未完成")
                {
                    &self.state.status
                } else if !self.ready() {
                    "请在同一局域网的另一台电脑上打开快传"
                } else {
                    &self.direct_hint
                };
                canvas.label(&small, hint, r(22, 201, 324, 26), muted, DT_CENTER);
                if self.state.progress >= 0 {
                    if colors.high_contrast {
                        canvas.rounded(r(69, 231, 230, 6), line, p(3));
                    }
                    canvas.rounded(
                        r(70, 232, 228, 4),
                        if colors.high_contrast { paper } else { line },
                        p(2),
                    );
                    canvas.rounded(
                        r(70, 232, 228 * self.state.progress / 100, 4),
                        if self.state.waiting {
                            colors.waiting
                        } else {
                            colors.accent
                        },
                        p(2),
                    );
                }
            }
            let left = if self.state.texts > 0 {
                format!("复制收到的文本 ({})", self.state.texts)
            } else if self.capture_enabled {
                "发送上次截图".into()
            } else {
                String::new()
            };
            let right = if self.state.pending > 0 {
                format!("取消发送 ({})", self.state.pending)
            } else if self.state.waiting {
                "取消接收".into()
            } else {
                "接收文件夹".into()
            };
            canvas.label(
                &medium,
                &left,
                r(22, 264, 164, 32),
                if self.state.texts == 0 && (!self.ready() || !has_shot || self.state.token != 0) {
                    colors.disabled
                } else {
                    ink
                },
                DT_LEFT,
            );
            canvas.label(
                &medium,
                &right,
                r(194, 264, 150, 32),
                if self.state.waiting || self.state.pending > 0 {
                    colors.error
                } else {
                    colors.accent
                },
                DT_RIGHT,
            );
        });
        DrawIconEx(
            dc,
            p(16),
            p(13),
            self.sized_icon.as_ref().map_or(self.icon, |icon| icon.0),
            p(28),
            p(28),
            0,
            null_mut(),
            DI_NORMAL,
        );
        if let Some(hit) = self
            .focus
            .filter(|hit| self.actions(has_shot).any(|h| h == *hit))
        {
            let mut focus = self.hit_bounds(hit);
            InflateRect(&mut focus, -p(3), -p(3));
            DrawFocusRect(dc, &focus);
        }
        BitBlt(screen, 0, 0, surface.w, surface.h, dc, 0, 0, SRCCOPY);
    }
}

#[cfg(test)]
#[test]
fn mouse_release_cannot_confirm_or_send_after_the_action_changes() {
    let mut view = View {
        token: 1,
        ..Default::default()
    };
    let down = || Press::new(Hit::Accept, &view);
    assert_eq!(down().release(Some(Hit::Accept), &view), Some(Hit::Accept));
    assert_eq!(down().release(Some(Hit::Reject), &view), None);
    assert_eq!(down().release(None, &view), None);
    let previous = down();
    view.token = 2;
    assert_eq!(previous.release(Some(Hit::Accept), &view), None);
    view.token = 0;
    view.texts = 1;
    let copy = Press::new(Hit::Left, &view);
    view.texts = 0;
    assert_eq!(copy.release(Some(Hit::Left), &view), None);
    let screenshot = Press::new(Hit::Left, &view);
    view.target = "different device".into();
    assert_eq!(screenshot.release(Some(Hit::Left), &view), None);
    let inbox = Press::new(Hit::Right, &view);
    view.pending = 1;
    assert_eq!(inbox.release(Some(Hit::Right), &view), None);
    let cancel = Press::new(Hit::Right, &view);
    view.cancel_token += 1;
    assert_eq!(cancel.release(Some(Hit::Right), &view), None);
}
