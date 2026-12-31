//! Paint one opaque client area per BindDC. Geometry is already in physical
//! pixels from the host's per-monitor layout, so never scale it a second time.
mod fallback;
use crate::graphics::{self, Font};
use std::cell::{Cell, RefCell};
use windows::{
    core::{w, Result},
    Win32::Graphics::{
        Direct2D::{Common::*, *},
        DirectWrite::*,
        Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
    },
};
use windows_numerics::Vector2;
use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*};

struct Renderer {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    write: IDWriteFactory,
}
enum Backend {
    Unchecked,
    Direct(Renderer),
    Native,
}
// Center and radii in fractions of the glass, back to front.
const SCENE: [(f32, f32, f32, f32, u32); 4] = [
    (0.68, 0.32, 0.092, 0.161, 0xfff1c7),
    (0.20, 1.08, 0.72, 0.61, 0xd19371),
    (1.05, 1.09, 0.75, 0.67, 0x62877d),
    (0.10, 1.27, 0.80, 0.68, 0x234841),
];
thread_local! {
    static RENDERER: RefCell<Backend> = const { RefCell::new(Backend::Unchecked) };
}

fn color(rgb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 255) as f32 / 255.,
        g: ((rgb >> 8) & 255) as f32 / 255.,
        b: (rgb & 255) as f32 / 255.,
        a: 1.,
    }
}
fn area(r: RECT) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left as f32,
        top: r.top as f32,
        right: r.right as f32,
        bottom: r.bottom as f32,
    }
}
impl Renderer {
    unsafe fn new() -> Result<Self> {
        let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.,
            dpiY: 96.,
            ..Default::default()
        })?;
        let brush = target.CreateSolidColorBrush(&color(0), None)?;
        let write = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        Ok(Self {
            target,
            brush,
            write,
        })
    }
    unsafe fn ink(&self, rgb: u32) -> &ID2D1SolidColorBrush {
        self.brush.SetColor(&color(rgb));
        &self.brush
    }
    unsafe fn layout(
        &self,
        font: &Font,
        text: &str,
        width: f32,
        height: f32,
        align: u32,
    ) -> Result<IDWriteTextLayout> {
        let format = self.write.CreateTextFormat(
            w!("Segoe UI"),
            None,
            DWRITE_FONT_WEIGHT(font.2),
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            font.1 as f32,
            w!("zh-CN"),
        )?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        format.SetTextAlignment(match align {
            DT_CENTER => DWRITE_TEXT_ALIGNMENT_CENTER,
            DT_RIGHT => DWRITE_TEXT_ALIGNMENT_TRAILING,
            _ => DWRITE_TEXT_ALIGNMENT_LEADING,
        })?;
        let sign = self.write.CreateEllipsisTrimmingSign(&format)?;
        format.SetTrimming(
            &DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                ..Default::default()
            },
            &sign,
        )?;
        self.write.CreateTextLayout(
            &text.encode_utf16().collect::<Vec<_>>(),
            &format,
            width,
            height,
        )
    }
}

pub struct Canvas<'a> {
    dc: HDC,
    renderer: Option<&'a Renderer>,
    failed: Cell<bool>,
}

impl Renderer {
    unsafe fn frame(&self, dc: HDC, bounds: RECT, draw: impl FnOnce(&Canvas)) -> bool {
        let clip = windows::Win32::Foundation::RECT {
            left: bounds.left,
            right: bounds.right,
            top: bounds.top,
            bottom: bounds.bottom,
        };
        if self
            .target
            .BindDC(windows::Win32::Graphics::Gdi::HDC(dc), &clip)
            .is_err()
        {
            return false;
        }
        let canvas = Canvas {
            dc,
            renderer: Some(self),
            failed: Cell::new(false),
        };
        self.target.BeginDraw();
        draw(&canvas);
        self.target.EndDraw(None, None).is_ok() && !canvas.failed.get()
    }

