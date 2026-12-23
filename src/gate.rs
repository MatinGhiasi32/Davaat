//! Fingers scroll and zoom; palms do nothing; neither ever draws.
//!
//! A touch is ignored for its whole life if it starts while the pen is near (or was within the last
//! half second), if the digitizer is not confident it is a finger, or if it is as big as a palm. When
//! the pen arrives, every touch already down is ignored from then on, and a scroll that had only just
//! begun is put back: that was the palm landing before the pen.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Page point (in pt) at the window's top-left corner.
    pub x: f32,
    pub y: f32,
    /// Pixels per point.
    pub scale: f32,
}

impl View {
    pub fn to_page(&self, px: f32, py: f32) -> (f32, f32) {
        (self.x + px / self.scale, self.y + py / self.scale)
    }
    pub fn to_screen(&self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.x) * self.scale, (y - self.y) * self.scale)
    }
    pub fn zoom_at(&mut self, px: f32, py: f32, scale: f32) {
        let (x, y) = self.to_page(px, py);
        self.scale = scale;
        self.x = x - px / scale;
        self.y = y - py / scale;
    }
}

const PEN_COOLDOWN_MS: f64 = 500.0;
const PALM_FIRST_MS: f64 = 700.0;
/// Fingertips measure about 8 to 15 mm.
const PALM_MM: f32 = 24.0;
const SLOP_MM: f32 = 1.5;

#[derive(Clone, Copy, Debug)]
pub struct Touch {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    /// Longer side of the contact patch.
    pub size_mm: f32,
    pub confident: bool,
}

struct Finger {
    /// Where it first touched.
    from: (f32, f32),
    x: f32,
    y: f32,
    ignored: bool,
}

struct Gesture {
    start_ms: f64,
    start_view: View,
    moving: bool,
}

pub struct TouchGate {
    px_per_mm: f32,
    min_scale: f32,
    max_scale: f32,
    pen_near: bool,
    pen_last_ms: f64,
    fingers: HashMap<u32, Finger>,
    gesture: Option<Gesture>,
    pub ignored_total: u32,
}

impl TouchGate {
    pub fn new(px_per_mm: f32, min_scale: f32, max_scale: f32) -> Self {
        TouchGate {
            px_per_mm,
            min_scale,
            max_scale,
            pen_near: false,
            pen_last_ms: f64::MIN,
            fingers: HashMap::new(),
            gesture: None,
            ignored_total: 0,
        }
    }

    pub fn active(&self) -> usize {
        self.fingers.values().filter(|f| !f.ignored).count()
    }

    pub fn is_ignored(&self, id: u32) -> bool {
        self.fingers.get(&id).is_none_or(|f| f.ignored)
    }

    /// Call for every pen event while it is in range.
    pub fn pen_near(&mut self, now_ms: f64, view: &mut View) {
        self.pen_near = true;
        self.pen_last_ms = now_ms;
        if self.active() > 0 {
            self.stop_all(now_ms, view);
        }
    }

    pub fn pen_left(&mut self, now_ms: f64) {
        self.pen_near = false;
        self.pen_last_ms = now_ms;
    }

    fn stop_all(&mut self, now_ms: f64, view: &mut View) {
        for f in self.fingers.values_mut().filter(|f| !f.ignored) {
            f.ignored = true;
            self.ignored_total += 1;
        }
        if let Some(g) = self.gesture.take() {
            if now_ms - g.start_ms < PALM_FIRST_MS {
                *view = g.start_view;
            }
        }
    }

    /// Returns true if the touch is accepted as a finger.
    pub fn down(&mut self, t: Touch, now_ms: f64, view: &View) -> bool {
        let pen_recent = self.pen_near || now_ms - self.pen_last_ms < PEN_COOLDOWN_MS;
        let ignored = pen_recent || !t.confident || t.size_mm > PALM_MM || self.active() >= 2;
        self.fingers.insert(t.id, Finger { from: (t.x, t.y), x: t.x, y: t.y, ignored });
        if ignored {
            self.ignored_total += 1;
        } else if self.gesture.is_none() {
            self.gesture = Some(Gesture { start_ms: now_ms, start_view: *view, moving: false });
        }
        !ignored
    }

    /// Returns true if the view changed.
    pub fn moved(&mut self, t: Touch, now_ms: f64, view: &mut View) -> bool {
        match self.fingers.get(&t.id) {
            Some(f) if !f.ignored => {}
            _ => return false,
        }
        if !t.confident || t.size_mm > PALM_MM {
            // It grew into a palm: undo what it did and ignore everything until lifted.
            let before = *view;
            self.stop_all(now_ms, view);
            return *view != before;
        }
        let before = self.center_and_spread();
        let f = self.fingers.get_mut(&t.id).expect("checked above");
        let travel = (t.x - f.from.0).hypot(t.y - f.from.1);
        (f.x, f.y) = (t.x, t.y);
        let after = self.center_and_spread();
        let two = self.active() == 2;
        let Some(g) = self.gesture.as_mut() else { return false };
        if !g.moving && !two && travel < SLOP_MM * self.px_per_mm {
            return false;
        }
        g.moving = true;
        let old = *view;
        view.x -= (after.0 - before.0) / view.scale;
        view.y -= (after.1 - before.1) / view.scale;
        if two && before.2 > 1.0 {
            let scale = (view.scale * after.2 / before.2).clamp(self.min_scale, self.max_scale);
            view.zoom_at(after.0, after.1, scale);
        }
        *view != old
    }

    pub fn up(&mut self, id: u32) {
        self.fingers.remove(&id);
        if self.active() == 0 {
            self.gesture = None;
        }
    }

