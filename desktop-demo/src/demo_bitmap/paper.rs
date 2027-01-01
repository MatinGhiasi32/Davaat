//! Screen-space paper only. Work depends on the bitmap, never the length of the page.
use super::*;
use crate::defaults::{CHECK_GAP_PT, CHECK_SIZE_PT, DOT_RADIUS_PT, SCREEN_CHECK, SCREEN_DOT};

fn distance(px: f64, step: f64) -> f64 {
    let phase = px.rem_euclid(step);
    phase.min(step - phase)
}

impl<const SCREEN: bool> PageBand<'_, SCREEN> {
    pub(super) fn dots(&mut self, view: Viewport, rows: &GuideRows) -> usize {
        let scale = view.scale();
        let step = f64::from(self.paper.rule_spacing_pt()) * scale
            * if self.layout.sparse_dots { 2. } else { 1. };
        // Even a crossing on the corner of four pixels covers a pixel centre.
        let radius = (DOT_RADIUS_PT * scale).max(MIN_PIXEL_RADIUS);
        let left = view.scroll_x_pt() * scale;
        let origin = RowOrigin::new(view);
        let phase = origin.phase - self.paper.rule_offset_pt() * scale;
        // As with Grid, drop even the thinned pattern below four physical pixels.
        // At most one distance test per column, then only candidate columns in
        // candidate rows. The same absolute phases work for entering scroll strips.
        let mut columns = Vec::new();
        if step >= 4. {
            for x in 0..self.layout.w as usize {
                let dx = distance(left + x as f64 + 0.5, step);
                if dx <= radius { columns.push((x, dx * dx)); }
            }
        }
        let heading = rows.heading_band(view);
        let mut candidates = 0;
        let dot = bgrx(self.paper.guide_color(SCREEN_DOT));
        for (i, row) in self.bytes.chunks_exact_mut(self.layout.stride).enumerate() {
            let y = self.rows.start + i;
            let pixels = row.as_chunks_mut::<4>().0;
            pixels.fill(bgrx(self.paper.paper));
            let centre = y as f64 + 0.5;
            let py = phase + (origin.row + y) as f64 + 0.5;
            let dy = distance(py, step);
            if dy <= radius && heading.as_ref().is_none_or(|band| {
                let dot_y = centre + ((py / step).round() * step - py);
                !band.contains(&dot_y)
            }) {
                candidates += columns.len();
                let limit = radius * radius - dy * dy;
                for &(x, d2) in &columns {
                    if d2 <= limit { pixels[x] = dot; }
                }
            }
            if SCREEN && rows.contains(y) { dash_row(row); }
        }
        candidates
    }
}

pub(super) struct Check {
    color: [u8; 4],
    outer: Range<usize>,
    left: Range<usize>,
    right: Range<usize>,
    gap: f64,
    size: f64,
    stroke: f64,
    step: f64,
}

impl Check {
    pub(super) fn new(paper: Look, view: Viewport, width: u32) -> Self {
        let scale = view.scale();
        let size = CHECK_SIZE_PT * scale;
        let stroke = (f64::from(RULE_WIDTH_PT) * scale).max(1.).min(size);
        let a = (paper.check_center_x() - view.scroll_x_pt()) * scale - size / 2.;
        let b = a + size;
        Self {
            color: bgrx(paper.guide_color(SCREEN_CHECK)),
            outer: pixels(a, b, width), left: pixels(a, a + stroke, width),
            right: pixels(b - stroke, b, width), gap: CHECK_GAP_PT * scale,
            size, stroke, step: f64::from(paper.rule_spacing_pt()) * scale,
        }
    }

