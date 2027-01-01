//! Layout is a projection of the admitted owner window. The stationary cells
//! (title, dots, fold arrow and background together) move only in this frame.
//! Keep the unshifted measurements for the final Up; never hit-test a cell
//! after moving it underneath the pen.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Zone { Shelf, Pages, Compact, Tabs }

impl Zone {
    fn axis(self, r: Box2) -> i32 { if self == Self::Tabs { r.x } else { r.y } }
    fn size(self, r: Box2) -> i32 { if self == Self::Tabs { r.w } else { r.h } }
    fn move_to(self, r: &mut Box2, pos: i32) {
        if self == Self::Tabs { r.x = pos; } else { r.y = pos; }
    }
    fn area(self, g: Geometry) -> Box2 {
        let m = g.metrics;
        match self {
            Self::Tabs => Box2 { y: g.band.h, h: g.canvas.y - g.band.h, ..g.band },
            Self::Shelf => Box2 { x: 0, w: g.canvas.x, y: g.canvas.y + m.px(60), h: g.canvas.h - 2 * m.px(60) },
            Self::Pages => Box2 { y: g.panel.y + m.px(68), h: g.panel.h - m.px(68), ..g.panel },
            Self::Compact => g.panel,
        }
    }
}

struct Block {
    index: usize, // sibling in the snapshot, not an index into Chrome
    start: i32,
    size: i32,
    span: i32, // includes inter-tab space or an open notebook's sections
    moving: bool,
}

pub(super) struct Lane {
    zone: Zone,
    blocks: Vec<Block>,
    start: i32,
    end: i32,
    limit: i32,
    size: i32,
    span: i32,
    initial: usize,
    source: std::ops::Range<usize>,
}

impl Lane {
    fn measure(p: &Press, b: &Browser, scene: &Chrome, zone: Zone) -> Option<Self> {
        let rows = p.rows(b)?;
        let snapshot = rows.snapshot;
        let source = snapshot.rows.iter().position(|r| r == &p.row)?;
        let until = snapshot.page_list.as_ref().and_then(|l| l.move_descendants.get(&p.row.id))
            .map_or(source + 1, |range| range.end);
        let source = source..until;
        let m = scene.geometry.metrics;
        let area = if zone == Zone::Pages { scene.page_scroll_bounds().unwrap_or_else(|| zone.area(p.geometry)) }
            else { zone.area(p.geometry) };
        let space = if zone == Zone::Tabs { m.px(4) } else { 0 };
        let mut blocks = Vec::new();
        for c in &scene.cells {
            let top = c.clip.map_or(c.rect.y, |clip| c.rect.y.max(clip.y));
            if !area.contains(c.rect.x.into(), top.into()) { continue; }
            let Some((kind, id)) = identity(c) else { continue };
            if kind != p.row.kind { continue; }
            let index = snapshot.rows.iter().position(|r| r.id == id)?;
            let start = zone.axis(c.rect);
            let size = zone.size(c.rect);
            blocks.push(Block { index, start, size, span: size + space, moving: source.contains(&index) });
        }
        blocks.sort_by_key(|r| r.start);
        blocks.dedup_by_key(|r| r.start); // compact Open + Manage share a row
        let start = blocks.first()?.start;
        if zone == Zone::Shelf && p.row.kind == Notebook {
            // Sections belong to the book directly above them. Moving a closed
            // book past an open one must never split the expanded subtree.
            for i in 0..blocks.len() {
                let top = blocks[i].start;
                let limit = blocks.get(i + 1).map_or(area.y + area.h, |r| r.start);
                let bottom = scene.cells.iter().filter(|c| c.rect.x == area.x && (top..limit).contains(&c.rect.y)
                    && matches!(c.nav, Some(Nav::Shelf(Tile::Book(..) | Tile::Section(..) | Tile::Add(true)))))
                    .map(|c| c.rect.y + c.rect.h + if c.nav == Some(Nav::Shelf(Tile::Add(true))) { m.px(12) } else { 0 })
                    .max().unwrap_or(top + blocks[i].size);
                blocks[i].span = bottom.min(limit) - top;
            }
        }
        let initial = blocks.iter().take_while(|r| r.index < source.start).count();
        let last = blocks.last()?;
        let end = last.start + last.span;
        let size = if zone == p.zone { zone.size(p.origin) }
            else if zone == Zone::Tabs { (b.widths.get(p.row.id) + m.px(40)).clamp(m.px(88), m.px(200)) }
            else { m.px(44) };
        let limit = if matches!(zone, Zone::Tabs | Zone::Compact) { end } else {
            scene.cells.iter().filter(|c| c.rect.x == area.x && c.rect.y >= start && c.nav == Some(Nav::Later))
                .map(|c| c.rect.y).min().unwrap_or(area.y + area.h)
        };
        Some(Self { zone, blocks, start, end, limit, size, span: size + space, initial, source })
    }

