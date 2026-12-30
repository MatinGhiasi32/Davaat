//! A complete gesture in page points. Plan it on a scratch index; unchanged strokes stay shared.
use crate::editor::{EditError, MAX_COORD, MAX_ATOMIC_ITEMS};
use crate::model::{Body, Edit, Id, Item, Rect, Xform};
use crate::page::{Gather, Page};
use std::sync::Arc;

mod room;
mod select_all;
pub use room::Room;

#[derive(Clone, Debug, PartialEq)]
pub enum PageEdit {
    // Ordinary ink, allocated and admitted together, like a paste without a clipboard.
    Shape(Vec<crate::ink::Stroke>),
    Room(Room),
    Erase { path: Vec<(f32, f32)>, radius_pt: f32, whole: bool },
    SelectAll,
    Duplicate { ids: Vec<Id>, dx: f32, dy: f32 },
    Remember { ids: Vec<Id> },
    Cut { ids: Vec<Id> },
    Paste { dx: f32, dy: f32 },
    Delete { ids: Vec<Id> },
    Transform { ids: Vec<Id>, by: Xform },
    Recolor { ids: Vec<Id>, color: [u8; 3] },
}

// Every segment and its radius fit inside this box. Index nearby ink once so
// a short rub doesn't walk a whole dense band for every point. A broad gesture
// can keep using the full index instead of allocating another large one.
fn erase_candidates(page: &Page, path: &[(f32, f32)], radius: f32) -> Option<Page> {
    // A tap or one or two movements is cheaper on the existing index.
    if path.len() <= 3 { return None; }
    let area = path.iter().fold(Rect::EMPTY, |r, &p| r.union(&Rect::new(p, p))).grow(radius);
    // One bounded pass: borrow first, before paying for a second index that
    // would exceed the cap or duplicate the entire page (including previews).
    let candidates: Vec<_> = page.near(area).take(MAX_ATOMIC_ITEMS + 1).collect();
    if candidates.len() > MAX_ATOMIC_ITEMS || candidates.len() == page.items.len() { return None; }
    let mut local = Page::new(page.id);
    for item in candidates {
        local.apply(&[local.change(item.id, Some(item.clone()))]);
    }
    Some(local)
}

impl PageEdit {
    // The new clipboard is staged alongside the edit, not published until success.
    pub(crate) fn plan(self, page: &mut Page, clipboard: &[Arc<Item>], mut new_id: impl FnMut() -> Id)
        -> Result<(Edit, Vec<Id>, Vec<Arc<Item>>), EditError>
    {
        let Self::Erase { path, radius_pt, whole } = &self else {
            let result = self.plan_items(page, clipboard, new_id)?;
            page.apply(&result.0);
            return Ok(result);
        };
        let mut changes = Gather::default();
        if path.is_empty() || path.len() > crate::demo_view::MAX_DRAFT_SAMPLES
            || !(*radius_pt > 0.0 && *radius_pt <= MAX_COORD)
            || !path.iter().all(|(x, y)| x.abs() <= MAX_COORD && y.abs() <= MAX_COORD)
        { return Err(EditError::InvalidInk); }
        let mut local = erase_candidates(page, path, *radius_pt);
        let scratch = local.as_mut().unwrap_or(page);
        let mut from = path[0];
        // A tap is a single zero-length segment.
        let segments = if path.len() == 1 { &path[..] } else { &path[1..] };
        for &to in segments {
            let part = scratch.erase(from, to, *radius_pt, *whole, &mut new_id);
            if part.len() > MAX_ATOMIC_ITEMS { return Err(EditError::QueueFull); }
            scratch.apply(&part);
            changes.add(part);
            from = to;
        }
        let edit = changes.finish();
        // Admission must still see the entire page, including untouched items.
        if local.is_some() { page.apply(&edit); }
        Ok((edit, vec![], vec![]))
    }

