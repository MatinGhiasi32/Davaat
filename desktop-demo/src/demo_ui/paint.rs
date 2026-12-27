//! Panel pixels may outlive a generation. Input authority never does.
use super::{Act, Box2, CellPaint, Chrome, Geometry, Id, Intent, LibraryAction};
use crate::demo_lifecycle::{PaintProbe, PaintTag};
use crate::guide_paint::PaintRect;
use std::cell::{Cell, RefCell};
use nightink::demo_bridge::LibraryScope;
use std::rc::Rc;

// One snapshot per scene, not a copy of the selection per tool. No raster,
// revision, ink or save counter: those do not change the command destination.
#[derive(Default, PartialEq)]
pub(super) struct Targets {
    pub scope: Option<LibraryScope>,
    pub chooser: bool,
    pub pdf_mode: super::ExportMode,
    pub clean_pen: bool,
    pub ink: Option<Rc<[Id]>>,
    pub section: Option<Id>,
    pub parent: Option<Id>,
    pub trash: bool,
    pub selected: Option<Id>,
    pub moving: Option<Id>,
    pub pen: Option<usize>,
    pub first_pen: Option<usize>,
    pub preset: u64,
    pub book: Option<Id>,
    pub form: Option<Target>,
    deleted: Vec<(Id, i64)>,
    recovery: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Target {
    Refused, // a draft blocks this outside action, even if its pixels never change
    Bound, // already explicit in Act/Intent, or no context needed
    Page(Option<LibraryScope>, Option<Rc<[Id]>>),
    Pdf(Option<LibraryScope>, super::ExportMode),
    Item(Option<Id>), List(Option<Id>, bool), Placement(Option<Id>, Option<Id>),
    Pen(Option<usize>), Draft(u64),
    Shelf(Option<Id>, bool), Recover(Option<i64>, bool),
    Create(super::LibraryKind, Option<Id>), TabSection(Id), Rename(Id), Delete(Id), Palette(u64),
}
impl Targets {
    pub(super) fn bin(&mut self, snapshot: Option<&super::LibrarySnapshot>, recovery: bool) {
        self.recovery = recovery;
        self.deleted = snapshot.into_iter().flat_map(|s| &s.rows)
            .filter_map(|row| row.deleted.map(|stamp| (row.id, stamp))).collect();
    }

