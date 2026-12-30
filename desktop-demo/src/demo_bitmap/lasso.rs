//! Transient selection trail on the final screen bitmap, never part of a stroke layer.
use super::{pixels, tint, Bitmap, Renderer, Sample, Viewport};
use crate::demo_ui::selection_color;

type Point = (f64, f64);

impl Renderer {
    pub(crate) fn lasso_line(&mut self, view: Viewport, path: &[Sample], rectangle: bool, px: f64) {
        let (Some(b), Some(start), Some(end)) = (self.front.as_mut(), path.first(), path.last()) else { return };
        let Ok(first) = view.to_view(start.x, start.y) else { return };
        b.scroll = None;
        let color = selection_color(self.paper.paper);
        let mut from = first;
        let mut offset = 0.;
        let mut line_to = |to: Point| {
            let length = (to.0 - from.0).hypot(to.1 - from.1);
            if length > 0. {
                b.dashed_segment(from, to, length, offset, px, color);
                // Count from Down, including the invisible part of clipped segments.
                offset = (offset + length) % (10. * px);
            }
            from = to;
        };
        if rectangle {
            let Ok(last) = view.to_view(end.x, end.y) else { return };
            for corner in [(last.0, first.1), last, (first.0, last.1), first] { line_to(corner); }
        } else {
            for p in &path[1..] {
                let Ok(point) = view.to_view(p.x, p.y) else { return };
                line_to(point);
            }
        }
    }
}

impl Bitmap {
    fn dashed_segment(&mut self, a: Point, b: Point, length: f64, offset: f64, px: f64, color: [u8; 3]) {
        // Scan only the thin strip along the dominant axis, even across a long diagonal.
        let steep = (b.1 - a.1).abs() > (b.0 - a.0).abs();
        let axes = |(x, y)| if steep { (y, x) } else { (x, y) };
        let ((x0, y0), (x1, y1)) = (axes(a), axes(b));
        let (w, h) = if steep { (self.height(), self.width()) } else { (self.width(), self.height()) };
        let (dx, dy) = ((x1 - x0) / length, (y1 - y0) / length);
        let edge = 0.75 * px + 0.5; // 1.5 DIP plus a half-pixel antialias fringe
        let span = edge / dx.abs();
        for col in pixels(x0.min(x1) - edge, x0.max(x1) + edge, w) {
            let x = col as f64 + 0.5 - x0;
            let mid = y0 + x * dy / dx;
            for row in pixels(mid - span, mid + span, h) {
                let y = row as f64 + 0.5 - y0;
                let along = x * dx + y * dy;
                if !(0.0..length).contains(&along) || (offset + along) % (10. * px) >= 6. * px { continue; }
                let coverage = edge - (x * dy - y * dx).abs();
                if coverage <= 0. { continue; }
                let (u, v) = if steep { (row, col) } else { (col, row) };
                let i = v * self.stride() + u * 4;
                tint(&mut self.bytes[i..i+4], color, (coverage.min(1.) * 255.).round() as u8);
                self.ink_rows.insert(v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_bitmap::bgrx;
    use nightink::model::{Lines, WritingStart};

    fn sample(view: Viewport, x: f64, y: f64) -> Sample {
        let (x, y) = view.to_page(x, y).unwrap();
        Sample { x, y, p: 0.8 }
    }

    fn blank(view: Viewport, paper: [u8; 3]) -> Renderer {
        let mut r = Renderer::default();
        r.paper.paper = paper;
        r.paper.lines = Lines::Blank;
        r.paper.margin = false;
        r.paper.start = WritingStart::RIGHT;
        r.render(160, 120, view, &[], None).unwrap();
        r
    }

    fn pixel(r: &Renderer, x: usize, y: usize) -> [u8; 4] {
        r.front().unwrap().bytes().as_chunks::<4>().0[y * 160 + x]
    }

    #[test]
    fn lasso_free_dashes_keep_phase_across_samples_clipping_and_zoom_without_closing() {
        for zoom in [0.5, 1., 4.] {
            let view = Viewport::with_offset(zoom, -800., 40.).unwrap();
            for (paper, neutral) in [([0; 3], [184, 178, 171]), ([255; 3], [92, 87, 82]),
                                     ([105; 3], [244, 241, 237]), ([145; 3], [17, 16, 16])] {
                let mut r = blank(view, paper);
                let path = [(-13., 10.5), (1., 10.5), (1., 10.5), (2., 10.5), (56., 10.5), (56., 90.), (7., 90.)]
                    .map(|(x, y)| sample(view, x, y));
                r.lasso_line(view, &path, false, 1.);
                for x in 0..55 {
                    let color = if (x + 13) % 10 < 6 { neutral } else { paper };
                    assert_eq!(pixel(&r, x, 10), bgrx(color));
                }
                assert_eq!(pixel(&r, 30, 45), bgrx(paper));
                assert_eq!(pixel(&r, 2, 70), bgrx(paper)); // no closing chord
                let b = r.front().unwrap();
                assert!(b.scroll.is_none() && b.ink_rows.contains(10));
                r.render(160, 120, view, &[], None).unwrap();
                assert_eq!(pixel(&r, 1, 10), bgrx(paper));
            }
        }
    }

    #[test]
    fn lasso_rectangle_starts_at_down_ignores_intermediate_points_and_has_no_handle() {
        let view = Viewport::new(1., 0.).unwrap();
        for (x0, y0, x1, y1) in [(12., 20., 132., 100.), (132., 100., 12., 20.)] {
            let mut r = blank(view, [0; 3]);
            let path = [(x0, y0), (56., 60.), (x1, y1)].map(|(x, y)| sample(view, x, y));
            r.lasso_line(view, &path, true, 2.);
            let dark = bgrx([0; 3]);
            // Stop before the perpendicular edge covers the last two columns.
            for n in 0..118 {
                let x = if x0 < x1 { 12 + n } else { 131 - n };
                assert_eq!(pixel(&r, x, y0 as usize) != dark, n % 20 < 12);
            }
            for x in [12, 132] { assert_ne!(pixel(&r, x, 29), dark); }
            assert_eq!(pixel(&r, 56, 60), dark);
            assert_eq!(pixel(&r, 129, 97), dark);
            assert_eq!(pixel(&r, 16, 24), dark);
        }
    }
}
