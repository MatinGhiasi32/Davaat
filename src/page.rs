//! The open page in memory, indexed by position so that work depends on what is near, not on how much
//! the page holds.

use crate::ink::{erase_part, lasso_selects};
use crate::model::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

mod paper;
pub use paper::{PaperChoice, Spacing};

/// Height of one index band, in pt.
pub const BAND: f32 = 400.0;
/// Items taller than a band live here.
pub const TALL_BAND: i32 = i32::MIN;

pub fn band_of(b: &Rect) -> i32 {
    if b.h() > BAND { TALL_BAND } else { (b.y0 / BAND).floor() as i32 }
}

/// Bands that can hold something visible between `top` and `bottom`.
pub fn bands_for(top: f32, bottom: f32) -> impl Iterator<Item = i32> {
    let (a, b) = ((top / BAND).floor() as i32 - 1, (bottom / BAND).floor() as i32);
    std::iter::once(TALL_BAND).chain(a..=b)
}

fn locatable(b: Rect) -> bool {
    !b.is_empty() && [b.x0, b.y0, b.x1, b.y1].into_iter().all(f32::is_finite)
}

#[derive(Clone, Default)]
pub struct Page {
    pub id: Id,
    pub items: HashMap<Id, Arc<Item>>,
    pub(crate) pictures: HashMap<Id, Arc<crate::image_asset::Picture>>,
    /// A disposable, in-memory identity of this page instance and its current items.
    pub(crate) guide_stamp: Arc<()>,
    // Full-page admission previews share untouched bands, never a partial index.
    bands: BTreeMap<i32, Arc<BTreeSet<(i64, Id)>>>,
    // One entry per nonempty band; unlike max_z this shrinks on deletion and replay.
    band_tops: OnceLock<BTreeSet<(i64, i32)>>,
    unlocatable: usize,
    /// Every item met since the page was opened, so that background loading never brings back
    /// something edited or deleted meanwhile.
    seen: Arc<HashSet<Id>>,
    max_z: i64,
    pub extent: Option<Rect>,
    // Unlike extent, this must shrink on erase/move. Never scan the whole page on a pan.
    lowest: Option<(f32, Id)>,
    pub loaded: bool,
    /// What changed since the renderer last looked: (band, z, id, still there).
    pub log: Vec<(i32, i64, Id, bool)>,
}

impl Page {
    pub fn new(id: Id) -> Page {
        Page { id, ..Default::default() }
    }

    pub fn next_z(&mut self) -> i64 {
        self.max_z += 1;
        self.max_z
    }

    /// Adds items read from disk. Returns true if any of them were new.
    pub fn load(&mut self, items: Vec<Item>) -> bool {
        let mut any = false;
        for i in items {
            if Arc::make_mut(&mut self.seen).insert(i.id) {
                any = true;
                self.insert(Arc::new(i));
            }
        }
        if any { self.guide_stamp = Arc::new(()); }
        // Build once at load (even on empty pages), never on the first reservation.
        self.stack_index();
        any
    }

    fn bottom(i: &Item) -> Option<(f32, Id)> {
        let y = match &i.body {
            Body::Ink(s) if !s.samples.is_empty() => i.bounds.y1,
            Body::Image { rect, .. } => rect.y1,
            _ => return None,
        };
        y.is_finite().then_some((y, i.id))
    }

    pub(crate) fn lowest_item(&self) -> Option<&Arc<Item>> { self.items.get(&self.lowest?.1) }

    // Frame-only scratch pages used for lasso/erase neither load nor allocate z.
    // Avoid maintaining a second index while constructing them from visible items.
    fn stack_index(&self) -> &BTreeSet<(i64, i32)> {
        self.band_tops.get_or_init(|| self.bands.iter().filter_map(|(&b, band)| {
            band.last().map(|&(z, _)| (z, b))
        }).collect())
    }

    /// The original allocation rule: above all live items, with a floor of zero.
    pub(crate) fn stacking_base(&self) -> i64 {
        self.stack_index().last().map_or(0, |&(z, _)| z.max(0))
    }

