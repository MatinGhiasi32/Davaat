//! A complete gesture in page points. Plan it on a scratch index; unchanged strokes stay shared.
use crate::editor::{EditError, MAX_COORD, MAX_ATOMIC_ITEMS};
use crate::model::{Body, Edit, Id, Item, Rect, Xform};
use crate::page::{Gather, Page};
use crate::model::{ShapeForm, ShapePart};
use std::sync::Arc;

mod room;
mod select_all;
pub use room::Room;

#[derive(Clone, Debug, PartialEq)]
pub enum PageEdit {
    // Ordinary ink, allocated and admitted together, like a paste without a clipboard.
    Shape(Vec<crate::ink::Stroke>),
    // Empty `replace` creates a new drawing. Otherwise it must name one complete shape.
    DrawShape { replace: Vec<Id>, form: ShapeForm, strokes: Vec<crate::ink::Stroke> },
    Text(text::ChangeBox),
    Title(TitleChange),
    Room(Room),
    PageCuts(crate::export_layout::CutChange),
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

/// Exact title preimage and replacement, on the page authorized by the edit frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TitleChange {
    pub before_name: String,
    pub after_name: String,
    pub before_look: crate::model::TitleLook,
    pub after_look: crate::model::TitleLook,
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
        self.plan_items_in(page, clipboard, new_id, crate::model::WritingStart::LEFT.item_bounds(page.scroll_min()))
    }

    pub(crate) fn plan_items_in(self, page: &Page, clipboard: &[Arc<Item>], mut new_id: impl FnMut() -> Id, limits: Rect)
        -> Result<(Edit, Vec<Id>, Vec<Arc<Item>>), EditError>
    {
        match self {
            Self::Text(change) => {
                // An existing box may overhang after a side switch. Preserve it
                // in place on formatting edits, but never extend its overhang.
                let right = change.before.as_ref().map_or(limits.x1, |i| limits.x1.max(i.bounds.x1));
                if !change.doc.is_empty() && change.bounds.x1 > right { return Err(EditError::InvalidInk); }
                change.plan(page, new_id)
            }
            Self::SelectAll => Ok((vec![], select_all::ids(page)?, vec![])),
            Self::PageCuts(_) | Self::Title(_) => Err(EditError::InvalidInk), // require the owner’s page metadata
            Self::Room(room) => Ok((room.plan(page, limits.y0)?, vec![], vec![])),
            Self::DrawShape { mut replace, form, strokes } => {
                if replace.len() > MAX_ATOMIC_ITEMS { return Err(EditError::QueueFull); }
                let mut edit = Vec::new();
                let mut layer = None;
                if !replace.is_empty() {
                    replace.sort_unstable();
                    if replace.windows(2).any(|p| p[0] == p[1]) { return Err(EditError::InvalidInk); }
                    let originals = replace.iter().map(|id| page.items.get(id).map(Arc::as_ref))
                        .collect::<Option<Vec<_>>>().ok_or(EditError::InvalidInk)?;
                    ShapePart::complete(originals.iter().copied()).ok_or(EditError::InvalidInk)?;
                    layer = originals.iter().map(|i| i.z).min();
                    edit.extend(replace.iter().map(|&id| page.change(id, None)));
                }
                // Share the ordinary shape admission checks, including the total sample budget.
                let (mut added, _, _) = Self::Shape(strokes).plan_items_in(page, clipboard, new_id, limits)?;
                let count = added.len() as u16;
                let mut ids = Vec::with_capacity(added.len());
                for change in &mut added {
                    let crate::model::Change::Item { after: Some(item), .. } = change else { unreachable!() };
                    let item = Arc::make_mut(item);
                    ids.push(item.id);
                    item.shape = Some(Box::new(ShapePart { group: ids[0], count, form }));
                    // Preserve stacking relative to other handwriting, even when adding dashes.
                    if let Some(z) = layer { item.z = z; }
                }
                edit.extend(added);
                Ok((edit, ids, vec![]))
            }
            Self::Shape(strokes) => {
                if strokes.is_empty() { return Err(EditError::InvalidInk); }
                if strokes.len() > MAX_ATOMIC_ITEMS { return Err(EditError::QueueFull); }
                let mut edit = Vec::with_capacity(strokes.len());
                let mut z = page.stacking_base();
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
                    if !limits.contains(&item.bounds)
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
            Self::Erase { .. } | Self::PageCuts(_) | Self::Title(_) | Self::Room(_) | Self::Text(_) | Self::DrawShape { .. } | Self::Shape(_) | Self::SelectAll => unreachable!("not a selection edit"),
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
        let mut groups = std::collections::HashMap::new();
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
                    if let Some(part) = &mut out.shape {
                        part.group = *groups.entry(part.group).or_insert(out.id);
                    }
                    copies.push(out.id);
                    out
                }
                Self::SelectAll | Self::Remember { .. } | Self::Cut { .. } | Self::Erase { .. } | Self::PageCuts(_) | Self::Title(_) | Self::Room(_) | Self::Text(_) | Self::DrawShape { .. } | Self::Shape(_) => unreachable!(),
            };
            if after != **item { edit.push(page.change(after.id, Some(Arc::new(after)))); }
        }
        Ok((edit, copies, remembered))
    }
}

// Rich text has its own document and layout, not synthetic ink or picture assets.
pub mod text {
    //! Text boxes use an opaque, versioned item (not an image asset). Only derived
    //! pixels are shared with the existing picture layer and PDF image encoder.
    use crate::editor::{EditError, MAX_COORD};
    use crate::image_asset::Picture;
    use crate::model::{Body, Edit, Id, Item, Rect};
    use crate::page::Page;
    use std::{ops::Range, sync::Arc};

    pub const KIND: i64 = 0x545854;
    pub(crate) fn is_box(item: &Item) -> bool {
        matches!(item.body, Body::Unknown {kind: KIND, asset: None, ..})
    }
    const MAX_CHARS: usize = 8192;
    const MAX_BYTES: usize = 128 * 1024;
    pub const MAX_WIDTH: f32 = 1200.;
    pub const MAX_HEIGHT: f32 = 3600.;
    const PAD: i32 = 12;
    const SCALE: f32 = 2.; // 144 dpi. Same rounding and line breaks in the editor, print and screen.
    const FALLBACK: &str = "Segoe UI";
    type Color = [u8; 3];

    #[derive(Clone, Debug, PartialEq)]
    pub struct Style {
        pub face: Arc<str>,
        pub size: u8,
        pub color: Color,
    }
    impl Default for Style {
        fn default() -> Self {
            Self {
                face: FALLBACK.into(),
                size: 14,
                color: [255; 3],
            }
        }
    }
    fn same_family(a: &str, b: &str) -> bool {
        a.eq_ignore_ascii_case(b) || (!a.is_ascii() && !b.is_ascii() && a.to_lowercase() == b.to_lowercase())
    }
    fn valid_face(s: &str) -> bool {
        !s.is_empty() && s.encode_utf16().count() < 32 && !s.chars().any(char::is_control) && !s.starts_with('@')
    }
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Document {
        chars: Vec<(char, Style)>,
        tail: Vec<u8>,
        pub right: bool,
    }
    impl Document {
        pub fn len(&self) -> usize {
            self.chars.len()
        }
        pub fn is_empty(&self) -> bool {
            self.chars.is_empty()
        }
        // A future tail may name IDs; only copy self-contained records between libraries.
        pub(crate) fn self_contained(&self) -> bool {
            self.tail.is_empty()
        }
        pub fn plain(&self) -> String {
            self.chars.iter().map(|x| x.0).collect()
        }
        pub fn style(&self, index: usize) -> Option<&Style> {
            self.chars.get(index).map(|p| &p.1)
        }
        fn valid_encoding(&self) -> bool {
            if self.len() > MAX_CHARS { return false; }
            let mut size = 4 + self.tail.len();
            for run in self.chars.chunk_by(|a, b| a.1 == b.1) {
                let style = &run[0].1;
                if !(6..=96).contains(&style.size) || !valid_face(&style.face) { return false; }
                size += 7 + style.face.len() + run.iter().map(|(c, _)| c.len_utf8()).sum::<usize>();
            }
            size <= MAX_BYTES
        }
        // v1: direction, run count; each run is a point size, RGB, length-prefixed
        // UTF-8 family and text. Keep a future extension verbatim, even on edits.
        fn encode(&self) -> Option<Body> {
            if self.len() > MAX_CHARS {
                return None;
            }
            let mut data = vec![1, self.right as u8, 0, 0];
            let mut count = 0u16;
            for run in self.chars.chunk_by(|a, b| a.1 == b.1) {
                let style = &run[0].1;
                if !(6..=96).contains(&style.size) || !valid_face(&style.face) {
                    return None;
                }
                count += 1;
                data.push(style.size);
                data.extend(style.color);
                data.push(style.face.len() as u8);
                data.extend(style.face.as_bytes());
                let text: String = run.iter().map(|x| x.0).collect();
                data.extend((text.len() as u16).to_le_bytes());
                data.extend(text.as_bytes());
            }
            data[2..4].copy_from_slice(&count.to_le_bytes());
            data.extend(&self.tail);
            (data.len() <= MAX_BYTES).then_some(Body::Unknown {
                kind: KIND,
                asset: None,
                data,
            })
        }
        pub fn read(item: &Item) -> Option<Self> {
            let Body::Unknown {
                kind: KIND,
                asset: None,
                data,
            } = &item.body
            else {
                return None;
            };
            if !valid_bounds(item.bounds) || data.len() > MAX_BYTES {
                return None;
            }
            let &[1, dir @ 0..=1, a, b, ref rest @ ..] = data.as_slice() else {
                return None;
            };
            let mut d = Self {
                right: dir != 0,
                ..Self::default()
            };
            let mut input = rest;
            for _ in 0..u16::from_le_bytes([a, b]) {
                let (&[size @ 6..=96, r, g, b, n], rest) = input.split_at_checked(5)? else {
                    return None;
                };
                let (face, rest) = rest.split_at_checked(n as usize)?;
                let face = std::str::from_utf8(face).ok()?;
                if !valid_face(face) {
                    return None;
                }
                let size_bytes = u16::from_le_bytes(rest.get(..2)?.try_into().ok()?) as usize;
                let (text, rest) = rest[2..].split_at_checked(size_bytes)?;
                let text = std::str::from_utf8(text).ok()?;
                let s = Style {
                    face: face.into(),
                    size,
                    color: [r, g, b],
                };
                if text.is_empty()
                    || text.chars().count() > MAX_CHARS - d.len()
                    || text.chars().any(|c| c.is_control() && c != '\n')
                {
                    return None;
                }
                d.chars.extend(text.chars().map(|c| (c, s.clone())));
                input = rest;
            }
            d.tail = input.to_vec();
            (!d.is_empty()).then_some(d)
        }
    }
    fn valid_bounds(b: Rect) -> bool {
        [b.x0, b.y0, b.x1, b.y1].iter().all(|v| v.abs() <= MAX_COORD)
            && (24.0..=MAX_WIDTH).contains(&b.w())
            && (12.0..=MAX_HEIGHT).contains(&b.h())
    }
    #[derive(Clone, Debug, PartialEq)]
    pub struct ChangeBox {
        pub before: Option<Arc<Item>>,
        pub doc: Document,
        pub bounds: Rect,
    }
    impl ChangeBox {
        pub(crate) fn plan(
            self,
            page: &Page,
            mut new_id: impl FnMut() -> Id,
        ) -> Result<(Edit, Vec<Id>, Vec<Arc<Item>>), EditError> {
            let invalid = EditError::InvalidInk;
            let (id, z) = if let Some(before) = &self.before {
                if page.items.get(&before.id) != Some(before) || Document::read(before).is_none() {
                    return Err(invalid);
                }
                (before.id, before.z)
            } else if self.doc.is_empty() {
                return Ok((vec![], vec![], vec![]));
            } else {
                (
                    new_id(),
                    page.stacking_base()
                        .checked_add(1)
                        .ok_or(EditError::ZOrderExhausted)?,
                )
            };
            let after = if self.doc.is_empty() {
                None
            } else {
                let (w, h) = dimensions(self.bounds).ok_or(invalid)?;
                // Avoid admitting an offscreen move that makes a later pan undrawable.
                let mut pixels = w * h;
                let mut count = 1;
                for i in page.text_candidates().filter(|i| i.id != id) {
                    count += 1;
                    if let Some((w, h)) = dimensions(i.bounds) {
                        pixels += w * h;
                    }
                    if count > 256 || pixels > crate::image_asset::PAGE_PIXELS {
                        return Err(EditError::QueueFull);
                    }
                }
                let item = Item {
                    id,
                    z,
                    bounds: self.bounds,
                    body: self.doc.encode().ok_or(invalid)?,
                    shape: None,
                };
                Some(Arc::new(item))
            };
            let edits = if after == self.before {
                vec![]
            } else {
                vec![page.change(id, after)]
            };
            Ok((edits, vec![id], vec![]))
        }
    }

    #[derive(Clone, Debug, Default)]
    pub struct Editor {
        pub doc: Document,
        pub next: Style,
        anchor: usize,
        pub caret: usize,
        pub whole: bool,
        high: Option<u16>,
        affinity: Option<Affinity>,
    }
    // Transient only. A single logical position may touch two visual edges,
    // or two lines after wrapping. This affects placement, never deletion order.
    #[derive(Clone, Copy, Debug)]
    struct Affinity {
        line: usize,
        level: u8,
    }
    impl Editor {
        pub fn open(doc: Document) -> Self {
            let next = doc.style(0).cloned().unwrap_or_default();
            Self {
                doc,
                next,
                whole: true,
                ..Self::default()
            }
        }
        pub fn range(&self) -> Range<usize> {
            if self.whole {
                0..self.doc.len()
            } else {
                self.anchor.min(self.caret)..self.anchor.max(self.caret)
            }
        }
        pub fn mark(&mut self, pos: usize, extend: bool) {
            self.whole = false;
            self.affinity = None;
            self.caret = pos.min(self.doc.len());
            // Inserting a joiner or removing a break can fuse two clusters.
            while self.caret < self.doc.len() && !self.doc.stop(self.caret) {
                self.caret += 1;
            }
            if !extend {
                self.anchor = self.caret;
            }
            let i = if extend && self.caret < self.anchor {
                self.caret
            } else {
                self.caret.saturating_sub(1)
            };
            if let Some(s) = self.doc.style(i) {
                self.next = s.clone();
            }
        }
        pub fn format(&mut self, change: impl Fn(&mut Style)) {
            change(&mut self.next);
            let range = self.range();
            for (_, s) in &mut self.doc.chars[range] {
                change(s);
            }
        }
        pub fn copy(&self) -> Option<Document> {
            let r = self.range();
            (!r.is_empty()).then(|| Document {
                chars: self.doc.chars[r].to_vec(),
                tail: if self.whole { self.doc.tail.clone() } else { vec![] },
                right: self.doc.right,
            })
        }
        pub fn paste(&mut self, doc: &Document) -> bool {
            let r = self.range();
            if self.doc.len() - r.len() + doc.len() > MAX_CHARS {
                return false;
            }
            let pos = r.start + doc.len();
            self.doc.chars.splice(r, doc.chars.iter().cloned());
            if self.whole || self.doc.len() == doc.len() {
                if self.doc.tail.is_empty() {
                    self.doc.tail.clone_from(&doc.tail);
                }
                self.doc.right = doc.right;
            }
            self.mark(pos, false);
            true
        }
        pub fn select_word(&mut self, at: usize) {
            if self.doc.is_empty() {
                return;
            }
            let at = at.min(self.doc.len() - 1);
            let class = |c: char| {
                if c.is_alphanumeric() || continuation(c) || c == '\u{200c}' {
                    0
                } else if c.is_whitespace() {
                    1
                } else {
                    2
                }
            };
            let kind = class(self.doc.chars[at].0);
            let mut start = at;
            let mut end = at + 1;
            while start > 0 && class(self.doc.chars[start - 1].0) == kind {
                start -= 1;
            }
            while end < self.doc.len() && class(self.doc.chars[end].0) == kind {
                end += 1;
            }
            self.mark(start, false);
            self.mark(end, true);
        }
        pub fn paste_plain(&mut self, text: &str) -> bool {
            let chars: Vec<_> = text
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\t', "    ")
                .chars()
                .filter(|&ch| ch == '\n' || !ch.is_control())
                .take(MAX_CHARS + 1)
                .map(|c| (c, self.next.clone()))
                .collect();
            !chars.is_empty()
                && self.paste(&Document {
                    chars,
                    right: self.doc.right,
                    ..Default::default()
                })
        }
        pub fn type_unit(&mut self, unit: u16) -> bool {
            if (0xd800..=0xdbff).contains(&unit) {
                self.high = Some(unit);
                return true;
            }
            let mut units = self
                .high
                .take()
                .filter(|_| (0xdc00..=0xdfff).contains(&unit))
                .into_iter()
                .chain([unit]);
            let Some(Ok(mut c)) = char::decode_utf16(&mut units).next() else {
                return true;
            };
            if c == '\r' {
                c = '\n';
            }
            if c.is_control() && c != '\n' {
                return true;
            }
            self.paste(&Document {
                chars: vec![(c, self.next.clone())],
                right: self.doc.right,
                ..Default::default()
            })
        }
        pub fn delete(&mut self, back: bool) {
            let mut r = self.range();
            let mut affinity = None;
            if r.is_empty() {
                affinity = self.affinity;
                let target = if back { self.caret.checked_sub(1) } else { Some(self.caret) };
                let Some(i) = target.filter(|&i| i < self.doc.len()) else { return };
                r = i..i + 1;
                while r.start > 0 && !self.doc.stop(r.start) {
                    r.start -= 1;
                }
                while r.end < self.doc.len() && !self.doc.stop(r.end) {
                    r.end += 1;
                }
            }
            let caret = r.start;
            self.doc.chars.drain(r);
            self.mark(caret, false);
            self.affinity = affinity;
        }
    }
    fn continuation(c: char) -> bool {
        matches!(c as u32,0x300..=0x36f|0x64b..=0x65f|0x670|0x6d6..=0x6ed|0x200d|0xfe00..=0xfe0f|0xe0100..=0xe01ef|0x1f3fb..=0x1f3ff)
    }
    impl Document {
        fn stop(&self, i: usize) -> bool {
            i == 0 || i >= self.len() || self.chars[i].0 == '\n' || self.chars[i - 1].0 == '\n'
                || !continuation(self.chars[i].0) && self.chars[i - 1].0 != '\u{200d}'
        }
    }

