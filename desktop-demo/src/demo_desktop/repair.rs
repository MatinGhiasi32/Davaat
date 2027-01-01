//! Synchronous replacement of only the changed, non-canvas rectangles.
use super::*;

impl<P: DesktopPort> Shell<P> {
    // Same exact bitmap, generation, viewport and owner revision. Reuse is
    // disallowed for navigation, pending owner actions, recovery or damage.
    // The caller already cancelled a possible touch tap; a held mouse/pen
    // control also rules this out. No dispatch or input pump inside this path.
    pub(super) fn repair_controls(&mut self, hwnd: HWND, pdf_only: bool) -> bool {
        self.repair(hwnd, pdf_only, false)
    }

    // Only the admitted row gesture may repair a column during its own
    // binding. Keep the same page, owner revision, geometry and frame tag.
    pub(super) fn repair_rows(&mut self, hwnd: HWND) -> bool {
        self.repair(hwnd, false, true)
    }

    fn repair(&mut self, hwnd: HWND, pdf_only: bool, rows: bool) -> bool {
        if self.dirty
            || self.browser.action_pending
            || self.controls_only()
            || self.life.bound().is_some() && !(rows && self.life.bound_to_control())
            || navigation::preview_visible()
            || unsafe { GetUpdateRect(hwnd, None, false) }.as_bool()
        {
            return false;
        }
        let Some(g) = self.geometry else { return false };
        if self.browser.geometry(g.metrics, g.client().w, g.client().h, false) != Some(g) {
            return false;
        }
        let Some(frame) = CB.with(|cb| cb.front.get()) else { return false };
        // A read-only owner query must not hide a waiting PDF notice. This
        // only permits same-layout control pixels on an already-proved base;
        // never settle ink here, grant an edit, or mint a new page receipt.
        let notice = (pdf_only || rows) && self.life.is_current() && self.life.shown() == Some(frame.tag.generation)
            && self.life.lost_strokes() == 0 && self.life.close() == Close::Open
            && !self.life.has_local_overlay() && !self.life.transport().has_unverified_ink();
        if frame.preview || frame.controls_only || !frame.authoritative || !notice && !self.life.can_toggle_panel(frame.tag) {
            return false;
        }
        let Some(version) = self.life.transport().library_version() else { return false };
        if version.revision != self.browser.revision {
            return false;
        }
        if self.browser.measured != Some(g.metrics) {
            let Ok(widths) = panel::measure(
                hwnd,
                g.metrics,
                &Lists::from_owner(&self.browser.lists),
                self.browser.position.as_ref(),
            ) else {
                return false;
            };
            self.browser.widths = widths;
            self.browser.measured = Some(g.metrics);
        }
        let palette = version.palette.clone();
        let mut next = self.browser.scene_with_shape(
            g,
            self.pdf.mode,
            Some(&palette),
            self.life.transport().paper(),
            self.life.eraser,
            self.life.lasso,
            self.life.shape,
            self.life.selection.as_ref().map(|s| s.ids.as_slice()),
            0,
            None,
        );
        next.mark_ruler(self.life.ruler.is_some());
        if self.text.editing() || self.heading.active() || self.text.panel.is_open() { return false; }
        self.text.decorate(&mut next, &self.heading, self.life.transport().paper());
        // Equal bounds do not prove equal selected IDs (or a resting vs. moving box).
        if frame.outline.is_some() || self.life.selection.is_some() { return false; }
        CB.with(|cb| {
            let current = || {
                cb.front.get().map(|f| f.tag) == Some(frame.tag)
                    && cb.chrome_painted.get() == Some(frame.tag)
                    && !cb.destroyed.get()
                    && !cb.rebuild.get()
                    && !cb.lost()
                    && !cb.paint_failed.get()
                    && !cb.close.get()
            };
            if !current() {
                return false;
            }
            self.browser.stabilize(&mut next, cb.chrome.borrow().as_ref());
            if rows { self.row_hold.decorate(&self.browser, &mut next, frame.tag); }
            let Some(regions) = cb.chrome.borrow().as_ref().and_then(|old| old.repairs(&next, None, None))
            else {
                return false;
            };
            if regions.is_empty() {
                return true;
            }
            cb.chrome.replace(Some(next));
            let chrome = cb.chrome.borrow();
            let Some(scene) = chrome.as_ref() else { return false };
            let copied = cb.chrome_painted.present_repairs(
                scene,
                &regions,
                |region| {
                    cb.repair.set(Repair::Awaiting(region));
                    let painted = invalidate_frame(hwnd, Some(region))
                        && unsafe { windows::Win32::Graphics::Gdi::UpdateWindow(hwnd) }.as_bool();
                    // Only a matching simple clip and successful EndPaint
                    // record Copied. Any pending or extra damage fails closed.
                    cb.repair.take() == Repair::Copied
                        && painted
                        && current()
                        && !unsafe { GetUpdateRect(hwnd, None, false) }.as_bool()
                },
                || unsafe { GetTickCount64() },
            );
            // A failed native copy is not merely a skipped repair. It clears
            // the command proof, so schedule a normal re-presentation.
            if pdf_only && !copied { self.dirty = true; }
            copied
        })
    }
}