    fn peers(&self) -> impl Iterator<Item = &Block> { self.blocks.iter().filter(|r| !r.moving) }
    fn coordinate(&self, p: &Press) -> i32 { if self.zone == Zone::Tabs { p.point.0 } else { p.point.1 } }
    fn lifted(&self, p: &Press) -> i32 {
        let grip = if self.zone != p.zone { self.size / 2 }
            else if self.zone == Zone::Tabs { p.start.0 as i32 - p.origin.x } else { p.start.1 as i32 - p.origin.y };
        self.coordinate(p) - grip
    }
    fn contains(&self, p: &Press) -> bool {
        let pos = self.coordinate(p);
        // The pagers still scroll on hold, but neither an old gap nor a
        // fresh one authorizes a drop there. Only Pages accepts blank space
        // below the last sibling, and only up to the More row.
        self.zone.area(p.geometry).contains(p.point.0.into(), p.point.1.into())
            && pos >= self.start && pos < self.limit && (self.zone == Zone::Pages || pos < self.end)
    }
    // Compare against the *current* neighbours. After a swap, the displaced
    // row is on the other side of the gap. A 4-DIP dead band prevents chatter.
    fn slot(&self, p: &Press, previous: usize) -> usize {
        let margin = p.geometry.metrics.px(4);
        // At a row-list edge there may be no travel left for an off-centre
        // grip to cross the dead band. Still require the whole gap to fit.
        if self.zone != Zone::Tabs && p.point.1 < self.start + margin { return 0; }
        // After the lifted row scrolls away there is no gap displacing
        // the final visible sibling. Its upper half means Before that row.
        let at_last = self.zone == Zone::Pages && !self.blocks.iter().any(|r| r.moving)
            && self.blocks.last().is_some_and(|r| p.point.1 >= r.start);
        let bottom = at_last || self.zone != Zone::Tabs && p.point.1 >= self.end.min(self.limit) - margin;
        let center = self.lifted(p) + self.size / 2;
        let mut cursor = self.start;
        for (i, r) in self.peers().enumerate() {
            let boundary = cursor + r.size / 2 + if i < previous { -margin } else { self.span + margin };
            let edge_grip = self.zone == Zone::Pages && p.point.1 >= cursor + r.span + self.size - margin;
            if (!bottom && !edge_grip && center < boundary) || cursor + r.span + self.size > self.limit { return i; }
            cursor += r.span;
        }
        self.peers().count()
    }
    fn gap(&self, p: &Press, slot: usize, level: i64) -> Box2 {
        let pos = self.start + self.peers().take(slot).map(|r| r.span).sum::<i32>();
        let m = p.geometry.metrics;
        let area = self.zone.area(p.geometry);
        if self.zone == Zone::Tabs {
            return Box2 { x: pos, w: self.size, ..area };
        }
        let indent = m.px(match p.row.kind { Section if self.zone == Zone::Shelf => 36,
            Page => 8 + 18 * level.clamp(0, 2) as i32, _ => 8 });
        Box2 { x: area.x + indent, y: pos, w: area.w - indent - m.px(8), h: self.size }
    }
    fn placement(&self, p: &Press, b: &Browser, slot: usize) -> Option<(Placement, i64)> {
        let list = p.rows(b)?;
        let s = list.snapshot;
        let at = if let Some(next) = self.peers().nth(slot) { next.index }
            else { self.blocks.last()?.index + 1 };
        if self.source.contains(&at) { return None; }
        // The lower edge of the final loaded slot is not the end of the
        // section if the next owner window has not been admitted.
        if self.zone == Zone::Pages && at + 1 == s.rows.len() && (s.next_offset.is_some() || s.truncated)
            && p.point.1 >= self.limit - self.size / 2 { return None; }
        let (place, level) = if let Some(next) = s.rows.get(at) {
            if !s.is_move_anchor(p.row.id, list.parent, next.id) { return None; }
            (Placement::Before(next.id), next.level)
        } else {
            if s.next_offset.is_some() || s.truncated { return None; }
            (Placement::End, 0)
        };
        if p.row.kind == Page {
            let pages = s.page_list.as_ref()?;
            if !pages.complete || !(0..=2).contains(&level) || !(0..=2).contains(&p.row.level) { return None; }
            if let Some(group) = subpages::group(s, p.row.id) {
                if group.descendants >= 64 || group.max_level > 2 + p.row.level - level { return None; }
            }
        }
        if at == self.source.end { return None; }
        Some((place, level))
    }

