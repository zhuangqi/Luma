use super::*;
use std::ptr::null_mut;
use windows_sys::Win32::Graphics::GdiPlus as gp;

// White at 32% opacity over the toolbar background.
pub(super) const DISABLED_RGB: u32 = 0x616369;

pub(super) const ACTIONS: [(Tool, &str); 7] = [
    (Tool::Undo, "撤销  Ctrl+Z"),
    (Tool::Redo, "重做  Ctrl+Y"),
    (Tool::Reset, "重选  N"),
    (Tool::Ocr, "提取文字  T"),
    (Tool::Translate, "截图翻译  Shift+T"),
    (Tool::Cancel, "取消  Esc"),
    (Tool::Finish, "完成  Enter"),
];

// Rasterize once at this capture's DPI. Normal and hover rows share one bitmap;
// only undo/redo use the two dimmed cells at the end.
pub(super) unsafe fn strip(size: i32) -> Option<Surface> {
    let surface = Surface::new(8 * size, 2 * size)?;
    let dc = surface.dc;
    let scale = size as f32 / 32.;
    fill(dc, rect(0, 0, surface.w, surface.h), 0x161922);
    let inset = (scale * 2.).round() as i32;
    for i in 0..7 {
        for row in 0..2 {
            let color = match (i, row) {
                (6, 0) => 0x226fef,
                (6, _) => 0x388bff,
                (5, 1) => 0x813443,
                (_, 1) => 0x364152,
                _ => continue,
            };
            rounded(
                dc,
                rect(
                    i * size + inset,
                    row * size + inset,
                    size - 2 * inset,
                    size - 2 * inset,
                ),
                color,
                (7. * scale).round() as i32,
            );
        }
    }
    let mut g = null_mut();
    if gp::GdipCreateFromHDC(dc, &mut g) != 0 {
        return None;
    }
    gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
    for row in 0..2 {
        let mut pen = null_mut();
        if gp::GdipCreatePen1(0xffffffff, 1.8 * scale, gp::UnitPixel, &mut pen) != 0 {
            gp::GdipDeleteGraphics(g);
            return None;
        }
        gp::GdipSetPenStartCap(pen, gp::LineCapRound);
        gp::GdipSetPenEndCap(pen, gp::LineCapRound);
        gp::GdipSetPenLineJoin(pen, gp::LineJoinRound);
        for i in 0..8 {
            let tool = ACTIONS[if i == 7 { row } else { i }].0;
            if i == 7 {
                gp::GdipSetPenColor(pen, 0xff000000 | DISABLED_RGB);
            }
            let x = (i as f32 + 0.5) * size as f32 - 0.5;
            let y = (row as f32 + 0.5) * size as f32 - 0.5;
            let line = |a: f32, b: f32, c: f32, d: f32| {
                gp::GdipDrawLine(
                    g,
                    pen,
                    x + a * scale,
                    y + b * scale,
                    x + c * scale,
                    y + d * scale,
                );
            };
            match tool {
                Tool::Undo | Tool::Redo => {
                    let dir = if tool == Tool::Undo { 1. } else { -1. };
                    line(-3. * dir, -7., -7. * dir, -3.);
                    line(-7. * dir, -3., -3. * dir, 1.);
                    line(-7. * dir, -3., 1. * dir, -3.);
                    let u = scale * dir;
                    gp::GdipDrawBezier(
                        g,
                        pen,
                        x + u,
                        y - 3. * scale,
                        x + 9. * u,
                        y - 3. * scale,
                        x + 9. * u,
                        y + 6. * scale,
                        x + u,
                        y + 6. * scale,
                    );
                    line(dir, 6., -3. * dir, 6.);
                }
                Tool::Reset | Tool::Ocr => {
                    for a in [-7., 7.] {
                        for b in [-7., 7.] {
                            line(a, b, a * 0.55, b);
                            line(a, b, a, b * 0.55);
                        }
                    }
                    if tool == Tool::Ocr {
                        line(-3., -3., 3., -3.);
                        line(0., -3., 0., 4.);
                    }
                }
                Tool::Translate => {
                    line(-7., -4., 1., -4.);
                    line(-3., -7., -3., -4.);
                    line(-1., -4., -3., 0.);
                    line(-3., 0., -7., 4.);
                    line(-6., -2., -1., 3.);
                    line(0., 7., 4., -3.);
                    line(4., -3., 8., 7.);
                    line(2., 3., 6., 3.);
                }
                Tool::Cancel => {
                    line(-5., -5., 5., 5.);
                    line(-5., 5., 5., -5.);
                }
                Tool::Finish => {
                    line(-6., 0., -2., 4.);
                    line(-2., 4., 6., -5.);
                }
                _ => unreachable!(),
            }
        }
        gp::GdipDeletePen(pen);
    }
    gp::GdipDeleteGraphics(g);
    Some(surface)
}
