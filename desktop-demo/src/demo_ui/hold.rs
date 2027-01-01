//! One recognizer for an already admitted row press. Life / Navigation still own
//! capture, device evidence, palm rejection, loss and the final paint recheck.
use super::browser::Browser;
use super::shelf::Tile;
use super::*;
use crate::demo_lifecycle::{PaintHit, PaintTag};
use nightink::library::ListRows;
use LibraryKind::{Notebook, Page, Section};

pub(super) const HOLD_MS: u32 = 500;
const SCROLL_MS: u32 = 150;

#[path = "drag.rs"]
mod drag;
use drag::{Lane, Zone};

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
    point: (i32, i32),
    origin: Box2,
    zone: Zone,
    shown: Option<(Lane, usize)>,
    tab_first: Option<usize>,
    phase: Phase,
    drawn: Option<(Phase, (i32, i32))>,
    scrolled: u32,
    original_first: (Option<usize>, Option<usize>),
    tap_missed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase { Waiting, Lifted, Dragging, Swipe, Cancelled }

// Fold arrows, stars and dots are not row presses.
fn identity(cell: &CellPaint) -> Option<(LibraryKind, Id)> {
    match (cell.nav, cell.action.as_ref()?) {
        (_, Act::Open(row) | Act::Pick(row)) => Some((row.kind, row.id)),
        (Some(Nav::Shelf(Tile::Book(..))), Act::ShelfBook(row)) => Some((Notebook, row.id)),
        (Some(Nav::Tab { .. } | Nav::Shelf(Tile::Section(..))), Act::Section(id, _)) => Some((Section, *id)),
        (Some(Nav::Page { .. } | Nav::Shelf(Tile::Page(..))), Act::Page(LibraryAction::SelectPage { id })) => Some((Page, *id)),
        _ => None,
    }
}

fn listed(b: &Browser, row: &LibraryRow, zone: Zone) -> bool {
    if zone != Zone::Tabs { return b.listed_row(row); }
    row.kind == Section && row.deleted.is_none() && row.parent == b.book()
        && b.lists.rows(Section).is_some_and(|s| s.parent == row.parent && s.snapshot.rows.contains(row))
}

impl RowHold {
    /// A right button down is already a request for the stationary command.
    /// Still stage it through the shell's ordinary final paint/loss recheck.
    pub(crate) fn context(&mut self, b: &Browser, scene: &Chrome, hit: PaintHit, at: (f64, f64), time: u32) -> bool {
        if self.active() { return false; }
        self.begin(b, scene, hit, None, at, time);
        let Some(p) = &mut self.0 else { return false };
        p.phase = Phase::Lifted;
        true
    }

    pub(crate) fn crossing(&self, pointer: Option<u32>) -> bool {
        self.0.as_ref().is_some_and(|p| p.pointer == pointer && matches!(p.phase, Phase::Lifted | Phase::Dragging))
    }

    pub(crate) fn begin(&mut self, b: &Browser, scene: &Chrome, hit: PaintHit, pointer: Option<u32>,
                        point: (f64, f64), time: u32) {
        if self.0.is_some() || b.moving.is_some() || b.chooser_open() || b.shelf.editing() || b.shelf.moving.is_some()
            || b.form.is_some() || b.shelf.tools || b.trash || b.reading_lists() || b.action_pending
            || b.shelf.search.is_some() || b.shelf.backups.is_some() || scene.targets.ink.is_some()
        { return; }
        let Some(cell) = scene.cells.get(hit.index) else { return };
        let Some((kind, id)) = identity(cell) else { return };
        let zone = match cell.nav {
            Some(Nav::Tab { .. }) => Zone::Tabs,
            _ if matches!(cell.action, Some(Act::Open(_) | Act::Pick(_))) => Zone::Compact,
            _ if kind == Page => Zone::Pages,
            _ => Zone::Shelf,
        };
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
            let Some(row) = rows.snapshot.rows.iter().find(|r| r.id == id && listed(b, r, zone)) else { return };
            (row, None)
        };
        self.0 = Some(Press {
            pointer, hit, compact, revision: b.revision, row: row.clone(), geometry: scene.geometry,
            start: point, down: time, point: (point.0 as i32, point.1 as i32), phase: Phase::Waiting,
            origin: cell.rect, zone, shown: None, drawn: None, scrolled: time, tab_first: None,
            tap_missed: false,
            original_first: (b.first, b.shelf.first),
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
            Phase::Dragging | Phase::Swipe => f64::INFINITY,
            Phase::Waiting | Phase::Lifted => normal.max(f64::from(p.geometry.metrics.px(8))),
            _ => normal,
        }
    }

