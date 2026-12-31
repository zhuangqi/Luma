use super::*;
use crate::graphics::{draw_ink, fill, label, rect, rounded, Font, Shimmer, Surface, SHIMMER};
use luma_core::{Mode, Point, Stroke};
use std::collections::VecDeque;
mod toolbar;
use toolbar::{ACTUAL, EDIT, MINUS, NEXT, OCR, PIN, PLUS, PREV, ROTATE, TRANSLATE};

const REVIEW: usize = 201;
const TEXT: i32 = 101;
const BG: u32 = 0xf2f5fa;
const RULE: u32 = 0xe3e8ef;
type Reply = mpsc::Receiver<Result<String, String>>;

#[derive(Default)]
struct Page {
    image: Option<Surface>,
    original: String,
    translated: Option<(usize, String)>,
    showing_translation: bool,
    zoom: Option<f64>,
    pan: (i32, i32),
    marks: Vec<Stroke>,
}

impl Page {
    fn bytes(&self) -> u64 {
        self.image
            .as_ref()
            .map_or(0, |s| s.w as u64 * s.h as u64 * 4)
            + self.original.len() as u64
            + self.translated.as_ref().map_or(0, |(_, s)| s.len() as u64)
    }
    fn text(&self) -> &str {
        if let Some((_, text)) = &self.translated {
            if self.showing_translation {
                return text;
            }
        }
        &self.original
    }
    fn save(&mut self, text: String) {
        if self.showing_translation {
            if let Some((_, value)) = &mut self.translated {
                *value = text;
            }
        } else if self.original != text {
            self.translated = None;
            self.original = text;
        }
    }
    fn dest(&self, area: RECT) -> RECT {
        let Some(image) = &self.image else {
            return area;
        };
        let (width, height) = (
            (area.right - area.left).max(1),
            (area.bottom - area.top).max(1),
        );
        let scale = self
            .zoom
            .unwrap_or_else(|| (width as f64 / image.w as f64).min(height as f64 / image.h as f64));
        let w = (image.w as f64 * scale).round().max(1.) as i32;
        let h = (image.h as f64 * scale).round().max(1.) as i32;
        let x = (w - width).max(0) / 2;
        let y = (h - height).max(0) / 2;
        rect(
            area.left + (width - w) / 2 + self.pan.0.clamp(-x, x),
            area.top + (height - h) / 2 + self.pan.1.clamp(-y, y),
            w,
            h,
        )
    }
    unsafe fn rotate(&mut self) {
        let Some(image) = &self.image else { return };
        let Some(out) = Surface::new(image.h, image.w) else {
            return;
        };
        let pts = [
            POINT { x: image.h, y: 0 },
            POINT {
                x: image.h,
                y: image.w,
            },
            POINT { x: 0, y: 0 },
        ];
        if PlgBlt(
            out.dc,
            pts.as_ptr(),
            image.dc,
            0,
            0,
            image.w,
            image.h,
            null_mut(),
            0,
            0,
        ) == 0
        {
            return;
        }
        for mark in &mut self.marks {
            for p in &mut mark.points {
                *p = Point::new(image.h as f64 - p.y, p.x);
            }
        }
        self.image = Some(out);
        self.zoom = None;
        self.pan = (0, 0);
    }
}

#[derive(Default)]
struct Viewer {
    pages: VecDeque<Page>,
    index: usize,
    private: PathBuf,
    pinned: bool,
    hidden_for_capture: bool,
    editing: bool,
    drag: Option<POINT>,
    job: Option<(usize, Reply)>,
    loading: Option<(Shimmer, Surface)>,
}

impl Viewer {
    fn push(&mut self, page: Page) {
        self.pages.push_back(page);
        // Bounded in-memory history, discarded with the window.
        while self.pages.len() > 1
            && (self.pages.len() > 8
                || self.pages.iter().map(Page::bytes).sum::<u64>() > 48 * 1024 * 1024)
        {
            self.pages.pop_front();
        }
        self.index = self.pages.len() - 1;
        self.editing = false;
        self.drag = None;
        self.job = None;
    }
    fn page(&self) -> &Page {
        &self.pages[self.index]
    }
    fn current(&mut self) -> &mut Page {
        &mut self.pages[self.index]
    }
}

