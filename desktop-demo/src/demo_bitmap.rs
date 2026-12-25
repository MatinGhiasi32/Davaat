//! Bounded CPU drawing into a top-down 32-bit BI_RGB-compatible BGRX buffer. No platform code.
//!
//! Demo pens only: the input is z-ordered opaque strokes plus one optional volatile overlay.
//! Stroke segments sweep a disk whose radius interpolates with pressure. Coverage is binary and
//! uses pixel centers; this deliberately does not implement the production smoother or highlighter.

use crate::defaults::{MARGIN, MARGIN_X_PT, PAGE, RULE, RULE_SPACING_PT, RULE_WIDTH_PT};
use crate::demo_view::{Viewport, MAX_DRAFT_SAMPLES};
use crate::ink::{radius, Sample, Stroke};
use std::ops::Range;

pub const MAX_DIMENSION: u32 = 4096;
pub const MAX_FRAME_BYTES: usize = 48 * 1024 * 1024;
pub const MAX_VISIBLE_STROKES: usize = 4096;
pub const MAX_FRAME_SAMPLES: usize = 131_072;
const MAX_INK_WIDTH_PT: f32 = 256.0;
const MIN_PIXEL_RADIUS: f64 = 0.75;
const MAX_INK_WORK: usize = 24 * 1024 * 1024; // candidate rows plus pixel tests

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    EmptySize,
    SizeOverflow,
    SizeLimit,
    Allocation,
    InvalidStroke,
    UnsupportedHighlighter,
    SampleLimit,
    WorkLimit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Layout {
    w: u32,
    h: u32,
    stride: usize,
    bytes: usize,
}

impl Layout {
    fn checked(w: u32, h: u32) -> Result<Self, Error> {
        if w == 0 || h == 0 {
            return Err(Error::EmptySize);
        }
        let stride = usize::try_from(w).ok().and_then(|n| n.checked_mul(4)).ok_or(Error::SizeOverflow)?;
        let bytes = usize::try_from(h).ok().and_then(|n| stride.checked_mul(n)).ok_or(Error::SizeOverflow)?;
        if w > MAX_DIMENSION || h > MAX_DIMENSION || bytes > MAX_FRAME_BYTES {
            return Err(Error::SizeLimit);
        }
        Ok(Self { w, h, stride, bytes })
    }
}

pub struct Bitmap {
    layout: Layout,
    bytes: Vec<u8>,
}

impl Bitmap {
    pub fn width(&self) -> u32 { self.layout.w }
    pub fn height(&self) -> u32 { self.layout.h }
    pub fn stride(&self) -> usize { self.layout.stride }
    pub fn bytes(&self) -> &[u8] { &self.bytes }

