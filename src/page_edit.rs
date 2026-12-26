//! A complete gesture in page points. Plan it on a scratch index; unchanged strokes stay shared.
use crate::editor::{EditError, MAX_COORD, MAX_ATOMIC_ITEMS};
use crate::model::{Body, Edit, Id, Xform};
use crate::page::{Gather, Page};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum PageEdit {
    Erase { path: Vec<(f32, f32)>, radius_pt: f32, whole: bool },
    Delete { ids: Vec<Id> },
    Transform { ids: Vec<Id>, by: Xform },
    Recolor { ids: Vec<Id>, color: [u8; 3] },
    Duplicate { ids: Vec<Id>, dx: f32, dy: f32 },
}

impl PageEdit {
    pub(crate) fn plan(self, page: &mut Page, mut new_id: impl FnMut() -> Id) -> Result<(Edit, Vec<Id>), EditError> {
        let mut changes = Gather::default();
        let mut copies = Vec::new();
        let ids = match &self {
            Self::Erase { path, radius_pt, whole } => {
                if path.is_empty() || path.len() > crate::demo_view::MAX_DRAFT_SAMPLES
                    || !(*radius_pt > 0.0 && *radius_pt <= MAX_COORD)
                    || !path.iter().all(|(x, y)| x.abs() <= MAX_COORD && y.abs() <= MAX_COORD)
                { return Err(EditError::InvalidInk); }
                let mut from = path[0];
                // A tap is a single zero-length segment.
                let segments = if path.len() == 1 { &path[..] } else { &path[1..] };
                for &to in segments {
                    let part = page.erase(from, to, *radius_pt, *whole, &mut new_id);
                    if part.len() > MAX_ATOMIC_ITEMS { return Err(EditError::QueueFull); }
                    page.apply(&part);
                    changes.add(part);
                    from = to;
                }
                return Ok((changes.finish(), copies));
            }
            Self::Delete { ids } | Self::Transform { ids, .. } | Self::Recolor { ids, .. }
                | Self::Duplicate { ids, .. } => ids,
        };
        if ids.len() > MAX_ATOMIC_ITEMS { return Err(EditError::QueueFull); }
        let mut selected = Vec::with_capacity(ids.len());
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
        let mut z = 0;
        if matches!(self, Self::Duplicate { .. }) {
            copies.resize(ids.len(), 0);
            z = page.items.values().map(|i| i.z).max().unwrap_or(0).max(0);
        }
        let mut edit = Vec::with_capacity(ids.len());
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
                Self::Duplicate { dx, dy, .. } => {
                    z = z.checked_add(1).ok_or(EditError::ZOrderExhausted)?;
                    let mut out = item.transformed(Xform::shift(dx, dy));
                    out.z = z;
                    out.id = new_id();
                    copies[index] = out.id;
                    out
                }
                Self::Erase { .. } => unreachable!(),
            };
            if after != **item { edit.push(page.change(after.id, Some(Arc::new(after)))); }
        }
        page.apply(&edit);
        Ok((edit, copies))
    }
}
