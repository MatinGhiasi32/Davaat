//! A display preference, not a document edit. Information here must not
//! replace a save warning or a loss acknowledgement.
use super::{browser::Browser, painter::*, shapes, ExportMode, Status};

const FINDING: &str = "Finding page cuts";
const LONG: &str = "Long PDF has no page cuts";
const UNAVAILABLE: &str = "Page cuts cannot be shown";

impl Browser {
    pub(crate) fn toggle_cuts(&mut self, mode: ExportMode) {
        self.page_cuts = !self.page_cuts && mode == ExportMode::A4;
        self.cuts_status(if mode == ExportMode::Continuous { LONG } else if self.page_cuts { FINDING } else { "" });
    }

    pub(crate) fn cuts_mode_changed(&mut self, mode: ExportMode) {
        if mode == ExportMode::Continuous && self.page_cuts {
            self.toggle_cuts(mode);
        } else if matches!(self.status.text(), LONG | UNAVAILABLE) {
            self.status = Status::default();
        }
    }

    pub(crate) fn finding_cuts(&self) -> bool { self.page_cuts && self.status.text() == FINDING }

    // Pending guide work is a retry signal for the shell, not a notification.
    // Keep it out of the caption, timed message line and initial panel layout.
    pub(super) fn display_status(&self) -> Status {
        match self.status {
            Status::Info(FINDING) => Status::default(),
            other => other,
        }
    }

    pub(crate) fn cuts_ready(&mut self, ready: bool, failed: bool) {
        if failed {
            self.page_cuts = false;
            self.cuts_status(UNAVAILABLE);
        } else if !ready {
            self.cuts_status(FINDING);
        } else if self.status.text() == FINDING {
            self.status = Status::default();
        }
    }

    fn cuts_status(&mut self, message: &'static str) {
        if !self.status.panel().1 {
            self.status = Status::Info(message);
        }
    }
}

/// The ordinary page paint has no font or UI handles. Resolve the design
/// colours here; the screen-only bitmap layer paints below all writing.
pub(crate) fn colors(paper: Rgb, scaled: bool) -> (Rgb, Rgb, Rgb) {
    let light = shapes::luminance(paper) > 0.25;
    let line = if light { RIM } else { SOFT };
    if scaled { (line, WARNING, CHROME) }
    else if light { (line, CHROME, shapes::mix(paper, CHROME, 0.08)) }
    else { (line, TEXT, crate::demo_bitmap::ROOM_GROUND) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_ui::{tests::{fixture, validate}, Act, Metrics, PagePosition};

    #[test]
    fn page_cuts_pending_is_silent_even_on_repeated_replans() {
        let mut b = Browser::default();
        b.toggle_cuts(ExportMode::A4);
        for now in [10, 20, 30] {
            assert!(b.finding_cuts());
            assert_eq!(b.library_caption(false).0, "");
            assert_eq!(b.display_status().panel(), ("", false));
            assert!(!b.update_messages(now, false, Default::default(), None, ""));
            assert_eq!(b.message_line(), ("", false));
            b.cuts_ready(true, false);
            b.cuts_ready(false, false);
        }
        b.query_status = Status::Warning("List unavailable");
        b.update_messages(40, false, Default::default(), None, "");
        assert_eq!(b.message_line(), ("List unavailable", true));
        b.query_status = Status::default();
        b.cuts_ready(false, true);
        assert_eq!(b.library_caption(false).0, UNAVAILABLE);
        b.update_messages(50, false, Default::default(), None, "");
        assert_eq!(b.message_line(), (UNAVAILABLE, false));
        b.status = Status::Uncertain;
        b.cuts_ready(false, false);
        assert!(b.library_caption(false).1.library_uncertain);
        assert!(b.display_status().panel().1);
    }

    #[test]
    fn page_cuts_toggle_uses_the_wide_toolbar_and_reports_planning_long_and_refusal() {
        let mut b = Browser::default();
        b.toolbar = crate::demo_ui::Tab::Draw;
        b.position = Some(PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
            index: 0, total: 1, previous: None, next: None });
        let pens = fixture().pens;
        let scene = |b: &Browser, dpi| {
            let m = Metrics::new(dpi);
            let g = b.geometry(m, m.px(1600), m.px(880), false).unwrap();
            let ui = b.scene(g, ExportMode::A4, Some(&pens), Default::default(), Default::default(), Default::default(), None, 0, None);
            validate(&ui);
            let hit = ui.cells.iter().find(|c| c.action == Some(Act::PageCuts)).unwrap();
            let paste = ui.cells.iter().find(|c| c.action == Some(Act::PasteInk)).unwrap();
            assert_eq!(hit.text, "Page cuts");
            assert_eq!(hit.rect.x + hit.rect.w, paste.rect.x);
            assert!(hit.rect.w >= m.px(44) && hit.rect.h >= m.px(44));
            assert_eq!(hit.selected, b.page_cuts);
            assert_eq!(hit.swatch == Some(crate::demo_ui::Swatch::ManualCut), b.has_manual_cuts);
        };
        scene(&b, 96);
        b.has_manual_cuts = true;
        scene(&b, 192);
        b.toggle_cuts(ExportMode::A4);
        assert!(b.finding_cuts());
        scene(&b, 192);
        b.cuts_ready(true, false);
        assert!(b.page_cuts && !b.finding_cuts());
        b.cuts_ready(false, false);
        assert_eq!(b.status.text(), FINDING);
        b.cuts_ready(false, true);
        assert!(!b.page_cuts && b.status.text() == UNAVAILABLE);
        b.toggle_cuts(ExportMode::Continuous);
        assert!(!b.page_cuts && b.status.text() == LONG);
        b.cuts_mode_changed(ExportMode::A4);
        assert_eq!(b.status.text(), "");
        b.toggle_cuts(ExportMode::A4);
        b.cuts_mode_changed(ExportMode::Continuous);
        assert!(!b.page_cuts && b.status.text() == LONG);
        b.status = Status::Uncertain;
        b.toggle_cuts(ExportMode::A4);
        b.toggle_cuts(ExportMode::A4);
        assert!(!b.page_cuts && matches!(b.status, Status::Uncertain));
    }
}