    fn flow(&self, scene: &mut Chrome, slot: Option<usize>) {
        let area = self.zone.area(scene.geometry);
        let mut shifts = Vec::new();
        let mut pos = self.start;
        let mut n = 0;
        for block in &self.blocks {
            if block.moving { shifts.push(None); continue; }
            if slot == Some(n) { pos += self.span; }
            shifts.push(Some(pos - block.start));
            pos += block.span;
            n += 1;
        }
        if slot == Some(n) { pos += self.span; }
        let delta = pos - self.end;
        scene.cells.retain_mut(|c| {
            let mut r = c.rect;
            let top = c.clip.map_or(r.y, |clip| r.y.max(clip.y));
            if !area.contains(r.x.into(), top.into()) { return true; }
            let old = self.zone.axis(r);
            if old < self.start { return true; }
            let shift = if old < self.end {
                let i = self.blocks.partition_point(|b| b.start <= old) - 1;
                let Some(shift) = shifts[i] else { return false };
                shift
            } else if self.zone == Zone::Shelf && !matches!(c.nav, Some(Nav::Later)) { delta }
            else if self.zone == Zone::Tabs && matches!(c.nav, Some(Nav::Plus | Nav::Overflow)) { delta.min(0) }
            else { return true };
            self.zone.move_to(&mut r, old + shift);
            if self.zone.axis(r) + self.zone.size(r) > self.limit && old < self.end { return false; }
            if self.zone.axis(r) + self.zone.size(r) > self.zone.axis(area) + self.zone.size(area) { return false; }
            c.rect = r;
            true
        });
    }
}

