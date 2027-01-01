//! Text is a temporary canvas mode. It never switches the active pen. A box has
//! an exact committed preimage; typing while an edit is being proved changes a
//! private successor, which can only be sent against that edit's actual receipt.
use super::{browser::Browser, Act, Box2, Chrome, Geometry, Role, Swatch};
use crate::demo_adapter::DesktopPort;
use crate::demo_lifecycle::{Device, History, Kind, Life, Scope};
use crate::demo_view::Viewport;
use nightink::demo_presets::PenPalette;
use nightink::image_asset::PlacedImage;
use nightink::model::{Item, Look, Rect};
use nightink::page_edit::text::{self, ChangeBox, Document, Editor, Layout, Style};
use std::{cell::RefCell, ops::Range, sync::Arc};

mod formatting;

type Point = (f32, f32);
type Color = [u8; 3];
const STEPS: [u8; 16] = [8, 9, 10, 11, 12, 14, 16, 18, 20, 24, 28, 32, 36, 48, 60, 72];

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Command {
    Fonts,
    Font(String),
    Smaller,
    Bigger,
    Size,
    Colors,
    Custom,
    Fine,
    Color(Color),
    Channel(usize, i8),
    Back,
    Turn(usize),
    Copy,
    Cut,
    Paste,
    Delete,
    Discard,
    Retry,
}
#[derive(Default, PartialEq)]
enum Menu {
    #[default]
    Main,
    Fonts,
    Size(String),
    Colors,
    Custom,
    Fine(Color),
}
#[derive(Clone, Copy, Debug)]
enum Mode {
    Place,
    Move,
    Left,
    Right,
    Mark,
    Word,
}
struct Drag {
    device: Device,
    start: Point,
    original: Rect,
    selection: (usize, usize, bool),
    mode: Mode,
}
#[derive(PartialEq)]
struct PreviewKey {
    rect: Rect,
    caret: Option<Point>,
    selection: Range<usize>,
    whole: bool,
    color: Color,
    size: u8,
    paper: Color,
    pt: f32,
    clip: Option<(f64, f64)>,
    px_per_pt: f64,
    prompt: bool,
}
struct Active {
    limits: Rect,
    e: Editor,
    rect: Rect,
    layout: Layout,
    preview: RefCell<Option<(PreviewKey, PlacedImage)>>,
    drawn_checkpoint: std::cell::Cell<Option<crate::demo_adapter::Visible>>,
    legacy_text: bool,
    before: Option<Arc<Item>>,
    anchor: Rect,
    dirty: bool,
    pending: bool,
    // Last submitted frame and box. This is display evidence only; a.before
    // is still replaced exclusively by a checked owner receipt.
    checkpoint: Option<(nightink::demo_bridge::FrameTag, Option<nightink::model::Id>)>,
    failed: bool,
}
// Move a whole box inward at an edge, never scale the text to make it fit.
// A side switch alone may leave a box outside the ordinary limits. Reopening
// or formatting that box must not move it to the other side of the page.
fn projected_rect(item: &Item, images: &[PlacedImage]) -> Rect {
    images.iter().find(|p| p.id == item.id && p.asset < 0).map_or(item.bounds, |p| p.rect)
}

fn fit_box(mut r: Rect, limits: Rect, before: Option<&Item>) -> Option<Rect> {
    let area = before.map_or(limits, |i| limits.union(&i.bounds));
    let (w, h) = (r.w(), r.h());
    if w > area.w() || h > area.h() { return None; }
    if r.x0 < area.x0 { r.x0 = area.x0; r.x1 = r.x0 + w; }
    if r.x1 > area.x1 { r.x1 = area.x1; r.x0 = r.x1 - w; }
    if r.y0 < area.y0 { r.y0 = area.y0; r.y1 = r.y0 + h; }
    if r.y1 > area.y1 { r.y1 = area.y1; r.y0 = r.y1 - h; }
    (area.contains(&r) && text::fits(r)).then_some(r)
}

impl Active {
    fn open(e: Editor, rect: Rect, before: Option<(Arc<Item>, bool)>, limits: Rect) -> Option<Self> {
        Self::checked(e, rect, before, limits).ok()
    }
    fn checked(e: Editor, mut rect: Rect, before: Option<(Arc<Item>, bool)>, limits: Rect) -> Result<Self, &'static str> {
        let legacy_text = before.as_ref().is_some_and(|(_, legacy)| *legacy);
        let before = before.map(|(item, _)| item);
        let (rect, layout) = if let Some(item) = before.as_deref() {
            // Exactly the page/print projection, including any saved overhang.
            text::measure_saved_for(item, legacy_text).ok_or(OPEN_FAILED)?
        } else {
            let layout = text::measure(&e.doc, rect.w()).ok_or(OPEN_FAILED)?;
            rect.y1 = rect.y0 + layout.height();
            // Check the measured box, not the tap. RTL boxes can reach back onto the page.
            if !limits.intersects(&rect) { return Err(OUTSIDE); }
            (fit_box(rect, limits, None).ok_or(OUTSIDE)?, layout)
        };
        Ok(Self {
            limits,
            e,
            rect,
            layout,
            preview: RefCell::default(),
            drawn_checkpoint: Default::default(),
            legacy_text,
            before,
            anchor: rect,
            dirty: false,
            pending: false,
            checkpoint: None,
            failed: false,
        })
    }
    fn change(&self) -> ChangeBox {
        ChangeBox {
            before: self.before.clone(),
            bounds: self.rect,
            doc: self.e.doc.clone(),
        }
    }
    fn invalidate_preview(&mut self) {
        self.preview.get_mut().take();
        // A shorter successor may be wholly above the viewport. It won't
        // produce another raster to clear the old front's proof for us.
        self.drawn_checkpoint.set(None);
    }
    fn edit(&mut self, mut e: Editor, changed: bool) -> bool {
        if changed {
            let mut r = self.rect;
            let mut layout = text::measure(&e.doc, r.w());
            // A large new face may need more than the chosen width for one glyph.
            if layout.is_none() && r.w() < 220. {
                if e.doc.right {
                    r.x0 = r.x1 - 220.;
                } else {
                    r.x1 = r.x0 + 220.;
                }
                layout = text::measure(&e.doc, r.w());
            }
            let Some(layout) = layout else { return false };
            r.y1 = r.y0 + layout.height();
            let Some(r) = fit_box(r, self.limits, self.before.as_deref()) else { return false };
            self.layout = layout;
            self.invalidate_preview();
            self.rect = r;
            self.dirty = true;
        }
        if e.doc.is_empty() {
            e.whole = false;
        }
        self.e = e;
        true
    }
    fn at(&self, p: Point) -> usize {
        self.layout.hit(p.0 - self.rect.x0, p.1 - self.rect.y0)
    }
    fn restore_drag(&mut self, original: Rect) {
        if original.w() != self.rect.w() {
            let saved = self.before.as_deref().filter(|item| Document::read(item).as_ref() == Some(&self.e.doc))
                .and_then(|item| text::measure_saved_for(item, self.legacy_text)).filter(|(r, _)| *r == original);
            let Some(layout) = saved.map(|(_, l)| l).or_else(|| text::measure(&self.e.doc, original.w())) else { return };
            self.layout = layout;
        }
        self.rect = original;
        self.anchor = original;
        self.invalidate_preview();
    }
    fn adjust(&mut self, d: &Drag, p: Point, pt: f32) {
        let (dx, dy) = (p.0 - d.start.0, p.1 - d.start.1);
        let mut r = d.original;
        match d.mode {
            Mode::Word => return,
            Mode::Mark => {
                self.layout
                    .place(&mut self.e, p.0 - self.rect.x0, p.1 - self.rect.y0, true);
                return;
            }
            Mode::Place if dx.abs() < 5. * pt => return,
            Mode::Place => {
                let w = dx.abs().clamp(54., text::MAX_WIDTH);
                if self.e.doc.right {
                    r.x0 = r.x1 - w;
                } else {
                    r.x1 = r.x0 + w;
                }
            }
            Mode::Left => r.x0 = (r.x0 + dx).clamp(r.x1 - text::MAX_WIDTH, r.x1 - 54.),
            Mode::Right => r.x1 = (r.x1 + dx).clamp(r.x0 + 54., r.x0 + text::MAX_WIDTH),
            Mode::Move => {
                r.x0 += dx;
                r.x1 += dx;
                r.y0 += dy;
                r.y1 += dy;
            }
        }
        if r == d.original { self.restore_drag(d.original); return; }
        let next = if matches!(d.mode, Mode::Move) {
            None // preserve the full projected height, not just the current glyph extent
        } else if r.w() != self.rect.w() {
            let Some(l) = text::measure(&self.e.doc, r.w()) else { return };
            r.y1 = r.y0 + l.height();
            Some(l)
        } else {
            r.y1 = r.y0 + self.layout.height();
            None
        };
        if let Some(r) = fit_box(r, self.limits, self.before.as_deref()) {
            if let Some(l) = next { self.layout = l; self.invalidate_preview(); }
            self.rect = r;
            self.anchor = r;
        }
    }
    fn mixed(&self) -> (bool, bool) {
        let mut styles = self.e.range().filter_map(|i| self.e.doc.style(i));
        let Some(first) = styles.next() else {
            return (false, false);
        };
        styles.fold((false, false), |(face, size), s| {
            (face || first.face != s.face, size || first.size != s.size)
        })
    }
}
// The owner HWND may receive nested callbacks while a terminal-save question
// is open. Do not retain native borrows; fence queued input through the return tick.
#[derive(Default, Clone, Copy)]
pub(crate) struct DiscardPrompt {
    pub(crate) open: bool,
    gate: crate::pdf_export::modal::Gate,
}
impl DiscardPrompt {
    pub(crate) fn begin(&mut self) -> bool {
        !std::mem::replace(&mut self.open, true)
    }
    pub(crate) fn finish(&mut self, tick: u64, yes: bool, destroyed: bool) -> bool {
        self.gate.enabled(false, tick);
        self.gate.enabled(true, tick);
        std::mem::take(&mut self.open) && yes && !destroyed
    }
    pub(crate) fn blocks(&self, queued: u32, now: u64) -> bool {
        self.open || self.gate.blocks(queued, now)
    }
}

#[derive(Default)]
pub(crate) struct State {
    scope: Option<Scope>,
    active: Option<Active>,
    drag: Option<Drag>,
    pub(crate) panel: super::format::State,
    preferred: Option<formatting::Defaults>,
    insertion_undo: Vec<(Option<formatting::Defaults>, Style)>,
    insertion_redo: Vec<(Option<formatting::Defaults>, Style)>,
    last: Option<Style>,
    recent: Vec<String>,
    fonts: Vec<String>,
    fonts_epoch: u64,
    menu: Menu,
    page: usize,
    pages: usize,
    last_tap: Option<(u32, Point)>,
    clip: Option<(u32, Document, Option<f32>)>,
    exit: bool,
    close: bool,
    blocked_exit: bool,
    history: Option<History>,
    reveal: bool,
    burst: Option<TypingBurst>,
    limit: bool,
    placement_refused: Option<bool>,
    immediate: bool,
    pane: Option<Box2>,
    expected: bool,
}
// Only retain the activation and deadline, never a hit or an old raster.
#[derive(Clone, Copy)]
pub(crate) struct BoxIntent { scope: Scope, until: u64 }
impl BoxIntent {
    pub(crate) fn new(scope: Scope, now: u64) -> Self {
        Self { scope, until: now.saturating_add(2000) }
    }
    pub(crate) fn ready(self, scope: Option<Scope>, now: u64, heading: &super::heading::State,
                        finishing: bool) -> Result<bool, &'static str> {
        if scope != Some(self.scope) || now >= self.until || heading.active() && !finishing {
            return Err(OPEN_FAILED);
        }
        Ok(!heading.active())
    }
}

impl super::heading::State {
    // The local visit is not in owner custody. A terminal save can never
    // produce the presented readback required by settled(true). Neither a
    // refusal nor an implicit cancellation is truthful in this case.
    pub(crate) fn confirm_unavailable(&mut self, failed: bool, close: &mut bool,
                                      confirm: impl FnOnce() -> bool) -> bool {
        if !failed || !self.active() || !std::mem::take(close) || !confirm() { return false; }
        *self = Self::default();
        true
    }
}

impl Browser {
    // Done is resolved *after* pump_after. Offer once before this turn's
    // repaint; Full uses the same maintenance/repaint interlock as a staged
    // outside-pen command. Never authorize a retry from a new presentation.
    pub(crate) fn submit_date(&mut self, life: &mut Life<impl DesktopPort>,
                              before: Option<nightink::model::PageMinute>, after: Option<nightink::model::PageMinute>) -> bool {
        if !life.history(History::SetPageDate { before, after }) { return false; }
        life.drive();
        self.pen_redraw |= life.pending().is_some_and(|p| p.hold == crate::demo_lifecycle::Hold::Retryable);
        true
    }

    // Ctrl+V can start a rich box without passing through stage_command. A
    // restore may activate a different page on its last owner transaction,
    // even if there is a settled frame between the individual writes.
    pub(crate) fn can_open_text(&self) -> bool {
        !self.action_pending && !self.transferring() && self.form.is_none()
    }
    pub(crate) fn prepare_text(&mut self) {
        self.close_chooser();
        self.close_shelf();
        self.status = super::Status::default();
    }
}
// A quick run of keys is one private draft update stream. Don't invalidate
// the exact painted basis for every WM_CHAR before painting the letter.
// Force a checkpoint even during continuous typing; clean handoffs flush now.
#[derive(Clone, Copy)]
struct TypingBurst { first: u64, last: u64 }
impl TypingBurst {
    fn add(prior: Option<Self>, now: u64) -> Self {
        Self { first: prior.map_or(now, |b| b.first), last: now }
    }
    fn ready(self, now: u64) -> bool {
        now.saturating_sub(self.last) >= 160 || now.saturating_sub(self.first) >= 600
    }
}

impl State {
    #[cfg(all(windows, feature = "nightink_demo"))]
    pub(crate) fn has_drag(&self) -> bool { self.drag.is_some() }
    pub(crate) fn can_navigate(&self) -> bool {
        self.drag.is_none()
    }
    pub(crate) fn pen_id(&self) -> Option<u32> {
        match self.drag.as_ref()?.device {
            Device::Pen { id, .. } => Some(id),
            Device::Mouse => None,
        }
    }
    pub(crate) fn cancel_pen(&mut self, id: u32) -> bool {
        if self.pen_id() != Some(id) {
            return false;
        }
        self.cancel_drag();
        true
    }
    pub(crate) fn ruler_usable(&self, study: bool) -> bool {
        !study && !self.enabled()
    }
    pub(crate) fn needs_strip(&self, m: super::Metrics, width: i32) -> bool {
        // 276 DIP menu and two 6 DIP side margins, even with the lists shown.
        self.enabled() && width - m.px(super::PANEL_W) < m.px(288)
    }
    pub(crate) fn reserve_canvas(&self, browser: &mut Browser, m: super::Metrics, width: i32) {
        if self.needs_strip(m, width) && !browser.shelf.tools {
            browser.strip = true; // temporary, do not overwrite prefer_strip
        }
    }
    // A final Bring Back write can activate another page. Recheck at
    // submission, even when the progress frame predates this turn's tap.
    pub(crate) fn permits_restore(&self, heading: &super::heading::State) -> bool {
        !self.enabled() && !heading.active()
    }
    pub(crate) fn close_needs_frame(&self, refused: bool, failed: bool) -> bool {
        self.blocked_exit && self.close && self.unsaved() && refused && !failed
    }
    #[cfg(test)]
    pub(crate) fn sharp_overlay(&self, bitmap: &mut crate::demo_bitmap::Renderer, view: Viewport) {
        let pt = (bitmap.px_per_dip / view.scale()) as f32;
        self.overlay(&mut bitmap.images, bitmap.paper.paper, pt);
    }
    pub(crate) fn visible_overlay(&self, bitmap: &mut crate::demo_bitmap::Renderer, view: Viewport, height: u32) {
        let pt = (bitmap.px_per_dip / view.scale()) as f32;
        let lo = view.scroll_y_pt();
        let hi = lo + f64::from(height) / view.scale();
        self.overlay_in(&mut bitmap.images, bitmap.paper.paper, pt, Some((lo, hi)), view.scale());
    }
    pub(crate) fn saving(&self) -> bool { self.active.as_ref().is_some_and(|a| a.pending) }
    pub(crate) fn has_checkpoint(&self) -> bool { self.active.as_ref().is_some_and(|a| a.checkpoint.is_some()) }