thread_local! {
    static STATE:RefCell<Viewer> = RefCell::new(Viewer::default());
    static WINDOW:Cell<HWND> = const{Cell::new(null_mut())};
}

pub(in crate::host) unsafe fn hide_for_capture() -> bool {
    let h = WINDOW.get();
    if h.is_null() || IsWindowVisible(h) == 0 || IsIconic(h) != 0 {
        return false;
    }
    STATE.with_borrow_mut(|s| s.hidden_for_capture = true);
    ShowWindow(h, SW_HIDE);
    true
}

pub(in crate::host) unsafe fn restore_after_capture() {
    if STATE.with_borrow_mut(|s| std::mem::take(&mut s.hidden_for_capture)) {
        ShowWindow(WINDOW.get(), SW_SHOWNA);
    }
}

pub(in crate::host) unsafe fn dialog_key(msg: &MSG) -> bool {
    if !(WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message) {
        return false;
    }
    let h = WINDOW.get();
    if h.is_null() || (msg.hwnd != h && IsChild(h, msg.hwnd) == 0) {
        return false;
    }
    if msg.message == WM_KEYDOWN && GetKeyState(VK_CONTROL as i32) < 0 {
        match msg.wParam as u16 {
            VK_A => {
                SendDlgItemMessageW(h, TEXT, EM_SETSEL, 0, -1);
                return true;
            }
            VK_Z if STATE.with_borrow(|s| s.editing) => {
                STATE.with_borrow_mut(|s| {
                    s.current().marks.pop();
                });
                reset_copy(h);
                InvalidateRect(h, null(), 0);
                return true;
            }
            VK_C if STATE.with_borrow(|s| s.editing) => {
                copy(h);
                return true;
            }
            _ => {}
        }
    }
    IsDialogMessageW(h, msg) != 0
}

unsafe fn read_text(h: HWND) -> String {
    let edit = GetDlgItem(h, TEXT);
    let mut buf = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
    let n = GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n as usize]).replace("\r\n", "\n")
}

unsafe fn save_text(h: HWND) {
    let text = read_text(h);
    STATE.with_borrow_mut(|s| s.current().save(text));
}

unsafe fn create(page: Page, screen: RECT) -> HWND {
    let old = WINDOW.get();
    if !old.is_null() {
        save_text(old);
        KillTimer(old, SHIMMER);
    }
    STATE.with_borrow_mut(|s| s.push(page));
    if !old.is_null() {
        return old;
    }
    let h = CreateDialogParamW(
        GetModuleHandleW(null()),
        std::ptr::without_provenance(REVIEW),
        null_mut(),
        Some(dialog),
        0,
    );
    if h.is_null() {
        STATE.set(Viewer::default());
        return h;
    }
    WINDOW.set(h);
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let work = if GetMonitorInfoW(
        MonitorFromRect(&screen, MONITOR_DEFAULTTONEAREST),
        &mut monitor,
    ) != 0
    {
        monitor.rcWork
    } else {
        screen
    };
    let (w, height) = (work.right - work.left, work.bottom - work.top);
    let dpi = GetDpiForWindow(h) as i32;
    let (cx, cy) = (
        (980 * dpi / 96).min(w * 9 / 10),
        (604 * dpi / 96).min(height * 9 / 10),
    );
    SetWindowPos(
        h,
        null_mut(),
        work.left + (w - cx) / 2,
        work.top + (height - cy) / 2,
        cx,
        cy,
        SWP_NOZORDER | SWP_NOACTIVATE,
    );
    h
}
pub(super) unsafe fn show(
    image: Option<Surface>,
    original: String,
    screen: RECT,
    private: PathBuf,
) -> HWND {
    let h = create(
        Page {
            image,
            original,
            ..Default::default()
        },
        screen,
    );
    if h.is_null() {
        return h;
    }
    STATE.with_borrow_mut(|s| {
        s.private = private;
    });
    refresh(h, true);
    ShowWindow(
        h,
        if IsIconic(h) != 0 {
            SW_RESTORE
        } else {
            SW_SHOW
        },
    );
    SetForegroundWindow(h);
    SetFocus(GetDlgItem(h, TEXT));
    h
}

