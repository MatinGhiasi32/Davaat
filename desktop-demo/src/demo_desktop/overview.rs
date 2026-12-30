//! Like late guides, this is optional maintenance on a settled authoritative
//! view. Never retire a page, re-raster canvas ink or drive the owner for it.
use super::*;

impl<P: DesktopPort> Shell<P> {
    pub(super) fn drive_overview(&mut self, hwnd: HWND, maintenance: bool) {
        if self.controls_only() || self.life.lost_strokes() != 0 || self.life.close() != Close::Open {
            self.browser.overview.close();
            return;
        }
        if self.navigation.holding_control() || self.life.bound_to_control() {
            return;
        }
        let now = Instant::now();
        let view = self.life.viewport();
        self.browser.overview.moved(view, now);
        if self.navigation.target.is_some()
            || navigation::preview_visible()
            || self.navigation.active()
            || interaction::busy(&mut self.life)
        {
            self.browser.overview.pause(now);
            return;
        }
        if self.browser.sheet_landed(view) {
            self.redraw_chrome(hwnd);
            return;
        }
        if !maintenance
            || self.dirty
            || !self.life.is_current()
            || self.browser.action_pending
            || navigation::down_queued(hwnd)
            || navigation::interrupted()
        {
            return;
        }
        let Some(g) = self.geometry else { return };
        let Some(generation) = self.life.shown() else { return };
        let Some(bottom) = CB.with(|cb| cb.chrome.borrow().as_ref().map(Chrome::chooser_bottom)) else { return };
        let Some(scope) = self.life.transport().overview_scope(generation) else { return };
        if self.life.scope() != Some(scope) { return; }
        let input = self.life.transport().overview(generation);
        if self.browser.overview.tick(now, scope, input, view, g, bottom) {
            // Same lower-priority repair as an asynchronous PDF receipt.
            self.pdf_repair = true;
        }
    }
}
