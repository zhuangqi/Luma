//! All coordinates are top-left-origin source pixels. Only UI hit targets use a DPI factor.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
#[repr(C)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}
impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq)]
#[repr(C)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
impl Rect {
    pub fn from_corners(a: Point, b: Point) -> Self {
        Self {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            w: (a.x - b.x).abs(),
            h: (a.y - b.y).abs(),
        }
    }
    pub fn right(self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(self) -> f64 {
        self.y + self.h
    }
    pub fn contains(self, p: Point) -> bool {
        p.x >= self.x && p.x <= self.right() && p.y >= self.y && p.y <= self.bottom()
    }
    pub fn valid(self) -> bool {
        self.w >= 2. && self.h >= 2.
    }
    fn bound(self, p: Point) -> Point {
        Point::new(
            p.x.clamp(self.x, self.right()),
            p.y.clamp(self.y, self.bottom()),
        )
    }
}
#[derive(Clone, Debug)]
pub struct Stroke {
    pub mode: Mode,
    pub points: Vec<Point>,
    pub rgb: u32,
    pub width: f64,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Select = 0,
    Pen = 1,
    Rectangle = 2,
}

#[derive(Clone, Copy)]
enum Gesture {
    Idle,
    PendingWindow(Point, Rect),
    Select(Point, Rect),
    Move(Point, Rect),
    Resize(Point, Rect, u8),
    Pen,
    Rectangle,
}
pub const LEFT: u8 = 1;
pub const RIGHT: u8 = 2;
pub const TOP: u8 = 4;
pub const BOTTOM: u8 = 8;
pub const MOVE: u8 = 16;
pub const DRAW: u8 = 32;

pub struct Session {
    bounds: Rect,
    scale: f64,
    windows: Vec<Rect>,
    pub area: Rect,
    pub strokes: Vec<Stroke>,
    redo: Vec<Stroke>,
    pub mode: Mode,
    pub rgb: u32,
    pub width: f64,
    gesture: Gesture,
}

impl Session {
    pub fn new(w: f64, h: f64, scale: f64) -> Self {
        Self {
            bounds: Rect { x: 0., y: 0., w, h },
            scale,
            windows: Vec::new(),
            area: Rect::default(),
            strokes: Vec::new(),
            redo: Vec::new(),
            mode: Mode::Select,
            rgb: 0xff514c,
            width: 3.,
            gesture: Gesture::Idle,
        }
    }
    pub fn clear(&mut self) {
        self.gesture = Gesture::Idle;
        self.area = Rect::default();
        self.strokes.clear();
        self.redo.clear();
        self.mode = Mode::Select;
    }
    pub fn all(&mut self) {
        if self.idle() {
            self.area = self.bounds;
            self.mode = Mode::Rectangle;
        }
    }
    pub fn idle(&self) -> bool {
        matches!(self.gesture, Gesture::Idle)
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    /// Front to back, in source pixels for this one frozen display. Resetting
    /// the selection keeps this snapshot. Never consult live windows during a drag.
    pub fn set_window_rects(&mut self, mut windows: Vec<Rect>) {
        windows.retain_mut(|rect| {
            let (right, bottom) = (rect.right(), rect.bottom());
            if !rect.x.is_finite()
                || !rect.y.is_finite()
                || !right.is_finite()
                || !bottom.is_finite()
            {
                return false;
            }
            rect.x = rect.x.round().max(0.);
            rect.y = rect.y.round().max(0.);
            rect.w = right.round().min(self.bounds.w) - rect.x;
            rect.h = bottom.round().min(self.bounds.h) - rect.y;
            rect.valid()
        });
        self.windows = windows;
    }
    /// Preview never changes area, enables tools, or creates history. Use
    /// half-open edges so adjacent windows don't share a column or row.
    pub fn window_preview(&self, p: Point) -> Option<Rect> {
        match self.gesture {
            Gesture::PendingWindow(_, rect) => Some(rect),
            Gesture::Idle if !self.area.valid() && self.mode == Mode::Select => self
                .windows
                .iter()
                .copied()
                .find(|r| p.x >= r.x && p.x < r.right() && p.y >= r.y && p.y < r.bottom()),
            _ => None,
        }
    }
    /// During a move, both hosts translate the preview as a whole. The
    /// underlying points (including redo history) change once on release.
    pub fn preview_offset(&self) -> Point {
        if let Gesture::Move(_, old) = self.gesture {
            Point::new(self.area.x - old.x, self.area.y - old.y)
        } else {
            Point::default()
        }
    }
    /// Width in the physical pixels used by both the preview and the exported PNG.
    pub fn stroke_width_px(&self) -> f64 {
        self.width * self.scale
    }
    pub fn undo(&mut self) {
        if self.idle() {
            if let Some(s) = self.strokes.pop() {
                self.redo.push(s);
            }
        }
    }
    pub fn redo(&mut self) {
        if self.idle() {
            if let Some(s) = self.redo.pop() {
                self.strokes.push(s);
            }
        }
    }
    pub fn hit(&self, p: Point) -> u8 {
        let a = self.area;
        if !a.valid() {
            return 0;
        }
        let r = if self.mode == Mode::Select { 6. } else { 4. } * self.scale;
        if p.x < a.x - r || p.y < a.y - r || p.x > a.right() + r || p.y > a.bottom() + r {
            return 0;
        }
        let mut edge = 0;
        let dx = (p.x - a.x).abs();
        let dy = (p.y - a.y).abs();
        let ex = (p.x - a.right()).abs();
        let ey = (p.y - a.bottom()).abs();
        if dx.min(ex) <= r.min(a.w * 0.28) {
            edge |= if dx < ex { LEFT } else { RIGHT };
        }
        if dy.min(ey) <= r.min(a.h * 0.28) {
            edge |= if dy < ey { TOP } else { BOTTOM };
        }
        if edge == 0 && a.contains(p) {
            if self.mode == Mode::Select {
                MOVE
            } else {
                DRAW
            }
        } else {
            edge
        }
    }
    pub fn down(&mut self, p: Point) {
        if !self.idle() {
            return;
        }
        if let Some(rect) = self.window_preview(p) {
            self.gesture = Gesture::PendingWindow(p, rect);
            return;
        }
        let p = self.bounds.bound(p);
        let a = self.area;
        self.gesture = match self.hit(p) {
            DRAW => {
                let rectangle = self.mode == Mode::Rectangle;
                self.strokes.push(Stroke {
                    mode: self.mode,
                    points: if rectangle { vec![p, p] } else { vec![p] },
                    rgb: self.rgb,
                    width: self.stroke_width_px(),
                });
                if rectangle {
                    Gesture::Rectangle
                } else {
                    self.redo.clear();
                    Gesture::Pen
                }
            }
            MOVE => Gesture::Move(p, a),
            0 if self.mode != Mode::Select => Gesture::Idle,
            0 => Gesture::Select(p, a),
            mask => Gesture::Resize(p, a, mask),
        }
    }
    pub fn drag(&mut self, p: Point) {
        if let Gesture::PendingWindow(origin, _) = self.gesture {
            // Once past the click tolerance, even a drag back to the origin
            // must stay manual. Check before clamping at the display edge.
            if (p.x - origin.x).abs().max((p.y - origin.y).abs()) > 3. * self.scale {
                self.gesture = Gesture::Select(origin, self.area);
            }
        }
        let p = self.bounds.bound(p);
        match self.gesture {
            Gesture::Idle | Gesture::PendingWindow(..) => {}
            Gesture::Select(origin, _) => {
                let mut rect = Rect::from_corners(origin, p);
                rect.x = rect.x.round();
                rect.y = rect.y.round();
                rect.w = rect.w.round().min(self.bounds.w - rect.x);
                rect.h = rect.h.round().min(self.bounds.h - rect.y);
                self.area = rect;
            }
            Gesture::Move(origin, old) => {
                let x = (old.x + p.x - origin.x)
                    .round()
                    .clamp(0., self.bounds.w - old.w);
                let y = (old.y + p.y - origin.y)
                    .round()
                    .clamp(0., self.bounds.h - old.h);
                self.area.x = x;
                self.area.y = y;
            }
            Gesture::Resize(origin, old, mask) => {
                let (mut l, mut t, mut r, mut b) = (old.x, old.y, old.right(), old.bottom());
                let dx = (p.x - origin.x).round();
                let dy = (p.y - origin.y).round();
                if mask & LEFT != 0 {
                    l = (l + dx).clamp(0., r - 2.);
                }
                if mask & RIGHT != 0 {
                    r = (r + dx).clamp(l + 2., self.bounds.w);
                }
                if mask & TOP != 0 {
                    t = (t + dy).clamp(0., b - 2.);
                }
                if mask & BOTTOM != 0 {
                    b = (b + dy).clamp(t + 2., self.bounds.h);
                }
                self.area = Rect {
                    x: l,
                    y: t,
                    w: r - l,
                    h: b - t,
                };
            }
            Gesture::Rectangle => {
                let end = self.area.bound(p);
                self.strokes.last_mut().unwrap().points[1] = end;
            }
            Gesture::Pen => {
                let stroke = self.strokes.last_mut().unwrap();
                let last = *stroke.points.last().unwrap();
                if (p.x - last.x).powi(2) + (p.y - last.y).powi(2) >= 0.16 {
                    stroke.points.push(p);
                }
            }
        }
    }
    pub fn up(&mut self, p: Point) {
        self.drag(p);
        if let Gesture::PendingWindow(_, rect) = self.gesture {
            self.commit_selection(rect);
        } else if let Gesture::Select(_, old) = self.gesture {
            if self.area.valid() {
                self.commit_selection(self.area);
            } else {
                self.area = old;
            }
        } else if matches!(self.gesture, Gesture::Move(..)) {
            let delta = self.preview_offset();
            if delta != Point::default() {
                for stroke in self.strokes.iter_mut().chain(&mut self.redo) {
                    for pt in &mut stroke.points {
                        pt.x += delta.x;
                        pt.y += delta.y;
                    }
                }
            }
        } else if matches!(self.gesture, Gesture::Rectangle) {
            let pts = &self.strokes.last().unwrap().points;
            if Rect::from_corners(pts[0], pts[1]).valid() {
                self.redo.clear();
            } else {
                self.strokes.pop();
            }
        }
        self.gesture = Gesture::Idle;
    }
    fn commit_selection(&mut self, rect: Rect) {
        self.area = rect;
        self.strokes.clear();
        self.redo.clear();
        self.mode = Mode::Rectangle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(x: f64, y: f64) -> Point {
        Point::new(x, y)
    }
    fn selected() -> Session {
        let mut s = Session::new(2400., 1800., 2.);
        s.down(p(600., 400.));
        s.up(p(100., 100.));
        s
    }
    #[test]
    fn window_preview_clips_and_picks_the_frontmost_pixel() {
        let mut s = Session::new(640., 480., 1.);
        let front = Rect::from_corners(p(-50., 12.7), p(100.2, 80.4));
        let back = Rect::from_corners(p(30., 0.), p(740., 500.));
        s.set_window_rects(vec![
            Rect {
                w: f64::INFINITY,
                ..back
            },
            Rect {
                x: f64::NAN,
                ..back
            },
            Rect { w: 1., ..back },
            Rect { x: -800., ..back },
            front,
            back,
        ]);
        let clipped = Rect::from_corners(p(0., 13.), p(100., 80.));
        let lower = Rect::from_corners(p(30., 0.), p(640., 480.));
        assert_eq!(s.window_preview(p(0., 13.)), Some(clipped));
        assert_eq!(s.window_preview(p(30., 79.)), Some(clipped));
        assert_eq!(s.window_preview(p(100., 79.)), Some(lower));
        assert_eq!(s.window_preview(p(99., 80.)), Some(lower));
        assert_eq!(s.window_preview(p(640., 200.)), None);
        assert_eq!(s.window_preview(p(30., 480.)), None);
        assert_eq!(s.window_preview(p(20., 12.)), None);
        assert_eq!(s.hit(p(50., 50.)), 0);
        assert!(!s.area.valid());
        assert!(s.idle());
    }
    #[test]
    fn click_locks_on_press_and_only_commits_on_release() {
        let mut s = Session::new(640., 480., 2.);
        let left = Rect::from_corners(p(10., 10.), p(100., 400.));
        let right = Rect::from_corners(p(100., 10.), p(450., 400.));
        s.set_window_rects(vec![left, right]);
        assert_eq!(s.window_preview(p(170., 100.)), Some(right));
        s.down(p(98., 100.));
        s.drag(p(104., 102.));
        assert!(!s.idle());
        assert!(!s.area.valid());
        assert_eq!(s.window_preview(p(104., 102.)), Some(left));
        s.up(p(104., 102.));
        assert_eq!(s.area, left);
        assert_eq!(s.mode, Mode::Rectangle);
        assert!(s.idle());
        assert_eq!(s.window_preview(p(170., 100.)), None);
        s.down(p(40., 20.));
        s.up(p(80., 100.));
        s.undo();
        s.mode = Mode::Select;
        s.down(p(170., 100.));
        s.up(p(170., 100.));
        assert_eq!(s.area, left);
        assert!(s.can_redo());
        s.clear();
        assert_eq!(s.window_preview(p(170., 100.)), Some(right));
        s.all();
        assert_eq!(s.window_preview(p(170., 100.)), None);
    }
    #[test]
    fn manual_drag_wins_even_on_release_or_after_returning_to_origin() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let mut s = Session::new(640., 480., scale);
            s.set_window_rects(vec![Rect::from_corners(p(60., 60.), p(500., 400.))]);
            let origin = p(200., 240.);
            s.down(origin);
            s.up(p(30., 40.));
            assert_eq!(s.area, Rect::from_corners(origin, p(30., 40.)));
            s.clear();
            s.down(origin);
            s.drag(p(200. + 3. * scale + 0.1, 240.));
            assert_eq!(s.window_preview(origin), None);
            s.up(origin);
            assert!(!s.area.valid());
            s.down(p(30., 30.));
            s.up(p(32., 32.));
            assert_eq!(s.area, Rect::from_corners(p(30., 30.), p(32., 32.)));
        }
    }
    #[test]
    fn reverse_drag_and_bounds() {
        let mut s = selected();
        assert_eq!(
            s.area,
            Rect {
                x: 100.,
                y: 100.,
                w: 500.,
                h: 300.
            }
        );
        s.mode = Mode::Select;
        s.down(p(1100., 1200.));
        s.up(p(10000., -200.));
        assert_eq!(
            s.area,
            Rect {
                x: 1100.,
                y: 0.,
                w: 1300.,
                h: 1200.
            }
        );
    }
    #[test]
    fn handles_and_resize() {
        let mut s = selected();
        assert_eq!(s.hit(p(595., 102.)), RIGHT | TOP);
        s.down(p(600., 100.));
        s.up(p(50., -100.));
        assert_eq!(
            s.area,
            Rect {
                x: 100.,
                y: 0.,
                w: 2.,
                h: 400.
            }
        );
        assert_eq!(s.hit(p(101., 150.)), DRAW);
    }
    #[test]
    fn stroke_width_matches_rendered_pixels_at_display_scale() {
        for (scale, width, pixels) in [
            (1., 3., 3.),
            (1.25, 1.5, 1.875),
            (1.5, 3., 4.5),
            (1.75, 6., 10.5),
            (2., 3., 6.),
        ] {
            let mut s = Session::new(800., 600., scale);
            s.all();
            s.width = width;
            assert_eq!(s.stroke_width_px(), pixels);
            for mode in [Mode::Rectangle, Mode::Pen] {
                s.mode = mode;
                s.down(p(100., 100.));
                s.up(p(200., 200.));
                assert_eq!(s.strokes.last().unwrap().width, pixels);
            }
        }
    }
    #[test]
    fn pen_undo_redo_move_and_new_path() {
        let mut s = selected();
        s.mode = Mode::Pen;
        s.down(p(200., 200.));
        s.up(p(260., 260.));
        assert_eq!(s.strokes[0].width, 6.);
        s.undo();
        assert!(s.can_redo());
        s.mode = Mode::Select;
        s.down(p(300., 200.));
        s.up(p(-10., -10.));
        s.redo();
        assert_eq!(s.strokes[0].points[0], p(100., 100.));
        s.mode = Mode::Pen;
        s.undo();
        s.down(p(10., 10.));
        s.up(p(10., 10.));
        assert_eq!(s.strokes[0].points.len(), 1);
        assert!(!s.can_redo());
        s.down(p(2000., 1400.));
        s.up(p(20., 20.));
        assert_eq!(s.strokes.len(), 1);
    }
    #[test]
    fn move_previews_are_constant_offsets_and_commit_once() {
        let mut s = selected();
        s.down(p(200., 200.));
        s.up(p(300., 300.));
        s.mode = Mode::Pen;
        s.down(p(240., 210.));
        s.up(p(260., 260.));
        s.undo();
        s.mode = Mode::Select;
        s.down(p(320., 230.));
        for i in 1..=1000 {
            s.drag(p(320. + i as f64, -200.));
            assert_eq!(s.preview_offset(), p(i as f64, -100.));
            assert_eq!(s.strokes[0].points[0], p(200., 200.));
        }
        s.up(p(370., 290.));
        assert_eq!(s.preview_offset(), Point::default());
        assert_eq!(s.strokes[0].points[0], p(250., 260.));
        s.redo();
        assert_eq!(s.strokes[1].points[0], p(290., 270.));
    }
    #[test]
    fn invalid_reselection_is_safe() {
        let mut s = selected();
        s.mode = Mode::Select;
        let a = s.area;
        s.down(p(1000., 500.));
        s.up(p(1000., 500.));
        assert_eq!(s.area, a);
        s.clear();
        assert!(!s.area.valid());
        s.all();
        assert_eq!(s.area.w, 2400.);
    }

