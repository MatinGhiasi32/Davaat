//! Transient, page-space selection. No item or history mutation here.
use crate::model::{Body, Id, Rect, WritingStart, Xform};
use crate::page::Page;

#[derive(Debug, PartialEq)]
pub struct Selection {
    pub ids: Vec<Id>,
    pub bounds: Rect,
    pub has_picture: bool,
}

// A pen can't loop outside the canvas. Check just inside all four corners,
// keeping at least 80% of each side even on a tiny picture.
fn circled(polygon: &[(f32, f32)], r: Rect) -> bool {
    let dx = (r.w() * 0.1).min(12.0);
    let dy = (r.h() * 0.1).min(12.0);
    [r.x0 + dx, r.x1 - dx].into_iter().all(|x|
        [r.y0 + dy, r.y1 - dy].into_iter().all(|y| crate::ink::inside(polygon, x, y)))
}

impl Selection {
    pub fn lasso(page: &Page, path: &[(f32, f32)]) -> Option<Self> {
        if !(3..=super::MAX_DRAFT_SAMPLES).contains(&path.len())
            || path.iter().any(|&(x, y)| super::check_page_point(x.into(), y.into()).is_err())
        { return None; }
        // Bound the polygon work per ink segment, retaining the last sample at closure.
        let step = path.len().div_ceil(256);
        let mut polygon: Vec<_> = path.iter().copied().step_by(step).collect();
        if polygon.last() != path.last() { polygon.push(path[path.len() - 1]); }
        let mut ids = page.lasso(&polygon);
        // A loop around writing must leave its background alone unless it
        // reaches all four corners. On a picture alone a loop around the
        // middle is enough, even when the picture is larger than the screen.
        let mut middle = None;
        ids.retain(|id| match page.items[id].body {
            Body::Image { asset, rect, .. } if page.pictures.contains_key(&asset) => {
                // Page::lasso has already checked that the centre is inside.
                middle = middle.max(Some((page.items[id].z, *id)));
                circled(&polygon, rect)
            }
            Body::Image { .. } => false,
            _ => true, // Page::lasso already excludes unknown items.
        });
        if ids.is_empty() {
            if let Some((_, id)) = middle { ids.push(id); }
        }
        Self::from_ids(page, ids)
    }

    pub(crate) fn from_ids(page: &Page, ids: Vec<Id>) -> Option<Self> {
        if ids.is_empty() { return None; }
        let has_picture = ids.iter().any(|id| matches!(page.items[id].body, Body::Image { .. }));
        let bounds = page.bounds_of(&ids.iter().copied().collect());
        Some(Self { ids, bounds, has_picture })
    }

    /// Fixed screen padding leaves room to grab even a single dot at low zoom.
    pub fn outline(&self, pt_per_dip: f32) -> Rect { self.bounds.grow(12.0 * pt_per_dip) }

    /// Outside starts a fresh loop. A tap inside the box leaves it selected. Project
    /// handle travel onto the diagonal, fixing the opposite corner of the actual ink.
    pub fn drag(&self, path: &[(f32, f32)], pt_per_dip: f32) -> Option<Xform> {
        self.drag_in(path, pt_per_dip, (0., 0.))
    }

    pub fn drag_in(&self, path: &[(f32, f32)], pt_per_dip: f32, min: (f64, f64)) -> Option<Xform> {
        self.drag_with_limits(path, pt_per_dip, WritingStart::LEFT.item_bounds(min))
    }