    // Some D2D implementations successfully finish an empty text layer.
    // Check a small offscreen sample once per device, before drawing real UI.
    unsafe fn usable(&self) -> bool {
        use graphics::{rect, Surface};
        let Some(sample) = Surface::new(64, 24) else {
            return false;
        };
        let bounds = rect(0, 0, 64, 24);
        if !self.frame(sample.dc, bounds, |c| {
            c.fill(bounds, 0xffffff);
            c.rounded(rect(2, 2, 20, 20), 0, 10);
            c.label(&Font::new(16, 500), "Aa", rect(24, 0, 40, 24), 0, DT_CENTER);
        }) {
            return false;
        }
        let shade = |x, y| GetPixel(sample.dc, x, y) & 255;
        shade(0, 0) == 255
            && shade(12, 12) == 0
            && (2..12).any(|x| (2..12).any(|y| (1..255).contains(&shade(x, y))))
            && (24..64).any(|x| (0..24).any(|y| shade(x, y) < 160))
    }
}

// Keep native controls usable on restricted desktops, during a nested paint,
// or after device loss. Retry the whole frame with GDI, never a partial frame.
pub unsafe fn paint(dc: HDC, bounds: RECT, draw: impl Fn(&Canvas)) {
    let painted = RENDERER.with(|cache| {
        let Ok(mut slot) = cache.try_borrow_mut() else {
            return false;
        };
        if matches!(*slot, Backend::Unchecked) {
            *slot = match Renderer::new() {
                Ok(r) if r.usable() => Backend::Direct(r),
                _ => Backend::Native,
            };
        }
        let Backend::Direct(renderer) = &*slot else {
            return false;
        };
        let ok = renderer.frame(dc, bounds, &draw);
        if !ok {
            *slot = Backend::Unchecked;
        }
        ok
    });
    if !painted {
        draw(&Canvas {
            dc,
            renderer: None,
            failed: Cell::new(false),
        });
    }
}

impl Canvas<'_> {
    pub unsafe fn fill(&self, r: RECT, rgb: u32) {
        if let Some(g) = self.renderer {
            g.target.FillRectangle(&area(r), g.ink(rgb));
        } else {
            graphics::fill(self.dc, r, rgb);
        }
    }
    pub unsafe fn rounded(&self, r: RECT, rgb: u32, radius: i32) {
        let size = (r.right - r.left).min(r.bottom - r.top);
        if size <= 0 {
            return;
        }
        if let Some(g) = self.renderer {
            let radius = (radius as f32).min(size as f32 / 2.);
            g.target.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: area(r),
                    radiusX: radius,
                    radiusY: radius,
                },
                g.ink(rgb),
            );
        } else if !fallback::rounded(self.dc, r, rgb, radius.min(size / 2)) {
            graphics::rounded(self.dc, r, rgb, radius);
        }
    }
    pub unsafe fn width(&self, font: &Font, text: &str) -> i32 {
        if let Some(g) = self.renderer {
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if g.layout(font, text, 16384., 256., DT_LEFT)
                .and_then(|l| l.GetMetrics(&mut metrics))
                .is_ok()
            {
                return metrics.width.ceil() as i32;
            }
        }
        font.measure(self.dc, text).cx
    }
    pub unsafe fn label(&self, font: &Font, text: &str, r: RECT, rgb: u32, align: u32) {
        if text.is_empty() {
            return;
        }
        if let Some(g) = self.renderer {
            match g.layout(
                font,
                text,
                (r.right - r.left) as f32,
                (r.bottom - r.top) as f32,
                align,
            ) {
                Ok(layout) => g.target.DrawTextLayout(
                    Vector2 {
                        X: r.left as f32,
                        Y: r.top as f32,
                    },
                    &layout,
                    g.ink(rgb),
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                ),
                Err(_) => self.failed.set(true),
            }
        } else {
            graphics::label(self.dc, font, text, r, rgb, align);
        }
    }
    pub unsafe fn chevron(&self, x: i32, y: i32, radius: i32, rgb: u32) {
        if let Some(g) = self.renderer {
            let x = x as f32;
            let y = y as f32;
            let radius = radius as f32;
            for dx in [-radius, radius] {
                g.target.DrawLine(
                    Vector2 {
                        X: x + dx,
                        Y: y - radius / 2.,
                    },
                    Vector2 {
                        X: x,
                        Y: y + radius / 2.,
                    },
                    g.ink(rgb),
                    radius * 0.4,
                    None,
                );
            }
        } else {
            graphics::chevron(self.dc, x, y, radius, rgb);
        }
    }

    // Clip smooth hills to the monitor glass, independent of the DPI grid.
    pub unsafe fn landscape(&self, r: RECT) {
        let Some(g) = self.renderer else {
            if !fallback::landscape(self.dc, r) {
                self.fill(r, 0x98bfce);
            }
            return;
        };
        let clip = area(r);
        let w = clip.right - clip.left;
        let h = clip.bottom - clip.top;
        let point = |x, y| Vector2 {
            X: clip.left + w * x,
            Y: clip.top + h * y,
        };
        let sky = g
            .target
            .CreateGradientStopCollection(
                &[
                    D2D1_GRADIENT_STOP {
                        position: 0.,
                        color: color(0x82b8cf),
                    },
                    D2D1_GRADIENT_STOP {
                        position: 1.,
                        color: color(0xffd3a3),
                    },
                ],
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )
            .and_then(|stops| {
                g.target.CreateLinearGradientBrush(
                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: point(0.15, 0.),
                        endPoint: point(0.55, 1.),
                    },
                    None,
                    &stops,
                )
            });
        let Ok(sky) = sky else {
            self.failed.set(true);
            return;
        };
        g.target.FillRectangle(&clip, &sky);
        g.target
            .PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
        for (x, y, rx, ry, rgb) in SCENE {
            g.target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: point(x, y),
                    radiusX: rx * w,
                    radiusY: ry * h,
                },
                g.ink(rgb),
            )
        }
        g.target.PopAxisAlignedClip();
    }
}