    pub(super) fn of(&self, c: &CellPaint) -> Target {
        if matches!(self.form, Some(Target::Palette(_))) && !self.clean_pen
            && !matches!(c.action, Some(Act::Preset(_) | Act::Cancel | Act::Confirm | Act::Acknowledge(_)))
            && !matches!(c.intent, Some(Intent::Width(_) | Intent::Channel(..) | Intent::MovePreset(_)))
        {
            return Target::Refused;
        }
        match (&c.action, c.intent) {
            (_, Some(Intent::PageStep(_))) => Target::Item(self.section),
            (_, Some(Intent::ListStep(_))) | (Some(Act::New | Act::Up), _) => Target::List(self.parent, self.trash),
            (_, Some(Intent::Recolour(..))) | (Some(Act::CopyInk | Act::CutInk | Act::DeleteInk), _) => {
                Target::Page(self.scope, self.ink.clone())
            }
            (Some(Act::History(_) | Act::Jump(_) | Act::PasteInk | Act::OpenExport
                | Act::Page(LibraryAction::NewPage | LibraryAction::NewSubpage { .. })), _) => Target::Page(self.scope, None),
            (Some(Act::ExportPdf(_)), _) => Target::Pdf(self.scope, self.pdf_mode),
            (Some(Act::Rename | Act::Delete | Act::Move | Act::Indent | Act::Outdent), _) => Target::Item(self.selected),
            (Some(Act::Shelf), _) => Target::Shelf(self.book, c.selected),
            (Some(Act::ShelfBook(_) | Act::Section(..) | Act::Put(..)), _) => Target::Item(self.moving),
            (Some(Act::Confirm | Act::Cancel), _) => self.form.clone().unwrap_or(Target::Item(self.moving)),
            (Some(Act::Restore(id)), _) => Target::Recover(
                self.deleted.iter().find(|(row, _)| row == id).map(|(_, stamp)| *stamp), self.recovery),
            (Some(Act::Place(_)), _) => Target::Placement(self.moving, self.parent),
            (Some(Act::EditPen), _) => Target::Pen(self.pen),
            (Some(Act::Preset(_)), _) | (_, Some(Intent::Width(_) | Intent::Channel(..) | Intent::MovePreset(_))) => Target::Draft(self.preset),
            _ => Target::Bound,
        }
    }
}

#[derive(Default)]
pub(crate) struct PanelPaint {
    complete: Cell<bool>, // The retained scene, including geometry and actions, is on screen.
    tag: Cell<Option<PaintTag>>,
    retried: Cell<Option<PaintTag>>,
    // Last accepted paint only. No ink epochs or receipt IDs.
    commands: RefCell<Vec<Command>>,
    editor: Cell<Option<bool>>,
    editor_until: RefCell<Option<u64>>,
    dirty_pen: Cell<bool>,
    shortcut_until: RefCell<Option<u64>>,
    editor_floor: Cell<Option<u32>>,
    chooser: Cell<bool>,
    pager_until: RefCell<Option<u64>>,
}

struct Command {
    rect: Box2,
    target: Target,
    action: Option<Act>,
    intent: Option<Intent>,
    until: Option<u64>,
}

impl Command {
    fn same(&self, cell: &CellPaint, target: &Target) -> bool {
        self.rect == cell.rect && self.target == *target && self.intent == cell.intent
            && (self.intent.is_some() || self.action == cell.action)
    }
}

// Expand MSG.time to the nearest uptime tick, including wrap and small positive
// clock skew. Once even the oldest representable Down is safe, retire the guard.
fn ready(until: &mut Option<u64>, down: u32, now: u64) -> bool {
    let Some(deadline) = *until else { return true };
    if now < deadline {
        return false;
    }
    if now - deadline >= 1 << 31 {
        *until = None;
        return true;
    }
    let relative = down.wrapping_sub(now as u32) as i32;
    now.saturating_add_signed(i64::from(relative)) >= deadline
}

impl PanelPaint {
    /// Call only after a successful EndPaint and acceptance of this exact scene.
    pub(crate) fn presented_commands(&self, scene: &Chrome, clock: impl FnOnce() -> u64) {
        // Keep repeatable tools and page-step intents across temporary disablement;
        // Chrome::hit still refuses disabled cells. The browser withdraws Export
        // actions during loss, so acknowledgement starts a new guard for them.
        let cells = scene.cells.iter().filter(|c| c.action.is_some() || c.intent.is_some())
            .map(|c| (c, scene.targets.of(c)));
        let mut old = self.commands.borrow_mut();
        let chooser = scene.targets.chooser;
        let editing = matches!(scene.targets.form, Some(Target::Palette(_)))
            .then(|| scene.cells.first().is_some_and(|c| c.role == super::Role::Loss));
        let dirty = editing.is_some() && !scene.targets.clean_pen;
        if self.editor.get() == editing && self.dirty_pen.get() == dirty
            && self.chooser.get() == chooser && old.len() == cells.clone().count()
            && old.iter().zip(cells.clone()).all(|(p, (c, t))| p.same(c, &t)) { return; }
        let shown = clock();
        let deadline = shown + 200;
        if self.dirty_pen.replace(dirty) != dirty {
            // Keyboard equivalents have no command cell to carry Refused → Page.
            self.shortcut_until.replace(Some(deadline));
        }
        if self.editor.replace(editing) != editing {
            // Identical pixels can now have a different meaning. Protect all
            // controls (including repeatable pagers) and newly exposed paper.
            self.editor_until.replace(Some(deadline));
            self.editor_floor.set(Some(shown as u32));
        }
        // Paging normally repeats immediately, even when its destination changes.
        // Only a chooser boundary or change restarts the pager guard. Carry it
        // across any intervening list replies, including a change of pager.
        if self.chooser.replace(chooser) || chooser {
            self.pager_until.replace(Some(deadline));
        }
        *old = cells.map(|(c, target)| Command {
            until: old.iter().find(|p| p.same(c, &target)).map_or(Some(deadline), |p| p.until),
            rect: c.rect, target, action: c.action.clone(), intent: c.intent,
        }).collect();
    }

    pub(crate) fn command_hit(
        &self, scene: &Chrome, x: f64, y: f64, down_ms: Option<u32>, clock: impl FnOnce() -> u64,
    ) -> Option<usize> {
        let index = scene.hit(x, y)?;
        self.command_index(scene, index, down_ms, clock)
    }

    pub(crate) fn command_index(&self, scene: &Chrome, index: usize, down_ms: Option<u32>, clock: impl FnOnce() -> u64) -> Option<usize> {
        let cell = scene.cells.get(index)?;
        if let Some(down) = down_ms {
            let now = clock();
            if !self.editor_ready(down, now) { return None; }
            if self.editor.get().is_none() && matches!(cell.action, Some(Act::PanelPage(_) | Act::PagePart(_))) {
                let mut until = self.pager_until.borrow_mut();
                return (until.is_none() || ready(&mut until, down, now)).then_some(index);
            }
            let mut commands = self.commands.borrow_mut();
            let target = scene.targets.of(cell);
            let command = commands.iter_mut().find(|p| p.same(cell, &target))?;
            if command.until.is_some() && !ready(&mut command.until, down, now) { return None; }
        }
        Some(index)
    }

