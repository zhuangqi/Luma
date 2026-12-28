use crate::{graphics::*, theme::WindowColors, windows_io::*};
use luma_core::transfer::{Hub, Payload, View, MAX_IMAGE, MAX_TEXT};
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
        Controls::Dialogs::*, HiDpi::*, Input::KeyboardAndMouse::*, Shell::*,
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
unsafe fn clipboard(h: HWND) -> Option<Payload> {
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
    let png = RegisterClipboardFormatW(wide("PNG").as_ptr());
    for format in [png, 8, 13] {
        if format == 0 {
            continue;
        }
        let data = GetClipboardData(format);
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
        let payload = if format == 13 {
            let s = std::slice::from_raw_parts(ptr.cast::<u16>(), len / 2);
            let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
            (end <= MAX_TEXT).then(|| Payload::Text(String::from_utf16_lossy(&s[..end])))
        } else if format == png {
            Some(Payload::Image(bytes.to_vec()))
        } else {
            Some(Payload::Bitmap(bytes.to_vec(), crate::dib::png))
        };
        GlobalUnlock(data);
        return payload;
    }
    None
}
pub struct DropPanel {
    shot_sequence: u32,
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
        let dir = lib.private.join("Transfer");
        Self {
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
        self.refresh();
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
    pub unsafe fn hide(&mut self) {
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
    pub unsafe fn refresh(&mut self) -> String {
        let Some(hub) = &self.hub else {
            return String::new();
        };
        let msg = hub.notice();
        self.state = hub.view();
        self.update_edge();
        if self.state.pending > 0 || self.state.token != 0 {
            KillTimer(self.hwnd, HIDE);
        }
        if msg.starts_with("已送达") && self.state.pending == 0 {
            SetTimer(self.hwnd, HIDE, 850, None);
        }
        InvalidateRect(self.hwnd, null(), 0);
        msg
    }
    unsafe fn update_edge(&mut self) {
        let watch = self.edge && self.ready();
        if watch != self.watching {
            if watch {
                SetTimer(self.owner, EDGE, 100, None);
            } else {
                KillTimer(self.owner, EDGE);
                self.drag = None;
            }
            self.watching = watch;
        }
    }
    pub unsafe fn open_inbox(&self) -> io::Result<()> {
        let folder = self
            .inbox
            .as_ref()
            .ok_or_else(|| io::Error::other("未找到下载文件夹"))?;
        fs::create_dir_all(folder)?;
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
    fn px(&self, v: i32) -> i32 {
        (v * self.dpi + 48) / 96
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
        self.dpi = x.max(96) as i32;
        let w = self.px(WIDTH);
        let h = self.px(HEIGHT);
        let area = if edge { mi.rcMonitor } else { mi.rcWork };
        let left = if edge {
            area.right - w
        } else {
            (pt.x - w / 2).min(area.right - w - 10).max(area.left)
        };
        let top = (pt.y - h / 2).min(area.bottom - h).max(area.top);
        let radius = self.px(38);
        SetWindowRgn(
            self.hwnd,
            CreateRoundRectRgn(0, 0, w + 1, h + 1, radius, radius),
            0,
        );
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
        let payload =
            clipboard(self.hwnd).ok_or_else(|| io::Error::other("请复制文件、图片或文本"))?;
        if let (Payload::Text(t), Some(p)) = (&payload, latest) {
            if self.shot_sequence != 0
                && self.shot_sequence == GetClipboardSequenceNumber()
                && p == Path::new(t)
            {
                return self.send(Payload::Paths(vec![p.to_owned()]));
            }
        }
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
    unsafe fn click(&mut self, x: i32, y: i32, latest: Option<&Path>) -> io::Result<()> {
        let Some(hub) = &self.hub else { return Ok(()) };
        if y < 53 {
            if x > 324 {
                self.hide()
            } else {
                self.devices()?
            }
        } else if y > 252 {
            if x < 192 {
                if let Some(text) = hub.text() {
                    if copy_wide(self.hwnd, &wide(&text)) {
                        hub.copied()
                    } else {
                        return Err(io::Error::other("剪贴板暂不可用"));
                    }
                } else if let Some(p) = latest {
                    self.send(Payload::Paths(vec![p.into()]))?
                }
            } else if self.state.pending > 0 || self.state.waiting {
                hub.cancel()
            } else {
                self.open_inbox()?
            }
        } else if self.state.token != 0 {
            if (190..238).contains(&y) && (48..320).contains(&x) {
                hub.confirm(self.state.token, x >= 184)
            }
        } else if self.ready() {
            self.choose_file()?
        } else {
            self.devices()?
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
            WM_LBUTTONUP => self.click(
                (l as i16 as i32) * 96 / self.dpi,
                ((l >> 16) as i16 as i32) * 96 / self.dpi,
                latest,
            )?,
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
    pub unsafe fn render_fixture(&mut self, colors: WindowColors, dpi: i32) -> Surface {
        self.dpi = dpi;
        self.state.progress = -1;
        let surface = Surface::new(self.px(WIDTH), self.px(HEIGHT)).unwrap();
        self.paint(surface.dc, false, colors);
        surface
    }

    unsafe fn paint(&self, screen: HDC, has_shot: bool, colors: WindowColors) {
        let p = |v| self.px(v);
        let r = |x, y, w, h| rect(p(x), p(y), p(w), p(h));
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
        fill(dc, r(0, 0, WIDTH, HEIGHT), line);
        rounded(dc, r(1, 1, 366, 308), paper, p(19));
        DrawIconEx(
            dc,
            p(16),
            p(13),
            self.icon,
            p(28),
            p(28),
            0,
            null_mut(),
            DI_NORMAL,
        );
        label(dc, &bold, "Luma", r(49, 9, 74, 36), ink, DT_LEFT);
        let peer = self.state.peers.iter().find(|t| t.id == self.state.target);
        let name = peer.map_or("选择设备", |t| &t.name);
        let width = medium.measure(dc, name).cx.clamp(0, p(131));
        let start = p(296) - width;
        rounded(
            dc,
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
        label(dc, &medium, name, r(165, 9, 131, 36), ink, DT_RIGHT);
        chevron(dc, p(308), p(27), p(4), ink);
        label(dc, &bold, "×", r(323, 8, 31, 36), muted, DT_CENTER);
        if colors.high_contrast {
            rounded(dc, r(11, 53, 346, 202), line, p(16));
        }
        rounded(dc, r(12, 54, 344, 200), tint, p(15));
        if self.state.token != 0 {
            label(
                dc,
                &medium,
                "请核对两台电脑显示的验证码",
                r(22, 79, 324, 30),
                muted,
                DT_CENTER,
            );
            if let Some((name, code)) = self.state.prompt.rsplit_once(" · ") {
                label(dc, &medium, name, r(22, 108, 324, 28), ink, DT_CENTER);
                label(
                    dc,
                    &Font::new(p(24), 650),
                    code,
                    r(22, 137, 324, 38),
                    ink,
                    DT_CENTER,
                );
            }
            rounded(dc, r(48, 190, 128, 42), line, p(11));
            rounded(dc, r(49, 191, 126, 40), colors.control, p(10));
            rounded(dc, r(192, 190, 128, 42), ink, p(11));
            label(dc, &medium, "拒绝", r(48, 190, 128, 42), ink, DT_CENTER);
            label(
                dc,
                &medium,
                "一致，配对",
                r(192, 190, 128, 42),
                paper,
                DT_CENTER,
            );
        } else {
            rounded(dc, r(135, 151, 98, 6), line, p(3));
            fill(dc, r(175, 136, 18, 15), 0xaaa9a5);
            rounded(dc, r(163, 149, 42, 4), 0x979692, p(2));
            rounded(dc, r(131, 74, 106, 66), 0x292927, p(7));
            for i in 0..56 {
                let v = |a: i32, b: i32| (a + (b - a) * i / 55) as u32;
                fill(
                    dc,
                    r(135, 79 + i, 98, 1),
                    v(143, 249) << 16 | v(179, 208) << 8 | v(194, 158),
                );
            }
            rounded(dc, r(194, 90, 18, 18), 0xffefcc, p(9));
            for i in 0..98 {
                let y = 107 + (i - 20) * (i - 20) / 240;
                if y < 135 {
                    fill(dc, r(135 + i, y, 1, 135 - y), 0xc98e70)
                }
                let y = 101 + (i - 98) * (i - 98) / 180;
                if y < 135 {
                    fill(dc, r(135 + i, y, 1, 135 - y), 0x657f78)
                }
                let y = 113 + i * i / 270;
                if y < 135 {
                    fill(dc, r(135 + i, y, 1, 135 - y), 0x234841)
                }
            }
            rounded(
                dc,
                r(214, 118, 31, 35),
                if colors.dark_frame() { ink } else { paper },
                p(8),
            );
            label(
                dc,
                &Font::new(p(21), 700),
                if self.state.waiting { "Ⅱ" } else { "↑" },
                r(214, 117, 31, 35),
                if colors.dark_frame() { paper } else { ink },
                DT_CENTER,
            );
            let busy = self.state.waiting || self.state.pending > 0 || self.state.progress >= 0;
            let headline = if busy {
                &self.state.status
            } else if self.ready() {
                "拖到这里，松手即发"
            } else if peer.is_some() {
                "设备已离线"
            } else if self.state.peers.is_empty() {
                "正在寻找附近的电脑"
            } else {
                "点击选择设备配对"
            };
            label(dc, &bold, headline, r(22, 168, 324, 30), ink, DT_CENTER);
            let hint = if self.state.waiting || self.state.progress >= 0 {
                &self.state.detail
            } else if self.state.status.contains("失败") || self.state.status.contains("未完成")
            {
                &self.state.status
            } else if !self.ready() {
                "请在同一局域网的另一台电脑上打开快传"
            } else {
                &self.direct_hint
            };
            label(dc, &small, hint, r(22, 201, 324, 26), muted, DT_CENTER);
            if self.state.progress >= 0 {
                if colors.high_contrast {
                    rounded(dc, r(69, 231, 230, 6), line, p(3));
                }
                rounded(
                    dc,
                    r(70, 232, 228, 4),
                    if colors.high_contrast { paper } else { line },
                    p(2),
                );
                rounded(
                    dc,
                    r(70, 232, 228 * self.state.progress / 100, 4),
                    if self.state.waiting {
                        colors.waiting
                    } else {
                        ink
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
        label(
            dc,
            &medium,
            &left,
            r(22, 264, 164, 32),
            if self.state.texts == 0 && (!self.ready() || !has_shot) {
                colors.disabled
            } else {
                ink
            },
            DT_LEFT,
        );
        label(dc, &medium, &right, r(194, 264, 150, 32), ink, DT_RIGHT);
        BitBlt(screen, 0, 0, surface.w, surface.h, dc, 0, 0, SRCCOPY);
    }
}
