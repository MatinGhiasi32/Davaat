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
    pub ok: Option<crate::demo_lifecycle::OkTarget>,
    pub scope: Option<LibraryScope>,
    pub chooser: bool,
    pub heading_band: Option<crate::demo_bitmap::HeadingPatch>,
    pub heading_export: bool,
    pub study: Option<bool>,
    pub pdf_mode: super::ExportMode,
    pub clean_pen: bool,
    pub ink: Option<Rc<[Id]>>,
    pub page_list: Option<Box2>,
    pub page_thumb: Option<Box2>,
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
    Loss(Option<crate::demo_lifecycle::OkTarget>),
    Refused, // a draft blocks this outside action, even if its pixels never change
    Bound, // already explicit in Act/Intent, or no context needed
    Page(Option<LibraryScope>, Option<Rc<[Id]>>),
    Pdf(Option<LibraryScope>, super::ExportMode, bool),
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
        if c.menu_cell() { return Target::Page(self.scope, self.ink.clone()); }
        match (&c.action, c.intent) {
            (Some(Act::Acknowledge(_)), _) => Target::Loss(self.ok),
            (_, Some(Intent::PageStep(_))) => Target::Item(self.section),
            (_, Some(Intent::ListStep(_))) | (Some(Act::New | Act::Up), _) => Target::List(self.parent, self.trash),
            (_, Some(Intent::Recolour(..))) | (Some(Act::CopyInk | Act::CutInk | Act::DeleteInk | Act::DuplicateInk | Act::SelectAllInk), _) => {
                Target::Page(self.scope, self.ink.clone())
            }
            (Some(Act::Heading(_) | Act::TextBox | Act::Format(_)), _) => Target::Page(self.scope, None),
            (Some(Act::History(_) | Act::Jump(_) | Act::PageCuts | Act::Overview | Act::CloseOverview | Act::Sheet(..) | Act::TurnSheets(..)
                | Act::Picture(_)
                | Act::PasteInk | Act::OpenExport | Act::Paper | Act::PageSetup | Act::Study(_)
                | Act::Page(LibraryAction::NewPage | LibraryAction::NewSubpage { .. })), _) => Target::Page(self.scope, None),
            (Some(Act::ExportPdf(_) | Act::ExportCurrent(_) | Act::ExportTool(_) | Act::ExportRow(_) | Act::SavePicture { .. }), _) => Target::Pdf(self.scope, self.pdf_mode, self.heading_export),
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
    loss_stamp: Cell<Option<(PaintTag, crate::demo_lifecycle::OkTarget, u64)>>,
    loss_serial: Cell<u64>, // never reset by clear/withdraw
    retried: Cell<Option<PaintTag>>,
    // Last accepted paint only. No ink epochs or receipt IDs.
    commands: RefCell<Vec<Command>>,
    editor: Cell<Option<bool>>,
    editor_until: RefCell<Option<u64>>,
    dirty_pen: Cell<bool>,
    shortcut_until: RefCell<Option<u64>>,
    editor_floor: Cell<Option<u32>>,
    chooser: Cell<bool>,
    study: Cell<Option<bool>>,
    pager_until: RefCell<Option<u64>>,
    menu: Cell<Option<Box2>>,
    retired_menu: Cell<Option<(Box2, u32)>>,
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
        // The two floating panels are mutually exclusive. Both must consume
        // queued taps on the paper they expose when moved or dismissed.
        let menu = scene.format_bounds().or_else(|| scene.date_rect()).or_else(|| scene.menu_rect()).or_else(|| scene.tab_popup());
        let chooser = scene.targets.chooser;
        let editing = matches!(scene.targets.form, Some(Target::Palette(_)))
            .then(|| scene.cells.first().is_some_and(|c| c.role == super::Role::Loss));
        let dirty = editing.is_some() && !scene.targets.clean_pen;
        let next = self.get().zip(scene.targets.ok);
        let renew = self.loss_stamp.get().map(|(tag, ok, _)| (tag, ok)) != next;
        if !renew && self.menu.get() == menu && self.study.get() == scene.targets.study
            && self.editor.get() == editing && self.dirty_pen.get() == dirty
            && self.chooser.get() == chooser && old.len() == cells.clone().count()
            && old.iter().zip(cells.clone()).all(|(p, (c, t))| p.same(c, &t)) { return; }
        let shown = clock();
        if renew {
            self.loss_stamp.set(next.and_then(|(tag, ok)| {
                self.loss_serial.set(self.loss_serial.get().checked_add(1)?);
                Some((tag, ok, shown))
            }));
        }
        let deadline = shown.saturating_add(200);
        if let Some(old) = self.menu.replace(menu).filter(|r| Some(*r) != menu) {
            self.retired_menu.set(Some((old, deadline as u32)));
        }
        if self.dirty_pen.replace(dirty) != dirty {
            // Keyboard equivalents have no command cell to carry Refused → Page.
            self.shortcut_until.replace(Some(deadline));
        }
        let study_changed = self.study.replace(scene.targets.study) != scene.targets.study;
        if self.editor.replace(editing) != editing || study_changed {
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

    // A transfer may span many frame generations. An unchanged button keeps
    // its original deadline; a new guard must give the user time to tap again.
    pub(super) fn guard(&self, scene: &Chrome, cell: &CellPaint) -> Option<u64> {
        let target = scene.targets.of(cell);
        let commands = self.commands.borrow();
        let command = commands.iter().find(|p| p.same(cell, &target))?;
        Some(command.until.max(*self.editor_until.borrow()).unwrap_or_default())
    }

    // Stamp only the current scene's proposal. Never rebind a previously issued Down.
    pub(crate) fn published_ok(&self, scene: &Chrome, mut hit: crate::demo_lifecycle::PaintHit,
                               queued: u32, now: u64) -> Option<crate::demo_lifecycle::PaintHit> {
        let (target, 0) = hit.ok? else { return None };
        hit.ok = Some((target, self.loss_serial.get()));
        self.ok_ready(scene, hit, queued, now).then_some(hit)
    }

    pub(crate) fn ok_ready(&self, scene: &Chrome, hit: crate::demo_lifecycle::PaintHit,
                           queued: u32, now: u64) -> bool {
        let Some((tag, ok, shown)) = self.loss_stamp.get() else { return false };
        let Some(cell) = scene.cells.get(hit.index) else { return false };
        let Some(elapsed) = now.checked_sub(shown) else { return false };
        let age = u64::from((now as u32).wrapping_sub(queued));
        self.get() == Some(tag) && hit.tag == tag && hit.ok == Some((ok, self.loss_serial.get()))
            && scene.targets.ok == Some(ok) && hit.index == 0 && hit.lost != 0
            && cell.role == super::Role::Loss && cell.action == Some(Act::Acknowledge(hit.lost))
            && elapsed < (1u64 << 31) && age + 200 <= elapsed
            && self.commands.borrow().iter().any(|c| c.same(cell, &Target::Loss(Some(ok))))
    }

    /// Consume the whole panel (including gaps) before canvas admission. A queued
    /// second tap must not start a stroke where a colour or Delete just disappeared.
    pub(crate) fn menu_input(&self, x: f64, y: f64, captured_canvas: bool, time: u32) -> bool {
        if captured_canvas { return false; }
        if let Some((r, until)) = self.retired_menu.get() {
            if (time.wrapping_sub(until) as i32) >= 0 { self.retired_menu.set(None); }
            else if r.contains(x, y) { return true; }
        }
        self.menu.get().is_some_and(|r| r.contains(x, y))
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

    // After Done, keep consuming paper and shortcuts until the ordinary
    // controls actually reach the screen, even during a resize or retry.
    pub(crate) fn study_visible(&self) -> bool { self.study.get().is_some() }
    pub(crate) fn take_editor_floor(&self) -> Option<u32> { self.editor_floor.take() }
    pub(crate) fn editor_ready(&self, down: u32, now: u64) -> bool {
        ready(&mut self.editor_until.borrow_mut(), down, now)
    }

    pub fn get(&self) -> Option<PaintTag> { self.tag.get() }
    pub fn permits(&self, probe: PaintProbe, tag: PaintTag, shown: Option<u64>) -> bool {
        !probe.damaged && probe.front == Some(tag) && self.get() == Some(tag) && shown == Some(tag.generation)
    }
    pub fn withdraw(&self) { self.tag.set(None); self.loss_stamp.set(None); }
    pub fn clear(&self) { self.withdraw(); self.complete.set(false); }

    /// Compare the previous and incoming scenes. Missing either (including recovery)
    /// drops all evidence. Return None for whole-client damage, never reuse mere staging.
    pub fn set(&self, scenes: Option<(&Chrome, &Chrome)>) -> Option<Box2> {
        let Some((old, new)) = scenes else { self.clear(); return None; };
        // A changed target with identical artwork only needs a new canvas receipt.
        // presented_commands will still compare the new targets after that paint.
        if old.targets.heading_band != new.targets.heading_band || old.targets.ok != new.targets.ok || old.geometry != new.geometry || old.section_line != new.section_line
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

#[cfg(test)]
pub(crate) fn ok_fixture(life: &crate::demo_lifecycle::Life<impl crate::demo_adapter::DesktopPort>, tag: PaintTag)
    -> (super::browser::Browser, Chrome, PanelPaint, crate::demo_lifecycle::PaintHit)
{
    let b = super::browser::Browser::default();
    let g = Geometry::new(super::Metrics::new(96), 640, 400).unwrap();
    let mut scene = b.scene(g, Default::default(), Some(&super::PenPalette::default()),
        Default::default(), life.eraser, life.lasso, None, life.lost_strokes(), None);
    b.bind_loss(&mut scene, life);
    let pp = PanelPaint::default();
    assert_eq!(pp.painted(super::tests::repaint(g, None), Some(tag)), Some(tag));
    pp.presented_commands(&scene, || 100);
    let r = scene.cells[0].rect;
    let at = |t| pp.command_hit(&scene, (r.x+1).into(), (r.y+1).into(), Some(t), || 305);
    assert!(at(299).is_none());
    let raw = b.control_hit(&scene, at(300).unwrap(), tag).unwrap();
    let hit = pp.published_ok(&scene, raw, 300, 305).unwrap();
    assert!(pp.ok_ready(&scene, hit, 300, 305));
    (b, scene, pp, hit)
}

#[cfg(test)]
pub(crate) fn tap_ok(life: &mut crate::demo_lifecycle::Life<impl crate::demo_adapter::DesktopPort>, tag: PaintTag) {
    let (mut b, scene, pp, hit) = ok_fixture(life, tag);
    life.stage_touch_control(hit);
    let proved = life.finish_control(Some(tag)).unwrap();
    let probe = PaintProbe { front: Some(tag), ..Default::default() };
    assert!(b.finish_ok(life, &scene, &pp, probe, proved, 301, 305));
    assert!(!b.finish_ok(life, &scene, &pp, probe, proved, 301, 305));
}

#[test]
fn intact_repaint_keeps_press_but_same_tag_reissue_and_exhaustion_do_not() {
    let mut life = crate::pump_tests::closing_loss();
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 6 };
    life.show(tag.generation);
    let (b, scene, pp, first) = ok_fixture(&life, tag);
    assert!(!b.live_ok_version(&mut life)); // no production admission on version-less Fake
    let proposal = b.control_hit(&scene, 0, tag).unwrap();
    assert!(!life.ok_current(proposal));
    let publish = |at| {
        assert_eq!(pp.painted(super::tests::repaint(scene.geometry, None), Some(tag)), Some(tag));
        pp.presented_commands(&scene, || at);
    };
    publish(400);
    assert_eq!(pp.published_ok(&scene, proposal, 401, 405), Some(first));
    pp.withdraw();
    publish(500);
    let second = pp.published_ok(&scene, proposal, 700, 705).unwrap();
    assert_ne!(first, second);
    assert!(!pp.ok_ready(&scene, first, 700, 705));
    assert!(!pp.ok_ready(&scene, second, 700, 500 + (1u64 << 31)));
    pp.withdraw();
    pp.loss_serial.set(u64::MAX);
    publish(800);
    assert!(pp.published_ok(&scene, proposal, 1000, 1005).is_none());
}

#[test]
fn closing_loss_repaint_restarts_ok_guard_on_a_complete_copy_only() {
    for controls in [false, true] {
        let mut life = crate::pump_tests::closing_loss();
        life.show(life.desired().unwrap());
        let tag = PaintTag { generation: life.shown().unwrap(), raster: 41 };
        let b = super::browser::Browser::default();
        let g = Geometry::new(super::Metrics::new(96), 640, 400).unwrap();
        let palette = super::PenPalette::default();
        let mut s = b.scene(g, Default::default(), (!controls).then_some(&palette), Default::default(),
            life.eraser, life.lasso, None, 1, controls.then_some("Unavailable"));
        let pp = PanelPaint::default();
        assert!(b.control_hit(&s, 0, tag).is_none());
        b.bind_loss(&mut s, &life);
        let raw = b.control_hit(&s, 0, tag).unwrap();
        assert!(pp.painted(super::tests::repaint(g, Some(g.canvas)), Some(tag)).is_none());
        assert!(pp.published_ok(&s, raw, 500, 500).is_none());
        assert_eq!(pp.painted(super::tests::repaint(g, None), Some(tag)), Some(tag));
        pp.presented_commands(&s, || 500);
        let h = pp.published_ok(&s, raw, 700, 710).unwrap();
        assert!(!pp.ok_ready(&s, h, 699, 710));
        assert!(pp.ok_ready(&s, h, 700, 710));
        let newer = PaintTag { raster: 42, ..tag };
        pp.withdraw();
        assert_eq!(pp.painted(super::tests::repaint(g, None), Some(newer)), Some(newer));
        pp.presented_commands(&s, || 900);
        let next = pp.published_ok(&s, b.control_hit(&s, 0, newer).unwrap(), 1100, 1100).unwrap();
        assert!(!pp.ok_ready(&s, h, 1100, 1100));
        assert!(!pp.ok_ready(&s, next, 1099, 1100));
        assert!(pp.ok_ready(&s, next, 1100, 1100));
    }
}

#[test]
fn refused_copy_keeps_one_guarded_hit_and_no_shape_cue() {
    let b = super::browser::Browser::default();
    for (err, why) in [(crate::demo_bitmap::Error::WorkLimit, "Too much ink here."),
                       (crate::demo_bitmap::Error::Allocation, "Could not check it.")] {
        for n in [1u32, 3] {
            let life = crate::pump_tests::refused_lifts(n, err);
            assert_eq!(life.close(), crate::demo_lifecycle::Close::Open);
            for dpi in [96, 192] { for w in [320, 519, 520] { for strip in [false, true] {
                let m = super::Metrics::new(dpi);
                let g = Geometry::layout(m, m.px(w), m.px(400), strip).unwrap();
                let mut s = b.scene_with_shape(g, Default::default(), Some(&super::PenPalette::default()),
                    Default::default(), life.eraser, life.lasso, Some(crate::shape_tool::Shape::Line),
                    None, n as usize, None);
                let r = s.cells[0].rect;
                b.bind_loss(&mut s, &life);
                let count = if n == 1 { "1 stroke not saved" } else { "3 strokes not saved" };
                let expected = if w < 520 { count.to_string() } else { format!("{count}. {why} Tap OK.") };
                assert_eq!(s.cells[0].text, expected);
                assert!(s.cells[0].subtitle.is_none() && s.cells[0].rect == r);
                let bounds = assert_loss_drawing(&s, true, None);
                let mut blocked = super::browser::Browser::default();
                blocked.action_pending = true;
                blocked.bind_loss(&mut s, &life);
                let waiting = if w < 520 { count.to_string() } else { format!("{count}. {why}") };
                assert_eq!(s.cells[0].text, waiting);
                assert!(s.targets.ok.is_none());
                assert_eq!(assert_loss_drawing(&s, false, None), bounds);
                b.bind_loss(&mut s, &life);
                assert!(s.targets.ok.is_some());
                assert_eq!(s.cells[0].text, expected);
                assert_eq!(assert_loss_drawing(&s, true, None), bounds);
                assert_eq!(s.hit((r.x+1).into(), (r.y+1).into()), Some(0));
                assert!(s.cells.iter().skip(1).all(|c| c.action.is_none() || c.disabled(true)));
            }}}
        }
    }
}

// Probe the loss painter itself: captions alone would miss an empty rounded button.
#[cfg(test)]
pub(crate) fn assert_loss_drawing(scene: &Chrome, button: bool, mode: Option<&str>) -> Box2 {
    #[derive(Default)]
    struct Strip {
        labels: Vec<(Box2, String)>,
        fills: Vec<Box2>,
        patches: usize,
    }
    impl super::painter::Surface for Strip {
        fn fill(&mut self, r: Box2, _: super::painter::Rgb) -> Result<(), ()> {
            self.fills.push(r);
            Ok(())
        }
        fn patch(&mut self, _: Box2, _: &[u8]) -> Result<(), ()> {
            self.patches += 1;
            Ok(())
        }
        fn label(&mut self, r: Box2, text: &str, _: super::painter::Rgb, _: i32, _: i32,
                 _: super::painter::Align) -> Result<(), ()> {
            self.labels.push((r, text.into()));
            Ok(())
        }
    }
    let mut strip = Strip::default();
    let cell = &scene.cells[0];
    assert_eq!(cell.role, super::Role::Loss);
    super::page_paint::loss(&mut strip, &mut super::painter::Cache::default(), scene.geometry, cell).unwrap();
    assert_eq!(strip.labels.len(), 1 + usize::from(mode.is_some()) + usize::from(button));
    assert_eq!(strip.labels[0].1, cell.text);
    if let Some(active) = mode { assert_eq!(strip.labels[1].1, active); }
    assert_eq!(strip.fills.len(), 2 + usize::from(button)); // background, edge, optional button
    assert_eq!(strip.patches, 1 + 4 * usize::from(button)); // warning icon, optional corners
    if button {
        let (rect, label) = strip.labels.last().unwrap();
        assert_eq!(label, "OK");
        assert_eq!(*rect, strip.fills[2]);
        assert!(strip.labels[0].0.x + strip.labels[0].0.w <= rect.x);
    }
    strip.labels[0].0
}

#[test]
fn narrow_loss_badge_alone_invalidates_header_and_requires_a_full_copy() {
    let life = crate::pump_tests::closing_loss();
    let mut b = super::browser::Browser::default();
    b.action_pending = true;
    let g = Geometry::layout(super::Metrics::new(96), 320, 400, true).unwrap();
    let make = || b.scene(g, Default::default(), Some(&super::PenPalette::default()),
        Default::default(), life.eraser, life.lasso, None, 1, None);
    let old = make();
    let mut new = make();
    b.bind_loss(&mut new, &life);
    assert!(old.targets == new.targets && old.targets.ok.is_none());
    assert_eq!(old.cells[0].text, new.cells[0].text);
    assert_eq!(assert_loss_drawing(&old, true, None), assert_loss_drawing(&new, false, None));
    assert!(!old.cells[0].same_picture(&new.cells[0]));
    assert_eq!(old.repairs(&new, None, None), Some(vec![g.band]));
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 11 };
    let pp = PanelPaint::default();
    assert_eq!(pp.painted(super::tests::repaint(g, None), Some(tag)), Some(tag));
    assert!(pp.set(Some((&old, &new))).is_none());
    assert!(pp.painted(super::tests::repaint(g, Some(g.canvas)), Some(tag)).is_none());
}

#[test]
fn unconfirmed_save_suppresses_the_refusal_prompt_but_an_edit_hint_does_not() {
    let life = crate::pump_tests::refused_lifts(1, crate::demo_bitmap::Error::WorkLimit);
    let g = Geometry::layout(super::Metrics::new(96), 520, 400, true).unwrap();
    for uncertain in [None, Some(false), Some(true)] {
        let mut b = super::browser::Browser::default();
        b.status = super::Status::Warning("Page edit exceeds drawing limits; nothing changed");
        if let Some(query) = uncertain {
            if query { b.query_status = super::Status::Uncertain; } else { b.status = super::Status::Uncertain; }
        }
        let mut scene = b.scene(g, Default::default(), Some(&super::PenPalette::default()),
            Default::default(), life.eraser, life.lasso, None, 1, None);
        b.bind_loss(&mut scene, &life);
        assert_eq!(scene.targets.ok.is_some(), uncertain.is_none());
        assert_eq!(scene.cells[0].text, if uncertain.is_some() { "1 stroke not saved." }
            else { "1 stroke not saved. Too much ink here. Tap OK." });
        assert_loss_drawing(&scene, uncertain.is_none(), None);
    }
}