// Release Direct2D before the test thread exits. Leaving it to thread-local
// teardown can block renderer creation on the next UI test thread.
#[cfg(test)]
pub fn reset_for_test() {
    RENDERER.with(|cache| *cache.borrow_mut() = Backend::Unchecked);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::{rect, Surface};

    #[test]
    fn nested_paints_keep_native_text_and_smooth_corners() {
        unsafe {
            let frame = Surface::new(96, 32).unwrap();
            // Hold the device cache like an outer paint, even on desktops
            // where the normal path always uses Direct2D.
            RENDERER.with(|cache| {
                let _outer = cache.borrow_mut();
                let bounds = rect(0, 0, 96, 32);
                paint(frame.dc, bounds, |canvas| {
                    assert!(canvas.renderer.is_none());
                    canvas.fill(bounds, 0xffffff);
                    canvas.rounded(rect(2, 2, 28, 28), 0, 14);
                    canvas.label(
                        &Font::new(18, 500),
                        "Luma",
                        rect(32, 0, 64, 32),
                        0,
                        DT_CENTER,
                    );
                });
            });
            let shade = |x, y| GetPixel(frame.dc, x, y) & 255;
            assert!((2..16).any(|x| (2..16).any(|y| (1..255).contains(&shade(x, y)))));
            assert!((32..96).any(|x| (0..32).any(|y| shade(x, y) < 160)));
        }
    }

    #[test]
    fn rounded_edges_are_antialiased_at_fractional_dpi() {
        unsafe {
            let _graphics = graphics::GdiPlus::start().unwrap();
            let frame = Surface::new(48, 48).unwrap();
            for diameter in [20, 25, 30, 35, 40] {
                let used_d2d = Cell::new(false);
                paint(frame.dc, rect(0, 0, 48, 48), |canvas| {
                    used_d2d.set(canvas.renderer.is_some());
                    canvas.fill(rect(0, 0, 48, 48), 0xffffff);
                    canvas.rounded(rect(2, 2, diameter, diameter), 0, diameter / 2);
                });
                let partial = (2..diameter / 2 + 2).any(|x| {
                    (2..diameter / 2 + 2)
                        .any(|y| (1..255).contains(&(GetPixel(frame.dc, x, y) & 255)))
                });
                assert!(
                    partial,
                    "hard edge at diameter {diameter}, D2D={}",
                    used_d2d.get()
                );
                assert_eq!(GetPixel(frame.dc, 2 + diameter / 2, 2 + diameter / 2), 0);
            }
            reset_for_test();
        }
    }
}
