//! The writer owns the whole picture transaction. Publish the matching page and
//! history change only on its success; the asset survives undo until clean close.
use super::*;
use crate::image_asset::{Picture, MIME, PAGE_IMAGES, PAGE_PIXELS};
use crate::model::Rect;

pub(super) fn count(page: &Page) -> usize {
    page.items.values().filter(|i| matches!(i.body, Body::Image { .. })).count()
}

// Copies share one decoded asset. Drop only unreferenced buffers before loading
// a new one; undo can still retrieve a deleted picture until the library closes.
pub(super) fn trim(page: &mut Page) {
    let active: BTreeSet<_> = page.items.values().filter_map(|i| match i.body {
        Body::Image { asset, .. } => Some(asset), _ => None,
    }).collect();
    page.pictures.retain(|asset, _| active.contains(asset));
}

fn remaining(page: &Page) -> usize {
    PAGE_PIXELS - page.pictures.values().map(|p| p.pixels().len()).sum::<usize>()
}

pub(super) fn load(page: &mut Page, store: &Store, asset: Id) -> bool {
    if page.pictures.contains_key(&asset) {
        return true;
    }
    if page.pictures.len() == PAGE_IMAGES {
        return false;
    }
    let Some(picture) = store.picture(asset, remaining(page)) else { return false };
    page.pictures.insert(asset, picture);
    true
}

pub(super) fn touches_picture(edit: &Edit) -> bool {
    edit.iter().any(|change| {
        matches!(change, Change::Item { before, after, .. }
        if before.iter().chain(after).any(|i| matches!(i.body, Body::Image { .. })))
    })
}

impl Editor {
    pub(crate) fn paste(&mut self, picture: Arc<Picture>, view: Rect, scale: f64, now: i64) -> Result<bool, EditError> {
        self.advance(now);
        if !self.submitted.is_empty() { self.flush(now); }
        self.allow_edit()?;
        let paper = self.paper().ok_or(EditError::NoPage)?;
        let width = paper.size().points().0;
        let start = paper.look().start;
        // Keep the original 0..width placement for left pages, even with a custom margin.
        let sheet = if start.right() {
            let edge = start.edge() as f32;
            (edge - width, edge)
        } else { (0., width) };
        let mut rect = picture.fit_on(view, sheet, start).ok_or(EditError::PictureLimit)?;
        // A sliver of the right sheet can fit mathematically but cover no pixel centre.
        // Preserve the exact historic placement on left pages, including narrow slivers.
        if !start.infinite() && start.right() && f64::from(rect.w().min(rect.h())) * scale < 1. {
            rect = picture.fit_on(view, (0., start.item_x_limit() as f32), start).ok_or(EditError::PictureLimit)?;
        }
        let page = self.page.as_mut().ok_or(EditError::NoPage)?;
        trim(page);
        if count(page) >= PAGE_IMAGES || picture.pixels().len() > remaining(page) {
            return Err(EditError::PictureLimit);
        }
        let z = page.stacking_base()
            .checked_add(1)
            .ok_or(EditError::ZOrderExhausted)?;
        self.remaining_ids = self.remaining_ids.checked_sub(1).ok_or(EditError::IdsExhausted)?;
        let id = self.library.item_id();
        let asset = self.library.asset_id();
        let item = Arc::new(Item::image(id, z, asset, rect));
        let edit = vec![page.change(id, Some(item.clone()))];
        let ops = vec![
            Op::PutAsset { id: asset, mime: MIME.into(), data: Arc::new(picture.encode()) },
            Op::PutItem { page: page.id, item },
        ];
        self.commit_picture(&edit, ops)?;
        self.page.as_mut().unwrap().pictures.insert(asset, picture);
        self.history.push(edit);
        Ok(true)
    }

    pub(super) fn replay_picture(&mut self, edit: &Edit, ops: Vec<Op>) -> Result<(), EditError> {
        if let Some(current) = &mut self.page {
            let missing = edit.iter().any(|change| matches!(change,
                Change::Item { page, after: Some(item), .. } if *page == current.id &&
                    matches!(item.body, Body::Image { asset, .. } if !current.pictures.contains_key(&asset))));
            if missing { trim(current); }
            for change in edit {
                if let Change::Item { page, after: Some(item), .. } = change {
                    if let Body::Image { asset, .. } = item.body {
                        if *page == current.id && !load(current, &self.store, asset) {
                            return Err(EditError::PictureNotSaved);
                        }
                    }
                }
            }
        }
        self.commit_picture(edit, ops)
    }

    pub(super) fn commit_picture(&mut self, edit: &Edit, ops: Vec<Op>) -> Result<(), EditError> {
        if !self.submitted.is_empty() {
            return Err(EditError::SaveBlocked);
        }
        match self.call_store(|store| store.image_edit(ops)) {
            Some(Ok(true)) => { self.apply_changes(edit); Ok(()) }
            Some(Ok(false)) => Err(EditError::PictureNotSaved),
            _ => {
                self.proof_failure = Some("Picture edit could not be verified; do not retry".into());
                Err(EditError::StoreUnavailable)
            }
        }
    }
}
