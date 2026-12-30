//! A complete gesture in page points. Plan it on a scratch index; unchanged strokes stay shared.
use crate::editor::{EditError, MAX_COORD, MAX_ATOMIC_ITEMS};
use crate::model::{Body, Edit, Id, Item, Rect, Xform};
use crate::page::{Gather, Page};
use std::sync::Arc;

mod room;
pub use room::Room;

#[derive(Clone, Debug, PartialEq)]
pub enum PageEdit {
    Room(Room),
    Erase { path: Vec<(f32, f32)>, radius_pt: f32, whole: bool },
    Remember { ids: Vec<Id> },
    Cut { ids: Vec<Id> },
    Paste { dx: f32, dy: f32 },
    Delete { ids: Vec<Id> },
    Transform { ids: Vec<Id>, by: Xform },
    Recolor { ids: Vec<Id>, color: [u8; 3] },
    Duplicate { ids: Vec<Id>, dx: f32, dy: f32 },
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
    pub(crate) fn plan_items(self, page: &Page, clipboard: &[Arc<Item>], new_id: impl FnMut() -> Id)
        -> Result<(Edit, Vec<Id>, Vec<Arc<Item>>), EditError>
    {
        match self {
            Self::Room(room) => Ok((room.plan(page)?, vec![], vec![])),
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
            Self::Erase { .. } | Self::Room(_) => unreachable!("not a selection"),
            Self::Paste { .. } => {
                if clipboard.is_empty() { return Err(EditError::InvalidInk); }
                if clipboard.len() > MAX_ATOMIC_ITEMS { return Err(EditError::QueueFull); }
                selected.extend(clipboard.iter().enumerate());
                &[] // The original IDs need not exist on the destination page.
            }
            Self::Remember { ids } | Self::Cut { ids } | Self::Delete { ids }
                | Self::Transform { ids, .. } | Self::Recolor { ids, .. } | Self::Duplicate { ids, .. } => ids,
        };
        if ids.len() > limit { return Err(EditError::QueueFull); }
        selected.try_reserve_exact(ids.len()).map_err(|_| EditError::QueueFull)?;
        for (index, id) in ids.iter().enumerate() {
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
            selected.push((index, item));
        }
        selected.sort_by_key(|(_, i)| (i.z, i.id));
        if selected.windows(2).any(|p| p[0].1.id == p[1].1.id) { return Err(EditError::InvalidInk); }
        if matches!(self, Self::Remember { .. } | Self::Cut { .. } | Self::Duplicate { .. }) {
            if selected.is_empty() { return Err(EditError::InvalidInk); }
            remembered.try_reserve_exact(ids.len()).map_err(|_| EditError::QueueFull)?;
            remembered.extend(selected.iter().map(|(_, item)| Arc::clone(item)));
        }
        if matches!(self, Self::Remember { .. } | Self::Cut { .. }) { return Ok((vec![], copies, remembered)); }
        let mut z = 0;
        if matches!(self, Self::Duplicate { .. } | Self::Paste { .. }) {
            copies.resize(selected.len(), 0);
            z = page.stacking_base();
        }
        let mut edit = Vec::with_capacity(selected.len());
        for (index, item) in selected {
            let after = match self {
                Self::Delete { .. } => { edit.push(page.change(item.id, None)); continue; }
                Self::Transform { by, .. } => item.transformed(by),
                Self::Recolor { color, .. } => {
                    if item.stroke().is_none() { continue; }
                    let mut out = (**item).clone();
                    if let Body::Ink(s) = &mut out.body { s.color = color; }
                    out
                }
                Self::Duplicate { dx, dy, .. } | Self::Paste { dx, dy } => {
                    z = z.checked_add(1).ok_or(EditError::ZOrderExhausted)?;
                    let mut out = item.transformed(Xform::shift(dx, dy));
                    out.z = z;
                    out.id = new_id();
                    copies[index] = out.id;
                    out
                }
                Self::Remember { .. } | Self::Cut { .. } | Self::Erase { .. } | Self::Room(_) => unreachable!(),
            };
            if after != **item { edit.push(page.change(after.id, Some(Arc::new(after)))); }
        }
        Ok((edit, copies, remembered))
    }
}
