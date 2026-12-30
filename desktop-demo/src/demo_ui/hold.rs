//! One recognizer for an already admitted row press. Life / Navigation still own
//! capture, device evidence, palm rejection, loss and the final paint recheck.
use super::browser::Browser;
use super::shelf::Tile;
use super::*;
use crate::demo_lifecycle::{PaintHit, PaintTag};
use nightink::library::ListRows;
use LibraryKind::{Notebook, Page, Section};

const HOLD_MS: u32 = 500;
const SCROLL_MS: u32 = 450;

#[derive(Default)]
pub(crate) struct RowHold(Option<Press>);

struct Press {
    pointer: Option<u32>, // None = mouse
    hit: PaintHit,
    revision: u64,
    compact: Option<nightink::demo_bridge::RecoveryProof>,
    row: LibraryRow,
    geometry: Geometry,
    start: (f64, f64),
    down: u32,
    y: i32,
    phase: Phase,
    drawn: Option<(Phase, i32)>,
    scrolled: u32,
    original_first: Option<usize>,
    tap_missed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase { Waiting, Lifted, Dragging, TapOnly, Cancelled }

// Header tabs, fold arrows, stars and dots are not row presses.
fn identity(cell: &CellPaint) -> Option<(LibraryKind, Id)> {
    match (cell.nav, cell.action.as_ref()?) {
        (_, Act::Open(row) | Act::Pick(row)) => Some((row.kind, row.id)),
        (Some(Nav::Shelf(Tile::Book(..))), Act::ShelfBook(row)) => Some((Notebook, row.id)),
        (Some(Nav::Shelf(Tile::Section(..))), Act::Section(id, _)) => Some((Section, *id)),
        (Some(Nav::Page { .. } | Nav::Shelf(Tile::Page(..))), Act::Page(LibraryAction::SelectPage { id })) => Some((Page, *id)),
        _ => None,
    }
}

impl RowHold {
    pub(crate) fn begin(&mut self, b: &Browser, scene: &Chrome, hit: PaintHit, pointer: Option<u32>,
                        point: (f64, f64), time: u32) {
        if self.0.is_some() || b.moving.is_some() || b.chooser_open() || b.shelf.editing() || b.shelf.moving.is_some()
            || b.form.is_some() || b.shelf.tools || b.trash || b.reading_lists() || b.action_pending
            || b.shelf.search.is_some() || b.shelf.backups.is_some() || scene.targets.ink.is_some()
        { return; }
        let Some(cell) = scene.cells.get(hit.index) else { return };
        let Some((kind, id)) = identity(cell) else { return };
        // Compact Open and Manage share one five-row owner reply. Never
        // borrow authority from the separate 64-row notebook windows.
        let (row, compact) = if let Some(Act::Open(row) | Act::Pick(row)) = &cell.action {
            let Some(proof) = b.list.proof() else { return };
            if row.deleted.is_some() || row.parent != b.parent()
                || !b.list.snapshot().is_some_and(|s| s.rows.contains(row)) { return; }
            (row, Some(proof))
        } else {
            if !b.normal() { return; }
            let Some(rows) = b.lists.rows(kind) else { return };
            let Some(row) = rows.snapshot.rows.iter().find(|r| r.id == id && b.listed_row(r)) else { return };
            (row, None)
        };
        self.0 = Some(Press {
            pointer, hit, compact, revision: b.revision, row: row.clone(), geometry: scene.geometry,
            start: point, down: time, y: point.1 as i32, phase: Phase::Waiting, drawn: None, scrolled: time,
            tap_missed: false,
            original_first: if kind == Page { b.first } else { b.shelf.first },
        });
    }

    pub(crate) fn active(&self) -> bool { self.0.is_some() }
    pub(crate) fn cancel(&mut self) -> bool {
        let Some(p) = &mut self.0 else { return false };
        p.phase = Phase::Cancelled;
        true
    }
    pub(crate) fn owns_pointer(&self, id: u32) -> bool {
        self.0.as_ref().is_some_and(|p| p.pointer == Some(id))
    }

    // Keep an under-8-DIP hold alive even when the ordinary tap tolerance
    // is smaller. A short press never gains that extra tap tolerance.
    pub(crate) fn touch_slop(&mut self, id: u32, at: (f64, f64), normal: f64) -> f64 {
        let Some(p) = self.0.as_mut().filter(|p| p.pointer == Some(id)) else { return normal };
        p.tap_missed |= (at.0 - p.start.0).hypot(at.1 - p.start.1) > normal;
        match p.phase {
            Phase::Dragging => f64::INFINITY,
            Phase::Waiting | Phase::Lifted => normal.max(f64::from(p.geometry.metrics.px(8))),
            _ => normal,
        }
    }

