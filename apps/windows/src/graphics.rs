//! Native, top-down BGRA surfaces. The screen is sampled once, before the overlay opens.
use crate::windows_io::wide;
use luma_core::{Rect as Area, Stroke};
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Gdi::*, GdiPlus as gp},
    UI::WindowsAndMessaging::*,
};

pub struct GdiPlus(usize);
impl GdiPlus {
    pub unsafe fn start() -> Option<Self> {
        let mut token = 0;
        let input = gp::GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        (gp::GdiplusStartup(&mut token, &input, null_mut()) == 0).then(|| Self(token))
    }
}
impl Drop for GdiPlus {
    fn drop(&mut self) {
        unsafe { gp::GdiplusShutdown(self.0) }
    }
}

pub fn rect(left: i32, top: i32, width: i32, height: i32) -> RECT {
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}
pub fn bgr(rgb: u32) -> u32 {
    (rgb & 0xff00) | (rgb & 255) << 16 | (rgb >> 16) & 255
}

pub struct Surface {
    pub dc: HDC,
    pub w: i32,
    pub h: i32,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
}
impl Surface {
    pub unsafe fn new(w: i32, h: i32) -> Option<Self> {
        if w < 1 || h < 1 || w as u64 * h as u64 > 200_000_000 {
            return None;
        }
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp);
        if old.is_null() {
            DeleteObject(bmp);
            DeleteDC(dc);
            return None;
        }
        Some(Self {
            dc,
            w,
            h,
            bmp,
            old,
            bits: bits.cast(),
        })
    }
    /// Populate an unshared, newly allocated top-down DIB before GDI uses it.
    pub(super) unsafe fn raster(w: i32, h: i32, pixel: impl Fn(f32, f32) -> u32) -> Option<Self> {
        let bitmap = Self::new(w, h)?;
        let data =
            std::slice::from_raw_parts_mut(bitmap.bits.cast::<u32>(), w as usize * h as usize);
        for (y, row) in data.chunks_exact_mut(w as usize).enumerate() {
            for (x, value) in row.iter_mut().enumerate() {
                *value = pixel(x as f32 + 0.5, y as f32 + 0.5);
            }
        }
        Some(bitmap)
    }
    pub unsafe fn freeze(bounds: RECT) -> Option<Self> {
        let s = Self::new(bounds.right - bounds.left, bounds.bottom - bounds.top)?;
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return None;
        }
        let ok = BitBlt(
            s.dc,
            0,
            0,
            s.w,
            s.h,
            screen,
            bounds.left,
            bounds.top,
            SRCCOPY | CAPTUREBLT,
        );
        ReleaseDC(null_mut(), screen);
        (ok != 0).then_some(s)
    }
    pub unsafe fn crop(&self, a: Area) -> Option<Self> {
        let dst = Self::new(a.w as i32, a.h as i32)?;
        (BitBlt(
            dst.dc, 0, 0, dst.w, dst.h, self.dc, a.x as i32, a.y as i32, SRCCOPY,
        ) != 0)
            .then_some(dst)
    }
    pub unsafe fn export(&self, a: Area, marks: &[Stroke]) -> Option<(Vec<u8>, u32, u32)> {
        self.crop(a)?.export_crop(a, marks)
    }
    pub unsafe fn export_crop(self, a: Area, marks: &[Stroke]) -> Option<(Vec<u8>, u32, u32)> {
        let dst = self;
        if !marks.is_empty() && !draw_ink(dst.dc, marks, a.x as f32, a.y as f32) {
            return None;
        }
        GdiFlush();
        let pixels = std::slice::from_raw_parts(dst.bits, dst.w as usize * dst.h as usize * 4);
        let mut rgb = Vec::with_capacity(pixels.len() / 4 * 3);
        for p in pixels.chunks_exact(4) {
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        Some((rgb, dst.w as u32, dst.h as u32))
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

// The native cursor follows the pen without repainting the captured surface.
pub struct PenCursor {
    pub handle: HCURSOR,
    pub width: f64,
    pub rgb: u32,
}
impl PenCursor {
    pub unsafe fn new(width: f64, rgb: u32, scale: f64) -> Option<Self> {
        let center = (12. * scale).round() as i32;
        let size = center * 2 + 1;
        let bitmap = Surface::raster(size, size, |x, y| {
            let x = (x - center as f32 - 0.5).abs();
            let y = (y - center as f32 - 0.5).abs();
            let d = x.hypot(y) - width as f32 / 2.;
            let unit = scale as f32;
            // Four short ticks keep the finest pen visible on busy backgrounds.
            let tick = (x.min(y) - unit * 0.5)
                .max(8. * unit - x.max(y))
                .max(x.max(y) - 11. * unit);
            let coverage = |distance: f32| (0.5 - distance).clamp(0., 1.);
            let ink = coverage(d);
            let white = coverage((d - unit).min(tick)) - ink;
            let alpha = coverage((d - 2. * unit).min(tick - unit));
            let channel = |shift: u32| {
                let value = ((rgb >> shift) & 255) as f32 * ink + 255. * white;
                (value.round() as u32) << shift
            };
            ((alpha * 255.).round() as u32) << 24 | channel(16) | channel(8) | channel(0)
        })?;
        let mask = CreateBitmap(size, size, 1, 1, std::ptr::null());
        if mask.is_null() {
            return None;
        }
        SelectObject(bitmap.dc, bitmap.old);
        let handle = CreateIconIndirect(&ICONINFO {
            fIcon: 0,
            xHotspot: center as u32,
            yHotspot: center as u32,
            hbmMask: mask,
            hbmColor: bitmap.bmp,
        });
        DeleteObject(mask);
        (!handle.is_null()).then(|| Self { handle, width, rgb })
    }
}
impl Drop for PenCursor {
    fn drop(&mut self) {
        unsafe {
            if GetCursor() == self.handle {
                SetCursor(LoadCursorW(null_mut(), IDC_CROSS));
            }
            DestroyIcon(self.handle);
        }
    }
}

pub struct Font(pub HFONT, pub i32, pub i32);
impl Font {
    pub unsafe fn measure(&self, dc: HDC, text: &str) -> SIZE {
        let old = SelectObject(dc, self.0);
        let mut size = SIZE::default();
        let chars = wide(text);
        GetTextExtentPoint32W(dc, chars.as_ptr(), (chars.len() - 1) as i32, &mut size);
        SelectObject(dc, old);
        size
    }
    pub unsafe fn new(px: i32, weight: i32) -> Self {
        Self(
            CreateFontW(
                -px,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                wide("Microsoft YaHei UI").as_ptr(),
            ),
            px,
            weight,
        )
    }
}
impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0);
        }
    }
}
pub unsafe fn label(dc: HDC, font: &Font, text: &str, mut r: RECT, color: u32, align: u32) {
    let old = SelectObject(dc, font.0);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, bgr(color));
    DrawTextW(
        dc,
        wide(text).as_ptr(),
        -1,
        &mut r,
        align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
    SelectObject(dc, old);
}
pub unsafe fn fill(dc: HDC, r: RECT, color: u32) {
    let previous = SetDCBrushColor(dc, bgr(color));
    FillRect(dc, &r, GetStockObject(DC_BRUSH));
    SetDCBrushColor(dc, previous);
}
// The editor overlays an existing capture, so an opaque D2D frame would
// erase the image below the toolbar. Use the existing GDI+ context API.
unsafe fn smooth_round(dc: HDC, r: RECT, rgb: u32, radius: i32) -> bool {
    let diameter = (radius * 2).min(r.right - r.left).min(r.bottom - r.top);
    let mut g = null_mut();
    let mut path = null_mut();
    let mut brush = null_mut();
    if diameter <= 0 || gp::GdipCreateFromHDC(dc, &mut g) != 0 {
        return false;
    }
    let d = diameter as f32;
    let ok = gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias) == 0
        && gp::GdipSetPixelOffsetMode(g, gp::PixelOffsetModeHalf) == 0
        && gp::GdipCreateSolidFill(0xff000000 | rgb, &mut brush) == 0
        && gp::GdipCreatePath(gp::FillModeWinding, &mut path) == 0
        && [
            (r.left, r.top, 180.),
            (r.right - diameter, r.top, 270.),
            (r.right - diameter, r.bottom - diameter, 0.),
            (r.left, r.bottom - diameter, 90.),
        ]
        .into_iter()
        .all(|(x, y, start)| gp::GdipAddPathArc(path, x as f32, y as f32, d, d, start, 90.) == 0)
        && gp::GdipClosePathFigure(path) == 0
        && gp::GdipFillPath(g, brush.cast(), path) == 0;
    if !path.is_null() {
        gp::GdipDeletePath(path);
    }
    if !brush.is_null() {
        gp::GdipDeleteBrush(brush.cast());
    }
    gp::GdipDeleteGraphics(g);
    ok
}
pub unsafe fn rounded(dc: HDC, r: RECT, color: u32, radius: i32) {
    if smooth_round(dc, r, color, radius) {
        return;
    }
    let old = SelectObject(dc, GetStockObject(DC_BRUSH));
    let previous = SetDCBrushColor(dc, bgr(color));
    let prior = SelectObject(dc, GetStockObject(NULL_PEN));
    RoundRect(
        dc,
        r.left,
        r.top,
        r.right + 1,
        r.bottom + 1,
        radius * 2,
        radius * 2,
    );
    SelectObject(dc, prior);
    SetDCBrushColor(dc, previous);
    SelectObject(dc, old);
}
// Draw small indicators independent of the glyphs available in the UI font.
pub unsafe fn indicator(dc: HDC, points: [(i32, i32); 3], width: i32, color: u32) {
    let points = points.map(|(x, y)| POINT { x, y });
    let pen = CreatePen(PS_SOLID, width, bgr(color));
    let prior = SelectObject(dc, pen);
    Polyline(dc, points.as_ptr(), points.len() as i32);
    SelectObject(dc, prior);
    DeleteObject(pen);
}