    fn update_band(&mut self, b: i32, update: impl FnOnce(&mut BTreeSet<(i64, Id)>)) {
        let band = Arc::make_mut(self.bands.entry(b).or_default());
        let Some(tops) = self.band_tops.get_mut() else { return update(band) };
        let before = band.last().map(|p| p.0);
        update(band);
        let after = band.last().map(|p| p.0);
        if before != after {
            if let Some(z) = before { tops.remove(&(z, b)); }
            if let Some(z) = after { tops.insert((z, b)); }
        }
    }

    fn insert(&mut self, i: Arc<Item>) {
        let bottom = Self::bottom(&i);
        if bottom > self.lowest { self.lowest = bottom; }
        if !locatable(i.bounds) { self.unlocatable += 1; }
        let b = band_of(&i.bounds);
        self.update_band(b, |band| { band.insert((i.z, i.id)); });
        self.log.push((b, i.z, i.id, true));
        self.max_z = self.max_z.max(i.z);
        self.extent = Some(self.extent.map_or(i.bounds, |e| e.union(&i.bounds)));
        self.items.insert(i.id, i);
    }

    fn remove(&mut self, id: Id) {
        if let Some(i) = self.items.remove(&id) {
            if !locatable(i.bounds) { self.unlocatable -= 1; }
            let b = band_of(&i.bounds);
            self.update_band(b, |band| { band.remove(&(i.z, id)); });
            self.log.push((b, i.z, id, false));
        }
    }

    pub fn apply(&mut self, e: &[Change]) {
        let mut changed = false;
        let mut removed_lowest = false;
        for c in e {
            if let Change::Item { page, id, after, .. } = c {
                if *page == self.id {
                    changed = true;
                    if !self.seen.contains(id) { Arc::make_mut(&mut self.seen).insert(*id); }
                    removed_lowest |= self.lowest.is_some_and(|(_, last)| last == *id);
                    self.remove(*id);
                    if let Some(i) = after {
                        self.insert(i.clone());
                    }
                }
            }
        }
        if removed_lowest {
            self.lowest = self.items.values().filter_map(|i| Self::bottom(i)).reduce(|a, b| if a > b { a } else { b });
        }
        if changed { self.guide_stamp = Arc::new(()); }
    }

    /// (z, id) of everything in a band, in stacking order.
    pub fn band(&self, b: i32) -> impl Iterator<Item = &Arc<Item>> {
        self.bands.get(&b).into_iter().flat_map(|band| band.iter()).map(|(_, id)| &self.items[id])
    }

    /// Index candidates without the intersection filter so a caller can bound work even
    /// when a band is dense outside the requested x range. Invalid bounds have no safe region.
    pub(crate) fn view_candidates(&self, r: Rect) -> Option<impl Iterator<Item = &Arc<Item>>> {
        (self.unlocatable == 0).then(|| bands_for(r.y0, r.y1).flat_map(|b| self.band(b)))
    }

    /// Items whose bounds touch `r`.
    pub fn near(&self, r: Rect) -> impl Iterator<Item = &Arc<Item>> {
        bands_for(r.y0, r.y1).flat_map(|b| self.band(b)).filter(move |i| i.bounds.intersects(&r))
    }

    pub fn lasso(&self, poly: &[(f32, f32)]) -> Vec<Id> {
        let b = poly.iter().fold(Rect::EMPTY, |b, p| b.union(&Rect::new(*p, *p)));
        if b.is_empty() {
            return vec![];
        }
        self.near(b)
            .filter(|i| match &i.body {
                Body::Ink(s) => lasso_selects(poly, s),
                Body::Image { rect, .. } => {
                    let (x, y) = rect.center();
                    crate::ink::inside(poly, x, y)
                }
                Body::Unknown { .. } => false,
            })
            .map(|i| i.id)
            .collect()
    }

    /// Rectangle select: ink with at least half its points inside, and pictures whose middle is.
    pub fn in_rect(&self, r: Rect) -> Vec<Id> {
        self.lasso(&[(r.x0, r.y0), (r.x1, r.y0), (r.x1, r.y1), (r.x0, r.y1)])
    }

    pub fn bounds_of(&self, ids: &HashSet<Id>) -> Rect {
        ids.iter().filter_map(|i| self.items.get(i)).fold(Rect::EMPTY, |b, i| b.union(&i.bounds))
    }

