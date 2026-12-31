//! Horizontal paper policy only. The viewport always describes the ordinary, unreflected
//! top left; bookmarks alone count from the other side on a right-starting page.
use super::{bookmark, Jump, Limits, Navigation, Viewport};
use nightink::model::WritingStart;

impl Navigation {
    /// A resized Paste has no preflight for these pixels. Offer an ordinary target;
    /// an active gesture, a newer target or an already-visible point needs no jump.
    pub(crate) fn reveal_paste(&mut self, limits: Limits, view: Viewport, (x, y): (f32, f32)) {
        if self.active() || self.target.is_some() || self.request.is_some() { return; }
        let scale = view.scale();
        let (w, h) = (limits.width / scale, limits.height / scale);
        let (x, y) = (f64::from(x), f64::from(y));
        if (0. ..w).contains(&(x - view.scroll_x_pt())) && (0. ..h).contains(&(y - view.scroll_y_pt())) { return; }
        // Limits also permits extra workspace on very wide screens. Land on paper.
        let left = if limits.infinite { x - w / 2. } else { (x - w / 2.).min(limits.page_width - w) };
        self.set_target(limits.bound(scale, left, y - h / 2.), view);
    }

    pub(crate) fn open(&mut self, start: WritingStart, saved: Option<Viewport>) {
        self.start = start;
        self.canvas_width = 0.0;
        self.view_left = 0;
        self.restore = saved.or_else(|| {
            (start != WritingStart::LEFT).then(|| Viewport::with_offset(1., start.edge(), 0.).unwrap())
        });
    }

    pub(crate) fn place(&self, view: Viewport, normal: f64, start: WritingStart) -> Viewport {
        self.place_after_edit(view, normal, start, false)
    }

    pub(crate) fn place_after_edit(&self, view: Viewport, normal: f64, start: WritingStart, written: bool) -> Viewport {
        if let Some(saved) = self.restore { return saved; }
        if start == self.start && !start.right() { return bookmark(Limits::uncovered(view, self.view_left), normal); }
        let width = self.canvas_width / view.scale();
        let mut x = view.scroll_x_pt();
        // Clean close can follow an accepted switch before its first display refresh.
        // Never save a left origin as a right bookmark (or vice versa).
        if start != self.start && !written && !start.infinite() { x = reveal(start, x, width); }
        // A right bookmark already measures the visible right edge. Removing the
        // shelf crop from it would charge the crop twice on the next open.
        if start.right() { x += width; }
        else { x -= f64::from(self.view_left) / view.scale(); }
        Viewport::with_offset(view.scale() / normal, x, view.scroll_y_pt()).expect("bounded bookmark")
    }

    /// Compute from the last *applied* size, not from a possibly failed layout attempt.
    pub(crate) fn reflow(&self, limits: Limits, old: Viewport, scale: f64, start: WritingStart) -> Viewport {
        let limits = limits.for_start(start);
        if let Some(saved) = self.restore {
            if !start.right() { return limits.restore(saved); }
            let scale = limits.scale(saved.scale() * limits.normal);
            // Opening a short right-starting sheet must not pan into any overhang.
            let x = saved.scroll_x_pt() - limits.width / scale;
            return limits.bound(scale, if start.infinite() { x } else { x.max(0.) }, saved.scroll_y_pt());
        }
        let scale = limits.scale(scale);
        let width = limits.width / scale;
        let mut x = old.scroll_x_pt();
        if start != self.start {
            // A setup change is not a request to jump to a margin. Keep the
            // exact canvas origin, even just beyond a newly shortened page.
            if limits.has_writing || start.infinite() {
                return Viewport::with_offset(scale, x, old.scroll_y_pt()).expect("existing pan");
            }
            x = reveal(start, x, width);
        } else if !start.right() {
            if limits.shelf != f64::from(self.view_left) && scale == old.scale() {
                return limits.reframe(old, self.view_left);
            }
            x = limits.reflow_x(old, self.view_left, scale);
        } else if self.canvas_width > 0. {
            let was = self.canvas_width / old.scale();
            if scale == old.scale() && self.canvas_width + f64::from(self.view_left) == limits.width + limits.shelf
                && limits.shelf != f64::from(self.view_left) {
                // Just cover or uncover the left strip, without moving the paper.
                x += (limits.shelf - f64::from(self.view_left)) / scale;
            } else if was != width {
                let right = x + was;
                let held = if x < start.edge() { right.min(start.edge()) } else { right };
                x = held - width;
            }
            // A short sheet (fits under the shelf at 100% or current zoom) can
            // disappear after a small pan. Do not undo a pan past it, though.
            let edge = start.edge();
            let short = edge <= limits.shelf / scale.min(limits.normal);
            if self.view_left == 0 && short && old.scroll_x_pt() < edge && x >= edge {
                x = edge - width;
            }
        }
        limits.bound(scale, x, old.scroll_y_pt())
    }