pub unsafe fn chevron(dc: HDC, x: i32, y: i32, radius: i32, color: u32) {
    let top = y - radius / 2;
    indicator(
        dc,
        [(x - radius, top), (x, top + radius), (x + radius, top)],
        (radius + 1) / 2,
        color,
    );
}

pub unsafe fn draw_ink(dc: HDC, marks: &[Stroke], dx: f32, dy: f32) -> bool {
    if marks.is_empty() {
        return true;
    }
    let mut g = null_mut();
    if gp::GdipCreateFromHDC(dc, &mut g) != 0 {
        return false;
    }
    gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
    let mut ok = true;
    let mut pts = Vec::new();
    for s in marks {
        let mut pen = null_mut();
        if gp::GdipCreatePen1(s.rgb | 0xff000000, s.width as f32, gp::UnitPixel, &mut pen) != 0 {
            ok = false;
            break;
        }
        gp::GdipSetPenStartCap(pen, gp::LineCapRound);
        gp::GdipSetPenEndCap(pen, gp::LineCapRound);
        gp::GdipSetPenLineJoin(pen, gp::LineJoinRound);
        pts.clear();
        pts.extend(s.points.iter().map(|p| gp::PointF {
            X: p.x as f32 - dx,
            Y: p.y as f32 - dy,
        }));
        let status = match pts.len() {
            0 => 0,
            1 => gp::GdipDrawLine(g, pen, pts[0].X, pts[0].Y, pts[0].X + 0.1, pts[0].Y),
            2 if s.mode == luma_core::Mode::Rectangle => gp::GdipDrawRectangle(
                g,
                pen,
                pts[0].X.min(pts[1].X),
                pts[0].Y.min(pts[1].Y),
                (pts[0].X - pts[1].X).abs(),
                (pts[0].Y - pts[1].Y).abs(),
            ),
            2 => gp::GdipDrawLines(g, pen, pts.as_ptr(), 2),
            _ => gp::GdipDrawCurve2(g, pen, pts.as_ptr(), pts.len() as i32, 0.3),
        };
        gp::GdipDeletePen(pen);
        ok &= status == 0;
    }
    gp::GdipDeleteGraphics(g);
    ok
}
pub unsafe fn dim(dc: HDC, w: i32, h: i32) {
    let mut g = null_mut();
    if gp::GdipCreateFromHDC(dc, &mut g) != 0 {
        return;
    }
    let mut brush = null_mut();
    if gp::GdipCreateSolidFill(0x77000000, &mut brush) == 0 {
        gp::GdipFillRectangleI(g, brush.cast(), 0, 0, w, h);
        gp::GdipDeleteBrush(brush.cast());
    }
    gp::GdipDeleteGraphics(g);
}