    // Sending an edit revokes authority but leaves the immutable frame itself
    // in the bridge. Only that very frame, on the same activation and view,
    // can back typing while the write or its replacement snapshot is pending.
    pub(crate) fn checkpoint_preview<R>(&self, port: &impl DesktopPort, q: crate::demo_adapter::Visible,
        bitmap: &mut crate::demo_bitmap::Renderer,
        draw: impl FnOnce(&mut crate::demo_bitmap::Renderer, &[&crate::ink::Stroke]) -> R) -> Option<R> {
        let a = self.active.as_ref()?;
        let (tag, old_box) = a.checkpoint?;
        let frame = port.scroll_frame()?;
        if port.failed() || self.scope != Some(q.scope) || port.scope() != self.scope || frame.tag != tag
            || tag.spec.viewport != q.viewport || tag.spec.width != q.width || tag.spec.height != q.height {
            return None;
        }
        bitmap.paper = frame.paper;
        frame.images.clone_into(&mut bitmap.images);
        // A successful deletion can already have cleared a.before while
        // the old box remains in the previous frame until the next view.
        if let Some(id) = old_box { bitmap.images.retain(|i| i.id != id); }
        self.visible_overlay(bitmap, q.viewport, q.height);
        // A poll still requests an exact snapshot, but should not composite
        // the same private pixels again. A new overlay clears this marker.
        if a.drawn_checkpoint.get() == Some(q) { return None; }
        crate::bridge_port::with_strokes(frame, |ink| {
            a.drawn_checkpoint.set(Some(q));
            draw(bitmap, ink)
        })
    }
    pub(crate) fn sharp_menu(&mut self, out: &mut Chrome, v: Viewport, pens: &PenPalette) {
        out.hide_selection_menu();
        self.controls(out, v, pens);
    }
    pub(crate) fn enabled(&self) -> bool {
        self.scope.is_some()
    }
    pub(crate) fn owns(&self, d: Device) -> bool {
        self.drag.as_ref().is_some_and(|x| x.device == d)
    }
    pub(crate) fn editing(&self) -> bool {
        self.active.is_some()
    }
    pub(crate) fn start(&mut self, scope: Scope) {
        self.end_insertion();
        self.scope = Some(scope);
        self.burst = None;
        self.immediate = false;
        self.exit = false;
        self.last_tap = None;
        self.limit = false;
        self.set_menu(Menu::Main);
    }
    fn set_menu(&mut self, m: Menu) {
        self.menu = m;
        self.page = 0;
        self.pages = 1;
    }
    pub(crate) fn unsaved(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| a.pending || a.dirty || a.failed)
    }
    pub(crate) fn finish(&mut self) {
        self.end_insertion();
        self.cancel_drag();
        self.exit = true;
    }
    // Owner custody does not contain this editor or its private successor.
    // Never queue a handoff: the person must request it again after resolution.
    pub(crate) fn request_handoff(&mut self, life: &mut Life<impl DesktopPort>) -> bool {
        if !self.unsaved() {
            return life.request_handoff();
        }
        self.pause_save();
        self.blocked_exit = true;
        false
    }
    fn pause_save(&mut self) {
        self.cancel_drag();
        self.set_menu(Menu::Main);
        self.close = false;
        self.exit = false;
        self.history = None;
        if let Some(a) = &mut self.active {
            a.failed = true;
        }
    }
    pub(crate) fn warning(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.failed)
    }
    pub(crate) fn guard_close(&mut self, close: bool) -> bool {
        if close && self.unsaved() {
            self.finish();
            self.close = true;
            self.blocked_exit = true;
            false
        } else {
            close
        }
    }
    // A terminal owner can retire all page receipts, including the floating
    // buttons, without ever returning a text reply. This decision discards
    // only the local draft, never the owner's possibly adopted transaction.
    pub(crate) fn needs_prompt(&self, failed: bool) -> bool {
        (self.blocked_exit || self.close) && failed && self.unsaved()
    }
    pub(crate) fn confirm_unavailable(&mut self, failed: bool, confirm: impl FnOnce() -> bool) -> bool {
        let prompt = self.needs_prompt(failed);
        self.blocked_exit = false;
        if !prompt {
            return false;
        }
        self.pause_save();
        if confirm() {
            self.discard();
        }
        true
    }
    fn discard(&mut self) {
        self.active = None;
        self.finish();
    }
    pub(crate) fn take_close(&mut self) -> bool {
        !self.enabled() && std::mem::take(&mut self.close)
    }
    pub(crate) fn cancel_drag(&mut self) {
        if let (Some(d), Some(a)) = (self.drag.take(), self.active.as_mut()) {
            self.last_tap = None;
            let (anchor, caret, whole) = d.selection;
            a.e.mark(anchor, false);
            a.e.mark(caret, true);
            a.e.whole = whole;
            a.restore_drag(d.original);
        }
    }
    #[cfg(test)]
    pub(crate) fn drive(&mut self, life: &mut Life<impl DesktopPort>, g: Option<Geometry>) -> bool {
        self.drive_at(life, g, u64::MAX)
    }
    pub(crate) fn drive_at(&mut self, life: &mut Life<impl DesktopPort>, g: Option<Geometry>, now: u64) -> bool {
        if let Some(refused) = self.placement_refused.take() { life.placement_notice(refused); }
        if !self.enabled() {
            return false;
        }
        if self.scope != life.scope() {
            // Only a proved library action can change the activation. Such
            // commands require a finished text session, and both entry paths
            // exclude active transfers. Never replay on a different page.
            self.active = None;
            self.drag = None;
            self.scope = None;
            self.history = None;
            return true;
        }
        let mut redraw = false;
        if let Some(a) = &mut self.active {
            if let Some(reply) = life.text_reply.take() {
                a.pending = false;
                redraw = true;
                match reply {
                    Ok(item) => {
                        a.before = item;
                        // A blocked handoff may have paused the next burst while
                        // this one was writing. Never resubmit the proved edit.
                        if !a.dirty {
                            a.failed = false;
                        }
                    }
                    Err(_) => {
                        a.checkpoint = None;
                        a.drawn_checkpoint.set(None);
                        self.pause_save();
                        return true;
                    }
                }
            }
            if self.drag.is_some() {
                return redraw;
            }
            let due = self.exit || self.burst.is_none_or(|b| b.ready(now));
            if due && !a.failed && a.dirty && !a.pending && life.idle_for_library() && life.submit_text(a.change()) {
                self.burst = None;
                a.pending = true;
                a.checkpoint = life.transport().scroll_frame().map(|f| (f.tag, a.before.as_ref().map(|i| i.id)));
                a.drawn_checkpoint.set(None);
                a.dirty = false;
                redraw = true;
            }
            if a.pending || a.dirty && !a.failed && due {
                return redraw;
            }
            if self.reveal && !self.exit && life.idle_for_library() {
                self.reveal = false;
                if let (Some(g), Some((x, y))) = (g, a.layout.cursor(&a.e)) {
                    let v = life.viewport();
                    let y = a.layout.cursor_line(&a.e).map_or(y, |(_, end)| end);
                    if let Ok((x, y)) = v.to_view(a.rect.x0 + x, a.rect.y0 + y) {
                        let margin = f64::from(g.metrics.px(24));
                        let dx = x - x.clamp(margin, (f64::from(g.canvas.w) - margin).max(margin));
                        let safe = available_height(g, self.pane, self.expected);
                        let dy = y - y.clamp(margin, f64::from(safe).max(margin));
                        if dx != 0. || dy != 0. {
                            let area = a.limits.union(&a.rect);
                            let scroll = |value: f64, lo: f32, hi: f32, pixels: i32| {
                                value.clamp(lo.into(), (f64::from(hi) - f64::from(pixels) / v.scale()).max(lo.into()))
                            };
                            if let Ok(next) = Viewport::with_offset(
                                v.scale(),
                                scroll(v.scroll_x_pt() + dx / v.scale(), area.x0, area.x1, g.canvas.w),
                                scroll(v.scroll_y_pt() + dy / v.scale(), area.y0, area.y1, safe),
                            ) {
                                if next != v && life.set_viewport(next) {
                                    redraw = true;
                                }
                            }
                        }
                    }
                }
            }
            if a.failed {
                return redraw;
            }
        }
        if self.exit {
            if let Some(h) = self.history {
                if !life.idle_for_library() || !life.history(h) {
                    return redraw;
                }
            }
            self.history = None;
            self.scope = None;
            self.active = None;
            self.exit = false;
            self.reveal = false;
            return true;
        }
        redraw
    }
    #[cfg(test)]
    pub(crate) fn pointer(
        &mut self,
        device: Device,
        kind: Kind,
        p: Option<Point>,
        time: u32,
        pt: f32,
        paper: Look,
        overhang: (f64, f64),
        items: &[Arc<Item>],
    ) {
        self.pointer_in(device, kind, p, time, pt, paper, overhang, items, &[], false);
    }
    pub(crate) fn pointer_in(
        &mut self,
        device: Device,
        kind: Kind,
        p: Option<Point>,
        time: u32,
        pt: f32,
        paper: Look,
        overhang: (f64, f64),
        items: &[Arc<Item>],
        images: &[PlacedImage],
        legacy_text: bool,
    ) {
        if self.exit || !self.enabled() {
            return;
        }
        if kind != Kind::Down {
            if !self.owns(device) {
                return;
            }
            let Some(p) = p else {
                self.cancel_drag();
                return;
            };
            if let (Some(d), Some(a)) = (&self.drag, &mut self.active) {
                a.adjust(d, p, pt);
                if kind == Kind::Up && a.rect != d.original && !a.e.doc.is_empty() {
                    a.dirty = true;
                }
            }
            if kind == Kind::Up {
                self.drag = None;
                self.reveal = self.active.as_ref().is_some_and(|a| !a.e.whole);
            }
            return;
        }
        let Some(p) = p else { return };
        if self.drag.is_some() {
            return;
        }
        self.end_insertion();
        self.set_menu(Menu::Main);
        let mut new = false;
        if self.active.is_none() {
            let limits = paper.start.item_bounds(overhang);
            if let Some(item) = items
                .iter()
                .filter(|i| projected_rect(i, images).has(p.0, p.1))
                .max_by_key(|i| (i.z, i.id))
            {
                let Some(doc) = Document::read(item) else {
                    return;
                };
                self.active = Active::open(Editor::open(doc), item.bounds, Some((item.clone(), legacy_text)), limits);
            } else {
                let mut e = Editor::default();
                e.doc.right = paper.start.right();
                e.next = self.initial_style(paper.paper);
                let x = if e.doc.right { p.0 - 240. } else { p.0 };
                self.active = Active::open(e, Rect::new((x, p.1), (x + 240., p.1 + 32.)), None, limits);
                new = true;
            }
            self.placement_refused = Some(self.active.is_none());
        }
        let Some(a) = &mut self.active else { return };
        if a.failed {
            return;
        }
        let r = a.rect;
        // Keep 44 DIP hit targets. While typing give the first and last
        // letters priority, moving the excess target area outside the box.
        let inset = if a.e.whole { 22. } else { 5. };
        let edge = |x: f32| ((inset - 44.) * pt..=inset * pt).contains(&x);
        let range = a.e.range();
        let anchor = if a.e.caret == range.start { range.end } else { range.start };
        let selection = (anchor, a.e.caret, a.e.whole);
        let mode = if new {
            Mode::Place
        } else if p.0 >= r.x0 && p.0 <= r.x1 && p.1 < r.y0 && p.1 >= r.y0 - 44. * pt {
            a.e.whole = true;
            Mode::Move
        } else if (p.1 - r.center().1).abs() <= 22. * pt && (edge(p.0 - r.x0) || edge(r.x1 - p.0)) {
            a.e.whole = true;
            if p.0 < r.center().0 {
                Mode::Left
            } else {
                Mode::Right
            }
        } else if r.has(p.0, p.1) {
            let pos = a.at(p);
            let twice = self
                .last_tap
                .take()
                .is_some_and(|(t, q)| time.wrapping_sub(t) < 400 && (p.0 - q.0).hypot(p.1 - q.1) < 6. * pt);
            if twice {
                a.e.select_word(pos);
                Mode::Word
            } else {
                a.layout.place(&mut a.e, p.0 - r.x0, p.1 - r.y0, false);
                self.last_tap = Some((time, p));
                Mode::Mark
            }
        } else {
            self.finish();
            return;
        };
        self.drag = Some(Drag {
            device,
            start: p,
            original: r,
            selection,
            mode,
        });
    }
    fn edit(&mut self, action: impl FnOnce(&mut Editor) -> bool) -> (bool, bool) {
        if self.drag.is_some() || self.exit { return (false, false); }
        let Some(a) = &mut self.active else { return (false, false) };
        // Printable input after a refusal still belongs to this private draft.
        // drive() cannot submit it until the person explicitly chooses Retry.
        let mut e = a.e.clone();
        let acted = action(&mut e);
        let changed = acted && e.doc != a.e.doc;
        let selection_changed = (e.caret, e.range(), e.whole, &e.next) != (a.e.caret, a.e.range(), a.e.whole, &a.e.next);
        let was_limited = self.limit;
        self.limit = !acted || !a.edit(e, changed);
        let document_changed = changed && !self.limit;
        if !self.limit && (changed || selection_changed) {
            self.last = Some(a.e.next.clone());
            self.reveal = !a.e.whole;
        }
        if document_changed { self.burst = None; self.end_insertion(); }
        (document_changed, was_limited != self.limit || !self.limit && (changed || selection_changed))
    }
    fn format(&mut self, f: impl Fn(&mut Style)) {
        self.edit(|e| {
            e.format(f);
            true
        });
        self.set_menu(Menu::Main);
    }
    fn copy(&mut self, seq: u32, cut: bool) {
        if let Some(doc) = self.active.as_ref().and_then(|a| a.e.copy()) {
            let width = self.active.as_ref().and_then(|a| a.e.whole.then_some(a.rect.w()));
            self.clip = Some((seq, doc, width));
            if cut {
                self.edit(|e| {
                    e.delete(false);
                    true
                });
            }
        }
    }
    pub(crate) fn local(&self, seq: u32) -> bool {
        self.clip.as_ref().is_some_and(|(s, ..)| *s == seq)
    }
    pub(crate) fn forget_clip(&mut self) {
        self.clip = None;
    }
    pub(crate) fn paste_box(&mut self, scope: Scope, seq: u32, at: Point, right: bool, limits: Rect) -> bool {
        if self.drag.is_some() || self.unsaved() {
            return false;
        }
        let Some((_, doc, width)) = self.clip.as_ref().filter(|(s, ..)| *s == seq) else {
            return false;
        };
        let w = width.unwrap_or(240.);
        let left = if right { at.0 - w } else { at.0 };
        let r = Rect::new((left, at.1), (left + w, at.1 + 32.));
        let Some(mut a) = Active::open(Editor::open(doc.clone()), r, None, limits) else {
            self.placement_refused = Some(true);
            return false;
        };
        self.placement_refused = Some(false);
        a.dirty = true;
        self.start(scope);
        self.active = Some(a);
        true
    }
    pub(crate) fn accepts_paste(&self) -> bool {
        self.editing() && self.drag.is_none() && self.menu == Menu::Main && !self.warning() && !self.exit
    }
    pub(crate) fn paste(&mut self, seq: u32, external: Option<&str>) {
        if !self.accepts_paste() {
            return;
        }
        if let Some((_, doc, width)) = self.clip.clone().filter(|(s, ..)| *s == seq) {
            if let (Some(scope), Some(a)) = (self.scope, &self.active) {
                if a.e.whole && width.is_some() {
                    let dx = if a.e.doc.right && a.rect.x0 - 18. >= a.limits.x0 || a.rect.x1 + 18. > a.limits.x1 { -18. } else { 18. };
                    let dy = if a.rect.y1 + 18. > a.limits.y1 { -18. } else { 18. };
                    self.paste_box(scope, seq, (a.rect.x0 + dx, a.rect.y0 + dy), false, a.limits);
                    return;
                }
            }
            self.edit(|e| e.paste(&doc));
        } else if let Some(s) = external {
            self.edit(|e| e.paste_plain(s));
        }
    }
    pub(crate) fn command(&mut self, c: Command, seq: u32) {
        let Some(a) = &self.active else { return };
        let recovery = matches!(c, Command::Discard | Command::Retry);
        // A queued action must still belong to the currently visible menu.
        if a.failed != recovery || (recovery && a.pending) {
            return;
        }
        let style = a.e.next.clone();
        match c {
            Command::Copy => self.copy(seq, false),
            Command::Cut => self.copy(seq, true),
            Command::Delete => {
                self.edit(|e| { e.delete(false); true });
            }
            Command::Paste => self.paste(seq, None),
            Command::Fonts => {
                self.read_fonts(&style.face);
                self.set_menu(Menu::Fonts);
            }
            Command::Font(face) => {
                self.recent.retain(|f| *f != face);
                self.recent.insert(0, face.clone());
                self.recent.truncate(3);
                self.format(|s| s.face = face.as_str().into());
            }
            Command::Smaller | Command::Bigger => {
                let n = if c == Command::Smaller {
                    STEPS.iter().rev().copied().find(|&n| n < style.size)
                } else {
                    STEPS.iter().copied().find(|&n| n > style.size)
                };
                if let Some(n) = n {
                    self.format(|s| s.size = n);
                }
            }
            Command::Size => {
                if matches!(self.menu, Menu::Size(_)) {
                    self.input_unit(13, None);
                } else {
                    self.set_menu(Menu::Size(String::new()));
                }
            }
            Command::Colors => self.set_menu(Menu::Colors),
            Command::Custom => self.set_menu(Menu::Custom),
            Command::Fine => self.set_menu(Menu::Fine(style.color)),
            Command::Color(color) => self.format(|s| s.color = color),
            Command::Channel(k, step) => {
                if let Menu::Fine(rgb) = &mut self.menu {
                    rgb[k] = rgb[k].saturating_add_signed(step);
                }
            }
            Command::Back => self.set_menu(Menu::Main),
            Command::Turn(page) => self.page = page,
            Command::Discard => self.discard(),
            Command::Retry => {
                if let Some(a) = &mut self.active {
                    a.failed = false;
                    a.dirty = true;
                }
            }
        }
    }
    fn read_fonts(&mut self, selected: &str) {
        self.fonts_epoch = text::font_epoch();
        self.fonts.clear();
        let mut seen = std::collections::HashSet::new();
        for face in std::iter::once(selected.to_owned()).chain(self.recent.iter().cloned()).chain(text::installed_fonts()) {
            if seen.insert(face.to_lowercase()) { self.fonts.push(face); }
        }
    }
    #[cfg(all(windows, feature = "nightink_demo"))]
    pub(crate) fn font_environment_changed(&mut self) {
        let Some(a) = &mut self.active else { return };
        if !a.pending && !a.dirty && self.drag.is_none() {
            if let Some(item) = a.before.as_deref() {
                let Some((r, layout)) = text::measure_saved_for(item, a.legacy_text) else { return };
                a.rect = r;
                a.anchor = r;
                a.layout = layout;
                a.invalidate_preview();
                self.reveal = true;
                return;
            }
        }
        let Some(next) = text::measure(&a.e.doc, a.rect.w()) else { return };
        let mut r = a.rect;
        if !a.e.doc.is_empty() { r.y1 = r.y0 + next.height(); }
        let Some(r) = fit_box(r, a.limits, a.before.as_deref()) else { return };
        a.layout = next;
        a.rect = r;
        a.invalidate_preview();
        self.reveal = true;
    }
    pub(crate) fn wheel(&mut self, delta: i16) -> bool {
        if self.menu != Menu::Fonts {
            return false;
        }
        self.page = if delta > 0 {
            self.page.saturating_sub(1)
        } else {
            (self.page + 1).min(self.pages.saturating_sub(1))
        };
        true
    }
    #[cfg(test)]
    pub(crate) fn unit(&mut self, unit: u16) { self.input_unit(unit, None); }

    pub(crate) fn unit_at(&mut self, unit: u16, now: u64) -> bool { self.input_unit(unit, Some(now)) }

    fn input_unit(&mut self, unit: u16, now: Option<u64>) -> bool {
        if let Menu::Size(s) = &mut self.menu {
            match unit {
                48..=57 if s.len() < 2 => { s.push(unit as u8 as char); return true; }
                13 => {
                    if let Ok(n @ 6..=96) = s.parse::<u8>() {
                        self.format(|x| x.size = n);
                        return true;
                    }
                }
                _ => {}
            }
        } else if self.menu == Menu::Main {
            let prior = self.burst;
            let (changed, redraw) = self.edit(|e| e.type_unit(unit));
            if changed { self.burst = now.map(|time| TypingBurst::add(prior, time)); }
            return redraw;
        }
        false
    }
    pub(crate) fn key(&mut self, key: usize, ctrl: bool, shift: bool, seq: u32) -> bool {
        if key == 27 {
            if self.menu != Menu::Main {
                self.set_menu(Menu::Main);
            } else {
                self.finish();
            }
            return true;
        }
        if self.warning() {
            // Let printable characters reach WM_CHAR. Do not execute a hidden
            // document command while only Retry and Discard are visible.
            self.reveal |= matches!(key, 37..=40);
            return ctrl || matches!(key, 8 | 37..=40 | 46);
        }
        if self.menu != Menu::Main {
            // Submenus own the keyboard, including history and clipboard keys.
            // Only the size field translates digits and Enter into WM_CHAR.
            if let Menu::Size(s) = &mut self.menu {
                if matches!(key, 8 | 46) {
                    s.pop();
                }
                return ctrl || !matches!(key, 13 | 48..=57 | 96..=105);
            }
            return true;
        }
        if ctrl && matches!(key, 89 | 90) {
            self.history = Some(if key == 90 && !shift {
                History::Undo
            } else {
                History::Redo
            });
            self.finish();
            return true;
        }
        if self.active.is_none() {
            return false;
        }
        if matches!(key, 35..=40) || ctrl && key == 65 { self.end_insertion(); }
        if ctrl {
            match key {
                65 => {
                    if let Some(a) = &mut self.active {
                        a.e.whole = true;
                    }
                }
                67 => self.copy(seq, false),
                88 => self.copy(seq, true),
                86 => self.paste(seq, None),
                _ => return false,
            }
        } else if matches!(key, 8 | 46) {
            self.edit(|e| {
                e.delete(key == 8);
                true
            });
        } else if (37..=40).contains(&key) {
            if let Some(a) = &mut self.active {
                let (dx, dy) = match key {
                    37 => (-1, 0),
                    38 => (0, -1),
                    39 => (1, 0),
                    _ => (0, 1),
                };
                a.layout.arrow(&mut a.e, dx, dy, shift);
                self.reveal = true;
            }
        } else {
            return false;
        }
        true
    }
    #[cfg(test)]
    pub(crate) fn overlay(&self, images: &mut Vec<PlacedImage>, paper: Color, pt: f32) {
        self.overlay_in(images, paper, pt, None, 2.);
    }
    fn overlay_in(&self, images: &mut Vec<PlacedImage>, paper: Color, pt: f32, clip: Option<(f64, f64)>, px_per_pt: f64) {
        let Some(a) = &self.active else { return };
        let mut cache = a.preview.borrow_mut();
        let prompt = self.prompt();
        // An off-screen local move must not paint the old saved box in its place.
        if clip.is_some_and(|(lo, hi)| f64::from(a.rect.y1) <= lo || f64::from(a.rect.y0 - MOVE_STRIP_DIP * pt) >= hi) {
            if let Some(before) = &a.before { images.retain(|x| x.id != before.id); }
            return;
        }
        let key = PreviewKey { rect: a.rect, caret: a.layout.cursor(&a.e), selection: a.e.range(),
            whole: a.e.whole, color: a.e.next.color, size: a.e.next.size, paper, pt, clip, px_per_pt, prompt };
        if cache.as_ref().is_none_or(|(old, _)| old != &key) {
            // Prompt and draft are derived projections, not owner items.
            let prompt = prompt.then(|| {
                let mut e = a.e.clone();
                e.next.size = 12;
                e.next.color = if super::shapes::luminance(paper) > 0.4 { [108, 104, 100] } else { [184, 178, 171] };
                e.paste_plain("Type here");
                e.mark(0, false);
                e.next = a.e.next.clone();
                text::measure(&e.doc, a.rect.w())?.visible_preview_at(&e, a.rect, paper, pt, clip, px_per_pt)
            }).flatten();
            let picture = prompt.or_else(|| a.layout.visible_preview_at(&a.e, a.rect, paper, pt, clip, px_per_pt));
            let Some((rect, picture)) = picture else { return };
            a.drawn_checkpoint.set(None);
            *cache = Some((key, PlacedImage { id: 0, asset: 0, z: i64::MAX, rect, picture }));
        }
        if let Some(before) = &a.before { images.retain(|x| x.id != before.id); }
        if let Some((_, picture)) = cache.as_ref() { images.push(picture.clone()); }
    }

}

