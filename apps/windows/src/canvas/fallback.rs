//! GDI fallback for devices without working Direct2D text or antialiasing.
//! Only the corners depend on the radius. Reuse them across control sizes.
use super::*;
use graphics::{rect, Surface};
use std::collections::VecDeque;

#[derive(PartialEq, Eq)]
enum Tile {
    Corners(i32, u32),
    Landscape(i32, i32),
}
thread_local! {
    static TILES: RefCell<VecDeque<(Tile, Surface)>> = const { RefCell::new(VecDeque::new()) };
}

fn cached(
    key: Tile,
    create: impl FnOnce() -> Option<Surface>,
    draw: impl FnOnce(HDC) -> bool,
) -> bool {
    TILES.with(|cache| {
        let Ok(mut tiles) = cache.try_borrow_mut() else {
            return false;
        };
        if let Some((_, tile)) = tiles.iter().find(|(id, _)| *id == key) {
            return draw(tile.dc);
        }
        let Some(tile) = create() else { return false };
        if tiles.len() == 32 {
            tiles.pop_front();
        }
        let ok = draw(tile.dc);
        tiles.push_back((key, tile));
        ok
    })
}

fn mix(from: u32, to: u32, weight: f32) -> u32 {
    let t = weight.clamp(0., 1.);
    let channel = |shift: u32| {
        let a = ((from >> shift) & 255) as f32;
        let b = ((to >> shift) & 255) as f32;
        ((a + (b - a) * t).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

pub(super) unsafe fn rounded(dc: HDC, r: RECT, rgb: u32, radius: i32) -> bool {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let d = radius * 2;
    if d <= 0 {
        graphics::fill(dc, r, rgb);
        return true;
    }
    let circle = || {
        Surface::raster(d, d, |x, y| {
            let r = radius as f32;
            let coverage = (r + 0.5 - (x - r).hypot(y - r)).clamp(0., 1.);
            // AlphaBlend expects premultiplied BGRA.
            ((coverage * 255.).round() as u32) << 24 | mix(0, rgb, coverage)
        })
    };
    cached(Tile::Corners(radius, rgb), circle, |src| {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        for (x, sx) in [(r.left, 0), (r.right - radius, radius)] {
            for (y, sy) in [(r.top, 0), (r.bottom - radius, radius)] {
                if GdiAlphaBlend(dc, x, y, radius, radius, src, sx, sy, radius, radius, blend) == 0
                {
                    return false;
                }
            }
        }
        graphics::fill(dc, rect(r.left + radius, r.top, w - d, h), rgb);
        for x in [r.left, r.right - radius] {
            graphics::fill(dc, rect(x, r.top + radius, radius, h - d), rgb);
        }
        true
    })
}

pub(super) unsafe fn landscape(dc: HDC, r: RECT) -> bool {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let image = || {
        Surface::raster(w, h, |x, y| {
            let (w, h) = (w as f32, h as f32);
            let mut pixel = mix(0x82b8cf, 0xffd3a3, 0.4 * (x / w - 0.15) + 0.8 * y / h);
            for (cx, cy, rx, ry, color) in SCENE {
                let distance = ((x / w - cx) / rx).hypot((y / h - cy) / ry);
                let coverage = 0.5 + (1. - distance) * (rx * w).min(ry * h);
                pixel = mix(pixel, color, coverage);
            }
            pixel
        })
    };
    cached(Tile::Landscape(w, h), image, |src| {
        BitBlt(dc, r.left, r.top, w, h, src, 0, 0, SRCCOPY) != 0
    })
}
