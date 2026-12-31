//! Choose a viewport, never a new translation. Run only on a proposed internal Paste,
//! against the exact post-quantization items before the owner can consume a Cut.
use super::{PasteLanding, ViewSpec, Viewport};
use crate::ink::{radius, Sample, Stroke};
use crate::model::{Body, Id, WritingStart};
use crate::page::Page;

pub(super) fn reveal(page: &Page, pasted: &[Id], spec: ViewSpec, start: WritingStart) -> Option<PasteLanding> {
    let view = spec.viewport;
    let (w, h) = (f64::from(spec.width) / view.scale(), f64::from(spec.height) / view.scale());
    let (x, y) = (view.scroll_x_pt(), view.scroll_y_pt());
    let mut best = None;
    for id in pasted {
        let item = &page.items[id]; // IDs allocated and installed in this very preview.
        let point = match &item.body {
            Body::Ink(s) => {
                let mut a = dot(s, &s.samples[0], x, y);
                if a.intersects(w, h) { return None; }
                for p in &s.samples[1..] {
                    let b = dot(s, p, x, y);
                    if b.intersects(w, h) || crosses(a, b, w, h) { return None; }
                    a = b;
                }
                (s.samples[0].x, s.samples[0].y)
            }
            Body::Image { rect, .. } => {
                if f64::from(rect.x0) < x + w && f64::from(rect.x1) > x
                    && f64::from(rect.y0) < y + h && f64::from(rect.y1) > y { return None; }
                rect.center()
            }
            Body::Unknown { .. } => continue, // never admitted by the clipboard
        };
        let key = (item.bounds.y0, (f64::from(point.0) - start.edge()).abs());
        if best.is_none_or(|(old, _)| key < old) { best = Some((key, point)); }
    }
    let (_, (px, py)) = best?;
    let limits = start.item_bounds(page.scroll_min());
    let center = |p: f32, size: f64, min: f64, end: f64| (f64::from(p) - size / 2.).clamp(min, (end - size).max(0.));
    let checked = Viewport::with_offset(view.scale(), center(px, w, limits.x0.into(), limits.x1.into()),
        center(py, h, limits.y0.into(), limits.y1.into())).ok()?;
    Some(PasteLanding { submitted: spec, point: (px, py), checked })
}

#[derive(Clone, Copy)]
struct Dot { x: f64, y: f64, r: f64 }

fn dot(s: &Stroke, p: &Sample, x: f64, y: f64) -> Dot {
    Dot { x: f64::from(p.x) - x, y: f64::from(p.y) - y, r: f64::from(radius(s, p.p)) }
}

impl Dot {
    fn intersects(self, w: f64, h: f64) -> bool {
        let dx = self.x - self.x.clamp(0., w);
        let dy = self.y - self.y.clamp(0., h);
        dx * dx + dy * dy < self.r * self.r
    }
}