    // Unlike successive eraser segments, a selection needs only the original items.
    pub(crate) fn plan_items(self, page: &Page, clipboard: &[Arc<Item>], mut new_id: impl FnMut() -> Id)
        -> Result<(Edit, Vec<Id>, Vec<Arc<Item>>), EditError>
    {
        match self {
            Self::SelectAll => Ok((vec![], select_all::ids(page)?, vec![])),
            Self::Room(room) => Ok((room.plan(page)?, vec![], vec![])),
            Self::Shape(strokes) => {
                if strokes.is_empty() { return Err(EditError::InvalidInk); }
                if strokes.len() > MAX_ATOMIC_ITEMS { return Err(EditError::QueueFull); }
                let mut edit = Vec::with_capacity(strokes.len());
                let mut z = page.stacking_base();
                let (left, top) = page.scroll_min();
                let mut remaining = crate::demo_view::MAX_DRAFT_SAMPLES;
                for stroke in strokes {
                    // Validate before Item::ink clamps pressure. A complete shape
                    // fits the same sample budget as one ordinary pen gesture.
                    if stroke.samples.is_empty() || stroke.samples.len() > remaining
                        || !(stroke.width_pt > 0. && stroke.width_pt <= crate::demo_bridge::MAX_DEMO_STROKE_WIDTH_PT)
                        || !stroke.samples.iter().all(|p| p.x.abs() <= MAX_COORD && p.y.abs() <= MAX_COORD
                            && (0. ..=1.).contains(&p.p))
                    { return Err(EditError::InvalidInk); }
                    remaining -= stroke.samples.len();
                    z = z.checked_add(1).ok_or(EditError::ZOrderExhausted)?;
                    let item = Item::ink(new_id(), z, stroke);
                    if item.bounds.x0 < left as f32 || item.bounds.y0 < top as f32
                        || item.bounds.x1 > crate::demo_view::PAGE_WIDTH_PT as f32 || item.bounds.y1 > MAX_COORD
                    { return Err(EditError::InvalidInk); }
                    edit.push(page.change(item.id, Some(Arc::new(item))));
                }
                Ok((edit, vec![], vec![]))
            }
            action => action.plan_selection(page, clipboard, new_id, MAX_ATOMIC_ITEMS),
        }
    }

    fn plan_selection(self, page: &Page, clipboard: &[Arc<Item>], mut new_id: impl FnMut() -> Id, limit: usize)
        -> Result<(Edit, Vec<Id>, Vec<Arc<Item>>), EditError>
    {
        let mut copies = Vec::new();
        let mut remembered = Vec::new();
        let mut selected = Vec::new();
        let ids: &[Id] = match &self {
            Self::Erase { .. } | Self::Room(_) | Self::Shape(_) | Self::SelectAll => unreachable!("not a selection edit"),
            Self::Paste { .. } => {
                if clipboard.is_empty() { return Err(EditError::InvalidInk); }
                if clipboard.len() > MAX_ATOMIC_ITEMS { return Err(EditError::QueueFull); }
                selected.extend(clipboard);
                &[] // The original IDs need not exist on the destination page.
            }
            Self::Remember { ids } | Self::Cut { ids } | Self::Delete { ids }
                | Self::Duplicate { ids, .. }
                | Self::Transform { ids, .. } | Self::Recolor { ids, .. } => ids,
        };
        if ids.len() > limit { return Err(EditError::QueueFull); }
        selected.try_reserve_exact(ids.len()).map_err(|_| EditError::QueueFull)?;
        for id in ids {
            let item = page.items.get(id).ok_or(EditError::InvalidInk)?;
            match &item.body {
                Body::Ink(_) => {}
                Body::Image { asset, more, .. } if more.is_empty() && page.pictures.contains_key(asset) => {
                    if matches!(self, Self::Transform { by, .. } if by.sx != by.sy || by.sx <= 0.) {
                        return Err(EditError::InvalidInk);
                    }
                }
                _ => return Err(EditError::InvalidInk),
            }
            selected.push(item);
        }
        selected.sort_by_key(|i| (i.z, i.id));
        if selected.windows(2).any(|p| p[0].id == p[1].id) { return Err(EditError::InvalidInk); }
        if matches!(self, Self::Remember { .. } | Self::Cut { .. }) {
            if selected.is_empty() { return Err(EditError::InvalidInk); }
            remembered.try_reserve_exact(ids.len()).map_err(|_| EditError::QueueFull)?;
            remembered.extend(selected.into_iter().cloned());
            return Ok((vec![], copies, remembered));
        }
        let mut z = 0;
        if matches!(self, Self::Paste { .. } | Self::Duplicate { .. }) {
            copies.reserve_exact(selected.len());
            z = page.stacking_base();
        }
        let mut edit = Vec::with_capacity(selected.len());
        for item in selected {
            let after = match self {
                Self::Delete { .. } => { edit.push(page.change(item.id, None)); continue; }
                Self::Transform { by, .. } => item.transformed(by),
                Self::Recolor { color, .. } => {
                    if item.stroke().is_none() { continue; }
                    let mut out = (**item).clone();
                    if let Body::Ink(s) = &mut out.body { s.color = color; }
                    out
                }
                Self::Paste { dx, dy } | Self::Duplicate { dx, dy, .. } => {
                    z = z.checked_add(1).ok_or(EditError::ZOrderExhausted)?;
                    let mut out = item.transformed(Xform::shift(dx, dy));
                    out.z = z;
                    out.id = new_id();
                    copies.push(out.id);
                    out
                }
                Self::SelectAll | Self::Remember { .. } | Self::Cut { .. } | Self::Erase { .. } | Self::Room(_) | Self::Shape(_) => unreachable!(),
            };
            if after != **item { edit.push(page.change(after.id, Some(Arc::new(after)))); }
        }
        Ok((edit, copies, remembered))
    }
}