    // Positions are Unicode scalar indices, never UTF-16 halves or byte offsets. Each
    // fragment is reshaped at its real line break. Its CP edges drive both hits and paint.
    #[derive(Clone, Debug)]
    struct Fragment {
        range: Range<usize>,
        level: u8,
        join_before: bool,
        join_after: bool,
        // Concrete, measured input for paint. The chosen face is a copy, never
        // written into the document when substituting a missing family/glyph.
        style: Style,
        weight: u16,
        units: Vec<u16>,
        x: i32,
        y: i32,
        edges: Vec<i32>,
        glyph_height: i32,
    }
    #[derive(Clone, Copy, Debug)]
    struct Stop {
        x: i32,
        pos: usize,
        level: u8,
        before: bool, // this run has a character logically before this stop
        after: bool,
    }
    impl Stop {
        fn touching(self, left: bool) -> bool {
            if left != (self.level % 2 == 1) {
                self.before
            } else {
                self.after
            }
        }
    }
    #[derive(Clone, Debug)]
    struct Line {
        right: bool,
        top: i32,
        height: i32,
        stops: Vec<Stop>,
    }
    impl Line {
        fn nearest(&self, x: f32) -> Option<usize> {
            // At a shared edge favor the run under the pointer. A hit exactly
            // on the seam belongs to the lower (outer) embedding level.
            self.stops.iter().enumerate().min_by_key(|(_, s)| {
                let edge = s.x as f32;
                let misses_side = x != edge && !s.touching(x < edge);
                (s.x.abs_diff(x.round() as i32), misses_side, s.level)
            }).map(|(i, _)| i)
        }
    }
    #[derive(Clone, Debug, Default)]
    pub struct Layout {
        fragments: Vec<Fragment>,
        lines: Vec<Line>,
        height: i32,
    }
    impl Layout {
        pub fn height(&self) -> f32 {
            self.height as f32 / SCALE
        }
        pub fn cursor(&self, e: &Editor) -> Option<(f32, f32)> {
            let (i, j) = self.position(e)?;
            let l = &self.lines[i];
            Some((l.stops[j].x as f32 / SCALE, (l.top + l.height) as f32 / SCALE))
        }
        pub fn cursor_line(&self, e: &Editor) -> Option<(f32, f32)> {
            let (i, _) = self.position(e)?;
            let l = &self.lines[i];
            Some((l.top as f32 / SCALE, (l.top + l.height) as f32 / SCALE))
        }
        fn locate(&self, x: f32, y: f32) -> Option<(usize, usize)> {
            let i = self.lines.iter().position(|l| y * SCALE < (l.top + l.height) as f32)
                .or_else(|| self.lines.len().checked_sub(1))?;
            Some((i, self.lines[i].nearest(x * SCALE)?))
        }
        pub fn hit(&self, x: f32, y: f32) -> usize {
            self.locate(x, y).map_or(0, |(i, j)| self.lines[i].stops[j].pos)
        }
        pub fn place(&self, e: &mut Editor, x: f32, y: f32, extend: bool) {
            if let Some((i, j)) = self.locate(x, y) {
                self.bind(e, i, j, extend);
            }
        }
        fn bind(&self, e: &mut Editor, i: usize, j: usize, extend: bool) {
            let line = &self.lines[i];
            let stop = line.stops[j];
            e.mark(stop.pos, extend);
            e.affinity = Some(Affinity {
                line: i,
                level: stop.level,
            });
        }
        fn position(&self, e: &Editor) -> Option<(usize, usize)> {
            if let Some(a) = e.affinity {
                if let Some(j) = self.lines.get(a.line)
                    .and_then(|l| l.stops.iter().position(|p| p.pos == e.caret && p.level == a.level))
                {
                    return Some((a.line, j));
                }
            }
            self.lines.iter().enumerate().rev().find_map(|(i, line)| {
                line.stops.iter().enumerate().filter(|(_, s)| s.pos == e.caret)
                    .min_by_key(|(_, s)| s.level).map(|(j, _)| (i, j))
            })
        }
        pub fn arrow(&self, e: &mut Editor, dx: i32, dy: i32, shift: bool) {
            let Some((i, j)) = self.position(e) else { return };
            let line = &self.lines[i];
            let x = line.stops[j].x;
            let target = if dy != 0 {
                i.checked_add_signed(dy.signum() as isize).and_then(|n| {
                    Some((n, self.lines.get(n)?.nearest(x as f32)?))
                })
            } else if dx != 0 {
                // Multiple Unicode positions at one x are one visual step.
                let further = if dx < 0 {
                    line.stops[..j].iter().rev().find(|s| s.x < x)
                } else {
                    line.stops[j + 1..].iter().find(|s| s.x > x)
                };
                if let Some(next) = further {
                    line.nearest(next.x as f32).map(|n| (i, n))
                } else {
                    // A fixed flow through the lines prevents returning to the
                    // previous paragraph forever when the base direction flips.
                    let forward = (dx < 0) == self.lines[0].right;
                    i.checked_add_signed(if forward { 1 } else { -1 }).and_then(|n| {
                        let stops = &self.lines.get(n)?.stops;
                        let edge = if dx < 0 { stops.last()? } else { stops.first()? };
                        Some((n, self.lines[n].nearest(edge.x as f32)?))
                    })
                }
            } else {
                None
            };
            if let Some((row, mut col)) = target {
                if shift && row == i {
                    // Shift across a seam should mark the letter crossed, not
                    // the other end of the run (or nothing at a one-letter island).
                    let to = line.stops[col];
                    let from_side = line.stops.iter().find(|s| s.x == x && s.touching(dx < 0));
                    let to_side = line.stops.iter().position(|s| s.x == to.x && s.touching(dx > 0));
                    if let (Some(from), Some(end)) = (from_side, to_side) {
                        if e.range().is_empty() && !(from.pos == to.pos && line.stops[end].pos == e.caret) {
                            e.anchor = from.pos;
                            col = end;
                        } else if from.pos == e.caret {
                            col = end;
                        }
                    }
                }
                self.bind(e, row, col, shift);
            }
        }
    }
    fn direction(d: &Document, r: Range<usize>) -> bool {
        d.chars[r]
            .iter()
            .map(|x| x.0)
            .find(|c| c.is_alphabetic() && !continuation(*c))
            .map_or(d.right, rtl_char)
    }
    fn rtl_char(c: char) -> bool {
        matches!(c as u32,0x590..=0x8ff|0xfb1d..=0xfdff|0xfe70..=0xfefc)
    }
    // A deliberately small two-direction resolver for ordinary Persian, Arabic
    // and Latin notes. Not UAX #9: no explicit embeddings/overrides/isolates or
    // general Unicode bracket database. Levels 0/1 are the outer directions;
    // level 2 keeps numbers and Latin islands in visual LTR order inside RTL.
    fn levels(text: &[(char, Style)], right: bool, out: &mut [u8]) {
        #[derive(Clone, Copy, PartialEq)]
        enum Class {
            Left,
            Right,
            Number,
            Neutral,
        }
        use Class::*;
        let base = if right { Right } else { Left };
        let mut classes = Vec::with_capacity(text.len());
        for (c, _) in text {
            let class = match *c {
                '0'..='9' | '۰'..='۹' | '٠'..='٩' => Number,
                '\u{200e}' => Left,
                '\u{200f}' | '\u{061c}' => Right,
                ch if continuation(ch) || ch == '\u{200c}' => classes.last().copied().unwrap_or(base),
                ch if ch.is_alphabetic() => {
                    if rtl_char(ch) {
                        Right
                    } else {
                        Left
                    }
                }
                _ => Neutral,
            };
            classes.push(class);
        }
        // Keep decimal, grouping, date and time separators between digits in
        // their numeric run. Signs immediately beside a number travel with it.
        for (i, (ch, _)) in text.iter().enumerate() {
            let left = i > 0 && classes[i - 1] == Number;
            let next = classes.get(i + 1) == Some(&Number);
            if left && next && matches!(ch, '.' | ',' | '٫' | '٬' | ':' | '/' | '-')
                || left && matches!(ch, '%' | '٪')
                || next && matches!(ch, '+' | '-' | '−')
            {
                classes[i] = Number;
            }
        }
        // Treat an ordinary bracket pair as part of the enclosed island.
        // One neutral pair may straddle a style boundary; resolve before runs.
        let mut stack = Vec::new();
        for (i, (ch, _)) in text.iter().enumerate() {
            let close = match *ch {
                '(' => ')',
                '[' => ']',
                '{' => '}',
                '<' => '>',
                '«' => '»',
                _ => '\0',
            };
            if close != '\0' && stack.len() < 32 {
                stack.push((close, i));
            } else if let Some(&(end, start)) = stack.last() {
                if *ch == end {
                    stack.pop();
                    if let Some(&class) = classes[start + 1..i].iter().find(|&&c| c != Neutral) {
                        classes[start] = class;
                        classes[i] = class;
                    }
                }
            }
        }
        let mut prior = base;
        let mut begin = 0;
        for (i, &class) in classes.iter().chain(std::iter::once(&base)).enumerate() {
            if class == Neutral {
                continue;
            }
            let effective = if class == Number { prior } else { class };
            let gap = if prior == effective { prior } else { base };
            out[begin..i].fill(if gap == Right {
                1
            } else if right {
                2
            } else {
                0
            });
            if i < out.len() {
                out[i] = if class == Right {
                    1
                } else if right || class == Number && prior == Right {
                    2
                } else {
                    0
                };
            }
            begin = i + 1;
            prior = effective;
        }
    }

    // Do not split connected Persian letters into isolated shapes at a paint/style
    // boundary. The ZWJs are shaping context only, never stored or counted as text.
    // A real line break, a non-joining predecessor or an explicit ZWNJ ends the join.
    fn joins(d: &Document, i: usize) -> bool {
        let letter = |c: char| c.is_alphabetic() && matches!(c as u32, 0x620..=0x6ff) && c != 'ء';
        let Some(prev) = d.chars[..i].iter().rev().map(|x| x.0).find(|c| !continuation(*c)) else {
            return false;
        };
        letter(prev)
            && !matches!(
                prev,
                'آ' | 'أ' | 'إ' | 'ا' | 'ؤ' | 'ة' | 'د' | 'ذ' | 'ر' | 'ز' | 'ژ' | 'و' | 'ٱ' | 'ۀ'
            )
            && letter(d.chars[i].0)
    }
    fn make_runs(d: &Document, r: Range<usize>, levels: &[u8]) -> Vec<Fragment> {
        let mut runs = Vec::new();
        let mut start = r.start;
        while start < r.end {
            // ExtTextOutW accepts at most 8192 UTF-16 units. Reserve both
            // joining controls; never split a scalar into surrogate halves.
            let mut end = start;
            let mut count = 0;
            while end < r.end && levels[start] == levels[end] && d.chars[start].1 == d.chars[end].1 {
                count += d.chars[end].0.len_utf16();
                if count > 8190 {
                    break;
                }
                end += 1;
            }
            runs.push(fragment(d, start..end, levels[start], start > r.start && joins(d, start),
                end < r.end && joins(d, end)));
            start = end;
        }
        runs
    }
    fn fragment(d: &Document, range: Range<usize>, level: u8, join_before: bool, join_after: bool) -> Fragment {
        let mut units = Vec::with_capacity(range.len() + 2);
        if join_before { units.push(0x200d); }
        for (ch, _) in &d.chars[range.clone()] { units.extend_from_slice(ch.encode_utf16(&mut [0; 2])); }
        if join_after { units.push(0x200d); }
        Fragment { style: d.chars[range.start].1.clone(), range, level, join_before, join_after,
            weight: 400, units, x: 0, y: 0, edges: vec![], glyph_height: 0 }
    }

    // Reuse completed lines (and paragraphs) during typing, without assuming
    // that a new scalar cannot change the bidi order, wrapping or joining.
    #[derive(PartialEq, Eq, Hash)]
    struct ShapeKey {
        face: Arc<str>, size: u8, level: u8, join_before: bool, join_after: bool, units: Vec<u16>,
    }
    #[derive(Default)]
    struct Shapes {
        runs: std::collections::HashMap<ShapeKey, Vec<Fragment>>,
        units: usize,
    }
    #[derive(Default)]
    struct Measurer { epoch: u64, canvas: Option<Box<dyn FontCanvas>>, shapes: Shapes }
    thread_local! { static MEASURER: std::cell::RefCell<Measurer> = Default::default(); }

    fn shaped(d: &Document, runs: Vec<Fragment>, canvas: &mut dyn FontCanvas, memo: &mut Shapes, fonts: &[String]) -> Option<Vec<Fragment>> {
        let mut result = Vec::new();
        for r in runs {
            let start = r.range.start;
            let color = r.style.color;
            let key = ShapeKey { face: r.style.face.clone(), size: r.style.size, level: r.level,
                join_before: r.join_before, join_after: r.join_after, units: r.units.clone() };
            if let Some(hits) = memo.runs.get(&key) {
                result.extend(hits.iter().cloned().map(|mut f| {
                    f.range = start + f.range.start..start + f.range.end;
                    f.style.color = color;
                    f
                }));
                continue;
            }
            let runs = resolve(d, r, canvas, fonts)?;
            // Long growing paragraphs are unlikely hits. Don't evict the
            // unchanged wrapped lines just to remember an entire paragraph.
            if key.units.len() <= 512 {
                if memo.runs.len() >= 512 || memo.units + key.units.len() > 32768 { *memo = Shapes::default(); }
                memo.units += key.units.len();
                memo.runs.insert(key, runs.iter().cloned().map(|mut f| {
                    f.range = f.range.start - start..f.range.end - start;
                    f
                }).collect());
            }
            result.extend(runs);
        }
        Some(result)
    }

