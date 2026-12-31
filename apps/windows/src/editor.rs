mod windows;
use crate::{graphics::*, settings::Colors};
use luma_core::{Mode, Point, Rect, Session, DRAW, MOVE};
use std::ptr::null;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{Controls::WM_MOUSELEAVE, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const COLORS: [u32; 6] = [0xff514c, 0xffcd31, 0x26d990, 0x3095ff, 0xffffff, 0x172032];
const WIDTHS: [f64; 4] = [1.5, 3., 6., 10.];
#[derive(PartialEq, Clone, Copy)]
enum Tool {
    Select,
    Pen,
    Rectangle,
    Color(u32),
    Divider,
    Width(usize),
    Undo,
    Redo,
    Reset,
    Cancel,
    Finish,
}
pub enum Decision {
    Keep,
    Close,
    Save,
}
type Button = (Tool, RECT, &'static str);
pub struct Editor {
    pub screen: RECT,
    pub shot: Surface,
    shaded: Surface,
    buf: Surface,
    pub model: Session,
    preview: Option<Rect>,
    hovered_width: Option<usize>,
    pen_cursor: Option<PenCursor>,
    colors: Colors,
    scale: f64,
    font: Font,
    hide: bool,
    drag: bool,
    drawing_pen: bool,
}

impl Editor {
    pub unsafe fn capture(colors: Colors) -> Option<Self> {
        let mut pt = POINT::default();
        GetCursorPos(&mut pt);
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut mi) == 0 {
            return None;
        }
        let screen = mi.rcMonitor;
        let mut dpi = 96;
        let mut y = 96;
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y);
        let scale = dpi.max(96) as f64 / 96.;
        let shot = Surface::freeze(screen)?;
        let windows = windows::capture(screen);
        let mut editor = Self::from_surface(screen, shot, scale, colors)?;
        editor.model.set_window_rects(windows);
        Some(editor)
    }
    unsafe fn from_surface(
        screen: RECT,
        shot: Surface,
        scale: f64,
        colors: Colors,
    ) -> Option<Self> {
        let buf = Surface::new(shot.w, shot.h)?;
        // Darken once per capture. Reuse this surface for every frame of the gesture.
        let shaded = Surface::new(shot.w, shot.h)?;
        if BitBlt(shaded.dc, 0, 0, shot.w, shot.h, shot.dc, 0, 0, SRCCOPY) == 0 {
            return None;
        }
        dim(shaded.dc, shot.w, shot.h);

        let mut model = Session::new(shot.w as f64, shot.h as f64, scale);
        model.rgb = colors.ink;
        let font = Font::new((13. * scale).round() as i32, 500);
        Some(Self {
            screen,
            shot,
            shaded,
            buf,
            model,
            preview: None,
            hovered_width: None,
            pen_cursor: None,
            colors,
            scale,
            font,
            hide: false,
            drag: false,
            drawing_pen: false,
        })
    }
    fn px(&self, x: i32) -> i32 {
        (x as f64 * self.scale).round() as i32
    }
    // Called after the overlay becomes visible and when resetting without a move.
    pub unsafe fn refresh_pointer(&mut self, hwnd: HWND) {
        let mut pt = POINT::default();
        let cursor = (GetCursorPos(&mut pt) != 0).then(|| {
            Point::new(
                (pt.x - self.screen.left) as f64,
                (pt.y - self.screen.top) as f64,
            )
        });
        self.hover(hwnd, cursor);
    }
    unsafe fn cursor_for(&mut self, p: Point, button: Option<Tool>) -> HCURSOR {
        if let Some(tool) = button {
            let id = if tool == Tool::Divider {
                IDC_ARROW
            } else {
                IDC_HAND
            };
            return LoadCursorW(std::ptr::null_mut(), id);
        }
        if self.model.mode == Mode::Pen && self.model.hit(p) == DRAW {
            let width = self.model.stroke_width_px();
            let rgb = self.model.rgb;
            if self
                .pen_cursor
                .as_ref()
                .is_none_or(|c| c.width != width || c.rgb != rgb)
            {
                self.pen_cursor = PenCursor::new(width, rgb, self.scale);
            }
            if let Some(c) = &self.pen_cursor {
                return c.handle;
            }
        }
        LoadCursorW(std::ptr::null_mut(), IDC_CROSS)
    }
    unsafe fn hover(&mut self, hwnd: HWND, cursor: Option<Point>) {
        if !self.drag {
            let button = cursor.and_then(|p| self.button_at(p));
            let hovered = match button {
                Some(Tool::Width(i)) => Some(i),
                _ => None,
            };
            if hovered != self.hovered_width {
                if self.hovered_width.is_none() {
                    self.track_leave(hwnd);
                }
                self.hovered_width = hovered;
                InvalidateRect(hwnd, null(), 0);
            }
            if let Some(p) = cursor {
                SetCursor(self.cursor_for(p, button));
            }
        }
        let next = cursor.and_then(|p| self.model.window_preview(p));
        if self.preview == next {
            return;
        }
        if self.preview.is_none() {
            self.track_leave(hwnd);
        }
        // Moving within the same candidate is allocation-free and never paints.
        // On transitions, restore only the previous cutout and reveal the next.
        let pad = self.px(1) + 1;
        for a in [self.preview, next].into_iter().flatten() {
            let dirty = rect(
                a.x as i32 - pad,
                a.y as i32 - pad,
                a.w as i32 + pad * 2,
                a.h as i32 + pad * 2,
            );
            InvalidateRect(hwnd, &dirty, 0);
        }
        self.preview = next;
    }
    unsafe fn track_leave(&self, hwnd: HWND) {
        TrackMouseEvent(&mut TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            ..Default::default()
        });
    }
    fn toolbar_y(&self) -> Option<i32> {
        let s = &self.model;
        let a = s.area;
        if !a.valid() || self.hide || (!s.idle() && s.mode == Mode::Select) {
            return None;
        }
        let h = self.px(32);
        let margin = self.px(12);
        let mut y = a.bottom() as i32 + margin;
        if y + h + margin > self.shot.h {
            y = a.y as i32 - h - margin;
        }
        if y < margin {
            y = (a.bottom() as i32 - h - margin).max(margin);
        }
        Some(y)
    }
    fn button_at(&self, p: Point) -> Option<Tool> {
        // Most mouse moves are over the canvas. Skip button layout outside the bar.
        let y = self.toolbar_y()?;
        if p.y < y as f64 || p.y >= (y + self.px(32)) as f64 {
            return None;
        }
        self.buttons()
            .into_iter()
            .find_map(|(t, r, _)| (p.x >= r.left as f64 && p.x < r.right as f64).then_some(t))
    }
    fn buttons(&self) -> Vec<Button> {
        let Some(y) = self.toolbar_y() else {
            return vec![];
        };
        let s = &self.model;
        let a = s.area;
        let mut items = vec![
            (Tool::Select, 50, "选区"),
            (Tool::Rectangle, 50, "矩形"),
            (Tool::Pen, 50, "画笔"),
        ];
        if s.mode != Mode::Select {
            for rgb in COLORS {
                items.push((Tool::Color(rgb), 24, ""));
            }
            if !COLORS.contains(&self.colors.ink) {
                items.push((Tool::Color(self.colors.ink), 24, ""));
            }
            items.push((Tool::Divider, 11, ""));
            items.extend((0..WIDTHS.len()).map(|i| (Tool::Width(i), 24, "")));
            items.push((Tool::Divider, 11, ""));
        }
        items.extend([
            (Tool::Undo, 46, "撤销"),
            (Tool::Redo, 46, "重做"),
            (Tool::Reset, 46, "重选"),
            (Tool::Cancel, 46, "取消"),
            (Tool::Finish, 57, "完成"),
        ]);
        let margin = self.px(12);
        let width: i32 = items.iter().map(|(_, w, _)| self.px(*w)).sum();
        // On narrow displays reduce text padding to keep the dots easy to click.
        let excess = (width + 2 * margin - self.shot.w).max(0);
        let labels = items.iter().filter(|(_, _, text)| !text.is_empty()).count() as i32;
        let trim = ((excess + labels - 1) / labels).min(self.px(12));
        let width = width - trim * labels;
        let h = self.px(32);
        let mut x = (a.right() as i32 - width)
            .min(self.shot.w - width - margin)
            .max(margin);
        items
            .into_iter()
            .map(|(tool, w, t)| {
                let padding = if t.is_empty() { 0 } else { trim };
                let r = rect(x, y, self.px(w) - padding, h);
                x = r.right;
                (tool, r, t)
            })
            .collect()
    }
    fn tool(&mut self, t: Tool) -> Decision {
        let s = &mut self.model;
        if t == Tool::Cancel {
            return Decision::Close;
        }
        if self.drag {
            return Decision::Keep;
        }
        match t {
            Tool::Select => s.mode = Mode::Select,
            Tool::Pen if s.area.valid() => s.mode = Mode::Pen,
            Tool::Rectangle if s.area.valid() => s.mode = Mode::Rectangle,
            Tool::Color(rgb) => s.rgb = rgb,
            Tool::Width(i) => s.width = WIDTHS[i],
            Tool::Undo => s.undo(),
            Tool::Redo => s.redo(),
            Tool::Reset => {
                s.clear();
                self.hide = false;
            }
            Tool::Finish if s.area.valid() => return Decision::Save,
            _ => {}
        }
        Decision::Keep
    }
    pub unsafe fn paint(&self, output: HDC, dirty: RECT) {
        let s = &self.model;
        let a = self.preview.unwrap_or(s.area);
        let dc = self.buf.dc;
        let w = self.buf.w;
        let saved = SaveDC(dc);
        let (x0, y0, dw, dh) = (
            dirty.left,
            dirty.top,
            dirty.right - dirty.left,
            dirty.bottom - dirty.top,
        );
        IntersectClipRect(dc, x0, y0, dirty.right, dirty.bottom);
        BitBlt(dc, x0, y0, dw, dh, self.shaded.dc, x0, y0, SRCCOPY);
        if a.valid() {
            let border = self.colors.border;
            let luminance =
                299 * (border >> 16) + 587 * ((border >> 8) & 255) + 114 * (border & 255);
            let edge = if luminance >= 140_000 {
                0x333337
            } else {
                0xf3f3f3
            };
            let (x, y, r, b) = (a.x as i32, a.y as i32, a.right() as i32, a.bottom() as i32);
            let id = SaveDC(dc);
            IntersectClipRect(dc, x, y, r, b);
            BitBlt(dc, x0, y0, dw, dh, self.shot.dc, x0, y0, SRCCOPY);
            let offset = s.preview_offset();
            draw_ink(dc, &s.strokes, -offset.x as f32, -offset.y as f32);
            RestoreDC(dc, id);
            let line = self.px(1).max(1);
            let outline = |extra: i32, color: u32| {
                let t = line + extra * 2;
                let d = line / 2 + extra;
                let (left, top, right, bottom) = (
                    x - d,
                    y - d,
                    r - line - extra + line / 2,
                    b - line - extra + line / 2,
                );
                for region in [
                    rect(left, top, right - left + t, t),
                    rect(left, bottom, right - left + t, t),
                    rect(left, top, t, bottom - top + t),
                    rect(right, top, t, bottom - top + t),
                ] {
                    fill(dc, region, color);
                }
            };
            outline(1, edge);
            outline(0, border);
            if s.area.valid() && s.idle() {
                for x1 in [x, (x + r) / 2, r] {
                    for y1 in [y, (y + b) / 2, b] {
                        if x1 == (x + r) / 2 && y1 == (y + b) / 2 {
                            continue;
                        }
                        let radius = self.px(3) + 1;
                        rounded(
                            dc,
                            rect(x1 - radius, y1 - radius, 2 * radius, 2 * radius),
                            edge,
                            radius,
                        );
                        rounded(
                            dc,
                            rect(
                                x1 - radius + 1,
                                y1 - radius + 1,
                                2 * radius - 2,
                                2 * radius - 2,
                            ),
                            border,
                            radius,
                        );
                    }
                }
            }
            if s.area.valid() && !self.hide && (s.idle() || s.mode == Mode::Select) {
                let l = x.min(w - self.px(145)).max(0);
                let top = if y > self.px(40) {
                    y - self.px(37)
                } else {
                    y + self.px(9)
                };
                let badge = rect(l, top, self.px(139), self.px(27));
                rounded(dc, badge, 0x121622, self.px(6));
                label(
                    dc,
                    &self.font,
                    &format!("{} × {} px", r - x, b - y),
                    badge,
                    0xffffff,
                    DT_CENTER,
                );
            }
        }
        let tools = self.buttons();
        if let (Some(first), Some(last)) = (tools.first(), tools.last()) {
            let pad = self.px(5);
            let bar = RECT {
                left: first.1.left - pad,
                top: first.1.top - pad,
                right: last.1.right + pad,
                bottom: last.1.bottom + pad,
            };
            rounded(dc, bar, 0x161922, self.px(11));
            for (t, mut r, text) in tools {
                r.left += self.px(1);
                r.right -= self.px(1);
                let mid = (r.left + r.right) / 2;
                let cy = (r.top + r.bottom) / 2;
                if t == Tool::Divider {
                    fill(
                        dc,
                        rect(mid, cy - self.px(9), self.px(1), self.px(18)),
                        0x454852,
                    );
                    continue;
                }
                if let Tool::Width(i) = t {
                    let hovered = self.hovered_width == Some(i);
                    let selected = s.width == WIDTHS[i];
                    if selected || hovered {
                        r.top += self.px(3);
                        r.bottom -= self.px(3);
                        rounded(
                            dc,
                            r,
                            if selected { 0x465163 } else { 0x2c3240 },
                            self.px(6),
                        );
                    }
                    let q = self.px([2, 3, 5, 7][i]);
                    rounded(dc, rect(mid - q, cy - q, q * 2, q * 2), 0xf5f6fb, q);
                    if hovered {
                        let pixels = (WIDTHS[i] * self.scale * 1000.).round() / 1000.;
                        let top = if bar.top >= self.px(36) {
                            bar.top - self.px(33)
                        } else {
                            bar.bottom + self.px(6)
                        };
                        let tip = rect(mid - self.px(40), top, self.px(80), self.px(27));
                        rounded(dc, tip, 0x161922, self.px(6));
                        label(
                            dc,
                            &self.font,
                            &format!("{pixels} px"),
                            tip,
                            0xffffff,
                            DT_CENTER,
                        );
                    }
                    continue;
                }
                if let Tool::Color(rgb) = t {
                    if rgb == s.rgb {
                        let q = self.px(10);
                        rounded(dc, rect(mid - q, cy - q, q * 2, q * 2), 0xf5f6fb, q);
                        rounded(
                            dc,
                            rect(mid - q + 2, cy - q + 2, q * 2 - 4, q * 2 - 4),
                            0x151722,
                            q,
                        );
                    }
                    let mut q = self.px(7);
                    if rgb & 0xc0c0c0 == 0 {
                        rounded(dc, rect(mid - q, cy - q, q * 2, q * 2), 0x646977, q);
                        q -= self.px(1);
                    }
                    rounded(dc, rect(mid - q, cy - q, q * 2, q * 2), rgb, q);
                    continue;
                }
                if t == Tool::Finish {
                    rounded(dc, r, 0x226fef, self.px(7));
                }
                if (t == Tool::Pen && s.mode == Mode::Pen)
                    || (t == Tool::Rectangle && s.mode == Mode::Rectangle)
                    || (t == Tool::Select && s.mode == Mode::Select)
                {
                    rounded(dc, r, 0x364152, self.px(7));
                }
                let muted =
                    (t == Tool::Undo && s.strokes.is_empty()) || (t == Tool::Redo && !s.can_redo());
                label(
                    dc,
                    &self.font,
                    text,
                    r,
                    if muted { 0x757b89 } else { 0xffffff },
                    DT_CENTER,
                );
            }
        }
        RestoreDC(dc, saved);
        BitBlt(output, x0, y0, dw, dh, dc, x0, y0, SRCCOPY);
    }
    pub unsafe fn event(&mut self, hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> Decision {
        let p = Point::new(l as i16 as f64, (l >> 16) as i16 as f64);
        let mut result = Decision::Keep;
        match msg {
            WM_RBUTTONDOWN | WM_CLOSE | WM_DISPLAYCHANGE | WM_CANCELMODE => return Decision::Close,
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                if let Some(t) = self.button_at(p) {
                    result = self.tool(t);
                } else if msg == WM_LBUTTONDBLCLK
                    && (self.model.hit(p) == MOVE
                        || (self.model.hit(p) == DRAW && self.model.mode == Mode::Rectangle))
                {
                    return Decision::Save;
                } else {
                    self.drag = true;
                    self.hovered_width = None;
                    self.drawing_pen = self.model.mode == Mode::Pen && self.model.hit(p) == DRAW;
                    SetCapture(hwnd);
                    self.model.down(p);
                    if !self.model.area.valid() {
                        self.hover(hwnd, Some(p));
                        return Decision::Keep;
                    }
                }
            }
            WM_MOUSELEAVE => {
                if !self.drag {
                    self.hover(hwnd, None);
                }
                return Decision::Keep;
            }
            WM_MOUSEMOVE if !self.drag => {
                self.hover(hwnd, Some(p));
                return Decision::Keep;
            }
            WM_MOUSEMOVE if self.drag => {
                // A spline can change its previous segment as a new point arrives.
                // Restrict redraws to the tail of the active stroke during long pen drags.
                if self.drawing_pen && !self.model.idle() {
                    let mut bounds = rect(p.x as i32, p.y as i32, 1, 1);
                    if let Some(stroke) = self.model.strokes.last() {
                        for q in stroke.points.iter().rev().take(4) {
                            bounds.left = bounds.left.min(q.x as i32);
                            bounds.top = bounds.top.min(q.y as i32);
                            bounds.right = bounds.right.max(q.x as i32 + 1);
                            bounds.bottom = bounds.bottom.max(q.y as i32 + 1);
                        }
                        let pad = (stroke.width as i32 + 4)
                            + ((bounds.right - bounds.left).max(bounds.bottom - bounds.top)) / 3;
                        bounds.left -= pad;
                        bounds.top -= pad;
                        bounds.right += pad;
                        bounds.bottom += pad;
                    }
                    self.model.drag(p);
                    InvalidateRect(hwnd, &bounds, 0);
                    return Decision::Keep;
                }
                self.model.drag(p);
                if self.preview.is_some() && self.model.window_preview(p).is_some() {
                    return Decision::Keep;
                }
                self.preview = None;
            }
            WM_LBUTTONUP if self.drag => {
                self.drag = false;
                self.model.up(p);
                ReleaseCapture();
            }
            WM_CAPTURECHANGED if self.drag => return Decision::Close,
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                let shift = GetKeyState(VK_SHIFT as i32) < 0;
                match w as u16 {
                    VK_ESCAPE => return Decision::Close,
                    VK_RETURN => result = self.tool(Tool::Finish),
                    VK_C if ctrl => result = self.tool(Tool::Finish),
                    VK_Z if ctrl && shift => self.model.redo(),
                    VK_Z if ctrl => self.model.undo(),
                    VK_Y if ctrl => self.model.redo(),
                    VK_A if ctrl => self.model.all(),
                    VK_B => result = self.tool(Tool::Pen),
                    VK_V => result = self.tool(Tool::Select),
                    VK_R => result = self.tool(Tool::Rectangle),
                    VK_OEM_4 | VK_OEM_6
                        if !ctrl
                            && !shift
                            && msg == WM_KEYDOWN
                            && self.model.area.valid()
                            && self.model.mode != Mode::Select =>
                    {
                        let i = WIDTHS
                            .iter()
                            .position(|v| *v == self.model.width)
                            .unwrap_or(1);
                        let delta = if w as u16 == VK_OEM_4 { -1 } else { 1 };
                        result = self.tool(Tool::Width(
                            i.saturating_add_signed(delta).min(WIDTHS.len() - 1),
                        ));
                    }
                    VK_N => result = self.tool(Tool::Reset),
                    VK_TAB if self.model.area.valid() => self.hide = !self.hide,
                    _ => return Decision::Keep,
                }
            }
            _ => return Decision::Keep,
        }
        if self.model.area.valid() {
            self.preview = None;
        }
        if !self.drag {
            if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN) {
                self.refresh_pointer(hwnd);
            } else {
                self.hover(hwnd, Some(p));
            }
        }
        InvalidateRect(hwnd, null(), 0);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn hidden_window() -> HWND {
        let hwnd = CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            null(),
            WS_POPUP,
            0,
            0,
            1024,
            640,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            null(),
        );
        assert!(!hwnd.is_null());
        hwnd
    }

    #[test]
    fn width_buttons_shortcuts_and_pen_cursor_follow_display_scale() {
        unsafe {
            let _graphics = GdiPlus::start().unwrap();
            let screen = rect(0, 0, 1024, 640);
            let shot = Surface::new(1024, 640).unwrap();
            let output = Surface::new(1024, 640).unwrap();
            fill(shot.dc, screen, 0xf5f7fb);
            let mut e = Editor::from_surface(screen, shot, 1.25, Colors::default()).unwrap();
            let hwnd = hidden_window();
            e.model.all();
            assert_eq!(e.model.width, 3.);
            let widths: Vec<_> = e
                .buttons()
                .into_iter()
                .filter(|(t, _, _)| matches!(t, Tool::Width(_)))
                .collect();
            assert_eq!(widths.len(), 4);
            for i in [3, 1, 2, 0] {
                let (_, r, label) = widths[i];
                assert!(label.is_empty());
                let x = (r.left + r.right) / 2;
                let y = (r.top + r.bottom) / 2;
                let xy = (x | y << 16) as isize;
                e.event(hwnd, WM_MOUSEMOVE, 0, xy);
                assert_eq!(e.hovered_width, Some(i));
                e.event(hwnd, WM_LBUTTONDOWN, 0, xy);
                assert_eq!(e.model.width, WIDTHS[i]);
                assert_eq!(e.model.mode, Mode::Rectangle);
                assert!(e.model.strokes.is_empty());
                e.paint(output.dc, screen);
                assert_eq!(GetPixel(output.dc, x, y), bgr(0xf5f6fb));
                assert_eq!(GetPixel(output.dc, x, y + e.px(9)), bgr(0x465163));
            }
            e.event(hwnd, WM_MOUSELEAVE, 0, 0);
            assert_eq!(e.hovered_width, None);
            e.event(hwnd, WM_KEYDOWN, VK_OEM_4 as usize, 0);
            assert_eq!(e.model.width, 1.5);
            e.event(hwnd, WM_KEYDOWN, VK_B as usize, 0);
            for width in [3., 6., 10., 10.] {
                e.event(hwnd, WM_KEYDOWN, VK_OEM_6 as usize, 0);
                e.event(hwnd, WM_MOUSEMOVE, 0, 300 | 200 << 16);
                assert_eq!(e.model.width, width);
                let cursor = e.pen_cursor.as_ref().unwrap();
                assert_eq!(cursor.width, width * 1.25);
                assert_eq!(cursor.handle, GetCursor());
                assert_eq!(cursor.rgb, e.model.rgb);
            }
            e.event(hwnd, WM_LBUTTONDOWN, 0, 300 | 200 << 16);
            e.event(hwnd, WM_KEYDOWN, VK_OEM_4 as usize, 0);
            e.event(hwnd, WM_LBUTTONUP, 0, 600 | 200 << 16);
            assert_eq!(e.model.width, 10.);
            e.event(hwnd, WM_KEYDOWN, VK_OEM_4 as usize, 0);
            assert_eq!(e.model.width, 6.);
            assert_eq!(e.model.strokes[0].width, 12.5);
            e.event(hwnd, WM_KEYDOWN, VK_V as usize, 0);
            e.event(hwnd, WM_KEYDOWN, VK_OEM_4 as usize, 0);
            assert_eq!(e.model.width, 6.);
            assert!(e
                .buttons()
                .iter()
                .all(|(t, _, _)| !matches!(t, Tool::Width(_))));
            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn width_picker_fits_a_narrow_screen_with_custom_ink() {
        unsafe {
            let _graphics = GdiPlus::start().unwrap();
            let screen = rect(0, 0, 960, 720);
            let shot = Surface::new(960, 720).unwrap();
            let colors = Colors {
                ink: 0x789abc,
                ..Default::default()
            };
            let mut e = Editor::from_surface(screen, shot, 1.5, colors).unwrap();
            e.model.all();
            let buttons = e.buttons();
            let (tool, r, _) = buttons.last().unwrap();
            assert!(*tool == Tool::Finish);
            assert!(r.right + e.px(5) <= screen.right);
            assert!(buttons.iter().any(|(t, _, _)| *t == Tool::Color(0x789abc)));
            for (tool, r, _) in buttons {
                let center = Point::new(
                    ((r.left + r.right) / 2) as f64,
                    ((r.top + r.bottom) / 2) as f64,
                );
                assert!(e.button_at(center) == Some(tool));
            }
        }
    }

    #[test]
    fn window_hover_click_and_manual_drag_on_a_frozen_surface() {
        unsafe {
            let _graphics = GdiPlus::start().unwrap();
            let screen = rect(0, 0, 1024, 640);
            let shot = Surface::new(1024, 640).unwrap();
            let output = Surface::new(1024, 640).unwrap();
            fill(shot.dc, screen, 0xffffff);
            let mut e = Editor::from_surface(screen, shot, 1.25, Colors::default()).unwrap();
            let p = Point::new;
            let front = Rect::from_corners(p(40., 60.), p(400., 380.));
            let back = Rect::from_corners(p(200., 20.), p(990., 590.));
            e.model.set_window_rects(vec![front, back]);
            // Hidden window for capture/paint messages, no desktop screenshot.
            let hwnd = hidden_window();
            let xy = |x: isize, y: isize| x | (y << 16);
            e.event(hwnd, WM_MOUSEMOVE, 0, xy(300, 300));
            assert_eq!(e.preview, Some(front));
            assert!(!e.model.area.valid() && e.buttons().is_empty());
            assert!(matches!(e.tool(Tool::Finish), Decision::Keep));
            e.paint(output.dc, screen);
            assert_eq!(GetPixel(output.dc, 150, 300), bgr(0xffffff));
            assert_ne!(GetPixel(output.dc, 800, 300), bgr(0xffffff));
            ValidateRect(hwnd, null());
            for x in 50..390 {
                e.event(hwnd, WM_MOUSEMOVE, 0, xy(x, 300));
            }
            assert_eq!(GetUpdateRect(hwnd, std::ptr::null_mut(), 0), 0);
            e.event(hwnd, WM_MOUSEMOVE, 0, xy(800, 300));
            assert_eq!(e.preview, Some(back));
            e.paint(output.dc, screen);
            assert_ne!(GetPixel(output.dc, 150, 300), bgr(0xffffff));
            assert_eq!(GetPixel(output.dc, 800, 300), bgr(0xffffff));
            e.event(hwnd, WM_MOUSELEAVE, 0, 0);
            assert!(e.preview.is_none());
            e.event(hwnd, WM_LBUTTONDOWN, 0, xy(399, 300));
            e.event(hwnd, WM_MOUSEMOVE, 0, xy(401, 300));
            assert_eq!(e.preview, Some(front));
            e.event(hwnd, WM_LBUTTONUP, 0, xy(401, 300));
            assert_eq!(e.model.area, front);
            assert!(e.preview.is_none() && !e.buttons().is_empty());
            assert_eq!(e.model.mode, Mode::Rectangle);
            let (rgb, w, h) = e.shot.export(e.model.area, &e.model.strokes).unwrap();
            assert_eq!((w, h), (360, 320));
            assert!(rgb.iter().all(|&v| v == 255));
            e.event(hwnd, WM_KEYDOWN, VK_N as usize, 0);
            e.event(hwnd, WM_LBUTTONDOWN, 0, xy(800, 300));
            e.event(hwnd, WM_MOUSEMOVE, 0, xy(340, 200));
            assert!(e.preview.is_none());
            e.event(hwnd, WM_LBUTTONUP, 0, xy(300, 100));
            assert_eq!(
                e.model.area,
                Rect::from_corners(p(300., 100.), p(800., 300.))
            );
            assert!(matches!(e.tool(Tool::Finish), Decision::Save));
            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn moved_preview_matches_cropped_ink_without_a_screen_capture() {
        unsafe {
            let _graphics = GdiPlus::start().unwrap();
            let screen = rect(0, 0, 320, 200);
            let shot = Surface::new(320, 200).unwrap();
            let preview = Surface::new(320, 200).unwrap();
            fill(shot.dc, screen, 0xffffff);
            let mut editor = Editor::from_surface(screen, shot, 1.25, Colors::default()).unwrap();
            editor.hide = true;
            let s = &mut editor.model;
            let p = Point::new;
            s.down(p(20., 10.));
            s.up(p(170., 130.));
            s.width = 6.;
            s.rgb = 0x19ae70;
            s.down(p(55., 52.));
            s.up(p(120., 104.));
            s.mode = Mode::Pen;
            s.rgb = 0xee2244;
            s.down(p(82., 82.));
            s.drag(p(100., 82.));
            s.up(p(118., 82.));
            s.mode = Mode::Select;
            s.down(p(90., 70.));
            s.drag(p(150., 110.));
            editor.paint(preview.dc, screen);
            assert_eq!(GetPixel(preview.dc, 100, 82), bgr(0xffffff));
            assert_eq!(GetPixel(preview.dc, 160, 122), bgr(0xee2244));
            assert_eq!(GetPixel(preview.dc, 115, 108), bgr(0x19ae70));
            // Mouse-up can be later than the last delivered move.
            editor.model.up(p(154., 114.));
            editor.paint(preview.dc, screen);
            let s = &editor.model;
            let (pixels, w, h) = editor.shot.export(s.area, &s.strokes).unwrap();
            assert_eq!((w, h), (150, 120));
            for (x, y, rgb) in [(80, 72, 0xee2244), (35, 58, 0x19ae70), (20, 30, 0xffffff)] {
                let i = ((y * w + x) * 3) as usize;
                assert_eq!(&pixels[i..i + 3], &u32::to_be_bytes(rgb)[1..]);
                assert_eq!(
                    GetPixel(
                        preview.dc,
                        s.area.x as i32 + x as i32,
                        s.area.y as i32 + y as i32
                    ),
                    bgr(rgb)
                );
            }
        }
    }
}