    /// None delegates unchanged to normal tap/scroll handling. Only an actual
    /// drag keeps the original binding as the pointer crosses other row cells.
    pub(crate) fn track(&mut self, b: &Browser, scene: &Chrome, tag: PaintTag, pointer: Option<u32>,
                        (x, y): (f64, f64), time: u32) -> Option<Option<PaintHit>> {
        let p = self.0.as_mut().filter(|p| p.pointer == pointer)?;
        let elapsed = time.wrapping_sub(p.down);
        if elapsed >= 1 << 31 || !p.current(b, scene, tag) || !p.column().contains(x, y) {
            p.phase = Phase::Cancelled;
        }
        let moved = (x - p.start.0).hypot(y - p.start.1) >= f64::from(p.geometry.metrics.px(8));
        if matches!(p.phase, Phase::Waiting | Phase::Lifted) {
            p.phase = match (elapsed >= HOLD_MS, moved) {
                (false, false) => Phase::Waiting,
                (false, true) => Phase::TapOnly,
                (true, false) => Phase::Lifted,
                (true, true) => Phase::Dragging,
            };
        }
        p.y = y as i32;
        match p.phase {
            Phase::Dragging => Some(Some(p.hit)),
            Phase::Cancelled => Some(None),
            _ => None,
        }
    }

    /// Called once per pump, including the existing idle timer. Scrolling only
    /// changes the local slice, never the owner's window during a bound press.
    pub(crate) fn tick(&mut self, b: &mut Browser, scene: Option<&Chrome>, bound: bool,
                       touch: impl FnOnce(u32) -> bool, now: u32) -> bool {
        let Some(p) = &mut self.0 else { return false };
        let live = bound || p.pointer.is_some_and(touch);
        if !live || p.phase == Phase::Cancelled {
            let changed = p.drawn.take().is_some();
            if changed && p.compact.is_none() && b.revision == p.revision {
                if p.row.kind == Page { b.first = p.original_first; } else { b.shelf.first = p.original_first; }
            }
            if !live { self.0 = None; }
            return changed;
        }
        let elapsed = now.wrapping_sub(p.down);
        if p.phase == Phase::Waiting && (HOLD_MS..1 << 31).contains(&elapsed) { p.phase = Phase::Lifted; }
        if !matches!(p.phase, Phase::Lifted | Phase::Dragging) { return false; }
        let mut change = p.drawn.replace((p.phase, p.y)) != Some((p.phase, p.y));
        if p.phase == Phase::Dragging && now.wrapping_sub(p.scrolled) >= SCROLL_MS {
            if let Some(part) = scene.and_then(|s| p.scroll(b, s)) {
                match part {
                    Part::Shelf(first) => b.shelf.first = Some(first),
                    Part::Pages { first, .. } => b.first = Some(first),
                    _ => unreachable!(),
                }
                p.scrolled = now;
                change = true;
            }
        }
        change
    }

    pub(crate) fn decorate(&self, b: &Browser, scene: &mut Chrome, tag: PaintTag) {
        let Some(p) = &self.0 else { return };
        if !matches!(p.phase, Phase::Lifted | Phase::Dragging) || !p.current(b, scene, tag) { return; }
        let m = p.geometry.metrics;
        let col = p.column();
        let original = scene.cells.iter().find(|c| identity(c) == Some((p.row.kind, p.row.id))).map(|c| c.rect);
        if let Some(r) = original {
            scene.nav(Box2 { x: col.x, w: col.w, ..r }, "", Nav::RowGap, None, false);
        }
        let count = p.rows(b).and_then(|list| subpages::group(list.snapshot, p.row.id))
            .map_or(0, |g| g.descendants);
        let h = m.px(44);
        let y = if p.phase == Phase::Lifted { original.map_or(p.y, |r| r.y) } else { p.y - h - m.px(10) };
        let floating = Box2 { x: col.x + m.px(8), w: col.w - m.px(16), y: y.clamp(col.y, col.y + col.h - h), h };
        scene.nav(floating, pages::name(&p.row), Nav::Lifted(count), None, false);
        if let Some((rect, placement)) = p.target(b, scene) {
            let color = b.shelf.active_color.unwrap_or(p.row.color);
            scene.nav(rect, "", Nav::Insertion(color, placement), None, false);
        }
    }