    pub fn top_image_at(&self, x: f32, y: f32) -> Option<Id> {
        self.near(Rect::new((x, y), (x, y))).filter(|i| matches!(i.body, Body::Image { .. })).max_by_key(|i| i.z).map(|i| i.id)
    }

    pub fn change(&self, id: Id, after: Option<Arc<Item>>) -> Change {
        Change::Item { page: self.id, id, before: self.items.get(&id).cloned(), after }
    }

    /// Changes for one eraser movement. Pictures are never erased.
    pub fn erase(&self, from: (f32, f32), to: (f32, f32), r: f32, whole: bool, mut new_id: impl FnMut() -> Id) -> Edit {
        let area = Rect::new(from, to).grow(r);
        let mut e = vec![];
        for i in self.near(area) {
            let Some(s) = i.stroke() else { continue };
            if whole {
                // The same contact test as the part eraser, so a near miss never takes a stroke.
                if erase_part(s, from, to, r).is_some() {
                    e.push(self.change(i.id, None));
                }
            } else if let Some(parts) = erase_part(s, from, to, r) {
                // The first piece keeps the identity of the stroke, so nothing else has to change.
                let mut parts = parts.into_iter();
                e.push(self.change(i.id, parts.next().map(|p| Arc::new(Item::ink(i.id, i.z, p)))));
                for p in parts {
                    let id = new_id();
                    e.push(self.change(id, Some(Arc::new(Item::ink(id, i.z, p)))));
                }
            }
        }
        e
    }
}

/// Joins changes made during one gesture into a single undo step that goes straight from how things
/// were to how they ended up.
#[derive(Default)]
pub struct Gather {
    order: Vec<Id>,
    items: HashMap<Id, Change>,
}

