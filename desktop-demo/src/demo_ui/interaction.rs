//! The shell and the offline owner tests share these admission decisions.
//! None of them cancels ink. A browser repaint is never a presentation loss.
use super::{browser::Browser, Act, Geometry, History, Metrics, Status};
use crate::demo_adapter::DesktopPort;
use crate::demo_lifecycle::{Hold, Life, SAVE_UNCONFIRMED, TitleAdvice};
use crate::demo_view::Viewport;
use crate::view_navigation::Limits;

pub(crate) fn busy<P: DesktopPort>(life: &mut Life<P>) -> bool {
    life.bound().is_some()
        || life.pending().is_some()
        || life.accepted().next().is_some()
        || life.has_local_overlay()
        || life.transport().has_unverified_ink()
}

pub(crate) fn pen_shortcut(key: usize, shift: bool) -> Option<Act> {
    match u8::try_from(key).ok()? {
        b'Z' => Some(Act::History(History::Undo)),
        b'Y' => Some(Act::History(History::Redo)),
        b'V' if !shift => Some(Act::PasteInk),
        b'C' if !shift => Some(Act::CopyInk),
        b'X' if !shift => Some(Act::CutInk),
        _ => None,
    }
}

impl Browser {
    /// A clean exit can stage one edit against the painted page. Only the pump
    /// may offer it. Retiring that frame before enqueue also cancels a Full retry.
    pub(crate) fn finish_pen_redraw<P: DesktopPort>(&mut self, life: &Life<P>) -> bool {
        if life.pending().is_some_and(|p| p.hold == Hold::Retryable) { return false; }
        std::mem::take(&mut self.pen_redraw)
    }

    pub(crate) fn finish_room<P: DesktopPort>(&mut self, life: &mut Life<P>) -> bool {
        use crate::demo_lifecycle::{PAGE_FULL, ROOM_FULL, ROOM_UNSAFE};
        if !life.take_room_reply() { return false; }
        self.status = match life.transport().save_warning() {
            Some(ROOM_FULL) => Status::Brief { title: ROOM_FULL, panel: "Too much writing below" },
            Some(ROOM_UNSAFE) => Status::Brief { title: ROOM_UNSAFE, panel: "Cannot move this safely" },
            Some(PAGE_FULL) => Status::Brief { title: PAGE_FULL, panel: "Page cannot get longer" },
            _ => Status::default(),
        };
        true
    }

    pub(crate) fn can_change<P: DesktopPort>(&self, life: &mut Life<P>) -> bool {
        !self.action_pending && !busy(life)
    }

    #[cfg(test)]
    pub(crate) fn escape<P: DesktopPort>(&mut self, life: &mut Life<P>) -> bool {
        let mut terminal = false;
        self.route_escape(life, &mut terminal)
    }

    pub(crate) fn route_escape<P: DesktopPort>(&mut self, life: &mut Life<P>, terminal: &mut bool) -> bool {
        *terminal = false;
        if life.cancel_room_pull() || life.cancel_shape_drag() { return true; }
        if self.transferring() && life.loss_needs_ack() {
            if self.can_change(life) {
                if let Some(menu @ (Act::CloseOverview | Act::ClosePaper | Act::CloseShapes | Act::CloseExport)) = self.dismissal() {
                    self.route(menu, false, None);
                    return true;
                }
            }
            *terminal = self.loss_route(life).is_some();
            return false;
        }
        if self.transferring() {
            if busy(life) || life.save_failed() || life.lost_strokes() != 0
                || life.close() != crate::demo_lifecycle::Close::Open { return false; }
            if let Some(cancel) = self.dismissal().filter(|a| self.cancel_backup(a)) {
                self.route(cancel, false, None);
                return true;
            }
            return false;
        }
        if !self.can_change(life) {
            return false;
        }
        if let Some(cancel) = self.dismissal() {
            let preserve = self.pen_open() || matches!(cancel, Act::CloseShapes | Act::CloseExport | Act::ClosePaper | Act::CloseOverview | Act::CloseFind);
            self.route(cancel, false, None);
            if !preserve { self.status = Status::default(); }
            return true;
        }
        if life.loss_needs_ack() {
            *terminal = true;
            return false;
        }
        let selected = life.selection.is_some() || life.lasso.selected;
        life.cancel_without_ack();
        selected
    }

    /// Once the page has been refused, give up extra area only if this
    /// actually reduces the raster. A 280-DIP shelf can displace the 240-DIP
    /// list; changing `listed` in that state does not help.
    pub(crate) fn shrink_canvas(&mut self, g: Geometry) -> bool {
        if g.panel.w != 0 {
            return false;
        }
        let Some(next) = Geometry::with_list(g.metrics, g.client().w, g.client().h, false, true) else { return false };
        let area = |g: Geometry| i64::from(g.canvas.w) * i64::from(g.canvas.h);
        if area(next) >= area(g) {
            return false;
        }
        self.close_shelf();
        self.strip = false;
        self.listed = Some(true);
        true
    }

