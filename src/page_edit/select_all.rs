//! Whole-page selection is a read on the editor owner, never a very large lasso.
use crate::demo_bridge::{MAX_DEMO_STROKE_WIDTH_PT, MAX_VISIBLE_SAMPLES, MAX_VISIBLE_STROKE_SAMPLES};
use crate::editor::{checked_bytes, display_ink, EditError, MAX_ATOMIC_ITEMS, MAX_STROKE_SAMPLES};
use crate::model::{ink_bounds, Body, Id};
use crate::page::Page;
use crate::store::Op;

pub(super) fn ids(page: &Page) -> Result<Vec<Id>, EditError> {
    if !page.loaded { return Err(EditError::NoPage); }
    let mut ids = Vec::new();
    let mut bytes = 0;
    let mut samples = 0;
    for item in page.items.values() {
        match &item.body {
            Body::Unknown { .. } => continue,
            Body::Image { asset, rect, more } => {
                if !page.pictures.contains_key(asset) { return Err(EditError::PictureLimit); }
                // A visible picture with extension data cannot be copied or moved safely.
                if !more.is_empty() || rect.w() <= 0. || rect.h() <= 0. || item.bounds != *rect
                    || ![rect.x0, rect.x1, rect.y0, rect.y1].iter().all(|v| v.abs() <= crate::editor::MAX_COORD)
                { return Err(EditError::InvalidInk); }
            }
            Body::Ink(s) => {
                if s.samples.len() > MAX_STROKE_SAMPLES.min(MAX_VISIBLE_STROKE_SAMPLES) {
                    return Err(EditError::StrokeFull);
                }
                // Off-screen ink must also meet the frame's tighter width and index bounds.
                if display_ink(item).is_none() || s.width_pt > MAX_DEMO_STROKE_WIDTH_PT
                    || !item.bounds.contains(&ink_bounds(s))
                { return Err(EditError::InvalidInk); }
                samples += s.samples.len();
            }
        }
        if ids.len() == MAX_ATOMIC_ITEMS { return Err(EditError::QueueFull); }
        // Price the originals as one move or undo, without copying sample buffers.
        bytes = checked_bytes(bytes, &[Op::PutItem { page: page.id, item: item.clone() }])?;
        ids.push(item.id);
    }
    if samples > MAX_VISIBLE_SAMPLES { return Err(EditError::StrokeFull); }
    ids.sort_unstable_by_key(|id| (page.items[id].z, *id));
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ink::{Sample, Stroke};
    use crate::model::{Item, Rect};

    fn marks(n: usize, samples: usize) -> Page {
        let mut page = Page::new(1);
        page.load((1..=n as Id).map(|id| Item::ink(id, id, Stroke {
            samples: vec![Sample { x: 4., y: 8., p: 0.5 }; samples],
            color: [0; 3], width_pt: 2., highlighter: false,
        })).collect());
        page.loaded = true;
        page
    }

    #[test]
    fn ignores_future_items_but_never_skips_an_unavailable_picture() {
        let mut page = marks(1, 1);
        let r = Rect::new((10., 9000.), (20., 9020.));
        let future = Item { shape: None, id: 2, z: 2, bounds: r, body: Body::Unknown { kind: 8, asset: None, data: vec![1] } };
        page.load(vec![future]);
        assert_eq!(ids(&page), Ok(vec![1]));
        page.load(vec![Item::image(3, 3, 99, r)]);
        assert_eq!(ids(&page), Err(EditError::PictureLimit));
    }

    #[test]
    fn refuses_ink_outside_the_frame_width_or_stored_bounds() {
        for width_pt in [MAX_DEMO_STROKE_WIDTH_PT + 1., 2.] {
            let mut page = marks(1, 1);
            let mut ink = Item::ink(2, 2, Stroke {
                samples: vec![Sample { x: 200., y: 9000., p: 0.5 }],
                color: [255; 3], width_pt, highlighter: false,
            });
            if width_pt == 2. { ink.bounds.y1 = 9000.; }
            assert!(display_ink(&ink).is_some());
            page.load(vec![ink]);
            assert_eq!(ids(&page), Err(EditError::InvalidInk));
        }
    }

    #[test]
    fn refuses_item_byte_and_sample_overflow_without_a_prefix() {
        assert_eq!(ids(&marks(MAX_ATOMIC_ITEMS, 1)).unwrap().len(), MAX_ATOMIC_ITEMS);
        assert_eq!(ids(&marks(MAX_ATOMIC_ITEMS + 1, 1)), Err(EditError::QueueFull));
        assert_eq!(ids(&marks(1, MAX_VISIBLE_STROKE_SAMPLES + 1)), Err(EditError::StrokeFull));
        let n = MAX_VISIBLE_SAMPLES / MAX_VISIBLE_STROKE_SAMPLES;
        assert_eq!(ids(&marks(n + 1, MAX_VISIBLE_STROKE_SAMPLES)), Err(EditError::StrokeFull));
        assert_eq!(ids(&marks(192, MAX_VISIBLE_STROKE_SAMPLES)), Err(EditError::QueueFull));
    }
}