// A real pressure-varying segment sweeps a disk. Between crossings of the four
// edge lines its squared distance to the viewport minus squared radius is a
// quadratic. Inspect its endpoints and any interior minimum, not a bounding box.
fn crosses(a: Dot, b: Dot, w: f64, h: f64) -> bool {
    // Most hidden strokes stay entirely on one side. This rejects only;
    // overlapping boxes never establish visibility.
    if (a.x + a.r).max(b.x + b.r) <= 0. || (a.x - a.r).min(b.x - b.r) >= w
        || (a.y + a.r).max(b.y + b.r) <= 0. || (a.y - a.r).min(b.y - b.r) >= h { return false; }
    let (dx, dy, dr) = (b.x - a.x, b.y - a.y, b.r - a.r);
    let at = |t| Dot { x: a.x + dx * t, y: a.y + dy * t, r: a.r + dr * t };
    let mut cuts = [0., 1., 1., 1., 1., 1.];
    let mut n = 2;
    for (p, d, end) in [(a.x, dx, w), (a.y, dy, h)] {
        if d == 0. { continue; }
        for edge in [0., end] {
            let t = (edge - p) / d;
            if t > 0. && t < 1. {
                if at(t).intersects(w, h) { return true; }
                cuts[n] = t;
                n += 1;
            }
        }
    }
    cuts[..n].sort_unstable_by(f64::total_cmp);
    for pair in cuts[..n].windows(2) {
        let mid = at((pair[0] + pair[1]) * 0.5);
        let axis = |p: f64, d, m, end| {
            if m < 0. { (p, d) } else if m > end { (p - end, d) } else { (0., 0.) }
        };
        let (x, vx) = axis(a.x, dx, mid.x, w);
        let (y, vy) = axis(a.y, dy, mid.y, h);
        let curvature = vx * vx + vy * vy - dr * dr;
        if curvature > 0. {
            let t = (a.r * dr - x * vx - y * vy) / curvature;
            if t > pair[0] && t < pair[1] && at(t).intersects(w, h) { return true; }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Item, Rect};

    fn area() -> ViewSpec {
        ViewSpec { width: 100, height: 100, viewport: Viewport::with_offset(1., 400., 400.).unwrap() }
    }

    fn ink(id: Id, xy: &[(f32, f32)]) -> Item {
        Item::ink(id, id, Stroke { samples: xy.iter().map(|&(x, y)| Sample { x, y, p: 0.5 }).collect(),
            width_pt: 2., color: [1, 3, 5], highlighter: false })
    }

    #[test]
    fn limits38_landing_centres_far_copies_or_stops_at_the_signed_guard() {
        let start = crate::model::PageStyle::decode("dir=rtl;canvas=infinite").look().start;
        for (x,y,x0,y0) in [(-8000.,-50.,-8050.,-100.),(3090.,100.,3040.,50.),
            (-999990.,999990.,-1000000.,999900.), (999990.,-999990.,999900.,-1000000.)] {
            let mut page = Page::new(1);
            page.load(vec![ink(2, &[(x,y)])]);
            let landing = reveal(&page, &[2], area(), start).unwrap();
            assert_eq!(landing.checked, Viewport::with_offset(1.,x0,y0).unwrap());
        }
    }

    #[test]
    fn visible_segments_count_but_outlines_and_unrelated_ink_do_not() {
        let visible = |points: &[(f32, f32)]| {
            let mut page = Page::new(1);
            page.load(vec![ink(2, points), ink(3, &[(450., 450.)])]);
            reveal(&page, &[2], area(), WritingStart::LEFT).is_none()
        };
        assert!(visible(&[(360., 450.), (540., 450.)])); // no sample inside, crosses twice
        assert!(visible(&[(390., 409.), (409., 390.)])); // only the swept disk crosses the corner
        assert!(visible(&[(399.5, 460.)]));
        assert!(!visible(&[(390., 408.), (408., 390.)]));
        assert!(!visible(&[(350., 350.), (350., 540.), (540., 540.)]));
    }

    #[test]
    fn tie_uses_writing_start_and_lands_at_the_beginning_not_the_bounds_centre() {
        let mut page = Page::new(1);
        page.load(vec![ink(1, &[(840., 230.), (640., 100.)]), ink(2, &[(140., 230.), (300., 100.)])]);
        for (start, x) in [(WritingStart::LEFT, 90.), (WritingStart::RIGHT, 790.)] {
            for order in [[1, 2], [2, 1]] {
                let v = reveal(&page, &order, area(), start).unwrap();
                assert_eq!(v.submitted, area());
                assert_eq!(v.checked, Viewport::with_offset(1., x, 180.).unwrap());
            }
        }
        page.load(vec![Item::image(3, 3, 3, Rect::new((500., 380.), (650., 450.)))]);
        assert!(reveal(&page, &[3], area(), WritingStart::RIGHT).is_some()); // touches but no interior
        page.load(vec![Item::image(4, 4, 4, Rect::new((499., 380.), (650., 450.)))]);
        assert!(reveal(&page, &[4], area(), WritingStart::RIGHT).is_none());
    }
}