// Reuse one premultiplied translucent texture and one strip of working
// pixels. The base is immutable, so highlights never build up across frames.
pub const SHIMMER: usize = 0x524;
pub struct Shimmer {
    area: RECT,
    mask: Surface,
    strip: Surface,
    start: std::time::Instant,
    previous: std::cell::Cell<i32>,
}

impl Shimmer {
    pub unsafe fn new(area: RECT) -> Option<Self> {
        let width = area.right - area.left;
        let height = area.bottom - area.top;
        if width < 1 || height < 1 {
            return None;
        }
        let span = (width * 7 / 10).clamp(1, 1280);
        let strip = Surface::new(span, height.min(128))?;
        let slope = (height as f32 * 0.32 / span as f32).min(0.26);
        let texture = Surface::raster(384, 96, |x, y| {
            // Violet and cyan shoulders with a soft luminous centre.
            let t = ((x / 384. - 0.5) + (y / 96. - 0.5) * slope) / (1. - slope);
            let stops: [(f32, u32, f32); 7] = [
                (-0.50, 0x8762ff, 0.),
                (-0.29, 0x8762ff, 0.17),
                (-0.13, 0x508cff, 0.29),
                (0., 0xe4faff, 0.41),
                (0.11, 0x38dcf4, 0.31),
                (0.29, 0x5198ff, 0.15),
                (0.50, 0x5198ff, 0.),
            ];
            let Some(pair) = stops.windows(2).find(|s| t >= s[0].0 && t < s[1].0) else {
                return 0;
            };
            let [(a, c1, o1), (b, c2, o2)] = [pair[0], pair[1]];
            let k = (t - a) / (b - a);
            let k = k * k * (3. - 2. * k);
            let alpha = o1 + (o2 - o1) * k;
            let channel = |shift: u32| {
                let l = ((c1 >> shift) & 255) as f32;
                let r = ((c2 >> shift) & 255) as f32;
                (((l + (r - l) * k) * alpha).round() as u32) << shift
            };
            (((alpha * 255.).round() as u32) << 24) | channel(16) | channel(8) | channel(0)
        })?;
        // Scale once into a matching 32-bit DIB. Each frame then only needs
        // unscaled alpha blending, with a small reusable buffer for the output.
        let mask = Surface::new(span, height)?;
        if StretchBlt(
            mask.dc, 0, 0, span, height, texture.dc, 0, 0, texture.w, texture.h, SRCCOPY,
        ) == 0
        {
            return None;
        }
        Some(Self {
            area,
            mask,
            strip,
            start: std::time::Instant::now(),
            previous: std::cell::Cell::new(-span),
        })
    }