    pub fn drag_with_limits(&self, path: &[(f32, f32)], pt_per_dip: f32, limits: Rect) -> Option<Xform> {
        let &(x, y) = path.first()?;
        let &(end_x, end_y) = path.last()?;
        let r = self.outline(pt_per_dip);
        let handle = (x - r.x1).abs().max((y - r.y1).abs()) <= 10.0 * pt_per_dip;
        if !handle && !r.has(x, y) { return None; }
        let (dx, dy) = (end_x - x, end_y - y);
        if dx.hypot(dy) < 2.0 * pt_per_dip { return Some(Xform::ID); }
        let b = self.bounds;
        // Preserve the familiar stop on ordinary pages. An already-overhanging
        // group must never snap back to an edge at the start of a drag.
        if !handle {
            let right = (limits.x1 - b.x1).max(0.0);
            let left = (limits.x0 - b.x0).min(0.);
            let top = (limits.y0 - b.y0).min(0.);
            return Some(Xform::shift(dx.clamp(left, right), dy.clamp(top, (limits.y1 - b.y1).max(0.))));
        }
        let (w, h) = (b.w(), b.h());
        let diag2 = (w * w + h * h).max(0.001);
        // Round the maximum scale inward, not the offset. This keeps the
        // opposite corner fixed even when the grip reaches a page edge.
        let room = |lo: f32, hi: f32, end: f32| {
            let lo = f64::from(lo);
            (f64::from(end) - lo) / (f64::from(hi) - lo).max(0.001)
        };
        let max = room(b.x0, b.x1, limits.x1).min(room(b.y0, b.y1, limits.y1)).clamp(1., 10.);
        let widest = if f64::from(max as f32) > max { (max as f32).next_down() } else { max as f32 };
        let scale = (1.0 + (dx * w + dy * h) / diag2).clamp(0.1, widest);
        // At minimum Surface zoom 2,400 pt occupies 1,600 px, leaving room
        // to circle a picture again. Don't shrink a larger group on a grow gesture.
        let scale = if self.has_picture { scale.min((2400.0 / w.max(h)).max(1.0)) } else { scale };
        let anchor = |lo: f32| f64::from(lo) - f64::from(lo) * f64::from(scale);
        Some(Xform { sx: scale, sy: scale, dx: anchor(b.x0), dy: anchor(b.y0) })
    }

    /// Centre the group on the visible page. Snap the *translation*, not each
    /// item, so ink and pictures move together on the stored sample grid.
    pub fn paste_shift(bounds: Rect, view: Rect) -> Option<Xform> {
        Self::paste_on(bounds, view, WritingStart::LEFT)
    }