unsafe fn layout(h: HWND) -> (RECT, i32, i32) {
    let mut r = RECT::default();
    GetClientRect(h, &mut r);
    let dpi = GetDpiForWindow(h) as i32;
    let split = if STATE.with_borrow(|s| s.page().image.is_none()) {
        0
    } else {
        (r.right * 65 / 100).min(r.right - 252 * dpi / 96).max(0)
    };
    (r, split, dpi)
}
fn image_area(r: RECT, split: i32, dpi: i32) -> RECT {
    let pad = 16 * dpi / 96;
    rect(
        pad,
        54 * dpi / 96 + pad,
        split - 2 * pad,
        r.bottom - 54 * dpi / 96 - 2 * pad,
    )
}
unsafe fn arrange(h: HWND) {
    let (r, split, dpi) = layout(h);
    let p = |v| v * dpi / 96;
    let edit = GetDlgItem(h, TEXT);
    if edit.is_null() {
        return;
    }
    MoveWindow(
        edit,
        split + p(19),
        p(112),
        r.right - split - p(32),
        r.bottom - p(200),
        1,
    );
    update_scroll(edit);
    MoveWindow(
        GetDlgItem(h, IDOK),
        split + p(19),
        r.bottom - p(62),
        r.right - split - p(38),
        p(42),
        1,
    );
    toolbar::layout_tools(h, r, dpi);
    STATE.with_borrow_mut(|s| s.loading = None);
    let loading = prepare_loading(image_area(r, split, dpi));
    STATE.with_borrow_mut(|s| s.loading = loading);
    InvalidateRect(h, null(), 0);
}
unsafe fn reset_copy(h: HWND) {
    let editing = STATE.with_borrow(|s| s.editing);
    SetDlgItemTextW(
        h,
        IDOK,
        wide(if editing {
            "复制图片"
        } else {
            "复制全文"
        })
        .as_ptr(),
    );
}
unsafe fn refresh(h: HWND, load: bool) {
    let (busy, translated) = STATE.with_borrow(|s| (s.job.is_some(), s.page().showing_translation));
    if load {
        let text = STATE.with_borrow(|s| wide(&s.page().text().replace('\n', "\r\n")));
        SetDlgItemTextW(h, TEXT, text.as_ptr());
        SendDlgItemMessageW(h, TEXT, EM_SETSEL, 0, 0);
    }
    SetWindowTextW(
        h,
        wide(if translated {
            "截图翻译"
        } else {
            "提取文字"
        })
        .as_ptr(),
    );
    SendDlgItemMessageW(h, TEXT, EM_SETREADONLY, busy as usize, 0);
    if busy {
        SetTimer(h, SHIMMER, 32, None);
    } else {
        KillTimer(h, SHIMMER);
    }
    reset_copy(h);
    arrange(h);
    RedrawWindow(h, null(), null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN);
}

unsafe fn paint_preview(dc: HDC, area: RECT) {
    STATE.with_borrow(|s| {
        let page = s.page();
        let Some(image) = &page.image else { return };
        let dest = page.dest(area);
        let (w, height) = (dest.right - dest.left, dest.bottom - dest.top);
        let saved = SaveDC(dc);
        IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, null_mut());
        StretchBlt(
            dc, dest.left, dest.top, w, height, image.dc, 0, 0, image.w, image.h, SRCCOPY,
        );
        if !page.marks.is_empty() {
            let scale = w as f64 / image.w as f64;
            let marks = page
                .marks
                .iter()
                .map(|stroke| Stroke {
                    mode: Mode::Pen,
                    rgb: stroke.rgb,
                    width: stroke.width * scale,
                    points: stroke
                        .points
                        .iter()
                        .map(|pt| {
                            Point::new(
                                pt.x * scale + dest.left as f64,
                                pt.y * scale + dest.top as f64,
                            )
                        })
                        .collect(),
                })
                .collect::<Vec<_>>();
            draw_ink(dc, &marks, 0., 0.);
        }
        RestoreDC(dc, saved);
    });
}