    #[test]
    fn rectangle_is_the_default_and_uses_two_corners() {
        let mut s = selected();
        assert_eq!(s.mode, Mode::Rectangle);
        let initial = s.area;
        s.down(p(390., 325.));
        for x in 0..120 {
            s.drag(p(390. - x as f64, 285.));
        }
        s.up(p(150., 140.));
        assert_eq!(s.strokes.len(), 1);
        assert_eq!(s.strokes[0].mode, Mode::Rectangle);
        assert_eq!(s.strokes[0].points, vec![p(390., 325.), p(150., 140.)]);
        assert_eq!(s.area, initial);
        s.undo();
        s.down(p(210., 300.));
        s.up(p(210., 300.));
        assert!(s.strokes.is_empty());
        assert!(s.can_redo());
        s.redo();
        assert_eq!(s.strokes[0].mode, Mode::Rectangle);
        s.clear();
        s.all();
        assert_eq!(s.mode, Mode::Rectangle);
    }
    #[test]
    fn mixed_annotations_clamp_move_and_undo_together() {
        let mut s = selected();
        s.down(p(190., 145.));
        s.up(p(900., 810.));
        assert_eq!(s.strokes[0].points[1], p(600., 400.));
        s.mode = Mode::Pen;
        s.rgb = 0x221144;
        s.down(p(150., 250.));
        s.up(p(500., 280.));
        s.mode = Mode::Select;
        s.down(p(350., 225.));
        s.up(p(400., 255.));
        assert_eq!(s.strokes[0].points[0], p(240., 175.));
        assert_eq!(s.strokes[1].points[0], p(200., 280.));
        s.undo();
        assert_eq!(s.strokes[0].mode, Mode::Rectangle);
        s.undo();
        s.redo();
        s.redo();
        assert_eq!(s.strokes[1].rgb, 0x221144);
    }
}
