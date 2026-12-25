//! Bounded CPU drawing into a top-down 32-bit BI_RGB-compatible BGRX buffer. No platform code.
//!
//! Stroke segments sweep a disk whose radius interpolates with pen pressure, or stays fixed for
//! highlighters. Binary coverage uses pixel centers; there is no production smoothing here.
//! Highlighters blend once per stroke and all go behind opaque ink, including the draft overlay.

use crate::defaults::{MARGIN, MARGIN_X_PT, PAGE, RULE, RULE_SPACING_PT, RULE_WIDTH_PT};
use crate::demo_view::{Viewport, MAX_DRAFT_SAMPLES};
use crate::ink::{radius, Sample, Stroke};
use nightink::model::{quantize, HIGHLIGHT_ALPHA};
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

    fn stroke(
        &mut self, view: Viewport, stroke: &Stroke, coverage: Option<(&mut [CoverageWord], usize)>, work: &mut usize,
    ) -> Result<(), Error> {
        let mut brush = Brush { color: bgrx(stroke.color), coverage };
        segments(view, stroke, false, |a, b| self.segment(a, b, &mut brush, work))
    }

    fn segment(&mut self, a: Dot, b: Dot, brush: &mut Brush<'_>, work: &mut usize) -> Result<(), Error> {
        let (dx, dy, dr) = (b.x - a.x, b.y - a.y, b.r - a.r);
        let curve = dx * dx + dy * dy - dr * dr;
        segment_rows(self.layout, a, b, work, |y, cols| {
            let center_y = y as f64 + 0.5;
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
                    brush.paint(&mut self.bytes, row + x * 4);
                }
            }
        })
    }
}

fn segments(
    view: Viewport, stroke: &Stroke, committing: bool, mut visit: impl FnMut(Dot, Dot) -> Result<(), Error>,
) -> Result<(), Error> {
    if !(0.0 < stroke.width_pt && stroke.width_pt <= MAX_INK_WIDTH_PT) {
        return Err(Error::InvalidStroke);
    }
    let (first, rest) = stroke.samples.split_first().ok_or(Error::InvalidStroke)?;
    let mut a = Dot::checked(view, stroke, first, committing)?;
    if rest.is_empty() { return visit(a, a); }
    for sample in rest {
        let b = Dot::checked(view, stroke, sample, committing)?;
        visit(a, b)?;
        a = b;
    }
    Ok(())
}

/// The same clipped candidate rows and columns are charged whether or not pixels are written.
fn segment_rows(
    layout: Layout, a: Dot, b: Dot, work: &mut usize, mut visit: impl FnMut(usize, Range<usize>),
) -> Result<(), Error> {
    let r = a.r.max(b.r);
    if pixels(a.x.min(b.x) - r, a.x.max(b.x) + r, layout.w).is_empty() { return Ok(()); }
    let rows = pixels(a.y.min(b.y) - r, a.y.max(b.y) + r, layout.h);
    spend(work, rows.len())?;
    let (dx, dy) = (b.x - a.x, b.y - a.y);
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
        let cols = pixels(x0.min(x1) - r, x0.max(x1) + r, layout.w);
        spend(work, cols.len())?;
        visit(y, cols);
    }
    Ok(())
}

// One bit per pixel. A word's stamp logically clears it on the next stroke without scanning
// the frame for every marker. Stamps start at 1 and are never reused within a frame.
#[derive(Clone, Copy, Default)]
struct CoverageWord { bits: u64, stamp: usize }

const COVERAGE_BITS: usize = u64::BITS as usize;
// Use integer percentages and round once per channel for an exact, stable 45% source-over.
const HIGHLIGHT_PERCENT: u16 = (HIGHLIGHT_ALPHA * 100.0 + 0.5) as u16;

struct Brush<'a> {
    color: [u8; 4],
    coverage: Option<(&'a mut [CoverageWord], usize)>,
}

