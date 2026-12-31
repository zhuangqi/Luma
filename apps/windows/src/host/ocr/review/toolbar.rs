use super::*;
use windows_sys::w;
use windows_sys::Win32::Graphics::GdiPlus as gp;
pub(super) const PIN: i32 = 300;
pub(super) const PREV: i32 = 301;
pub(super) const NEXT: i32 = 302;
pub(super) const PLUS: i32 = 303;
pub(super) const MINUS: i32 = 304;
pub(super) const ACTUAL: i32 = 305;
pub(super) const ROTATE: i32 = 306;
pub(super) const EDIT: i32 = 307;
pub(super) const TRANSLATE: i32 = 308;
pub(super) const OCR: i32 = 309;

const ITEMS: [(*const u16, i32); 10] = [
    (w!("置顶"), 0),
    (w!("上一张"), 1),
    (w!("下一张"), 1),
    (w!("放大"), 2),
    (w!("缩小"), 2),
    (w!("原始大小 / 适应窗口"), 2),
    (w!("顺时针旋转"), 3),
    (w!("画笔标注 · 右键撤销"), 3),
    (w!("翻译"), 4),
    (w!("提取文字 · 查看原文"), 4),
];

pub(super) unsafe fn init(h: HWND) {
    let tip = CreateWindowExW(
        WS_EX_TOPMOST,
        TOOLTIPS_CLASSW,
        null(),
        WS_POPUP | TTS_ALWAYSTIP,
        0,
        0,
        0,
        0,
        h,
        null_mut(),
        null_mut(),
        null(),
    );
    for (i, (name, _)) in ITEMS.iter().enumerate() {
        let child = CreateWindowExW(
            0,
            w!("BUTTON"),
            *name,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP,
            0,
            0,
            0,
            0,
            h,
            (PIN as usize + i) as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        let data = TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_IDISHWND | TTF_SUBCLASS,
            hwnd: h,
            uId: child as usize,
            lpszText: name.cast_mut(),
            ..Default::default()
        };
        SendMessageW(tip, TTM_ADDTOOLW, 0, (&raw const data) as LPARAM);
    }
}