    pub(crate) fn applied(&mut self, limits: Limits, start: WritingStart) -> Option<&'static str> {
        self.canvas_width = limits.width;
        self.view_left = limits.shelf as i32;
        self.restore = None;
        if start == self.start { return None; }
        self.start = start;
        if start.infinite() { return Some("Infinite page"); }
        Some(if start.right() { "Writing starts at the right" } else { "Writing starts at the left" })
    }
}

fn reveal(start: WritingStart, x: f64, width: f64) -> f64 {
    let line = start.margin();
    if x + 18. <= line && line <= x + width - 18. { return x; }
    origin(start, width).clamp(0., (crate::demo_view::PAGE_WIDTH_PT - width).max(0.))
}

fn origin(start: WritingStart, width: f64) -> f64 {
    if start.right() { start.edge() - width } else { start.edge() }
}

impl Limits {
    pub(crate) fn for_start(mut self, start: WritingStart) -> Self {
        self.right = start.right();
        self.infinite = start.infinite();
        self.page_width = if self.infinite { start.item_x_limit() } else { start.paper_width() };
        self
    }

    pub(crate) fn sheet_jump(self, view: Viewport, top: f64, left: Option<f64>) -> Viewport {
        // Keep the horizontal pan unless a signed extension would be offscreen.
        // 24 DIP = 18 pt at the monitor's normal scale, independent of zoom.
        let inset = 18. * self.normal / view.scale();
        let x = view.scroll_x_pt();
        let x = match left {
            Some(edge) if (self.infinite || edge < 0. || x < 0. || edge > crate::demo_view::PAGE_WIDTH_PT) && !(x..x + self.width / view.scale()).contains(&edge) => edge - inset,
            _ => x,
        };
        self.bound(view.scale(), x, top - inset)
    }