impl Gather {
    pub fn add(&mut self, e: Edit) {
        for c in e {
            let Change::Item { id, after, .. } = &c else { continue };
            match self.items.get_mut(id) {
                Some(Change::Item { after: a, .. }) => a.clone_from(after),
                _ => {
                    self.order.push(*id);
                    self.items.insert(*id, c);
                }
            }
        }
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn finish(mut self) -> Edit {
        self.order
            .iter()
            .filter_map(|i| self.items.remove(i))
            .filter(|c| !matches!(c, Change::Item { before, after, .. } if before == after))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ink::{Sample, Stroke};

    fn line(id: Id, x: f32, y: f32, len: f32) -> Item {
        let samples = (0..=20).map(|i| Sample { x: x + len * i as f32 / 20.0, y, p: 0.5 }).collect();
        Item::ink(id, id, Stroke { samples, color: [1, 2, 3], width_pt: 1.0, highlighter: false })
    }
    fn page(items: Vec<Item>) -> Page {
        let mut p = Page::new(1);
        p.load(items);
        p
    }

    #[test]
    fn finds_what_is_near_including_tall_things() {
        let tall = line(3, 0.0, 0.0, 10.0).transformed(Xform { sx: 1.0, sy: 1.0, dx: 0.0, dy: 100.0 });
        let mut tall_ink = tall.stroke().unwrap().clone();
        tall_ink.samples.push(Sample { x: 5.0, y: 5000.0, p: 0.5 });
        let p = page(vec![line(1, 0.0, 10.0, 50.0), line(2, 0.0, 4000.0, 50.0), Item::ink(3, 3, tall_ink)]);
        let at = |y: f32| { let mut v: Vec<Id> = p.near(Rect { x0: 0.0, x1: 99.0, y0: y - 5.0, y1: y + 5.0 }).map(|i| i.id).collect(); v.sort(); v };
        assert_eq!((at(10.0), at(4000.0), at(2000.0), at(9000.0)), (vec![1], vec![2, 3], vec![3], vec![]));
    }

    #[test]
    fn stacking_includes_unknown_and_tall_items_and_ignores_late_duplicates() {
        let mut future = line(7, 0., 2800., 1.);
        future.body = Body::Unknown { kind: 123, asset: None, data: vec![4] };
        let tall = Item::image(9, 7, 42, Rect::new((0., 0.), (20., 1000.)));
        let mut page = page(vec![line(1, 0., 10., 4.), future, tall]);
        assert_eq!(page.stacking_base(), 7);
        page.apply(&[page.change(9, None)]);
        assert_eq!(page.stacking_base(), 7);
        page.apply(&[page.change(7, None)]);
        assert!(!page.load(vec![line(9, 0., 20., 4.)]));
        assert_eq!(page.stacking_base(), 1);
        assert!(page.load(vec![line(4, 0., 500., 5.)]));
        assert_eq!(page.stacking_base(), 4);
    }

    #[test]
    fn scratch_erase_shares_only_unchanged_indexes_and_never_mutates_the_source() {
        let mut original = page(vec![line(1, 0., 50., 8.), line(2, 0., 850., 8.)]);
        assert!(original.band_tops.get().is_some());
        let mut preview = original.clone();
        let edit = preview.erase((1., 850.), (2., 850.), 2., true, || unreachable!());
        preview.apply(&edit);
        assert_eq!((original.stacking_base(), preview.stacking_base()), (2, 1));
        assert_eq!((original.band(2).count(), preview.band(2).count()), (1, 0));
        assert!(Arc::ptr_eq(&original.bands[&0], &preview.bands[&0]));
        assert!(Arc::ptr_eq(&original.seen, &preview.seen));
        let item = line(3, 0., 850., 6.);
        preview.apply(&[preview.change(3, Some(Arc::new(item.clone())))]);
        assert!(original.load(vec![item]));
        assert!(!preview.load(vec![line(2, 0., 850., 8.)]));
        assert_eq!((original.band(2).count(), preview.band(2).count()), (2, 1));
    }

    #[test]
    fn late_loading_never_revives_deleted_items() {
        let mut p = page(vec![line(1, 0.0, 0.0, 9.0)]);
        let e = vec![p.change(1, None)];
        p.apply(&e);
        assert!(!p.load(vec![line(1, 0.0, 0.0, 9.0)]) && p.items.is_empty());
    }

    #[test]
    fn a_whole_erasing_gesture_is_one_undo_step() {
        let mut p = page(vec![line(1, 0.0, 0.0, 100.0), line(2, 0.0, 50.0, 100.0)]);
        let start = p.items.clone();
        let (mut g, mut next) = (Gather::default(), 10);
        for k in 0..30 {
            let y = k as f32 * 2.0;
            let e = p.erase((50.0, y - 2.0), (50.0, y), 3.0, false, || { next += 1; next });
            p.apply(&e);
            g.add(e);
        }
        assert_eq!(p.items.len(), 4, "both lines cut in two");
        let e = g.finish();
        p.apply(&e.iter().rev().map(Change::reversed).collect::<Vec<_>>());
        assert_eq!(p.items, start);
        p.apply(&e);
        assert_eq!(p.items.len(), 4);
    }

    #[test]
    fn whole_eraser_follows_the_tapered_edge() {
        let samples = [(20.0, 50.0, 0.95), (46.0, 50.0, 0.95), (60.0, 50.0, 0.05)].map(|(x, y, p)| Sample { x, y, p }).to_vec();
        let p = page(vec![Item::ink(1, 1, Stroke { color: [0; 3], width_pt: 5.67, highlighter: false, samples })]);
        let tap = |at| p.erase(at, at, 6.0, true, || unreachable!()).len();
        assert_eq!(tap((60.0, 58.5)), 0, "clear of the thin end");
        assert_eq!(tap((40.0, 60.0)), 1, "on the thick part");
    }

    #[test]
    fn whole_eraser_and_selection() {
        let p = page(vec![line(1, 0.0, 0.0, 100.0), line(2, 200.0, 0.0, 100.0), Item::image(3, 3, 1, Rect { x0: 0.0, y0: 0.0, x1: 50.0, y1: 50.0 })]);
        let e = p.erase((50.0, -9.0), (50.0, 9.0), 1.0, true, || unreachable!());
        assert!(matches!(&e[..], [Change::Item { id: 1, after: None, .. }]));
        let mut s = p.in_rect(Rect { x0: -5.0, y0: -5.0, x1: 110.0, y1: 60.0 });
        s.sort();
        assert_eq!(s, vec![1, 3]);
        assert_eq!(p.top_image_at(10.0, 10.0), Some(3));
    }
}