    fn new(layout: Layout) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        overwrite_size(&mut bytes, layout.bytes)?;
        Ok(Self { layout, bytes })
    }

    fn resize(&mut self, layout: Layout) -> Result<(), Error> {
        overwrite_size(&mut self.bytes, layout.bytes)?;
        self.layout = layout;
        Ok(())
    }

    fn guides(&mut self, view: Viewport) {
        let scale = view.scale();
        let spacing = f64::from(RULE_SPACING_PT);
        let step = spacing * scale;
        let half_line = (f64::from(RULE_WIDTH_PT) * scale).max(1.0) / 2.0;
        let margin_x = f64::from(MARGIN_X_PT) * scale;
        let w = self.width();
        let margin = pixels(margin_x - half_line, margin_x + half_line, w);
        let paper = bgrx(PAGE);
        let rule = bgrx(RULE);
        let margin_color = bgrx(MARGIN);
        for (y, row) in self.bytes.chunks_exact_mut(self.layout.stride).enumerate() {
            let y_pt = view.scroll_y_pt() + (y as f64 + 0.5) / scale;
            let phase = y_pt.rem_euclid(spacing) * scale;
            let ruled = step >= 4.0 && phase.min(step - phase) <= half_line;
            let line_color = if ruled { rule } else { paper };
            for x in row.chunks_exact_mut(4) {
                x.copy_from_slice(&line_color);
            }
            for x in row[margin.start * 4..margin.end * 4].chunks_exact_mut(4) {
                x.copy_from_slice(&margin_color);
            }
        }
    }

    fn stroke(&mut self, view: Viewport, stroke: &Stroke, work: &mut usize) -> Result<(), Error> {
        if stroke.highlighter {
            return Err(Error::UnsupportedHighlighter);
        }
        if !stroke.width_pt.is_finite() || !(0.0 < stroke.width_pt && stroke.width_pt <= MAX_INK_WIDTH_PT) {
            return Err(Error::InvalidStroke);
        }
        let (first, rest) = stroke.samples.split_first().ok_or(Error::InvalidStroke)?;
        let mut a = Dot::checked(view, stroke, first)?;
        let color = bgrx(stroke.color);
        if rest.is_empty() {
            return self.segment(a, a, color, work);
        }
        for sample in rest {
            let b = Dot::checked(view, stroke, sample)?;
            self.segment(a, b, color, work)?;
            a = b;
        }
        Ok(())
    }

    fn segment(&mut self, a: Dot, b: Dot, color: [u8; 4], work: &mut usize) -> Result<(), Error> {
        let r = a.r.max(b.r);
        let w = self.width();
        let h = self.height();
        if pixels(a.x.min(b.x) - r, a.x.max(b.x) + r, w).is_empty() {
            return Ok(());
        }
        let rows = pixels(a.y.min(b.y) - r, a.y.max(b.y) + r, h);
        spend(work, rows.len())?;
        let (dx, dy, dr) = (b.x - a.x, b.y - a.y, b.r - a.r);
        let curve = dx * dx + dy * dy - dr * dr;
        for y in rows {
            let center_y = y as f64 + 0.5;
            // A disk meeting this row must have its center within r of the row. Project that
            // interval onto x before clipping and walking pixels, even for long diagonal strokes.
            let (x0, x1) = if dy != 0.0 {
                let t0 = ((center_y - r - a.y) / dy).clamp(0.0, 1.0);
                let t1 = ((center_y + r - a.y) / dy).clamp(0.0, 1.0);
                (a.x + t0 * dx, a.x + t1 * dx)
            } else {
                (a.x, b.x)
            };
            let cols = pixels(x0.min(x1) - r, x0.max(x1) + r, w);
            spend(work, cols.len())?;
            let row = y * self.layout.stride;
            let py = center_y - a.y;
            for x in cols {
                let px = x as f64 + 0.5 - a.x;
                let covers = |t: f64| {
                    let (x, y, r) = (px - t * dx, py - t * dy, a.r + t * dr);
                    x * x + y * y <= r * r
                };
                // Minimize |pixel - center(t)|² - r(t)² over 0..=1. If this quadratic is
                // concave or linear, the minimum is at an endpoint, including stationary dots.
                let inside = if curve > 0.0 {
                    covers(((px * dx + py * dy + a.r * dr) / curve).clamp(0.0, 1.0))
                } else {
                    covers(0.0) || covers(1.0)
                };
                if inside {
                    self.bytes[row + x * 4..row + x * 4 + 4].copy_from_slice(&color);
                }
            }
        }
        Ok(())
    }
}

fn overwrite_size(bytes: &mut Vec<u8>, len: usize) -> Result<(), Error> {
    bytes.try_reserve_exact(len.saturating_sub(bytes.len())).map_err(|_| Error::Allocation)?;
    bytes.resize(len, 0);
    Ok(())
}

fn bgrx([r, g, b]: [u8; 3]) -> [u8; 4] { [b, g, r, 0] }

fn pixels(lo: f64, hi: f64, size: u32) -> Range<usize> {
    let bound = f64::from(size);
    let first = (lo - 0.5).ceil().clamp(0.0, bound) as usize;
    let end = ((hi - 0.5).floor() + 1.0).clamp(0.0, bound) as usize;
    first.min(end)..end
}

fn spend(work: &mut usize, amount: usize) -> Result<(), Error> {
    *work = work.checked_sub(amount).ok_or(Error::WorkLimit)?;
    Ok(())
}

#[derive(Clone, Copy)]
struct Dot { x: f64, y: f64, r: f64 }

impl Dot {
    fn checked(view: Viewport, stroke: &Stroke, sample: &Sample) -> Result<Self, Error> {
        if !(0.0..=1.0).contains(&sample.p) {
            return Err(Error::InvalidStroke);
        }
        let (x, y) = view.to_view(sample.x, sample.y).map_err(|_| Error::InvalidStroke)?;
        let r = (f64::from(radius(stroke, sample.p)) * view.scale()).max(MIN_PIXEL_RADIUS);
        Ok(Self { x, y, r })
    }
}

/// The front changes only after a fully successful render. A failed resize or partial raster never
/// changes the pixels or dimensions the consumer can read. The reusable work buffer is private.
#[derive(Default)]
pub struct Renderer {
    front: Option<Bitmap>,
    scratch: Option<Bitmap>,
}

impl Renderer {
    pub fn front(&self) -> Option<&Bitmap> { self.front.as_ref() }