    /// The caller already proved the Up. Never resolve a scrolled index as a
    /// new command. Recompute the drop and require its exact painted marker.
    pub(crate) fn finish(&self, b: &Browser, scene: &Chrome, hit: PaintHit) -> Option<Option<Act>> {
        let p = self.0.as_ref().filter(|p| p.hit == hit)?;
        if p.phase == Phase::Cancelled || !p.current(b, scene, hit.tag) { return Some(None); }
        match p.phase {
            Phase::Lifted => {
                if scene.cells.get(hit.index).and_then(identity) != Some((p.row.kind, p.row.id)) { return Some(None); }
                Some(Some(if p.compact.is_some() { Act::Pick(p.row.clone()) }
                    else if p.row.kind == Page { Act::OpenPageMenu(p.row.clone()) }
                    else { Act::ShelfDots(p.row.clone()) }))
            }
            Phase::Dragging => Some(p.target(b, scene).and_then(|(rect, placement)| {
                scene.cells.iter().any(|c| c.rect == rect && matches!(c.nav, Some(Nav::Insertion(_, at)) if at == placement))
                    .then_some(Act::Page(LibraryAction::Move { id: p.row.id, parent: p.row.parent, placement }))
            })),
            _ if p.tap_missed => Some(None),
            _ => None,
        }
    }
}

impl Press {
    fn rows<'a>(&self, b: &'a Browser) -> Option<ListRows<'a>> {
        if let Some(proof) = self.compact {
            if b.list.proof() != Some(proof) || self.row.parent != b.parent() { return None; }
            Some(ListRows { snapshot: b.list.snapshot()?, parent: b.parent(), offset: b.offset })
        } else {
            b.lists.rows(self.row.kind)
        }
    }
    fn current(&self, b: &Browser, scene: &Chrome, tag: PaintTag) -> bool {
        self.hit.tag == tag && self.geometry == scene.geometry && b.revision == self.revision
            && !b.action_pending && !b.reading_lists() && b.form.is_none() && !b.shelf.editing()
            && b.shelf.moving.is_none() && b.moving.is_none() && !b.chooser_open() && !b.trash
            && (if self.compact.is_some() { self.rows(b).is_some() } else { b.listed_row(&self.row) })
            && scene.targets.ink.is_none() && scene.targets.scope == b.activation()
    }
    fn column(&self) -> Box2 {
        let g = self.geometry;
        if self.compact.is_some() || self.row.kind == Page { g.panel } else { Box2 { x: 0, w: g.canvas.x, ..g.canvas } }
    }
    fn scroll(&self, b: &Browser, scene: &Chrome) -> Option<Part> {
        let col = self.column();
        let m = self.geometry.metrics;
        let top = col.y + m.px(if self.row.kind == Page { 68 } else { 60 });
        let bottom = col.y + col.h - if self.row.kind == Page { 0 } else { m.px(60) };
        let earlier = self.y >= top && self.y < top + m.px(44);
        let later = self.y < bottom && self.y >= bottom - m.px(44);
        scene.cells.iter().find_map(|c| {
            if c.rect.x != col.x || !(earlier && c.nav == Some(Nav::Earlier) || later && c.nav == Some(Nav::Later)) {
                return None;
            }
            match c.action {
                Some(Act::PagePart(part @ Part::Shelf(_))) if self.row.kind != Page => Some(part),
                Some(Act::PagePart(part @ Part::Pages { offset, .. })) if self.row.kind == Page
                    && b.lists.rows(Page)?.offset == offset => Some(part),
                _ => None,
            }
        })
    }
    fn target(&self, b: &Browser, scene: &Chrome) -> Option<(Box2, Placement)> {
        if self.phase != Phase::Dragging { return None; }
        let col = self.column();
        let m = self.geometry.metrics;
        let rows = self.rows(b)?;
        let (r, id) = scene.cells.iter().find_map(|c| {
            let (kind, id) = identity(c)?;
            (kind == self.row.kind && (self.compact.is_some() || c.rect.x == col.x) && (c.rect.y..c.rect.y + c.rect.h).contains(&self.y))
                .then_some((c.rect, id))
        })?;
        let i = rows.snapshot.rows.iter().position(|row| row.id == id)?;
        let after = self.y >= r.y + r.h / 2;
        let at = i + usize::from(after);
        let placement = insertion(&rows, &self.row, at)?;
        let indent = match self.row.kind { Notebook => 12, Section => 44, Page => 12 + self.row.level as i32 * 18 };
        let y = if after { r.y + r.h } else { r.y };
        let rect = Box2 { x: col.x + m.px(indent), w: col.w - m.px(indent + 12),
            y: (y - m.px(4)).min(col.y + col.h - m.px(8)), h: m.px(8) };
        Some((rect, placement))
    }
}

// Move retains levels and removes the entire contiguous group first. Never
// split a stationary page from its children, or insert into the moving group.
fn insertion(rows: &ListRows<'_>, source: &LibraryRow, at: usize) -> Option<Placement> {
    let s = rows.snapshot;
    let i = s.rows.iter().position(|r| r == source)?;
    if rows.parent != source.parent || at == i || at == i + 1 { return None; }
    if source.kind == Page {
        let list = s.page_list.as_ref()?;
        if !list.complete || !(0..=2).contains(&source.level)
            || subpages::group(s, source.id).is_some_and(|g| g.descendants >= 64)
            || list.move_descendants.get(&source.id).is_some_and(|range| at > i && at <= range.end)
            || s.rows.get(at).is_some_and(|next| next.level > source.level)
        { return None; }
        // A subpage can be reordered among its peers. Keep all existing
        // ancestors and their group sizes, even when a fold hides siblings.
        if source.level > 0 {
            let mut parent = false;
            for range in list.move_descendants.values().filter(|range| range.contains(&i)) {
                if at < range.start || at > range.end { return None; }
                parent = true;
            }
            if !parent { return None; }
        }
    }
    if let Some(next) = s.rows.get(at) {
        s.is_move_anchor(source.id, rows.parent, next.id).then_some(Placement::Before(next.id))
    } else {
        (at == s.rows.len() && s.next_offset.is_none() && !s.truncated).then_some(Placement::End)
    }
}
