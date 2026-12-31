//! Preview from a whole-page snapshot. Resolve the actual selection on
//! the editor owner, after draining preceding ink.
use super::{Page, PageEdit, Xform};
use crate::editor::{checked_bytes, display_ink, EditError, MAX_COORD, MAX_ROOM_ITEMS, MAX_STROKE_SAMPLES};
use crate::model::{ink_bounds, Body, Change, Edit, Look, Rect, GRID};
use crate::store::Op;

fn spacing(paper: Look) -> Option<f64> {
    paper.paper_guides().spacing_pt
}

// A long page can have a coarser f32 lattice than the ink codec. Keep
// every faithful move. Otherwise snap the same whole-line count
// directly to the coarsest destination pitch (not via the rounded GRID
// shift, which could be exactly halfway between two choices). This is only
// a proposal: crossing a power of two can make the samples incompatible.
fn guided_shift(page: &Page, ids: &[super::Id], dy: f32, step: f64, extent: f32) -> f32 {
    let pitch = extent.next_up() - extent;
    if pitch <= 1. / GRID { return dy; }
    let pitch = f64::from(pitch);
    let lines = (f64::from(dy) / step).round();
    let proposed = (lines * step / pitch).round() * pitch;
    let candidate = proposed as f32;
    if candidate == dy || f64::from(candidate) != proposed || (proposed / step).round() != lines {
        return dy;
    }
    for id in ids {
        let Some(item) = page.items.get(id) else { continue };
        if let Some(ink) = item.stroke() {
            if ink.samples.iter().any(|p| f64::from(p.y + dy) - f64::from(p.y) != f64::from(dy)) {
                return candidate;
            }
        } else if matches!(&item.body, Body::Image { more, .. } if more.is_empty()) {
            // Preserve accepted sub-grid rounding; only a refused picture needs a new shift.
            let moved = item.transformed(Xform::shift(0., dy));
            if !faithful_shift(&item.body, &moved.body, dy) { return candidate; }
        }
    }
    dy
}

// A newly admitted move must also carry both box edges exactly, including
// non-grid picture edges. Check both ways even for very small ordinates.
fn exact_edge(a: f32, b: f32, dy: f32) -> bool {
    let (a, b, d) = (f64::from(a), f64::from(b), f64::from(dy));
    b - a == d && a + d == b && b - d == a
}