    /// A width/DPI change may choose the automatic strip, but cannot cover
    /// the editor that still receives text or remove a Move cancellation.
    pub(crate) fn fit_client(&mut self, m: Metrics, w: i32, h: i32, auto: bool, controls_only: bool) {
        if let Some(panel) = &mut self.shelf.backups { panel.fit(m, w, h, auto, controls_only); }
        if auto {
            self.strip = !controls_only && m.strip_for(w, self.prefer_strip);
        }
        if self.shelf.page_editor() && w < m.px(1000) {
            self.close_shelf();
        }
        if controls_only
            || self.shelf.tools
            || self.shelf.backups.is_some()
            || self.form.is_some() && !self.pen_open()
            || self.shelf.editing()
            || self.shelf.open
            || self.shelf.moving.is_some()
            || self.moving.is_some()
        {
            self.strip = false;
        }
        if controls_only { self.shelf.search = None; }
        if self.shelf.search.is_none() && self.shelf.backups.is_none() && !Geometry::fits_lists(m, w, h) && self.form.is_none() && self.shelf.moving.is_none() {
            self.compact_fallback();
        }
    }
}

pub(crate) fn normal_view(g: Geometry, scale: f64) -> Viewport {
    let normal = Viewport::new(scale, 0.).expect("valid DPI scale");
    Limits::new(g.canvas.w, g.canvas.h, scale).with_shelf(g.canvas.x).reframe(normal, 0)
}

impl Browser {
    // Keep typed uncertainty and the warning together. Escape eligibility still comes from the shell.
    pub(crate) fn library_caption(&self, escape: bool) -> (&str, TitleAdvice) {
        let library_uncertain = matches!(self.status, Status::Uncertain) || matches!(self.query_status, Status::Uncertain);
        let text = if library_uncertain { SAVE_UNCONFIRMED }
            else if !self.restore_message.is_empty() { self.restore_message.as_str() }
            else if self.action_pending { "" }
            else { self.list.title_status(self.display_status().text(), self.query_status.text(), self.strip) };
        (text, TitleAdvice { escape, library_uncertain })
    }

    // Freeze the loss and operation context at layout, never at hit lookup.
    // After save recovery, bind a freshly laid-out scene: failure suppressed the original text and mode cue.
    pub(crate) fn bind_loss(&self, scene: &mut super::Chrome, life: &Life<impl DesktopPort>) {
        scene.targets.ok = None;
        let Some(cell) = scene.cells.first_mut() else { return };
        let Some(Act::Acknowledge(n)) = cell.action.as_ref() else { return };
        let n = *n;
        if n == 0 || n != life.lost_strokes() || cell.role != super::Role::Loss { return; }
        if let (Some(id), Some(paused)) = (life.settled_loss(), self.ok_run()) {
            scene.targets.ok = Some(crate::demo_lifecycle::OkTarget { id, paused, revision: self.revision });
        }
        let why = match life.refusal() {
            Some(crate::demo_lifecycle::Notice::RasterLimit) => Some("Too much ink here."),
            Some(crate::demo_lifecycle::Notice::RasterUnverified) => Some("Could not check it."),
            _ => None,
        };
        // Ordinary loss keeps its familiar artwork through another stroke and a healthy save.
        // A missing target alone is not evidence that saving failed.
        let failed = life.loss_save_failed() || matches!(self.status, Status::Uncertain)
            || matches!(self.query_status, Status::Uncertain);
        let closing = life.close() != crate::demo_lifecycle::Close::Open;
        let special = failed || closing || why.is_some();
        cell.hide_loss_ok = special && scene.targets.ok.is_none();
        if !special { return; }
        cell.subtitle = None;
        if scene.geometry.band.w < scene.geometry.metrics.px(520) { return; }
        let noun = if n == 1 { "stroke" } else { "strokes" };
        cell.text = format!("{n} {noun} not saved.");
        if failed { return; }
        if closing {
            if scene.targets.ok.is_some() { cell.text.push_str(" Tap OK to close."); }
        } else if let Some(why) = why {
            cell.text.push(' ');
            cell.text.push_str(why);
            if scene.targets.ok.is_some() { cell.text.push_str(" Tap OK."); }
        }
    }

    pub(crate) fn live_ok_version(&self, life: &mut Life<impl DesktopPort>) -> bool {
        let Some(s) = life.scope() else { return false };
        let port = life.transport();
        port.scope() == Some(s) && port.library_version().is_some_and(|v| {
            self.activation() == Some(v.scope) && self.revision == v.revision
                && s.session == v.scope.opening && s.library == v.scope.opening
                && s.activation == v.scope.activation
                && v.scope.page.and_then(|p| u64::try_from(p).ok()) == Some(s.page)
        })
    }

    pub(crate) fn finish_ok(&mut self, life: &mut Life<impl DesktopPort>,
        scene: &super::Chrome, proof: &super::paint::PanelPaint, probe: crate::demo_lifecycle::PaintProbe,
        hit: crate::demo_lifecycle::PaintHit, queued: u32, now: u64) -> bool {
        let Some((ok, _)) = hit.ok else { return false };
        if !proof.permits(probe, hit.tag, life.shown()) || !proof.ok_ready(scene, hit, queued, now)
            || !life.ok_current(hit) || self.stage_command(scene, hit, life) != Some(Act::Acknowledge(hit.lost))
        { return false; }
        if ok.paused.is_some() { self.pause_backup(); }
        life.consume_loss(ok.id)
    }
}