    /// Windows took the touch away, usually because it decided this was a palm or saw the pen coming.
    /// Whatever the touch had just begun to do is undone.
    pub fn cancel(&mut self, id: u32, now_ms: f64, view: &mut View) {
        if !self.is_ignored(id) {
            self.stop_all(now_ms, view);
        }
        self.up(id);
    }

    fn center_and_spread(&self) -> (f32, f32, f32) {
        let mut a = self.fingers.values().filter(|f| !f.ignored);
        match (a.next(), a.next()) {
            (Some(p), Some(q)) => ((p.x + q.x) / 2.0, (p.y + q.y) / 2.0, (p.x - q.x).hypot(p.y - q.y)),
            (Some(p), None) => (p.x, p.y, 0.0),
            _ => (0.0, 0.0, 0.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const V: View = View { x: 0.0, y: 0.0, scale: 2.0 };
    fn t(id: u32, x: f32, y: f32) -> Touch {
        Touch { id, x, y, size_mm: 10.0, confident: true }
    }
    fn gate() -> TouchGate {
        TouchGate::new(10.0, 0.5, 20.0)
    }

    #[test]
    fn one_finger_scrolls_with_the_page_under_it() {
        let (mut g, mut v) = (gate(), V);
        assert!(g.down(t(1, 100.0, 500.0), 0.0, &v));
        g.moved(t(1, 100.0, 480.0), 10.0, &mut v);
        g.moved(t(1, 100.0, 400.0), 20.0, &mut v);
        assert_eq!(v, View { x: 0.0, y: 50.0, scale: 2.0 });
    }

    #[test]
    fn a_resting_tap_does_not_scroll() {
        let (mut g, mut v) = (gate(), V);
        g.down(t(1, 100.0, 500.0), 0.0, &v);
        for k in 0..100 {
            assert!(!g.moved(t(1, 103.0 + (k % 2) as f32, 503.0), 10.0, &mut v));
        }
        assert_eq!(v, V);
    }

    #[test]
    fn pinch_keeps_the_point_between_the_fingers_still() {
        let (mut g, mut v) = (gate(), V);
        g.down(t(1, 100.0, 100.0), 0.0, &v);
        g.down(t(2, 200.0, 100.0), 0.0, &v);
        let before = v.to_page(150.0, 100.0);
        g.moved(t(1, 50.0, 100.0), 10.0, &mut v);
        g.moved(t(2, 250.0, 100.0), 10.0, &mut v);
        let after = v.to_page(150.0, 100.0);
        assert!((v.scale - 4.0).abs() < 1e-4);
        assert!((before.0 - after.0).abs() < 1e-3 && (before.1 - after.1).abs() < 1e-3);
    }

    #[test]
    fn touches_near_the_pen_do_nothing_even_after_it_leaves() {
        let (mut g, mut v) = (gate(), V);
        g.pen_near(0.0, &mut v);
        assert!(!g.down(t(1, 0.0, 0.0), 1.0, &v));
        g.pen_left(100.0);
        assert!(!g.moved(t(1, 0.0, 300.0), 5000.0, &mut v), "a resting palm stays ignored until lifted");
        assert!(!g.down(t(2, 0.0, 0.0), 400.0, &v), "just after the pen left");
        g.up(1);
        g.up(2);
        assert!(g.down(t(3, 0.0, 0.0), 700.0, &v), "a finger works again");
        assert_eq!(v, V);
    }

    #[test]
    fn palm_landing_before_the_pen_is_undone() {
        let (mut g, mut v) = (gate(), V);
        g.down(t(1, 0.0, 0.0), 0.0, &v);
        g.moved(t(1, 0.0, 200.0), 100.0, &mut v);
        assert_ne!(v, V);
        g.pen_near(200.0, &mut v);
        assert_eq!(v, V);
        assert!(!g.moved(t(1, 0.0, 400.0), 300.0, &mut v));
    }

    #[test]
    fn a_palm_windows_cancels_before_the_pen_arrives_is_undone() {
        let (mut g, mut v) = (gate(), V);
        g.down(t(1, 0.0, 0.0), 0.0, &v);
        g.moved(t(1, 0.0, 200.0), 100.0, &mut v);
        g.cancel(1, 150.0, &mut v);
        assert_eq!((v, g.active()), (V, 0));
        assert!(g.down(t(1, 0.0, 0.0), 200.0, &v));
    }

    #[test]
    fn a_real_scroll_is_kept_when_the_pen_arrives() {
        let (mut g, mut v) = (gate(), V);
        g.down(t(1, 0.0, 0.0), 0.0, &v);
        g.moved(t(1, 0.0, -200.0), 100.0, &mut v);
        let scrolled = v;
        g.pen_near(2000.0, &mut v);
        assert_eq!(v, scrolled);
    }

    #[test]
    fn palm_shapes_are_ignored() {
        let (mut g, mut v) = (gate(), V);
        assert!(!g.down(Touch { size_mm: 40.0, ..t(1, 0.0, 0.0) }, 0.0, &v));
        assert!(!g.down(Touch { confident: false, ..t(2, 0.0, 0.0) }, 0.0, &v));
        assert!(g.down(t(3, 0.0, 0.0), 0.0, &v));
        g.moved(t(3, 0.0, 90.0), 5.0, &mut v);
        g.moved(Touch { size_mm: 40.0, ..t(3, 0.0, 95.0) }, 9.0, &mut v);
        assert_eq!(v, V, "a contact that grows into a palm is undone");
    }
}
