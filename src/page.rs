//! The open page in memory, indexed by position so that work depends on what is near, not on how much
//! the page holds.

use crate::ink::{erase_part, lasso_selects};
use crate::model::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

mod paper;
pub use paper::{PaperChoice, PaperGuides, Spacing};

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
    // Only text can grow a display/print projection without an edit. Keep a
    // small separate candidate set so panning never scans off-screen ink.
    text: Arc<BTreeSet<Id>>,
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
    // Only negative edges matter. Keep the owning IDs for removal and Top.
    outside: [Option<(f32, Id)>; 2],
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
            Body::Unknown { .. } if crate::page_edit::text::Document::read(i).is_some() => i.bounds.y1,
            _ => return None,
        };
        y.is_finite().then_some((y, i.id))
    }

    pub(crate) fn lowest_item(&self) -> Option<&Arc<Item>> { self.items.get(&self.lowest?.1) }

    fn include_edges(lowest: &mut Option<(f32, Id)>, outside: &mut [Option<(f32, Id)>; 2], i: &Item) {
        let Some(bottom) = Self::bottom(i) else { return };
        if Some(bottom) > *lowest { *lowest = Some(bottom); }
        for (edge, value) in outside.iter_mut().zip([i.bounds.x0, i.bounds.y0]) {
            if value < 0. && value.is_finite() && edge.is_none_or(|old| (value, i.id) < old) {
                *edge = Some((value, i.id));
            }
        }
    }

    /// Room to reach and circle the outermost marks. No extra space on an ordinary axis.
    pub(crate) fn scroll_min(&self) -> (f64, f64) {
        let [x, y] = self.outside.map(|edge| edge.map_or(0., |(p, _)|
            (f64::from(p) - 24.).max(-f64::from(crate::editor::MAX_COORD))));
        (x, y)
    }

    pub(crate) fn first_outside(&self) -> Option<&Arc<Item>> {
        self.items.get(&self.outside[1].or(self.outside[0])?.1)
    }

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
        Self::include_edges(&mut self.lowest, &mut self.outside, &i);
        if !locatable(i.bounds) { self.unlocatable += 1; }
        let b = band_of(&i.bounds);
        self.update_band(b, |band| { band.insert((i.z, i.id)); });
        self.log.push((b, i.z, i.id, true));
        self.max_z = self.max_z.max(i.z);
        self.extent = Some(self.extent.map_or(i.bounds, |e| e.union(&i.bounds)));
        if crate::page_edit::text::is_box(&i) { Arc::make_mut(&mut self.text).insert(i.id); }
        self.items.insert(i.id, i);
    }

    fn remove(&mut self, id: Id) {
        if let Some(i) = self.items.remove(&id) {
            if crate::page_edit::text::is_box(&i) { Arc::make_mut(&mut self.text).remove(&id); }
            if !locatable(i.bounds) { self.unlocatable -= 1; }
            let b = band_of(&i.bounds);
            self.update_band(b, |band| { band.remove(&(i.z, id)); });
            self.log.push((b, i.z, id, false));
        }
    }

    pub fn apply(&mut self, e: &[Change]) {
        let mut changed = false;
        let mut removed_edge = false;
        for c in e {
            if let Change::Item { page, id, after, .. } = c {
                if *page == self.id {
                    changed = true;
                    if !self.seen.contains(id) { Arc::make_mut(&mut self.seen).insert(*id); }
                    removed_edge |= self.lowest.is_some_and(|(_, last)| last == *id)
                        || self.outside.iter().flatten().any(|&(_, owner)| owner == *id);
                    self.remove(*id);
                    if let Some(i) = after {
                        self.insert(i.clone());
                    }
                }
            }
        }
        // One repair per committed edit/replay that touched an extreme, never on a view query.
        if removed_edge {
            self.lowest = None;
            self.outside = [None; 2];
            for i in self.items.values() { Self::include_edges(&mut self.lowest, &mut self.outside, i); }
        }
        if changed { self.guide_stamp = Arc::new(()); }
    }

    /// (z, id) of everything in a band, in stacking order.
    pub fn band(&self, b: i32) -> impl Iterator<Item = &Arc<Item>> {
        self.bands.get(&b).into_iter().flat_map(|band| band.iter()).map(|(_, id)| &self.items[id])
    }

    pub(crate) fn text_candidates(&self) -> impl Iterator<Item = &Arc<Item>> {
        self.text.iter().map(|id| &self.items[id])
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
    fn outside_edges_follow_live_ink_and_pictures_not_historical_extent() {
        let image = Item::image(3, 3, 1, Rect::new((-7800., 40.), (-7700., 70.)));
        let mut p = page(vec![line(1, 120., 1000., 5.), line(2, 60., -28., 6.), image]);
        assert_eq!(p.scroll_min(), (-7824., -52.5));
        assert_eq!(p.first_outside().unwrap().id, 2);
        let ordinary = Arc::new(line(2, 60., 55., 6.));
        p.apply(&[p.change(2, Some(ordinary))]);
        assert_eq!(p.scroll_min(), (-7824., 0.));
        assert_eq!(p.first_outside().unwrap().id, 3);
        p.apply(&[p.change(3, None)]);
        assert_eq!(p.scroll_min(), (0., 0.));
        assert!(p.first_outside().is_none());
        assert_eq!(p.extent.unwrap().x0, -7800.);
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

    // Compare the planner with replaying every movement on the full page,
    // including the IDs consumed by fragments that disappear before lift.
    fn check_erase(original: &Page, path: &[(f32, f32)], whole: bool) -> Result<(Page, Edit), crate::editor::EditError> {
        use crate::editor::{EditError, MAX_ATOMIC_ITEMS};
        use crate::page_edit::PageEdit;
        let mut reference = original.clone();
        let mut expected_ids = 9000..;
        let mut changes = Gather::default();
        let expected = path.windows(2).try_for_each(|pair| {
            let part = reference.erase(pair[0], pair[1], 1., whole, || expected_ids.next().unwrap());
            if part.len() > MAX_ATOMIC_ITEMS { return Err(EditError::QueueFull); }
            reference.apply(&part);
            changes.add(part);
            Ok(())
        }).map(|_| changes.finish());
        let mut preview = original.clone();
        let mut ids = 9000..;
        let erase = PageEdit::Erase { path: path.to_vec(), radius_pt: 1., whole };
        let actual = erase.plan(&mut preview, &[], || ids.next().unwrap()).map(|r| r.0);
        assert_eq!(actual, expected);
        assert_eq!(ids.next(), expected_ids.next());
        let edit = actual?;
        assert_eq!(preview.items, reference.items);
        assert_eq!(preview.bands, reference.bands);
        assert_eq!(preview.lowest, reference.lowest);
        assert_eq!(preview.outside, reference.outside);
        Ok((preview, edit))
    }

    #[test]
    fn dense_erase_matches_full_band_replay_including_new_pieces() {
        let mut items: Vec<_> = (10..8010).map(|id| line(id, 180., 390., 20.)).collect();
        items.extend([line(1, 0., 399., 100.), line(2, 0., 401., 100.)]);
        let mut tall = line(3, 0., 0., 25.).stroke().unwrap().clone();
        tall.samples.push(Sample { x: 25., y: 900., p: 0.5 });
        items.push(Item::ink(3, 3, tall));
        let original = page(items);
        // Cross the band edge, then cut the right-hand fragments a second time.
        let path = vec![(25., 395.), (25., 405.), (75., 405.), (75., 395.)];
        for whole in [false, true] {
            let (preview, _) = check_erase(&original, &path, whole).unwrap();
            assert!(Arc::ptr_eq(&original.items[&10], &preview.items[&10]));
        }
    }

    #[test]
    fn broad_erase_matches_full_replay_either_side_of_candidate_and_edit_limits() {
        use crate::editor::{EditError, MAX_ATOMIC_ITEMS};
        let cap = MAX_ATOMIC_ITEMS as Id;
        for n in [cap - 1, cap, cap + 1] {
            let mut items: Vec<_> = (1..=n).map(|id| line(id, 20., 200., 4.)).collect();
            items.push(line(cap + 2, 480., 200., 4.)); // outside the candidate box
            let original = page(items);
            // All n strokes are in the box but miss both legs of this L.
            let short = [(0., 0.), (300., 0.), (300., 300.)];
            let long = [(0., 0.), (150., 0.), (300., 0.), (300., 300.)];
            assert!(check_erase(&original, &short, true).unwrap().1.is_empty());
            assert!(check_erase(&original, &long, false).unwrap().1.is_empty());
            // A single movement hits every candidate; the edit limit still applies.
            let hit = [(10., 200.), (30., 200.), (40., 200.), (50., 200.)];
            let result = check_erase(&original, &hit, true);
            if n > cap {
                assert!(matches!(result, Err(EditError::QueueFull)));
            } else {
                assert_eq!(result.unwrap().1.len(), n as usize);
            }
            if n == cap {
                // The candidate set fits, but splitting each line into two exceeds the edit cap.
                let cut = [(22., 190.), (22., 210.), (22., 220.), (22., 230.)];
                assert!(matches!(check_erase(&original, &cut, false), Err(EditError::QueueFull)));
            }
        }
    }

    #[test]
    fn local_erase_keeps_tangencies_and_drops_a_split_erased_before_lift() {
        let tangent = page(vec![line(1, 0., 1.5, 20.), line(2, 0., 1.51, 20.)]);
        let along = [(0., 0.), (5., 0.), (10., 0.), (20., 0.)];
        let (preview, _) = check_erase(&tangent, &along, true).unwrap();
        assert!(!preview.items.contains_key(&1));
        assert!(preview.items.contains_key(&2));

        let split = page(vec![line(1, 0., 10., 40.), line(2, 0., 50., 40.)]);
        let path = [(20., 5.), (20., 15.), (20., 10.), (41., 10.)];
        assert_eq!(split.erase(path[0], path[1], 1., false, || 9000).len(), 2);
        let (preview, edit) = check_erase(&split, &path, false).unwrap();
        assert_eq!(edit.len(), 1);
        assert!(!preview.items.contains_key(&9000));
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