    fn printable_unit(u: u16) -> bool { !matches!(u, 0x200c..=0x200f | 0xfe00..=0xfe0f) }

    fn resolve(d: &Document, mut r: Fragment, canvas: &mut dyn FontCanvas, fonts: &[String]) -> Option<Vec<Fragment>> {
        let mut choices = Vec::with_capacity(3);
        for requested in [r.style.face.as_ref(), FALLBACK, "Tahoma"] {
            if let Some(face) = fonts.iter().find(|f| same_family(f, requested)) {
                if !choices.contains(&face.as_str()) { choices.push(face.as_str()); }
            }
        }
        let first = choices.iter().copied().find(|f| canvas.select_weight(f, r.style.size, r.weight).is_some())?;
        let probe: Vec<_> = r.units.iter().copied().filter(|&u| printable_unit(u)).collect();
        // Usually the selected font covers the entire logical run. Keep that
        // shaping intact and use one batch coverage query, even for long lines.
        if probe.is_empty() || canvas.covers(&probe) == Some(true) {
            r.measure_with(canvas, first, false)?;
            return Some(vec![r]);
        }
        // If a glyph is missing, find the first covering face for its entire
        // cluster or connected Persian word. Neighbours outside the connected
        // sequence that the chosen family covers stay in that family.
        let clusters: Vec<_> = r.range.clone().filter(|&i| i == r.range.start || d.stop(i) && !joins(d, i))
            .chain(std::iter::once(r.range.end)).collect();
        let mut spans = Vec::with_capacity(clusters.len() - 1);
        let mut utf16 = 0;
        for c in clusters.windows(2) {
            let n = d.chars[c[0]..c[1]].iter().map(|p| {
                let b = &mut [0; 2];
                p.0.encode_utf16(b).iter().filter(|&&u| printable_unit(u)).count()
            }).sum::<usize>();
            spans.push(utf16..utf16 + n);
            utf16 += n;
        }
        let mut selected = vec![None; spans.len()];
        for face in choices {
            let Some(()) = canvas.select_weight(face, r.style.size, r.weight) else { continue };
            let coverage = canvas.glyph_coverage(&probe);
            for (chosen, span) in selected.iter_mut().zip(&spans) {
                if chosen.is_none() && (span.is_empty() || coverage.as_ref().and_then(|c| c.get(span.clone()))
                    .map_or_else(|| canvas.covers(&probe[span.clone()]) == Some(true), |c| c.iter().all(|&ok| ok))) {
                    *chosen = Some(face);
                }
            }
            if selected.iter().all(Option::is_some) { break; }
        }
        // If no tested face has the glyph, keep GDI's linking on the first
        // installed face. Never remove the character or rewrite the stored style.
        let selected: Vec<_> = selected.into_iter().map(|f| f.unwrap_or(first)).collect();
        let mut runs = Vec::new();
        let mut start = 0;
        for group in selected.chunk_by(|a, b| a == b) {
            let end = start + group.len();
            let range = clusters[start]..clusters[end];
            let before = if start == 0 { r.join_before } else { joins(d, range.start) };
            let after = if end == selected.len() { r.join_after } else { joins(d, range.end) };
            let mut f = fragment(d, range, r.level, before, after);
            f.weight = r.weight;
            f.style = r.style.clone();
            f.measure_with(canvas, group[0], false)?;
            runs.push(f);
            start = end;
        }
        Some(runs)
    }

    // A soft line ending can bisect an embedded phrase. Its trailing spaces
    // belong to the paragraph edge, not to the embedded RTL/LTR island (L1).
    fn wrapped_runs(d: &Document, r: Range<usize>, directions: &[u8], right: bool) -> Vec<Fragment> {
        let mut end = r.end;
        while end > r.start && d.chars[end - 1].0.is_whitespace() {
            end -= 1;
        }
        if directions[end..r.end].iter().all(|&l| l == right as u8) {
            return make_runs(d, r, directions);
        }
        let mut runs = make_runs(d, r.start..end, directions);
        let mut spaces = make_runs(d, end..r.end, directions);
        for f in &mut spaces {
            f.level = right as u8;
        }
        runs.extend(spaces);
        runs
    }
    fn visual_order(runs: &mut [Fragment]) {
        // Unicode bidi L2: reverse contiguous sequences down to the lowest odd level.
        let max = runs.iter().map(|r| r.level).max().unwrap_or(0);
        for level in (1..=max).rev() {
            for group in runs.split_mut(|r| r.level < level) {
                group.reverse();
            }
        }
    }
    #[cfg(test)]
    thread_local! {
        static CALLS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    }
    fn layout(d: &Document, width: f32, canvas: &mut dyn FontCanvas, memo: &mut Shapes, legacy: bool) -> Option<Layout> {
        #[cfg(test)]
        {
            let (l, r) = CALLS.get();
            CALLS.set((l + 1, r));
        }
        if !(24.0..=MAX_WIDTH).contains(&width) || !d.valid_encoding() {
            return None;
        }
        let fonts = backend()?.faces();
        let mut shape_runs = |mut runs: Vec<Fragment>| {
            if legacy {
                // 39.6 measures each whole run in a single face. Recompute
                // wrapping with those advances, not the new per-cluster ones.
                for r in &mut runs { r.measure(canvas, true)?; }
                Some(runs)
            } else {
                shaped(d, runs, canvas, memo, &fonts)
            }
        };
        let room = (width * SCALE).round() as i32 - 2 * PAD;
        let mut result = Layout {
            height: PAD,
            ..Default::default()
        };
        let mut directions = vec![0; d.len()];
        let mut advances = vec![0; d.len()];
        let mut para = 0;
        loop {
            let end = (para..d.len()).find(|&i| d.chars[i].0 == '\n').unwrap_or(d.len());
            let rtl = direction(d, para..end);
            levels(&d.chars[para..end], rtl, &mut directions[para..end]);
            for run in shape_runs(make_runs(d, para..end, &directions))? {
                for (i, p) in run.range.zip(run.edges.windows(2)) {
                    advances[i] = (p[0] - p[1]).abs();
                }
            }
            let mut start = para;
            loop {
                let mut stop = start;
                let mut word = None;
                let mut w = 0i32;
                while stop < end {
                    let c = d.chars[stop].0;
                    w = w.checked_add(advances[stop])?;
                    if w > room && stop > start && d.stop(stop) {
                        if let Some(i) = word {
                            stop = i;
                        }
                        break;
                    }
                    stop += 1;
                    if (c.is_whitespace() || c == '-') && d.stop(stop) {
                        word = Some(stop);
                    }
                }
                let (mut runs, total) = loop {
                    let runs = shape_runs(wrapped_runs(d, start..stop, &directions, rtl))?;
                    let mut total = 0i32;
                    for r in &runs {
                        total = total.checked_add(*r.edges.iter().max()?)?;
                    }
                    if total <= room {
                        break (runs, total);
                    }
                    // Contextual Arabic forms can grow after a split. Never clip a glyph.
                    stop = (start + 1..stop).rev().find(|&i| d.stop(i))?;
                };
                visual_order(&mut runs);
                let mut x = PAD + if rtl { room - total } else { 0 };
                let size = d.chars[start..stop]
                    .iter()
                    .map(|c| c.1.size)
                    .max()
                    .or_else(|| d.style(start.saturating_sub(1)).map(|s| s.size))
                    .unwrap_or(14);
                let height = if legacy {
                    3 * i32::from(size)
                } else {
                    runs.iter().map(|r| r.glyph_height + 2 * (i32::from(size) - i32::from(r.style.size)))
                        .fold(3 * i32::from(size), i32::max)
                };
                let mut stops = Vec::new();
                let origin = x;
                for r in &mut runs {
                    r.x = x;
                    r.y = result.height + (i32::from(size) - i32::from(d.chars[r.range.start].1.size)) * 2;
                    for (offset, edge) in r.edges.iter().enumerate() {
                        let i = r.range.start + offset;
                        if d.stop(i) {
                            stops.push(Stop {
                                x: x + edge,
                                pos: i,
                                level: r.level,
                                before: i > r.range.start,
                                after: i < r.range.end,
                            });
                        }
                    }
                    x += r.edges.iter().max()?;
                }
                if stops.is_empty() {
                    stops.push(Stop { x: origin, pos: start, level: rtl as u8, before: false, after: false });
                }
                stops.sort_by_key(|p| p.x);
                result.fragments.extend(runs);
                result.lines.push(Line {
                    right: rtl,
                    top: result.height,
                    height,
                    stops,
                });
                result.height += height;
                if result.height + PAD > (MAX_HEIGHT * SCALE) as i32 {
                    return None;
                }
                if stop == end {
                    break;
                }
                start = stop;
            }
            if end == d.len() {
                break;
            }
            para = end + 1;
        }
        result.height += PAD;
        Some(result)
    }
    fn measure_layout(d: &Document, width: f32, legacy: bool) -> Option<Layout> {
        MEASURER.with_borrow_mut(|m| {
            let epoch = font_epoch();
            if m.epoch != epoch { *m = Measurer { epoch, ..Default::default() }; }
            if m.canvas.is_none() { m.canvas = Some((backend()?.canvas)(1, 1)?); }
            layout(d, width, m.canvas.as_mut()?.as_mut(), &mut m.shapes, legacy)
        })
    }
    pub fn measure(d: &Document, width: f32) -> Option<Layout> {
        measure_layout(d, width, false)
    }

    /// Use one projection for an unchanged saved item in the editor, on the
    /// page and in export. New or changed drafts still use `measure`.
    pub fn measure_saved(item: &Item) -> Option<(Rect, Layout)> {
        measure_saved_for(item, false)
    }
    pub fn measure_saved_for(item: &Item, legacy: bool) -> Option<(Rect, Layout)> {
        let d = Document::read(item)?;
        let (w, h) = dimensions(item.bounds)?;
        let attempt = |legacy| {
            let l = measure_layout(&d, item.bounds.w(), legacy)?;
            let rendered_h = h.max(l.height as usize);
            let bounds = picture_bounds(item.bounds, h, rendered_h)?;
            (w * rendered_h <= 4_000_000).then_some((bounds, l))
        };
        if legacy { attempt(true) } else { attempt(false).or_else(|| attempt(true)) }
    }
    // Headings reuse the box shaper and real caret stops, but never wrap,
    // persist a weight/ellipsis, or include the box frame and drag handles.
    fn heading_runs(d: &Document, weight: u16, canvas: &mut dyn FontCanvas) -> Option<(Vec<Fragment>, i32)> {
        let rtl = direction(d, 0..d.len());
        let mut dirs = vec![0; d.len()];
        levels(&d.chars, rtl, &mut dirs);
        let mut runs = wrapped_runs(d, 0..d.len(), &dirs, rtl);
        visual_order(&mut runs);
        let mut total = 0i32;
        for r in &mut runs {
            r.weight = weight;
            r.measure(canvas, false)?;
            r.x = total;
            r.y = (66 - 3 * i32::from(r.style.size)) / 2;
            total = total.checked_add(*r.edges.iter().max()?)?;
        }
        Some((runs, total))
    }
    fn heading_document(e: &Editor) -> Option<Document> {
        if e.doc.len() > 257 { return None; }
        let mut d = e.doc.clone();
        for (c, _) in &mut d.chars {
            if c.is_control() { *c = ' '; }
        }
        Some(d)
    }
    pub fn heading_width(editor: &Editor, weight: u16) -> Option<f32> {
        let d = heading_document(editor)?;
        let (_, total) = heading_runs(&d, weight, (backend()?.canvas)(1, 1)?.as_mut())?;
        Some(total as f32 / SCALE)
    }
    /// The 75-point heading reserves 33 for the date. Large titles can use
    /// the spare nine points above their ordinary 33-point row, not the date.
    pub fn title_row_pt(look: &crate::model::TitleLook) -> f32 { title_rows(look.size) as f32 / SCALE }

    fn title_rows(size: u8) -> i32 { if size > 22 { 84 } else { 66 } }

    fn title_runs(d: &Document, canvas: &mut dyn FontCanvas, chosen: &Style) -> Option<(Vec<Fragment>, i32)> {
        let rtl = direction(d, 0..d.len());
        let mut dirs = vec![0; d.len()];
        levels(&d.chars, rtl, &mut dirs);
        let source = wrapped_runs(d, 0..d.len(), &dirs, rtl);
        let fonts = backend()?.faces();
        let rows = title_rows(chosen.size);
        let height = |r: &Fragment| r.glyph_height.max(3 * i32::from(r.style.size));
        // Largest integral size which fits the real font metrics. This changes
        // only the projection, not the selected size, style or caret indices.
        for size in (1..=chosen.size).rev() {
            let mut runs = Vec::new();
            for run in &source {
                let mut run = run.clone();
                run.weight = 600;
                run.style = chosen.clone();
                run.style.size = size;
                // `resolve` may build new fragments from the document. At a
                // fitted size it must use the same style for those fragments.
                runs.extend(resolve(d, run, canvas, &fonts)?);
            }
            let h = runs.iter().map(height).max().unwrap_or(0);
            if h > rows { continue; }
            visual_order(&mut runs);
            let mut width = 0i32;
            for run in &mut runs {
                run.x = width;
                run.y = if chosen.size > 22 { rows - h } else { (rows - h) / 2 };
                width = width.checked_add(*run.edges.iter().max()?)?;
            }
            return Some((runs, width));
        }
        None
    }

    fn title_document(editor: &Editor) -> Option<Document> {
        let mut d = heading_document(editor)?;
        for (_, style) in &mut d.chars { *style = editor.next.clone(); }
        Some(d)
    }

    pub fn title_width(editor: &Editor) -> Option<f32> {
        let d = title_document(editor)?;
        let (_, total) = title_runs(&d, (backend()?.canvas)(1, 1)?.as_mut(), &editor.next)?;
        Some(total as f32 / SCALE)
    }

    // Layout, wrapping, caret stops and the storage budget stay in 144-dpi
    // units. Only the final paint uses device pixels. 96 subdivisions cover
    // common display DPIs and zoom steps without a floating-point cache key.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    struct Density(usize);
    impl Density {
        const BASE: Self = Self(96);
        fn screen(px_per_pt: f64) -> Self {
            Self((px_per_pt * 48.).round().clamp(96., 1536.) as usize)
        }
        fn px(self, n: usize) -> usize { (n * self.0 + 48) / 96 }
        fn signed(self, n: i32) -> i32 {
            (self.px(n.unsigned_abs() as usize) as i32) * n.signum()
        }
        fn span(self, r: Range<usize>) -> Range<usize> { self.px(r.start)..self.px(r.end) }
        // Bound each enhanced surface and all extra pixels in a frame. Never
        // reject a previously drawable box just because the user zoomed in.
        fn bounded(mut self, w: usize, h: usize, extra: usize) -> Self {
            let limit = 6_000_000.min(w * h + extra);
            while self != Self::BASE && (self.px(w) * self.px(h) > limit || self.px(h) > 65535) {
                self.0 = (self.0 * 3 / 4).max(Self::BASE.0);
            }
            self
        }
        fn paint(self, canvas: &mut dyn FontCanvas, r: &Fragment, top: i32, color: Color) -> Option<()> {
            let em = self.signed(2 * i32::from(r.style.size));
            canvas.select_pixels(&r.style.face, em, r.weight)?;
            let right = r.level % 2 == 1;
            let y = self.signed(r.y) - top;
            if self == Self::BASE {
                return canvas.paint(&r.units, right, r.x, y, color);
            }
            // GDI hints advances at the chosen em. Re-anchor at ordinary
            // spaces so rounding cannot accumulate across the line. Never
            // split a joined word, grapheme or UTF-16 surrogate pair. The
            // optional joining controls belong to paint, not the caret map.
            let dx = canvas.cumulative(&r.units)?;
            let mut start = 0;
            let mut a = 0;
            let mut selected = em;
            for word in r.units.split(|&u| u == 32) {
                let end = start + word.len();
                if !word.is_empty() {
                    let scalars = word.iter().filter(|&&u| !(0xdc00..=0xdfff).contains(&u)).count();
                    let b = a + scalars - usize::from(start == 0 && r.join_before)
                        - usize::from(end == r.units.len() && r.join_after);
                    let edge = |i| self.signed(r.x + r.edges[i]);
                    let x = edge(a).min(edge(b));
                    let span = edge(a).max(edge(b)) - x;
                    let width = dx[end - 1] - if start == 0 { 0 } else { dx[start - 1] };
                    // A small overrun fits in the following space. At a run
                    // boundary, or for a long word, fit its em to the slot.
                    let limit = if right { a.saturating_sub(1) } else { (b + 1).min(r.edges.len() - 1) };
                    let fit = if span > 0 && width > span && width > edge(limit) - x {
                        ((i64::from(em) * i64::from(span) / i64::from(width)) as i32).max(1)
                    } else { em };
                    if fit != selected {
                        canvas.select_pixels(&r.style.face, fit, r.weight)?;
                        selected = fit;
                    }
                    canvas.paint(word, right, x, y, color)?;
                    a = b;
                }
                start = end + 1;
                a += 1;
            }
            Some(())
        }
    }