impl Press {
    fn zone_at(&self) -> Option<Zone> {
        let zones = if self.compact.is_some() { &[Zone::Compact][..] }
            else { &[Zone::Shelf, Zone::Pages, Zone::Tabs][..] };
        zones.iter().copied().find(|zone| zone.area(self.geometry).contains(self.point.0.into(), self.point.1.into()))
    }
    fn accepts(&self, b: &Browser, target: Id) -> bool {
        if self.compact.is_some() || self.row.kind == Notebook || Some(target) == self.row.parent { return false; }
        if self.row.kind == Page {
            let Some(rows) = self.rows(b) else { return false };
            if !rows.snapshot.page_list.as_ref().is_some_and(|l| l.complete)
                || subpages::group(rows.snapshot, self.row.id).is_some_and(|g| g.descendants >= 64) { return false; }
            if b.lists.rows(Section).is_some_and(|sections| sections.snapshot.rows.iter()
                .any(|r| r.id == target && listed(b, r, Zone::Tabs))) { return true; }
        }
        Some(target) != b.book() && b.lists.rows(Notebook).is_some_and(|books| books.snapshot.rows.iter()
            .any(|r| r.id == target && b.listed_row(r)))
    }
    fn container(&self, b: &Browser, scene: &Chrome) -> Option<(Box2, Id)> {
        if self.phase != Phase::Dragging { return None; }
        let zone = self.zone_at()?;
        let area = zone.area(self.geometry);
        scene.cells.iter().find_map(|c| {
            let (kind, id) = identity(c)?;
            if kind == self.row.kind || !area.contains(c.rect.x.into(), c.rect.y.into()) { return None; }
            let r = if zone == Zone::Shelf { Box2 { w: area.w, ..c.rect } } else { c.rect };
            (r.contains(self.point.0.into(), self.point.1.into()) && self.accepts(b, id)).then_some((r, id))
        })
    }
    pub(super) fn paint(&mut self, b: &Browser, scene: &mut Chrome) {
        self.scroll_tabs(b, scene);
        let old = self.shown.take();
        let original = Lane::measure(self, b, scene, self.zone);
        if let Some((mut rect, target)) = self.container(b, scene) {
            if let Some(lane) = original {
                // Do not move an outlined target out from under the pointer.
                if self.zone != self.zone_at().unwrap() || lane.zone.axis(rect) < lane.start {
                    lane.flow(scene, None);
                }
            }
            rect = rect.inset(self.geometry.metrics.px(2), self.geometry.metrics.px(1));
            scene.nav(rect, "", Nav::DropInto(target), None, false);
            return;
        }
        let zone = if self.phase == Phase::Lifted { Some(self.zone) } else { self.zone_at() };
        let lane = if zone == Some(self.zone) { original }
            else if self.row.kind == Section && matches!(zone, Some(Zone::Shelf | Zone::Tabs)) {
                Lane::measure(self, b, scene, zone.unwrap())
            } else { None };
        let Some(lane) = lane.filter(|l| l.contains(self)) else { return };
        let previous = old.filter(|(l, _)| l.zone == lane.zone).map_or(lane.initial, |(_, i)| i);
        let slot = if self.phase == Phase::Lifted { lane.initial } else { lane.slot(self, previous) };
        let place = (self.phase == Phase::Dragging).then(|| lane.placement(self, b, slot)).flatten();
        // An impossible depth or an unproved continuation must never look
        // like a promised new home. The original slot is a harmless no-op.
        if place.is_none() && slot != lane.initial { return; }
        let gap = lane.gap(self, slot, place.map_or(self.row.level, |(_, level)| level));
        if lane.zone.axis(gap) + lane.size > lane.limit { return; }
        lane.flow(scene, Some(slot));
        let clip = scene.page_scroll_bounds().filter(|_| lane.zone == Zone::Pages);
        scene.nav(gap, "", Nav::RowGap(place.map(|(at, _)| at)), None, false);
        if let Some(cell) = scene.cells.last_mut() { cell.clip = clip; }
        let mut card = gap;
        let top = scene.page_scroll_bounds().filter(|_| lane.zone == Zone::Pages).map_or(lane.start, |r| lane.start.max(r.y));
        let pos = lane.lifted(self).clamp(top.min(lane.limit - lane.size), lane.limit - lane.size);
        lane.zone.move_to(&mut card, pos);
        let nav = if lane.zone == Zone::Tabs { Nav::LiftedTab(self.row.id, self.row.color) } else {
            let count = self.rows(b).and_then(|list| subpages::group(list.snapshot, self.row.id)).map_or(0, |g| g.descendants);
            Nav::Lifted(self.row.id, count)
        };
        scene.nav(card, pages::name(&self.row), nav, None, false);
        if let Some(cell) = scene.cells.last_mut() { cell.clip = clip; }
        self.shown = Some((lane, slot));
    }
    pub(super) fn drop_action(&self, b: &Browser, scene: &Chrome) -> Option<Act> {
        let (target, placement) = if let Some((lane, slot)) = &self.shown {
            if !lane.contains(self) || lane.slot(self, *slot) != *slot { return None; }
            let (place, level) = lane.placement(self, b, *slot)?;
            let gap = lane.gap(self, *slot, level);
            if !scene.cells.iter().any(|c| c.rect == gap && c.nav == Some(Nav::RowGap(Some(place)))) { return None; }
            (self.row.parent, place)
        } else {
            let (rect, id) = self.container(b, scene)?;
            if !scene.cells.iter().any(|c| c.nav == Some(Nav::DropInto(id)) && c.rect ==
                rect.inset(self.geometry.metrics.px(2), self.geometry.metrics.px(1))) { return None; }
            (Some(id), Placement::End)
        };
        let id = self.row.id;
        Some(Act::Page(if self.row.kind == Page {
            LibraryAction::DropPage { id, target: target?, placement }
        } else { LibraryAction::Move { id, parent: target, placement } }))
    }