    pub fn paste_on(bounds: Rect, view: Rect, paper: WritingStart) -> Option<Xform> {
        let limits = paper.item_bounds((view.x0.min(0.).into(), view.y0.min(0.).into()));
        fn shift(lo: f32, hi: f32, start: f32, end: f32, floor: f32, limit: f32) -> Option<f32> {
            use crate::model::GRID;
            let start = start.max(floor);
            let end = end.min(limit);
            // A transfer across the origin can approach two million points.
            // Round a single representable translation *inside* the interval.
            let grid = f64::from(GRID);
            let mut min = f64::from(floor) - f64::from(lo);
            let mut max = f64::from(limit) - f64::from(hi);
            // Far ink's f32 box may have rounded inward by half a pitch.
            // Its radius is recomputed at the destination. Leave clearance
            // when possible, without excluding an exact fit.
            let far = lo.abs().max(hi.abs());
            let pitch = f64::from(far.next_up() - far);
            if pitch > 1. / grid && max - min > 4. * pitch {
                min += pitch / 2.;
                max -= pitch / 2.;
            }
            let min = (min * grid).ceil() / grid;
            let max = (max * grid).floor() / grid;
            let min = if f64::from(min as f32) < min { (min as f32).next_up() } else { min as f32 };
            let max = if f64::from(max as f32) > max { (max as f32).next_down() } else { max as f32 };
            if start >= end || min > max { return None; }
            let middle = (f64::from(start) + f64::from(end) - f64::from(lo) - f64::from(hi)) * 0.5;
            Some((((middle * grid).round() / grid) as f32).clamp(min, max))
        }
        let dx = shift(bounds.x0, bounds.x1, view.x0, view.x1, limits.x0, limits.x1)?;
        let dy = shift(bounds.y0, bounds.y1, view.y0, view.y1, limits.y0, limits.y1)?;
        Some(Xform::shift(dx, dy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ink::{Sample, Stroke};
    use crate::model::Item;

    #[test]
    fn loop_only_selects_enclosed_ink_and_tap_clears() {
        let mut page = Page::new(1);
        let ink = |id, x| Item::ink(id, id, Stroke {
            samples: vec![Sample { x, y: 4.0, p: 0.5 }], color: [1, 2, 3], width_pt: 2.0, highlighter: false,
        });
        page.load(vec![ink(2, 4.0), ink(3, 10.0), ink(4, 20.0), Item::image(5, 5, 6, Rect::new((2., 2.), (6., 6.)))]);
        let s = Selection::lasso(&page, &[(0., 0.), (12., 0.), (12., 8.), (0., 8.)]).unwrap();
        assert_eq!(s.ids, [2, 3]);
        assert_eq!(s.bounds, Rect::new((3., 3.), (11., 5.)));
        assert_eq!(Selection::lasso(&page, &[(4., 4.)]), None);
    }

    #[test]
    fn heading395_drag_uses_pinned_y_without_opening_a_horizontal_overhang() {
        let bounds = Rect::new((10., 20.), (110., 80.));
        let selection = Selection { ids: vec![1], bounds, has_picture: false };
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            let min = start.edit_min((-12., 0.), Some(-117.));
            let limits = start.item_bounds(min);
            let by = selection.drag_with_limits(&[bounds.center(), (-500., -500.)], 1., limits).unwrap();
            let result = by.rect(bounds);
            assert_eq!((result.x0, result.y0), (-12., -117.));
            assert_eq!(start.edit_min((-12., -500.), Some(-117.)), (-12., -500.));
            assert_eq!(start.edit_min((-12., 0.), None), (-12., 0.));
        }
    }

    #[test]
    fn tiny_picture_still_needs_a_loop_around_most_of_it() {
        let tiny = Rect::new((0., 0.), (4., 2.));
        assert!(circled(&[(0.1, 0.1), (3.9, 0.1), (3.9, 1.9), (0.1, 1.9)], tiny));
        assert!(!circled(&[(1., 0.5), (3., 0.5), (3., 1.5), (1., 1.5)], tiny));
    }

    #[test]
    fn paste_centres_on_visible_page_and_clamps_the_whole_group_at_edges() {
        let bounds = Rect::new((10., 20.), (110., 80.));
        let view = Rect::new((300., 400.), (700., 600.));
        let paste = |v| Selection::paste_shift(bounds, v).unwrap().rect(bounds);
        assert_eq!(paste(view).center(), view.center());
        assert_eq!(paste(Rect::new((0., 0.), (40., 20.))), Rect::new((0., 0.), (100., 60.)));
        let bottom = Rect::new((3060., 999990.), (3400., 1000000.));
        let placed = paste(bottom);
        assert_eq!((placed.x1, placed.y1), (3072., 1000000.));
        assert!(placed.intersects(&bottom));
        assert!(Selection::paste_shift(Rect::new((0., 0.), (3073., 1.)), view).is_none());
    }

    #[test]
    fn move_tap_and_proportional_resize_use_the_visible_handle() {
        let s = Selection { ids: vec![1], bounds: Rect::new((20., 30.), (60., 50.)), has_picture: false };
        assert_eq!(s.drag(&[(20., 30.), (22., 26.)], 0.5), Some(Xform::shift(2., -4.)));
        assert_eq!(s.drag(&[(20., 30.), (20.5, 30.)], 0.5), Some(Xform::ID));
        assert_eq!(s.drag(&[(0., 0.), (20., 30.)], 0.5), None);
        // Never past the left or top edge of the page, even for ink that already touches it.
        assert_eq!(s.drag(&[(60., 50.), (1., 2.)], 0.5), Some(Xform::shift(-20., -30.)));
        let edge = Selection { ids: vec![1], bounds: Rect::new((-1., -1.), (30., 30.)), has_picture: false };
        assert_eq!(edge.drag(&[(20., 20.), (5., 25.)], 0.5), Some(Xform::shift(0., 5.)));
        // Nor past the right edge, by moving or enlarging.
        let right = Selection { ids: vec![1], bounds: Rect::new((3000., 30.), (3060., 60.)), has_picture: false };
        assert_eq!(right.drag(&[(3000., 40.), (3070., 50.)], 0.5), Some(Xform::shift(12., 10.)));
        assert!(right.drag(&[(3066., 66.), (3200., 200.)], 0.5).unwrap().rect(right.bounds).x1 <= 3072.01);
        let t = s.drag(&[(66., 56.), (106., 76.)], 0.5).unwrap();
        assert_eq!(t.rect(s.bounds), Rect::new((20., 30.), (100., 70.)));
        assert_eq!(s.drag(&[(66., 56.), (-20., -30.)], 0.5).unwrap().sx, 0.1);
    }
}