// The viewer can be zoomed, rotated and annotated. Rasterize the visible
// portion once on entry or resize, not on every animation tick.
unsafe fn prepare_loading(area: RECT) -> Option<(Shimmer, Surface)> {
    let dest = STATE.with_borrow(|s| {
        if s.job.is_none() || s.page().image.is_none() {
            return None;
        }
        Some(s.page().dest(area))
    })?;
    let mut visible = RECT::default();
    if IntersectRect(&mut visible, &dest, &area) == 0 {
        return None;
    }
    let image = Surface::new(visible.right - visible.left, visible.bottom - visible.top)?;
    SetViewportOrgEx(image.dc, -visible.left, -visible.top, null_mut());
    paint_preview(image.dc, area);
    SetViewportOrgEx(image.dc, 0, 0, null_mut());
    Some((Shimmer::new(visible)?, image))
}

unsafe fn draw_loading(dc: HDC) {
    STATE.with_borrow(|s| {
        if let Some((effect, base)) = &s.loading {
            effect.draw(dc, base, (0, 0));
        }
    });
}
unsafe fn paint(h: HWND, dc: HDC) {
    let (r, split, dpi) = layout(h);
    let p = |v| v * dpi / 96;
    let area = image_area(r, split, dpi);
    let (busy, heading) = STATE.with_borrow(|s| {
        let page = s.page();
        let title = if page.showing_translation {
            format!(
                "译文  ·  {}",
                luma_core::ocr::LANGUAGES[page.translated.as_ref().unwrap().0]
            )
        } else {
            "识别原文".to_owned()
        };
        (s.job.is_some(), title)
    });
    fill(dc, r, 0xffffff);
    fill(dc, rect(0, p(54), split, r.bottom - p(54)), BG);
    fill(dc, rect(split - 1, p(54), 1, r.bottom - p(54)), RULE);
    fill(dc, rect(0, p(54) - 1, r.right, 1), RULE);
    fill(
        dc,
        rect(split + p(19), r.bottom - p(80), r.right - split - p(38), 1),
        RULE,
    );
    label(
        dc,
        &Font::new(p(15), 600),
        &heading,
        rect(split + p(19), p(66), r.right - split - p(38), p(34)),
        0x202d41,
        DT_LEFT,
    );
    toolbar::paint_bar(dc, r, dpi);
    paint_preview(dc, area);
    if busy {
        draw_loading(dc);
    }
}

unsafe fn update_scroll(edit: HWND) {
    let mut bounds = RECT::default();
    GetClientRect(edit, &mut bounds);
    let lines = SendMessageW(edit, EM_GETLINECOUNT, 0, 0) as i64;
    let needed = lines * 22 * i64::from(GetDpiForWindow(edit)) > i64::from(bounds.bottom) * 96;
    if needed != (GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VSCROLL != 0) {
        ShowScrollBar(edit, SB_VERT, needed as i32);
    }
}
unsafe fn copy(h: HWND) {
    let ok = if STATE.with_borrow(|s| s.editing) {
        let data = STATE.with_borrow(|s| {
            let page = s.page();
            let image = page.image.as_ref()?;
            image.export(
                luma_core::Rect::from_corners(
                    Point::default(),
                    Point::new(image.w as f64, image.h as f64),
                ),
                &page.marks,
            )
        });
        data.is_some_and(|(pixels, w, height)| copy_rgb(h, &pixels, w, height))
    } else {
        let text = read_text(h);
        if text.is_empty() {
            message(h, "没有可复制的文字。");
            return;
        }
        copy_wide(h, &wide(&text.replace('\n', "\r\n")))
    };
    if ok {
        SetDlgItemTextW(h, IDOK, wide("已复制").as_ptr());
    } else {
        message(h, "复制失败，请重试。");
    }
}