    pub(crate) fn page_jump(self, view: Viewport, jump: Jump, point: Option<(f32, f32)>, start: WritingStart) -> Viewport {
        if jump != Jump::Top { return self.jump(view, jump, point); }
        if let Some(y) = self.heading {
            let top = self.bound(view.scale(), origin(start, self.width / view.scale()), y);
            if view == top && !start.infinite() && self.min != (0.,0.) {
                if let Some((x,y)) = point {
                    return self.bound(view.scale(),f64::from(x)-self.width*0.5/view.scale(),f64::from(y)-self.height*0.5/view.scale());
                }
            }
            return top;
        }
        if start.infinite() {
            return self.bound(view.scale(), origin(start, self.width / view.scale()), 0.);
        }
        let top = self.bound(view.scale(), origin(start, self.width / view.scale()), self.min.1);
        if view == top && self.min != (0., 0.) {
            if let Some((x, y)) = point {
                return self.bound(view.scale(), f64::from(x) - self.width * 0.5 / view.scale(),
                    f64::from(y) - self.height * 0.5 / view.scale());
            }
        }
        top
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_bitmap::Renderer;
    use crate::demo_ui::{Geometry, Metrics};
    use nightink::model::{Lines, PageStyle};

    fn view(width_dip: i32, dpi: u32, list: bool) -> Limits {
        let m = Metrics::new(dpi);
        let c = Geometry::with_list(m, m.px(width_dip), m.px(360), false, list).unwrap().canvas;
        Limits::new(c.w, c.h, m.page_scale())
    }

    fn pixels(start: WritingStart, v: Viewport, limits: Limits, lines: Lines) -> Vec<u8> {
        let mut r = Renderer::default();
        r.paper.start = start;
        r.paper.lines = lines;
        r.render(limits.width as u32, 24, v, &[], None).unwrap();
        r.front().unwrap().bytes().to_vec()
    }

    fn shelf_views(dip: i32, dpi: u32, listed: bool) -> (Limits, Limits) {
        let m = Metrics::new(dpi);
        let mut browser = crate::demo_ui::browser::Browser::default();
        browser.position = Some(nightink::library::PagePosition {
            notebook: (1, "Notebook".into()), section: (2, "Notes".into()),
            index: 0, total: 1, previous: None, next: None,
        });
        browser.listed = Some(listed);
        let mut layout = |open| {
            browser.shelf.open = open;
            let c = browser.geometry(m, m.px(dip), m.px(880), false).unwrap().canvas;
            Limits::new(c.w, c.h, m.page_scale()).with_shelf(c.x)
        };
        (layout(false), layout(true))
    }

    #[test]
    fn text395_top_and_wheel_use_pin_without_changing_content_limits() {
        for start in [WritingStart::LEFT, PageStyle::decode("dir=rtl;edge=180").look().start,
            PageStyle::decode("canvas=infinite").look().start] {
            let normal = view(1440,192,true).for_start(start);
            let limits = normal.with_heading(Some(-85.));
            let v = Viewport::new(normal.normal,400.).unwrap();
            let top = limits.page_jump(v, Jump::Top, None, start);
            assert_eq!(top.scroll_y_pt(),-85.);
            assert_eq!(normal.bound(v.scale(),0.,20.),limits.bound(v.scale(),0.,20.));
            if !start.infinite() {
                assert_eq!(limits.wheel(top,120,None),top);
                assert!(limits.wheel(top,-120,None).scroll_y_pt() > -85.);
            } else {
                assert!(limits.wheel(top,120,None).scroll_y_pt() < -85.);
            }
        }
    }

    #[test]
    fn quarter_zoom_shelf_wheel_and_restore_keep_the_right_side() {
        let start = WritingStart::RIGHT;
        let mut results = Vec::new();
        for dpi in [96, 192] {
            let (closed, shelf) = shelf_views(1440, dpi, true);
            let mut nav = Navigation::default();
            nav.open(start, None);
            nav.applied(closed, start);
            let v = closed.bound(closed.normal * 0.25, 0., 0.);
            let cropped = nav.reflow(shelf, v, v.scale(), start);
            nav.applied(shelf, start);
            let saved = nav.place(cropped, shelf.normal, start);
            let wheel = shelf.for_start(start).wheel(cropped, -120, None);
            nav.open(start, Some(saved));
            let restored = nav.reflow(shelf, v, v.scale(), start);
            results.push((dpi, cropped.scroll_x_pt(), saved.scroll_x_pt(), wheel.scroll_x_pt(),
                restored.scroll_x_pt(), (cropped.scroll_x_pt() - wheel.scroll_x_pt()) * cropped.scale()));
        }
        assert_eq!(results, [(96, 840., 3600., 840., 840., 0.), (192, 840., 3600., 840., 840., 0.)]);
    }

    #[test]
    fn short_rtl_top_round_trips_when_the_shelf_was_already_open() {
        let start = PageStyle::decode("dir=rtl;edge=180").look().start;
        let mut results = Vec::new();
        for dpi in [96, 192] {
            let (closed, shelf) = shelf_views(1200, dpi, true);
            let mut nav = Navigation::default();
            nav.open(start, None);
            let blank = Viewport::new(shelf.normal, 0.).unwrap();
            let top = shelf.for_start(start).page_jump(blank, Jump::Top, None, start);
            nav.applied(shelf, start);
            let was = nav.place(top, shelf.normal, start);
            let full = nav.reflow(closed, top, top.scale(), start);
            nav.applied(closed, start);
            let again = nav.reflow(shelf, full, full.scale(), start);
            nav.applied(shelf, start);
            let now = nav.place(again, shelf.normal, start);
            results.push((dpi, top.scroll_x_pt(), full.scroll_x_pt(), again.scroll_x_pt(), was.scroll_x_pt(), now.scroll_x_pt()));
        }
        assert_eq!(results, [(96, 0., 0., 0., 510., 510.), (192, 0., 0., 0., 510., 510.)]);
    }

    #[test]
    fn shelf_wheel_bookmark_and_reopen_matrix() {
        let short = PageStyle::decode("dir=rtl;edge=180").look().start;
        let short_left = PageStyle::decode("dir=ltr;edge=180").look().start;
        for dpi in [96, 192] {
            for dip in [480, 1200, 1440, 2048] {
                for listed in [false, true] {
                    let (closed, shelf) = shelf_views(dip, dpi, listed);
                    for zoom in [0.25, 1., 4.] {
                        for start in [WritingStart::LEFT, short_left, WritingStart::RIGHT, short] {
                            let scale = closed.normal * zoom;
                            let top = |l: Limits| l.for_start(start).page_jump(Viewport::new(scale, 0.).unwrap(), Jump::Top, None, start);
                            let mut nav = Navigation::default();
                            nav.open(start, None);
                            nav.applied(closed, start);
                            let initial = top(closed);
                            let cropped = nav.reflow(shelf, initial, scale, start);
                            if !start.right() { assert_eq!(cropped, shelf.reframe(initial, 0)); }
                            if start == short {
                                assert!(cropped.scroll_x_pt() < start.edge(), "short note covered at {dip}/{dpi} {listed} {zoom}");
                            }
                            // Also start at Top *inside* the shelf. When a closed view
                            // is wider than the page, this differs from cropping it.
                            for v in [cropped, top(shelf)] {
                                nav.applied(shelf, start);
                                let saved = nav.place(v, shelf.normal, start);
                                let moved = shelf.for_start(start).wheel(v, -120, None);
                                assert_eq!(moved.scroll_y_pt(), 72.);
                                assert_eq!(moved.scroll_x_pt(), v.scroll_x_pt(), "wheel {dip}/{dpi} {listed} {zoom} {start:?}");
                                let place = nav.place(moved, shelf.normal, start);
                                assert_eq!(place.scroll_x_pt(), saved.scroll_x_pt());
                                nav.open(start, Some(place));
                                let restored = nav.reflow(shelf, initial, scale, start);
                                assert_eq!(restored, moved, "restore {dip}/{dpi} {listed} {zoom} {start:?}");
                                nav.applied(shelf, start);
                                let full = nav.reflow(closed, restored, scale, start);
                                nav.applied(closed, start);
                                let again = nav.reflow(shelf, full, scale, start);
                                nav.applied(shelf, start);
                                // At the left limit reopen from the current origin, not a lost pan.
                                let expected = if start.right() && full.scroll_x_pt() == 0. { cropped } else { v };
                                assert_eq!(again.scroll_x_pt(), expected.scroll_x_pt(), "toggle {dip}/{dpi} {listed} {zoom} {start:?}");
                                assert_eq!(again.scroll_y_pt(), moved.scroll_y_pt());
                                assert_eq!(nav.place(again, shelf.normal, start).scroll_x_pt(), nav.place(expected, shelf.normal, start).scroll_x_pt());
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn reopening_after_the_left_limit_uses_only_the_current_pan() {
        let (closed, shelf) = shelf_views(1200, 96, true);
        let start = WritingStart::RIGHT;
        let mut nav = Navigation::default();
        let at = shelf.for_start(start).bound(shelf.normal, 95., 100.);
        for pan in [0., 50.] {
            nav.open(start, None);
            nav.applied(shelf, start);
            let full = nav.reflow(closed, at, at.scale(), start);
            assert_eq!(full.scroll_x_pt(), 0.);
            nav.applied(closed, start);
            let moved = closed.bound(full.scale(), pan, 172.);
            let back = nav.reflow(shelf, moved, moved.scale(), start);
            assert_eq!(back.scroll_x_pt(), pan + 210.);
            assert_eq!(back.scroll_y_pt(), 172.);
        }
    }

    #[test]
    fn shelf_after_pan_and_top_cannot_cover_a_short_sheet() {
        let start = PageStyle::decode("dir=rtl;edge=180").look().start;
        let mut results = Vec::new();
        for dpi in [96, 192] {
            let (closed, shelf) = shelf_views(1200, dpi, true);
            let mut nav = Navigation::default();
            nav.open(start, None);
            nav.applied(shelf, start);
            let v = shelf.for_start(start).bound(shelf.normal, 200., 100.);
            let full = nav.reflow(closed, v, v.scale(), start);
            nav.applied(closed, start);
            let pan = closed.bound(full.scale(), 120., full.scroll_y_pt());
            let top = closed.page_jump(pan, Jump::Top, None, start);
            let back = nav.reflow(shelf, top, top.scale(), start);
            nav.applied(shelf, start);
            results.push((dpi, full.scroll_x_pt(), top.scroll_x_pt(), back.scroll_x_pt(), nav.place(back, shelf.normal, start).scroll_x_pt()));
        }
        assert_eq!(results, [(96, 0., 0., 0., 510.), (192, 0., 0., 0., 510.)]);
    }

    #[test]
    fn shelf_after_two_different_zoom_anchors_uses_the_current_view() {
        let start = WritingStart::RIGHT;
        let mut results = Vec::new();
        for dpi in [96, 192] {
            let (closed, shelf) = shelf_views(1440, dpi, true);
            let shelf = shelf.for_start(start);
            let mut nav = Navigation::default();
            nav.open(start, None);
            nav.applied(shelf, start);
            let mut v = shelf.page_jump(Viewport::new(shelf.normal, 0.).unwrap(), Jump::Top, None, start);
            let near = crate::view_navigation::Point { x: shelf.width - f64::from(Metrics::new(dpi).px(20)), y: 0. };
            for _ in 0..10 { v = shelf.wheel(v, -120, Some(near)); }
            assert!((v.scroll_x_pt() - 326.115).abs() < 0.001);
            let mut full = nav.reflow(closed, v, v.scale(), start);
            nav.applied(closed, start);
            full = closed.reset(full);
            for _ in 0..10 { full = closed.wheel(full, -120, Some(closed.center())); }
            let again = nav.reflow(shelf, full, full.scale(), start);
            assert_eq!(again.scroll_y_pt(), full.scroll_y_pt());
            results.push((dpi, v.scroll_x_pt(), full.scroll_x_pt(), again.scroll_x_pt()));
        }
        assert!(results.iter().all(|&(_, _, x, back)| x == 0. && back == 840.), "{results:?}");
    }

    #[test]
    fn short_sheet_survives_shelf_pan_zoom_and_top_sequences() {
        let start = PageStyle::decode("dir=rtl;edge=180").look().start;
        for dpi in [96, 192] {
            let (closed, shelf) = shelf_views(1200, dpi, true);
            // Every five-step sequence. A pan can intentionally leave the sheet;
            // opening the shelf must not hide a short start that was in view.
            for mut steps in 0..6usize.pow(5) {
                let mut nav = Navigation::default();
                nav.open(start, None);
                nav.applied(closed, start);
                let mut v = closed.bound(closed.normal, 0., 0.);
                for _ in 0..5 {
                    let open = nav.view_left != 0;
                    let l = if open { shelf } else { closed }.for_start(start);
                    match steps % 6 {
                        0 => {
                            let next = if open { closed } else { shelf };
                            let was_visible = v.scroll_x_pt() < start.edge();
                            v = nav.reflow(next, v, v.scale(), start);
                            nav.applied(next, start);
                            if !open && was_visible { assert!(v.scroll_x_pt() < start.edge(), "{v:?}"); }
                        }
                        1 => v = l.bound(v.scale(), 120., 60.),
                        2 => v = l.wheel(v, -1200, Some(l.center())),
                        3 => v = l.reset(v),
                        4 => v = l.wheel(v, 120, Some(l.center())),
                        _ => v = l.page_jump(v, Jump::Top, None, start),
                    }
                    steps /= 6;
                }
            }
        }
    }

    #[test]
    fn switching_a_short_note_at_480_keeps_its_right_start_beside_the_shelf() {
        // At 96 DPI, a 240 px page list leaves 180 pt. The one-pane shelf is
        // 280 px: its left crop is larger than this entire custom sheet.
        let start = PageStyle::decode("dir=rtl;edge=180").look().start;
        let list = view(480, 96, true);
        let shelf = Limits::new(200, 772, list.normal).with_shelf(280);
        let initial = list.bound(list.normal, 0., 0.);
        let mut nav = Navigation::default();
        nav.open(start, None);
        nav.applied(list, start);
        let v = nav.reflow(shelf, initial, initial.scale(), start);
        assert_eq!(v.scroll_x_pt(), 30.);
        assert_eq!(shelf.for_start(start).page_jump(v, Jump::Top, None, start), v);
        nav.applied(shelf, start);
        let saved = nav.place(v, list.normal, start);
        assert_eq!(saved.scroll_x_pt(), 180.);
        nav.open(start, Some(saved));
        assert_eq!(nav.reflow(shelf, initial, initial.scale(), start), v);
        nav.applied(shelf, start);
        assert_eq!(nav.reflow(list, v, v.scale(), start), initial);
    }

    #[test]
    fn shelf_crop_never_creeps_into_left_or_right_bookmarks() {
        for dpi in [96, 144, 192] {
            let m = Metrics::new(dpi);
            let full = view(1200, dpi, true);
            let shelf = Limits::new(m.px(680), full.height as i32, full.normal).with_shelf(m.px(280));
            for start in [WritingStart::LEFT, WritingStart::RIGHT, PageStyle::decode("dir=rtl;edge=900").look().start] {
                for zoom in [0.25, 1., 1.15, 4.] {
                    let mut nav = Navigation::default();
                    nav.open(start, None);
                    let original = full.bound(full.normal * zoom, 800., 123.);
                    nav.applied(full, start);
                    let place = nav.place(original, full.normal, start);
                    let mut v = original;
                    for _ in 0..10 {
                        v = nav.reflow(shelf, v, v.scale(), start);
                        nav.applied(shelf, start);
                        let saved = nav.place(v, shelf.normal, start);
                        assert!((saved.scroll_x_pt() - place.scroll_x_pt()).abs() < 1e-8);
                        assert_eq!(saved.scroll_y_pt(), 123.);
                        nav.open(start, Some(saved));
                        let restored = nav.reflow(shelf, original, original.scale(), start);
                        assert!((restored.scroll_x_pt() - v.scroll_x_pt()).abs() < 1e-8);
                        nav.applied(shelf, start);
                        v = nav.reflow(full, restored, restored.scale(), start);
                        nav.applied(full, start);
                    }
                    assert!((v.scroll_x_pt() - original.scroll_x_pt()).abs() < 1e-8);
                    assert_eq!(pixels(start, v, full, Lines::Ruled), pixels(start, original, full, Lines::Ruled));
                }
            }
        }
    }

    #[test]
    fn page_list_ten_times_returns_to_exact_pixels_at_both_scales_and_quarter_zoom() {
        for (dip, dpi) in [(720, 96), (1440, 96), (720, 192), (1440, 192), (2048, 144)] {
            let full = view(dip, dpi, false);
            let part = view(dip, dpi, true);
            let right = WritingStart::RIGHT;
            for zoom in [0.25, 1., 1.15, 4.] {
                let mut nav = Navigation::default();
                nav.open(right, None);
                let empty = Viewport::new(full.normal, 0.).unwrap();
                let top = nav.reflow(full, empty, full.normal, right);
                assert_eq!(((right.margin() - top.scroll_x_pt()) * top.scale()).round(), full.width - 50. * f64::from(dpi) / 96.);
                nav.applied(full, right);
                let mut v = full.bound(zoom * full.normal, 3072., 87.);
                let before = pixels(right, v, full, Lines::Ruled);
                for _ in 0..10 {
                    for l in [part, full] {
                        v = nav.reflow(l, v, v.scale(), right);
                        nav.applied(l, right);
                        assert_eq!(v.scroll_y_pt(), 87.);
                        assert!((v.scroll_x_pt() - (3072. - l.width / v.scale()).max(0.)).abs() < 1e-9);
                    }
                    assert_eq!(pixels(right, v, full, Lines::Ruled), before);
                }
            }
        }
    }

    #[test]
    fn closing_before_the_switch_repaints_remembers_the_new_side() {
        let mut nav = Navigation::default();
        let l = view(1440, 96, true);
        let left = l.bound(l.normal, 0., 440.);
        let right = l.bound(l.normal, 2172., 440.);
        nav.applied(l, WritingStart::LEFT);
        assert_eq!(nav.place(left, l.normal, WritingStart::RIGHT), Viewport::with_offset(1., 3072., 440.).unwrap());
        nav.applied(l, WritingStart::RIGHT);
        assert_eq!(nav.place(right, l.normal, WritingStart::LEFT), bookmark(left, l.normal));
    }

    #[test]
    fn switching_uses_an_inclusive_eighteen_point_inset_and_only_top_changes() {
        let mut nav = Navigation::default();
        let l = view(1440, 96, true);
        let start = PageStyle::decode("dir=rtl;edge=950").look().start;
        for (x, expected) in [(30.5, 30.5), (30.49, 50.), (894.5, 894.5), (894.51, 50.)] {
            let v = l.bound(l.normal, x, 500.);
            let after = nav.reflow(l, v, v.scale(), start);
            assert_eq!(after, l.bound(l.normal, expected, 500.));
        }
        nav.open(start, None);
        let v = l.bound(l.normal * 2., 600., 500.);
        assert_eq!(nav.reflow(l, v, v.scale(), start), l.bound(l.normal, 50., 0.));
        assert_eq!(nav.applied(l, start), None);
        assert_eq!(l.page_jump(v, Jump::Top, None, start), l.bound(v.scale(), 500., 0.));
        for jump in [Jump::Last, Jump::Normal] {
            let mark = Some((11., 250.));
            assert_eq!(l.page_jump(v, jump, mark, start), l.jump(v, jump, mark));
        }
        // Paper visible beyond the custom edge: hold the edge, unless scrolled past it.
        let next = view(720, 192, false);
        let changed = nav.reflow(next, v, v.scale() * 2., start);
        assert_eq!(changed, next.bound(next.normal * 2., 680., 500.));
        let past = l.bound(v.scale(), 1250., 500.);
        assert_eq!(nav.reflow(next, past, v.scale() * 2., start).scroll_x_pt(), 1430.);
        for lines in [Lines::Grid, Lines::Blank] {
            assert_eq!(pixels(start, v, l, lines), pixels(WritingStart::LEFT, v, l, lines));
        }
        assert_ne!(pixels(start, v, l, Lines::Ruled), pixels(WritingStart::LEFT, v, l, Lines::Ruled));
    }
}

#[cfg(test)]
mod setup_tests {
    use super::*;
    use nightink::model::{Lines, PageStyle};
    use crate::demo_bitmap::Renderer;

    #[test]
    fn setup_scroll_and_bookmarks_are_signed_and_top_is_home() {
        let plain = Limits::new(480, 360, 1.);
        for raw in ["canvas=infinite", "dir=rtl;edge=240;canvas=infinite"] {
            let start = PageStyle::decode(raw).look().start;
            let limits = plain.with_content((-100., -400.)).for_start(start);
            let home = limits.bound(2., origin(start, 240.), 0.);
            let mut nav = Navigation::default();
            nav.applied(limits, start);
            for x in [-5200., 6200.] {
                for y in [-7000., 3200.] {
                    let v = limits.bound(2., x, y);
                    assert_eq!(v.to_page(20., 60.), Ok(((x + 10.) as f32, (y + 30.) as f32)));
                    let saved = nav.place(v, 1., start);
                    nav.open(start, Some(saved));
                    assert_eq!(nav.reflow(plain, home, 1., start), v);
                    nav.applied(limits, start);
                    assert_eq!(limits.page_jump(v, Jump::Top, Some((-75., -390.)), start), home);
                    assert_eq!(limits.wheel(v, 120, None).scroll_y_pt(), y - 72.);
                }
            }
            assert_eq!(limits.bound(1., -2e6, -2e6).to_page(0., 0.), Ok((-1e6, -1e6)));
            assert_eq!(limits.bound(1., 2e6, 2e6).to_page(480., 360.), Ok((1e6, 1e6)));
        }
    }

    #[test]
    fn setup_written_switch_never_reveals_a_distant_margin() {
        let limits = Limits::new(780, 600, 1.).with_writing(true);
        let mut nav = Navigation::default();
        for (x, y) in [(0., 120.), (2800., 520.), (-650., -200.), (5100., -300.)] {
            let v = Viewport::with_offset(4., x, y).unwrap();
            for raw in ["dir=rtl", "canvas=infinite;dir=rtl", "dir=ltr;edge=700", "dir=rtl;edge=60", ""] {
                let start = PageStyle::decode(raw).look().start;
                assert_eq!(nav.reflow(limits, v, v.scale(), start), v);
                nav.applied(limits, start);
            }
        }
        let right = PageStyle::decode("dir=ltr;canvas_right=6800").look().start;
        assert_eq!(limits.for_start(right).bound(1., 7000., 0.).scroll_x_pt(), 6020.);
    }

    #[test]
    fn setup_rule_phase_continues_across_both_axes() {
        let pixels = |x, y, lines| {
            let mut r = Renderer::default();
            r.paper = *PageStyle::decode("canvas=infinite;spacing=24;rule_offset=3").look();
            r.paper.lines = lines;
            let view = Viewport::with_offset(2., x, y).unwrap();
            r.render(160, 96, view, &[], None).unwrap();
            r.front().unwrap().bytes().to_vec()
        };
        for lines in [Lines::Grid, Lines::Ruled, Lines::Dotted] {
            let negative = pixels(-1212., -1212., lines);
            assert_ne!(negative, pixels(-1212., -1212., Lines::Blank));
            assert_eq!(negative, pixels(1188., 1188., lines));
        }
    }
}