fn x(i: usize, dpi: i32) -> i32 {
    (12 + i as i32 * 39 + ITEMS[i].1 * 14) * dpi / 96
}
pub(super) unsafe fn layout_tools(h: HWND, _r: RECT, dpi: i32) {
    for i in 0..ITEMS.len() {
        let id = i as i32 + PIN;
        let button = GetDlgItem(h, id);
        let enabled = STATE.with_borrow(|s| {
            if s.job.is_some() {
                return matches!(id, PIN | OCR);
            }
            match id {
                PREV => s.index > 0,
                NEXT => s.index + 1 < s.pages.len(),
                PLUS..=EDIT => s.page().image.is_some(),
                _ => true,
            }
        });
        EnableWindow(button, enabled as i32);
        MoveWindow(
            button,
            x(i, dpi),
            9 * dpi / 96,
            36 * dpi / 96,
            36 * dpi / 96,
            1,
        );
    }
}
pub(super) unsafe fn paint_bar(dc: HDC, r: RECT, dpi: i32) {
    let p = |v| v * dpi / 96;
    for i in [1, 3, 6, 8] {
        fill(dc, rect(x(i, dpi) - p(9), p(17), 1, p(20)), RULE);
    }
    let (index, n) = STATE.with_borrow(|s| (s.index + 1, s.pages.len()));
    if r.right > p(558) && n > 1 {
        label(
            dc,
            &Font::new(p(13), 500),
            &format!("{index} / {n}"),
            rect(r.right - p(96), 0, p(76), p(54)),
            0x62728a,
            DT_RIGHT,
        );
    }
}
pub(super) unsafe fn draw_tool(h: HWND, draw: &NMCUSTOMDRAW) {
    let id = draw.hdr.idFrom as i32;
    let selected = STATE.with_borrow(|s| match id {
        PIN => s.pinned,
        EDIT => s.editing,
        ACTUAL => s.page().zoom == Some(1.),
        TRANSLATE => s.page().showing_translation || s.job.is_some(),
        OCR => !s.page().showing_translation && s.job.is_none(),
        _ => false,
    });
    let dc = draw.hdc;
    let r = draw.rc;
    let dpi = GetDpiForWindow(h) as i32;
    let hot = draw.uItemState & (CDIS_HOT | CDIS_SELECTED | CDIS_FOCUS) != 0;
    let disabled = draw.uItemState & CDIS_DISABLED != 0;
    fill(dc, r, 0xffffff);
    if selected || hot {
        rounded(
            dc,
            r,
            if selected { 0xe4f0ff } else { 0xf0f3f8 },
            8 * dpi / 96,
        );
    }
    let rgb = if disabled {
        0xc4cbd7
    } else if selected {
        0x1664da
    } else {
        0x34435b
    };
    let scale = dpi as f32 / 96.;
    let (cx, cy) = (r.right as f32 / 2. - 0.5, r.bottom as f32 / 2. - 0.5);
    if id == ACTUAL {
        label(dc, &Font::new(11 * dpi / 96, 500), "1:1", r, rgb, DT_CENTER);
    }
    glyph(dc, id, cx, cy, scale, rgb);
}
unsafe fn glyph(dc: HDC, id: i32, cx: f32, cy: f32, s: f32, rgb: u32) {
    let mut g = null_mut();
    if gp::GdipCreateFromHDC(dc, &mut g) != 0 {
        return;
    }
    let mut pen = null_mut();
    if gp::GdipCreatePen1(rgb | 0xff000000, 1.6 * s, gp::UnitPixel, &mut pen) != 0 {
        gp::GdipDeleteGraphics(g);
        return;
    }
    gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
    gp::GdipSetPenStartCap(pen, gp::LineCapRound);
    gp::GdipSetPenEndCap(pen, gp::LineCapRound);
    gp::GdipSetPenLineJoin(pen, gp::LineJoinRound);
    let path = |p: &[(f32, f32)]| {
        for pair in p.windows(2) {
            let (x, y) = pair[0];
            let (u, v) = pair[1];
            gp::GdipDrawLine(g, pen, cx + x * s, cy + y * s, cx + u * s, cy + v * s);
        }
    };
    match id {
        PIN => {
            path(&[
                (-4., -8.),
                (4., -8.),
                (3., -3.),
                (7., 3.),
                (-7., 3.),
                (-3., -3.),
                (-4., -8.),
            ]);
            path(&[(0., 3.), (0., 9.)]);
        }
        PREV | NEXT => {
            let d = if id == PREV { 1. } else { -1. };
            path(&[(0., -6.), (-6. * d, 0.), (0., 6.)]);
            path(&[(-6. * d, 0.), (7. * d, 0.)]);
        }
        PLUS | MINUS => {
            gp::GdipDrawEllipse(g, pen, cx - 8. * s, cy - 8. * s, 12. * s, 12. * s);
            path(&[(2.5, 2.5), (8., 8.)]);
            path(&[(-4.5, -2.), (0.5, -2.)]);
            if id == PLUS {
                path(&[(-2., -4.5), (-2., 0.5)]);
            }
        }
        ACTUAL => {
            gp::GdipDrawRectangle(g, pen, cx - 11. * s, cy - 8. * s, 22. * s, 16. * s);
        }
        ROTATE => {
            path(&[(-8., 0.), (-8., -4.), (-5., -7.), (2., -7.)]);
            path(&[(0., -10.), (3., -7.), (0., -4.)]);
            gp::GdipDrawRectangle(g, pen, cx - 4. * s, cy - s, 12. * s, 9. * s);
        }
        EDIT => {
            path(&[(0., -7.), (-8., -7.), (-8., 8.), (7., 8.), (7., 1.)]);
            path(&[
                (-3., 3.),
                (-2., 0.),
                (6., -8.),
                (8., -6.),
                (0., 2.),
                (-3., 3.),
            ]);
        }
        TRANSLATE => {
            path(&[(-9., -4.), (0., -4.)]);
            path(&[(-4., -7.), (-4., -4.)]);
            path(&[(-2., -4.), (-4., 0.), (-9., 4.)]);
            path(&[(-7., -2.), (-2., 3.)]);
            path(&[(0., 7.), (4., -4.), (8., 7.)]);
            path(&[(2., 3.), (6., 3.)]);
        }
        OCR => {
            for a in [-8., 8.] {
                for b in [-8., 8.] {
                    path(&[(a * 0.5, b), (a, b), (a, b * 0.5)]);
                }
            }
            path(&[(-4., -3.), (4., -3.)]);
            path(&[(0., -3.), (0., 4.)]);
        }
        IDOK => {
            path(&[(-3., -5.), (-3., -8.), (7., -8.), (7., 4.), (4., 4.)]);
            gp::GdipDrawRectangle(g, pen, cx - 7. * s, cy - 4. * s, 10. * s, 12. * s);
        }
        _ => path(&[(-6., 0.), (-2., 4.), (6., -5.)]),
    }
    gp::GdipDeletePen(pen);
    gp::GdipDeleteGraphics(g);
}
pub(super) unsafe fn draw_copy(item: &DRAWITEMSTRUCT) {
    let dc = item.hDC;
    let dpi = GetDpiForWindow(item.hwndItem) as i32;
    let p = |v| v * dpi / 96;
    let r = item.rcItem;
    let mut title = [0u16; 16];
    let n = GetWindowTextW(item.hwndItem, title.as_mut_ptr(), 16);
    let title = String::from_utf16_lossy(&title[..n as usize]);
    let done = title == "已复制";
    let pressed = item.itemState & ODS_SELECTED != 0;
    let color = if done {
        0x098567
    } else if pressed {
        0x174fba
    } else {
        0x2469df
    };
    fill(dc, r, 0xffffff);
    rounded(dc, r, color, p(10));
    let font = Font::new(p(15), 600);
    let left = (r.right - font.measure(dc, &title).cx - p(26)) / 2;
    glyph(
        dc,
        if done { 0 } else { IDOK },
        (left + p(8)) as f32,
        r.bottom as f32 / 2.,
        dpi as f32 / 96.,
        0xffffff,
    );
    label(
        dc,
        &font,
        &title,
        rect(p(26), 0, r.right - p(26), r.bottom),
        0xffffff,
        DT_CENTER,
    );
    if item.itemState & ODS_FOCUS != 0 {
        let mut inset = r;
        InflateRect(&mut inset, -p(4), -p(4));
        DrawFocusRect(dc, &inset);
    }
}