unsafe fn command(h: HWND, id: i32) {
    if id == IDCANCEL {
        if STATE.with_borrow_mut(|s| s.job.take().is_some() || std::mem::take(&mut s.editing)) {
            refresh(h, false);
        } else {
            DestroyWindow(h);
        }
        return;
    }
    if id == IDOK {
        copy(h);
        return;
    }
    if !(PIN..=OCR).contains(&id) {
        return;
    }
    if id == PIN {
        let top = STATE.with_borrow_mut(|s| {
            s.pinned = !s.pinned;
            s.pinned
        });
        SetWindowPos(
            h,
            if top { HWND_TOPMOST } else { HWND_NOTOPMOST },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        InvalidateRect(GetDlgItem(h, PIN), null(), 0);
        return;
    }
    if STATE.with_borrow(|s| s.job.is_some()) && id != OCR {
        return;
    }
    if matches!(id, TRANSLATE | OCR | PREV | NEXT) {
        save_text(h);
    }
    let (r, split, dpi) = layout(h);
    let area = image_area(r, split, dpi);
    STATE.with_borrow_mut(|s| match id {
        PREV | NEXT => {
            if id == PREV {
                s.index = s.index.saturating_sub(1);
            } else {
                s.index = (s.index + 1).min(s.pages.len() - 1);
            }
            s.editing = false;
        }
        PLUS | MINUS | ACTUAL => {
            let page = s.current();
            if let Some(image) = &page.image {
                let d = page.dest(area);
                let old = (d.right - d.left) as f64 / image.w as f64;
                page.zoom = match id {
                    ACTUAL if page.zoom == Some(1.) => None,
                    ACTUAL => Some(1.),
                    _ => Some((old * if id == PLUS { 1.25 } else { 0.8 }).clamp(0.01, 128.)),
                };
                page.pan = (0, 0);
            }
        }
        ROTATE => s.current().rotate(),
        EDIT => s.editing = !s.editing,
        OCR => {
            s.job = None;
            s.editing = false;
            s.current().showing_translation = false;
        }
        TRANSLATE => {
            s.editing = false;
            let language = luma_core::ocr::translation_target(&s.page().original);
            if s.page()
                .translated
                .as_ref()
                .is_some_and(|(i, _)| *i == language)
            {
                s.current().showing_translation = true;
            } else {
                s.job = Some((
                    language,
                    translate_async(h, s.page().original.clone(), language, s.private.clone()),
                ));
            }
        }
        _ => {}
    });
    refresh(h, matches!(id, PREV | NEXT | OCR | TRANSLATE));
}
unsafe fn complete(h: HWND) {
    let result = STATE.with_borrow_mut(|s| {
        let (target, rx) = s.job.as_ref()?;
        let target = *target;
        let reply = match rx.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("翻译已中断。".to_owned()),
            Ok(result) => result,
        };
        s.job = None;
        Some(reply.map(|text| {
            let page = s.current();
            page.translated = Some((target, text));
            page.showing_translation = true;
        }))
    });
    if let Some(result) = result {
        refresh(h, result.is_ok());
        if let Err(e) = result {
            message(h, &e);
        }
    }
}