    /// Committed strokes must already be culled and ordered back-to-front by the caller. Refuse
    /// oversized input instead of silently publishing an incomplete frame. Overlay is always last.
    pub fn render(
        &mut self, width: u32, height: u32, view: Viewport, committed: &[&Stroke], overlay: Option<&Stroke>,
    ) -> Result<(), Error> {
        let layout = Layout::checked(width, height)?;
        if committed.len() > MAX_VISIBLE_STROKES {
            return Err(Error::SampleLimit);
        }
        let strokes = || committed.iter().copied().chain(overlay);
        let mut samples = 0usize;
        for stroke in strokes() {
            if stroke.samples.len() > MAX_DRAFT_SAMPLES || stroke.samples.len() > MAX_FRAME_SAMPLES - samples {
                return Err(Error::SampleLimit);
            }
            samples += stroke.samples.len();
        }
        let target = match &mut self.scratch {
            Some(frame) => { frame.resize(layout)?; frame }
            None => self.scratch.insert(Bitmap::new(layout)?),
        };
        target.guides(view);
        let mut work = MAX_INK_WORK;
        for stroke in strokes() {
            target.stroke(view, stroke, &mut work)?;
        }
        std::mem::swap(&mut self.front, &mut self.scratch);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: [u8; 3] = [244, 77, 12];
    const DEFAULT: ViewportFn = Viewport::new;
    type ViewportFn = fn(f64, f64) -> Result<Viewport, crate::demo_view::Error>;

    fn view(scroll: f64) -> Viewport { DEFAULT(1.0, scroll).unwrap() }
    fn pt(x: f32, y: f32, p: f32) -> Sample { Sample { x, y, p } }
    fn pen(samples: &[Sample], width_pt: f32) -> Stroke {
        Stroke { samples: samples.to_vec(), color: INK, width_pt, highlighter: false }
    }
    fn pixel(r: &Renderer, x: usize, y: usize) -> [u8; 4] {
        let frame = r.front().unwrap();
        let i = frame.stride() * y + x * 4;
        frame.bytes()[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn bgrx_top_down_rows_stride_and_dark_guides() {
        let mut r = Renderer::default();
        r.render(43, 40, view(0.0), &[], None).unwrap();
        let frame = r.front().unwrap();
        assert_eq!((frame.width(), frame.height(), frame.stride(), frame.bytes().len()), (43, 40, 172, 6880));
        assert_eq!(pixel(&r, 12, 12), [0x1e, 0x1f, 0x20, 0]);
        assert_eq!(pixel(&r, 12, 33), [0x57, 0x3b, 0x13, 0]);
        assert_eq!(pixel(&r, 37, 33), [0, 0, 0x91, 0]);
        assert!(frame.bytes().chunks_exact(4).all(|p| p[3] == 0));
        let expected = frame.bytes().to_vec();
        r.render(43, 40, view(0.0), &[], None).unwrap();
        assert_eq!(r.front().unwrap().bytes(), expected);
    }

    #[test]
    fn four_edge_clips_and_fully_outside_geometry() {
        let mut r = Renderer::default();
        let a = pen(&[pt(-5.0, 3.5, 0.5), pt(20.0, 3.5, 0.5)], 1.0);
        let b = pen(&[pt(7.5, -8.0, 0.5), pt(7.5, 15.0, 0.5)], 1.0);
        let out = pen(&[pt(-20.0, 0.0, 1.0), pt(-2.0, 15.0, 1.0)], 1.0);
        r.render(10, 10, view(0.0), &[&a, &b, &out], None).unwrap();
        for (x, y) in [(0, 3), (9, 3), (7, 0), (7, 9)] {
            assert_eq!(pixel(&r, x, y), bgrx(INK));
        }
        for (x, y) in [(0, 2), (9, 2), (0, 9), (8, 9)] {
            assert_ne!(pixel(&r, x, y), bgrx(INK));
        }
    }

    #[test]
    fn tap_and_stationary_pressure_visible_and_overlay_is_last() {
        let mut r = Renderer::default();
        let tap = pen(&[pt(4.0, 4.0, 0.0)], 0.2);
        let under = pen(&[pt(4.0, 4.0, 0.0), pt(4.0, 4.0, 1.0)], 3.0);
        let mut bright = tap;
        bright.color = [9, 200, 21];
        r.render(10, 10, view(0.0), &[&under], Some(&bright)).unwrap();
        assert_eq!(pixel(&r, 4, 4), [21, 200, 9, 0]);
        assert_eq!(pixel(&r, 5, 4), bgrx(INK));
        assert_eq!(pixel(&r, 8, 4), bgrx(PAGE));
    }

    #[test]
    fn pressure_and_pan_on_multiple_segments() {
        let mut r = Renderer::default();
        let s = pen(&[pt(4.5, 20.5, 0.0), pt(15.5, 20.5, 1.0), pt(21.5, 25.5, 0.5)], 6.0);
        r.render(27, 24, view(7.0), &[&s], None).unwrap();
        assert_eq!(pixel(&r, 4, 13), bgrx(INK));
        assert_eq!(pixel(&r, 4, 11), bgrx(PAGE));
        assert_eq!(pixel(&r, 15, 9), bgrx(INK));
        assert_eq!(pixel(&r, 21, 18), bgrx(INK));
        assert_eq!(pixel(&r, 15, 3), bgrx(PAGE));
        r.render(27, 24, view(10.0), &[&s], None).unwrap();
        assert_eq!(pixel(&r, 15, 6), bgrx(INK));
        assert_eq!(pixel(&r, 21, 15), bgrx(INK));
        assert_eq!(pixel(&r, 21, 21), bgrx(PAGE));
    }

    #[test]
    fn huge_geometry_clips_before_work() {
        let mut r = Renderer::default();
        let outside = pen(&[pt(-15_000_000.0, -15_000_000.0, 0.5), pt(-15_000_000.0, 15_000_000.0, 0.5)], 1.0);
        let crossing = pen(&[pt(-15_000_000.0, -15_000_000.0, 0.5), pt(15_000_000.0, 15_000_000.0, 0.5)], 1.0);
        r.render(64, 64, view(0.0), &[&outside, &crossing], None).unwrap();
        assert_eq!(pixel(&r, 11, 11), bgrx(INK));
        assert_eq!(pixel(&r, 0, 0), bgrx(INK));
        assert_eq!(pixel(&r, 63, 63), bgrx(INK));
        assert_eq!(pixel(&r, 63, 0), bgrx(RULE));
        assert_eq!(pixel(&r, 0, 63), bgrx(PAGE));
    }

    #[test]
    fn bad_sizes_invalid_points_and_limits_leave_the_prior_frame() {
        let mut r = Renderer::default();
        r.render(7, 9, view(0.0), &[], None).unwrap();
        let old = r.front().unwrap().bytes().to_vec();
        for (w, h, error) in [(0, 9, Error::EmptySize), (5000, 1, Error::SizeLimit), (4096, 4096, Error::SizeLimit), (u32::MAX, u32::MAX, Error::SizeOverflow)] {
            assert_eq!(r.render(w, h, view(3.0), &[], None), Err(error));
        }
        let good = pen(&[pt(4.0, 4.0, 0.5)], 2.0);
        for sample in [pt(f32::NAN, 1.0, 0.5), pt(f32::MAX, 1.0, 0.5), pt(1.0, 1.0, f32::INFINITY), pt(1.0, 1.0, -0.5)] {
            let invalid = pen(&[pt(1.0, 1.0, 0.5), sample], 2.0);
            assert_eq!(r.render(18, 19, view(3.0), &[&good, &invalid], None), Err(Error::InvalidStroke));
        }
        let too_long = pen(&vec![pt(0.0, 0.0, 0.5); MAX_DRAFT_SAMPLES + 1], 1.0);
        assert_eq!(r.render(18, 19, view(0.0), &[], Some(&too_long)), Err(Error::SampleLimit));
        let frame = r.front().unwrap();
        assert_eq!((frame.width(), frame.height(), frame.stride()), (7, 9, 28));
        assert_eq!(frame.bytes(), old);
        r.render(12, 8, view(1.0), &[], None).unwrap();
        assert_eq!(r.front().unwrap().bytes().len(), 384);
    }

    #[test]
    fn render_work_budget_fails_closed_even_after_scratch_was_drawn() {
        let mut r = Renderer::default();
        r.render(3, 5, view(0.0), &[], None).unwrap();
        let old = r.front().unwrap().bytes().to_vec();
        let many = pen(&vec![pt(2.0, 0.0, 1.0); MAX_DRAFT_SAMPLES], 256.0);
        let zoom = Viewport::new(64.0, 0.0).unwrap();
        assert_eq!(r.render(256, 256, zoom, &[&many], None), Err(Error::WorkLimit));
        assert_eq!(r.front().unwrap().bytes(), old);
    }

    #[test]
    fn reject_unsupported_highlighter_and_aggregate_sample_cap() {
        let mut r = Renderer::default();
        let mut marker = pen(&[pt(0.0, 0.0, 0.5)], 4.0);
        marker.highlighter = true;
        assert_eq!(r.render(10, 10, view(0.0), &[&marker], None), Err(Error::UnsupportedHighlighter));
        let long = pen(&vec![pt(0.0, 0.0, 0.5); MAX_DRAFT_SAMPLES], 1.0);
        let count = MAX_FRAME_SAMPLES / MAX_DRAFT_SAMPLES + 1;
        assert_eq!(r.render(10, 10, view(0.0), &vec![&long; count], None), Err(Error::SampleLimit));
        assert!(r.front().is_none());
    }
}