struct Button {
    name: String,
    cmd: Option<Command>,
    color: Option<Color>,
}
impl Button {
    fn new(name: impl Into<String>, cmd: Command) -> Self {
        Self {
            name: name.into(),
            cmd: Some(cmd),
            color: None,
        }
    }
    fn label(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            cmd: None,
            color: None,
        }
    }
    fn swatch(rgb: Color) -> Self {
        Self {
            name: String::new(),
            cmd: Some(Command::Color(rgb)),
            color: Some(rgb),
        }
    }
}
// Match the selection menu's 8 DIP inset, room above/below, and side fallbacks.
// Anchor to the box at entry, not its ever-changing last line.
fn position(g: Geometry, v: Viewport, r: Rect, w: i32, h: i32, a: &Active) -> Option<Box2> {
    let (c, m) = (g.canvas, g.metrics);
    if c.w < w || c.h < h {
        return None;
    }
    let (x, y) = v.to_view(r.x0, r.y0).ok()?;
    let (rx, by) = v.to_view(r.x1, r.y1).ok()?;
    if rx < 0. || by < 0. || x >= f64::from(c.w) || y >= f64::from(c.h) {
        return None;
    }
    let l = x.round() as i32 + c.x;
    let t = y.round() as i32 + c.y - m.px(20);
    let right = rx.round() as i32 + c.x;
    let bottom = by.round() as i32 + c.y;
    let mx = m.px(8).min((c.w - w) / 2);
    let my = m.px(8).min((c.h - h) / 2);
    let (x0, x1, y0, y1) = (c.x + mx, c.x + c.w - w - mx, c.y + my, c.y + c.h - h - my);
    let cx = ((l + right - w) / 2).clamp(x0, x1);
    let cy = ((t + bottom - h) / 2).clamp(y0, y1);
    let gap = m.px(12);
    let (x, y) = if t - gap - h >= y0 {
        (cx, t - gap - h)
    } else if bottom + m.px(20) <= y1 {
        (cx, bottom + m.px(20))
    } else if right + gap <= x1 {
        (right + gap, cy)
    } else if l - gap - w >= x0 {
        (l - gap - w, cy)
    } else if !a.e.whole && by <= f64::from(y1 - c.y - 4) {
        // Leave at least four pixels below the box or above its move strip.
        (cx, y1)
    } else if !a.e.whole && y >= f64::from(y0 + h + m.px(20) + 4 - c.y) {
        (cx, y0)
    } else {
        let top = (c.y + gap).min(y1);
        let mut edge = top;
        if !a.e.whole {
            if let Some((start, end)) = a.layout.cursor_line(&a.e) {
                let line_y = |p: f32| v.guide_y(f64::from(a.rect.y0) + f64::from(p)) + f64::from(c.y);
                let (lo, hi) = (line_y(start), line_y(end));
                let covered = |y: i32| (hi.min(f64::from(y + h)) - lo.max(f64::from(y))).max(0.);
                if covered(y1) <= covered(top) { edge = y1; }
            }
        }
        (c.x + (c.w - w) / 2, edge)
    };
    Some(Box2 { x, y, w, h })
}
impl State {
    fn rows(&self, a: &Active, pens: &PenPalette, columns: usize, custom: &[Color]) -> Vec<Vec<Button>> {
        let style = &a.e.next;
        let b = |s: &str, c| Button::new(s, c);
        let back = || b("Back", Command::Back);
        let mut rows = Vec::new();
        match &self.menu {
            Menu::Main => {
                let (mixed_face, mixed_size) = a.mixed();
                let face = if mixed_face { "Mixed" } else { style.face.as_ref() };
                let size = if mixed_size {
                    String::new()
                } else {
                    style.size.to_string()
                };
                let mut row = vec![
                    Button::new(format!("{face} ▾"), Command::Fonts),
                    b("−", Command::Smaller),
                    Button::new(size, Command::Size),
                    b("+", Command::Bigger),
                ];
                row.push(Button {
                    color: Some(style.color),
                    ..b("", Command::Colors)
                });
                rows.push(row);
                if a.e.whole || !a.e.range().is_empty() {
                    rows.push(vec![
                        b("Copy", Command::Copy),
                        b("Cut", Command::Cut),
                        b("Paste", Command::Paste),
                        b("Delete", Command::Delete),
                    ]);
                }
                if self.limit {
                    rows.push(vec![Button::label("Text does not fit")]);
                }
            }
            Menu::Fonts => {} // paginated directly in scene()
            Menu::Size(s) => {
                let mut row = vec![back(), Button::label(if s.is_empty() { "6–96 pt" } else { s })];
                if let Ok(6..=96) = s.parse::<u8>() {
                    row.push(b("Done", Command::Size));
                }
                rows.push(row);
            }
            Menu::Colors | Menu::Custom => {
                rows.push(vec![back()]);
                let mut colors = Vec::new();
                if self.menu == Menu::Colors {
                    for pen in pens.presets() {
                        if !colors.contains(&pen.color) && colors.len() < 13 {
                            colors.push(pen.color);
                        }
                    }
                } else {
                    colors.extend_from_slice(custom);
                }
                let mut swatches: Vec<_> = colors.into_iter().map(Button::swatch).collect();
                while !swatches.is_empty() {
                    let len = columns.min(swatches.len());
                    rows.push(swatches.drain(..len).collect());
                }
                rows.push(vec![if self.menu == Menu::Colors {
                    b("Custom", Command::Custom)
                } else {
                    b("Fine colour", Command::Fine)
                }]);
            }
            Menu::Fine(rgb) => {
                rows.push(vec![
                    back(),
                    Button {
                        color: Some(*rgb),
                        ..Button::label("")
                    },
                    b("Done", Command::Color(*rgb)),
                ]);
                for (i, label) in ["Red", "Green", "Blue"].into_iter().enumerate() {
                    rows.push(vec![
                        b("−10", Command::Channel(i, -10)),
                        b("−", Command::Channel(i, -1)),
                        Button::label(format!("{label} {}", rgb[i])),
                        b("+", Command::Channel(i, 1)),
                        b("+10", Command::Channel(i, 10)),
                    ]);
                }
            }
        }
        rows
    }
    // A failed save belongs to the window, not the scrolled box or the last
    // page of a font list. Even an expanded list leaves 80 x 96 DIP of canvas.
    fn recovery_controls(out: &mut Chrome, frame_role: Role, button_role: Role) {
        let (m, c) = (out.geometry.metrics, out.geometry.canvas);
        let step = m.px(44);
        let pad = m.px(4);
        let stacked = c.w < m.px(160);
        let actions = if stacked { 2 * step } else { step };
        let w = c.w.min(m.px(256));
        let h = (actions + m.px(40) + 2 * pad).min(c.h);
        let frame = Box2 { x: c.x + (c.w - w) / 2, y: c.y + (c.h - h) / 2, w, h };
        out.add(frame, "", frame_role, None);
        let x = frame.x + pad;
        let w = w - 2 * pad;
        let y = frame.y + h - pad - actions;
        let header = y - frame.y - pad;
        // On exceptionally short canvases the caption still carries the warning.
        if header >= m.px(20) {
            let text = if stacked { "Not saved" } else { "Text not saved" };
            out.add(Box2 { x, y: frame.y + pad, w, h: header }, text, button_role, None);
        }
        let width = if stacked { w } else { w / 2 };
        let retry = Box2 { x, y, w: width, h: step };
        let discard = if stacked { Box2 { y: y + step, ..retry } } else { Box2 { x: x + width, ..retry } };
        out.add(retry, "Retry", button_role, Some(Act::Text(Command::Retry)));
        out.add(discard, "Discard", button_role, Some(Act::Text(Command::Discard)));
    }
    pub(crate) fn scene(
        &mut self,
        out: &mut Chrome,
        v: Viewport,
        pens: &PenPalette,
        frame_role: Role,
        button_role: Role,
        custom: &[Color],
        floating_format: bool,
    ) {
        if !self.enabled() {
            return;
        }
        for c in &mut out.cells {
            if c.action == Some(Act::TextBox) {
                c.selected = true;
            }
        }
        if self.menu == Menu::Fonts && self.fonts_epoch != text::font_epoch() {
            if let Some(face) = self.active.as_ref().map(|a| a.e.next.face.clone()) { self.read_fonts(&face); }
        }
        let Some(a) = &self.active else { return };
        if a.failed {
            self.page = 0;
            self.pages = 1;
            Self::recovery_controls(out, frame_role, button_role);
            return;
        }
        if self
            .drag
            .as_ref()
            .is_some_and(|d| matches!(d.mode, Mode::Move | Mode::Left | Mode::Right | Mode::Place))
        {
            return;
        }
        if self.prompt() { return; }
        if !floating_format && self.menu == Menu::Main && a.e.range().is_empty() && !self.limit { return; }
        let mut g = out.geometry;
        g.canvas.h = available_height(g, self.pane, self.expected);
        let (m, c) = (g.metrics, g.canvas);
        let step = m.px(44);
        let pad = m.px(6);
        let w = m.px(if c.w >= m.px(336) { 320 } else { 276 }).min(c.w - 2 * pad);
        let inner = w - 2 * pad;
        if inner < step * 2 || c.h < step + 2 * pad {
            return;
        }
        let cols = (inner / step) as usize;
        let limit = (((c.h - 2 * pad - m.px(16)) / step).max(1) as usize).min(7);
        let mut rows = Vec::new();
        if self.menu == Menu::Fonts {
            let font = |s: &String| Button::new(s, Command::Font(s.clone()));
            let back = || Button::new("Back", Command::Back);
            let next = |page, pages| {
                let next = (page + 1) % pages;
                Button::new(if next == 0 { "First" } else { "Next" }, Command::Turn(next))
            };
            if limit == 1 {
                let separate_back = usize::from(cols < 3);
                self.pages = (self.fonts.len() + separate_back).max(1);
                self.page = self.page.min(self.pages - 1);
                let mut row = vec![];
                if cols >= 3 || self.page < separate_back { row.push(back()); }
                if let Some(face) = self.page.checked_sub(separate_back).and_then(|i| self.fonts.get(i)) {
                    row.push(font(face));
                }
                if self.pages > 1 { row.push(next(self.page, self.pages)); }
                rows.push(row);
            } else {
                let take = limit - 1;
                self.pages = self.fonts.len().div_ceil(take).max(1);
                self.page = self.page.min(self.pages - 1);
                let mut head = vec![back()];
                if cols >= 3 && self.page > 0 {
                    head.push(Button::new("Prev", Command::Turn(self.page - 1)));
                }
                if self.pages > 1 { head.push(next(self.page, self.pages)); }
                rows.push(head);
                rows.extend(self.fonts.iter().skip(self.page * take).take(take).map(|name| vec![font(name)]));
            }
        } else {
            // The Page controls own formatting. Reuse the same compact
            // selection layout and recovery paths, without an empty frame.
            let rows_for_target = self.rows(a, pens, cols, custom);
            let skip = usize::from(!floating_format && self.menu == Menu::Main);
            for mut row in rows_for_target.into_iter().skip(skip) {
                while row.len() > cols { rows.push(row.drain(..cols).collect()); }
                rows.push(row);
            }
            if rows.len() > limit && limit >= 2 {
                let take = limit - 1;
                self.pages = rows.len().div_ceil(take);
                self.page = self.page.min(self.pages - 1);
                rows = rows.into_iter().skip(self.page * take).take(take).collect();
                rows.push(vec![Button::new("More", Command::Turn((self.page + 1) % self.pages))]);
            }
        }
        rows.truncate(limit);
        if rows.is_empty() { return; }
        let h = step * rows.len() as i32 + 2 * pad;
        // Keep the menu still until the growing box reaches its original position.
        let anchored = position(g, v, a.anchor, w, h, a).filter(|frame| {
            let Ok((x, y)) = v.to_view(a.rect.x0, a.rect.y0) else { return false };
            let Ok((right, bottom)) = v.to_view(a.rect.x1, a.rect.y1) else { return false };
            right <= f64::from(frame.x - c.x) || x >= f64::from(frame.x + w - c.x)
                || bottom <= f64::from(frame.y - c.y) || y >= f64::from(frame.y + h - c.y)
        });
        let Some(frame) = anchored.or_else(|| position(g, v, a.rect, w, h, a)) else {
            return;
        };
        out.add(frame, "", frame_role, None);
        for (i, row) in rows.into_iter().enumerate() {
            let y = frame.y + pad + i as i32 * step;
            let count = row.len() as i32;
            let face = row.first().is_some_and(|b| b.cmd == Some(Command::Fonts));
            let swatches = row.iter().all(|b| b.color.is_some());
            let edge = |j: i32| {
                frame.x
                    + pad
                    + if j == 0 {
                        0
                    } else if face {
                        inner - (count - j) * step
                    } else if swatches {
                        j * step
                    } else {
                        inner * j / count
                    }
            };
            for (j, b) in row.into_iter().enumerate() {
                let j = j as i32;
                let rect = Box2 {
                    x: edge(j),
                    y,
                    w: edge(j + 1) - edge(j),
                    h: step,
                };
                let cell = out.add(rect, b.name, button_role, b.cmd.map(Act::Text));
                cell.swatch = b.color.map(Swatch::Tile);
                cell.selected = b.color == Some(a.e.next.color);
            }
        }
    }
}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl State {
    pub(crate) fn page_controls(&mut self, out: &mut Chrome, v: Viewport, pens: &PenPalette) {
        if self.warning() { return self.controls(out, v, pens); }
        self.scene(out, v, pens, Role::SelectionFrame, Role::SelectionButton,
            &super::preset::PEN_COLORS.map(super::preset::rgb), false);
    }
    pub(crate) fn controls(&mut self, out: &mut Chrome, v: Viewport, pens: &PenPalette) {
        // The Build 37 recolour stream owns these roles, hit receipts and paint.
        self.scene(
            out,
            v,
            pens,
            Role::SelectionFrame,
            Role::SelectionButton,
            &super::preset::PEN_COLORS.map(super::preset::rgb), true,
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge_port::BridgePort;
    use crate::demo_adapter::{Snapshot, Visible};
    use crate::demo_lifecycle::{After, Before, PaintProbe, PaintTag, Port};
    use nightink::demo_bridge::{launch, Quit, Update};
    use std::time::{Duration, Instant};
    const PEN: Device = Device::Pen {
        id: 7,
        native_device: 42,
    };
    const SCOPE: Scope = Scope {
        session: 1,
        library: 1,
        page: 1,
        activation: 1,
    };
    fn gesture(s: &mut State, d: Device, p: Point, q: Point, time: u32) {
        for (k, at) in [(Kind::Down, p), (Kind::Move, q), (Kind::Up, q)] {
            s.pointer(d, k, Some(at), time, 1., Look::default(), (0., 0.), &[]);
        }
    }
    fn draft() -> State {
        let mut s = State::default();
        s.start(SCOPE);
        gesture(&mut s, PEN, (30., 180.), (30., 180.), 1);
        s
    }
    #[test]
    fn checkpoint398_replacement_fully_above_view_invalidates_composited_front() {
        let mut s = draft();
        type_in(&mut s, &"Visible line\n".repeat(32));
        let q = Visible { scope: SCOPE, generation: 1, width: 700, height: 300,
            viewport: Viewport::with_offset(1., 0., 410.).unwrap() };
        let mut b = crate::demo_bitmap::Renderer::default();
        b.px_per_dip = 1.;
        s.visible_overlay(&mut b, q.viewport, q.height);
        assert_eq!(b.images.len(), 1);
        let a = s.active.as_mut().unwrap();
        a.drawn_checkpoint.set(Some(q));
        a.pending = true;
        a.dirty = false;
        assert!(s.key(65, true, false, 0));
        type_in(&mut s, "x");
        b.images.clear();
        s.visible_overlay(&mut b, q.viewport, q.height);
        let a = s.active.as_ref().unwrap();
        assert!(a.pending && a.dirty && a.rect.y1 < 410. && b.images.is_empty());
        assert!(a.preview.borrow().is_none() && a.drawn_checkpoint.get().is_none());
    }

    #[test]
    fn text397_keyboard_updates_private_draft_in_order_and_bounds_checkpoint_delay() {
        let mut s = draft();
        assert!(s.unit_at('a' as u16, 1000));
        assert!(s.unsaved());
        assert!(!s.burst.unwrap().ready(1159));
        assert!(s.burst.unwrap().ready(1160));
        for (i, ch) in ['ب', 'ت', '9', 'م'].into_iter().enumerate() {
            assert!(s.unit_at(ch as u16, 1100 + i as u64 * 100));
        }
        assert!(!s.burst.unwrap().ready(1500));
        assert!(s.unit_at('ن' as u16, 1501));
        assert!(s.burst.unwrap().ready(1600)); // hard deadline, even with fresh keys
        assert!(!s.unit_at(0xd83d, 1510)); // complete an emoji without a blank repaint
        assert!(s.unit_at(0xde00, 1511));
        assert_eq!(s.active.as_ref().unwrap().e.doc.plain(), "aبت9من😀");
        s.finish();
        assert!(s.exit && s.unsaved()); // finish forces the real owner path, not discard
    }

    fn type_in(s: &mut State, value: &str) {
        for u in value.encode_utf16() {
            s.unit(u);
        }
    }
    fn opened_heading(command: crate::demo_ui::heading::Command) -> crate::demo_ui::heading::State {
        let mut heading = crate::demo_ui::heading::State::default();
        let g = Geometry::new(crate::demo_ui::Metrics::new(96), 1136, 800).unwrap();
        let v = Visible { scope:SCOPE, generation:1, viewport:Viewport::with_offset(1.,0.,-75.).unwrap(),
            width:g.canvas.w as u32, height:g.canvas.h as u32 };
        let page = nightink::model::PageHeading { title_look: Default::default(), name:"Existing title".into(), clipped:false, created_ms:0,
            created:None, created_utc:false, date:None, top_pt:Some(-75.), export:false };
        heading.prepare_page(v,g,Look::default(),Some(&page),None,&mut crate::demo_bitmap::Renderer::default());
        heading.activate_prepared(command,60.,134.,1000);
        assert!(heading.active());
        heading
    }

    #[test]
    fn text395_box_after_unchanged_title_rechecks_activation_and_deadline() {
        let mut heading = opened_heading(crate::demo_ui::heading::Command::Title);
        let intent = BoxIntent::new(SCOPE,100);
        assert_eq!(intent.ready(Some(SCOPE),100,&heading,true),Ok(false));
        assert_eq!(intent.ready(Some(SCOPE),101,&heading,false),Err(OPEN_FAILED));
        assert!(heading.finish(false).unwrap().is_none());
        assert_eq!(intent.ready(Some(SCOPE),101,&heading,false),Ok(true));
        assert_eq!(intent.ready(Some(Scope { activation:2, ..SCOPE }),102,&heading,false),Err(OPEN_FAILED));
        assert_eq!(intent.ready(Some(SCOPE),2100,&heading,false),Err(OPEN_FAILED));
    }

    #[test]
    fn text395_final_restore_page_and_live_drafts_are_mutually_exclusive() {
        use crate::demo_ui::{backups::Panel, heading};
        let mut browser = Browser::default();
        browser.shelf.backups = Some(Panel::for_probe("wait"));
        assert!(!browser.action_pending && browser.transferring());
        assert!(!browser.can_open_text()); // applies to both heading and saved-box canvas taps
        let mut rich = draft();
        type_in(&mut rich, "Keep me");
        let mut heading = heading::State::default();
        assert!(rich.unsaved() && !rich.permits_restore(&heading)); // even a retained Cancel proof cannot submit
        let none = State::default();
        for command in [heading::Command::Title, heading::Command::Date] {
            heading = opened_heading(command);
            assert!(!none.permits_restore(&heading));
            heading.cancel();
        }
        assert!(none.permits_restore(&heading));
        browser.shelf.backups = None;
        assert!(browser.can_open_text());
    }

    #[test]
    fn text395_move_strip_clears_date_even_in_quarter_height_fallback() {
        let limits = Rect::new((0.,-75.),(2200.,3000.));
        let heading = Rect::new((0.,-75.),(2200.,0.));
        for (height, scale) in [(1600, 8./3.), (400, 8./3.), (1600,4.)] {
            let view = crate::demo_adapter::Visible { scope:SCOPE, generation:1,
                viewport:Viewport::with_offset(scale,0.,-75.).unwrap(), width:2400, height };
            let pt = (2./scale) as f32;
            for right in [true,false] {
                let r = initial_rect(view,pt,right,limits,Some(heading),std::iter::empty()).unwrap();
                let mut state = State::default();
                state.active = Some(state.blank(r, Look::default(), limits, pt).unwrap());
                state.immediate = true;
                let mut images = vec![];
                state.overlay(&mut images, [0;3], pt);
                assert!(images[0].rect.y0 >= heading.y1 + 4.*pt);
            }
        }
    }

    #[test]
    fn text395_placement_avoids_images_and_handles_keyboard_and_measure_failure() {
        let g = Geometry::new(super::super::Metrics::new(192),2880,1800).unwrap();
        let v = crate::demo_adapter::Visible { scope:SCOPE, generation:1, viewport:Viewport::new(g.metrics.page_scale(), 0.).unwrap(),
            width:g.canvas.w as u32, height:g.canvas.h as u32 };
        let limits = Rect::new((0.,-75.),(2200.,3000.));
        let image = Rect::new((0.,0.),(2200.,95.));
        for right in [true,false] {
            let r = initial_rect(v,0.75,right,limits,None,[image].into_iter()).unwrap();
            assert!(r.y0 > image.y1 && !r.intersects(&image));
            assert_eq!(r.y0 - MOVE_STRIP_DIP * 0.75, image.y1 + 4. * 0.75);
            assert_eq!((r.w(),r.h()),(240.,33.));
            assert_eq!(r.x0, if right {615.} else {45.});
        }
        let mut s = State::default();
        let pane = Box2 {x:0,y:940,w:2880,h:860};
        s.occlusion(None,true);
        assert_eq!(available_height(g,None,true),g.canvas.h*45/100);
        s.occlusion(Some(pane),true);
        assert_eq!(available_height(g,s.pane,true),940-g.canvas.y-48);
        assert!(s.reveal);
        s.reveal=false;
        s.occlusion(None,false);
        assert!(!s.reveal);
        let bad = Rect::new((20.,20.),(21.,50.));
        assert!(matches!(Active::checked(Editor::default(),bad,None,limits),Err(OPEN_FAILED)));
        let outside = Rect::new((-500.,20.),(-300.,50.));
        assert!(matches!(Active::checked(Editor::default(),outside,None,limits),Err(OUTSIDE)));
    }

    #[test]
    fn place_drag_resize_move_return_to_pen_and_discard_empty() {
        let mut s = draft();
        let r = s.active.as_ref().unwrap().rect;
        assert_eq!(r.w(), 240.);
        assert!(!s.unsaved());
        gesture(&mut s, PEN, (350., 200.), (350., 200.), 15);
        assert!(s.exit);
        assert!(!s.unsaved());
        let mut s = State::default();
        s.start(SCOPE);
        let paper = Look {
            start: nightink::model::WritingStart::RIGHT,
            paper: [255; 3],
            ..Look::default()
        };
        s.pointer(PEN, Kind::Down, Some((330., 160.)), 0, 1., paper, (0., 0.), &[]);
        s.pointer(PEN, Kind::Up, Some((180., 160.)), 2, 1., paper, (0., 0.), &[]);
        let a = s.active.as_ref().unwrap();
        assert_eq!(a.rect.x0, 180.);
        assert_eq!(a.e.next.color, [0; 3]);
        type_in(&mut s, "کتاب فارسی");
        let r = s.active.as_ref().unwrap().rect;
        gesture(&mut s, Device::Mouse, (200., 150.), (210., 170.), 5);
        let a = s.active.as_ref().unwrap();
        assert!(a.e.whole);
        assert_eq!(a.rect.x0, r.x0 + 10.);
        assert_eq!(a.rect.y0, r.y0 + 20.);
        let (x, y) = (a.rect.x1, a.rect.center().1);
        gesture(&mut s, PEN, (x, y), (x + 40., y), 8);
        assert_eq!(s.active.as_ref().unwrap().rect.w(), 190.);
        let mut images = vec![];
        s.overlay(&mut images, [1; 3], 1.);
        assert_eq!(images.len(), 1);
        assert!(!s.guard_close(true));
        assert!(!s.take_close());
    }
    #[test]
    fn mark_by_pen_mouse_double_tap_and_shift_changes_only_selected_property() {
        let mut s = draft();
        type_in(&mut s, "abc def");
        let pos = |n: f32| (36. + n * 7., 190.);
        gesture(&mut s, PEN, pos(1.), pos(3.), 100);
        assert_eq!(s.active.as_ref().unwrap().e.range(), 1..3);
        s.command(Command::Font("Tahoma".into()), 0);
        s.command(Command::Bigger, 0);
        gesture(&mut s, Device::Mouse, pos(3.), pos(1.), 900);
        s.command(Command::Color([7, 9, 10]), 0);
        let a = s.active.as_ref().unwrap();
        for i in 0..7 {
            let v = a.e.doc.style(i).unwrap();
            if (1..3).contains(&i) {
                assert_eq!(v.face.as_ref(), "Tahoma");
                assert_eq!((v.size, v.color), (16, [7, 9, 10]));
            } else {
                assert_eq!(v, &Style::default());
            }
        }
        gesture(&mut s, PEN, pos(5.), pos(5.), 2000);
        gesture(&mut s, PEN, pos(5.), pos(5.), 2060);
        assert_eq!(s.active.as_ref().unwrap().e.range(), 4..7);
        s.key(37, false, true, 0);
        assert_eq!(s.active.as_ref().unwrap().e.range(), 4..6);
        s.command(Command::Size, 0);
        type_in(&mut s, "27\r");
        assert_eq!(s.active.as_ref().unwrap().e.doc.style(5).unwrap().size, 27);
        s.key(65, true, false, 0);
        assert_eq!(s.active.as_ref().unwrap().mixed(), (true, true));
        s.command(Command::Smaller, 0);
        assert_eq!(s.active.as_ref().unwrap().mixed(), (true, false));
    }
    #[test]
    fn review38_new_boxes_wholly_in_the_overhang_are_not_created() {
        for style in ["dir=ltr;canvas_right=8500", "dir=rtl;canvas_right=8500"] {
            let paper = *nightink::model::PageStyle::decode(style).look();
            assert!(paper.start.paper_width() > 8000.);
            let mut s = State::default();
            s.start(SCOPE);
            for (k,x) in [(Kind::Down,8000.),(Kind::Move,3010.),(Kind::Up,3010.)] {
                s.pointer(PEN,k,Some((x,40.)),5,1.,paper,(0.,0.),&[]);
            }
            assert!(s.active.is_none());
            for (k,x) in [(Kind::Down,3000.),(Kind::Move,3150.),(Kind::Up,3150.)] {
                s.pointer(PEN,k,Some((x,40.)),6,1.,paper,(0.,0.),&[]);
            }
            assert!(s.active.unwrap().rect.x1 <= 3072.);
        }
    }

    #[test]
    fn review38_partial_text_boxes_fit_and_wholly_outside_paste_keeps_clip_and_editor() {
        for right in [false,true] {
            let style = if right { "dir=rtl;canvas_right=8500" } else { "dir=ltr;canvas_right=8500" };
            let paper = *nightink::model::PageStyle::decode(style).look();
            let limits = paper.start.item_bounds((0.,0.));
            let mut s = draft();
            type_in(&mut s,"Keep this");
            s.key(65,true,false,42);
            s.command(Command::Copy,42);
            s.active.as_mut().unwrap().dirty = false;
            let clip = s.clip.clone();
            let before = s.active.as_ref().unwrap().rect;
            for at in [(8000.,40.),(-400.,40.),(300.,-300.),(300.,1_000_100.)] {
                assert!(!s.paste_box(SCOPE,42,at,right,limits), "{at:?} right={right}");
                assert_eq!(s.placement_refused,Some(true));
                assert_eq!(s.clip,clip);
                assert_eq!(s.active.as_ref().unwrap().rect,before);
                assert!(!s.unsaved());
            }
            // A whole-box paste beside an existing overhang must not replace it.
            let outside = Rect::new((8000.,40.),(8240.,80.));
            s.active.as_mut().unwrap().rect = outside;
            s.paste(42,None);
            assert_eq!(s.active.as_ref().unwrap().rect,outside);
            assert_eq!(s.clip,clip);
            assert!(!s.unsaved());
            let x = if right { 3080. } else { -8. };
            assert!(s.paste_box(SCOPE,42,(x,40.),right,limits));
            assert!(limits.contains(&s.active.take().unwrap().rect));
            for k in [Kind::Down,Kind::Up] {
                s.pointer(PEN,k,Some((x,40.)),5,1.,paper,(0.,0.),&[]);
            }
            assert!(limits.contains(&s.active.unwrap().rect));
        }
    }

    #[test]
    fn limits38_place_move_resize_and_duplicate_text_whole_at_signed_edges() {
        for (raw, x, y) in [
            ("canvas=infinite", -8000., -4000.), ("canvas=infinite", 3073., 250.),
            ("dir=rtl;canvas=infinite", -999990., -999990.), ("canvas=infinite", 999990., 999990.),
            ("dir=rtl", 2., 4.), ("dir=ltr", 3070., 999990.),
        ] {
            let paper = *nightink::model::PageStyle::decode(raw).look();
            let limits = paper.start.item_bounds((0.,0.));
            let mut s = State::default();
            s.start(SCOPE);
            for k in [Kind::Down,Kind::Up] {
                s.pointer(PEN,k,Some((x,y)),5,1.,paper,(0.,0.),&[]);
            }
            type_in(&mut s, "Test نمونه");
            let box0 = s.active.as_ref().unwrap().rect;
            assert!(limits.contains(&box0));
            assert_eq!(box0.w(),240.);
            let a = s.active.as_mut().unwrap();
            let origin = box0.center();
            let drag = Drag { device: PEN, start: origin, original: box0,
                selection: (a.e.caret, a.e.caret, a.e.whole), mode: Mode::Move };
            let step = if x > 3000. { -35. } else { 35. };
            a.adjust(&drag, (origin.0 + step, origin.1 + step), 1.);
            assert_eq!(a.rect.x0, box0.x0 + step);
            let drag = Drag { original: a.rect, mode: Mode::Right, ..drag };
            a.adjust(&drag, (origin.0 + 20.,origin.1), 1.);
            assert_eq!(a.rect.w(),260.);
            assert!(limits.contains(&a.rect));
            let before = a.rect;
            a.dirty = false; // stand in for the owner's committed receipt
            s.key(65,true,false,42);
            s.command(Command::Copy,42);
            s.paste(42,None);
            let copy = s.active.as_ref().unwrap();
            assert!(copy.before.is_none() && copy.dirty && copy.e.whole);
            assert!(limits.contains(&copy.rect));
            assert_ne!(copy.rect, before);
            assert_eq!(copy.rect.w(),before.w());
            assert_eq!(copy.e.doc.plain(),"Test نمونه");
        }
    }

    #[test]
    fn clipboard_priority_and_a_caret_only_choice() {
        let mut s = draft();
        type_in(&mut s, "a");
        s.command(Command::Bigger, 0);
        type_in(&mut s, "b");
        let doc = s.active.as_ref().unwrap().e.doc.clone();
        assert_eq!(doc.style(0).unwrap().size, 14);
        assert_eq!(doc.style(1).unwrap().size, 16);
        s.key(65, true, false, 0);
        s.key(88, true, false, 4);
        assert!(s.active.as_ref().unwrap().e.doc.is_empty());
        assert!(s.local(4));
        s.key(86, true, false, 4);
        assert_eq!(s.active.as_ref().unwrap().e.doc, doc);
        s.paste(5, Some("\r\nسلام"));
        assert_eq!(s.active.as_ref().unwrap().e.doc.plain(), "ab\nسلام");
        s.key(65, true, false, 5);
        s.key(46, false, false, 5);
        assert!(s.active.as_ref().unwrap().e.doc.is_empty());
    }
    // Keep an actual saved preimage so a new pasted box cannot masquerade
    // as a move or resize of the original item.
    fn save_target(owner: &mut nightink::editor::Editor, s: &mut State) {
        let a = s.active.as_mut().unwrap();
        let mut saved = None;
        let edit = nightink::page_edit::PageEdit::Text(a.change());
        assert!(owner.page_edit(edit, 1, |page| {
            assert_eq!(page.items.len(), 1);
            saved = page.items.values().next().cloned();
            true
        }).unwrap().0);
        a.before = saved;
        a.dirty = false;
    }

    fn paste_during_drag(direct: bool, resize: bool, cancel: bool) {
        use nightink::editor::{CloseOutcome, Editor as Owner};
        let dir = std::env::temp_dir().join(format!("davaat-drag-{}-{direct}-{resize}-{cancel}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut owner = Owner::open(&dir.join("notes.db"), 0).unwrap();
        let mut s = draft();
        type_in(&mut s, "A");
        assert!(s.key(65, true, false, 42) && s.key(67, true, false, 42));
        assert_eq!(s.clip.as_ref().unwrap().2, Some(240.));
        s.active = None;
        gesture(&mut s, PEN, (300., 200.), (460., 200.), 3);
        type_in(&mut s, "B");
        save_target(&mut owner, &mut s);
        s.placement_refused = None;
        let a = s.active.as_ref().unwrap();
        let (original, before, limits) = (a.rect, a.before.clone(), a.limits);
        assert_eq!(original.w(), 160.);
        let down = if resize { (original.x1, original.center().1) } else { (original.center().0, original.y0 - 10.) };
        let end = (down.0 + 30., down.1 + 20.);
        s.pointer(PEN, Kind::Down, Some(down), 10, 1., Look::default(), (0., 0.), &[]);
        s.pointer(PEN, Kind::Move, Some(end), 11, 1., Look::default(), (0., 0.), &[]);
        assert!(s.owns(PEN) && !s.unsaved());
        let accepts = s.accepts_paste();
        if direct {
            assert!(!s.paste_box(SCOPE, 42, (80., 80.), false, limits));
        } else {
            assert!(s.key(86, true, false, 42));
        }
        if cancel { s.cancel_drag(); }
        else { s.pointer(PEN, Kind::Up, Some(end), 12, 1., Look::default(), (0., 0.), &[]); }
        let a = s.active.as_ref().unwrap();
        assert_eq!(a.e.doc.plain(), "B");
        assert_eq!(a.before, before);
        assert!(!accepts && !s.owns(PEN) && s.placement_refused.is_none());
        assert_eq!(a.dirty, !cancel);
        if cancel {
            assert_eq!(a.rect, original);
            assert!(!a.e.whole);
            assert!(s.key(65, true, false, 42));
        } else {
            assert_eq!(a.rect.x0, if resize { 300. } else { 330. });
            assert_eq!(a.rect.y0, if resize { 200. } else { 220. });
            assert_eq!(a.rect.w(), if resize { 190. } else { 160. });
            save_target(&mut owner, &mut s);
        }
        assert!(s.accepts_paste() && s.key(86, true, false, 42));
        let pasted = s.active.as_ref().unwrap();
        assert!(pasted.before.is_none() && pasted.dirty);
        assert_eq!(pasted.e.doc.plain(), "A");
        assert_eq!(pasted.rect.w(), 240.);
        assert!(matches!(owner.close(10), CloseOutcome::Closed(r) if r.clean()));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn whole_box_paste_during_drag_keeps_the_saved_target_on_up() {
        for resize in [false, true] { paste_during_drag(false, resize, false); }
    }
    #[test]
    fn whole_box_paste_during_drag_keeps_the_saved_target_on_cancel() {
        for resize in [false, true] { paste_during_drag(false, resize, true); }
    }
    #[test]
    fn direct_whole_box_paste_during_drag_is_refused_without_a_placement_notice() {
        for resize in [true, false] { paste_during_drag(true, resize, false); }
    }

    fn copied_a_and_narrow_b() -> State {
        let mut s = draft();
        type_in(&mut s, "A");
        assert!(s.key(65, true, false, 42) && s.key(67, true, false, 42));
        assert_eq!(s.clip.as_ref().unwrap().2, Some(240.));
        s.active = None;
        gesture(&mut s, PEN, (300., 200.), (460., 200.), 3);
        type_in(&mut s, "B");
        s
    }
    #[test]
    fn after_move_caret_paste_still_inserts_inline_while_dirty() {
        let mut s = copied_a_and_narrow_b();
        gesture(&mut s, PEN, (380., 190.), (410., 210.), 10);
        s.active.as_mut().unwrap().e.mark(1, false);
        assert!(s.unsaved() && s.key(86, true, false, 42));
        let a = s.active.as_ref().unwrap();
        assert_eq!(a.e.doc.plain(), "BA");
        assert_eq!(a.rect.w(), 160.);
    }
    fn paste_after_move(also_while_dirty: bool) {
        let dir = std::env::temp_dir().join(format!("davaat-moved-{}-{also_while_dirty}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (mut bridge, owner) = launch(dir.join("notes.db"), 0).unwrap();
        assert!(matches!(wait(|| match bridge.poll() {
            Update::Idle => None,
            r => Some(r),
        }), Update::Open(Ok(_))));
        let port = BridgePort::opened(bridge).unwrap();
        let mut life = Life::new(port.scope().unwrap(), Viewport::new(1., 0.).unwrap(), port);
        paint(&mut life);
        let mut s = copied_a_and_narrow_b();
        s.scope = life.scope();
        let settle = |s: &mut State, life: &mut Life<BridgePort>| {
            wait(|| {
                life.drive();
                life.finish_lasso(1.);
                s.drive(life, None);
                (!life.transport().owner_needs_settlement()).then_some(())
            });
            paint(life);
            assert!(!s.unsaved());
        };
        assert!(s.drive(&mut life, None));
        settle(&mut s, &mut life);
        let before = s.active.as_ref().unwrap().before.clone().unwrap();
        gesture(&mut s, PEN, (380., 190.), (410., 210.), 10);
        let moved = s.active.as_ref().unwrap().rect;
        assert_eq!((moved.x0, moved.y0, moved.w()), (330., 220., 160.));
        for pending in [false, true] {
            if pending { assert!(s.drive(&mut life, None)); }
            if pending || also_while_dirty {
                assert!(s.active.as_ref().unwrap().e.whole);
                assert!(s.key(86, true, false, 42));
                let a = s.active.as_ref().unwrap();
                assert_eq!(a.e.doc.plain(), "B");
                assert_eq!(a.before.as_ref(), Some(&before));
                assert_eq!(a.rect, moved);
                assert!(a.e.whole && a.pending == pending && a.dirty != pending);
            }
        }
        settle(&mut s, &mut life);
        let saved = s.active.as_ref().unwrap().before.clone().unwrap();
        assert_eq!(saved.id, before.id);
        assert_eq!(saved.bounds, moved);
        assert_eq!(Document::read(&saved).unwrap().plain(), "B");
        assert_eq!(life.transport().scroll_frame().unwrap().text_boxes.len(), 1);
        assert!(s.key(86, true, false, 42));
        let a = s.active.as_ref().unwrap();
        assert!(a.before.is_none() && a.dirty);
        assert_eq!(a.e.doc.plain(), "A");
        assert_eq!((a.rect.x0, a.rect.y0, a.rect.w()), (moved.x0 + 18., moved.y0 + 18., 240.));
        assert!(s.drive(&mut life, None));
        settle(&mut s, &mut life);
        let frame = life.transport().scroll_frame().unwrap();
        assert_eq!(frame.text_boxes.len(), 2);
        assert!(frame.text_boxes.contains(&saved));
        let copy = frame.text_boxes.iter().find(|b| b.id != saved.id).unwrap();
        assert_eq!(Document::read(copy).unwrap().plain(), "A");
        assert_eq!(copy.bounds.w(), 240.);
        assert!(s.request_handoff(&mut life));
        let (port, ..) = life.into_owner(crate::demo_lifecycle::ExitReason::RequestedHandoff).hand_to_owner();
        let mut bridge = port.into_bridge();
        bridge.try_close(5000).unwrap();
        assert!(matches!(wait(|| match bridge.poll() {
            Update::Idle => None,
            r => Some(r),
        }), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), nightink::demo_bridge::OwnerExit::Closed { .. }));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn after_move_whole_box_paste_waits_while_dirty_and_pending() {
        paste_after_move(true);
    }
    #[test]
    fn after_move_whole_box_paste_waits_while_pending_alone() {
        paste_after_move(false);
    }

    #[test]
    fn paste_into_another_page_is_a_new_item_and_ink_copy_replaces_text() {
        let mut s = draft();
        type_in(&mut s, "New page");
        s.key(65, true, false, 42);
        s.command(Command::Copy, 42);
        assert!(s.editing());
        assert!(!s.paste_box(SCOPE, 42, (50., 50.), false, Look::default().start.item_bounds((0., 0.)))); // unsaved
        s.active = None;
        let dest = Scope { page: 2, ..SCOPE };
        assert!(s.paste_box(dest, 42, (400., 40.), true, Look::default().start.item_bounds((0., 0.))));
        let a = s.active.as_ref().unwrap();
        assert_eq!(a.rect.x1, 400.);
        assert_eq!(a.e.doc.plain(), "New page");
        assert!(a.e.whole && a.before.is_none() && a.dirty);
        s.forget_clip();
        assert!(!s.local(42));
        s.command(Command::Fonts, 42);
        assert!(s.wheel(-120));
        let mut browser = Browser::default();
        browser.action_pending = true;
        assert!(!browser.can_open_text());
        browser.action_pending = false;
        assert!(browser.can_open_text());
        browser.prepare_text();
    }
    // 96 DPI, 100%: 240 pt occupies 320 pixels. The first 14 pt line spans y=44..72.
    fn menu_lines(lines: usize, small: bool, right: bool) -> State {
        use nightink::model::WritingStart;
        let mut s = State::default();
        s.start(SCOPE);
        let mut look = Look::default();
        if right { look.start = WritingStart::RIGHT; }
        let x = if small { 0. } else { 217.5 };
        let p = (if right { x + 240. } else { x }, 27.);
        for k in [Kind::Down, Kind::Up] {
            s.pointer(PEN, k, Some(p), 1, 0.75, look, (0., 0.), &[]);
        }
        let line = if right { "متن" } else { "one" };
        type_in(&mut s, &vec![line; lines].join("\n"));
        let a = s.active.as_mut().unwrap();
        assert_eq!((a.rect.x0, a.rect.y0, a.rect.w(), a.e.doc.right), (x, 27., 240., right));
        a.e.mark(0, false);
        s
    }
    fn menu_frame(s: &mut State, small: bool, scroll: f64) -> Box2 {
        let m = crate::demo_ui::Metrics::new(96);
        let (w, h) = if small { (320, 232) } else { (900, 740) };
        let geometry = Geometry::with_list(m, w, h, small, false).unwrap();
        let mut out = Chrome { targets: Default::default(), section_line: None, geometry,
            cells: vec![], has_bitmap: true };
        let v = Viewport::new(m.page_scale(), scroll).unwrap();
        s.controls(&mut out, v, &PenPalette::default());
        let frame = out.cells[0].rect;
        assert!(out.cells.len() > 1);
        for (i, cell) in out.cells.iter().enumerate().skip(1) {
            let r = cell.rect;
            let (x, y) = (f64::from(r.x + r.w / 2), f64::from(r.y + r.h / 2));
            assert!(frame.contains(x, y));
            assert_eq!(out.hit(x, y), Some(i));
        }
        Box2 { y: frame.y - geometry.canvas.y, ..frame }
    }
    fn clear_line(s: &mut State, small: bool, expected_y: i32) {
        let frame = menu_frame(s, small, 0.);
        let a = s.active.as_ref().unwrap();
        let (_, y) = a.layout.cursor(&a.e).unwrap();
        let bottom = ((a.rect.y0 + y) * 4. / 3.).round() as i32;
        assert!(frame.y >= bottom || frame.y + frame.h <= bottom - 28, "{frame:?} over line ending at {bottom}");
        assert_eq!((frame.y, frame.h), (expected_y, 56));
    }
    #[test]
    fn text38_menu_reduces_gap_below_eighteen_lines() {
        clear_line(&mut menu_lines(18, false, false), false, 568);
    }
    #[test]
    fn text38_menu_reduces_gap_below_eighteen_rtl_lines() {
        clear_line(&mut menu_lines(18, false, true), false, 568);
    }
    #[test]
    fn text38_menu_uses_small_gap_in_minimum_window() {
        clear_line(&mut menu_lines(2, true, false), true, 124);
    }
    #[test]
    fn text38_menu_moves_when_newline_grows_saved_box_into_anchor() {
        use nightink::editor::{CloseOutcome, Editor as Owner};
        let dir = std::env::temp_dir().join(format!("davaat-menu-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut owner = Owner::open(&dir.join("notes.db"), 0).unwrap();
        let mut s = menu_lines(17, false, false);
        save_target(&mut owner, &mut s);
        assert!(matches!(owner.close(10), CloseOutcome::Closed(r) if r.clean()));
        std::fs::remove_dir_all(dir).unwrap();
        let saved = s.active.take().unwrap().before.unwrap();
        let p = Some((225., 37.));
        for k in [Kind::Down, Kind::Up] {
            s.pointer(PEN, k, p, 40, 0.75, Look::default(), (0., 0.), std::slice::from_ref(&saved));
        }
        assert_eq!(s.active.as_ref().unwrap().anchor, saved.bounds);
        clear_line(&mut s, false, 548);
        type_in(&mut s, "\n");
        clear_line(&mut s, false, 568);
    }
    #[test]
    fn text38_menu_swaps_edges_for_top_middle_and_end_of_tall_box() {
        let mut s = menu_lines(25, false, false);
        for marked in [false, true] {
            for (row, scroll) in [(0, 0.), (12, 0.), (24, 96.)] {
                let a = s.active.as_mut().unwrap();
                a.e.mark(row * 4, false);
                if marked { a.e.mark(row * 4 + 1, true); }
                let (_, y) = a.layout.cursor(&a.e).unwrap();
                let bottom = ((a.rect.y0 + y) * 4. / 3.).round() as i32 - (scroll * 4. / 3.) as i32;
                let frame = menu_frame(&mut s, false, scroll);
                assert_eq!(frame.h, if marked { 100 } else { 56 });
                assert_eq!(frame.y, if row == 24 { 12 } else { 632 - 8 - frame.h });
                assert!(frame.y >= bottom || frame.y + frame.h <= bottom - 28);
            }
        }
    }
    #[test]
    fn text38_menu_minimum_gap_below_box_and_above_move_strip() {
        // Off-centre so the box-aligned smaller gap and centred overlay are distinct.
        for (box_top, expected) in [(44., (310, 568)), (45., (290, 568)),
                                    (88., (310, 8)), (87., (290, 568))] {
            let mut s = menu_lines(18, false, false);
            let a = s.active.as_mut().unwrap();
            // Height 520 px. A 56 px menu and 8 px inset leave 4 or 3 px of gap.
            let y = box_top * 0.75;
            a.rect = Rect::new((232.5, y), (472.5, y + a.rect.h()));
            a.anchor = a.rect;
            let frame = menu_frame(&mut s, false, 0.);
            assert_eq!((frame.x, frame.y), expected, "box top {box_top}");
        }
    }
    #[test]
    fn text38_menu_keeps_top_overlay_for_whole_box() {
        let mut s = menu_lines(25, false, false);
        assert!(s.key(65, true, false, 0));
        assert!(s.active.as_ref().unwrap().e.whole);
        assert_eq!(menu_frame(&mut s, false, 0.).y, 12);
    }
    #[test]
    fn text38_menu_prefers_less_overlap_on_oversized_line() {
        // A 48 pt line covers less of the bottom menu; 60 pt covers less of the top.
        // A 72 pt line at y=24..168 covers 44 px of either menu: prefer the bottom.
        for (size, scroll, expected) in [(48, 0., 124), (60, 0., 12), (72, 15., 124)] {
            let mut s = menu_lines(1, true, false);
            assert!(s.key(65, true, false, 0));
            s.format(|style| style.size = size);
            s.active.as_mut().unwrap().e.mark(0, false);
            assert_eq!(menu_frame(&mut s, true, scroll).y, expected);
        }
    }

    fn text_menu(s: &mut State, scroll: f64) -> Box2 {
        let geometry = Geometry::layout(crate::demo_ui::Metrics::new(96), 900, 740, false).unwrap();
        let mut out = Chrome { targets: Default::default(), section_line: None, geometry,
            cells: vec![], has_bitmap: true };
        s.controls(&mut out, Viewport::new(1., scroll).unwrap(), &PenPalette::default());
        let frame = out.cells[0].rect;
        Box2 { y: frame.y - geometry.canvas.y, ..frame }
    }
    #[test]
    fn text38_six_lines_near_top_stay_above_menu() {
        let mut s = draft();
        let initial = text_menu(&mut s, 140.);
        type_in(&mut s, "one");
        assert_eq!(text_menu(&mut s, 140.), initial);
        type_in(&mut s, "\ntwo\nthree\nfour\nfive\nsix");
        let bottom = s.active.as_ref().unwrap().rect.y1 - 140.;
        assert!(text_menu(&mut s, 140.).y as f32 >= bottom);
    }
    #[test]
    fn text38_six_marked_lines_near_top_stay_above_menu() {
        let mut s = draft();
        type_in(&mut s, "یک\nدو\nسه\nچهار\nپنج\nشش");
        let a = s.active.as_mut().unwrap();
        a.e.mark(0, false);
        a.e.mark(a.e.doc.len(), true);
        let bottom = a.rect.y1 - 140.;
        assert!(text_menu(&mut s, 140.).y as f32 >= bottom);
    }
    #[test]
    fn text38_menu_above_stays_anchored() {
        let mut s = draft();
        let initial = text_menu(&mut s, 0.);
        assert!(initial.y + initial.h <= 180);
        for unit in "one\ntwo\nthree\nfour\nfive\nsix".encode_utf16() {
            s.unit(unit);
            assert_eq!(text_menu(&mut s, 0.), initial);
        }
    }

    const CREAM: Color = [250, 246, 236];
    const DARK: Color = [32, 31, 30];
    fn check_new_color(last: Color, paper: Color, expected: Color) {
        let mut s = draft();
        s.command(Command::Font("Tahoma".into()), 0);
        s.command(Command::Bigger, 0);
        s.command(Command::Color(last), 0);
        type_in(&mut s, "a");
        s.active = None;
        for kind in [Kind::Down, Kind::Up] {
            s.pointer(PEN, kind, Some((60., 80.)), 20, 1., Look { paper, ..Look::default() }, (0., 0.), &[]);
        }
        type_in(&mut s, "b");
        let style = s.active.as_ref().unwrap().e.doc.style(0).unwrap();
        assert_eq!(style.face.as_ref(), "Tahoma");
        assert_eq!(style.size, 16);
        assert_eq!(style.color, expected);
    }
    #[test]
    fn text38_white_on_cream_defaults_to_black() {
        check_new_color([255; 3], CREAM, [0; 3]);
    }
    #[test]
    fn text38_black_on_dark_defaults_to_white() {
        check_new_color([0; 3], DARK, [255; 3]);
    }
    #[test]
    fn text38_readable_colors_keep_their_style() {
        for paper in [CREAM, DARK] {
            check_new_color([231, 18, 37], paper, [231, 18, 37]);
        }
        check_new_color([190; 3], CREAM, [190; 3]); // between 1.5:1 and 2:1
    }
    #[test]
    fn text397_open_and_cancel_resize_keep_the_saved_projection() {
        use nightink::editor::{CloseOutcome, Editor as Owner};
        let dir = std::env::temp_dir().join(format!("davaat-saved-extent-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut owner = Owner::open(&dir.join("notes.db"), 0).unwrap();
        let mut s = draft();
        type_in(&mut s, "saved");
        s.active.as_mut().unwrap().rect.y1 += 50.; // a taller metric on the original system
        save_target(&mut owner, &mut s);
        let item = s.active.take().unwrap().before.unwrap();
        let r = item.bounds;
        let edge = (r.x1, r.center().1);
        let move_to = (edge.0 + 26., edge.1);
        let send = |s: &mut State, kind, at, t| s.pointer(PEN, kind, Some(at), t, 1., Look::default(),
            (0., 0.), std::slice::from_ref(&item));
        send(&mut s, Kind::Down, edge, 20);
        assert_eq!(s.active.as_ref().unwrap().rect, r);
        send(&mut s, Kind::Move, move_to, 21);
        assert_eq!(s.active.as_ref().unwrap().rect.w(), r.w() + 26.);
        send(&mut s, Kind::Move, edge, 22);
        assert_eq!(s.active.as_ref().unwrap().rect, r);
        send(&mut s, Kind::Move, move_to, 23);
        s.cancel_drag();
        assert_eq!(s.active.as_ref().unwrap().rect, r);
        assert_eq!(s.active.as_ref().unwrap().before.as_ref(), Some(&item));
        assert!(!s.unsaved());
        assert!(matches!(owner.close(10), CloseOutcome::Closed(r) if r.clean()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn text38_opening_saved_low_contrast_text_keeps_its_color() {
        use nightink::editor::{CloseOutcome, Editor as Owner};
        let dir = std::env::temp_dir().join(format!("davaat-contrast-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut owner = Owner::open(&dir.join("notes.db"), 0).unwrap();
        let mut s = draft();
        s.command(Command::Color([255; 3]), 0);
        type_in(&mut s, "saved");
        save_target(&mut owner, &mut s);
        let item = s.active.take().unwrap().before.unwrap();
        let paper = Look { paper: CREAM, ..Look::default() };
        s.pointer(PEN, Kind::Down, Some(item.bounds.center()), 20, 1., paper, (0., 0.), &[item.clone()]);
        let a = s.active.as_ref().unwrap();
        assert_eq!(a.e.doc, Document::read(&item).unwrap());
        assert_eq!(a.e.next.color, [255; 3]);
        assert!(!s.unsaved());
        assert!(matches!(owner.close(10), CloseOutcome::Closed(r) if r.clean()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn menus_inside_canvas_at_multiple_dpi_sizes_and_recent_faces() {
        use crate::demo_ui::Metrics;
        let mut s = draft();
        s.command(Command::Font("Tahoma".into()), 0);
        for (dpi, w, h) in [(96, 320, 480), (144, 600, 510), (192, 2400, 1600)] {
            let g = Geometry::layout(Metrics::new(dpi), w, h, true).unwrap();
            let mut out = Chrome {
                targets: Default::default(),
                section_line: None,
                geometry: g,
                cells: vec![],
                has_bitmap: true,
            };
            for choice in [
                Command::Back,
                Command::Fonts,
                Command::Size,
                Command::Colors,
                Command::Custom,
                Command::Fine,
            ] {
                out.cells.clear();
                s.command(choice, 1);
                s.controls(&mut out, Viewport::new(1., 0.).unwrap(), &PenPalette::default());
                assert!(out.cells.len() > 1);
                let c = g.canvas;
                for b in out.cells.iter().skip(1) {
                    let r = b.rect;
                    assert!(r.x >= c.x && r.y >= c.y && r.x + r.w <= c.x + c.w && r.y + r.h <= c.y + c.h);
                    assert!(r.w >= g.metrics.px(44) && r.h >= g.metrics.px(44));
                }
                out.check_menu_layer_and_close();
            }
        }
        assert_eq!(s.fonts.first().unwrap(), "Tahoma");
        assert!(s.fonts.iter().any(|a| a == "Segoe UI"));
        assert!(text::font_patch("Tahoma", 80, 44, [255; 3], [0; 3]).is_some());
    }
    #[test]
    fn navigation_sharp_and_restored_frames_match_the_normal_draft_and_menu() {
        use crate::demo_bitmap::{GuideRows, Renderer};
        use crate::demo_ui::Metrics;
        let mut s = draft();
        type_in(&mut s, "unsaved متن");
        let geometry = Geometry::layout(Metrics::new(96), 540, 460, true).unwrap();
        let empty = || Chrome { targets: Default::default(), section_line: None, geometry,
            cells: vec![], has_bitmap: true };
        let mut sharp = empty();
        let old = Viewport::new(1., 0.).unwrap();
        let pens = PenPalette::default();
        s.controls(&mut sharp, old, &pens);
        for (scale, offset) in [(1., 80.), (1.5, 120.), (1., 0.)] {
            let view = Viewport::new(scale, offset).unwrap();
            for marked in [false, true] {
                let a = s.active.as_mut().unwrap();
                a.e.mark(1, false);
                if marked { a.e.mark(6, true); }
                let mut normal = Renderer::default();
                normal.px_per_dip = 1.;
                let mut moved = Renderer::default();
                moved.px_per_dip = 1.;
                s.overlay(&mut normal.images, normal.paper.paper, (1. / scale) as f32);
                s.sharp_overlay(&mut moved, view);
                let rows = GuideRows::default();
                normal.raster(540, 392, view, &[], None, &rows).unwrap();
                moved.raster_navigation(540, 392, old, view, &[], &rows).unwrap();
                normal.publish_prepared();
                moved.publish_prepared();
                assert!(normal.front().unwrap().bytes() == moved.front().unwrap().bytes());
                let mut expected = empty();
                s.controls(&mut expected, view, &pens);
                s.sharp_menu(&mut sharp, view, &pens);
                assert!(sharp == expected && sharp.menu_rect().is_some());
                assert!(s.unsaved());
            }
        }
    }
    #[test]
    fn navigation_hidden_ruler_never_moves_but_font_list_and_page_can_scroll() {
        use crate::ruler::Ruler;
        use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase};
        let original = Ruler::new(400., 400., 1.);
        for mut s in [draft(), State::default()] {
            let mut ruler = Some(original);
            let mut nav = Navigation::default();
            let view = Viewport::new(1., 100.).unwrap();
            if s.ruler_usable(false) { assert!(ruler.as_mut().unwrap().wheel(original.center, 240)); }
            for (time, phase, x) in [(1, TouchPhase::Down, 145.), (2, TouchPhase::Move, 100.), (3, TouchPhase::Up, 100.)] {
                let event = Touch { id: 8, finger: true, phase, point: Point { x, y: 200. }, time };
                nav.touch_with_ruler(event, view, Limits::new(400, 400, 1.), true, None, false, false,
                    ruler.as_mut().filter(|_| s.ruler_usable(false)));
            }
            assert_eq!(ruler == Some(original), s.enabled());
            assert!(!s.ruler_usable(true));
            if s.enabled() {
                assert!(s.can_navigate());
                assert!(nav.target.is_some());
                s.command(Command::Fonts, 0);
                s.pages = 3;
                assert!(s.wheel(-120));
                assert_eq!(s.page, 1);
            }
        }
    }
    #[test]
    fn navigation_narrow_show_and_resize_keep_the_draft_and_usable_menu() {
        use crate::demo_ui::Metrics;
        for dpi in [96, 144, 192] {
            let m = Metrics::new(dpi);
            let mut s = draft();
            type_in(&mut s, "private");
            let mut b = Browser::default();
            b.prepare_text();
            for width in [320, 320, 720, 320] {
                b.strip = false; // opened before or during editing
                s.reserve_canvas(&mut b, m, m.px(width));
                let geometry = b.geometry(m, m.px(width), m.px(232), false).unwrap();
                assert_eq!(b.strip, width == 320);
                let mut out = Chrome { targets: Default::default(), section_line: None, geometry,
                    cells: vec![], has_bitmap: true };
                s.controls(&mut out, Viewport::new(1., 160.).unwrap(), &PenPalette::default());
                assert!(out.menu_rect().is_some());
                assert!(out.cells.iter().any(|c| c.action == Some(Act::Text(Command::Colors))));
                assert_eq!(s.active.as_ref().unwrap().e.doc.plain(), "private");
                assert!(s.unsaved());
            }
            b.strip = false;
            State::default().reserve_canvas(&mut b, m, m.px(320));
            assert!(!b.strip);
        }
    }
    #[test]
    fn navigation_capture_or_leave_cancels_only_its_own_text_drag() {
        for start in [(46., 191.), (90., 168.), (30., 191.), (270., 191.)] {
            let mut s = draft();
            type_in(&mut s, "private");
            let original = s.active.as_ref().unwrap().rect;
            let moved = (start.0 + 26., start.1 + 4.);
            s.pointer(PEN, Kind::Down, Some(start), 10, 1., Look::default(), (0., 0.), &[]);
            s.pointer(PEN, Kind::Move, Some(moved), 11, 1., Look::default(), (0., 0.), &[]);
            assert_eq!(s.pen_id(), Some(7));
            assert!(!s.can_navigate());
            assert!(!s.cancel_pen(9));
            assert!(s.owns(PEN));
            assert!(s.cancel_pen(7));
            assert!(s.can_navigate());
            assert!(!s.owns(PEN));
            assert_eq!(s.pen_id(), None);
            s.pointer(PEN, Kind::Up, Some(moved), 12, 1., Look::default(), (0., 0.), &[]);
            let a = s.active.as_ref().unwrap();
            assert_eq!(a.rect, original);
            assert_eq!(a.e.doc.plain(), "private");
            assert!(a.e.range().is_empty());
            type_in(&mut s, "!");
            assert_eq!(s.active.as_ref().unwrap().e.doc.plain(), "private!");
        }
    }
    #[test]
    fn navigation_refused_canvas_healthy_owner_close_recovers_the_frame_not_a_discard() {
        let dir = std::env::temp_dir().join(format!("davaat-text-refused-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (mut bridge, owner) = launch(dir.join("notes.db"), 0).unwrap();
        assert!(matches!(wait(|| match bridge.poll() {
            Update::Idle => None,
            r => Some(r),
        }), Update::Open(Ok(_))));
        let port = BridgePort::opened(bridge).unwrap();
        let mut life = Life::new(port.scope().unwrap(), Viewport::new(1., 0.).unwrap(), port);
        paint(&mut life);
        let mut s = draft();
        s.scope = life.scope();
        type_in(&mut s, "keep me");
        life.resize_or_presentation_lost(); // refused canvas withdrew the writable frame
        assert!(!life.transport().owner_needs_settlement() && !life.loss_save_failed());
        assert!(!s.guard_close(true));
        assert!(!s.drive(&mut life, None));
        assert!(s.close_needs_frame(true, life.loss_save_failed()));
        assert!(!s.close_needs_frame(false, false));
        assert!(!s.close_needs_frame(true, true));
        assert!(!s.confirm_unavailable(false, || panic!("a healthy owner must save first")));
        assert!(s.unsaved() && s.close);
        assert!(!s.close_needs_frame(true, false)); // one reproof per request
        paint(&mut life);
        assert!(s.drive(&mut life, None));
        assert!(!s.take_close());
        wait(|| {
            life.drive();
            life.finish_lasso(1.);
            s.drive(&mut life, None);
            s.take_close().then_some(())
        });
        paint(&mut life);
        let frame = life.transport().scroll_frame().unwrap();
        assert_eq!(frame.text_boxes.len(), 1);
        assert_eq!(Document::read(&frame.text_boxes[0]).unwrap().plain(), "keep me");
        life.pump_before(Before { close: true, ..Default::default() });
        life.pump_after(After::default());
        let mut bridge = life.take_clean().ok().unwrap().into_bridge();
        bridge.try_close(5000).unwrap();
        assert!(matches!(wait(|| match bridge.poll() {
            Update::Idle => None,
            r => Some(r),
        }), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), nightink::demo_bridge::OwnerExit::Closed { .. }));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn navigation_offscreen_arrow_and_new_typing_reveal_the_caret() {
        let geometry = Geometry::layout(super::super::Metrics::new(96), 540, 460, true).unwrap();
        for (typing, refused) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut life = Life::new(SCOPE, Viewport::new(1., 4000.).unwrap(), crate::pump_tests::Fake::default());
            life.pump_before(Before { presented: Some(1), ..Before::default() });
            life.pump_after(After::default());
            let mut s = draft();
            type_in(&mut s, "test");
            s.active.as_mut().unwrap().dirty = false;
            s.reveal = false;
            if refused { s.pause_save(); }
            if typing {
                type_in(&mut s, " more");
                if !refused {
                    // As on a normal successful receipt, reveal on the first
                    // settled frame rather than stealing the owner's paint proof.
                    let a = s.active.as_mut().unwrap();
                    a.dirty = false;
                    a.pending = true;
                    life.text_reply = Some(Ok(None));
                }
            } else {
                assert!(s.key(37, false, false, 0));
            }
            assert!(s.drive(&mut life, Some(geometry)));
            let a = s.active.as_ref().unwrap();
            let (x, y) = a.layout.cursor(&a.e).unwrap();
            let (x, y) = life.viewport().to_view(a.rect.x0 + x, a.rect.y0 + y).unwrap();
            assert!(x >= 0. && x < 540. && y >= 0. && y < 392.);
            assert_eq!(s.unsaved(), refused);
        }
    }
    #[test]
    fn navigation_terminal_question_matrix_and_reentrant_input_fence() {
        for failed in [false, true] {
            for dirty in [false, true] {
                for close in [false, true] {
                    for (answer, destroyed) in [(Some(true), false), (Some(false), false), (None, false), (Some(true), true)] {
                        let mut life = Life::new(SCOPE, Viewport::new(1., 0.).unwrap(), crate::pump_tests::Fake::default());
                        let mut s = draft();
                        if dirty { type_in(&mut s, "private"); }
                        let allowed = if close { s.guard_close(true) } else { s.request_handoff(&mut life) };
                        assert_eq!(allowed, !dirty);
                        let mut question = DiscardPrompt::default();
                        assert_eq!(s.needs_prompt(failed), failed && dirty);
                        let shown = s.confirm_unavailable(failed, || {
                            assert!(question.begin());
                            assert!(!question.begin());
                            assert!(question.open && question.blocks(100, 101));
                            question.finish(200, answer == Some(true), destroyed)
                        });
                        assert_eq!(shown, failed && dirty);
                        assert_eq!(s.unsaved(), dirty && !(failed && answer == Some(true) && !destroyed));
                        if shown {
                            assert!(!question.open && question.blocks(170, 205) && question.blocks(200, 205));
                            assert!(!question.blocks(201, 205));
                            assert!(!s.take_close());
                            assert_eq!(life.close(), crate::demo_lifecycle::Close::Open);
                            assert!(!s.confirm_unavailable(true, || panic!("duplicate prompt")));
                        }
                    }
                }
            }
        }
    }
    fn wait<T>(mut f: impl FnMut() -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn paint(life: &mut Life<BridgePort>) {
        let q = Visible {
            scope: life.scope().unwrap(),
            generation: life.desired().unwrap(),
            width: 700,
            height: 600,
            viewport: life.viewport(),
        };
        wait(|| {
            life.drive();
            match life.transport().try_snapshot(q, |_, _| ()) {
                Snapshot::Ready(()) => Some(()),
                Snapshot::Pending => None,
                Snapshot::Rejected => panic!("text frame refused"),
            }
        });
        let tag = PaintTag {
            generation: q.generation,
            raster: q.generation,
        };
        let p = PaintProbe {
            receipt: Some(tag),
            front: Some(tag),
            damaged: false,
        };
        life.pump_before(Before::default());
        life.presentation_before(p);
        life.presentation_after(p);
        life.pump_after(After::default());
    }
    #[test]
    fn typing397_preview_precedes_save_without_starving_receipts_or_close() {
        let dir = std::env::temp_dir().join(format!("davaat-typing397-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (mut bridge, owner) = launch(dir.join("notes.db"), 0).unwrap();
        assert!(matches!(wait(|| match bridge.poll() { Update::Idle => None, r => Some(r) }), Update::Open(Ok(_))));
        let port = BridgePort::opened(bridge).unwrap();
        let mut life = Life::new(port.scope().unwrap(), Viewport::new(1., 0.).unwrap(), port);
        paint(&mut life);
        let mut s = draft();
        s.scope = life.scope();
        let start = 1000;
        for (i, unit) in "first دو".encode_utf16().enumerate() {
            s.unit_at(unit, start + i as u64);
            assert!(!s.drive_at(&mut life, None, start + i as u64));
            assert!(s.unsaved() && life.is_current() && !life.transport().owner_needs_settlement());
        }
        // Hold polling off through the due key and its successor: neither
        // letter may depend on the save reply or grant another edit receipt.
        let mut bitmap = crate::demo_bitmap::Renderer::default();
        let mut q = Visible { scope: life.scope().unwrap(), generation: life.desired().unwrap(),
            width: 700, height: 600, viewport: life.viewport() };
        let draw = |r: &mut crate::demo_bitmap::Renderer, ink: &[&crate::ink::Stroke]| {
            r.render(700, 600, Viewport::new(1., 0.).unwrap(), ink, None).unwrap();
            r.front().unwrap().bytes().to_vec()
        };
        s.visible_overlay(&mut bitmap, q.viewport, q.height);
        let Snapshot::Ready(first) = life.transport().try_snapshot(q, |_, ink| draw(&mut bitmap, ink)) else { panic!() };
        assert!(s.unit_at('م' as u16, start + 600));
        // A still-dirty window must not postpone saving indefinitely.
        assert!(s.drive_at(&mut life, None, start + 600));
        assert!(!life.is_current());
        q.generation = life.desired().unwrap();
        assert!(matches!(life.transport().try_snapshot(q, |_, _| ()), Snapshot::Pending));
        let due = s.checkpoint_preview(life.transport(), q, &mut bitmap, draw).unwrap();
        assert_ne!(first, due);
        // Requesting a replacement is not a request to redraw the displayed draft.
        for _ in 0..3 {
            assert!(s.checkpoint_preview(life.transport(), q, &mut bitmap, |_, _| ()).is_none());
            assert_eq!(bitmap.front().unwrap().bytes(), due.as_slice());
        }
        for unit in " third".encode_utf16() { s.unit_at(unit, start + 601); }
        assert!(!s.drive_at(&mut life, None, start + 601));
        let next = s.checkpoint_preview(life.transport(), q, &mut bitmap, draw).unwrap();
        assert_ne!(due, next);
        assert!(s.saving() && s.has_checkpoint() && !life.is_current() && life.transport().visible_frame(q).is_none());
        let moved = Visible { viewport: Viewport::new(1., 1.).unwrap(), ..q };
        let other = Visible { scope: Scope { activation: q.scope.activation + 1, ..q.scope }, ..q };
        for mismatch in [other, moved, Visible { width: 699, ..q }] {
            assert!(s.checkpoint_preview(life.transport(), mismatch, &mut bitmap, draw).is_none());
        }
        wait(|| {
            life.drive();
            life.finish_lasso(1.);
            s.drive_at(&mut life, None, start + 601);
            (!life.transport().owner_needs_settlement()).then_some(())
        });
        paint(&mut life);
        assert!(!s.guard_close(true));
        assert!(s.drive_at(&mut life, None, start + 601));
        wait(|| {
            life.drive();
            life.finish_lasso(1.);
            s.drive_at(&mut life, None, start + 601);
            s.take_close().then_some(())
        });
        paint(&mut life);
        let frame = life.transport().scroll_frame().unwrap();
        assert_eq!(frame.text_boxes.len(), 1);
        assert_eq!(Document::read(&frame.text_boxes[0]).unwrap().plain(), "first دوم third");
        life.pump_before(Before { close: true, ..Default::default() });
        life.pump_after(After::default());
        let mut bridge = life.take_clean().ok().unwrap().into_bridge();
        bridge.try_close(5000).unwrap();
        assert!(matches!(wait(|| match bridge.poll() { Update::Idle => None, r => Some(r) }), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), nightink::demo_bridge::OwnerExit::Closed { .. }));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn refused_first_burst(life: &mut Life<impl DesktopPort>) -> State {
        let mut s = draft();
        s.scope = life.scope();
        type_in(&mut s, "first");
        // Inject the first writer's refusal at the production receipt boundary.
        let a = s.active.as_mut().unwrap();
        a.checkpoint = life.transport().scroll_frame().map(|frame| (frame.tag, None));
        a.pending = true;
        a.dirty = false;
        life.text_reply = Some(Err(nightink::demo_bridge::Reject::Busy));
        type_in(&mut s, " دوم");
        assert!(s.drive(life, None));
        assert!(s.active.as_ref().unwrap().failed);
        s
    }
    #[test]
    fn recovery_handoff_requires_discard_even_on_a_second_press() {
        use crate::demo_lifecycle::Close;
        let mut life = Life::new(SCOPE, Viewport::new(1., 0.).unwrap(), crate::pump_tests::Fake::default());
        let mut s = refused_first_burst(&mut life);
        for _ in 0..2 {
            assert!(!s.request_handoff(&mut life));
            assert_eq!(life.close(), Close::Open);
            assert_eq!(s.active.as_ref().unwrap().e.doc.plain(), "first دوم");
            assert!(s.unsaved());
        }
        assert!(!s.guard_close(true));
        assert!(!s.take_close());
        s.command(Command::Discard, 0);
        s.drive(&mut life, None);
        assert!(!s.unsaved());
        assert!(s.request_handoff(&mut life));
        assert_eq!(life.close(), Close::OwnerHandoff);
    }
    #[test]
    fn recovery_terminal_without_reply_needs_a_separate_explicit_discard() {
        use crate::demo_lifecycle::Close;
        for close in [false, true] {
            let mut life = Life::new(SCOPE, Viewport::new(1., 0.).unwrap(), crate::pump_tests::Fake::default());
            let mut s = draft();
            type_in(&mut s, "in flight");
            let a = s.active.as_mut().unwrap();
            a.pending = true;
            a.dirty = false;
            type_in(&mut s, " plus successor");
            assert!(!s.confirm_unavailable(true, || panic!("no user exit request")));
            for discard in [false, false, true] {
                if close {
                    assert!(!s.guard_close(true));
                } else {
                    assert!(!s.request_handoff(&mut life));
                }
                assert!(s.confirm_unavailable(true, || discard));
                s.drive(&mut life, None);
                assert!(!s.take_close());
                assert_eq!(life.close(), Close::Open);
                assert!(!s.confirm_unavailable(true, || panic!("no automatic second prompt")));
                if !discard {
                    assert!(s.unsaved());
                    assert_eq!(s.active.as_ref().unwrap().e.doc.plain(), "in flight plus successor");
                }
            }
            assert!(!s.unsaved());
            assert!(s.request_handoff(&mut life));
            assert_eq!(life.close(), Close::OwnerHandoff);
        }
    }
    #[test]
    fn recovery_retry_preserves_typing_after_refusal_and_saves_once_before_handoff() {
        use crate::demo_lifecycle::Close;
        let dir = std::env::temp_dir().join(format!("davaat-text-retry-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (mut bridge, owner) = launch(dir.join("notes.db"), 0).unwrap();
        assert!(matches!(wait(|| match bridge.poll() {
            Update::Idle => None,
            r => Some(r),
        }), Update::Open(Ok(_))));
        let port = BridgePort::opened(bridge).unwrap();
        let mut life = Life::new(port.scope().unwrap(), Viewport::new(1., 0.).unwrap(), port);
        paint(&mut life);
        let mut s = refused_first_burst(&mut life);
        assert!(!s.has_checkpoint() && s.warning() && s.unsaved());
        let q = Visible { scope: life.scope().unwrap(), generation: life.desired().unwrap(),
            width: 700, height: 600, viewport: life.viewport() };
        let mut bitmap = crate::demo_bitmap::Renderer::default();
        // The rejected tag cannot back another preview. On the exact frame
        // the complete private draft is still painted and can be retried.
        assert!(s.checkpoint_preview(life.transport(), q, &mut bitmap, |_, _| ()).is_none());
        s.visible_overlay(&mut bitmap, q.viewport, q.height);
        assert_eq!(bitmap.images.len(), 1);
        let shown = bitmap.images[0].picture.clone();
        assert_eq!(s.active.as_ref().unwrap().e.doc.plain(), "first دوم");
        type_in(&mut s, " last");
        bitmap.images.clear();
        s.visible_overlay(&mut bitmap, q.viewport, q.height);
        assert_ne!(shown, bitmap.images[0].picture);
        assert_eq!(s.active.as_ref().unwrap().e.doc.plain(), "first دوم last");
        assert!(!s.request_handoff(&mut life));
        assert_eq!(life.close(), Close::Open);
        assert!(!s.drive(&mut life, None));
        assert!(!life.transport().owner_needs_settlement());
        s.command(Command::Retry, 0);
        assert!(s.drive(&mut life, None));
        assert!(!s.request_handoff(&mut life)); // waiting for durable proof
        wait(|| {
            life.drive();
            life.finish_lasso(1.);
            s.drive(&mut life, None);
            (!life.transport().owner_needs_settlement()).then_some(())
        });
        paint(&mut life);
        let frame = life.transport().scroll_frame().unwrap();
        assert_eq!(frame.text_boxes.len(), 1);
        assert_eq!(Document::read(&frame.text_boxes[0]).unwrap().plain(), "first دوم last");
        assert!(!s.unsaved());
        assert!(s.request_handoff(&mut life));
        assert_eq!(life.close(), Close::OwnerHandoff);
        let (port, ..) = life.into_owner(crate::demo_lifecycle::ExitReason::RequestedHandoff).hand_to_owner();
        let mut bridge = port.into_bridge();
        bridge.try_close(5000).unwrap();
        assert!(matches!(wait(|| match bridge.poll() {
            Update::Idle => None,
            r => Some(r),
        }), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), nightink::demo_bridge::OwnerExit::Closed { .. }));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn recovery_pending_successor_stays_paused_until_explicit_retry() {
        let mut life = Life::new(SCOPE, Viewport::new(1., 0.).unwrap(), crate::pump_tests::Fake::default());
        let mut s = draft();
        type_in(&mut s, "a");
        let a = s.active.as_mut().unwrap();
        a.pending = true;
        a.dirty = false;
        type_in(&mut s, "b");
        assert!(!s.request_handoff(&mut life));
        life.text_reply = Some(Ok(None));
        s.drive(&mut life, None);
        let a = s.active.as_ref().unwrap();
        assert!(a.failed && a.dirty && !a.pending);
        assert_eq!(a.e.doc.plain(), "ab");
        assert!(!s.request_handoff(&mut life));
        s.command(Command::Retry, 0);
        assert!(!s.active.as_ref().unwrap().failed);
    }
    #[test]
    fn recovery_submenus_consume_box_shortcuts_without_changing_text_selection_or_clipboard() {
        for menu in [Command::Size, Command::Fonts, Command::Colors, Command::Custom, Command::Fine] {
            for (key, shift) in [
                (8, false), (46, false), (88, false), (86, false), (67, false), (65, false),
                (37, false), (38, false), (39, false), (40, false), (37, true), (38, true),
                (39, true), (40, true), (89, false), (90, false), (90, true),
            ] {
                let mut s = draft();
                type_in(&mut s, "clip");
                s.key(65, true, false, 42);
                s.command(Command::Copy, 42);
                type_in(&mut s, "different");
                let a = s.active.as_mut().unwrap();
                a.e.mark(1, false);
                a.e.mark(3, true);
                a.dirty = false;
                s.command(menu.clone(), 42);
                type_in(&mut s, "32");
                let ctrl = matches!(key, 88 | 86 | 67 | 65 | 89 | 90);
                assert!(s.key(key, ctrl, shift, 42), "{menu:?} key {key}");
                let a = s.active.as_ref().unwrap();
                assert_eq!(a.e.doc.plain(), "different", "{menu:?} key {key}");
                assert_eq!((a.e.range(), a.e.caret, a.e.whole), (1..3, 3, false));
                assert!(!s.unsaved() && !s.exit && s.history.is_none());
                assert_eq!(s.clip.as_ref().unwrap().1.plain(), "clip");
                if let Menu::Size(ref digits) = s.menu {
                    assert_eq!(digits, if matches!(key, 8 | 46) { "3" } else { "32" });
                }
            }
        }
    }
    #[test]
    fn recovery_submenus_reject_both_direct_paste_paths() {
        for menu in [Command::Size, Command::Fonts, Command::Colors, Command::Custom, Command::Fine] {
            let mut s = draft();
            type_in(&mut s, "box");
            s.key(65, true, false, 42);
            s.command(Command::Copy, 42);
            s.active.as_mut().unwrap().dirty = false;
            s.command(menu.clone(), 42);
            let origin = s.active.as_ref().unwrap().rect;
            assert!(!s.accepts_paste());
            s.paste(42, None);
            s.paste(43, Some("external"));
            assert_eq!(s.active.as_ref().unwrap().e.doc.plain(), "box", "{menu:?}");
            assert_eq!(s.active.as_ref().unwrap().rect, origin);
            assert!(!s.unsaved());
            assert!(s.key(27, false, false, 42));
            assert!(s.accepts_paste());
        }
    }
    #[test]
    fn recovery_first_page_is_visible_and_hit_testable_even_offscreen_at_minimum_sizes() {
        use crate::demo_ui::{Metrics, paint::PanelPaint};
        for dpi in [96, 144, 192] {
            let m = Metrics::new(dpi);
            let (w, h) = m.min_client();
            for height in [h, m.px(180)] {
                for strip in [false, true] {
                    for scroll in [150., 5000.] {
                        let geometry = Geometry::layout(m, w, height, strip).unwrap();
                        let mut out = Chrome {
                            targets: Default::default(),
                            section_line: None,
                            geometry,
                            cells: vec![],
                            has_bitmap: true,
                        };
                        let mut s = draft();
                        s.command(Command::Fonts, 0);
                        s.page = 3;
                        s.pages = 4;
                        s.active.as_mut().unwrap().failed = true;
                        let view = Viewport::new(1., scroll).unwrap();
                        s.controls(&mut out, view, &PenPalette::default());
                        let proof = PanelPaint::default();
                        proof.presented_commands(&out, || 1000);
                        let c = geometry.canvas;
                        for cmd in [Command::Retry, Command::Discard] {
                            let id = out.cells.iter().position(|b| b.action == Some(Act::Text(cmd.clone())))
                                .unwrap_or_else(|| panic!("missing {cmd:?} {dpi} {c:?} {scroll}"));
                            let r = out.cells[id].rect;
                            assert!(r.x >= c.x && r.y >= c.y && r.x + r.w <= c.x + c.w && r.y + r.h <= c.y + c.h);
                            assert!(r.w >= m.px(44) && r.h >= m.px(44));
                            let (x, y) = (f64::from(r.x + r.w / 2), f64::from(r.y + r.h / 2));
                            assert!(proof.menu_input(x, y, false, 2000));
                            assert_eq!(proof.command_hit(&out, x, y, Some(2000), || 2000), Some(id));
                            assert!(out.command(id) == Some(Act::Text(cmd)));
                        }
                        assert_eq!((s.page, s.pages), (0, 1));
                        out.check_menu_layer_and_close();
                    }
                }
            }
        }
    }
    #[test]
    fn second_typing_burst_waits_for_durable_preimage_and_close_waits_for_both() {
        let dir = std::env::temp_dir().join(format!("davaat-text-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (mut bridge, owner) = launch(dir.join("notes.db"), 0).unwrap();
        let up = wait(|| match bridge.poll() {
            Update::Idle => None,
            r => Some(r),
        });
        assert!(matches!(up, Update::Open(Ok(_))));
        let port = BridgePort::opened(bridge).unwrap();
        let scope = port.scope().unwrap();
        let mut life = Life::new(scope, Viewport::new(1., 0.).unwrap(), port);
        paint(&mut life);
        let mut s = draft();
        s.scope = Some(scope);
        type_in(&mut s, "hello ");
        assert!(s.drive(&mut life, None));
        type_in(&mut s, "سلام");
        assert!(!s.guard_close(true));
        for _ in 0..2 {
            wait(|| {
                life.drive();
                life.finish_lasso(1.);
                s.drive(&mut life, None);
                (!life.transport().owner_needs_settlement()).then_some(())
            });
            paint(&mut life);
            s.drive(&mut life, None);
        }
        assert!(!s.enabled());
        assert!(s.take_close());
        let f = life.transport().scroll_frame().unwrap();
        assert!(f.ink.is_empty());
        assert_eq!(f.images.len(), 1);
        assert_eq!(f.text_boxes.len(), 1);
        assert_eq!(Document::read(&f.text_boxes[0]).unwrap().plain(), "hello سلام");
        assert!(f
            .lasso(&[(0., 0.), (500., 0.), (500., 500.), (0., 500.)])
            .is_none());
        life.pump_before(Before {
            close: true,
            ..Default::default()
        });
        life.pump_after(After::default());
        wait(|| {
            life.drive();
            (!life.transport().owner_needs_settlement()).then_some(())
        });
        let mut b = life.take_clean().ok().unwrap().into_bridge();
        b.try_close(5000).unwrap();
        assert!(matches!(
            wait(|| match b.poll() {
                Update::Idle => None,
                r => Some(r),
            }),
            Update::Quit(Quit::Clean)
        ));
        assert!(
            matches!(owner.join().unwrap(),nightink::demo_bridge::OwnerExit::Closed{recovery,contact:None,..} if recovery.clean())
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}

/// The desktop, unlike the platform-free nightink dependency, enables the
/// typed GDI bindings. No new DLL, window DC or on-screen text drawing here.
#[cfg(all(windows, feature = "nightink_demo"))]
pub(crate) mod gdi {
    use nightink::page_edit::text::{self, FontCanvas};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{COLORREF, LPARAM, SIZE};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW, DeleteDC, DeleteObject, EnumFontFamiliesExW,
        ExtTextOutW, GdiFlush, GetGlyphIndicesW, GetTextExtentExPointW, GetTextFaceW, SelectObject, SetBkMode, SetTextColor,
        ANTIALIASED_QUALITY, ARABIC_CHARSET, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLR_INVALID, DEFAULT_CHARSET, DIB_RGB_COLORS,
        ETO_OPTIONS, ETO_RTLREADING, FW_NORMAL, GDI_ERROR, GGI_MARK_NONEXISTING_GLYPHS, HBITMAP, HDC, HFONT,
        HGDIOBJ, LOGFONTW, TEXTMETRICW, TRANSPARENT,
    };

    pub(crate) fn install() {
        text::install(families, Dib::create);
    }

    unsafe extern "system" fn collect(
        font: *const LOGFONTW,
        _metrics: *const TEXTMETRICW,
        _kind: u32,
        param: LPARAM,
    ) -> i32 {
        // EnumFontFamiliesExW supplies a LOGFONTW prefix and calls us
        // synchronously; the Vec is owned by families() for the entire call.
        let name = unsafe { &(*font).lfFaceName };
        let n = name.iter().position(|&x| x == 0).unwrap_or(name.len());
        if let Ok(s) = String::from_utf16(&name[..n]) {
            unsafe { &mut *(param.0 as *mut Vec<String>) }.push(s);
        }
        1
    }
    fn families() -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        unsafe {
            let dc = CreateCompatibleDC(None);
            if !dc.is_invalid() {
                for charset in [DEFAULT_CHARSET, ARABIC_CHARSET] {
                    let query = LOGFONTW { lfCharSet: charset, ..Default::default() };
                    EnumFontFamiliesExW(dc, &query, Some(collect),
                        LPARAM(std::ptr::from_mut(&mut names) as isize), 0);
                }
                let _ = DeleteDC(dc);
            }
        }
        let unstoreable = names.iter().filter(|s| s.encode_utf16().count() >= 32)
            .collect::<std::collections::HashSet<_>>().len();
        if unstoreable != 0 { eprintln!("Text fonts: {unstoreable} family names exceed the face-name limit."); }
        names
    }
    struct Dib {
        dc: HDC,
        bitmap: HBITMAP,
        old_bitmap: HGDIOBJ,
        bits: *mut u32,
        count: usize,
        font: HFONT,
        old_font: HGDIOBJ,
        face: String,
        em: i32,
        weight: u16,
    }
    impl Drop for Dib {
        fn drop(&mut self) {
            unsafe {
                if !self.old_font.is_invalid() {
                    SelectObject(self.dc, self.old_font);
                }
                if !self.old_bitmap.is_invalid() {
                    SelectObject(self.dc, self.old_bitmap);
                }
                let _ = DeleteDC(self.dc);
                if !self.bitmap.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
                }
                if !self.font.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.font.0));
                }
            }
        }
    }
    impl Dib {
        fn create(w: usize, h: usize) -> Option<Box<dyn FontCanvas>> {
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: i32::try_from(w).ok()?,
                    biHeight: -i32::try_from(h).ok()?,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let count = w.checked_mul(h)?;
            unsafe {
                let dc = CreateCompatibleDC(None);
                if dc.is_invalid() {
                    return None;
                }
                let mut c = Self {
                    dc,
                    bitmap: HBITMAP::default(),
                    old_bitmap: HGDIOBJ::default(),
                    bits: std::ptr::null_mut(),
                    count,
                    font: HFONT::default(),
                    old_font: HGDIOBJ::default(),
                    face: String::new(),
                    em: 0,
                    weight: 0,
                };
                let mut bits = std::ptr::null_mut();
                c.bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
                if c.bitmap.is_invalid() || bits.is_null() {
                    return None;
                }
                c.bits = bits.cast();
                c.old_bitmap = SelectObject(dc, HGDIOBJ(c.bitmap.0));
                if c.old_bitmap.is_invalid() || SetBkMode(dc, TRANSPARENT) == 0 {
                    return None;
                }
                Some(Box::new(c))
            }
        }
    }
    impl FontCanvas for Dib {
        fn select(&mut self, face: &str, size: u8) -> Option<()> {
            self.select_weight(face, size, FW_NORMAL.0 as u16)
        }
        fn select_weight(&mut self, face: &str, size: u8, weight: u16) -> Option<()> {
            // Layout is always 144 dpi; painting may select a larger em.
            self.select_pixels(face, 2 * i32::from(size), weight)
        }
        fn select_pixels(&mut self, face: &str, em: i32, weight: u16) -> Option<()> {
            if self.face == face && self.em == em && self.weight == weight {
                return Some(());
            }
            let mut query = LOGFONTW {
                lfHeight: em.checked_neg()?,
                lfWeight: i32::from(weight),
                lfCharSet: DEFAULT_CHARSET,
                lfQuality: ANTIALIASED_QUALITY,
                ..Default::default()
            };
            for (dst, src) in query.lfFaceName.iter_mut().zip(face.encode_utf16()) {
                *dst = src;
            }
            // The font mapper may silently supply an unrelated face. Query the
            // selected name while the handle is in the DC, rather than confusing
            // the substitute's coverage with that of the requested family.
            for charset in [DEFAULT_CHARSET, ARABIC_CHARSET] {
                query.lfCharSet = charset;
                unsafe {
                    let font = CreateFontIndirectW(&query);
                    if font.is_invalid() { continue; }
                    let old = SelectObject(self.dc, HGDIOBJ(font.0));
                    if old.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(font.0));
                        continue;
                    }
                    let mut name = [0; 32];
                    let got = GetTextFaceW(self.dc, Some(&mut name));
                    let n = name.iter().position(|&x| x == 0).unwrap_or(name.len());
                    let matches = got > 0 && String::from_utf16(&name[..n]).is_ok_and(|actual|
                        actual.eq_ignore_ascii_case(face) || actual.to_lowercase() == face.to_lowercase());
                    if !matches {
                        let _ = SelectObject(self.dc, old);
                        let _ = DeleteObject(HGDIOBJ(font.0));
                        continue;
                    }
                    if self.font.is_invalid() { self.old_font = old; }
                    else { let _ = DeleteObject(HGDIOBJ(self.font.0)); }
                    self.font = font;
                }
                self.face.clear();
                self.face.push_str(face);
                self.em = em;
                self.weight = weight;
                return Some(());
            }
            None
        }
        fn covers(&self, units: &[u16]) -> Option<bool> {
            Some(self.glyph_coverage(units)?.iter().all(|&ok| ok))
        }
        fn glyph_coverage(&self, units: &[u16]) -> Option<Vec<bool>> {
            let mut glyphs = vec![u16::MAX; units.len()];
            let n = unsafe {
                GetGlyphIndicesW(
                    self.dc,
                    PCWSTR(units.as_ptr()),
                    units.len() as i32,
                    glyphs.as_mut_ptr(),
                    GGI_MARK_NONEXISTING_GLYPHS,
                )
            };
            (n != GDI_ERROR as u32).then(|| glyphs.into_iter().map(|g| g != u16::MAX).collect())
        }
        fn cumulative(&self, units: &[u16]) -> Option<Vec<i32>> { Some(self.extent(units)?.0) }
        fn extent(&self, units: &[u16]) -> Option<(Vec<i32>, i32)> {
            // Ask for all cumulative distances together. Separately measuring
            // prefixes would reshape the last Persian letter at every caret.
            let mut dx = vec![0; units.len()];
            let mut fitted = 0;
            let mut size = SIZE::default();
            let ok = unsafe {
                GetTextExtentExPointW(
                    self.dc,
                    PCWSTR(units.as_ptr()),
                    units.len() as i32,
                    i32::MAX,
                    Some(&mut fitted),
                    Some(dx.as_mut_ptr()),
                    &mut size,
                )
            };
            (ok.as_bool() && fitted == units.len() as i32).then_some((dx, size.cy))
        }
        fn paint(&mut self, units: &[u16], right: bool, x: i32, y: i32, [r, g, b]: [u8; 3]) -> Option<()> {
            let flags = if right { ETO_RTLREADING } else { ETO_OPTIONS(0) };
            unsafe {
                if SetTextColor(self.dc, COLORREF(u32::from_le_bytes([r, g, b, 0]))).0 == CLR_INVALID {
                    return None;
                }
                // Default TA_LEFT|TA_TOP DC. Supply logical Unicode, not glyphs
                // or manual advances: GDI retains its script shaping and linking.
                ExtTextOutW(
                    self.dc,
                    x,
                    y,
                    flags,
                    None,
                    PCWSTR(units.as_ptr()),
                    units.len() as u32,
                    None,
                )
                .as_bool()
                .then_some(())
            }
        }
        fn pixels(&mut self) -> Option<&mut [u32]> {
            unsafe {
                if !GdiFlush().as_bool() {
                    return None;
                }
                // This private 32-bit top-down DIB has exactly count contiguous
                // pixels. The borrow prevents painting while CPU access is live.
                Some(std::slice::from_raw_parts_mut(self.bits, self.count))
            }
        }
    }
}

pub(crate) fn retained_down(painted: &super::paint::PanelPaint, probe: crate::demo_lifecycle::PaintProbe,
    key: crate::guide_paint::GuideKey, shown: Option<u64>) -> bool {
    key.tag.generation == key.view.generation && painted.permits(probe, key.tag, shown)
}


pub(crate) fn text_basis<'a, P: DesktopPort>(life: &'a mut Life<P>,
    painted: &super::paint::PanelPaint, probe: crate::demo_lifecycle::PaintProbe,
    key: crate::guide_paint::GuideKey, exact_front: bool) -> Option<&'a nightink::demo_bridge::Frame> {
    if !exact_front || !retained_down(painted, probe, key, life.shown())
        || life.scope() != Some(key.view.scope) || life.viewport() != key.view.viewport
        || !life.idle_for_library() || life.transport().has_unverified_ink() { return None; }
    life.transport().visible_frame(key.view)
}

const OPEN_FAILED: &str = "Text box could not open. Try again.";
const OUTSIDE: &str = "Outside page. Try Infinite.";
fn available_height(g: Geometry, pane: Option<Box2>, expected: bool) -> i32 {
    let c = g.canvas;
    if let Some(b) = pane { return (b.y - c.y - g.metrics.px(24)).clamp(0, c.h); }
    if expected { (f64::from(c.h) * 0.45).floor() as i32 } else { c.h }
}

const MOVE_STRIP_DIP: f32 = 20.;

// Search the first gap in one sorted column of visible bounds. Never scan hidden pages.
fn initial_rect(view: crate::demo_adapter::Visible, pt: f32, right: bool,
    limits: Rect, heading: Option<Rect>, occupied: impl Iterator<Item=Rect>) -> Option<Rect> {
    let v = view.viewport;
    let (left, top) = v.to_page(0., 0.).ok()?;
    let (end, bottom) = v.to_page(view.width.into(), view.height.into()).ok()?;
    let w = (320. * pt).min(end-left).min(limits.w()).clamp(54., text::MAX_WIDTH);
    let h = 44. * pt;
    let x = if right { end - 60.*pt - w } else { left + 60.*pt };
    let x = x.clamp(left, (end-w).max(left)).clamp(limits.x0, (limits.x1-w).max(limits.x0));
    // The preview extends above the actual document rectangle. Allow for its
    // handle even when only the handle (not the caret row) would hit a mark.
    let gap = 4. * pt;
    let clearance = MOVE_STRIP_DIP * pt + gap;
    let mut y = top + clearance;
    let in_column = |r: &Rect| r.x0 <= x+w && r.x1 >= x;
    let heading = heading.filter(in_column);
    let mut covered: Vec<_> = heading.into_iter().chain(occupied.filter(in_column))
        .filter(|r| r.y1 + clearance > y).collect();
    covered.sort_unstable_by(|a,b| a.y0.total_cmp(&b.y0));
    for r in covered {
        if r.y0 >= y + h + gap { break; }
        y = y.max(r.y1 + clearance);
    }
    if y + h > top + 0.45*(bottom-top) {
        y = top + 0.25*(bottom-top);
        // On a short or full page, still leave the clock accessible.
        if let Some(r) = heading.filter(|r| r.y0 < y + h + gap) { y = y.max(r.y1 + clearance); }
    }
    Some(Rect::new((x,y),(x+w,y+h)))
}
impl State {
    pub(crate) fn occlusion(&mut self, pane: Option<Box2>, expected: bool) {
        if self.pane != pane || self.expected != expected {
            self.pane = pane;
            self.expected = expected;
            self.reveal |= pane.is_some() || expected;
        }
    }
    pub(crate) fn prompt(&self) -> bool {
        self.immediate && self.active.as_ref().is_some_and(|a| a.before.is_none() && !a.dirty && !a.pending && a.e.doc.is_empty())
    }
    pub(crate) fn open_empty(&mut self, view: crate::demo_adapter::Visible, frame: &nightink::demo_bridge::Frame,
        g: Geometry, avoid: Option<Rect>) -> Result<(), &'static str> {
        if self.enabled() || self.unsaved() { return Err(OPEN_FAILED); }
        let pt = (g.metrics.page_scale() * 0.75 / view.viewport.scale()) as f32;
        let limits = frame.paper.start.item_bounds(frame.edit_min());
        let occupied = frame.images.iter().map(|p| p.rect)
            .chain(frame.text_boxes.iter().map(|i| i.bounds))
            .chain(frame.ink.iter().map(|i| nightink::model::ink_bounds(i.stroke())));
        let r = initial_rect(view, pt, frame.paper.start.right(), limits, avoid, occupied).ok_or(OUTSIDE)?;
        let a = self.blank(r, frame.paper, limits, pt)?;
        self.start(view.scope);
        self.active = Some(a);
        self.immediate = true;
        self.reveal = true;
        Ok(())
    }
    fn blank(&self, r: Rect, paper: Look, limits: Rect, pt: f32) -> Result<Active, &'static str> {
        let mut e = Editor::default();
        e.doc.right = paper.start.right();
        e.next = self.initial_style(paper.paper);
        let mut a = Active::checked(e, r, None, limits)?;
        a.rect = fit_box(r, limits, None).ok_or(OUTSIDE)?;
        a.anchor = a.rect;
        a.layout.preview(&a.e, a.rect, paper.paper, pt).ok_or(OPEN_FAILED)?;
        Ok(a)
    }
    pub(crate) fn hits(frame: &nightink::demo_bridge::Frame, p: Point) -> bool {
        frame.text_boxes.iter().any(|i| projected_rect(i, &frame.images).has(p.0,p.1))
    }
    // Taps do not manufacture a mouse/pen Down or borrow its capture. A fresh
    // draft can relocate; a saved item uses the exact owner preimage instead.
    pub(crate) fn tap(&mut self, scope: Scope, frame: &nightink::demo_bridge::Frame,
        p: Point, time: u32, pt: f32) -> Result<(), &'static str> {
        if self.exit || self.drag.is_some() || self.warning() { return Err(OPEN_FAILED); }
        self.end_insertion();
        let limits = frame.paper.start.item_bounds(frame.edit_min());
        if self.active.is_none() || self.prompt() {
            if let Some(item) = frame.text_boxes.iter().filter(|i| projected_rect(i, &frame.images).has(p.0,p.1)).max_by_key(|i| (i.z,i.id)) {
                let doc = Document::read(item).ok_or(OPEN_FAILED)?;
                let a = Active::checked(Editor::open(doc), item.bounds, Some((item.clone(), frame.legacy_text)), limits)?;
                a.layout.preview(&a.e, a.rect, frame.paper.paper, pt).ok_or(OPEN_FAILED)?;
                self.start(scope);
                self.active = Some(a);
            } else if let Some(a) = &self.active {
                let x = if frame.paper.start.right() { p.0-a.rect.w() } else { p.0 };
                let r = Rect::new((x,p.1), (x+a.rect.w(),p.1+a.rect.h()));
                self.active = Some(self.blank(r, frame.paper, limits, pt)?);
                self.reveal = true;
                return Ok(());
            } else { return Err(OPEN_FAILED); }
        }
        let a = self.active.as_mut().ok_or(OPEN_FAILED)?;
        if !a.rect.has(p.0,p.1) { self.finish(); return Ok(()); }
        if self.last_tap.take().is_some_and(|(t,q)| time.wrapping_sub(t) < 400 && (p.0-q.0).hypot(p.1-q.1) < 6.*pt) {
            let pos = a.at(p);
            a.e.select_word(pos);
        } else {
            a.layout.place(&mut a.e, p.0-a.rect.x0, p.1-a.rect.y0, false);
            self.last_tap = Some((time,p));
        }
        self.reveal = true;
        Ok(())
    }
}