    // Source coordinates are screen-relative in the editor and local in the viewer.
    pub unsafe fn draw(&self, output: HDC, base: &Surface, src: (i32, i32)) {
        self.frame(output, base, src, self.start.elapsed().as_millis() as u64);
    }

    unsafe fn frame(&self, output: HDC, base: &Surface, (sx, sy): (i32, i32), time: u64) {
        let r = self.area;
        let width = r.right - r.left;
        let span = self.strip.w;
        let height = self.mask.h;
        let x = (((time + 190) % 1700) * (width + span) as u64 / 1700) as i32 - span;
        let prev = self.previous.replace(x);
        let restore = |start: i32, end: i32| {
            let left = start.max(0);
            let right = end.min(width);
            if right > left {
                BitBlt(
                    output,
                    r.left + left,
                    r.top,
                    right - left,
                    height,
                    base.dc,
                    sx + left,
                    sy,
                    SRCCOPY,
                );
            }
        };
        // Restore just the trailing edge, including wrap-around and skipped frames.
        if x >= prev {
            restore(prev, x.min(prev + span));
        } else {
            restore(prev.max(x + span), prev + span);
        }
        let left = x.max(0);
        let visible = (x + span).min(width) - left;
        if visible <= 0 {
            return;
        }
        let dc = self.strip.dc;
        let mut y = 0;
        while y < height {
            let rows = self.strip.h.min(height - y);
            BitBlt(dc, 0, 0, visible, rows, base.dc, sx + left, sy + y, SRCCOPY);
            GdiAlphaBlend(
                dc,
                0,
                0,
                visible,
                rows,
                self.mask.dc,
                left - x,
                y,
                visible,
                rows,
                BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                },
            );
            BitBlt(
                output,
                r.left + left,
                r.top + y,
                visible,
                rows,
                dc,
                0,
                0,
                SRCCOPY,
            );
            y += rows;
        }
    }
}

#[test]
fn loading_sweeps_the_selection_without_tinting_the_source_or_leaving_trails() {
    unsafe {
        let source = Surface::new(320, 144).unwrap();
        let output = Surface::new(320, 144).unwrap();
        let area = rect(12, 12, 296, 120);
        let effect = Shimmer::new(area).unwrap();
        fill(source.dc, rect(0, 0, 320, 144), 0xffffff);
        fill(output.dc, rect(0, 0, 320, 144), 0xffffff);
        let mut swept = [false; 9];
        for t in (0..1700).step_by(34) {
            effect.frame(output.dc, &source, (12, 12), t);
            for (i, y) in [13, 72, 130].into_iter().enumerate() {
                for (j, x) in [13, 160, 306].into_iter().enumerate() {
                    swept[i * 3 + j] |= GetPixel(output.dc, x, y) != 0xffffff;
                }
            }
            assert_eq!(GetPixel(output.dc, 11, 72), 0xffffff);
            assert_eq!(GetPixel(output.dc, 160, 11), 0xffffff);
            assert_eq!(GetPixel(output.dc, 308, 72), 0xffffff);
            assert_eq!(GetPixel(output.dc, 160, 132), 0xffffff);
            assert_eq!(GetPixel(source.dc, 160, 72), 0xffffff);
        }
        assert!(swept.iter().all(|&hit| hit));
        effect.frame(output.dc, &source, (12, 12), 660);
        let center = GetPixel(output.dc, 160, 72);
        assert_ne!(center, 0xffffff);
        effect.frame(output.dc, &source, (12, 12), 660 + 1700);
        assert_eq!(GetPixel(output.dc, 160, 72), center);
        effect.frame(output.dc, &source, (12, 12), 1510 + 1700);
        assert_eq!(GetPixel(output.dc, 160, 72), 0xffffff);
    }
}
