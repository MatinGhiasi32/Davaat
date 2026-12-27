//! The shell and the offline owner tests share these admission decisions.
//! None of them cancels ink. A browser repaint is never a presentation loss.
use super::{browser::Browser, Act, Geometry, History, Metrics, Status};
use crate::demo_adapter::DesktopPort;
use crate::demo_lifecycle::{Hold, Life};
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

    pub(crate) fn can_change<P: DesktopPort>(&self, life: &mut Life<P>) -> bool {
        !self.action_pending && !busy(life)
    }

    /// Check before touching the form, selection, contact or paint generation.
    pub(crate) fn escape<P: DesktopPort>(&mut self, life: &mut Life<P>) -> bool {
        if life.cancel_shape_drag() { return true; }
        if !self.can_change(life) {
            return false;
        }
        if let Some(cancel) = self.dismissal() {
            let preserve = self.pen_open() || matches!(cancel, Act::CloseShapes | Act::CloseExport | Act::CloseFind);
            self.route(cancel, false, None);
            if !preserve { self.status = Status::default(); }
            return true;
        }
        let selected = life.selection.is_some() || life.lasso.selected;
        life.acknowledge_cancel();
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
        if auto {
            self.strip = !controls_only && m.strip_for(w, self.prefer_strip);
        }
        if self.shelf.page_editor() && w < m.px(1000) {
            self.close_shelf();
        }
        if controls_only
            || self.shelf.tools
            || self.form.is_some() && !self.pen_open()
            || self.shelf.editing()
            || self.shelf.open
            || self.shelf.moving.is_some()
            || self.moving.is_some()
        {
            self.strip = false;
        }
        if controls_only { self.shelf.search = None; }
        if self.shelf.search.is_none() && !Geometry::fits_lists(m, w, h) && self.form.is_none() && self.shelf.moving.is_none() {
            self.compact_fallback();
        }
    }
}

pub(crate) fn normal_view(g: Geometry, scale: f64) -> Viewport {
    let normal = Viewport::new(scale, 0.).expect("valid DPI scale");
    Limits::new(g.canvas.w, g.canvas.h, scale).with_shelf(g.canvas.x).reframe(normal, 0)
}