unsafe fn pointer(h: HWND, msg: u32, l: LPARAM) {
    if msg == WM_MOUSEMOVE && STATE.with_borrow(|s| s.drag.is_none()) {
        return;
    }
    let pt = POINT {
        x: l as i16 as i32,
        y: (l >> 16) as i16 as i32,
    };
    let (r, split, dpi) = layout(h);
    let area = image_area(r, split, dpi);
    let changed = STATE.with_borrow_mut(|s| {
        if s.job.is_some() {
            return false;
        }
        let dest = s.page().dest(area);
        let before = s.drag;
        if before.is_none()
            && (PtInRect(&area, pt) == 0 || PtInRect(&dest, pt) == 0 || msg != WM_LBUTTONDOWN)
        {
            return false;
        }
        s.drag = Some(pt);
        let editing = s.editing;
        let page = s.current();
        let Some(image) = &page.image else {
            return false;
        };
        if editing {
            let scale = image.w as f64 / (dest.right - dest.left) as f64;
            let x = (pt.x - dest.left) as f64 * scale;
            let y = (pt.y - dest.top) as f64 * scale;
            if before.is_none() {
                page.marks.push(Stroke {
                    mode: Mode::Pen,
                    width: (3. * scale * dpi as f64 / 96.).max(1.),
                    rgb: 0xff434c,
                    points: Vec::new(),
                });
            }
            if let Some(stroke) = page.marks.last_mut() {
                stroke.points.push(Point::new(
                    x.clamp(0., image.w as f64),
                    y.clamp(0., image.h as f64),
                ));
            }
        } else if let Some(start) = before {
            let x = ((dest.right - dest.left) - (area.right - area.left)).max(0) / 2;
            let y = ((dest.bottom - dest.top) - (area.bottom - area.top)).max(0) / 2;
            page.pan = (
                (page.pan.0 + pt.x - start.x).clamp(-x, x),
                (page.pan.1 + pt.y - start.y).clamp(-y, y),
            );
        }
        true
    });
    if changed {
        if msg == WM_LBUTTONDOWN {
            SetCapture(h);
            reset_copy(h);
        }
        InvalidateRect(h, &area, 0);
    }
}
unsafe extern "system" fn dialog(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            SendDlgItemMessageW(h, TEXT, EM_SETLIMITTEXT, 4 * 1024 * 1024, 0);
            toolbar::init(h);
        }
        WM_GETMINMAXINFO => {
            let dpi = GetDpiForWindow(h) as i32;
            (*(l as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                x: 512 * dpi / 96,
                y: 344 * dpi / 96,
            };
        }
        WM_SIZE if w != SIZE_MINIMIZED as usize => arrange(h),
        WM_ERASEBKGND => return 1,
        WM_NOTIFY if l != 0 => {
            let header = &*(l as *const NMHDR);
            if header.code == NM_CUSTOMDRAW && (PIN..=OCR).contains(&(header.idFrom as i32)) {
                let draw = &*(l as *const NMCUSTOMDRAW);
                if draw.dwDrawStage == CDDS_PREPAINT {
                    toolbar::draw_tool(h, draw);
                    SetWindowLongPtrW(h, 0, CDRF_SKIPDEFAULT as isize);
                    return 1;
                }
            }
            return 0;
        }
        WM_DRAWITEM if w == IDOK as usize => toolbar::draw_copy(&*(l as *const DRAWITEMSTRUCT)),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            paint(h, BeginPaint(h, &mut ps));
            EndPaint(h, &ps);
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT if l as HWND == GetDlgItem(h, TEXT) => {
            let dc = w as HDC;
            SetBkColor(dc, 0xffffff);
            SetTextColor(dc, crate::graphics::bgr(0x27364b));
            return GetStockObject(WHITE_BRUSH) as isize;
        }
        WM_LBUTTONDOWN | WM_MOUSEMOVE => pointer(h, msg, l),
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            STATE.with_borrow_mut(|s| s.drag = None);
            if GetCapture() == h {
                ReleaseCapture();
            }
        }
        WM_RBUTTONDOWN if STATE.with_borrow(|s| s.editing) => {
            STATE.with_borrow_mut(|s| {
                s.current().marks.pop();
            });
            reset_copy(h);
            InvalidateRect(h, null(), 0);
        }
        WM_MOUSEWHEEL => {
            let mut pt = POINT {
                x: l as i16 as i32,
                y: (l >> 16) as i16 as i32,
            };
            ScreenToClient(h, &mut pt);
            let (r, split, dpi) = layout(h);
            if PtInRect(&image_area(r, split, dpi), pt) == 0 {
                return 0;
            }
            command(h, if (w >> 16) as i16 > 0 { PLUS } else { MINUS });
        }
        WM_TIMER if w == SHIMMER => {
            if STATE.with_borrow(|s| s.job.is_some()) && IsIconic(h) == 0 {
                let dc = GetDC(h);
                draw_loading(dc);
                ReleaseDC(h, dc);
            }
        }
        WM_NULL => complete(h),
        WM_COMMAND if w as u16 as i32 == TEXT && w >> 16 == EN_CHANGE as usize => {
            update_scroll(l as HWND);
            reset_copy(h);
        }
        WM_COMMAND if w >> 16 == BN_CLICKED as usize => command(h, w as u16 as i32),
        WM_CLOSE => {
            DestroyWindow(h);
        }
        WM_NCDESTROY => {
            WINDOW.set(null_mut());
            STATE.set(Viewer::default());
            return 0;
        }
        _ => return 0,
    }
    1
}