// At a power-of-two boundary a nonzero f32 move can still flatten a
// segment or shrink a picture. Compare in f64 before publishing any change.
fn faithful_shift(before: &Body, after: &Body, dy: f32) -> bool {
    let delta = |a: f32, b: f32| f64::from(b) - f64::from(a);
    let dy = f64::from(dy);
    match (before, after) {
        (Body::Ink(a), Body::Ink(b)) => a.samples.len() == b.samples.len()
            && a.samples.iter().zip(&b.samples).all(|(p, q)| p.x == q.x && p.p == q.p && delta(p.y, q.y) == dy),
        (Body::Image { rect: a, .. }, Body::Image { rect: b, .. }) => {
            // Picture edges are not quantized. Allow sub-grid rounding on
            // each edge and on their span, never a collapsed rectangle.
            let top = delta(a.y0, b.y0);
            let bottom = delta(a.y1, b.y1);
            b.w() > 0. && b.h() > 0. && a.x0 == b.x0 && a.x1 == b.x1
                && [top - dy, bottom - dy, bottom - top].into_iter().all(|v| v.abs() < 1. / f64::from(GRID))
        }
        // A readable text box carries its geometry in the item, not the payload.
        (Body::Unknown { kind: super::text::KIND, .. }, _) => before == after,
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    at: f32,
    dy: f32,
    step: Option<f64>,
}

impl Room {
    pub fn pull(paper: Look, at: f32, end: f32, pt_per_dip: f32) -> Self {
        let step = spacing(paper);
        let delta = f64::from(end) - f64::from(at);
        let dy = if !(pt_per_dip > 0.) || delta.abs() < 6. * f64::from(pt_per_dip) {
            0.
        } else {
            step.map_or(delta, |s| (delta / s).round() * s) as f32
        };
        Self { at, dy, step }
    }

    pub fn at(self) -> f32 { self.at }
    pub fn distance(self) -> f32 { self.dy }
    pub fn lines(self) -> Option<i32> { self.step.map(|s| (f64::from(self.dy) / s).round() as i32) }

    /// Never split a stroke, picture or text box that crosses the line.
    pub fn moves(self, b: Rect) -> bool {
        f64::from(b.y0).midpoint(f64::from(b.y1)) > f64::from(self.at)
    }

    /// Only call with complete, same-revision bounds. None means show the band alone.
    pub fn preview(self, bounds: impl Iterator<Item = Rect>, edge: f32) -> Option<Self> {
        if self.dy == 0. { return Some(self); }
        let mut stationary = f32::NEG_INFINITY;
        let mut top = f32::INFINITY;
        let mut bottom = f32::NEG_INFINITY;
        let mut count = 0;
        for b in bounds {
            if self.moves(b) {
                count += 1;
                if count > MAX_ROOM_ITEMS { return None; }
                top = top.min(b.y0);
                bottom = bottom.max(b.y1);
            } else {
                stationary = stationary.max(b.y1);
            }
        }
        if count == 0 { return None; }
        let dy = self.shift(stationary, top, edge).0;
        if dy > 0. && bottom + dy > MAX_COORD { return None; }
        // Even on blank paper a move into a coarser range may lose part of
        // the shift. Show the band alone; only the owner has every sample.
        let extent = (top + dy).abs().max((bottom + dy).abs());
        if extent.next_up() - extent > 1. / GRID { return None; }
        Some(Self { dy, ..self })
    }

    fn shift(self, stationary: f32, top: f32, edge: f32) -> (f32, f32) {
        let on_grid = |d: f32| (d * GRID).round() / GRID;
        let mut dy = on_grid(self.dy);
        let mut safe_up = f32::INFINITY;
        if dy < 0. {
            // Subtract a rounding guard: translated f32 samples have bounds
            // recomputed from their radii. Even a tangent is not empty room.
            let guard = 2. * f32::EPSILON * top.abs().max(1.);
            let gap = (top - (stationary + guard).max(edge)).max(0.);
            safe_up = (gap * GRID).floor() / GRID;
            let limit = self.step.map_or(safe_up, |s| {
                let lines = (f64::from(gap) / s).floor();
                let delta = on_grid((lines * s) as f32);
                if delta <= safe_up { delta } else { on_grid(((lines - 1.) * s) as f32) }
            });
            dy = dy.max(-limit);
        }
        (dy, safe_up)
    }

    pub(super) fn plan(self, page: &Page, edge: f32) -> Result<Edit, EditError> {
        self.plan_with_shift(page, edge, None, &mut 0.)
    }

    // Return the accepted delta, including gap clamping and the exact
    // far-page snap. Never infer it from a rounded item rectangle.
    pub(crate) fn plan_with_shift(self, page: &Page, edge: f32, first_cut: Option<f32>, shift: &mut f32)
        -> Result<Edit, EditError>
    {
        if !page.loaded { return Err(EditError::NoPage); }
        if !self.at.is_finite() || !self.dy.is_finite() { return Err(EditError::InvalidInk); }
        if self.dy == 0. { return Ok(vec![]); }
        let mut ids = Vec::new();
        let mut stationary = f32::NEG_INFINITY;
        let mut top = f32::INFINITY;
        let mut bottom = f32::NEG_INFINITY;
        let mut bytes = 0;
        // Use the entire loaded index, including the tall band and off-screen
        // columns. An unlocatable item cannot safely be classified as above.
        for item in page.items.values() {
            let index = item.bounds;
            if index.is_empty() || ![index.x0, index.y0, index.x1, index.y1].into_iter().all(f32::is_finite) {
                return Err(EditError::InvalidInk);
            }
            // A conservative index is not the mark. Validate even stationary
            // ink: a hidden stroke can bound how far the others may move up.
            let b = match &item.body {
                Body::Ink(s) if s.samples.len() <= MAX_STROKE_SAMPLES => {
                    let actual = ink_bounds(display_ink(item).ok_or(EditError::InvalidInk)?);
                    if !index.contains(&actual) { return Err(EditError::InvalidInk); }
                    actual
                }
                Body::Image { rect, .. } if *rect == index && rect.w() > 0. && rect.h() > 0.
                    && [rect.x0, rect.x1, rect.y0, rect.y1].iter().all(|v| v.abs() <= MAX_COORD) => *rect,
                Body::Unknown { .. } if super::text::Document::read(item).is_some() => index,
                _ => return Err(EditError::InvalidInk),
            };
            if !self.moves(b) {
                stationary = stationary.max(b.y1);
            } else {
                // Transform rebuilds an ink index. Do not silently tighten a
                // wider stored box; it is safe only when its row stays untouched.
                if b != index { return Err(EditError::InvalidInk); }
                if ids.len() == MAX_ROOM_ITEMS { return Err(EditError::QueueFull); }
                // Translation preserves sample and payload sizes. Price the
                // borrowed originals before cloning any stroke geometry.
                bytes = checked_bytes(bytes, &[Op::PutItem { page: page.id, item: item.clone() }])?;
                ids.push(item.id);
                top = top.min(b.y0);
                bottom = bottom.max(b.y1);
            }
        }
        if ids.is_empty() {
            if let Some(y) = first_cut { *shift = self.shift(stationary, y, edge).0; }
            return Ok(vec![]);
        }
        // Like paste_shift, round the translation once, not the individual
        // marks. In particular a picture and its annotations stay together.
        // Use the same signed paper edge as a selection drag. On ordinary
        // pages this is zero; existing writing above zero stays reachable.
        let (mut dy, safe_up) = self.shift(stationary, top, edge);
        if dy > 0. && bottom + dy > MAX_COORD {
            return Err(EditError::PageTooLong);
        }
        if dy == 0. { return Ok(vec![]); }
        let original = dy;
        if let Some(step) = self.step {
            let extent = (top + dy).abs().max((bottom + dy).abs());
            dy = guided_shift(page, &ids, dy, step, extent);
            if -dy > safe_up { return Err(EditError::InvalidInk); }
            if dy > 0. && bottom + dy > MAX_COORD { return Err(EditError::PageTooLong); }
        }
        let count = ids.len();
        // Text is not lasso-selectable. Move the validated boxes separately
        // in this same atomic edit; never re-encode their style or future tail.
        let by = Xform::shift(0., dy);
        let (boxes, ids): (Vec<_>, Vec<_>) = ids.into_iter()
            .partition(|id| matches!(page.items[id].body, Body::Unknown { .. }));
        let action = PageEdit::Transform { ids, by };
        let (mut edit, _, _) = action.plan_selection(page, &[], || unreachable!("moves keep IDs"), MAX_ROOM_ITEMS)?;
        for id in boxes {
            let moved = page.items[&id].transformed(by);
            if moved.bounds == page.items[&id].bounds { return Ok(vec![]); }
            edit.push(page.change(id, Some(moved.into())));
        }
        // A tiny clamped blank-paper gap may round away at the far end
        // of a long f32 page. Never let a partial translation escape.
        if edit.len() != count { return Ok(vec![]); }
        for change in &edit {
            let Change::Item { before: Some(old), after: Some(item), .. } = change else { unreachable!("only a move") };
            if !faithful_shift(&old.body, &item.body, dy) { return Err(EditError::InvalidInk); }
            if dy != original && (!exact_edge(old.bounds.y0, item.bounds.y0, dy)
                || !exact_edge(old.bounds.y1, item.bounds.y1, dy)) {
                return Err(EditError::InvalidInk);
            }
            if dy > 0. && item.bounds.y1 > MAX_COORD { return Err(EditError::PageTooLong); }
            if dy < 0. && (item.bounds.y0 < edge || item.bounds.y0 <= stationary) { return Ok(vec![]); }
        }
        *shift = dy;
        Ok(edit)
    }
}