    pub(super) fn paint(&self, row: &mut [[u8; 4]], y: f64, centre: f64, heading: Option<&Range<f64>>) {
        let above = (-(y + self.gap)).rem_euclid(self.step);
        if above > self.size { return; }
        let bottom = centre + above;
        if heading.is_some_and(|band| bottom > band.start && bottom - self.size < band.end) { return; }
        let color = self.color;
        if above <= self.stroke || (self.size - above).rem_euclid(self.step) <= self.stroke {
            row[self.outer.clone()].fill(color);
        } else {
            row[self.left.clone()].fill(color);
            row[self.right.clone()].fill(color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightink::model::WritingStart;

    fn frame(paper: Look, view: Viewport, dpi_scale: f64) -> Bitmap {
        let mut r = Renderer { paper, px_per_dip: dpi_scale, ..Default::default() };
        r.render_with_rows(360, 216, view, &[], None, &GuideRows::default()).unwrap();
        r.front.take().unwrap()
    }

    fn color_at(b: &Bitmap, x: usize, y: usize) -> [u8; 4] {
        b.bytes.as_chunks::<4>().0[y * b.width() as usize + x]
    }

    #[test]
    fn paper_axes_and_tints_follow_independent_switches_and_background() {
        use nightink::model::PageStyle;
        let view = Viewport::new(1., 0.).unwrap();
        for text in ["paper=FAF6EC;spacing=24", "paper=557799;spacing=24;line=4F552A"] {
            for kind in [Lines::Blank, Lines::Horizontal, Lines::Vertical, Lines::Grid,
                Lines::Columns, Lines::Keywords, Lines::Checklist, Lines::Dotted] {
                let mut style = PageStyle::decode(text);
                style.set_lines(kind);
                let look = *style.look();
                let bitmap = frame(look, view, 1.);
                let tint = look.guide_color(SCREEN_RULE);
                let rows = !matches!(kind, Lines::Blank | Lines::Vertical | Lines::Dotted);
                let at = |x, y| color_at(&bitmap, x, y);
                assert_eq!(at(55, 24), bgrx(if rows { tint } else { look.paper }));
                assert_eq!(at(48, 55), bgrx(if kind.vertical() { tint } else { look.paper }));
                if kind == Lines::Dotted { assert_eq!(at(24, 24), bgrx(look.guide_color(SCREEN_DOT))); }
                if kind == Lines::Checklist { assert_eq!(at(18, 18), bgrx(look.guide_color(SCREEN_CHECK))); }
            }
        }
    }

    #[test]
    fn heading398_screen_clips_all_patterns_without_moving_the_grid_or_margin() {
        let (w, h) = (400u32, 215u32);
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            for lines in [Lines::Blank, Lines::Ruled, Lines::Horizontal, Lines::Vertical, Lines::Grid,
                Lines::Dotted, Lines::Keywords, Lines::Columns, Lines::Checklist] {
                for (spacing, rule_offset) in [(24., 0.), (33.12, 0.), (42., 0.), (33.12, 13.)] {
                    for top in [-75., -151.25] {
                        let left = if start.right() { start.edge() - 300. } else { -15. };
                        let view = Viewport::with_offset(1., left, f64::from(top) - 48.).unwrap();
                        let mut r = Renderer { paper: Look { start, lines, spacing, rule_offset, ..Look::default() }, ..Default::default() };
                        r.render(w, h, view, &[], None).unwrap();
                        let before = r.front().unwrap().bytes.clone();
                        r.set_heading_top(Some(top));
                        r.render(w, h, view, &[], None).unwrap();
                        let bitmap = r.front().unwrap();
                        let same = |y: usize| {
                            let range = y * bitmap.stride()..(y + 1) * bitmap.stride();
                            assert_eq!(&bitmap.bytes[range.clone()], &before[range], "{start:?} {lines:?} {spacing} {rule_offset} {top} row {y}");
                        };
                        let plain = bgrx(r.paper.paper);
                        let margin = bgrx(r.paper.guide_color(SCREEN_MARGIN));
                        let mx = r.paper.paper_guides().margin_x_pt;
                        for y in 50..121 {
                            for x in 0..w as usize {
                                let is_margin = mx.is_some_and(|mx| (left + x as f64 + 0.5 - mx).abs() <= 0.5);
                                assert_eq!(color_at(bitmap, x, y), if is_margin { margin } else { plain },
                                    "{start:?} {lines:?} {spacing} {rule_offset} {top} ({x},{y})");
                            }
                        }
                        // The checklist can lose one whole mark at either edge.
                        let guard = if lines == Lines::Checklist { CHECK_SIZE_PT as usize } else { 0 };
                        for y in (0..48 - guard).chain(123 + guard..h as usize) { same(y); }
                        if top == -75. && rule_offset == 0. && lines == Lines::Ruled {
                            same(123); // the rule at zero still spans the whole viewport
                        }
                        if top == -75. && rule_offset == 13. && lines == Lines::Checklist {
                            let x = (r.paper.check_center_x() - left) as usize;
                            assert!(before.chunks_exact(4).any(|p| p == bgrx(r.paper.guide_color(SCREEN_CHECK))));
                            assert_eq!(color_at(bitmap, x, 130), plain); // old box crossed y=0
                            assert_eq!(color_at(bitmap, x, 163), bgrx(r.paper.guide_color(SCREEN_CHECK)));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn heading398_changed_pin_never_reuses_scrolled_rows() {
        let (w, h) = (90, 150);
        let old = Viewport::new(1., 0.).unwrap();
        let next = Viewport::new(1., 1.).unwrap();
        let mut r = Renderer::default();
        r.paper.lines = Lines::Grid;
        r.set_heading_top(Some(-54.));
        r.render(w, h, old, &[], None).unwrap();
        r.set_heading_top(Some(-34.));
        let rows = GuideRows::default();
        let key = GuideRows { paper_heading: Some((-34.0f32).to_bits()), ..GuideRows::default() };
        let front = r.front().unwrap();
        assert!(front.scroll_strip(front.layout, old, next, r.paper, &key).is_none());
        r.raster_navigation(w, h, old, next, &[], &rows).unwrap();
        r.publish_prepared();
        let mut sharp = Renderer { paper: r.paper, ..Renderer::default() };
        sharp.set_heading_top(Some(-34.));
        sharp.render(w, h, next, &[], None).unwrap();
        assert_eq!(r.front().unwrap().bytes(), sharp.front().unwrap().bytes());
    }

    #[test]
    fn dots_align_with_grid_crossings_at_zoom_pan_and_right_edge() {
        for (scale, x, y) in [(0.5, 3.125, 12.5), (1., 0., 0.), (4. / 3., 12., 1_000_000.3125),
            (2., 2892., 15_000.25), (3.25, 3000.125, 47.375)] {
            let v = Viewport::with_offset(scale, x, y).unwrap();
            for spacing in [24., 33.12, 42.] {
                let mut p = Look { lines: Lines::Dotted, spacing, start: WritingStart::RIGHT, ..Look::default() };
                let dots = frame(p, v, 1.);
                p.lines = Lines::Grid;
                let grid = frame(p, v, 1.);
                let mut n = 0;
                for i in 0..400 {
                    let col = ((f64::from(spacing) * i as f64 - x) * scale).floor();
                    if !(1.0..359.).contains(&col) { continue; }
                    let row = (((y / f64::from(spacing)).ceil() * f64::from(spacing) - y) * scale).floor();
                    let (u, w) = (col as usize, row as usize);
                    assert_eq!(color_at(&dots, u, w), bgrx(SCREEN_DOT));
                    assert_eq!(color_at(&grid, u, w), bgrx(SCREEN_RULE));
                    assert_eq!(color_at(&grid, u, w + 4), bgrx(SCREEN_RULE));
                    assert_eq!(color_at(&dots, u, w + 4), bgrx(PAGE));
                    n += 1;
                }
                assert!(n > 0);
            }
        }
    }

    #[test]
    fn distant_dense_dots_thin_in_dips_then_stop_like_the_grid() {
        let p = Look { lines: Lines::Dotted, spacing: 8., ..Look::default() };
        let far = Viewport::new(1., 16_000_000.).unwrap();
        let full = frame(p, far, 1.);
        let sparse = frame(p, far, 2.);
        assert_eq!(color_at(&full, 8, 8), bgrx(SCREEN_DOT));
        assert_eq!(color_at(&sparse, 8, 8), bgrx(PAGE));
        assert_eq!(color_at(&sparse, 16, 16), bgrx(SCREEN_DOT));
        assert_eq!(sparse.bytes, frame(p, Viewport::new(1., 0.).unwrap(), 2.).bytes);
        let mut layout = Layout::checked(2048, 1024).unwrap();
        layout.sparse_dots = true;
        let mut bitmap = Bitmap::new(layout).unwrap();
        let mut band = Band { layout, rows: 0..1024, paper: Look { spacing: 2., ..p },
            bytes: &mut bitmap.bytes, ink_rows: &mut bitmap.ink_rows };
        for scroll in [0., 16_000_000.] {
            let calls = band.dots(Viewport::new(1., scroll).unwrap(), &GuideRows::default());
            assert_eq!(calls, 2048 * 1024 / 4); // 2 candidate columns and rows in each 4x4 cell.
        }
        assert_eq!(band.dots(Viewport::new(0.5, 16_000_000.).unwrap(), &GuideRows::default()), 0);
        let tiny = frame(p, Viewport::new(0.125, 16_000_000.).unwrap(), 1.);
        assert!(tiny.bytes.as_chunks::<4>().0.iter().all(|pixel| *pixel == bgrx(PAGE)));
    }

    #[test]
    fn signed_pan_continues_rules_and_dots_but_never_repeats_a_margin() {
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            for left in [-7820., start.margin() - 150.5] {
                let view = Viewport::with_offset(1., left, -4104.).unwrap();
                let mut look = Look { lines: Lines::Ruled, spacing: 32., start, ..Look::default() };
                let ruled = frame(look, view, 1.);
                look.lines = Lines::Dotted;
                let dotted = frame(look, view, 1.);
                for x in 0..360 {
                    let page_x = left + x as f64 + 0.5;
                    let margin = page_x == start.margin();
                    for y in [8, 40, 72] {
                        let rule = if margin { SCREEN_MARGIN } else { SCREEN_RULE };
                        assert_eq!(color_at(&ruled, x, y), bgrx(rule));
                        assert_eq!(color_at(&ruled, x, y + 6), bgrx(if margin { SCREEN_MARGIN } else { PAGE }));
                        let dot = (page_x - (page_x / 32.).round() * 32.).abs() == 0.5;
                        assert_eq!(color_at(&dotted, x, y), bgrx(if dot { SCREEN_DOT } else { PAGE }));
                        assert_eq!(color_at(&dotted, x, y + 6), bgrx(PAGE));
                    }
                }
            }
        }
    }

    #[test]
    fn template_rules_and_boxes_mirror_but_not_ink_coordinates() {
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            let x = if start.right() { 3072. - 360. } else { 0. };
            let v = Viewport::with_offset(1., x, 0.).unwrap();
            let at = |i| if start.right() { 359 - i } else { i };
            for lines in [Lines::Keywords, Lines::Columns, Lines::Checklist] {
                let b = frame(Look { lines, start, spacing: 24., ..Look::default() }, v, 1.);
                assert_eq!(color_at(&b, 200, 24), bgrx(SCREEN_RULE));
                let m = if lines == Lines::Keywords { 150 } else { 37 };
                assert_eq!(color_at(&b, at(m), 10), bgrx(SCREEN_MARGIN));
                if lines == Lines::Columns { assert_eq!(color_at(&b, at(297), 10), bgrx(SCREEN_MARGIN)); }
                if lines == Lines::Checklist {
                    for y in [6, 18, 30, 42] { assert_eq!(color_at(&b, at(18), y), bgrx(SCREEN_CHECK)); }
                    assert_eq!(color_at(&b, at(12), 10), bgrx(SCREEN_CHECK));
                    assert_eq!(color_at(&b, at(18), 10), bgrx(PAGE));
                }
            }
        }
    }
}