#[cfg(test)]
#[test]
fn independent_result_preserves_text_and_only_previews_the_crop() {
    use crate::graphics::{bgr, fill, label, Font};
    use crate::host::tests::{render_children, write_preview};
    unsafe {
        let screen = rect(0, 0, 1920, 1080);
        let source = Surface::new(260, 96).unwrap();
        fill(source.dc, rect(0, 0, 260, 96), 0xff00ff);
        let area = rect(40, 24, 180, 48);
        fill(source.dc, area, 0xffffff);
        label(
            source.dc,
            &Font::new(18, 400),
            "待机私有内存",
            area,
            0x222222,
            DT_CENTER,
        );
        let preview = source.crop(luma_core::Rect::from_corners(
            luma_core::Point::new(40., 24.),
            luma_core::Point::new(220., 72.),
        ));
        drop(source);
        let _graphics = crate::graphics::GdiPlus::start().unwrap();
        let h = create(
            Page {
                image: preview,
                original: "待机私有内存\n    Q4_2026.xlsx".into(),
                ..Default::default()
            },
            screen,
        );
        refresh(h, true);
        assert!(!h.is_null() && GetWindow(h, GW_OWNER).is_null());
        assert!(GetDlgItem(h, IDCANCEL).is_null());
        let edit = GetDlgItem(h, TEXT);
        let button = GetDlgItem(h, IDOK);
        assert!(!edit.is_null() && !button.is_null());
        let initial = wide("待机私有内存\r\n    Q4_2026.xlsx");
        let mut loaded = vec![0; initial.len()];
        GetWindowTextW(edit, loaded.as_mut_ptr(), loaded.len() as i32);
        assert_eq!(loaded, initial);
        SetWindowTextW(edit, wide("待机私有内存").as_ptr());
        for (width, height) in [(960, 580), (540, 350)] {
            SetWindowPos(
                h,
                null_mut(),
                0,
                0,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let (r, split, _) = layout(h);
            assert!(split > 0 && split < r.right);
            let surface = Surface::new(r.right, r.bottom).unwrap();
            paint(h, surface.dc);
            let dest = STATE.with_borrow(|s| {
                s.page()
                    .dest(image_area(r, split, GetDpiForWindow(h) as i32))
            });
            assert_eq!(
                GetPixel(surface.dc, dest.left + 2, (dest.top + dest.bottom) / 2),
                bgr(0xffffff)
            );
            assert_eq!(GetPixel(surface.dc, 3, r.bottom / 2), bgr(BG));
            render_children(h, surface.dc);
            write_preview(&surface, &format!("ocr-review-{width}"));
        }
        assert_eq!(GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VSCROLL, 0);
        let value = wide(&"文字\r\n    Q4_2026.xlsx\r\n".repeat(150));
        SendMessageW(edit, EM_SETSEL, 0, -1);
        SendMessageW(edit, EM_REPLACESEL, 1, value.as_ptr() as LPARAM);
        assert_ne!(GetWindowLongW(edit, GWL_STYLE) as u32 & WS_VSCROLL, 0);
        let mut buf = vec![0; value.len()];
        GetWindowTextW(edit, buf.as_mut_ptr(), buf.len() as i32);
        assert_eq!(buf, value);
        command(h, ACTUAL);
        assert!(STATE.with_borrow(|s| s.page().zoom == Some(1.)));
        command(h, PLUS);
        assert_eq!(STATE.with_borrow(|s| s.page().zoom), Some(1.25));
        command(h, MINUS);
        assert_eq!(STATE.with_borrow(|s| s.page().zoom), Some(1.));
        command(h, EDIT);
        let (r, split, dpi) = layout(h);
        let area = image_area(r, split, dpi);
        let pos =
            (((area.left + area.right) / 2) | (((area.top + area.bottom) / 2) << 16)) as LPARAM;
        pointer(h, WM_LBUTTONDOWN, pos);
        pointer(h, WM_MOUSEMOVE, pos + 10);
        SendMessageW(h, WM_LBUTTONUP, 0, 0);
        assert_eq!(STATE.with_borrow(|s| s.page().marks[0].points.len()), 2);
        SendMessageW(h, WM_RBUTTONDOWN, 0, 0);
        assert!(STATE.with_borrow(|s| s.page().marks.is_empty()));
        command(h, EDIT);
        command(h, ROTATE);
        assert_eq!(
            STATE.with_borrow(|s| s.page().image.as_ref().unwrap().w),
            48
        );
        save_text(h);
        let (tx, rx) = mpsc::channel();
        STATE.with_borrow_mut(|s| s.job = Some((1, rx)));
        refresh(h, false);
        assert!(STATE.with_borrow(|s| s.loading.is_some()));
        tx.send(Ok("English".into())).unwrap();
        SendMessageW(h, WM_NULL, 0, 0);
        assert!(STATE.with_borrow(|s| s.loading.is_none()));
        command(h, OCR);
        command(h, TRANSLATE);
        assert_eq!(read_text(h), "English");
        assert!(STATE.with_borrow(|s| s.job.is_none()));
        command(h, OCR);
        STATE.with_borrow_mut(|s| {
            s.push(Page {
                original: "test".into(),
                translated: Some((0, "测试".into())),
                ..Default::default()
            })
        });
        refresh(h, true);
        command(h, TRANSLATE);
        assert_eq!(read_text(h), "测试");
        command(h, OCR);
        assert_eq!(read_text(h), "test");
        command(h, PREV);
        assert_eq!(read_text(h).lines().count(), 300);
        command(h, NEXT);
        assert_eq!(read_text(h), "test");
        let (tx, rx) = mpsc::channel();
        STATE.with_borrow_mut(|s| s.job = Some((0, rx)));
        refresh(h, false);
        command(h, IDCANCEL);
        assert!(tx.send(Ok("late".into())).is_err());
        let (tx, rx) = mpsc::channel();
        STATE.with_borrow_mut(|s| s.job = Some((0, rx)));
        refresh(h, false);
        tx.send(Ok("新译文".into())).unwrap();
        SendMessageW(h, WM_NULL, 0, 0);
        assert_eq!(read_text(h), "新译文");
        command(h, OCR);
        assert_eq!(read_text(h), "test");
        SetWindowTextW(edit, wide("changed").as_ptr());
        assert!(!hide_for_capture());
        restore_after_capture();
        assert_eq!(IsWindowVisible(h), 0);
        SetWindowPos(
            h,
            null_mut(),
            GetSystemMetrics(SM_XVIRTUALSCREEN) - 2000,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        command(h, PIN);
        assert!(hide_for_capture());
        assert_eq!(IsWindowVisible(h), 0);
        restore_after_capture();
        assert_ne!(IsWindowVisible(h), 0);
        assert_ne!(GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST, 0);
        assert!(STATE.with_borrow(|s| s.pinned && s.pages.len() == 2 && s.index == 1));
        assert_eq!(read_text(h), "changed");
        save_text(h);
        assert!(STATE.with_borrow(|s| s.page().translated.is_none()));
        SendMessageW(h, WM_CLOSE, 0, 0);
        assert!(STATE.with_borrow(|s| s.pages.is_empty()));
        assert_eq!(IsWindow(h), 0);
    }
}