impl Brush<'_> {
    fn paint(&mut self, frame: &mut [u8], offset: usize) {
        let pixel = &mut frame[offset..offset + 4];
        let Some((words, stamp)) = &mut self.coverage else {
            pixel.copy_from_slice(&self.color);
            return;
        };
        let index = offset / 4;
        let word = &mut words[index / COVERAGE_BITS];
        let bit = 1u64 << (index % COVERAGE_BITS);
        if word.stamp != *stamp {
            *word = CoverageWord { bits: 0, stamp: *stamp };
        }
        if word.bits & bit != 0 { return; }
        word.bits |= bit;
        for (dst, src) in pixel[..3].iter_mut().zip(self.color) {
            let sum = u16::from(src) * HIGHLIGHT_PERCENT + u16::from(*dst) * (100 - HIGHLIGHT_PERCENT);
            *dst = ((sum + 50) / 100) as u8;
        }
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
    fn checked(view: Viewport, stroke: &Stroke, sample: &Sample, committing: bool) -> Result<Self, Error> {
        if !(0.0..=1.0).contains(&sample.p) {
            return Err(Error::InvalidStroke);
        }
        let project = |p: &Sample| view.to_view(p.x, p.y).map_err(|_| Error::InvalidStroke);
        let raw = project(sample)?;
        let mut stored = *sample;
        let (x, y) = if stroke.highlighter || committing {
            // V4 quantizes on commit. Draw the marker on that same grid without changing the
            // borrowed samples or letting quantization sanitize invalid input.
            quantize(&mut stored);
            project(&stored)?
        } else {
            raw
        };
        let pressure = if committing { stored.p } else { sample.p };
        let r = (f64::from(radius(stroke, pressure)) * view.scale()).max(MIN_PIXEL_RADIUS);
        Ok(Self { x, y, r })
    }
}

fn check_counts(committed: &[&Stroke], overlay: Option<&Stroke>, becoming_committed: bool) -> Result<(), Error> {
    if committed.len() + usize::from(becoming_committed) > MAX_VISIBLE_STROKES {
        return Err(Error::SampleLimit);
    }
    let mut samples = 0usize;
    for stroke in committed.iter().copied().chain(overlay) {
        if stroke.samples.len() > MAX_DRAFT_SAMPLES || stroke.samples.len() > MAX_FRAME_SAMPLES - samples {
            return Err(Error::SampleLimit);
        }
        samples += stroke.samples.len();
    }
    Ok(())
}

/// Count the exact work of this view with the completed lift spelled as the store will quantize
/// it. No raster, allocation, or partially published pixels are needed for admission.
pub(crate) fn check_committed_lift(
    width: u32, height: u32, view: Viewport, committed: &[&Stroke], lift: &Stroke,
) -> Result<(), Error> {
    let layout = Layout::checked(width, height)?;
    check_counts(committed, Some(lift), true)?;
    check_work(layout, view, committed.iter().map(|s| (*s, false)).chain([(lift, true)]))
}

/// The exact post-history frame already contains canonical stored strokes.
pub(crate) fn check_committed_frame(width: u32, height: u32, view: Viewport, committed: &[&Stroke]) -> Result<(), Error> {
    let layout = Layout::checked(width, height)?;
    check_counts(committed, None, false)?;
    check_work(layout, view, committed.iter().map(|s| (*s, false)))
}

fn check_work<'a>(layout: Layout, view: Viewport, strokes: impl Iterator<Item = (&'a Stroke, bool)>) -> Result<(), Error> {
    let mut work = MAX_INK_WORK;
    for (stroke, committing) in strokes {
        segments(view, stroke, committing, |a, b| segment_rows(layout, a, b, &mut work, |_, _| {}))?;
    }
    Ok(())
}

/// The front changes only after a fully successful render. A failed resize or partial raster never
/// changes the pixels or dimensions the consumer can read. The reusable work buffer is private.
#[derive(Default)]
pub struct Renderer {
    front: Option<Bitmap>,
    scratch: Option<Bitmap>,
    coverage: Vec<CoverageWord>,
}

impl Renderer {
    pub fn front(&self) -> Option<&Bitmap> { self.front.as_ref() }