    /// Use the title's uniform `editor.next` style in both preview and edit.
    pub fn title_line(editor: &Editor, width_pt: f32, paper: Color,
        editing_pt_per_dip: Option<f32>) -> Option<(Layout, Arc<Picture>)> {
        title_line_at(editor, width_pt, paper, editing_pt_per_dip, 2.)
    }

    pub fn title_line_at(editor: &Editor, width_pt: f32, paper: Color,
        editing_pt_per_dip: Option<f32>, px_per_pt: f64) -> Option<(Layout, Arc<Picture>)> {
        heading_line_with(editor, title_document(editor)?, width_pt, paper, editing_pt_per_dip, title_rows(editor.next.size),
            Density::screen(px_per_pt), |d, canvas| title_runs(d, canvas, &editor.next))
    }

    /// `doc.right` anchors the row to the page. The first strong character
    /// independently determines visual ordering. The UI paints the live caret
    /// from this same layout (including the scroll offset) at its own DPI.
    pub fn heading_line(editor: &Editor, width_pt: f32, weight: u16, paper: Color,
        editing_pt_per_dip: Option<f32>) -> Option<(Layout, Arc<Picture>)> {
        heading_line_at(editor, width_pt, weight, paper, editing_pt_per_dip, 2.)
    }

    pub fn heading_line_at(editor: &Editor, width_pt: f32, weight: u16, paper: Color,
        editing_pt_per_dip: Option<f32>, px_per_pt: f64) -> Option<(Layout, Arc<Picture>)> {
        heading_line_with(editor, heading_document(editor)?, width_pt, paper, editing_pt_per_dip, 66,
            Density::screen(px_per_pt), |d, canvas| heading_runs(d, weight, canvas))
    }

    fn heading_line_with(editor: &Editor, d: Document, width_pt: f32, paper: Color,
        editing_pt_per_dip: Option<f32>, rows: i32, density: Density,
        shape: impl Fn(&Document, &mut dyn FontCanvas) -> Option<(Vec<Fragment>, i32)>,
    ) -> Option<(Layout, Arc<Picture>)> {
        if !(1.0..=MAX_WIDTH).contains(&width_pt) { return None; }
        let w = (width_pt * SCALE).round() as i32;
        let mut canvas = (backend()?.canvas)(1, 1)?;
        let (mut runs, mut total) = shape(&d, canvas.as_mut())?;
        if total > w && editing_pt_per_dip.is_none() {
            // Re-shape at cluster boundaries, not at UTF-8 bytes. Arabic
            // joining at the new edge may change the measured advance.
            let mut short = d.clone();
            let mut stops = (0..d.len()).filter(|&i| d.stop(i)).collect::<Vec<_>>();
            let mut best = None;
            while !stops.is_empty() {
                let m = stops.len() / 2;
                let n = stops[m];
                short.chars.clone_from(&d.chars);
                short.chars.truncate(n);
                short.chars.push(('…', d.chars[n].1.clone()));
                let candidate = shape(&short, canvas.as_mut())?;
                if candidate.1 <= w {
                    best = Some(candidate);
                    stops.drain(..=m);
                } else { stops.truncate(m); }
            }
            (runs, total) = best.unwrap_or_default();
        }
        let mut stops = Vec::new();
        for r in &runs {
            for (offset, edge) in r.edges.iter().enumerate() {
                let pos = r.range.start + offset;
                if d.stop(pos) {
                    stops.push(Stop { x: r.x + edge, pos, level: r.level,
                        before: pos > r.range.start, after: pos < r.range.end });
                }
            }
        }
        let right = direction(&d, 0..d.len());
        if stops.is_empty() { stops.push(Stop { x: 0, pos: 0, level: right as u8, before: false, after: false }); }
        stops.sort_by_key(|s| s.x);
        let mut l = Layout { fragments: runs, lines: vec![Line { right, top: 0, height: rows, stops }], height: rows };
        let mut shift = if d.right { w - total } else { 0 };
        if let Some(pt) = editing_pt_per_dip {
            if !pt.is_finite() || pt <= 0. { return None; }
            if total > w {
                let (_, j) = l.position(editor)?;
                let x = l.lines[0].stops[j].x;
                let margin = ((2. * pt * SCALE).ceil() as i32).min(w / 2);
                shift = shift.clamp(margin - x, w - margin - x).clamp(w - total, 0);
            }
        }
        for r in &mut l.fragments { r.x += shift; }
        for stop in &mut l.lines[0].stops { stop.x += shift; }
        let selection = editing_pt_per_dip.map_or(0..0, |_| editor.range());
        let density = density.bounded(w as usize, rows as usize, 6_000_000);
        let draw = |d: Density| {
            let pixels = raster_at(&l.fragments, w as usize, rows as usize, paper, &selection, d)?;
            rgb_picture(d.px(w as usize), pixels)
        };
        let picture = draw(density).or_else(|| if density != Density::BASE { draw(Density::BASE) } else { None })?;
        Some((l, picture))
    }

    pub fn installed_fonts() -> Vec<String> {
        backend().map_or_else(Vec::new, |b| b.faces().to_vec())
    }
    fn dimensions(rect: Rect) -> Option<(usize, usize)> {
        if !valid_bounds(rect) {
            return None;
        }
        let (w, h) = (
            (rect.w() * SCALE).round() as usize,
            (rect.h() * SCALE).round() as usize,
        );
        (w * h <= 4_000_000).then_some((w, h))
    }
    pub fn fits(rect: Rect) -> bool {
        dimensions(rect).is_some()
    }
    // BGRX is only the native drawing surface. Build a straight-alpha picture:
    // ordinary text needs one white-on-black mask, not a paper-colour bitmap.
    fn transparent_glyphs(runs: &[Fragment], w: usize, rows: Range<usize>, d: Density) -> Option<(Vec<Color>, Vec<u8>)> {
        #[cfg(test)]
        {
            let (l, r) = CALLS.get();
            CALLS.set((l, r + 1));
        }
        let count = w * rows.len();
        let mut visible = runs.iter().filter(|r| {
            // Include the line box and an em on either side for font overhang.
            let em = 2 * i32::from(r.style.size);
            d.signed(r.y - em) < rows.end as i32 && d.signed(r.y + (3 * em).max(r.glyph_height + em)) > rows.start as i32
        }).peekable();
        let Some(first) = visible.peek() else { return Some((vec![[0; 3]; count], vec![0; count])); };
        let color = first.style.color;
        let uniform = visible.clone().all(|r| r.style.color == color);
        let mut canvas = (backend()?.canvas)(w, rows.len())?;
        let mut paint = |bg, mask| -> Option<()> {
            let buf = canvas.pixels()?;
            if buf.len() != count { return None; }
            buf.fill(word(bg));
            for r in visible.clone() {
                d.paint(canvas.as_mut(), r, rows.start as i32,
                    if mask { [255; 3] } else { r.style.color })?;
            }
            Some(())
        };
        if uniform {
            paint([0; 3], true)?;
            let alpha = canvas.pixels()?.iter().map(|&p| p as u8).collect();
            return Some((vec![color; count], alpha));
        }
        // Black contains premultiplied glyph RGB. White minus black measures
        // remaining background, including overlapping differently coloured runs.
        paint([0; 3], false)?;
        let mut rgb: Vec<_> = canvas.pixels()?.iter().map(|p| {
            let [b, g, r, _] = p.to_le_bytes();
            [r, g, b]
        }).collect();
        canvas.pixels()?.fill(word([255; 3]));
        for r in visible {
            d.paint(canvas.as_mut(), r, rows.start as i32, r.style.color)?;
        }
        let alpha = rgb.iter_mut().zip(canvas.pixels()?).map(|(low, high)| {
            let [b, g, r, _] = high.to_le_bytes();
            let gap = [r, g, b].into_iter().zip(*low)
                .map(|(hi, lo)| u32::from(hi.saturating_sub(lo))).sum::<u32>();
            let a = 255 - (gap + 1) / 3;
            if a != 0 {
                for c in low { *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8; }
            }
            a as u8
        }).collect();
        Some((rgb, alpha))
    }

    fn picture_bounds(mut rect: Rect, stored_h: usize, rendered_h: usize) -> Option<Rect> {
        if rendered_h > stored_h { rect.y1 = rect.y0 + rendered_h as f32 / SCALE; }
        valid_bounds(rect).then_some(rect)
    }
    fn render(l: &Layout, rect: Rect, paper: Color, editing: Option<(&Editor, f32)>,
              clip_y: Option<(f64, f64)>, density: Density) -> Option<(Rect, Arc<Picture>)> {
        let (w, stored_h) = dimensions(rect)?;
        let body_h = stored_h.max(l.height as usize);
        if w * body_h > 4_000_000 { return None; }
        // The insertion style is not part of the stored line's metrics.
        // A taller caret can extend the preview, never the saved bounds.
        let caret = editing.and_then(|(e, _)| {
            if e.whole || !e.range().is_empty() { return None; }
            let (i, j) = l.position(e)?;
            let line = &l.lines[i];
            let height = i32::from(e.next.size) * 2;
            let y = (line.top + (line.height - height).max(0) / 2) as usize;
            let x = line.stops[j].x.clamp(0, w as i32 - 3) as usize;
            Some((x, y, (y + height as usize).min(4_000_000 / w)))
        });
        let h = body_h.max(caret.map_or(0, |(_, _, end)| end));
        let mut rect = rect;
        if editing.is_none() { rect = picture_bounds(rect, stored_h, h)?; }
        else { rect.y1 += (h - body_h) as f32 / SCALE; }
        let strip = editing.map_or(0, |(_, pt)| (20. * pt * SCALE).round().clamp(2., 256.) as usize);
        let top = f64::from(rect.y0 - editing.map_or(0., |(_, pt)| 20. * pt));
        let step = (f64::from(rect.y1) - top) / (strip + h) as f64;
        let rows = if let Some((lo, hi)) = clip_y {
            let start = ((lo - top) / step).floor().clamp(0., (strip + h) as f64) as usize;
            let end = ((hi - top) / step).ceil().clamp(0., (strip + h) as f64) as usize;
            if start >= end { return None; }
            start..end
        } else { 0..(strip + h) };
        let output = Rect::new((rect.x0, (top + rows.start as f64 * step) as f32),
            (rect.x1, (top + rows.end as f64 * step) as f32));
        let d = if editing.is_some() { density.bounded(w, rows.len() + 1, 6_000_000) } else { density };
        let rows = d.span(rows);
        let (w, h, body_h, strip) = (d.px(w), d.px(h), d.px(body_h), d.px(strip));
        let body = rows.start.saturating_sub(strip)..rows.end.saturating_sub(strip);
        let (rgb, alpha) = if body.is_empty() { (vec![], vec![]) }
            else { transparent_glyphs(&l.fragments, w, body.clone(), d)? };
        let grip = (strip.min(rows.end) - strip.min(rows.start)) * w;
        let (mut pixels, mut opacity) = if grip == 0 { (rgb, alpha) } else {
            let mut pixels = Vec::with_capacity(rows.len() * w);
            let mut opacity = Vec::with_capacity(rows.len() * w);
            pixels.resize(grip, [41, 39, 38]);
            opacity.resize(grip, 255);
            pixels.extend(rgb);
            opacity.extend(alpha);
            (pixels, opacity)
        };
        if let Some((e, pt)) = editing {
            let range = if e.whole { 0..0 } else { e.range() };
            let mark: Color = if paper.iter().map(|&v| u16::from(v)).sum::<u16>() < 384 { [46, 79, 115] } else { [187, 214, 245] };
            // Put selection tint under the letters; elsewhere leave the page rules visible.
            if !range.is_empty() {
                for r in &l.fragments {
                    let a = range.start.clamp(r.range.start, r.range.end) - r.range.start;
                    let b = range.end.clamp(r.range.start, r.range.end) - r.range.start;
                    if a >= b { continue; }
                    let cols = clip(d.signed(r.x), d.signed(r.edges[a]), d.signed(r.edges[b]), w);
                    let lines = clip(d.signed(r.y), 0, d.signed((i32::from(r.style.size) * 3).max(r.glyph_height)), h);
                    for y in lines.start.max(body.start)..lines.end.min(body.end) {
                        for x in cols.clone() {
                            let i = (strip + y - rows.start) * w + x;
                            let a = u32::from(opacity[i]);
                            pixels[i] = std::array::from_fn(|c| ((u32::from(pixels[i][c]) * a
                                + u32::from(mark[c]) * (255 - a) + 127) / 255) as u8);
                            opacity[i] = 255;
                        }
                    }
                }
            }
            let accent = [138, 133, 128];
            let radius = d.signed((6. * pt * SCALE).round().max(3.) as i32);
            let line = d.px((pt * SCALE).round().max(1.) as usize).min(w);
            for y in body.start..body.end.min(body_h) {
                let offset = (strip + y - rows.start) * w;
                let edge = if y < line || y + line >= body_h { w } else {
                    // The clipped surface can be small while the full scaled
                    // box is over 90,000 rows tall. Reject distant rows first.
                    let dy = y as i32 - body_h as i32 / 2;
                    if dy.abs() > radius { line } else {
                        let d = radius * radius - dy * dy;
                        line.max((f64::from(d).sqrt() as usize + 1).min(w))
                    }
                };
                for x in [0..edge, w-edge..w] {
                    pixels[offset + x.start..offset + x.end].fill(accent);
                    opacity[offset + x.start..offset + x.end].fill(255);
                }
            }
            if let Some((x, start, end)) = caret {
                for y in (strip + d.px(start)).max(rows.start)..(strip + d.px(end)).min(rows.end) {
                    let offset = (y - rows.start) * w;
                    let cols = offset + d.px(x)..offset + d.px(x + 3);
                    pixels[cols.clone()].fill(e.next.color);
                    opacity[cols].fill(255);
                }
            }
            let r = d.signed((pt * SCALE * 1.65).round().max(1.) as i32);
            for k in -1..=1 {
                for y in -r..=r {
                    for x in -r..=r {
                        let xx = w as i32 / 2 + x + k * 5 * r;
                        let yy = strip as i32 / 2 + y;
                        if x * x + y * y <= r * r && (0..w as i32).contains(&xx)
                            && (0..strip as i32).contains(&yy) && rows.contains(&(yy as usize)) {
                            pixels[(yy as usize - rows.start) * w + xx as usize] = [184, 178, 171];
                        }
                    }
                }
            }
        }
        Some((output, Arc::new(Picture::from_pixels(w, pixels, Some(opacity))?)))
    }
    pub(crate) fn rgb_picture(w: usize, pixels: Vec<Color>) -> Option<Arc<Picture>> {
        Picture::from_pixels(w, pixels, None).map(Arc::new)
    }
    impl Layout {
        /// Use the same positions and resolved faces as interactive hit-testing.
        pub fn preview(&self, e: &Editor, rect: Rect, paper: Color, pt: f32) -> Option<Arc<Picture>> {
            self.visible_preview(e, rect, paper, pt, None).map(|(_, p)| p)
        }
        pub fn visible_preview(&self, e: &Editor, rect: Rect, paper: Color, pt: f32,
                               clip_y: Option<(f64, f64)>) -> Option<(Rect, Arc<Picture>)> {
            self.visible_preview_at(e, rect, paper, pt, clip_y, 2.)
        }
        pub fn visible_preview_at(&self, e: &Editor, rect: Rect, paper: Color, pt: f32,
                                  clip_y: Option<(f64, f64)>, px_per_pt: f64) -> Option<(Rect, Arc<Picture>)> {
            let draw = |d| render(self, rect, paper, Some((e, pt)), clip_y, d);
            let d = Density::screen(px_per_pt);
            draw(d).or_else(|| if d != Density::BASE { draw(Density::BASE) } else { None })
        }
    }
    #[cfg(test)]
    fn preview(e: &Editor, rect: Rect, paper: Color, pt: f32) -> Option<Arc<Picture>> {
        measure(&e.doc, rect.w())?.preview(e, rect, paper, pt)
    }
    // Do not put expensive shaping on every scroll or pen lift. Identity includes
    // content and bounds, not just an ID that can be reused by Undo.
    #[cfg(test)]
    pub(crate) fn picture(item: &Item, _paper: Color, remaining: &mut usize) -> Option<Arc<Picture>> {
        projected_picture(item, remaining, None)?.map(|(_, p)| p)
    }