    pub(crate) fn shortcut_ready(&self, editing: bool, down: u32, now: u64) -> bool {
        self.editor.get().is_some() == editing && self.editor_ready(down, now)
            && ready(&mut self.shortcut_until.borrow_mut(), down, now)
    }

    pub(crate) fn take_editor_floor(&self) -> Option<u32> { self.editor_floor.take() }
    pub(crate) fn editor_ready(&self, down: u32, now: u64) -> bool {
        ready(&mut self.editor_until.borrow_mut(), down, now)
    }

    pub fn get(&self) -> Option<PaintTag> { self.tag.get() }
    pub fn permits(&self, probe: PaintProbe, tag: PaintTag, shown: Option<u64>) -> bool {
        !probe.damaged && probe.front == Some(tag) && self.get() == Some(tag) && shown == Some(tag.generation)
    }
    pub fn withdraw(&self) { self.tag.set(None); }
    pub fn clear(&self) { self.withdraw(); self.complete.set(false); }

    /// Compare the previous and incoming scenes. Missing either (including recovery)
    /// drops all evidence. Return None for whole-client damage, never reuse mere staging.
    pub fn set(&self, scenes: Option<(&Chrome, &Chrome)>) -> Option<Box2> {
        let Some((old, new)) = scenes else { self.clear(); return None; };
        // A changed target with identical artwork only needs a new canvas receipt.
        // presented_commands will still compare the new targets after that paint.
        if old.geometry != new.geometry || old.section_line != new.section_line
            || old.has_bitmap != new.has_bitmap || old.cells.len() != new.cells.len()
            || !old.cells.iter().zip(&new.cells).all(|(a, b)| a.same_picture(b)) { self.clear(); }
        self.navigation(new.geometry.canvas)
    }

    /// Navigation changes only the bitmap; it uses the very same scene.
    pub fn navigation(&self, canvas: Box2) -> Option<Box2> {
        self.withdraw();
        self.complete.get().then_some(canvas)
    }

    // A complex clip (e.g. panel damage plus a new canvas) proves no full copy.
    // Retry once per raster, never for a later repair of an already proved frame.
    pub fn request_retry(&self, tag: PaintTag) -> bool {
        self.get() != Some(tag) && self.retried.replace(Some(tag)) != Some(tag)
    }
    pub fn retry_pending(&self, tag: PaintTag) -> bool {
        self.get() != Some(tag) && self.retried.get() == Some(tag)
    }

    /// Only after successful drawing AND EndPaint. Repairing a damaged subset of the
    /// identical scene may preserve an existing proof, but cannot create one.
    pub fn painted(&self, damage: Damage, authoritative: Option<PaintTag>) -> Option<PaintTag> {
        if damage.whole_panel { self.complete.set(true); }
        if !damage.whole_canvas || !self.complete.get() { return None; }
        let tag = authoritative?;
        self.tag.set(Some(tag));
        Some(tag)
    }
}

#[derive(Default)]
pub(crate) struct Damage {
    pub panel: bool,
    pub canvas: bool,
    whole_panel: bool,
    whole_canvas: bool,
}

impl Damage {
    pub fn new(area: PaintRect, geometry: Geometry, covered: bool) -> Self {
        let c = geometry.canvas;
        let covers = |r: Box2| covered && area.left <= r.x && area.top <= r.y
            && area.right >= r.x + r.w && area.bottom >= r.y + r.h;
        Self {
            canvas: area.left < c.x+c.w && area.right > c.x && area.top < c.y+c.h && area.bottom > c.y,
            panel: area.top < c.y || area.bottom > c.y+c.h || area.left < c.x || area.right > c.x+c.w,
            // A bounding box can span both arms of the L without proving either
            // drawn. Require the simple clip proof for the complete client.
            whole_panel: covers(geometry.client()),
            whole_canvas: covers(c),
        }
    }
}

#[test]
fn guard_deadline_ages_out_and_handles_wrap_and_small_clock_skew() {
    let switch = u64::from(u32::MAX) - 100;
    let deadline = switch + 200;
    let mut until = Some(deadline);
    for (offset, allowed) in [(-1, false), (0, false), (199, false), (200, true), (201, true)] {
        let down = switch.saturating_add_signed(offset) as u32;
        assert_eq!(ready(&mut until, down, deadline + 300), allowed);
    }
    // Slightly future-stamped input is not a message from a previous wrap.
    assert!(!ready(&mut until, (deadline - 1) as u32, deadline - 3));
    assert!(!ready(&mut until, (deadline + 2) as u32, deadline - 1));
    assert!(ready(&mut until, (deadline + 2) as u32, deadline));
    let later = deadline + (1_u64 << 31) + 10;
    assert!(ready(&mut until, later as u32, later));
    assert_eq!(until, None);
    assert!(ready(&mut until, (switch + 1) as u32, switch + (1_u64 << 32) + 1));
}
