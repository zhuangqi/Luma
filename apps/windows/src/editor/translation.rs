use super::*;
use crate::windows_io::wide;
use luma_core::ocr::inline::Block;

pub enum Recognition {
    Text(String),
    Located(Vec<Block>),
    Translated(Vec<Block>),
}

pub(super) struct Translation {
    pub area: Rect,
    pub image: Surface,
    pub visible: bool,
}

impl Editor {
    pub unsafe fn apply_translation(&mut self, blocks: &[Block]) -> bool {
        let area = self.model.area;
        let Some(image) = self.shot.crop(area) else {
            return false;
        };
        if !render(&image, blocks) {
            return false;
        }
        self.translation = Some(Translation {
            area,
            image,
            visible: true,
        });
        true
    }
    pub unsafe fn export(self) -> Option<(Vec<u8>, u32, u32)> {
        let area = self.model.area;
        match self.translation {
            Some(v) if v.visible && v.area == area => {
                v.image.export_crop(area, &self.model.strokes)
            }
            _ => self.shot.export(area, &self.model.strokes),
        }
    }
}

unsafe fn render(image: &Surface, blocks: &[Block]) -> bool {
    let dc = image.dc;
    let bounds = |b: &Block| rect(b.x as i32, b.y as i32, b.w as i32, b.h as i32);
    // Erase first so adjoining backgrounds never paint over a new glyph.
    for b in blocks {
        fill(dc, bounds(b), b.bg);
    }
    SetBkMode(dc, TRANSPARENT as i32);
    for b in blocks {
        let mut area = bounds(b);
        if b.centered {
            area.left -= b.extra as i32;
        }
        area.right += b.extra as i32;
        let text = wide(&b.text);
        let weight = if b.title { 600 } else { 400 };
        let flags = DT_NOPREFIX | DT_WORDBREAK | DT_EDITCONTROL;
        // Measure the actual font including fallback CJK glyphs and leading.
        let mut lo = 1;
        let mut hi = (b.h as i32 * 2 / 3).clamp(1, 160);
        let mut height = 0;
        while lo <= hi {
            let px = (lo + hi) / 2;
            let font = Font::new(px, weight);
            let old = SelectObject(dc, font.0);
            let mut measured = area;
            let h = DrawTextW(dc, text.as_ptr(), -1, &mut measured, flags | DT_CALCRECT);
            SelectObject(dc, old);
            if h > 0 && h <= b.h as i32 && measured.right <= area.right {
                height = h;
                lo = px + 1;
            } else {
                hi = px - 1;
            }
        }
        if height == 0 {
            return false;
        }
        let font = Font::new(hi, weight);
        area.top += (b.h as i32 - height) / 2;
        let old = SelectObject(dc, font.0);
        SetTextColor(dc, bgr(b.ink));
        let ok = DrawTextW(
            dc,
            text.as_ptr(),
            -1,
            &mut area,
            flags | if b.centered { DT_CENTER } else { DT_LEFT },
        );
        SelectObject(dc, old);
        if ok == 0 {
            return false;
        }
    }
    true
}
