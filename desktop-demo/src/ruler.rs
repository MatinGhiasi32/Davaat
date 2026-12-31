//! Session-only straightedge. Geometry lives in canvas pixels, never page coordinates.
//! Zoom changes the graduation pitch, not the ruler or the edge acquisition distance.
use crate::demo_view::ViewSample;

pub(crate) type XY = (f64, f64);

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Drag { Slide, Turn, Angle }
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Edge { Top, Bottom }

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Ruler {
    pub center: XY,
    // Anchors the handle and scale zero, never clips the infinite strip.
    pub control_span: f64,
    pub depth: f64,
    pub px: f64,
    pub axis: XY,
    pub degrees: f64,
    raw: f64,
    size: XY,
}

impl Ruler {
    pub(crate) fn new(w: f64, h: f64, px: f64) -> Self {
        let mut r = Self {
            center: (w / 2., h / 2.), control_span: 0., depth: 0., px, size: (w, h),
            raw: 0., degrees: 0., axis: (1., 0.),
        };
        r.fit(w, h, px);
        r
    }

    pub(crate) fn fit(&mut self, w: f64, h: f64, px: f64) {
        self.center.0 *= px / self.px;
        self.center.1 *= px / self.px;
        self.size = (w, h);
        self.px = px;
        self.control_span = (w * 0.46).clamp(90. * px, 240. * px);
        self.depth = 36. * px;
        self.place(self.center);
    }

    fn place(&mut self, (x, y): XY) {
        // Keep the pivot reachable even after a resize.
        let limit = |v: f64, size: f64| {
            let pad = (32. * self.px).min(size / 2.);
            v.clamp(pad, size - pad)
        };
        self.center = (limit(x, self.size.0), limit(y, self.size.1));
    }

    pub(crate) fn local(&self, (x, y): XY) -> XY {
        let (u, v) = (x - self.center.0, y - self.center.1);
        let (c, s) = self.axis;
        (c * u + s * v, c * v - s * u)
    }

    pub(crate) fn screen(&self, u: f64, v: f64) -> XY {
        let (c, s) = self.axis;
        (self.center.0 + c * u - s * v, self.center.1 + s * u + c * v)
    }

    pub(crate) fn handle(&self) -> f64 {
        // A short lever on narrow canvases. Flip to the other side near an edge.
        let reach = |direction: f64| {
            let mut distance = self.control_span - 28. * self.px;
            for (p, end, d) in [(self.center.0, self.size.0, self.axis.0),
                                (self.center.1, self.size.1, self.axis.1)] {
                let room = if direction * d > 0. { end - p } else { p };
                if d.abs() > 0.001 { distance = distance.min((room - 24. * self.px) / d.abs()); }
            }
            distance
        };
        let (right, left) = (reach(1.), reach(-1.));
        // A 48-DIP minimum lever can push the whole handle off a narrow
        // sheet. Use the actual clearance; do not move the pivot or scale.
        if right >= 58. * self.px || right >= left { right } else { -left }
    }

    pub(crate) fn drag_at(&self, point: XY) -> Option<Drag> {
        let (u, v) = self.local(point);
        if v.abs() > self.depth { return None; }
        // On a very short lever the disc can cross the pivot. Keep the
        // turn arrow on its side and the pivot and readout on the other.
        let handle = self.handle();
        if u * handle > 0. && (u - handle).hypot(v) <= 22. * self.px { return Some(Drag::Turn); }
        if u.abs() <= 24. * self.px && v.abs() <= 22. * self.px { return Some(Drag::Angle); }
        Some(Drag::Slide)
    }

    pub(crate) fn edge(&self, p: ViewSample) -> Option<Edge> {
        let (_, v) = self.local((p.x, p.y));
        // Tolerate roundoff when the tip lies exactly on a rotated edge.
        (-1e-7..=24. * self.px + 1e-7).contains(&(v.abs() - self.depth))
            .then_some(if v < 0. { Edge::Top } else { Edge::Bottom })
    }

    pub(crate) fn project(&self, p: ViewSample, edge: Edge) -> ViewSample {
        let (u, _) = self.local((p.x, p.y));
        let (x, y) = self.screen(u, if edge == Edge::Top { -self.depth } else { self.depth });
        ViewSample { x, y, ..p }
    }

    fn turn(&mut self, delta: f64) {
        // Keep unsnapped input, so small wheel deltas and slow fingers can escape
        // a detent. Ease continuously from the stop to free rotation over 2°.
        self.raw = (self.raw + delta).rem_euclid(360.);
        let stop = (self.raw / 15.).round() * 15.;
        let diff = self.raw - stop;
        let pull = ((diff.abs() - 2.) / 2.).clamp(0., 1.);
        self.degrees = (stop + diff * pull).rem_euclid(360.);
        let (s, c) = self.degrees.to_radians().sin_cos();
        self.axis = (c, s);
    }

    pub(crate) fn reset(&mut self) {
        self.raw = 0.;
        self.turn(0.);
    }