    /// Keep the admitted binding while traversing the canvas. A fast swipe
    /// cannot turn into a drag, even if it lasts longer than the hold timer.
    pub(crate) fn track(&mut self, b: &Browser, scene: &Chrome, tag: PaintTag, pointer: Option<u32>,
                        (x, y): (f64, f64), time: u32) -> Option<Option<PaintHit>> {
        let p = self.0.as_mut().filter(|p| p.pointer == pointer)?;
        let elapsed = time.wrapping_sub(p.down);
        if elapsed >= 1 << 31 || !p.current(b, scene, tag) || !p.geometry.client().contains(x, y) {
            p.phase = Phase::Cancelled;
        }
        let moved = (x - p.start.0).hypot(y - p.start.1) >= f64::from(p.geometry.metrics.px(8));
        if matches!(p.phase, Phase::Waiting | Phase::Lifted) {
            p.phase = match (elapsed >= HOLD_MS, moved) {
                (false, false) => Phase::Waiting,
                (false, true) => Phase::Swipe,
                (true, false) => Phase::Lifted,
                (true, true) => Phase::Dragging,
            };
        }
        p.point = (x as i32, y as i32);
        match p.phase {
            Phase::Dragging | Phase::Lifted => Some(Some(p.hit)),
            Phase::Swipe => Some(Some(p.hit)),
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
                (b.first, b.shelf.first) = p.original_first;
            }
            if !live { self.0 = None; }
            return changed;
        }
        let elapsed = now.wrapping_sub(p.down);
        if p.phase == Phase::Waiting && (HOLD_MS..1 << 31).contains(&elapsed) { p.phase = Phase::Lifted; }
        if !matches!(p.phase, Phase::Lifted | Phase::Dragging) { return false; }
        let mut change = p.drawn.replace((p.phase, p.point)) != Some((p.phase, p.point));
        if p.phase == Phase::Dragging && now.wrapping_sub(p.scrolled) >= SCROLL_MS {
            if scene.is_some_and(|s| p.scroll(b, s)) {
                p.scrolled = now;
                p.shown = None;
                change = true;
            }
        }
        change
    }

    pub(crate) fn decorate(&mut self, b: &Browser, scene: &mut Chrome, tag: PaintTag) {
        let Some(p) = &mut self.0 else { return };
        if !matches!(p.phase, Phase::Lifted | Phase::Dragging) || !p.current(b, scene, tag) { return; }
        p.paint(b, scene);
    }

    /// The caller already proved the Up. Never resolve a scrolled index as a
    /// new command. Recompute the drop and require its exact painted marker.
    pub(crate) fn finish(&self, b: &Browser, scene: &Chrome, hit: PaintHit) -> Option<Option<Act>> {
        let p = self.0.as_ref().filter(|p| p.hit == hit)?;
        if p.phase == Phase::Cancelled || !p.current(b, scene, hit.tag) { return Some(None); }
        match p.phase {
            Phase::Lifted => {
                let still_here = scene.cells.get(hit.index).and_then(identity) == Some((p.row.kind, p.row.id));
                if !still_here && !scene.cells.iter().any(|c| matches!(c.nav,
                    Some(Nav::Lifted(id, _) | Nav::LiftedTab(id, _)) if id == p.row.id)) { return Some(None); }
                Some(Some(match p.zone {
                    Zone::Compact => Act::Pick(p.row.clone()),
                    Zone::Tabs => Act::EditSection(p.row.clone()),
                    Zone::Pages => Act::OpenPageMenu(p.row.clone()),
                    Zone::Shelf => Act::ShelfDots(p.row.clone()),
                }))
            }
            Phase::Dragging => Some(p.drop_action(b, scene)),
            Phase::Swipe => {
                let dy = p.start.1 as i32 - p.point.1;
                if dy.abs() < p.geometry.metrics.px(8) { return Some(None); }
                Some(p.step(b, scene, p.zone, dy > 0, (dy.abs() / p.geometry.metrics.px(44)).max(1) as usize)
                    .map(Act::PagePart))
            }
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
            && (if self.compact.is_some() { self.rows(b).is_some() } else { listed(b, &self.row, self.zone) })
            && scene.targets.ink.is_none() && scene.targets.scope == b.activation()
    }
}

impl Browser {
    /// Captured before the mutation consumes the owner rows. Only the matching
    /// successful action status displays the name, never a request or a failure.
    pub(crate) fn move_message(&self, action: &LibraryAction) -> Option<String> {
        let target = match *action {
            LibraryAction::DropPage { target, .. } if self.lists.rows(Page)?.parent != Some(target) => target,
            LibraryAction::Move { id, parent: Some(book), .. } if self.lists.rows(Section)?.snapshot.rows.iter()
                .any(|r| r.id == id && r.parent != Some(book)) => book,
            _ => return None,
        };
        [Section, Notebook].into_iter().filter_map(|kind| self.lists.rows(kind))
            .find_map(|s| s.snapshot.rows.iter().find(|r| r.id == target))
            .map(|r| format!("Moved to {}", pages::name(r)))
    }
}