    // A failed builder is consumed. Signal *only* a shared-pixel overflow
    // to its caller, so it can discard the partial output and replay the
    // same input once. Invalid data, raster errors and other limits stay fatal.
    #[derive(Default)]
    pub(crate) struct TextBudget<'a> {
        used: usize,
        extra: usize,
        pub(crate) legacy: bool,
        exhausted: Option<&'a mut bool>,
    }
    pub(crate) fn with_text_budget<T, E>(mut build: impl FnMut(TextBudget<'_>) -> Result<T, E>) -> Result<T, E> {
        let mut exhausted = false;
        let result = build(TextBudget { exhausted: Some(&mut exhausted), ..Default::default() });
        if result.is_err() && exhausted {
            build(TextBudget { legacy: true, ..Default::default() })
        } else { result }
    }

    impl TextBudget<'_> {
        pub(crate) fn charge(&mut self, pixels: usize) -> Option<()> {
            if pixels > crate::image_asset::PAGE_PIXELS - self.used {
                if let Some(flag) = &mut self.exhausted { **flag = true; }
                return None;
            }
            self.used += pixels;
            Some(())
        }

        // Looking for the tail of an older box must not allocate a bitmap or keep
        // reshaping unrelated off-screen text on every pen refresh.
        pub(crate) fn projection_crosses(&self, item: &Arc<Item>, view: Rect) -> Option<bool> {
            type Entry = (u64, std::sync::Weak<Item>, Rect);
            thread_local! { static EXTENTS: std::cell::RefCell<std::collections::HashMap<(Id, bool), Entry>> = Default::default(); }
            EXTENTS.with_borrow_mut(|cache| {
                let epoch = font_epoch();
                let key = (item.id, self.legacy);
                if let Some((_, _, bounds)) = cache.get(&key)
                    .filter(|(e, owner, _)| *e == epoch && owner.as_ptr() == Arc::as_ptr(item)) {
                    return Some(bounds.intersects(&view));
                }
                let (bounds, _) = measure_saved_for(item, self.legacy)?;
                if cache.len() >= 512 { cache.clear(); }
                cache.insert(key, (epoch, Arc::downgrade(item), bounds));
                Some(bounds.intersects(&view))
            })
        }

        /// Display/print projection only. The stored bounds and item preimage are
        /// never changed just because the renderer found a different font.
        /// `Some(None)` means a valid rectangle outside the optional viewport.
        pub(crate) fn projected_picture(&mut self, item: &Item, view: Option<Rect>)
            -> Option<Option<(Rect, Arc<Picture>)>> {
            self.projected_picture_at(item, view, 2.)
        }
        pub(crate) fn projected_picture_at(&mut self, item: &Item, view: Option<Rect>, px_per_pt: f64)
            -> Option<Option<(Rect, Arc<Picture>)>> {
            let (w, h) = dimensions(item.bounds)?;
            let remaining = 8_000_000 - self.extra;
            let density = |height| Density::screen(px_per_pt).bounded(w, height, remaining);
            // A box near the coordinate limit can need legacy geometry even if
            // the same content and dimensions fit at another origin. A retry
            // must not reuse newer pixels, even for an equal-size footprint.
            struct Cached {
                epoch: u64, legacy: bool, body: Body, bounds: Rect, height: usize,
                density: Density, picture: Arc<Picture>,
            }
            thread_local! { static CACHE: std::cell::RefCell<std::collections::VecDeque<Cached>> = Default::default(); }
            CACHE.with_borrow_mut(|cache| {
                let epoch = font_epoch();
                if let Some(c) = cache.iter().find(|c| c.epoch == epoch && c.legacy == self.legacy
                    && c.bounds == item.bounds && c.density == density(c.height) && c.body == item.body) {
                    let rect = picture_bounds(item.bounds, h, c.height)?;
                    if view.is_some_and(|v| !rect.intersects(&v)) { return Some(None); }
                    self.charge(w * c.height)?;
                    self.extra += c.picture.pixels().len() - w * c.height;
                    return Some(Some((rect, c.picture.clone())));
                }
                let (rect, l) = measure_saved_for(item, self.legacy)?;
                if view.is_some_and(|v| !rect.intersects(&v)) { return Some(None); }
                let height = h.max(l.height as usize);
                self.charge(w * height)?;
                let d = density(height);
                let draw = |d| render(&l, item.bounds, [0; 3], None, None, d);
                let (rect, p) = draw(d).or_else(|| if d != Density::BASE { draw(Density::BASE) } else { None })?;
                self.extra += p.pixels().len() - w * height;
                cache.push_back(Cached { epoch, legacy: self.legacy, body: item.body.clone(),
                    bounds: item.bounds, height, density: d, picture: p.clone() });
                while cache.len() > 32 || cache.iter().map(|x| x.picture.pixels().len()).sum::<usize>() > 6_000_000 {
                    cache.pop_front();
                }
                Some(Some((rect, p)))
            })
        }
    }

    #[cfg(test)]
    fn projected_picture(item: &Item, remaining: &mut usize, view: Option<Rect>)
        -> Option<Option<(Rect, Arc<Picture>)>> {
        let mut budget = TextBudget { used: crate::image_asset::PAGE_PIXELS.checked_sub(*remaining)?, ..Default::default() };
        let result = budget.projected_picture(item, view)?;
        *remaining = crate::image_asset::PAGE_PIXELS - budget.used;
        Some(result)
    }

    // The desktop graph does NOT activate the root crate's optional Windows
    // dependency. Inject the typed GDI factory from the desktop crate once,
    // before submitting the first view. Each thread owns its own short-lived DC.
    pub trait FontCanvas {
        fn select(&mut self, face: &str, size: u8) -> Option<()>;
        fn select_weight(&mut self, face: &str, size: u8, _weight: u16) -> Option<()> {
            self.select(face, size)
        }
        /// Em height in device pixels. Layout still selects point sizes.
        fn select_pixels(&mut self, face: &str, em: i32, weight: u16) -> Option<()> {
            self.select_weight(face, u8::try_from((em + 1) / 2).ok()?, weight)
        }
        fn covers(&self, units: &[u16]) -> Option<bool>;
        /// Optional one-query mask indexed in UTF-16 units (not scalar positions).
        fn glyph_coverage(&self, _units: &[u16]) -> Option<Vec<bool>> { None }
        fn cumulative(&self, units: &[u16]) -> Option<Vec<i32>>;
        fn extent(&self, units: &[u16]) -> Option<(Vec<i32>, i32)> { Some((self.cumulative(units)?, 0)) }
        fn paint(&mut self, units: &[u16], right: bool, x: i32, y: i32, color: Color) -> Option<()>;
        /// Width * height top-down BGRX pixels. Resolve pending output first.
        fn pixels(&mut self) -> Option<&mut [u32]>;
    }
    type Factory = fn(usize, usize) -> Option<Box<dyn FontCanvas>>;
    struct Backend {
        enumerate: fn() -> Vec<String>,
        canvas: Factory,
    }
    impl Backend {
        fn faces(&self) -> Arc<[String]> {
            type Catalogue = Option<(u64, Arc<[String]>)>;
            static FACES: std::sync::Mutex<Catalogue> = std::sync::Mutex::new(None);
            let mut cached = FACES.lock().unwrap_or_else(|e| e.into_inner());
            let epoch = font_epoch();
            if let Some((_, faces)) = cached.as_ref().filter(|(n, _)| *n == epoch) { return faces.clone(); }
            let faces: Arc<[String]> = family_catalog((self.enumerate)()).into();
            *cached = Some((epoch, faces.clone()));
            faces
        }
    }
    static FONT_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    #[doc(hidden)]
    pub fn font_epoch() -> u64 { FONT_EPOCH.load(std::sync::atomic::Ordering::Acquire) }
    #[cfg(windows)]
    pub fn fonts_changed() { FONT_EPOCH.fetch_add(1, std::sync::atomic::Ordering::AcqRel); }

    fn family_catalog(faces: Vec<String>) -> Vec<String> {
        let mut keys: Vec<_> = faces.into_iter().filter(|f| valid_face(f)).map(|f| (f.to_lowercase(), f)).collect();
        keys.sort_by(|a, b| a.0.cmp(&b.0));
        keys.dedup_by(|a, b| a.0 == b.0);
        keys.into_iter().map(|(_, f)| f).collect()
    }
    static BACKEND: std::sync::OnceLock<Backend> = std::sync::OnceLock::new();
    #[cfg(windows)]
    pub fn install(enumerate: fn() -> Vec<String>, canvas: Factory) {
        let _ = BACKEND.set(Backend { enumerate, canvas });
    }
    fn backend() -> Option<&'static Backend> {
        #[cfg(not(windows))]
        BACKEND.get_or_init(|| Backend {
            enumerate: || {
                let mut names = vec!["Arial".into(), FALLBACK.into(), "Tahoma".into()];
                // Synthetic coverage only: not an assertion about a real Windows font.
                if cfg!(test) { names.push("XB Niloofar".into()); }
                names
            },
            canvas: |w, h| {
                Some(Box::new(StandIn {
                    w,
                    buf: vec![0; w * h],
                    face: String::new(),
                    size: 0,
                }))
            },
        });
        BACKEND.get()
    }
    // GetTextExtentExPointW gives cumulative extents for one complete run in
    // UTF-16 order. Index only scalar ends, omit the two optional joining
    // controls, then reflect logical edges for RTL. Never sum prefix widths.
    fn scalar_edges(units: &[u16], dx: &[i32], prefix: bool, suffix: bool, right: bool) -> Option<Vec<i32>> {
        if units.len() != dx.len() {
            return None;
        }
        let mut cp = usize::from(prefix);
        let end = units.len().checked_sub(usize::from(suffix))?;
        let text = units.get(cp..end)?;
        let origin = if prefix { *dx.first()? } else { 0 };
        let mut edges = Vec::with_capacity(text.len() + 1);
        edges.push(0);
        for ch in char::decode_utf16(text.iter().copied()) {
            cp += ch.ok()?.len_utf16();
            let edge = dx[cp - 1].checked_sub(origin)?;
            if !(0..=4_000_000).contains(&edge) {
                return None;
            }
            edges.push(edge);
        }
        if right {
            let total = *edges.last()?;
            for x in &mut edges {
                *x = total.checked_sub(*x)?;
            }
        }
        Some(edges)
    }
    impl Fragment {
        fn measure(&mut self, canvas: &mut dyn FontCanvas, legacy: bool) -> Option<()> {
            let fonts = backend()?.faces();
            // Context and variation controls have no required printable glyph.
            let probe: Vec<_> = self
                .units
                .iter()
                .copied()
                .filter(|n| !matches!(n,0x200c..=0x200f|0xfe00..=0xfe0f))
                .collect();
            let mut first = None;
            let mut chosen = None;
            let requested = self.style.face.clone();
            for name in [requested.as_ref(), FALLBACK, "Tahoma"] {
                if !fonts.iter().any(|f| f.eq_ignore_ascii_case(name))
                    || canvas.select_weight(name, self.style.size, self.weight).is_none()
                {
                    continue;
                }
                first.get_or_insert(name);
                if probe.is_empty() || canvas.covers(&probe) == Some(true) {
                    chosen = Some(name);
                    break;
                }
            }
            // A symbol unsupported by all three faces is left to GDI's linking
            // on the first installed face. Do not lose the rest of the text.
            let face = chosen.or(first)?;
            self.measure_with(canvas, face, legacy)
        }
        fn measure_with(&mut self, canvas: &mut dyn FontCanvas, face: &str, legacy: bool) -> Option<()> {
            self.style.face = Arc::from(face);
            canvas.select_weight(&self.style.face, self.style.size, self.weight)?;
            let (dx, height) = if legacy { (canvas.cumulative(&self.units)?, 0) } else { canvas.extent(&self.units)? };
            self.glyph_height = height.clamp(0, 2048);
            self.edges = scalar_edges(
                &self.units,
                &dx,
                self.join_before,
                self.join_after,
                self.level % 2 == 1,
            )?;
            (self.edges.len() == self.range.len() + 1).then_some(())
        }
    }
    fn word([r, g, b]: Color) -> u32 {
        u32::from_le_bytes([b, g, r, 0])
    }
    // Keep signed extents signed until BOTH endpoints are inside the DIB.
    fn clip(origin: i32, a: i32, b: i32, limit: usize) -> Range<usize> {
        let edge = |v: i32| origin.saturating_add(v).clamp(0, limit as i32) as usize;
        edge(a.min(b))..edge(a.max(b))
    }
    fn raster(
        runs: &[Fragment],
        w: usize,
        h: usize,
        paper: Color,
        selection: &Range<usize>,
    ) -> Option<Vec<Color>> {
        raster_at(runs, w, h, paper, selection, Density::BASE)
    }
    fn raster_at(runs: &[Fragment], w: usize, h: usize, paper: Color,
                 selection: &Range<usize>, d: Density) -> Option<Vec<Color>> {
        let (w, h) = (d.px(w), d.px(h));
        #[cfg(test)]
        {
            let (l, r) = CALLS.get();
            CALLS.set((l, r + 1));
        }
        let mut canvas = (backend()?.canvas)(w, h)?;
        let buf = canvas.pixels()?;
        if buf.len() != w * h {
            return None;
        }
        buf.fill(word(paper));
        let mark: Color = if paper.iter().map(|&v| u16::from(v)).sum::<u16>() < 384 {
            [46, 79, 115]
        } else {
            [187, 214, 245]
        };
        for r in runs {
            let a = selection.start.clamp(r.range.start, r.range.end) - r.range.start;
            let b = selection.end.clamp(r.range.start, r.range.end) - r.range.start;
            if a < b {
                let x = clip(d.signed(r.x), d.signed(r.edges[a]), d.signed(r.edges[b]), w);
                for y in clip(d.signed(r.y), 0, d.signed(i32::from(r.style.size) * 3), h) {
                    buf[y * w + x.start..y * w + x.end].fill(word(mark));
                }
            }
        }
        for r in runs {
            d.paint(canvas.as_mut(), r, 0, r.style.color)?;
        }
        Some(
            canvas
                .pixels()?
                .iter()
                .map(|p| {
                    let [b, g, r, _] = p.to_le_bytes();
                    [r, g, b]
                })
                .collect(),
        )
    }

    // Deterministic font coverage and advances for headless tests, not a
    // substitute renderer for the desktop. Each synthetic mark is one pixel.
    #[cfg(not(windows))]
    struct StandIn {
        w: usize,
        buf: Vec<u32>,
        face: String,
        size: u8,
    }
    #[cfg(not(windows))]
    impl FontCanvas for StandIn {
        fn select(&mut self, face: &str, size: u8) -> Option<()> {
            self.face = face.into();
            self.size = size;
            Some(())
        }
        fn covers(&self, units: &[u16]) -> Option<bool> {
            // Artificial coverage holes exercise both levels of substitution.
            Some(match self.face.as_str() {
                "Arial" => units.iter().all(|u| *u < 128),
                "XB Niloofar" => units.iter().all(|u| matches!(*u, 32 | 0x620..=0x65f | 0x671..=0x6ef) && *u != 0x652),
                FALLBACK => !units.contains(&0x2603),
                _ => true,
            })
        }
        fn cumulative(&self, units: &[u16]) -> Option<Vec<i32>> {
            let mut pos = 0;
            let mut dx = Vec::with_capacity(units.len());
            for c in char::decode_utf16(units.iter().copied()) {
                let c = c.ok()?;
                if !continuation(c) && c != '\u{200c}' {
                    pos += i32::from(self.size);
                }
                dx.extend(std::iter::repeat_n(pos, c.len_utf16()));
            }
            Some(dx)
        }
        #[cfg(test)]
        fn extent(&self, units: &[u16]) -> Option<(Vec<i32>, i32)> {
            // A private-use glyph adds one row without changing its advance.
            let height = if units.contains(&0xe397) { 3 * i32::from(self.size) + 1 } else { 0 };
            Some((self.cumulative(units)?, height))
        }
        fn paint(&mut self, units: &[u16], right: bool, x: i32, y: i32, color: Color) -> Option<()> {
            let dx = self.cumulative(units)?;
            let edges = scalar_edges(units, &dx, false, false, right)?;
            for (i, c) in char::decode_utf16(units.iter().copied()).enumerate() {
                if c.ok()?.is_whitespace() || edges[i] == edges[i + 1] {
                    continue;
                }
                let x = x + edges[i].min(edges[i + 1]);
                if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.buf.len() / self.w {
                    self.buf[y as usize * self.w + x as usize] = word(color);
                }
            }
            Some(())
        }
        fn pixels(&mut self) -> Option<&mut [u32]> {
            Some(&mut self.buf)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        #[cfg(not(windows))]
        fn heading398_title_uses_extra_nine_points_and_fits_tall_fallback_at_weight_600() {
            let mut e = typed("A☃B");
            // Old draft fragments deliberately keep the original style; the
            // uniform title uses the current choice for every letter instead.
            e.next.face = "Arial".into();
            e.next.color = [13, 144, 203];
            for (size, rows, y) in [(22, 66, 0), (24, 84, 12), (28, 84, 0)] {
                e.next.size = size;
                let (l, p) = title_line(&e, 80., [0; 3], None).unwrap();
                assert_eq!(l.height(), rows as f32 / 2.);
                assert_eq!(p.height(), rows);
                assert_eq!(title_width(&e), Some(3. * f32::from(size) / 2.));
                assert_eq!(l.fragments.iter().map(|r| r.style.face.as_ref()).collect::<Vec<_>>(),
                    ["Arial", "Tahoma", "Arial"]);
                assert!(l.fragments.iter().all(|r| r.weight == 600 && r.y == y && r.style.size == size));
                assert_eq!(p.pixels()[y as usize * p.width()], e.next.color);
            }
            let mut tall = typed("A\u{e397}");
            for size in [22, 28] {
                tall.next.size = size;
                let (l, _) = title_line(&tall, 80., [255; 3], Some(0.75)).unwrap();
                assert!(l.fragments.iter().all(|r| r.style.size == size - 1));
                assert_eq!(tall.next.size, size);
                assert!(l.cursor(&tall).is_some());
            }
        }

        #[test]
        fn heading395_single_line_bidi_clusters_ellipsis_and_revealed_caret() {
            for right in [true, false] {
                for (text, rtl) in [("سَلام فارسی با کلمات زیاد", true), ("Long title in English", false)] {
                    let mut e = typed(text);
                    e.doc.right = right;
                    e.mark(0, false);
                    e.mark(e.doc.len(), true);
                    e.format(|s| s.size = 20);
                    let doc = e.doc.clone();
                    let width = heading_width(&e, 600).unwrap();
                    let (l, p) = heading_line(&e, 60., 600, [0; 3], None).unwrap();
                    assert!(width > 60. && l.height() == 33. && p.width() == 120 && p.height() == 66);
                    assert_eq!(l.lines[0].right, rtl);
                    assert_eq!(l.lines.len(), 1);
                    assert!(l.fragments.iter().any(|r| r.units.contains(&0x2026)));
                    assert!(l.fragments.iter().all(|r| r.weight == 600));
                    let edge = if rtl { l.fragments.first() } else { l.fragments.last() }.unwrap();
                    assert!(edge.units.contains(&0x2026));
                    for i in [0, e.doc.len(), 9] {
                        e.mark(i, false);
                        let (l, _) = heading_line(&e, 60., 600, [0; 3], Some(0.75)).unwrap();
                        assert!(!l.fragments.iter().any(|r| r.units.contains(&0x2026)));
                        let x = l.cursor(&e).unwrap().0;
                        assert!((0.0..=60.0).contains(&x));
                        assert_eq!(l.hit(x, 15.), i);
                    }
                    let (l, _) = heading_line(&e, 510., 600, [0; 3], None).unwrap();
                    let left = l.lines[0].stops[0].x as f32 / SCALE;
                    assert_eq!(left, if right { 510. - width } else { 0. });
                    assert_eq!(e.doc, doc);
                }
            }
        }

        fn typed(s: &str) -> Editor {
            let mut e = Editor::default();
            for u in s.encode_utf16() {
                assert!(e.type_unit(u));
            }
            e
        }
        fn item(d: &Document) -> Item {
            Item {
                id: 1,
                z: 1,
                bounds: Rect::new((0., 0.), (180., 100.)),
                body: d.encode().unwrap(),
                shape: None,
            }
        }
        fn resolved(s: &str) -> Vec<u8> {
            let d = typed(s).doc;
            let mut out = vec![0; d.len()];
            levels(&d.chars, direction(&d, 0..d.len()), &mut out);
            out
        }
        #[test]
        fn persian_latin_both_digit_sets_spaces_brackets_and_decimal_punctuation() {
            assert_eq!(resolved("abc 123.5"), vec![0; 9]);
            assert_eq!(resolved("متن ۱۲۳٫۴۵!"), [1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 1]);
            assert_eq!(
                resolved("متن (ABC) خوبی"),
                [1, 1, 1, 1, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1]
            );
            assert_eq!(resolved("A [متن] X"), [0, 0, 1, 1, 1, 1, 1, 0, 0]);
            assert_eq!(resolved("A متن 123:45!"), [0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 0]);
            assert_eq!(resolved("۱/۲ متن"), [2, 2, 2, 1, 1, 1, 1]);
            assert_eq!(resolved("متن ٣٠٪"), [1, 1, 1, 1, 2, 2, 2]);
            let e = typed("متن ABC ۱۲۳ متن");
            let l = measure(&e.doc, 240.).unwrap();
            let latin = l.fragments.iter().find(|r| r.range.contains(&4)).unwrap();
            let first = l.fragments.iter().find(|r| r.range.contains(&0)).unwrap();
            let last = l.fragments.iter().find(|r| r.range.contains(&12)).unwrap();
            assert!(last.x < latin.x && latin.x < first.x);
            assert_eq!(l.hit((latin.x + latin.edges[1]) as f32 / SCALE, 10.), 5);
        }
        #[test]
        fn wrapped_trailing_space_returns_to_paragraph_direction() {
            for (s, base) in [("A متن بعد", 0), ("س ABC XYZ", 1)] {
                let e = typed(s);
                let l = measure(&e.doc, 54.).unwrap();
                assert_eq!(l.lines.len(), 2);
                let gap = l.fragments.iter().find(|f| f.range.contains(&5)).unwrap();
                assert_eq!(gap.level, base);
                assert_eq!(gap.y, l.lines[0].top);
            }
        }
        #[test]
        fn scalar_edges_mirror_a_whole_run_and_never_split_surrogate_pairs() {
            let units: Vec<_> = "\u{200d}م😀ی\u{200d}".encode_utf16().collect();
            let dx = [0, 12, 16, 27, 42, 42];
            assert_eq!(
                scalar_edges(&units, &dx, true, true, false),
                Some(vec![0, 12, 27, 42])
            );
            assert_eq!(
                scalar_edges(&units, &dx, true, true, true),
                Some(vec![42, 30, 15, 0])
            );
            assert!(scalar_edges(&units, &dx[..5], true, true, true).is_none());
            assert!(scalar_edges(&[0xdc00], &[7], false, false, false).is_none());
        }
        #[test]
        fn split_runs_preserve_zwnj_and_add_join_context_only_at_styles() {
            let mut e = typed("متین می\u{200c}نویسد");
            e.mark(1, false);
            e.mark(2, true);
            e.format(|s| s.size = 16);
            let l = measure(&e.doc, 220.).unwrap();
            let middle = l.fragments.iter().find(|r| r.range == (1..2)).unwrap();
            assert_eq!(middle.units, [0x200d, 'ت' as u16, 0x200d]);
            assert_eq!(
                l.fragments
                    .iter()
                    .flat_map(|r| r.units.iter())
                    .filter(|&&u| u == 0x200c)
                    .count(),
                1
            );
            assert!(l.fragments.iter().all(|r| r.edges.len() == r.range.len() + 1));
            assert_eq!(e.doc.plain(), "متین می\u{200c}نویسد");
            let mut long = Editor::default();
            assert!(long.paste_plain(&"😀".repeat(5000)));
            let runs = make_runs(&long.doc, 0..5000, &vec![0; 5000]);
            assert_eq!(runs.len(), 2);
            assert!(runs
                .iter()
                .all(|r| r.units.len() <= 8192 && String::from_utf16(&r.units).is_ok()));
        }
        #[test]
        fn fallback_checks_the_entire_run_but_never_changes_stored_face() {
            for (s, stored, spans) in [
                ("test", "Arial", &[(0..4, "Arial")][..]),
                ("متن", "Arial", &[(0..3, FALLBACK)][..]),
                ("x☃", "Arial", &[(0..1, "Arial"), (1..2, "Tahoma")][..]),
                ("abc", "Missing", &[(0..3, FALLBACK)][..]),
            ] {
                let mut e = typed(s);
                e.whole = true;
                e.format(|style| style.face = stored.into());
                let before = item(&e.doc);
                let l = measure(&e.doc, 220.).unwrap();
                let resolved: Vec<_> = l.fragments.iter().map(|r| (r.range.clone(), r.style.face.as_ref())).collect();
                assert_eq!(resolved.as_slice(), spans);
                assert!(l.preview(&e, before.bounds, [0; 3], 1.).is_some());
                assert_eq!(item(&e.doc), before);
                assert_eq!(
                    Document::read(&before).unwrap().style(0).unwrap().face.as_ref(),
                    stored
                );
            }
        }
        #[test]
        fn text397_catalogue_and_mixed_persian_coverage_are_independent() {
            let mut raw = vec!["XB Niloofar".into(), "xb niloofar".into(), "نیلوفر".into(),
                "@XB Niloofar".into(), "a".repeat(32), "".into()];
            raw.extend((0..400).map(|i| format!("Family {i}")));
            let names = family_catalog(raw);
            assert_eq!(names.len(), 402);
            assert!(names.iter().any(|s| s == "XB Niloofar"));
            assert!(names.iter().any(|s| s == "نیلوفر"));
            for (s, want) in [
                ("a مَتن۱۲۳ z", &[FALLBACK, "XB Niloofar", "XB Niloofar", "XB Niloofar", "XB Niloofar", "XB Niloofar", FALLBACK, FALLBACK, FALLBACK, "XB Niloofar", FALLBACK][..]),
                ("مْتن ز", &[FALLBACK, FALLBACK, FALLBACK, FALLBACK, "XB Niloofar", "XB Niloofar"][..]),
            ] {
                let mut e = typed(s);
                e.whole = true;
                e.format(|style| style.face = "XB Niloofar".into());
                let saved = item(&e.doc);
                let l = measure(&e.doc, 300.).unwrap();
                let mut actual = vec![""; e.doc.len()];
                for f in &l.fragments { actual[f.range.clone()].fill(f.style.face.as_ref()); }
                assert_eq!(actual.as_slice(), want);
                for i in 0..e.doc.len() {
                    assert_eq!(e.doc.style(i).unwrap().face.as_ref(), "XB Niloofar");
                    if e.doc.chars[i].0 == '\u{64e}' || e.doc.chars[i].0 == '\u{652}' {
                        assert!(!l.lines.iter().any(|line| line.stops.iter().any(|p| p.pos == i)));
                    }
                }
                assert_eq!(item(&e.doc), saved);
            }
        }

        #[test]
        fn text399_hinted_advances_cannot_drift_across_latin_or_persian_spaces() {
            #[derive(Default)]
            struct Hinted { em: i32, words: Vec<(String, bool, i32)> }
            impl FontCanvas for Hinted {
                fn select(&mut self, _: &str, _: u8) -> Option<()> { unreachable!() }
                fn select_pixels(&mut self, _: &str, em: i32, _: u16) -> Option<()> { self.em = em; Some(()) }
                fn covers(&self, _: &[u16]) -> Option<bool> { Some(true) }
                fn cumulative(&self, units: &[u16]) -> Option<Vec<i32>> {
                    // One extra pixel per UTF-16 unit at the larger em.
                    Some((1..=units.len() as i32).map(|i| i * (self.em / 2 + 1)).collect())
                }
                fn paint(&mut self, u: &[u16], rtl: bool, x: i32, _: i32, _: Color) -> Option<()> {
                    self.words.push((String::from_utf16(u).ok()?, rtl, x));
                    Some(())
                }
                fn pixels(&mut self) -> Option<&mut [u32]> { unreachable!() }
            }
            for text in ["one two", "سلام دنیا", "one two سلام دنیا three"] {
                let layout = measure(&typed(text).doc, 500.).unwrap();
                let mut canvas = Hinted::default();
                let mut expected = Vec::new();
                for r in &layout.fragments {
                    let units = String::from_utf16(&r.units).unwrap();
                    let mut a = 0;
                    for word in units.split(' ') {
                        let b = a + word.chars().count();
                        if b > a {
                            expected.push((word.to_owned(), r.level % 2 == 1,
                                2 * (r.x + r.edges[a].min(r.edges[b]))));
                        }
                        a = b + 1;
                    }
                    Density::screen(4.).paint(&mut canvas, r, 0, [0; 3]).unwrap();
                }
                assert_eq!(canvas.words, expected);
                assert_eq!(canvas.words.len(), text.split_whitespace().count());
            }
        }

        #[test]
        fn text399_screen_zoom_sharpens_boxes_and_titles_without_moving_layout() {
            let mut e = typed("One سلام two long words العربية three");
            e.mark(7, false);
            let mut i = item(&e.doc);
            i.bounds.x1 = 90.;
            let (rect, base) = TextBudget::default().projected_picture(&i, None).unwrap().unwrap();
            let zoom = 4. * 192. / 72.;
            let project = || TextBudget::default().projected_picture_at(&i, Some(rect), zoom).unwrap().unwrap();
            let (sharp_rect, sharp) = project();
            assert_eq!(rect, sharp_rect);
            assert_eq!((base.width(), sharp.width()), (180, 960));
            assert_eq!(sharp.height(), Density::screen(zoom).px(base.height()));
            assert!(Arc::ptr_eq(&sharp, &project().1));
            let l = measure(&e.doc, rect.w()).unwrap();
            assert!(l.lines.len() > 1);
            let before = (l.cursor(&e), l.hit(33., 20.), l.height());
            let (normal, _) = l.visible_preview(&e, rect, [0; 3], 0.1875, None).unwrap();
            let (draft, p) = l.visible_preview_at(&e, rect, [0; 3], 0.1875, None, zoom).unwrap();
            assert_eq!((draft, p.width()), (normal, sharp.width()));
            assert_eq!((l.cursor(&e), l.hit(33., 20.), l.height()), before);
            let (plain, _) = title_line(&e, 90., [0; 3], Some(0.1875)).unwrap();
            let (title, q) = title_line_at(&e, 90., [0; 3], Some(0.1875), zoom).unwrap();
            assert_eq!(q.width(), 960);
            assert_eq!(title.cursor(&e), plain.cursor(&e));
            for x in 0..90 { assert_eq!(title.hit(x as f32, 1.), plain.hit(x as f32, 1.)); }
            // Neither the cache key nor a large raster leaks into print.
            assert_eq!(TextBudget::default().projected_picture(&i, None).unwrap().unwrap().1.width(), 180);
        }

        #[test]
        fn text399_density_falls_back_without_spending_the_layout_budget() {
            let screen = Density::screen(4. * 192. / 72.);
            let reduced = screen.bounded(1600, 1000, 8_000_000);
            assert!(reduced.0 < screen.0 && reduced.px(1600) * reduced.px(1000) <= 6_000_000);
            let i = item(&typed("سلام").doc);
            let mut frame = TextBudget { extra: 8_000_000, ..Default::default() };
            let (_, p) = frame.projected_picture_at(&i, None, 12.).unwrap().unwrap();
            assert_eq!((p.width(), p.height(), frame.used, frame.extra), (360, 200, 72000, 8_000_000));
            let e = typed("Tall");
            let tall = Rect::new((0., 0.), (80., 3550.));
            let (_, strip) = measure(&e.doc, 80.).unwrap().visible_preview_at(
                &e, tall, [0; 3], 0.1875, Some((0., 8.)), 26.67).unwrap();
            assert!(strip.height() < 240 && strip.width() > 2000);
        }

        #[test]
        fn text397_legacy_projection_grows_without_writing_and_clips_only_preview_work() {
            let e = typed("Long text العربية\nlong line again\nend");
            let mut i = item(&e.doc);
            i.bounds = Rect::new((30., 20.), (160., 44.));
            let before = i.clone();
            let (r, p) = projected_picture(&i, &mut 1_000_000, None).unwrap().unwrap();
            assert_eq!((r.x0, r.y0, r.x1), (i.bounds.x0, i.bounds.y0, i.bounds.x1));
            assert!(r.y1 > i.bounds.y1 && p.alpha().unwrap().contains(&0));
            let mut pixels = p.pixels().len();
            let only_tail = Rect::new((30., i.bounds.y1 + 1.), (160., r.y1));
            let (tail_bounds, same) = projected_picture(&i, &mut pixels, Some(only_tail)).unwrap().unwrap();
            assert_eq!(pixels, 0);
            assert_eq!(tail_bounds, r);
            assert!(Arc::ptr_eq(&p, &same));
            assert_eq!(i, before);
            let l = measure(&e.doc, r.w()).unwrap();
            let (whole, a) = l.visible_preview(&e, r, [0; 3], 1., None).unwrap();
            let (part, b) = l.visible_preview(&e, r, [0; 3], 1., Some((30., 70.))).unwrap();
            let row = ((part.y0 - whole.y0) * SCALE).round() as usize;
            let src = row * a.width()..(row + b.height()) * a.width();
            assert_eq!(&a.pixels()[src.clone()], b.pixels());
            assert_eq!(&a.alpha().unwrap()[src], b.alpha().unwrap());
        }

        #[cfg(not(windows))]
        #[test]
        fn text397_saved_box_falls_back_to_complete_396_layout_at_height_limit() {
            let lines = 170;
            let text = "x\u{e397}\n".repeat(lines);
            let mut e = Editor::default();
            e.next.face = "Arial".into();
            assert!(e.paste_plain(text.trim_end_matches('\n')));
            let mut first = e.doc.clone();
            first.chars.truncate(2);
            let modern = measure(&first, 200.).unwrap();
            assert_eq!(modern.lines[0].height, 43);
            assert_eq!(modern.fragments.len(), 2);
            assert!(measure(&e.doc, 200.).is_none());

            let mut i = item(&e.doc);
            i.bounds = Rect::new((30., 20.), (230., 3602.)); // 7164 rows out of 7200
            let before = Arc::new(i.clone());
            let (bounds, legacy) = measure_saved(&before).unwrap();
            assert_eq!(bounds, i.bounds);
            assert_eq!(legacy.height, 7164);
            assert_eq!(legacy.lines.len(), lines);
            assert_eq!(legacy.fragments.len(), lines);
            assert!(legacy.fragments.iter().all(|r| r.style.face.as_ref() == FALLBACK));
            assert_eq!(legacy.position(&e).unwrap().0, lines - 1);

            let tail = Rect::new((bounds.x0, bounds.y1 - 30.), (bounds.x1, bounds.y1));
            assert_eq!(TextBudget::default().projection_crosses(&before, tail), Some(true));
            let (page, p) = projected_picture(&before, &mut 4_000_000, Some(tail)).unwrap().unwrap();
            let (export, q) = projected_picture(&before, &mut 4_000_000, None).unwrap().unwrap();
            assert_eq!((page, export), (bounds, bounds));
            assert!(Arc::ptr_eq(&p, &q));
            assert_eq!((p.width(), p.height()), (400, 7164));
            let alpha = p.alpha().unwrap();
            for row in 0..lines {
                let a = (PAD as usize + row * 42) * p.width() + PAD as usize;
                assert_eq!((alpha[a], alpha[a + 14]), (255, 255));
            }
            assert_eq!(*before, i);
        }

        #[test]
        fn selection_clips_signed_rtl_edges_and_line_height_before_casting() {
            assert_eq!(clip(-7, 13, 2, 10), 0..6);
            assert_eq!(clip(-20, 1, 8, 10), 0..0);
            assert_eq!(clip(6, -2, 8, 10), 4..10);
            assert_eq!(clip(i32::MAX, 0, 1, 10), 10..10);
            let e = typed("متن");
            let mut l = measure(&e.doc, 200.).unwrap();
            let r = &mut l.fragments[0];
            r.x = -5;
            r.y = -3;
            r.edges = vec![12, 7, 3, 0];
            let pixels = raster(&l.fragments, 10, 6, [0; 3], &(0..3)).unwrap();
            for row in pixels.chunks_exact(10) {
                assert_eq!(row[..7], [[46, 79, 115]; 7]);
                assert_eq!(row[7..], [[0; 3]; 3]);
            }
        }
        #[test]
        fn full_box_reuses_caret_layout_for_repaints_and_owner_bitmap_for_snapshots() {
            let mut e = Editor::default();
            e.next.size = 8;
            assert!(e.paste_plain(&"a".repeat(MAX_CHARS - 1)));
            assert!(e.type_unit('b' as u16));
            assert!(!e.type_unit('c' as u16));
            CALLS.set((0, 0));
            let l = measure(&e.doc, 480.).unwrap();
            let rect = Rect::new((0., 0.), (480., l.height()));
            assert_eq!(CALLS.get(), (1, 0));
            for _ in 0..2 {
                assert!(l.preview(&e, rect, [0; 3], 1.).is_some());
            }
            assert_eq!(CALLS.get(), (1, 2));
            let mut i = item(&e.doc);
            i.bounds = rect;
            let first = picture(&i, [0; 3], &mut 4_000_000).unwrap();
            let second = picture(&i, [0; 3], &mut 4_000_000).unwrap();
            assert!(Arc::ptr_eq(&first, &second));
            assert_eq!(CALLS.get(), (2, 3));
        }
        #[test]
        fn marking_preserves_foreground_and_uses_contrasting_selection_background() {
            let mut e = typed("abc");
            e.mark(1, false);
            e.mark(2, true);
            e.format(|s| s.color = [1, 2, 3]);
            let r = Rect::new((0., 0.), (150., 50.));
            for (paper, selection) in [([0; 3], [46, 79, 115]), ([255; 3], [187, 214, 245])] {
                let p = preview(&e, r, paper, 1.).unwrap();
                assert!(p.pixels().contains(&selection));
                assert!(p.pixels().contains(&[1, 2, 3]));
            }
        }
        #[test]
        fn rich_range_preserves_neighbors_and_future_tail() {
            let mut e = typed("aسلام😀z");
            e.doc.tail = vec![0, 255, 1, 2];
            let original = e.doc.clone();
            e.mark(5, false);
            e.mark(1, true);
            e.format(|s| s.face = "Absent family".into());
            e.format(|s| s.color = [4, 5, 6]);
            e.format(|s| s.size = 24);
            assert_eq!(e.doc.len(), 7);
            for i in 0..7 {
                assert_eq!(
                    e.doc.style(i),
                    if (1..5).contains(&i) {
                        Some(&e.next)
                    } else {
                        original.style(i)
                    }
                );
            }
            let a = item(&e.doc);
            let (kind, data) = crate::model::encode_body(&a.body);
            assert_eq!(kind, KIND);
            assert_eq!(crate::model::decode_body(kind, None, &data), a.body);
            assert_eq!(Document::read(&a), Some(e.doc.clone()));
            assert!(picture(&a, [0; 3], &mut 100_000).is_some());
            assert_eq!(
                Document::read(&a).unwrap().style(2).unwrap().face.as_ref(),
                "Absent family"
            );
            assert!(installed_fonts().iter().any(|a| a == FALLBACK));
            for n in 0..data.len() - 4 {
                let mut bad = a.clone();
                bad.body = crate::model::decode_body(kind, None, &data[..n]);
                assert!(Document::read(&bad).is_none());
            }
        }
        #[cfg(not(windows))]
        #[test]
        fn formatting398_insertion_caret_changes_size_and_colour_without_reflow() {
            let mut e = Editor::default();
            assert!(e.paste_plain("abc"));
            let doc = e.doc.clone();
            let layout = measure(&doc, 200.).unwrap();
            let r = Rect::new((0., 0.), (200., layout.height()));
            for size in [6, 14, 28, 96] {
                e.format(|s| { s.size = size; s.color = [73, 182, 91]; });
                let pic = layout.preview(&e, r, [0; 3], 1.).unwrap();
                assert_eq!(pic.pixels().iter().filter(|&&c| c == e.next.color).count(), usize::from(size) * 6);
                assert_eq!(e.doc, doc);
            }
        }

        #[cfg(not(windows))]
        #[test]
        fn formatting398_sample_refuses_missing_letters_and_aligns_to_right() {
            let patch = |sample| font_sample_patch("Arial", sample, 100, 44, 18, false, [1,2,3], [0;3]);
            assert!(patch("abcک").is_none());
            let bytes = patch("abc").unwrap();
            assert_eq!(bytes.len(), 100*44*4);
            assert_eq!(bytes.chunks_exact(4).position(|p| p[..3] == [3,2,1]).unwrap() % 100, 73);
        }

        #[test]
        fn caret_line_bounds_follow_the_cursor_across_different_sizes() {
            let mut e = typed("small\nbig");
            e.mark(6, false);
            e.mark(9, true);
            e.format(|s| s.size = 32);
            e.mark(0, false);
            let layout = measure(&e.doc, 240.).unwrap();
            let first = layout.cursor_line(&e).unwrap();
            assert_eq!(first.1, layout.cursor(&e).unwrap().1);
            layout.arrow(&mut e, 0, 1, false);
            let second = layout.cursor_line(&e).unwrap();
            assert_eq!(second, (first.1, layout.cursor(&e).unwrap().1));
            assert!(second.1 - second.0 > first.1 - first.0);
            layout.arrow(&mut e, 0, -1, false);
            assert_eq!(layout.cursor_line(&e), Some(first));
        }
        #[test]
        fn caret_insert_only_whole_and_internal_rich_clipboard() {
            let mut e = typed("a\nb");
            let before = e.doc.clone();
            e.mark(1, false);
            e.format(|s| s.size = 32);
            assert_eq!(e.doc, before);
            e.type_unit(b'x' as u16);
            assert_eq!(e.doc.style(1).unwrap().size, 32);
            e.mark(1, true);
            let copied = e.copy().unwrap();
            e.delete(false);
            assert_eq!(e.doc, before);
            assert!(e.paste(&copied));
            assert_eq!(e.doc.plain(), "ax\nb");
            assert_eq!(e.doc.style(1).unwrap().size, 32);
            e.whole = true;
            e.format(|s| s.color = [3, 4, 5]);
            assert!(e.doc.chars.iter().all(|(_, s)| s.color == [3, 4, 5]));
            e.delete(false);
            assert!(e.doc.is_empty());
        }
        #[test]
        fn caret_joiner_only_middle_line_up_from_last_line() {
            let mut e = Editor::default();
            assert!(e.paste_plain("one\n\u{200d}\ntwo"));
            let l = measure(&e.doc, 140.).unwrap();
            l.arrow(&mut e, 0, -1, false);
            assert!((4..=5).contains(&e.caret));
            l.arrow(&mut e, 0, 1, false);
            assert!((6..=9).contains(&e.caret));
            // Even a malformed destination must not unwind the window loop.
            let mut broken = l.clone();
            broken.lines[1].stops.clear();
            let old = e.caret;
            broken.arrow(&mut e, 0, -1, false);
            assert_eq!(e.caret, old);
        }
        #[test]
        fn caret_mark_only_lines_reopen_click_navigate_and_delete_without_eating_breaks() {
            for mark in ['\u{200d}', '\u{301}', '\u{64e}', '\u{fe0f}', '\u{e0100}', '\u{200c}'] {
                for (prefix, suffix) in [("", "\nb"), ("a\n", "\nb"), ("a\n", ""), ("", "")] {
                    let mut e = Editor::default();
                    let text = format!("{prefix}{mark}{suffix}");
                    assert!(e.paste_plain(&text));
                    let stored = item(&e.doc);
                    let mut e = Editor::open(Document::read(&stored).unwrap());
                    assert_eq!(item(&e.doc), stored);
                    let start = prefix.len();
                    assert!(e.doc.stop(start) && e.doc.stop(start + 1), "{text:?}");
                    let l = measure(&e.doc, 140.).unwrap();
                    let row = usize::from(!prefix.is_empty());
                    assert!(l.lines.iter().all(|l| !l.stops.is_empty()));
                    let y = (l.lines[row].top + 2) as f32 / SCALE;
                    for x in [0., 8., 140.] {
                        l.place(&mut e, x, y, false);
                        assert!((start..=start + 1).contains(&e.caret));
                        assert_eq!(l.position(&e).unwrap().0, row);
                        for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                            let mut moved = e.clone();
                            l.arrow(&mut moved, dx, dy, false);
                            assert!(l.cursor(&moved).is_some());
                        }
                    }
                    for back in [false, true] {
                        let mut cut = e.clone();
                        l.place(&mut cut, if back { 0. } else { 140. }, y, false);
                        assert_eq!(cut.caret, start + usize::from(back));
                        cut.delete(back);
                        assert_eq!(cut.doc.plain(), format!("{prefix}{suffix}"));
                        assert!(measure(&cut.doc, 140.).unwrap().cursor(&cut).is_some());
                    }
                }
            }
        }
        #[test]
        fn caret_clicks_both_sides_of_direction_changes_and_deletes_in_reading_order() {
            for right in [false, true] {
                let mut e = typed("aبc");
                e.doc.right = right;
                let l = measure(&e.doc, 180.).unwrap();
                // Default stand-in: 6 pt inset, 7 pt for each of the three letters.
                for (x, at, edge) in [(13., 1, 13.), (20., 2, 20.), (13.5, 2, 13.), (19.5, 1, 20.)] {
                    l.place(&mut e, x, 9., false);
                    assert_eq!(e.caret, at, "{x}");
                    assert_eq!(l.cursor(&e).unwrap().0, edge);
                    let mut insert = e.clone();
                    assert!(insert.type_unit('X' as u16));
                    assert_eq!(insert.doc.plain(), if at == 1 { "aXبc" } else { "aبXc" });
                }
                let mut e = typed("aبتc");
                e.doc.right = right;
                let l = measure(&e.doc, 180.).unwrap();
                for (x, back, expected) in [(13., true, "بتc"), (13., false, "aتc"),
                    (27., true, "aبc"), (27., false, "aبت")] {
                    let mut cut = e.clone();
                    l.place(&mut cut, x, 9., false);
                    cut.delete(back);
                    assert_eq!(cut.doc.plain(), expected);
                }
            }
        }
        #[test]
        fn caret_repeated_logical_deletion_from_either_side_of_a_mixed_run() {
            for right in [false, true] {
                // The first strong letter sets the paragraph direction independently
                // of the box. Exercise both, and a soft wrap just before c.
                for (prefix, width) in [("", 180.), ("س ", 180.), ("", 40.)] {
                    let mut e = typed(&format!("{prefix}aبتثc"));
                    e.doc.right = right;
                    let l = measure(&e.doc, width).unwrap();
                    assert_eq!(l.lines.len(), if width == 40. { 2 } else { 1 });
                    for (back, pos, steps) in [
                        (false, 1, ["aتثc", "aثc", "ac", "a"]),
                        (true, 4, ["aبتc", "aبc", "ac", "c"]),
                    ] {
                        let pos = pos + prefix.chars().count();
                        // Both possible visual placements of this logical boundary.
                        let mut sides = 0;
                        for (row, line) in l.lines.iter().enumerate() {
                            for (col, stop) in line.stops.iter().enumerate().filter(|(_, s)| s.pos == pos) {
                                sides += 1;
                                let mut cut = e.clone();
                                l.bind(&mut cut, row, col, false);
                                for (i, expected) in steps.iter().enumerate() {
                                    cut.delete(back);
                                    assert_eq!(cut.doc.plain(), format!("{prefix}{expected}"));
                                    let next = measure(&cut.doc, width).unwrap();
                                    let (r, c) = next.position(&cut).unwrap();
                                    if i < 2 && stop.level == 1 {
                                        assert_eq!((r, next.lines[r].stops[c].level), (row, 1));
                                    }
                                }
                                if prefix.is_empty() {
                                    cut.delete(back); // at the corresponding document limit
                                    assert_eq!(cut.doc.plain(), steps[3]);
                                }
                            }
                        }
                        assert_eq!(sides, 2);
                    }
                }
            }
        }
        #[test]
        fn caret_logical_delete_preserves_the_other_cluster_at_a_seam() {
            for (back, pos, expected) in [(false, 1, "aتَc"), (true, 5, "aبِc")] {
                let mut e = typed("aبِتَc");
                e.mark(pos, false);
                e.delete(back);
                assert_eq!(e.doc.plain(), expected);
                e.delete(back);
                assert_eq!(e.doc.plain(), "ac");
            }
        }
        #[test]
        fn caret_backspace_undoes_last_letter_at_direction_change_and_soft_wrap() {
            for (s, letter) in [("aبc", 'ت'), ("بaت", 'x')] {
                for width in [180., 33.] {
                    let mut e = typed(s);
                    e.mark(2, false);
                    assert!(e.type_unit(letter as u16));
                    let l = measure(&e.doc, width).unwrap();
                    assert_eq!(e.caret, 3);
                    assert_eq!(l.position(&e).unwrap().0, usize::from(width == 33.));
                    e.delete(true);
                    assert_eq!(e.doc.plain(), s);
                    assert_eq!(e.caret, 2);
                }
            }
        }
        #[test]
        fn caret_shift_across_a_seam_marks_the_adjacent_letter() {
            for (s, x, dx, glyph) in [("aب", 13., 1, "ب"), ("aبتc", 13., 1, "ت"),
                ("aبتc", 27., -1, "ب"), ("بa", 167., -1, "a")] {
                let mut e = typed(s);
                let l = measure(&e.doc, 180.).unwrap();
                l.place(&mut e, x, 9., false);
                l.arrow(&mut e, dx, 0, true);
                assert_eq!(e.copy().unwrap().plain(), glyph);
                l.arrow(&mut e, -dx, 0, true);
                assert!(e.range().is_empty());
            }
        }
        #[test]
        fn caret_oversized_joined_cluster_cannot_backtrack_into_another_line() {
            let mut e = typed("x\nA\u{200d}B");
            e.mark(2, false);
            e.mark(e.doc.len(), true);
            e.format(|s| s.size = 96);
            assert!(measure(&e.doc, 24.).is_none());
            assert!(measure(&e.doc, 180.).is_some());
            assert_eq!(e.doc.plain(), "x\nA\u{200d}B");
        }
        #[test]
        fn caret_visual_arrows_never_bounce_at_the_end_of_an_opposite_run() {
            for (s, sign) in [("aب", 1), ("بa", -1)] {
                let mut e = typed(s);
                let l = measure(&e.doc, 180.).unwrap();
                l.place(&mut e, if sign > 0 { 180. } else { 0. }, 10., false);
                let edge = l.cursor(&e);
                for _ in 0..4 {
                    l.arrow(&mut e, sign, 0, false);
                    assert_eq!(l.cursor(&e), edge, "{s}");
                }
            }
        }
        #[test]
        fn caret_every_mixed_edge_and_wrapped_walk_with_and_without_shift() {
            for right in [false, true] {
                for (s, width) in [("aبc", 180.), ("aب", 180.), ("بa", 180.), ("متن ۱۲۳ و 45", 180.),
                    ("متن ab۱۲۳ بعد cd45 پایان", 66.), ("Ab متن ۱۲۳ and فارسی end", 66.)] {
                    let mut e = typed(s);
                    e.doc.right = right;
                    let l = measure(&e.doc, width).unwrap();
                    if width < 100. { assert!(l.lines.len() > 1); }
                    let mut walk = Vec::new();
                    for line in &l.lines {
                        let y = (line.top + 2) as f32 / SCALE;
                        let mut xs = Vec::new();
                        for run in l.fragments.iter().filter(|r| r.y == line.top) {
                            for (i, offset) in run.edges.iter().enumerate() {
                                let x = (run.x + offset) as f32 / SCALE;
                                xs.push(x);
                                // Press a quarter point inside this run, even if a different
                                // logical position touches the same pixel from the other side.
                                let step = if run.level % 2 == 0 { 0.25 } else { -0.25 };
                                let click = if i == 0 { x + step } else { x - step };
                                let pos = run.range.start + i;
                                l.place(&mut e, click, y, false);
                                assert_eq!(e.caret, pos, "{s} x={x}");
                                assert_eq!(l.cursor(&e).unwrap().0, x);
                                let mut insert = e.clone();
                                assert!(insert.type_unit('X' as u16));
                                let mut expected: Vec<_> = s.chars().collect();
                                expected.insert(pos, 'X');
                                assert_eq!(insert.doc.plain(), expected.iter().collect::<String>());
                                let mut cut = e.clone();
                                cut.delete(i > 0);
                                let mut expected: Vec<_> = s.chars().collect();
                                expected.remove(if i == 0 { pos } else { pos - 1 });
                                assert_eq!(cut.doc.plain(), expected.iter().collect::<String>());
                            }
                        }
                        xs.sort_by(f32::total_cmp);
                        xs.dedup();
                        if line.right { xs.reverse(); }
                        walk.extend(xs.into_iter().map(|x| (x, y, (line.top + line.height) as f32 / SCALE)));
                    }
                    for backwards in [false, true] {
                        if backwards { walk.reverse(); }
                        let dx = if backwards != l.lines[0].right { -1 } else { 1 };
                        for shift in [false, true] {
                            l.place(&mut e, walk[0].0, walk[0].1, false);
                            for &(x, _, bottom) in &walk {
                                assert_eq!(l.cursor(&e), Some((x, bottom)), "{s} dx={dx} shift={shift}");
                                l.arrow(&mut e, dx, 0, shift);
                            }
                            let &(x, _, bottom) = walk.last().unwrap();
                            assert_eq!(l.cursor(&e), Some((x, bottom)));
                        }
                    }
                }
            }
        }
        #[test]
        fn mixed_persian_wrap_hits_shift_and_combining_marks() {
            let mut e = typed("سلام ABC جهان 123 زبان\nEnglish text");
            let l = measure(&e.doc, 92.).unwrap();
            assert!(l.lines.len() >= 4);
            let r = l.fragments.iter().find(|r| r.range.contains(&5)).unwrap();
            assert_eq!(r.level % 2, 0); // Latin island to the left of Persian
            assert!(r.edges[0] < r.edges[1]);
            let persian = l.fragments.iter().find(|f| f.range.start == 0).unwrap();
            assert!(persian.edges[0] > persian.edges[1]);
            let x = (persian.x + persian.edges[0]) as f32 / SCALE;
            e.mark(l.hit(x, 10.), false);
            assert_eq!(e.caret, 0);
            l.arrow(&mut e, -1, 0, true);
            assert_eq!(e.range(), 0..1);
            assert!(l
                .fragments
                .iter()
                .all(|r| r.x >= PAD && r.x + r.edges.iter().max().unwrap() <= 184 - PAD));
            let mut a = typed("سَ😀");
            a.delete(true);
            assert_eq!(a.doc.plain(), "سَ");
            a.delete(true);
            assert!(a.doc.is_empty());
            let mut empty = Document::default();
            empty.right = true;
            let blank = measure(&empty, 120.).unwrap();
            assert!(blank.lines[0].stops[0].x > 200);
        }
        #[test]
        fn persian_style_boundaries_join_but_word_and_wrap_boundaries_do_not() {
            let mut e = typed("متین می\u{200c}نویسد");
            e.mark(1, false);
            e.mark(2, true);
            e.format(|s| s.color = [1, 2, 3]);
            let l = measure(&e.doc, 240.).unwrap();
            let split = l.fragments.iter().find(|f| f.range == (1..2)).unwrap();
            assert!(split.join_before && split.join_after);
            assert!(!joins(&e.doc, 8));
            let one = make_runs(&e.doc, 1..2, &vec![1; e.doc.len()]);
            assert!(!one[0].join_before && !one[0].join_after);
        }
        #[test]
        fn soft_break_hits_remain_on_the_clicked_line() {
            let mut e = typed("first second third");
            let l = measure(&e.doc, 70.).unwrap();
            l.place(&mut e, 69., 10., false);
            assert_eq!(e.caret, 6);
            let y = l.cursor(&e).unwrap().1;
            l.place(&mut e, 3., 30., false);
            assert_eq!(e.caret, 6);
            assert!(l.cursor(&e).unwrap().1 > y);
        }
        #[test]
        fn unsupported_version_budget_and_nontext_edit_fail_closed() {
            let d = typed("abc").doc;
            let mut bad = item(&d);
            if let Body::Unknown { data, .. } = &mut bad.body {
                data[0] = 2;
            }
            assert!(Document::read(&bad).is_none());
            let mut page = Page::new(1);
            page.load(vec![bad.clone()]);
            let change = ChangeBox {
                before: Some(Arc::new(bad.clone())),
                doc: d.clone(),
                bounds: bad.bounds,
            };
            assert_eq!(change.plan(&page, || panic!()), Err(EditError::InvalidInk));
            assert!(picture(&item(&d), [0; 3], &mut 2).is_none());
            assert!(measure(&d, f32::NAN).is_none());
        }
    }

    /// A menu sample tests the requested family, never a fallback. The
    /// surface is already in device pixels; FontCanvas uses a 2 px/pt em.
    pub fn font_sample_patch(face: &str, sample: &str, w: usize, h: usize, size: u8,
        right: bool, foreground: Color, background: Color) -> Option<Vec<u8>> {
        if !(1..=1024).contains(&w) || !(1..=512).contains(&h) || !valid_face(face)
            || sample.is_empty() || sample.len() > 512 || size == 0 { return None; }
        let mut canvas = (backend()?.canvas)(w, h)?;
        canvas.select(face, size.div_ceil(2))?;
        let units: Vec<_> = sample.encode_utf16().collect();
        let visible: Vec<_> = units.iter().copied().filter(|&u| printable_unit(u)).collect();
        if visible.is_empty() || !canvas.covers(&visible)? { return None; }
        let (dx, mut height) = canvas.extent(&units)?;
        let mut width = *dx.last()?;
        let mut shown = units.as_slice();
        if width > w as i32 {
            let fitting = dx.iter().take_while(|&&n| n <= w as i32).count();
            let mut end = units[..fitting].iter().rposition(|&u| u == 32).unwrap_or(fitting);
            if end > 0 && (0xd800..=0xdbff).contains(&units[end-1]) { end -= 1; }
            if end > 0 {
                shown = &units[..end];
                let (dx, h) = canvas.extent(shown)?;
                width = *dx.last()?;
                height = h;
            }
        }
        let x = w as i32 - width;
        let y = (h as i32 - height.max(i32::from(size))) / 2;
        canvas.pixels()?.fill(word(background));
        canvas.paint(shown, right, x, y, foreground)?;
        Some(canvas.pixels()?.iter().flat_map(|p| p.to_le_bytes()).collect())
    }

    /// Menu labels are shaped offscreen too, not painted with a UI font over the box.
    pub fn font_patch(face: &str, w: usize, h: usize, foreground: Color, background: Color) -> Option<Vec<u8>> {
        type Card = ((u64, String, usize, usize, Color, Color), Vec<u8>);
        thread_local! { static CARDS: std::cell::RefCell<std::collections::VecDeque<Card>> = Default::default(); }
        let key = (font_epoch(), face.to_owned(), w, h, foreground, background);
        CARDS.with_borrow_mut(|cards| {
            if let Some(i) = cards.iter().position(|(id, _)| id == &key) {
                let card = cards.remove(i)?;
                let bytes = card.1.clone();
                cards.push_back(card);
                return Some(bytes);
            }
            let bytes = font_card(face, w, h, foreground, background)?;
            if bytes.len() <= 4_000_000 {
                cards.push_back((key, bytes.clone()));
                while cards.len() > 32 || cards.iter().map(|(_, pixels)| pixels.len()).sum::<usize>() > 4_000_000 {
                    cards.pop_front();
                }
            }
            Some(bytes)
        })
    }
    fn font_card(face: &str, w: usize, h: usize, foreground: Color, background: Color) -> Option<Vec<u8>> {
        if !(1..=4096).contains(&w) || !(1..=1024).contains(&h) || !valid_face(face) {
            return None;
        }
        let mut e = Editor::default();
        e.next = Style {
            face: face.into(),
            color: foreground,
            size: (h * 15 / 88).clamp(6, 96) as u8,
        };
        if !e.paste_plain(face) {
            return None;
        }
        let mut runs = make_runs(
            &e.doc,
            0..e.doc.len(),
            &vec![direction(&e.doc, 0..e.doc.len()) as u8; e.doc.len()],
        );
        let mut canvas = (backend()?.canvas)(1, 1)?;
        let mut x = 6;
        for r in &mut runs {
            r.measure(canvas.as_mut(), false)?;
            r.x = x;
            r.y = h as i32 / 4;
            x += r.edges.iter().max()?;
        }
        Some(
            raster(&runs, w, h, background, &(0..0))?
                .into_iter()
                .flat_map(|[r, g, b]| [b, g, r, 0])
                .collect(),
        )
    }
}