    pub(crate) fn wheel(&mut self, at: XY, delta: i16) -> bool {
        if self.drag_at(at).is_none() { return false; }
        self.turn(f64::from(delta) * 3. / 120.);
        true
    }

    pub(crate) fn contact(&mut self, drag: &mut Drag, start: ViewSample, last: ViewSample,
                          point: Option<ViewSample>, up: bool) {
        if let Some(q) = point {
            let from = if *drag == Drag::Angle { start } else { last };
            if *drag != Drag::Angle || (q.x - from.x).hypot(q.y - from.y) >= 4. * self.px {
                if *drag == Drag::Angle { *drag = Drag::Slide; }
                self.drag(*drag, (from.x, from.y), (q.x, q.y), None);
            }
        }
        if up && *drag == Drag::Angle { self.reset(); }
    }

    pub(crate) fn drag(&mut self, drag: Drag, from: XY, to: XY, pivot: Option<XY>) {
        match drag {
            Drag::Angle | Drag::Slide => self.place((self.center.0 + to.0 - from.0, self.center.1 + to.1 - from.1)),
            Drag::Turn => {
                let (x, y) = pivot.unwrap_or(self.center);
                let (a, b) = (from.0 - x, from.1 - y);
                let (a2, b2) = (to.0 - x, to.1 - y);
                if a.hypot(b).min(a2.hypot(b2)) < 6. * self.px { return; }
                let old = self.degrees;
                self.turn((a * b2 - b * a2).atan2(a * a2 + b * b2).to_degrees());
                // Carry the midpoint along without changing the length of the ruler.
                if pivot.is_some() {
                    let (s, c) = (self.degrees - old).to_radians().sin_cos();
                    let (u, v) = (self.center.0 - x - a / 2., self.center.1 - y - b / 2.);
                    self.place((x + a2 / 2. + c * u - s * v, y + b2 / 2. + s * u + c * v));
                }
            }
        }
    }
}