    // Read the first displayed sibling, not the page-size jump on a pager.
    // The local slice can move one item at a time without querying the owner.
    pub(super) fn step(&self, b: &Browser, scene: &Chrome, zone: Zone, forward: bool, count: usize) -> Option<Part> {
        let area = zone.area(self.geometry);
        if zone == Zone::Pages && self.phase == Phase::Swipe && scene.page_scroll_bounds().is_some() {
            let rows = b.lists.rows(Page)?;
            let view = page_scroll::View::new(scene.geometry, 0.);
            let (lo, hi) = view.visible(&rows);
            let old = b.first.map(|i| i as f64).or(b.pages_scroll)
                .unwrap_or_else(|| view.initially(&rows, None, rows.parent == b.position.as_ref().map(|p| p.section.0)));
            let first = (old + if forward { count as f64 } else { -(count as f64) }).clamp(lo, hi);
            return (first != old).then_some(Part::Pages { offset: rows.offset, first: first as usize });
        }
        let pager = if forward { Nav::Later } else { Nav::Earlier };
        let action = scene.cells.iter().find(|c| c.rect.x == area.x && c.nav == Some(pager)
            && matches!(c.action, Some(Act::PagePart(Part::Pages { .. } | Part::Shelf(_)))))
            .and_then(|c| c.action.as_ref());
        // The last full slice has no More row. If the lifted group is off
        // screen, make room for its gap with one extra local step. Use the
        // unshifted lane: the painted gap can have displaced the last row.
        if action.is_none() && forward && zone == Zone::Pages && self.zone == zone && self.phase == Phase::Dragging {
            let measured;
            let lane = if let Some((lane, _)) = &self.shown { lane } else {
                measured = Lane::measure(self, b, scene, zone)?;
                &measured
            };
            if lane.end + lane.size <= lane.limit || lane.blocks.iter().any(|r| r.moving)
                || lane.placement(self, b, lane.blocks.len()) != Some((Placement::End, 0)) { return None; }
            let offset = self.rows(b)?.offset;
            return Some(Part::Pages { offset, first: offset + lane.blocks.first()?.index + 1 });
        }
        let next = |i: usize| if forward { i + count } else { i.saturating_sub(count) };
        match (zone, action?) {
            (Zone::Pages, Act::PagePart(part @ Part::Pages { offset, .. })) => {
                let rows = b.lists.rows(Page)?;
                if rows.offset != *offset { return (self.phase == Phase::Swipe).then_some(*part); }
                let first = b.first.unwrap_or_else(|| {
                    let first = scene.cells.iter().filter_map(identity).find(|&(kind, _)| kind == Page)
                        .and_then(|(_, id)| rows.snapshot.rows.iter().position(|r| r.id == id)).unwrap_or(0);
                    if scene.cells.iter().any(|c| c.rect.x == area.x && c.nav == Some(Nav::Earlier)) {
                        rows.offset + first
                    } else { rows.offset }
                });
                let last = rows.offset + rows.snapshot.rows.len().saturating_sub(1);
                Some(Part::Pages { offset: *offset, first: next(first).clamp(rows.offset, last) })
            }
            (Zone::Shelf, Act::PagePart(Part::Shelf(jump))) => {
                let count = scene.cells.iter().filter(|c| area.contains(c.rect.x.into(), c.rect.y.into())
                    && (matches!(c.nav, Some(Nav::Shelf(Tile::Book(..) | Tile::Section(..) | Tile::Add(_))))
                        || matches!(c.action, Some(Act::PagePart(Part::Window(..)))))).count();
                let first = b.shelf.first.unwrap_or_else(|| {
                    if !scene.cells.iter().any(|c| c.rect.x == area.x && c.nav == Some(Nav::Earlier)) { 0 }
                    else if forward { jump.saturating_sub(count) } else { jump + count }
                });
                Some(Part::Shelf(if forward { next(first).min(*jump) } else { next(first) }))
            }
            _ => None,
        }
    }
    pub(super) fn scroll(&mut self, b: &mut Browser, scene: &Chrome) -> bool {
        let Some(zone) = self.zone_at() else { return false };
        let edge = self.geometry.metrics.px(44);
        let area = zone.area(self.geometry);
        if zone == Zone::Tabs {
            if self.row.kind == Notebook { return false; }
            let Some(rows) = b.lists.rows(Section) else { return false };
            let mut tabs = scene.cells.iter().filter(|c| matches!(c.nav, Some(Nav::Tab { .. } | Nav::RowGap(_)))
                && c.rect.y == area.y).map(|c| c.rect);
            let Some(r) = tabs.next() else { return false };
            let (left, right) = tabs.fold((r.x, r.x + r.w), |(l, h), r| (l.min(r.x), h.max(r.x + r.w)));
            let start = self.tab_first.unwrap_or(0);
            if self.point.0 >= left && self.point.0 < left + edge && start > 0 {
                self.tab_first = Some(start - 1);
            } else if self.point.0 >= right - edge && self.point.0 < right + edge
                && start + scene.cells.iter().filter(|c| c.rect.y == area.y && matches!(c.nav,
                    Some(Nav::Tab { .. } | Nav::RowGap(_)))).count() < rows.snapshot.rows.len() {
                self.tab_first = Some(start + 1);
            } else { return false; }
            return true;
        }
        let viewport = (zone == Zone::Pages).then(|| scene.page_scroll_bounds()).flatten();
        let edge_area = viewport.unwrap_or(area);
        let later = self.point.1 >= edge_area.y + edge_area.h - edge;
        if !later && self.point.1 >= edge_area.y + edge { return false; }
        if let Some(viewport) = viewport {
            if self.phase != Phase::Dragging || self.point.1 < viewport.y { return false; }
            let Some(rows) = b.lists.rows(Page) else { return false };
            let view = page_scroll::View::new(scene.geometry, 0.);
            let (lo, hi) = view.visible(&rows);
            let old = b.first.map(|i| i as f64).or(b.pages_scroll)
                .unwrap_or_else(|| view.initially(&rows, None, rows.parent == b.position.as_ref().map(|p| p.section.0)));
            let next = if later { old.floor() + 1. } else { old.ceil() - 1. };
            let next = (next as usize).clamp(lo as usize, hi.ceil() as usize + usize::from(rows.snapshot.next_offset.is_none() && !rows.snapshot.truncated));
            if next as f64 == old { return false; }
            b.first = Some(next);
            return true;
        }
        match self.step(b, scene, zone, later, 1) {
            Some(Part::Shelf(first)) => b.shelf.first = Some(first),
            Some(Part::Pages { first, .. }) => b.first = Some(first),
            _ => return false,
        }
        true
    }
    // The usual tab strip pins the current section at the right. During an
    // edge scroll show a contiguous run in the same space instead.
    fn scroll_tabs(&self, b: &Browser, scene: &mut Chrome) {
        let Some(first) = self.tab_first else { return };
        let Some(rows) = b.lists.rows(Section) else { return };
        let Some(mut r) = scene.cells.iter().filter(|c| matches!(c.nav, Some(Nav::Tab { .. })))
            .map(|c| c.rect).min_by_key(|r| r.x) else { return };
        let Some(limit) = scene.cells.iter().find(|c| c.nav == Some(Nav::Overflow)).map(|c| c.rect.x) else { return };
        scene.cells.retain(|c| !matches!(c.nav, Some(Nav::Tab { .. })));
        let m = self.geometry.metrics;
        let lists = pages::Lists::from_owner(&b.lists);
        let start = r.x;
        for item in rows.snapshot.rows.iter().skip(first) {
            r.w = (b.widths.get(item.id) + m.px(40)).clamp(m.px(88), m.px(200)).min(limit - start);
            if r.x + r.w > limit { break; }
            let nav = Nav::Tab { color: item.color, left: painter::CHROME, right: painter::CHROME, destination: false };
            scene.nav(r, pages::name(item), nav, Some(lists.section(item.id, false)), Some(item.id) == scene.targets.section);
            r.x += r.w + m.px(4);
        }
    }
}

impl RowHold {
    // Capture before the end-of-contact cleanup restores the old scroll
    // position. Only attach it to a successfully submitted reorder.
    pub(crate) fn drop_anchor(&self, b: &Browser, action: &Act) -> Option<browser::PageAnchor> {
        let press = self.0.as_ref()?;
        let (lane, _) = press.shown.as_ref()?;
        match (lane.zone, action) {
            (Zone::Pages, Act::Page(LibraryAction::DropPage { target, .. })) => {
                let rows = press.rows(b)?;
                let start = lane.blocks.first()?.index;
                let shift = if lane.source.end <= start { lane.source.len() } else { 0 };
                Some(browser::PageAnchor::Column { section: *target, first: rows.offset + start - shift })
            }
            (Zone::Shelf, Act::Page(LibraryAction::Move { .. })) => b.shelf.first.map(browser::PageAnchor::Shelf),
            _ => None,
        }
    }
}