    /// Committed strokes must already be culled and ordered back-to-front by the caller. Markers
    /// form a layer behind opaque ink, preserving input order within each layer. The overlay, if
    /// present, is last in its own layer. Refuse oversized input without publishing a partial frame.
    pub fn render(
        &mut self, width: u32, height: u32, view: Viewport, committed: &[&Stroke], overlay: Option<&Stroke>,
    ) -> Result<(), Error> {
        let layout = Layout::checked(width, height)?;
        check_counts(committed, overlay, false)?;
        let strokes = || committed.iter().copied().chain(overlay);
        let target = match &mut self.scratch {
            Some(frame) => { frame.resize(layout)?; frame }
            None => self.scratch.insert(Bitmap::new(layout)?),
        };
        target.guides(view);
        let mut work = MAX_INK_WORK;
        let mut markers = strokes().filter(|s| s.highlighter).peekable();
        if markers.peek().is_some() {
            // Checked layout has at most MAX_FRAME_BYTES / 4 pixels: the coverage mask with
            // stamps is at most 3 MiB on 64-bit. Initialize it only on marker frames, once per
            // frame including after a failed partial render. The ordinary pen path needs no mask.
            let len = (layout.bytes / 4).div_ceil(COVERAGE_BITS);
            self.coverage.try_reserve_exact(len.saturating_sub(self.coverage.len())).map_err(|_| Error::Allocation)?;
            self.coverage.resize(len, CoverageWord::default());
            self.coverage.fill(CoverageWord::default());
            for (i, stroke) in markers.enumerate() {
                target.stroke(view, stroke, Some((&mut self.coverage, i + 1)), &mut work)?;
            }
        }
        for stroke in strokes().filter(|s| !s.highlighter) {
            target.stroke(view, stroke, None, &mut work)?;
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
    fn marker(samples: &[Sample], width_pt: f32, color: [u8; 3]) -> Stroke {
        Stroke { samples: samples.to_vec(), color, width_pt, highlighter: true }
    }
    fn pixel(r: &Renderer, x: usize, y: usize) -> [u8; 4] {
        let frame = r.front().unwrap();
        let i = frame.stride() * y + x * 4;
        frame.bytes()[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn prospective_marker_redo_checks_the_exact_view_width() {
        let viewport = Viewport::new(4.0 / 3.0, 0.0).unwrap();
        let width_pt = crate::ink::mm_to_pt(50.0);
        let marks: Vec<_> = (0..100).map(|i| pt(150.0 + 3.0 * i as f32, 150.0, 0.5)).collect();
        let pass = marker(&marks, width_pt, INK);
        let tap = marker(&[pt(599.25, 150.0, 0.5)], width_pt, INK);
        let before = [&pass; 7];
        let after = [&pass, &pass, &pass, &pass, &pass, &pass, &pass, &tap];
        for (width, tap_cost, result) in [(800, 18_048, Ok(())), (1000, 35_532, Err(Error::WorkLimit))] {
            let layout = Layout::checked(width, 400).unwrap();
            let mut work = usize::MAX;
            segments(viewport, &tap, false, |a, b| segment_rows(layout, a, b, &mut work, |_, _| {})).unwrap();
            assert_eq!(usize::MAX - work, tap_cost);
            assert_eq!(check_committed_frame(width, 400, viewport, &before), Ok(()));
            assert_eq!(check_committed_frame(width, 400, viewport, &after), result);
        }
        assert_eq!(check_committed_lift(800, 400, viewport, &before, &tap), Ok(()));
    }

    #[test]
    fn fifty_mm_marker_has_the_same_exact_work_limit_at_commit_and_raster() {
        let viewport = Viewport::new(4.0 / 3.0, 0.0).unwrap();
        let layout = Layout::checked(800, 400).unwrap();
        let width = crate::ink::mm_to_pt(50.0);
        let marks: Vec<_> = (0..100).map(|i| pt(150.0 + 3.0 * i as f32, 150.0, 0.5)).collect();
        let pass = marker(&marks, width, INK);
        let tap = marker(&marks[..1], width, INK);
        let before = [&pass; 7];
        let mut work = usize::MAX;
        let mut used = |stroke| segments(viewport, stroke, true, |a, b| segment_rows(layout, a, b, &mut work, |_, _| {})).unwrap();
        before.iter().for_each(|s| used(s));
        used(&tap);
        assert_eq!(usize::MAX - work, 25_180_344);
        let mut tap_work = usize::MAX;
        segments(viewport, &tap, true, |a, b| segment_rows(layout, a, b, &mut tap_work, |_, _| {})).unwrap();
        assert_eq!(usize::MAX - work - (usize::MAX - tap_work), 25_144_812);
        assert_eq!(check_committed_lift(800, 400, viewport, &before[..6], &pass), Ok(()));
        assert_eq!(check_committed_lift(800, 400, viewport, &before, &tap), Err(Error::WorkLimit));
        let mut renderer = Renderer::default();
        renderer.render(800, 400, viewport, &before, None).unwrap();
        let last = renderer.front().unwrap().bytes().to_vec();
        assert_eq!(renderer.render(800, 400, viewport, &[&pass, &pass, &pass, &pass, &pass, &pass, &pass, &tap], None), Err(Error::WorkLimit));
        assert_eq!(renderer.front().unwrap().bytes(), last);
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
    fn marker_blends_once_over_page_rule_and_margin_despite_overlap_and_pressure() {
        let mut r = Renderer::default();
        let a = pt(10.5, 33.5, 0.0);
        let b = pt(41.5, 33.5, 1.0);
        let straight = marker(&[a, b], 4.0, [200, 100, 20]);
        let retraced = marker(&[a, b, b, a, b], 4.0, [200, 100, 20]);
        let no_pressure = marker(&[a, Sample { p: 0.0, ..b }], 4.0, [200, 100, 20]);
        r.render(44, 40, view(0.0), &[&straight], None).unwrap();
        assert_eq!(pixel(&r, 12, 32), [26, 62, 108, 0]); // Page.
        assert_eq!(pixel(&r, 12, 33), [57, 77, 100, 0]); // Rule.
        assert_eq!(pixel(&r, 37, 33), [9, 45, 170, 0]); // Margin.
        assert_eq!(pixel(&r, 12, 31), [26, 62, 108, 0]); // Closed disk boundary.
        assert_eq!(pixel(&r, 12, 30), bgrx(PAGE));
        let expected = r.front().unwrap().bytes().to_vec();
        for s in [&retraced, &no_pressure, &straight] {
            r.render(44, 40, view(0.0), &[s], None).unwrap();
            assert_eq!(r.front().unwrap().bytes(), expected);
        }
        r.render(44, 40, view(0.0), &[&straight, &straight], None).unwrap();
        assert_ne!(r.front().unwrap().bytes(), expected); // Different stroke occurrences blend again.
    }

    #[test]
    fn independently_ordered_layers_keep_marker_draft_behind_committed_pen() {
        let mut r = Renderer::default();
        let point = [pt(9.5, 9.5, 0.5)];
        let red = marker(&point, 4.0, [255, 0, 0]);
        let blue = marker(&point, 4.0, [0, 0, 255]);
        r.render(16, 16, view(0.0), &[&red], Some(&blue)).unwrap();
        assert_eq!(pixel(&r, 9, 9), bgrx([73, 9, 124]));
        r.render(16, 16, view(0.0), &[&blue, &red], None).unwrap();
        assert_eq!(pixel(&r, 9, 9), bgrx([125, 9, 72]));

        let opaque = pen(&point, 1.0);
        let mut opaque_later = opaque.clone();
        opaque_later.color = [9, 200, 21];
        r.render(16, 16, view(0.0), &[&opaque, &red, &opaque_later], Some(&blue)).unwrap();
        assert_eq!(pixel(&r, 9, 9), bgrx(opaque_later.color));
        assert_eq!(pixel(&r, 10, 9), bgrx([73, 9, 124]));
        r.render(16, 16, view(0.0), &[&opaque_later, &red, &blue], Some(&opaque)).unwrap();
        assert_eq!(pixel(&r, 9, 9), bgrx(opaque.color));
        assert_eq!(pixel(&r, 10, 9), bgrx([73, 9, 124]));
    }

    #[test]
    fn restored_marker_crossing_looks_the_same_as_a_draft_and_as_committed_ink() {
        use crate::demo_view::{DemoView, Lift, ViewSample};
        use nightink::demo_presets::PenPalette;
        use nightink::model::{Pen, PenKind};
        use nightink::tool::PenButtons;

        let mut r = Renderer::default();
        let viewport = view(0.0);
        let mut d = DemoView::new(viewport);
        let plain = Pen { kind: PenKind::Pen, color: INK, width_mm: 0.35 };
        let bright = Pen { kind: PenKind::Highlighter, color: [232, 122, 12], width_mm: 1.4 };
        let original = PenPalette::new(vec![plain.clone(), bright], 1).unwrap();
        let restored = PenPalette::from_setting(Some(&original.encode()));
        d.set_pen(restored.active_pen().clone()).unwrap();
        let buttons = PenButtons::default();
        d.begin(ViewSample { x: 1.5, y: 1.5, pressure: 0.0 }, buttons, 1.0).unwrap();
        for (x, y, pressure, time_ms) in [(11.5, 11.5, 1.0, 2.0), (11.5, 1.5, 0.1, 3.0), (1.5, 11.5, 0.9, 4.0)] {
            d.update(ViewSample { x, y, pressure }, buttons, time_ms).unwrap();
        }
        let opaque = pen(&[pt(11.5, 11.5, 0.5)], 1.0);
        r.render(16, 16, viewport, &[&opaque], Some(d.draft().unwrap().stroke)).unwrap();
        assert_eq!(pixel(&r, 6, 6), [22, 72, 122, 0]); // Both diagonals cover this only once.
        assert_eq!(pixel(&r, 11, 11), bgrx(INK)); // Non-collinear join behind existing ink.
        let preview = r.front().unwrap().bytes().to_vec();

        let Lift::Finished(lift) = d.finish(buttons, 5.0).unwrap() else { panic!("expected a marker") };
        d.set_pen(plain).unwrap();
        r.render(16, 16, viewport, &[&opaque, &lift], None).unwrap();
        assert_eq!(r.front().unwrap().bytes(), preview);
    }

    #[test]
    fn off_grid_marker_matches_preview_commit_and_v4_roundtrip() {
        use crate::ink::mm_to_pt;
        use nightink::model::{decode_ink, encode_ink, Item};

        let mut r = Renderer::default();
        let viewport = view(0.0);
        let raw = pt(5.25 + 1.0 / 1024.0, 6.5, 0.5 + 1.0 / 8192.0);
        let width_pt = mm_to_pt(0.35);
        let draft = marker(&[raw], width_pt, [232, 122, 12]);
        let item = Item::ink(1, 1, draft.clone());
        let committed = item.stroke().unwrap();
        assert_eq!(committed.samples, [pt(5.25, 6.5, 0.5)]);
        let encoded = encode_ink(committed);
        let reopened = decode_ink(&encoded).unwrap();
        assert_eq!(encode_ink(&draft), encoded);
        assert_eq!(&reopened, committed);

        r.render(12, 12, viewport, &[], Some(&draft)).unwrap();
        let preview = r.front().unwrap().bytes().to_vec();
        for ink in [committed, &reopened] {
            r.render(12, 12, viewport, &[ink], None).unwrap();
            assert_eq!(pixel(&r, 4, 6), [22, 72, 122, 0]);
            assert_eq!(r.front().unwrap().bytes(), preview);
        }
        assert_eq!(draft.samples, [raw]); // Rendering never modifies the caller's sample.

        let plain = pen(&[raw], width_pt);
        r.render(12, 12, viewport, &[], Some(&plain)).unwrap();
        assert_eq!(pixel(&r, 4, 6), bgrx(PAGE)); // Ordinary pen still uses the raw disk.
        assert_eq!(pixel(&r, 5, 6), bgrx(INK));
    }

    #[test]
    fn committed_stroke_limit_excludes_overlay_and_refuses_extra_commit_atomically() {
        let mut r = Renderer::default();
        let viewport = view(0.0);
        let under = pen(&[pt(1.5, 1.5, 0.5)], 1.0);
        let top = marker(&[pt(6.5, 6.5, 0.5)], 2.0, [232, 122, 12]);
        let mut strokes = vec![&under; MAX_VISIBLE_STROKES];
        r.render(8, 8, viewport, &strokes, Some(&top)).unwrap();
        assert_eq!(pixel(&r, 6, 6), [22, 72, 122, 0]);
        let old = r.front().unwrap().bytes().to_vec();
        strokes.push(&top);
        assert_eq!(r.render(9, 9, viewport, &strokes, None), Err(Error::SampleLimit));
        let frame = r.front().unwrap();
        assert_eq!((frame.width(), frame.height()), (8, 8));
        assert_eq!(frame.bytes(), old);
    }

    #[test]
    fn marker_mask_clips_extreme_coordinates_and_crosses_word_and_row_edges() {
        use crate::demo_view::{MAX_PAGE_POINT_PT, MAX_SCALE};
        let mut r = Renderer::default();
        let extreme = MAX_PAGE_POINT_PT as f32;
        let large = marker(&[pt(-extreme, -extreme, 0.0), pt(extreme, extreme, 1.0)], 0.2, [255; 3]);
        let right = marker(&[pt(1.0, -extreme, 1.0), pt(1.0, extreme, 0.0)], 0.05, [255; 3]);
        let outside = marker(&[pt(-extreme, -extreme, 0.5), pt(-extreme, extreme, 0.5)], 256.0, [0; 3]);
        let zoom = Viewport::new(MAX_SCALE, 0.0).unwrap();
        r.render(65, 65, zoom, &[&outside, &large, &right], None).unwrap();
        assert_ne!(pixel(&r, 0, 0), bgrx(RULE));
        assert_ne!(pixel(&r, 63, 24), bgrx(PAGE));
        assert_ne!(pixel(&r, 64, 24), bgrx(PAGE));
        assert_ne!(pixel(&r, 64, 64), bgrx(PAGE));
        assert_eq!(pixel(&r, 0, 64), bgrx(PAGE));
    }

    #[test]
    fn marker_failures_keep_prior_frame_and_mask_does_not_leak_into_retry() {
        let mut r = Renderer::default();
        let tap = marker(&[pt(2.5, 2.5, 0.1)], 3.0, [255; 3]);
        r.render(3, 5, view(0.0), &[&tap], None).unwrap();
        let old = r.front().unwrap().bytes().to_vec();
        let partial = marker(&[pt(2.5, 2.5, 1.0), pt(4.5, 4.5, 0.5), pt(1.0, 1.0, f32::NAN)], 3.0, [0; 3]);
        let many = marker(&vec![pt(2.0, 0.0, 1.0); MAX_DRAFT_SAMPLES], 256.0, [0; 3]);
        let zoom = Viewport::new(64.0, 0.0).unwrap();
        assert_eq!(r.render(7, 9, view(0.0), &[], Some(&partial)), Err(Error::InvalidStroke));
        assert_eq!(r.render(256, 256, zoom, &[], Some(&many)), Err(Error::WorkLimit));
        let frame = r.front().unwrap();
        assert_eq!((frame.width(), frame.height(), frame.stride()), (3, 5, 12));
        assert_eq!(frame.bytes(), old);
        r.render(3, 5, view(0.0), &[&tap], None).unwrap();
        assert_eq!(r.front().unwrap().bytes(), old);
    }

    #[test]
    fn marker_validation_and_aggregate_sample_cap_match_ordinary_ink() {
        let mut r = Renderer::default();
        for width_pt in [f32::NAN, f32::INFINITY, 0.0, -1.0, 256.01] {
            let bad = marker(&[pt(0.0, 0.0, 0.5)], width_pt, [0; 3]);
            assert_eq!(r.render(10, 10, view(0.0), &[&bad], None), Err(Error::InvalidStroke));
        }
        let bad = marker(&[], 3.0, [0; 3]);
        assert_eq!(r.render(10, 10, view(0.0), &[], Some(&bad)), Err(Error::InvalidStroke));
        for pressure in [-0.001, 1.001] {
            let bad = marker(&[pt(1.0, 1.0, pressure)], 3.0, [0; 3]);
            assert_eq!(r.render(10, 10, view(0.0), &[], Some(&bad)), Err(Error::InvalidStroke));
        }
        let long = marker(&vec![pt(0.0, 0.0, 0.5); MAX_DRAFT_SAMPLES], 1.0, [0; 3]);
        let count = MAX_FRAME_SAMPLES / MAX_DRAFT_SAMPLES;
        assert_eq!(r.render(10, 10, view(0.0), &vec![&long; count], Some(&long)), Err(Error::SampleLimit));
        assert!(r.front().is_none());
    }
}