impl<P: crate::demo_lifecycle::Port> crate::demo_lifecycle::Life<P> {
    pub(crate) fn toggle_ruler(&mut self, w: i32, h: i32) {
        if self.bound().is_some() { return; }
        self.ruler = if self.ruler.is_some() { None } else {
            Some(Ruler::new(w.into(), h.into(), self.pixels_per_dip))
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_view::Viewport;
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase::*};

    #[test]
    fn both_edges_latch_in_dips_at_any_zoom_or_signed_page_origin() {
        for px in [1., 1.25, 1.5, 1.75, 2., 3.] {
            let mut r = Ruler::new(900. * px, 560. * px, px);
            for angle in [0., 27., 45., 90., 135., 200.] {
                r.reset();
                r.turn(angle);
                assert_eq!(r.drag_at(r.center), Some(Drag::Angle));
                assert_eq!(r.drag_at(r.screen(r.handle(), 0.)), Some(Drag::Turn));
                assert_eq!(r.drag_at(r.screen(-120. * px, 35.99 * px)), Some(Drag::Slide));
                for (v, side) in [(-1., Edge::Top), (1., Edge::Bottom)] {
                    let sample = |u, a| {
                        let (x, y) = r.screen(u * px, a * px * v);
                        ViewSample { x, y, pressure: 0.625 }
                    };
                    assert_eq!(r.edge(sample(120., 36.)), Some(side));
                    assert_eq!(r.edge(sample(120., 48.)), Some(side));
                    assert_eq!(r.edge(sample(120., 59.99)), Some(side));
                    assert_eq!(r.edge(sample(120., 60.)), Some(side));
                    assert_eq!(r.edge(sample(241., 42.)), Some(side));
                    for p in [sample(0., 35.), sample(30., 60.01), sample(0., 95.)] {
                        assert!(r.edge(p).is_none());
                    }
                    for zoom in [0.35, 1., 1.8, 4.] {
                        let view = Viewport::with_offset(zoom * px, -630., 175.).unwrap();
                        let tip = sample(-108., 59.99);
                        let (x, y) = view.to_page(tip.x, tip.y).unwrap();
                        let (x, y) = view.to_view(x, y).unwrap();
                        assert_eq!(r.edge(ViewSample { x, y, ..tip }), Some(side));
                        assert_eq!(r.drag_at((x, y)), None);
                        let p = r.project(sample(-108., -60.), side);
                        assert_eq!(p.pressure, 0.625);
                        let (x, y) = view.to_page(p.x, p.y).unwrap();
                        let (u, n) = r.local(view.to_view(x, y).unwrap());
                        assert!((n - v * r.depth).abs() < 0.001 && (u + 108. * px).abs() < 0.001);
                    }
                }
            }
        }
    }

    #[test]
    fn distant_body_and_both_edges_work_in_both_directions() {
        let mut r = Ruler::new(1920., 1200., 1.);
        for px in [1., 1.75, 2.] {
            r.fit(1920. * px, 1200. * px, px);
            for angle in [0., 27., 45., 90., 135., 179.5, 270.] {
                r.reset();
                r.turn(angle);
                for u in [-960. * px, 960. * px] {
                    r.place(r.screen(-u / 2., 0.));
                    assert_eq!(r.drag_at(r.screen(u, 0.)), Some(Drag::Slide));
                    for (side, sign) in [(Edge::Top, -1.), (Edge::Bottom, 1.)] {
                        let (x, y) = r.screen(u, sign * 44. * px);
                        let p = ViewSample { x, y, pressure: 0.375 };
                        assert_eq!(r.edge(p), Some(side));
                        let q = r.project(p, side);
                        let (a, b) = r.local((q.x, q.y));
                        assert!((a - u).abs() < 1e-7 && (b - sign * r.depth).abs() < 1e-7);
                        assert_eq!(q.pressure, p.pressure);
                    }
                }
            }
        }
    }

    #[test]
    fn short_panel_handle_stays_inside_without_moving_the_line() {
        use crate::demo_ui::{Geometry, Metrics};
        for dpi in [96, 144, 192] {
            let m = Metrics::new(dpi);
            let px = f64::from(dpi) / 96.;
            for (width, height) in [(320, 180), (320, 232), (342, 480), (375, 640), (420, 232), (1024, 720)] {
                let g = Geometry::new(m, m.px(width), m.px(height)).unwrap();
                let (w, h) = (f64::from(g.canvas.w), f64::from(g.canvas.h));
                let mut r = Ruler::new(w, h, px);
                for center in [(w / 2., h / 2.), (0., 0.), (w, h), (0., h), (w, 0.)] {
                    r.place(center);
                    for degrees in [0., 18., 45., 90., 135., 178., 225., 270., 333.] {
                        r.reset();
                        r.turn(degrees);
                        let pose = r;
                        let point = r.screen(r.handle(), 0.);
                        let margin = 22. * px - 1e-6;
                        assert!(point.0 >= margin && point.0 <= w - margin && point.1 >= margin && point.1 <= h - margin,
                            "{width}x{height} at {dpi} dpi: {point:?} on {w}x{h}, {degrees} degrees");
                        assert_eq!(r.drag_at(point), Some(Drag::Turn));
                        let side = r.handle().signum();
                        assert_eq!(r.drag_at(r.screen(r.handle() - side * 10. * px, 0.)), Some(Drag::Turn));
                        assert_eq!(r.drag_at(r.center), Some(Drag::Angle));
                        assert_eq!(r.drag_at(r.screen(-side * 14. * px, 0.)), Some(Drag::Angle));
                        assert_eq!(r, pose);
                    }
                }
            }
        }
    }

    #[test]
    fn handle_detents_and_sub_notch_wheel_motion() {
        let mut r = Ruler::new(800., 600., 1.);
        assert_eq!((r.control_span, r.depth), (240., 36.));
        let handle = r.screen(r.handle(), 0.);
        assert_eq!(r.drag_at(handle), Some(Drag::Turn));
        r.drag(Drag::Turn, handle, (500., 401.), None);
        assert_eq!(r.degrees, 45.);
        r.reset();
        for angle in [0., 15., 45., 90., 135., 180.] {
            r.reset();
            r.turn(angle + 1.99);
            assert_eq!(r.degrees, angle);
        }
        r.reset();
        assert!(!r.wheel((10., 10.), 120));
        for _ in 0..15 { assert!(r.wheel(r.center, 40)); }
        assert_eq!(r.degrees, 15.);
    }

    #[test]
    fn two_ruler_fingers_turn_other_pairs_zoom_and_angle_tap_resets() {
        let limits = Limits::new(800, 600, 1.);
        let view = Viewport::new(1., 0.).unwrap();
        for y in [300., 200.] {
            let mut r = Ruler::new(800., 600., 1.);
            let mut nav = Navigation::default();
            let mut input = |id, phase, x, y| {
                let event = Touch { id, phase, point: Point { x, y }, finger: true, time: 5 };
                nav.touch_with_ruler(event, view, limits, true, None, false, false, Some(&mut r));
            };
            input(1, Down, 340., y);
            input(2, Down, 460., y);
            input(2, Move, 460., y + 120.);
            input(1, Up, 340., y);
            input(2, Up, 460., y + 120.);
            if y == 300. {
                assert_eq!(r.degrees, 45.);
                assert!(nav.target.is_none());
                for phase in [Down, Up] {
                    let point = Point { x: r.center.0, y: r.center.1 };
                    let tap = Touch { id: 3, phase, point, finger: true, time: 10 };
                    nav.touch_with_ruler(tap, view, limits, true, None, false, false, Some(&mut r));
                }
                assert_eq!(r.degrees, 0.);
            } else {
                assert_eq!(r.degrees, 0.);
                assert!(nav.target.unwrap().scale() > 1.);
            }
        }
    }
}
