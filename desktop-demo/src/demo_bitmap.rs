//! Bounded CPU drawing into a top-down 32-bit BI_RGB-compatible BGRX buffer. No platform code.
//!
//! Stroke segments sweep a disk whose radius interpolates with pen pressure, or stays fixed for
//! highlighters. Binary coverage uses pixel centers; there is no production smoothing here.
//! Highlighters blend once per stroke and all go behind opaque ink, including the draft overlay.

use crate::defaults::{PAGE, RULE_WIDTH_PT, SCREEN_MARGIN, SCREEN_RULE};
use crate::demo_view::{PageGuides, Viewport, MAX_DRAFT_SAMPLES};
use crate::ink::{radius, Sample, Stroke};
use nightink::image_asset::{Picture, PlacedImage};
use nightink::model::{quantize, Id, Lines, Look, Rect, HIGHLIGHT_ALPHA};
use std::ops::Range;
use std::sync::{Arc, Weak};
use std::thread;

mod paper;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod live;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) mod page_png;
mod room;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) mod cuts;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod ruler;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod lasso;
use crate::ruler::Ruler;
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) mod study;
pub(crate) const ROOM_GROUND: [u8; 3] = [47, 44, 42];

pub const MAX_DIMENSION: u32 = 4096;
pub const MAX_FRAME_BYTES: usize = 48 * 1024 * 1024;
pub use nightink::demo_bridge::{MAX_VISIBLE_SAMPLES as MAX_FRAME_SAMPLES, MAX_VISIBLE_STROKES};
const MAX_BANDS: usize = 6; // includes the caller
const MAX_INK_WIDTH_PT: f32 = 256.0;
const PDF_END_COLOR: [u8; 3] = [67, 75, 92];
const PDF_DASH: usize = 8;
const PDF_DASH_PERIOD: usize = 14;
const MIN_PIXEL_RADIUS: f64 = 0.75;
pub(crate) const BASE_PAGE_SCALE: f64 = 96.0 / 72.0;
const MAX_INK_WORK: usize = 24 * 1024 * 1024; // legacy candidate rows plus pixel tests
const MAX_NATIVE_INK_WORK: usize = 4 * MAX_INK_WORK; // absolute guard, even during runtime zoom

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
    sparse_dots: bool, // Part of the scroll and picture-cache keys.
    live_marker: usize, // Nonzero only when seeding an active highlighter mask.
    mark_ink: bool, // Only for a settled screen selection. X=255 protects all ink, even markers.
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
        Ok(Self { w, h, stride, bytes, sparse_dots: false, live_marker: 0, mark_ink: false })
    }
}

const ROW_WORDS: usize = (MAX_DIMENSION as usize).div_ceil(64);
// One optional late refresh per exact view, at most 16 scanlines (256 KiB at maximum width).
// Dense runs of nearer-than-usual ends use this prefix; the next normal paint can show all ends.
const LATE_GUIDE_ROW_LIMIT: usize = 16;

// A screen decoration, never a document item. The prepared patch is immutable:
// cache identity includes the picture, not just its destination. Coordinates in
// the renderer are canvas px; the separate chrome band uses client px instead.
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
#[derive(Clone, Debug)]
pub(crate) struct HeadingPatch {
    pub rect: crate::demo_ui::Box2,
    pub width: usize,
    pub height: usize,
    pub pixels: Arc<Vec<u8>>,
}
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl PartialEq for HeadingPatch {
    fn eq(&self, other: &Self) -> bool {
        self.rect == other.rect && Arc::ptr_eq(&self.pixels, &other.pixels)
    }
}
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl Eq for HeadingPatch {}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl HeadingPatch {
    fn paint(&self, target: &mut Band<'_>, paper_band: Option<Range<f64>>) {
        let r = self.rect;
        let start = r.x.max(0) as usize;
        let end = (r.x + r.w).max(0).min(target.layout.w as i32) as usize;
        if start >= end { return; }
        let (mut top, mut bottom) = (target.rows.start.max(r.y.max(0) as usize),
            target.rows.end.min((r.y + r.h).max(0) as usize));
        if let Some(band) = paper_band {
            // Rounded title-image dimensions must never eat the first rule below.
            top = top.max((band.start - 0.5).ceil() as usize);
            bottom = bottom.min((band.end - 0.5).ceil() as usize);
        }
        for y in top..bottom {
            // Late dashes cannot overwrite lettering, even on an empty page.
            target.ink_rows.insert(y);
            let sy = ((2 * (y as i32 - r.y) + 1) as usize * self.height) / (2 * r.h as usize);
            let at = (y - target.rows.start) * target.layout.stride;
            let dst = &mut target.bytes[at + start * 4..at + end * 4];
            let row = &self.pixels[sy * self.width * 4..];
            if r.w as usize == self.width {
                let left = (start as i32 - r.x) as usize * 4;
                dst.copy_from_slice(&row[left..left + (end - start) * 4]);
            } else {
                for (x, pixel) in (start..end).zip(dst.chunks_exact_mut(4)) {
                    let col = ((2 * (x as i32 - r.x) + 1) as usize * self.width) / (2 * r.w as usize);
                    pixel.copy_from_slice(&row[4 * col..4 * col + 4]);
                }
            }
        }
    }
}

// Dashed page ends plus an optional transient room band in raster rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GuideRows {
    bits: [u64; ROW_WORDS],
    room: Option<room::Ground>,
    paper_heading: Option<u32>, // exact finite f32 bits; part of the background identity
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    cuts: Option<Arc<cuts::Layer>>,
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    heading: Option<HeadingPatch>,
}

impl Default for GuideRows {
    fn default() -> Self { Self {
        bits: [0; ROW_WORDS], room: None, paper_heading: None,
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        cuts: None,
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        heading: None,
    } }
}

impl GuideRows {
    fn heading_band(&self, view: Viewport) -> Option<Range<f64>> {
        let top = f64::from(f32::from_bits(self.paper_heading?));
        Some(view.guide_y(top)..view.guide_y(top + nightink::export_layout::HEADING_BAND_PT))
    }

    pub(crate) fn from_plan(plan: &PageGuides, view: Viewport, height: u32) -> Self {
        let mut rows = Self::default();
        for guide in plan.visible(view, height.min(MAX_DIMENSION)) {
            rows.insert(view.guide_y(guide.y_pt).floor() as usize);
        }
        rows
    }

    pub(crate) fn insert(&mut self, y: usize) {
        self.bits[y / 64] |= 1_u64 << (y % 64);
    }

    fn contains(&self, y: usize) -> bool {
        self.bits[y / 64] & (1_u64 << (y % 64)) != 0
    }

    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn is_empty(&self) -> bool { self.bits.iter().all(|bits| *bits == 0) }

    pub(crate) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.bits.iter().enumerate().filter(|(_, bits)| **bits != 0).flat_map(|(i, bits)| {
            (0..64).filter(move |bit| bits & (1 << bit) != 0).map(move |bit| i * 64 + bit)
        })
    }
}

// Own the bytes across native calls; a reentrant ordinary paint can still borrow the live bitmap.
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) struct LateGuidePatch {
    rows: GuideRows,
    stride: usize,
    bytes: Vec<u8>,
}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl LateGuidePatch {
    pub(crate) fn rows(&self) -> impl Iterator<Item = (usize, &[u8])> {
        self.rows.iter().zip(self.bytes.chunks_exact(self.stride))
    }
}

pub struct Bitmap {
    // Only an unadorned native render can supply rows to the same committed page.
    scroll: Option<(Viewport, Look, GuideRows)>,
    // Preview edges belong to the published pixels, not a pending renderer request.
    pub(crate) paper_rgb: [u8; 3],
    pub(crate) stroke_count: usize,
    pub(crate) room_label: Option<(i32, i32)>, // centre row and signed whole-line count
    layout: Layout,
    bytes: Vec<u8>,
    ink_rows: GuideRows,
}

impl Bitmap {
    pub fn width(&self) -> u32 { self.layout.w }
    pub fn height(&self) -> u32 { self.layout.h }
    pub fn stride(&self) -> usize { self.layout.stride }
    pub fn bytes(&self) -> &[u8] { &self.bytes }

    fn new(layout: Layout) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        overwrite_size(&mut bytes, layout.bytes)?;
        Ok(Self { layout, bytes, paper_rgb: PAGE, scroll: None, room_label: None, stroke_count: 0, ink_rows: GuideRows::default() })
    }

    fn resize(&mut self, layout: Layout) -> Result<(), Error> {
        overwrite_size(&mut self.bytes, layout.bytes)?;
        self.scroll = None;
        self.room_label = None;
        self.layout = layout;
        Ok(())
    }

    // If any paper, scale, horizontal origin, phase or guide differs in the overlap,
    // the same visible rows need not have the same pixels. Fall back to the full raster.
    fn scroll_strip(&self, layout: Layout, old: Viewport, view: Viewport, paper: Look,
        rows: &GuideRows,
    ) -> Option<Range<usize>> {
        let (base, look, ends) = self.scroll.as_ref()?;
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        if ends.heading.is_some() || rows.heading.is_some() || !cuts::same_source(ends, rows) { return None; }
        if ends.paper_heading != rows.paper_heading { return None; }
        if self.layout != layout || *base != old || *look != paper || old.scale() != view.scale()
            || old.scroll_x_pt() != view.scroll_x_pt() { return None; }
        let (a, b) = (RowOrigin::new(old), RowOrigin::new(view));
        let h = layout.h as usize;
        let step = a.row.abs_diff(b.row);
        // Long jumps are better served by the existing parallel full raster.
        if a.phase != b.phase || step == 0 || step > h / 4 { return None; }
        let (src, dst, strip) = if b.row > a.row { (step, 0, h - step..h) } else { (0, step, 0..step) };
        (0..h - step).all(|i| ends.contains(src + i) == rows.contains(dst + i)).then_some(strip)
    }

    fn copy_overlap(&self, target: &mut Self, strip: Range<usize>) {
        let n = self.height() as usize - strip.len();
        let (src, dst) = if strip.start == 0 { (0, strip.len()) } else { (strip.len(), 0) };
        let stride = self.stride();
        target.bytes[dst * stride..(dst + n) * stride]
            .copy_from_slice(&self.bytes[src * stride..(src + n) * stride]);
        target.ink_rows = GuideRows::default();
        for i in 0..n {
            if self.ink_rows.contains(src + i) { target.ink_rows.insert(dst + i); }
        }
    }

    fn page_ends(&mut self, rows: &GuideRows) {
        self.scroll = None;
        let stride = self.layout.stride;
        let height = self.height() as usize;
        for y in rows.iter().take_while(|y| *y < height) {
            dash_row(&mut self.bytes[y * stride..(y + 1) * stride]);
        }
    }

    /// Only completely ink-free raster rows are eligible, including for page-color strokes and
    /// marker blends. A conservative candidate row may be skipped, but never overwritten.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn late_guide_patch(&self, desired: &GuideRows) -> Option<LateGuidePatch> {
        let height = self.height() as usize;
        let stride = self.stride();
        let mut rows = GuideRows::default();
        let mut n = 0;
        for y in desired.iter().take_while(|y| *y < height)
            .filter(|&y| !self.ink_rows.contains(y)).take(LATE_GUIDE_ROW_LIMIT)
        {
            rows.insert(y);
            n += 1;
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(n * stride).ok()?;
        for y in rows.iter() {
            let start = bytes.len();
            bytes.extend_from_slice(&self.bytes[y * stride..(y + 1) * stride]);
            dash_row(&mut bytes[start..]);
        }
        Some(LateGuidePatch { rows, stride, bytes })
    }

    /// Keep target pixel coordinates, including the fractional right/bottom edges. Only
    /// the sampling resolution changes: the frame still covers the exact same viewport.
    fn expand_legacy(&mut self, source: &Self, ratio: f64) {
        let source_index = |pixel: usize, limit: u32| (((pixel as f64 + 0.5) / ratio) as usize).min(limit as usize - 1);
        let mut offsets = [0; MAX_DIMENSION as usize];
        let offsets = &mut offsets[..self.layout.w as usize];
        for (x, offset) in offsets.iter_mut().enumerate() { *offset = source_index(x, source.width()) * 4; }
        self.ink_rows = GuideRows::default();
        for (y, row) in self.bytes.chunks_exact_mut(self.layout.stride).enumerate() {
            let sy = source_index(y, source.height());
            if source.ink_rows.contains(sy) { self.ink_rows.insert(y); }
            let start = sy * source.layout.stride;
            let src = &source.bytes[start..start + source.layout.stride];
            for (dst, &x) in row.chunks_exact_mut(4).zip(offsets.iter()) {
                dst.copy_from_slice(&src[x..x + 4]);
            }
        }
    }
}

// Keep all projection and pixel tests in absolute frame coordinates. Only the byte and
// coverage offsets are local to the band. Each band replays the same two ordered layers.
// Only screen frames use the fixed-size late-guide row bitsets. Export bands
// use absolute row indices up to 65534, and have no dashes or room overlays.
type Band<'a> = PageBand<'a, true>;
struct PageBand<'a, const SCREEN: bool> {
    layout: Layout,
    paper: Look,
    rows: Range<usize>,
    bytes: &'a mut [u8],
    ink_rows: &'a mut GuideRows,
}

impl<const SCREEN: bool> PageBand<'_, SCREEN> {
    fn guides(&mut self, view: Viewport, rows: &GuideRows) {
        let scale = view.scale();
        let spacing = f64::from(self.paper.rule_spacing_pt());
        let step = spacing * scale;
        let half_line = (f64::from(RULE_WIDTH_PT) * scale).max(1.0) / 2.0;
        let w = self.layout.w;
        if self.paper.lines == Lines::Dotted {
            self.dots(view, rows);
            return;
        }
        let guides = self.paper.paper_guides();
        let margins = [guides.margin_x_pt, guides.divider_x_pt].map(|x| {
            let Some(x) = x else { return 0..0 };
            let px = (x - view.scroll_x_pt()) * scale;
            pixels(px - half_line, px + half_line, w)
        });
        let check = (self.paper.lines == Lines::Checklist && step >= 4.)
            .then(|| paper::Check::new(self.paper, view, w));
        let paper = bgrx(self.paper.paper);
        let rule = bgrx(self.paper.guide_color(SCREEN_RULE));
        let margin_color = bgrx(self.paper.guide_color(SCREEN_MARGIN));
        let on_rule = |scroll: f64, pixel: usize| {
            if SCREEN {
                let pt = scroll + (pixel as f64 + 0.5) / scale;
                let phase = pt.rem_euclid(spacing) * scale;
                step >= 4.0 && phase.min(step - phase) <= half_line
            } else {
                // Project the nearest rule once in the global pixel grid. Both
                // sides of a half-pixel tie compare with exactly the same line,
                // not two separately rounded distances converted back to points.
                let center = pixel as f64 + 0.5;
                let offset = scroll * scale;
                let line = ((offset + center) / step).round() * step - offset;
                (center - line).abs() <= half_line
            }
        };
        let columns: Vec<usize> = if self.paper.lines.vertical() {
            (0..w as usize).filter(|&x| on_rule(view.scroll_x_pt(), x)).collect()
        } else { Vec::new() };
        let origin = RowOrigin::new(view);
        let offset = self.paper.rule_offset_pt();
        let heading = rows.heading_band(view);
        for (y, row) in self.bytes.chunks_exact_mut(self.layout.stride).enumerate() {
            let y = self.rows.start + y;
            let centre = y as f64 + 0.5;
            let patterned = !heading.as_ref().is_some_and(|band| band.contains(&centre));
            // A rule centered at the writing boundary belongs to the writing
            // even if its near edge would project just inside the heading.
            let first_rule_edge = heading.as_ref().is_some_and(|band| {
                if centre >= band.end || centre < band.end - half_line { return false; }
                let py = origin.phase - offset * scale + (origin.row + y) as f64 + 0.5;
                centre + ((py / step).round() * step - py) >= band.end
            });
            let ruled = (patterned || first_rule_edge) && !matches!(self.paper.lines, Lines::Blank | Lines::Vertical) && if SCREEN {
                on_rule(origin.phase / scale - offset, origin.row + y)
            } else {
                on_rule(view.scroll_y_pt() - offset, y)
            };
            let line_color = if ruled { rule } else { paper };
            let pixels = row.as_chunks_mut::<4>().0;
            pixels.fill(line_color);
            pixels[margins[0].clone()].fill(margin_color);
            if patterned {
                pixels[margins[1].clone()].fill(margin_color);
                if let Some(check) = &check {
                    check.paint(pixels, origin.phase - offset * scale + (origin.row + y) as f64 + 0.5,
                        centre, heading.as_ref());
                }
                for &x in &columns { pixels[x] = rule; }
            }
            if SCREEN && rows.contains(y) { dash_row(row); }
        }
    }

    // Sample at pixel centers in absolute view coordinates; index bytes relative to this band.
    fn image(&mut self, view: Viewport, image: &PlacedImage, clip: Range<usize>) {
        self.image_before(view, image, clip, self.layout.h as usize);
    }

    fn image_before(&mut self, view: Viewport, image: &PlacedImage, clip: Range<usize>, bottom: usize) {
        let r = image.rect;
        let scale = view.scale();
        let left = (f64::from(r.x0) - view.scroll_x_pt()) * scale;
        let top = view.guide_y(r.y0.into());
        let width = f64::from(r.w()) * scale;
        let height = f64::from(r.h()) * scale;
        let cols = pixels(left, left + width, self.layout.w);
        let cols = cols.start.max(clip.start)..cols.end.min(clip.end);
        if cols.is_empty() { return; }
        let rows = pixels(top, top + height, self.layout.h);
        let p = &image.picture;
        let sx = p.width() as f64 / width;
        let sy = p.height() as f64 / height;
        for y in rows.start.max(self.rows.start)..rows.end.min(self.rows.end).min(bottom) {
            let src = (((y as f64 + 0.5 - top) * sy) as usize).min(p.height() - 1) * p.width();
            let start = (y - self.rows.start) * self.layout.stride;
            let row = self.bytes[start..start + self.layout.stride].as_chunks_mut::<4>().0;
            let sample = |x: usize| src + (((x as f64 + 0.5 - left) * sx) as usize).min(p.width() - 1);
            let mut painted = false;
            if let Some(alpha) = p.alpha() {
                for x in cols.clone() {
                    let i = sample(x);
                    match alpha[i] {
                        0 => continue,
                        255 => row[x] = bgrx(p.pixels()[i]),
                        opacity => {
                            let source = bgrx(p.pixels()[i]);
                            let a = u32::from(opacity);
                            for c in 0..3 {
                                row[x][c] = ((u32::from(source[c]) * a + u32::from(row[x][c]) * (255 - a) + 127) / 255) as u8;
                            }
                        }
                    }
                    painted = true;
                }
            } else {
                for x in cols.clone() { row[x] = bgrx(p.pixels()[sample(x)]); }
                painted = true;
            }
            // Late guides may run through transparent rows, not through letters.
            if SCREEN && painted { self.ink_rows.insert(y); }
        }
    }

}

impl PageBand<'_, true> {
    fn background(&mut self, view: Viewport, rows: &GuideRows, images: &[PlacedImage]) {
        self.guides(view, rows);
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        if let Some(heading) = &rows.heading {
            let mut band = rows.heading_band(view);
            if let Some(band) = &mut band {
                // Leave the entire first writing line (or dot) uncovered.
                // The date row already has padding at this edge.
                band.end -= heading_edge_clearance(self.paper.lines, view.scale());
            }
            heading.paint(self, band);
        }
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        if let Some(cuts) = &rows.cuts { cuts.paint(self); }
        if let Some(room) = &rows.room { room.paint(self); }
        for image in images { self.image(view, image, 0..self.layout.w as usize); }
    }

    fn draw<'a>(&mut self, view: Viewport, images: &[PlacedImage], strokes: impl Iterator<Item = &'a Stroke> + Clone,
        coverage: &mut [CoverageWord], budget: usize, rows: &GuideRows, cached: Option<&Bitmap>, ruler: Option<&Ruler>,
    ) -> Result<usize, Error> {
        if let Some(base) = cached {
            let start = self.rows.start * self.layout.stride;
            self.bytes.copy_from_slice(&base.bytes[start..self.rows.end * self.layout.stride]);
            if let Some(draft) = images.last().filter(|i| text_draft(i)) {
                self.image(view, draft, 0..self.layout.w as usize);
            }
        } else {
            self.background(view, rows, images);
        }
        // Screen-only, after copying pictures and before painting any ink.
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        if let Some(r) = ruler { self.paint_ruler(r, view.scale()); }
        self.ink(view, strokes, coverage, budget)
    }
}

impl<const SCREEN: bool> PageBand<'_, SCREEN> {
    fn ink<'a>(&mut self, view: Viewport, strokes: impl Iterator<Item = &'a Stroke> + Clone,
        coverage: &mut [CoverageWord], budget: usize,
    ) -> Result<usize, Error> {
        coverage.fill(CoverageWord::default());
        let mut work = budget;
        for (i, stroke) in strokes.clone().filter(|s| s.highlighter).enumerate() {
            self.stroke(view, stroke, Some((coverage, i + 1)), &mut work, |cols| cols)?;
        }
        for stroke in strokes.filter(|s| !s.highlighter) {
            self.stroke(view, stroke, None, &mut work, |cols| cols)?;
        }
        Ok(budget - work)
    }

    fn stroke(
        &mut self, view: Viewport, stroke: &Stroke, coverage: Option<(&mut [CoverageWord], usize)>, work: &mut usize,
        clip: impl Fn(Range<usize>) -> Range<usize>,
    ) -> Result<(), Error> {
        if SCREEN && self.bytes.len() < self.layout.bytes {
            // Reject only strokes wholly above/below this band; an extra pixel covers
            // marker quantization even at MAX_SCALE.
            let r = (f64::from(radius(stroke, 1.0)) * view.scale()).max(MIN_PIXEL_RADIUS) + 1.0;
            let y = |p: &Sample| view.guide_y(f64::from(p.y));
            if stroke.samples.iter().all(|p| y(p) < self.rows.start as f64 - r) ||
               stroke.samples.iter().all(|p| y(p) > self.rows.end as f64 + r) { return Ok(()); }
        }
        let mut brush = Brush { color: bgrx(stroke.color), coverage };
        // The live marker may never blend twice or cover opaque ink, even
        // where that ink happens to match the paper. Earlier markers are fair game.
        let marker = self.layout.live_marker;
        if SCREEN && (self.layout.mark_ink || marker != 0 && brush.coverage.as_ref().is_none_or(|(_, stamp)| *stamp == marker)) {
            brush.color[3] = 255;
        }
        let mut stationary = false;
        segments(view, stroke, false, |a, b| {
            // Consecutive stationary segments share the same dot. Charge them all but paint once.
            let repeat = stationary && a == b;
            stationary = a == b;
            self.segment(a, b, &mut brush, work, repeat, &clip)
        })
    }

    fn segment(&mut self, a: Dot, b: Dot, brush: &mut Brush<'_>, work: &mut usize, repeat: bool,
        clip: impl Fn(Range<usize>) -> Range<usize>) -> Result<(), Error> {
        let (dx, dy, dr) = (b.x - a.x, b.y - a.y, b.r - a.r);
        let curve = dx * dx + dy * dy - dr * dr;
        segment_rows_in(self.layout, self.rows.clone(), a, b, work, |y, cols| {
            if repeat { return; }
            // The same charged row walker marks a conservative footprint, without touching
            // ink geometry, blending, or spending a second pass over committed samples.
            if SCREEN && !cols.is_empty() { self.ink_rows.insert(y); }
            let center_y = (a.row + y) as f64 + 0.5;
            let row = (y - self.rows.start) * self.layout.w as usize;
            let py = center_y - a.y;
            let inside = |x: usize| {
                let px = x as f64 + 0.5 - a.x;
                let covers = |t: f64| {
                    let (x, y, r) = (px - t * dx, py - t * dy, a.r + t * dr);
                    x * x + y * y <= r * r
                };
                // Minimize |pixel - center(t)|² - r(t)² over 0..=1. If this quadratic is
                // concave or linear, the minimum is at an endpoint, including stationary dots.
                if curve > 0.0 {
                    covers(((px * dx + py * dy + a.r * dr) / curve).clamp(0.0, 1.0))
                } else {
                    covers(0.0) || covers(1.0)
                }
            };
            brush.paint_row(self.bytes.as_chunks_mut::<4>().0, row, clip(cols), inside);
        })
    }
}

fn segments(
    view: Viewport, stroke: &Stroke, committing: bool, visit: impl FnMut(Dot, Dot) -> Result<(), Error>,
) -> Result<(), Error> {
    segments_from(view, stroke, committing, 0, visit)
}

fn segments_from(
    view: Viewport, stroke: &Stroke, committing: bool, first: usize, mut visit: impl FnMut(Dot, Dot) -> Result<(), Error>,
) -> Result<(), Error> {
    if !(0.0 < stroke.width_pt && stroke.width_pt <= MAX_INK_WIDTH_PT) {
        return Err(Error::InvalidStroke);
    }
    let (first, rest) = stroke.samples[first..].split_first().ok_or(Error::InvalidStroke)?;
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
    layout: Layout, a: Dot, b: Dot, work: &mut usize, visit: impl FnMut(usize, Range<usize>),
) -> Result<(), Error> {
    segment_rows_in(layout, 0..layout.h as usize, a, b, work, visit)
}

fn segment_rows_in(
    layout: Layout, band: Range<usize>, a: Dot, b: Dot, work: &mut usize, mut visit: impl FnMut(usize, Range<usize>),
) -> Result<(), Error> {
    let r = a.r.max(b.r);
    if pixels(a.x.min(b.x) - r, a.x.max(b.x) + r, layout.w).is_empty() { return Ok(()); }
    let extent = pixels(a.y.min(b.y) - r, a.y.max(b.y) + r, a.row as u32 + layout.h);
    let mut rows = extent.start.saturating_sub(a.row)..extent.end.saturating_sub(a.row);
    rows.start = rows.start.max(band.start);
    rows.end = rows.end.min(band.end);
    spend(work, rows.len())?;
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    for y in rows {
        let center_y = (a.row + y) as f64 + 0.5;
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
    fn paint_row(&mut self, pixels: &mut [[u8; 4]], row: usize, cols: Range<usize>, inside: impl Fn(usize) -> bool) {
        let Some((words, stamp)) = &mut self.coverage else {
            for x in cols {
                if inside(x) { pixels[row + x] = self.color; }
            }
            return;
        };
        // Intersect each word with the clipped columns *before* testing geometry.
        // Broad swipes revisit most of the same pixels at every sample.
        let end = row + cols.end;
        let mut i = row + cols.start;
        while i < end {
            let word = &mut words[i / COVERAGE_BITS];
            if word.stamp != *stamp { *word = CoverageWord { bits: 0, stamp: *stamp }; }
            let base = i / COVERAGE_BITS * COVERAGE_BITS;
            let stop = end.min(base + COVERAGE_BITS);
            let clipped = (u64::MAX << (i - base)) & (u64::MAX >> (base + COVERAGE_BITS - stop));
            let mut candidates = clipped & !word.bits;
            while candidates != 0 {
                let bit = candidates.trailing_zeros() as usize;
                let index = base + bit;
                if inside(index - row) {
                    word.bits |= 1 << bit;
                    pixels[index][3] = self.color[3];
                    for (dst, src) in pixels[index][..3].iter_mut().zip(self.color) {
                        let sum = u16::from(src) * HIGHLIGHT_PERCENT + u16::from(*dst) * (100 - HIGHLIGHT_PERCENT);
                        *dst = ((sum + 50) / 100) as u8;
                    }
                }
                candidates &= candidates - 1;
            }
            i = stop;
        }
    }
}

fn overwrite_size(bytes: &mut Vec<u8>, len: usize) -> Result<(), Error> {
    bytes.try_reserve_exact(len.saturating_sub(bytes.len())).map_err(|_| Error::Allocation)?;
    bytes.resize(len, 0);
    Ok(())
}

fn dash_row(row: &mut [u8]) {
    let color = bgrx(PDF_END_COLOR);
    for run in row.chunks_mut(PDF_DASH_PERIOD * 4) {
        let len = run.len().min(PDF_DASH * 4);
        for pixel in run[..len].chunks_exact_mut(4) { pixel.copy_from_slice(&color); }
    }
}

fn bgrx([r, g, b]: [u8; 3]) -> [u8; 4] { [b, g, r, 0] }

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
fn heading_edge_clearance(lines: Lines, scale: f64) -> f64 {
    match lines {
        Lines::Blank | Lines::Vertical => 0.,
        Lines::Dotted => (crate::defaults::DOT_RADIUS_PT * scale).max(MIN_PIXEL_RADIUS),
        _ => (f64::from(RULE_WIDTH_PT) * scale).max(1.) / 2.,
    }
}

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

// Do the vertical pixel tests in absolute page rows. (point - scroll) * scale can
// straddle a binary coverage tie after a whole-pixel scroll. Separate the integer
// translation from the fractional phase, including in the full raster and preflight.
// Viewport bounds guarantee row <= 2^30, so adding a canvas height fits in u32.
struct RowOrigin { row: usize, phase: f64 }
impl RowOrigin {
    fn new(view: Viewport) -> Self {
        let pixels = view.scroll_y_pt() * view.scale();
        // Above zero, keep the full signed translation in phase. The overlap
        // fast path then falls back to a full raster instead of reusing wrong rows.
        Self { row: pixels as usize, phase: if pixels < 0. { pixels } else { pixels.fract() } }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Dot { x: f64, y: f64, r: f64, row: usize }

impl Dot {
    // Let the segment loop hoist view constants out of per-sample projection.
    #[inline(always)]
    fn checked(view: Viewport, stroke: &Stroke, sample: &Sample, committing: bool) -> Result<Self, Error> {
        if !(0.0..=1.0).contains(&sample.p) {
            return Err(Error::InvalidStroke);
        }
        let project = |p: &Sample| view.to_view(p.x, p.y).map_err(|_| Error::InvalidStroke);
        let raw = project(sample)?;
        let mut stored = *sample;
        let (x, _) = if stroke.highlighter || committing {
            // V4 quantizes on commit. Draw the marker on that same grid without changing the
            // borrowed samples or letting quantization sanitize invalid input.
            quantize(&mut stored);
            project(&stored)?
        } else {
            raw
        };
        let pressure = if committing { stored.p } else { sample.p };
        let r = (f64::from(radius(stroke, pressure)) * view.scale()).max(MIN_PIXEL_RADIUS);
        let origin = RowOrigin::new(view);
        let y = f64::from(stored.y) * view.scale() - origin.phase;
        Ok(Self { x, y, r, row: origin.row })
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

/// Check the work of this view with the completed lift spelled as the store will quantize
/// it. No raster, allocation, or partially published pixels are needed for admission.
pub(crate) fn check_committed_lift(
    width: u32, height: u32, view: Viewport, committed: &[&Stroke], lift: &Stroke,
) -> Result<(), Error> {
    let layout = Layout::checked(width, height)?;
    check_counts(committed, Some(lift), true)?;
    raster_plan(layout, view, committed.iter().map(|s| (*s, false)).chain([(lift, true)])).map(drop)
}

/// Would this view of the exact ordered/canonical committed strokes render within the CPU limits?
/// Also used by history admission. The caller must first obtain the strokes visible in this view.
pub fn check_committed_frame(width: u32, height: u32, view: Viewport, committed: &[&Stroke]) -> Result<(), Error> {
    let layout = Layout::checked(width, height)?;
    check_counts(committed, None, false)?;
    raster_plan(layout, view, committed.iter().map(|s| (*s, false))).map(drop)
}

fn check_work<'a>(layout: Layout, view: Viewport, strokes: impl Iterator<Item = (&'a Stroke, bool)> + Clone, budget: usize) -> Result<usize, Error> {
    // Dense handwriting: try bounding each sweep by its entire unclipped rectangle
    // before walking every candidate row. Allow a pixel for inclusive endpoints and
    // one for rounding on both axes, plus the row charge. Never refuse on an estimate.
    if strokes.size_hint().0 >= 1024 {
        let mut left = budget;
        let fits = strokes.clone().all(|(stroke, committing)| {
            segments(view, stroke, committing, |a, b| {
                let diameter = 2.0 * a.r.max(b.r);
                let cols = (b.x - a.x).abs() + diameter + 3.0;
                let rows = (b.y - a.y).abs() + diameter + 2.0;
                spend(&mut left, (cols * rows) as usize)
            }).is_ok()
        });
        if fits { return Ok(budget - left); }
    }
    let mut work = budget;
    for (stroke, committing) in strokes {
        segments(view, stroke, committing, |a, b| segment_rows(layout, a, b, &mut work, |_, _| {}))?;
    }
    Ok(budget - work)
}

enum RasterPlan { Native { budget: usize, used: usize }, Legacy(Layout, Viewport) }

fn raster_plan<'a>(layout: Layout, view: Viewport, strokes: impl Iterator<Item = (&'a Stroke, bool)> + Clone) -> Result<RasterPlan, Error> {
    let ratio = view.scale() / BASE_PAGE_SCALE;
    let work = (MAX_INK_WORK as f64 * ratio.max(1.0).powi(2)).min(MAX_NATIVE_INK_WORK as f64) as usize;
    match check_work(layout, view, strokes.clone(), work) {
        Ok(used) => Ok(RasterPlan::Native { budget: work, used }),
        // Do not turn a deep pinch into a magnified handful of pixels. Beyond four
        // times base DPI, a view must fit natively or navigation keeps the last sharp frame.
        Err(Error::WorkLimit) if ratio > 1.0 && ratio <= 4.0 => {
            // Subpixel clipping and the minimum pixel radius make a square multiplier alone
            // insufficient. Try the old budget, at the old DPI, for the same point-space slice.
            // Round down to keep a subset of the old candidate pixels (ignoring mere FP error
            // at integral sizes); the fractional edge is expanded from the last legacy pixel.
            let base_extent = |pixels: u32| ((f64::from(pixels) / ratio) * (1.0 + 4.0 * f64::EPSILON)).floor().max(1.0) as u32;
            let legacy = Layout::checked(base_extent(layout.w), base_extent(layout.h))?;
            let legacy_view = Viewport::with_offset(BASE_PAGE_SCALE, view.scroll_x_pt(), view.scroll_y_pt()).map_err(|_| Error::InvalidStroke)?;
            check_work(legacy, legacy_view, strokes, MAX_INK_WORK)?;
            Ok(RasterPlan::Legacy(legacy, legacy_view))
        }
        Err(error) => Err(error),
    }
}

// Only the inputs to Band::background matter. In particular a page change or undo
// may replace a picture without changing its ID. Weak keeps the allocation identity
// unique for comparison without retaining a previous page's decoded RGB buffers.
struct PictureLayer {
    view: Viewport,
    paper: Look,
    rows: GuideRows,
    images: Vec<(Id, i64, Rect, Weak<Picture>)>,
    bitmap: Bitmap,
}

// The private text draft is the only picture with this sentinel and is
// always last. Don't turn each caret or keystroke into a new paper cache key.
fn text_draft(i: &PlacedImage) -> bool { i.id == 0 && i.asset == 0 && i.z == i64::MAX }

impl PictureLayer {
    fn matches(&self, layout: Layout, view: Viewport, paper: Look, rows: &GuideRows, images: &[PlacedImage]) -> bool {
        self.bitmap.layout == layout && self.view == view && self.paper == paper && &self.rows == rows
            && self.images.len() == images.len()
            && self.images.iter().zip(images).all(|((id, z, rect, picture), image)| {
                *id == image.id && *z == image.z && *rect == image.rect && picture.as_ptr() == Arc::as_ptr(&image.picture)
            })
    }

    fn prepare<'a>(cache: &'a mut Option<Self>, layout: Layout, view: Viewport, paper: Look,
        rows: &GuideRows, images: &[PlacedImage],
    ) -> Option<&'a Bitmap> {
        if images.is_empty() {
            *cache = None;
            return None;
        }
        let images = if images.last().is_some_and(text_draft) { &images[..images.len() - 1] } else { images };
        if !cache.as_ref().is_some_and(|b| b.matches(layout, view, paper, rows, images)) {
            // Reuse a single allocation on pan/zoom. Take the old key out first:
            // allocation failure falls back to painting directly, never an old layer.
            let mut bitmap = match cache.take() {
                Some(mut old) => {
                    old.bitmap.resize(layout).ok()?;
                    old.bitmap
                }
                None => Bitmap::new(layout).ok()?,
            };
            let mut keys = Vec::new();
            keys.try_reserve_exact(images.len()).ok()?;
            keys.extend(images.iter().map(|i| (i.id, i.z, i.rect, Arc::downgrade(&i.picture))));
            bitmap.ink_rows = GuideRows::default();
            Band { layout, paper, rows: 0..layout.h as usize,
                bytes: &mut bitmap.bytes, ink_rows: &mut bitmap.ink_rows }
                .background(view, rows, images);
            *cache = Some(Self { view, paper, rows: rows.clone(), images: keys, bitmap });
        }
        cache.as_ref().map(|b| &b.bitmap)
    }
}

// Screen selection styling in DIPs. Only the glow uses the accent.
const ACCENT: [u8; 3] = [91, 211, 255];
const GLOW_DIP: f64 = 3.25;
const GLOW_OPACITY: f64 = 0.81;
const RESTING_DASH: (f64, f64, f64) = (1., 12., 5.); // width, period, length
const ACTIVE_DASH: (f64, f64, f64) = (1.5, 12., 7.);
const HANDLE_DIP: f64 = 6.;
const GLOW_WORK: usize = 1024 * 1024; // candidate pixels + rows + samples, independent of page size

fn tint(pixel: &mut [u8], color: [u8; 3], alpha: u8) {
    let a = u16::from(alpha);
    for (dst, src) in pixel[..3].iter_mut().zip(bgrx(color)) {
        *dst = ((u16::from(src) * a + u16::from(*dst) * (255 - a) + 127) / 255) as u8;
    }
}

// Use the spare X byte of the fresh display raster as a maximum-opacity mask.
// This neither stacks light at joints nor tints any ink. Commit the touched pixels
// only after the entire visible selection fits, otherwise discard the mask.
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl Bitmap {
    fn glow<'a>(&mut self, view: Viewport, px: f64, ids: &[Id],
        ink: impl Iterator<Item = (Id, &'a Stroke)>, images: &[PlacedImage]) -> bool {
        if !self.layout.mark_ink || ids.is_empty() || ids.len() > MAX_VISIBLE_STROKES { return false; }
        let mut selected = Vec::new();
        if selected.try_reserve_exact(ids.len()).is_err() { return false; }
        selected.extend_from_slice(ids);
        selected.sort_unstable();
        let chosen = |id| selected.binary_search(&id).is_ok();
        let layout = self.layout;
        let pixels = self.bytes.as_chunks_mut::<4>().0;
        let mut touched = Vec::<u32>::new();
        let mut work = GLOW_WORK;
        let spread = (px * GLOW_DIP).max(2.);
        let mut segment = |a: Dot, b: Dot| {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len2 = dx * dx + dy * dy;
            let grow = |p: Dot| Dot { r: p.r + spread, ..p };
            let mut failed = false;
            spend(&mut work, 1)?;
            segment_rows(layout, grow(a), grow(b), &mut work, |y, cols| {
                if failed { return; }
                if touched.try_reserve(cols.len()).is_err() { failed = true; return; }
                let v = (a.row + y) as f64 + 0.5 - a.y;
                for x in cols {
                    let i = y * layout.w as usize + x;
                    let mask = &mut pixels[i][3];
                    if *mask == 255 { continue; }
                    let u = x as f64 + 0.5 - a.x;
                    let t = if len2 == 0. { 0. } else { ((u * dx + v * dy) / len2).clamp(0., 1.) };
                    let (u, v) = (u - t * dx, v - t * dy);
                    let distance = (u * u + v * v).sqrt() - (a.r + t * (b.r - a.r));
                    let k = (1. - distance / spread).clamp(0., 1.);
                    let alpha = (255. * GLOW_OPACITY * k * k * (3. - 2. * k)) as u8;
                    if alpha > *mask {
                        if *mask == 0 { touched.push(i as u32); }
                        *mask = alpha;
                    }
                }
            })?;
            if failed { Err(Error::Allocation) } else { Ok(()) }
        };
        let result = (|| {
            for (id, stroke) in ink {
                if chosen(id) { segments(view, stroke, false, &mut segment)?; }
            }
            for image in images.iter().filter(|i| chosen(i.id)) {
                let r = image.rect;
                let (x0, y0) = view.to_view(r.x0, r.y0).map_err(|_| Error::InvalidStroke)?;
                let (x1, y1) = view.to_view(r.x1, r.y1).map_err(|_| Error::InvalidStroke)?;
                let corner = |x, y| Dot { x, y, r: 0., row: 0 };
                let (a, b, c, d) = (corner(x0,y0), corner(x1,y0), corner(x1,y1), corner(x0,y1));
                for (p, q) in [(a,b), (b,c), (c,d), (d,a)] { segment(p, q)?; }
            }
            Ok::<_, Error>(())
        })();
        for i in touched {
            let pixel = &mut pixels[i as usize];
            let alpha = std::mem::take(&mut pixel[3]);
            if result.is_ok() {
                tint(pixel, ACCENT, alpha);
                self.ink_rows.insert(i as usize / layout.w as usize);
            }
        }
        result.is_ok()
    }
}

/// The front changes only after a fully successful render. A failed resize or partial raster never
/// changes the pixels or dimensions the consumer can read. The reusable work buffer is private.
#[derive(Default)]
pub struct Renderer {
    // Same page while navigating. Refresh from the bridge before each new scene or draft.
    pub(crate) paper: Look,
    pub(crate) px_per_dip: f64,
    pub(crate) ruler: Option<Ruler>,
    pub(crate) images: Vec<PlacedImage>,
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    heading: Option<(Viewport, HeadingPatch)>,
    paper_heading: Option<u32>,
    background: Option<PictureLayer>,
    front: Option<Bitmap>,
    scratch: Option<Bitmap>,
    coverage: Vec<CoverageWord>,
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    live: Option<live::Prefix>,
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    last_pen: Option<(crate::demo_lifecycle::Token, u64)>,
    native_left: Option<usize>,
}

impl Renderer {
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn set_heading(&mut self, next: Option<(Viewport, HeadingPatch)>) {
        if self.heading != next {
            self.live = None;
            self.background = None;
            self.heading = next;
        }
    }

    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn clear_heading(&mut self) {
        self.set_heading(None);
        self.set_heading_top(None);
    }

    // Independent of the painted title: the strip still exists if the title
    // is horizontally off screen, cannot fit, or has not been rasterized.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn set_heading_top(&mut self, top: Option<f32>) {
        let next = top.filter(|v| v.is_finite()).map(f32::to_bits);
        if self.paper_heading != next {
            self.live = None;
            self.background = None;
            self.paper_heading = next;
        }
    }

    pub fn front(&self) -> Option<&Bitmap> { self.front.as_ref() }

    /// Last layer on a fresh raster, including one prepared by touch navigation. Work is
    /// bounded by the bitmap edges even when most of the selected ink is off screen.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn selection_box(&mut self, view: Viewport, r: Rect, px_per_dip: f64) {
        self.outline(view, r, px_per_dip, false);
    }

    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn settled_selection(&mut self, view: Viewport, r: Rect, px: f64, ids: &[Id], frame: &nightink::demo_bridge::Frame) {
        let glow = self.front.as_mut().is_some_and(|b|
            b.glow(view, px, ids, frame.ink.iter().map(|i| (i.id(), i.stroke())), &frame.images));
        self.outline(view, r, px, glow);
    }

    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn shape_selection(&mut self, view: Viewport, px: f64, handles: &[crate::shape_tool::Handle],
        settled: Option<(&[Id], &nightink::demo_bridge::Frame)>, preview: &[Stroke]) {
        let Some(b) = self.front.as_mut() else { return };
        b.scroll = None;
        if let Some((ids, frame)) = settled {
            b.glow(view, px, ids, frame.ink.iter().map(|i| (i.id(), i.stroke())), &[]);
        } else {
            // Live, bounded glow of the replacement geometry over the unchanged page.
            b.glow(view, px, &[0], preview.iter().map(|s| (0, s)), &[]);
        }
        let radius = 6.*px;
        for handle in handles {
            let Ok((x,y)) = view.to_view(handle.at.0,handle.at.1) else { continue };
            for row in (y-radius).floor().max(0.) as usize..((y+radius).ceil() as usize).min(b.height() as usize) {
                let offset = row * b.stride();
                for col in (x-radius).floor().max(0.) as usize..((x+radius).ceil() as usize).min(b.width() as usize) {
                    let dx = (col as f64 + 0.5 - x).abs();
                    let dy = (row as f64 + 0.5 - y).abs();
                    let distance = if handle.diamond() { dx+dy } else { dx.hypot(dy) };
                    if distance > radius { continue; }
                    let color = if distance > 4.5*px { [17,16,16] } else { [255;3] };
                    let i = offset + col*4;
                    b.bytes[i..i+4].copy_from_slice(&bgrx(color));
                    b.ink_rows.insert(row);
                }
            }
        }
    }

    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    fn outline(&mut self, view: Viewport, r: Rect, px_per_dip: f64, quiet: bool) {
        let Some(b) = self.front.as_mut() else { return };
        b.scroll = None;
        let (Ok((x0, y0)), Ok((x1, y1))) = (view.to_view(r.x0, r.y0), view.to_view(r.x1, r.y1)) else { return };
        let (x0, x1) = (x0.round() as i32, x1.round() as i32);
        let (y0, y1) = (y0.round() as i32, y1.round() as i32);
        let (w, h) = (b.width() as i32, b.height() as i32);
        let px = |dip: f64| (dip * px_per_dip).round().max(1.0) as i32;
        let (line, period, dash) = if quiet { RESTING_DASH } else { ACTIVE_DASH };
        let (line, period, dash, handle) = (px(line), px(period), px(dash), px(HANDLE_DIP));
        let paper = self.paper.paper;
        let neutral = crate::demo_ui::selection_color(paper);
        let mut fill = |x: i32, y: i32, width: i32, height: i32, color| {
            for row in y.max(0)..(y + height).min(h) {
                let offset = row as usize * b.stride();
                for col in x.max(0)..(x + width).min(w) {
                    let i = offset + col as usize * 4;
                    b.bytes[i..i+4].copy_from_slice(&bgrx(color));
                    b.ink_rows.insert(row as usize);
                }
            }
        };
        for x in x0.max(0)..x1.min(w) {
            if (x - x0) % period < dash { fill(x, y0, 1, line, neutral); fill(x, y1, 1, line, neutral); }
        }
        for y in y0.max(0)..y1.min(h) {
            if (y - y0) % period < dash { fill(x0, y, line, 1, neutral); fill(x1, y, line, 1, neutral); }
        }
        fill(x1 - handle, y1 - handle, 2 * handle, 2 * handle, paper);
        let inner = handle - px(1.);
        fill(x1 - inner, y1 - inner, 2 * inner, 2 * inner, neutral);
    }

    /// Committed strokes must already be culled and ordered back-to-front by the caller. Markers
    /// form a layer behind opaque ink, preserving input order within each layer. The overlay, if
    /// present, is last in its own layer. Refuse oversized input without publishing a partial frame.
    pub fn render(
        &mut self, width: u32, height: u32, view: Viewport, committed: &[&Stroke], overlay: Option<&Stroke>,
    ) -> Result<(), Error> {
        self.render_with_page_guides(width, height, view, committed, overlay, None)
    }

    /// Display only: redraw the background (including every old guide row), add the visible A4
    /// ends, then composite markers and opaque ink over them. Damage paints read this same front.
    pub fn render_with_page_guides(
        &mut self, width: u32, height: u32, view: Viewport, committed: &[&Stroke], overlay: Option<&Stroke>,
        page_guides: Option<&PageGuides>,
    ) -> Result<(), Error> {
        let rows = page_guides.map_or_else(GuideRows::default, |g| GuideRows::from_plan(g, view, height));
        self.render_with_rows(width, height, view, committed, overlay, &rows)
    }

    fn render_with_rows(
        &mut self, width: u32, height: u32, view: Viewport, committed: &[&Stroke], overlay: Option<&Stroke>,
        rows: &GuideRows,
    ) -> Result<(), Error> {
        self.raster(width, height, view, committed, overlay, rows)?;
        self.publish_prepared();
        Ok(())
    }

    /// Following pen samples are display-only, never part of a paint receipt or save preflight.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn render_with_preview(
        &mut self, width: u32, height: u32, view: Viewport, committed: &[&Stroke], preview: Option<&Stroke>,
        following: &[&Stroke], rows: &GuideRows,
    ) -> Result<(), Error> {
        if let (Some(first), Some((last, rest))) = (preview, following.split_last()) {
            let mut strokes = Vec::new();
            if strokes.try_reserve_exact(committed.len() + following.len()).is_ok() {
                strokes.extend_from_slice(committed);
                strokes.push(first);
                strokes.extend_from_slice(rest);
                if self.render_with_rows(width, height, view, &strokes, Some(last), rows).is_ok() { return Ok(()); }
            }
        }
        // Keep the existing drop-an-undrawable-preview fallback.
        if let Some(overlay) = preview {
            if self.render_with_rows(width, height, view, committed, Some(overlay), rows).is_ok() { return Ok(()); }
        }
        self.render_with_rows(width, height, view, committed, None, rows)
    }

    /// Update the existing CPU front only after these exact scratch rows reached the display.
    /// A frame/tag check is the caller's responsibility; never change any potential ink row.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn commit_late_guides(&mut self, rows: &GuideRows) {
        // The same idle page is still a valid base for the first pen point.
        if let Some(prefix) = self.live.as_mut() { prefix.rows.clone_from(rows); }
        if let Some(front) = self.front.as_mut() { front.page_ends(rows); }
    }

    /// Prepare a complete candidate. The painted front remains untouched until publication.
    pub(crate) fn raster(
        &mut self, width: u32, height: u32, view: Viewport, committed: &[&Stroke], overlay: Option<&Stroke>,
        rows: &GuideRows,
    ) -> Result<usize, Error> {
        self.prepare(width, height, view, committed, overlay, rows, None, false, false)
    }

    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn raster_selected(&mut self, width: u32, height: u32, view: Viewport,
        committed: &[&Stroke], rows: &GuideRows) -> Result<usize, Error> {
        self.prepare(width, height, view, committed, None, rows, None, true, false)
    }

    /// Only the exact navigation path may supply `previous`: the bridge guarantees
    /// the same presented, immutable page, including its padded visibility query.
    fn prepare(
        &mut self, width: u32, height: u32, view: Viewport, committed: &[&Stroke], overlay: Option<&Stroke>,
        rows: &GuideRows, previous: Option<Viewport>, mark_ink: bool, live_marker: bool,
    ) -> Result<usize, Error> {
        let mut decorated;
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        let patch = self.heading.as_ref().filter(|(v, _)| *v == view).map(|(_, p)| p);
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        let has_patch = patch.is_some();
        #[cfg(not(any(test, all(windows, feature = "nightink_demo"))))]
        let has_patch = false;
        let rows = if self.paper_heading != rows.paper_heading || has_patch {
            decorated = rows.clone();
            decorated.paper_heading = self.paper_heading;
            #[cfg(any(test, all(windows, feature = "nightink_demo")))]
            if let Some(patch) = patch { decorated.heading = Some(patch.clone()); }
            &decorated
        } else { rows };
        // Even a failed prepare can reuse the coverage buffer.
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        { self.live = None; }
        self.native_left = None;
        let mut layout = Layout::checked(width, height)?;
        layout.sparse_dots = self.paper.lines == Lines::Dotted
            && f64::from(self.paper.rule_spacing_pt()) * view.scale() < 6. * self.px_per_dip.max(1.);
        check_counts(committed, overlay, false)?;
        let strokes = || committed.iter().copied().chain(overlay);
        let plan = raster_plan(layout, view, strokes().map(|s| (s, false)))?;
        layout.mark_ink = mark_ink && matches!(plan, RasterPlan::Native { .. });
        if live_marker && matches!(plan, RasterPlan::Native { .. }) {
            layout.live_marker = strokes().filter(|s| s.highlighter).count();
        }
        let target = match &mut self.scratch {
            Some(frame) => { frame.resize(layout)?; frame }
            None => self.scratch.insert(Bitmap::new(layout)?),
        };
        target.paper_rgb = self.paper.paper;
        target.stroke_count = committed.len();
        match plan {
            RasterPlan::Native { budget, used } => {
                let plain = !mark_ink && overlay.is_none() && self.images.is_empty() && self.ruler.is_none();
                // Admission above is for the entire target, never just the revealed strip.
                if plain {
                    if let (Some(old), Some(source)) = (previous, self.front.as_ref()) {
                        if let Some(strip) = source.scroll_strip(layout, old, view, self.paper, rows) {
                            let range = strip.start * layout.stride..strip.end * layout.stride;
                            let mask = Self::mask(&mut self.coverage, range.len(), strokes().any(|s| s.highlighter))?;
                            source.copy_overlap(target, strip.clone());
                            let mut band = Band { layout, paper: self.paper, rows: strip,
                                bytes: &mut target.bytes[range], ink_rows: &mut target.ink_rows };
                            let work = band.draw(view, &[], strokes(), mask, budget, rows, None, None)?;
                            target.scroll = Some((view, self.paper, rows.clone()));
                            return Ok(work);
                        }
                    }
                }
                // Small writing updates stay serial; only fan out when admission has
                // estimated at least a million candidate pixels and rows.
                let bands = if used >= 1024 * 1024 {
                    thread::available_parallelism().map_or(1, |n| n.get().min(MAX_BANDS))
                } else { 1 };
                let cached = PictureLayer::prepare(&mut self.background, layout, view, self.paper, rows, &self.images);
                let work = Self::draw(target, &mut self.coverage, view, strokes(), budget, rows, bands, self.paper, &self.images, cached, self.ruler.as_ref())?;
                self.native_left = Some(budget - work);
                if plain { target.scroll = Some((view, self.paper, rows.clone())); }
                Ok(work)
            }
            RasterPlan::Legacy(mut legacy, legacy_view) => {
                legacy.sparse_dots = layout.sparse_dots;
                self.background = None;
                let mut low = Bitmap::new(legacy)?;
                let ratio = view.scale() / BASE_PAGE_SCALE;
                let mut low_rows = GuideRows::default();
                low_rows.paper_heading = rows.paper_heading;
                low_rows.room = rows.room.as_ref().map(|room| room.scaled(ratio, legacy.h));
                #[cfg(any(test, all(windows, feature = "nightink_demo")))]
                if let Some(cuts) = &rows.cuts { low_rows = cuts.scaled(legacy_view, legacy, ratio, low_rows); }
                #[cfg(any(test, all(windows, feature = "nightink_demo")))]
                if let Some(mut patch) = rows.heading.clone() {
                    let r = &mut patch.rect;
                    for d in [&mut r.x, &mut r.y, &mut r.w, &mut r.h] {
                        *d = (f64::from(*d) / ratio).round() as i32;
                    }
                    low_rows.heading = Some(patch);
                }
                let ruler = self.ruler.map(|mut r| {
                    r.fit(f64::from(width) / ratio, f64::from(height) / ratio, r.px / ratio);
                    r
                });
                let used = Self::draw(&mut low, &mut self.coverage, legacy_view, strokes(), MAX_INK_WORK, &low_rows, 1, self.paper, &self.images, None, ruler.as_ref())?;
                target.expand_legacy(&low, ratio);
                // Keep guide rows in client pixels even when the ink needed a lower-resolution
                // pass. As with late updates, never paint over an occupied row.
                let mut clear = GuideRows::default();
                for y in rows.iter() {
                    if !target.ink_rows.contains(y) { clear.insert(y); }
                }
                target.page_ends(&clear);
                Ok(used)
            }
        }
    }

    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn raster_navigation(&mut self, width: u32, height: u32, old: Viewport, view: Viewport,
        committed: &[&Stroke], rows: &GuideRows,
    ) -> Result<usize, Error> {
        self.prepare(width, height, view, committed, None, rows, Some(old), false, false)
    }

    fn mask(coverage: &mut Vec<CoverageWord>, bytes: usize, needed: bool) -> Result<&mut [CoverageWord], Error> {
        // At most 3 MiB on 64-bit. Initialize only for marker frames, including retries.
        if !needed { return Ok(&mut []); }
        let len = (bytes / 4).div_ceil(COVERAGE_BITS);
        coverage.try_reserve_exact(len.saturating_sub(coverage.len())).map_err(|_| Error::Allocation)?;
        coverage.resize(len, CoverageWord::default());
        Ok(coverage)
    }

    fn draw<'a>(target: &mut Bitmap, coverage: &mut Vec<CoverageWord>, view: Viewport,
        strokes: impl Iterator<Item = &'a Stroke> + Clone + Send, budget: usize, rows: &GuideRows, bands: usize, paper: Look, images: &[PlacedImage],
        cached: Option<&Bitmap>, ruler: Option<&Ruler>,
    ) -> Result<usize, Error> {
        let layout = target.layout;
        target.ink_rows = cached.map_or_else(GuideRows::default, |b| b.ink_rows.clone());
        let mask = Self::mask(coverage, layout.bytes, strokes.clone().any(|s| s.highlighter))?;
        if bands > 1 {
            // A multiple of 64 rows never splits a coverage word, even on odd widths.
            let height = (layout.h as usize).div_ceil(bands).next_multiple_of(COVERAGE_BITS);
            let mut results = std::array::from_fn::<_, MAX_BANDS, _>(|_| (GuideRows::default(), Ok(0)));
            let started = thread::scope(|scope| {
                let mut words = &mut mask[..];
                let chunks = target.bytes.chunks_mut(height * layout.stride);
                for ((i, bytes), (ink_rows, result)) in chunks.enumerate().zip(&mut results) {
                    let first = i * height;
                    let end = first + bytes.len() / layout.stride;
                    let count = (bytes.len() / 4).div_ceil(COVERAGE_BITS).min(words.len());
                    let (coverage, rest) = words.split_at_mut(count);
                    words = rest;
                    let strokes = strokes.clone();
                    let paint = move || {
                        let mut band = Band { layout, paper, rows: first..end, bytes, ink_rows };
                        *result = band.draw(view, images, strokes, coverage, budget, rows, cached, ruler);
                    };
                    if end == layout.h as usize {
                        paint();
                    } else if thread::Builder::new().spawn_scoped(scope, paint).is_err() {
                        return false;
                    }
                }
                true
            });
            if started {
                let mut work = budget;
                for (ink_rows, used) in results {
                    spend(&mut work, used?)?;
                    for (dst, src) in target.ink_rows.bits.iter_mut().zip(ink_rows.bits) { *dst |= src; }
                }
                return Ok(budget - work);
            }
            // A spawn failed. All started threads have joined; draw() resets the entire
            // background and mask before replaying on the caller, including partial bands.
        }
        Band { layout, paper, rows: 0..layout.h as usize, bytes: &mut target.bytes, ink_rows: &mut target.ink_rows }
            .draw(view, images, strokes, mask, budget, rows, cached, ruler)
    }

    pub(crate) fn publish_prepared(&mut self) {
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        { self.live = None; } // Includes custom rasters such as Study.
        std::mem::swap(&mut self.front, &mut self.scratch);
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
    fn signed_ink_and_rules_match_a_grid_aligned_positive_translation() {
        let render = |scale, dx: f32, dy: f32, lines| {
            let mut r = Renderer::default();
            r.paper.spacing = 32.;
            r.paper.lines = lines;
            let view = Viewport::with_offset(scale, f64::from(-7820.25 + dx), f64::from(-49.5 + dy)).unwrap();
            let path = [pt(-7800. + dx, -28. + dy, 0.5), pt(-7791.375 + dx, -15.25 + dy, 0.75)];
            let ink = pen(&path, 4.);
            let wash = marker(&path, 9., [10, 110, 30]);
            r.render(256, 200, view, &[], None).unwrap();
            let blank = r.front().unwrap().bytes().to_vec();
            r.render(256, 200, view, &[&ink, &wash], None).unwrap();
            let painted = r.front().unwrap().bytes().to_vec();
            assert!(painted != blank);
            painted
        };
        for scale in [0.25, 1., 2., 4.] {
            for lines in [Lines::Blank, Lines::Ruled, Lines::Grid, Lines::Dotted] {
                let left = render(scale, 0., 0., lines);
                assert!(left == render(scale, 15616., 0., lines));
                assert!(left == render(scale, 15616., 64., lines));
            }
        }
    }

    #[test]
    fn scrolling_moves_exact_rows_in_both_directions_at_several_zoom_levels() {
        let path = [pt(15.25, 16., 0.1), pt(77., 32., 0.7), pt(11., 125., 1.), pt(100., 112., 0.5)];
        let line = pen(&path, 3.25);
        let wash = marker(&path, 11., [16, 102, 207]);
        let dot = marker(&[pt(45., 31.5, 0.5)], 7., [200, 150, 43]);
        let ink = [&line, &wash, &dot];
        let (w, h) = (177, 139);
        let layout = Layout::checked(w, h).unwrap();
        for (scale, offset) in [(1., 0.5), (1.25, 0.), (8. / 3., 0.), (4., 0.25)] {
            for lines in [Lines::Ruled, Lines::Grid, Lines::Blank, Lines::Dotted, Lines::Checklist, Lines::Columns, Lines::Keywords] {
                let mut r = Renderer::default();
                let mut full = Renderer::default();
                r.paper.lines = lines;
                full.paper = r.paper;
                let at = |y: usize| Viewport::with_offset(scale, 3.125, (y as f64 + offset) / scale).unwrap();
                let ends = |y: usize| {
                    let mut rows = GuideRows::default();
                    for i in [31usize, 97, 158, 204] {
                        if (y..y + h as usize).contains(&i) { rows.insert(i - y); }
                    }
                    rows
                };
                let mut old = at(0);
                r.render_with_rows(w, h, old, &ink, None, &ends(0)).unwrap();
                let mut moved = 0;
                for y in (1..=31).chain([49, 80, 95, 190, 66, 32]).chain((0..32).rev()) {
                    let (view, rows) = (at(y), ends(y));
                    let source = r.front().unwrap();
                    let strip = source.scroll_strip(layout, old, view, r.paper, &rows);
                    if strip.is_some() { moved += 1; }
                    let original = source.bytes.clone();
                    let work = r.raster_navigation(w, h, old, view, &ink, &rows).unwrap();
                    assert_eq!(r.front().unwrap().bytes(), original); // not published during preparation
                    if moved == 1 { assert!(work < candidate_work(layout, view, &ink)); }
                    r.publish_prepared();
                    full.render_with_rows(w, h, view, &ink, None, &rows).unwrap();
                    let (a, b) = (r.front().unwrap(), full.front().unwrap());
                    assert!(a.bytes == b.bytes, "{scale}x {lines:?} y={y} strip={strip:?}");
                    assert_eq!(a.ink_rows, b.ink_rows);
                    old = view;
                }
                assert!(moved >= 60, "{scale}x: {moved} strips");
            }
        }
    }

    #[test]
    fn scrolling_replays_entering_edge_strokes_and_checks_whole_frame_limits() {
        let mut r = Renderer::default();
        let mut full = Renderer::default();
        let top = pen(&[pt(12., 1., 0.5)], 2.);
        let bottom = marker(&[pt(50., 110., 0.5)], 9., INK);
        let crossing = pen(&[pt(12., 26., 0.5), pt(70., 120., 0.5)], 2.);
        let mut old = view(0.);
        r.render(113, 100, old, &[&top, &crossing], None).unwrap();
        for (next, edge) in [(view(20.), &bottom), (view(0.), &top)] {
            r.raster_navigation(113, 100, old, next, &[edge, &crossing], &GuideRows::default()).unwrap();
            r.publish_prepared();
            full.render(113, 100, next, &[edge, &crossing], None).unwrap();
            assert_eq!(r.front().unwrap().bytes(), full.front().unwrap().bytes());
            old = next;
        }
        // The short strip fits on its own; its work plus the retained rows exceeds the budget.
        let retained = marker(&vec![pt(50., 85., 0.5); 2000], 130., INK);
        let entering = marker(&vec![pt(50., 170., 0.5); MAX_DRAFT_SAMPLES], 130., INK);
        r.render(113, 100, old, &[&retained], None).unwrap();
        let original = r.front().unwrap().bytes.clone();
        check_committed_frame(113, 20, view(100.), &[&retained, &entering]).unwrap();
        assert_eq!(r.raster_navigation(113, 100, old, view(20.), &[&retained, &entering], &GuideRows::default()),
            Err(Error::WorkLimit));
        assert_eq!(r.front().unwrap().bytes(), original);
    }

    #[test]
    fn scrolling_redraws_fractional_zoom_selection_and_changed_guide_layers() {
        let (w, h) = (127, 93);
        let layout = Layout::checked(w, h).unwrap();
        let mut r = Renderer::default();
        let mut full = Renderer::default();
        let mark = marker(&[pt(52., 32., 0.2)], 17., INK);
        let ink = [&mark];
        let mut rows = GuideRows::default();
        let mut old = view(0.);
        r.render(w, h, old, &ink, None).unwrap();
        for (i, next) in [view(0.25), view(2.25), view(3.25), view(4.25), DEFAULT(2., 4.25).unwrap(),
            Viewport::with_offset(2., 1., 5.25).unwrap(), view(1234.)].into_iter().enumerate()
        {
            match i {
                1 => r.selection_box(old, Rect::new((4., 5.), (62., 35.)), 2.),
                2 => rows.insert(30), // changed under the marker
                3 => { rows.insert(3); r.commit_late_guides(&rows); }
                _ => {}
            }
            assert!(r.front().unwrap().scroll_strip(layout, old, next, r.paper, &rows).is_none());
            r.raster_navigation(w, h, old, next, &ink, &rows).unwrap();
            r.publish_prepared();
            full.render_with_rows(w, h, next, &ink, None, &rows).unwrap();
            assert_eq!(r.front().unwrap().bytes(), full.front().unwrap().bytes());
            old = next;
        }
    }

    #[test]
    fn selection_is_dashed_clipped_and_disappears_on_fresh_raster() {
        let mut r = Renderer::default();
        let draw = |r: &mut Renderer| r.render(80, 60, view(0.), &[], None).unwrap();
        draw(&mut r);
        let original = r.front().unwrap().bytes().to_vec();
        let neutral = bgrx(crate::demo_ui::selection_color(r.paper.paper));
        r.selection_box(view(0.), nightink::model::Rect::new((-12., 10.), (60., 40.)), 1.);
        assert_eq!(pixel(&r, 0, 10), neutral);
        assert_ne!(pixel(&r, 9, 10), neutral);
        assert_eq!(pixel(&r, 64, 44), neutral);
        assert_eq!(pixel(&r, 65, 44), bgrx(r.paper.paper));
        assert_ne!(pixel(&r, 30, 30), neutral);
        draw(&mut r);
        assert_eq!(r.front().unwrap().bytes(), original);
    }

    #[test]
    fn glow_follows_visible_ids_preserves_marker_and_ink_and_clears_on_scroll() {
        let mut r = Renderer::default();
        let v = DEFAULT(0.25, 0.).unwrap();
        let selected = pen(&[pt(48., 80., 0.1), pt(280., 80., 0.1)], 0.5);
        let mark = marker(&[pt(96., 160., 1.), pt(240., 160., 1.)], 32., [255, 255, 64]);
        let other = pen(&[pt(180., 68., 1.), pt(180., 128., 1.)], 3.);
        let strokes = [&selected, &other, &mark];
        let rows = GuideRows::default();
        for paper in [[0; 3], [32, 31, 30], [255; 3]] {
            r.paper.paper = paper;
            r.paper.lines = Lines::Blank;
            r.paper.margin = false;
            r.raster_selected(88, 64, v, &strokes, &rows).unwrap();
            r.publish_prepared();
            let before = r.front().unwrap().bytes.clone();
            assert!(r.front.as_mut().unwrap().glow(v, 1., &[9, 2], [(2, &selected), (3, &other), (9, &mark)].into_iter(), &[]));
            let b = r.front().unwrap();
            for (p, q) in b.bytes.chunks_exact(4).zip(before.chunks_exact(4)) {
                if q[3] == 255 { assert_eq!(p, q); }
            }
            assert_ne!(pixel(&r, 35, 21), bgrx(paper)); // thin at low zoom
            assert_ne!(pixel(&r, 35, 44), bgrx(paper)); // outside marker
            assert_eq!(pixel(&r, 47, 28), bgrx(paper)); // beside unselected ink
            assert_eq!(pixel(&r, 35, 24), bgrx(paper)); // feather ends
            assert!(b.scroll.is_none() && b.ink_rows.contains(44));
            let mut late = GuideRows::default();
            late.insert(44);
            assert_eq!(b.late_guide_patch(&late).unwrap().rows().count(), 0);
            let next = DEFAULT(0.25, 8.).unwrap();
            r.raster_navigation(88, 64, v, next, &strokes, &rows).unwrap();
            r.publish_prepared();
            let shifted = r.front().unwrap().bytes.clone();
            r.render(88, 64, next, &strokes, None).unwrap();
            assert_eq!(r.front().unwrap().bytes(), shifted);
        }
    }

    #[test]
    fn glow_over_budget_never_leaves_a_partial_mask() {
        let mut r = Renderer::default();
        let v = view(0.);
        let line = marker(&[pt(2., 40., 1.), pt(198., 40., 1.)].repeat(100), 36., INK);
        r.raster_selected(200, 80, v, &[&line], &GuideRows::default()).unwrap();
        r.publish_prepared();
        let b = r.front.as_mut().unwrap();
        let before = b.bytes.clone();
        assert!(!b.glow(v, 2., &[7], [(7, &line)].into_iter(), &[]));
        assert_eq!(b.bytes, before);
        r.selection_box(v, Rect::new((1., 8.), (180., 72.)), 1.);
        assert_eq!(pixel(&r, 180, 72), bgrx(crate::demo_ui::selection_color(r.paper.paper)));
    }

    #[test]
    fn image_bands_match_one_pass_under_markers_ink_and_late_guides() {
        let mut dib = vec![0u8; 40];
        dib[0] = 40;
        dib[4] = 1;
        dib[8] = 2;
        dib[12] = 1;
        dib[14] = 32;
        dib.extend([30, 60, 90, 0, 20, 40, 80, 0]);
        let image = PlacedImage {
            id: 7, asset: 1,
            z: 9,
            picture: nightink::image_asset::parse_dib(&dib).unwrap().into(),
            rect: nightink::model::Rect::new((10., 10.), (110., 210.)),
        };
        let mark = marker(&[pt(50., 50., 0.5)], 10., [200, 140, 120]);
        let line = pen(&[pt(70., 50., 0.5)], 5.);
        let mut r = Renderer::default();
        r.images.push(image);
        r.raster_selected(113, 225, view(0.), &[&mark, &line], &GuideRows::default()).unwrap();
        r.publish_prepared();
        let original = pixel(&r, 9, 30);
        let center = pixel(&r, 40, 30);
        assert!(r.front.as_mut().unwrap().glow(view(0.), 1., &[7], std::iter::empty(), &r.images));
        assert_ne!(pixel(&r, 9, 30), original);
        assert_eq!(pixel(&r, 40, 30), center);
        r.render(113, 225, view(0.), &[&mark, &line], None).unwrap();
        assert!(r.front().unwrap().scroll.is_none());
        r.raster_navigation(113, 225, view(0.), view(10.), &[&mark, &line], &GuideRows::default()).unwrap();
        r.publish_prepared();
        let shifted = r.front().unwrap().bytes.clone();
        r.render(113, 225, view(10.), &[&mark, &line], None).unwrap();
        assert_eq!(shifted, r.front().unwrap().bytes());
        r.render(113, 225, view(0.), &[&mark], Some(&line)).unwrap();
        assert_eq!(pixel(&r, 50, 50), [65, 85, 134, 0]);
        assert_eq!(pixel(&r, 70, 50), bgrx(INK));
        assert_eq!(pixel(&r, 80, 90), [20, 40, 80, 0]);
        assert_eq!(pixel(&r, 80, 190), [30, 60, 90, 0]);
        let mut guide = GuideRows::default();
        guide.insert(90);
        guide.insert(5);
        let patch = r.front().unwrap().late_guide_patch(&guide).unwrap();
        assert_eq!(patch.rows().map(|(y, _)| y).collect::<Vec<_>>(), vec![5]);
        for scale in [0.5, 1.0, 2.0, 4.0] {
            let v = Viewport::with_offset(scale, 35., 30.).unwrap();
            let layout = Layout::checked(133, 247).unwrap();
            let mut parallel = Bitmap::new(layout).unwrap();
            Renderer::draw(
                &mut parallel,
                &mut vec![],
                v,
                [&mark, &line].into_iter(),
                MAX_INK_WORK,
                &GuideRows::default(),
                3,
                r.paper,
                &r.images,
                None, None,
            )
            .unwrap();
            r.render(133, 247, v, &[&mark, &line], None).unwrap();
            assert_eq!(parallel.bytes(), r.front().unwrap().bytes());
            assert_eq!(parallel.ink_rows, r.front().unwrap().ink_rows);
            assert_eq!(pixel(&r, 0, 0), [20, 40, 80, 0]);
        }
        r.images.clear();
        r.render(133, 247, view(0.), &[], None).unwrap();
        assert_ne!(pixel(&r, 80, 90), [20, 40, 80, 0]);
    }

    #[test]
    fn picture_cache_matches_full_redraw_across_view_page_and_history_changes() {
        fn picture(color: u8) -> PlacedImage {
            let mut dib = vec![0u8; 40];
            dib[0] = 40;
            dib[4] = 2;
            dib[8] = 1;
            dib[12] = 1;
            dib[14] = 32;
            dib.extend([color, 60, 90, 0, 20, color, 80, 0]);
            PlacedImage {
                id: 7, asset: 1, z: 9, rect: Rect::new((10., 10.), (95., 60.)),
                picture: nightink::image_asset::parse_dib(&dib).unwrap().into(),
            }
        }
        fn check(r: &mut Renderer, v: Viewport, width: u32, height: u32, rows: &GuideRows) {
            let mark = marker(&[pt(50., 42., 0.5)], 10., [200, 140, 120]);
            let draft = pen(&[pt(45., 30., 0.5), pt(68., 55., 0.8)], 5.);
            let layout = Layout::checked(width, height).unwrap();
            let mut full = Bitmap::new(layout).unwrap();
            for overlay in [Some(&draft), None] {
                r.render_with_rows(width, height, v, &[&mark], overlay, rows).unwrap();
                Renderer::draw(&mut full, &mut vec![], v, [&mark].into_iter().chain(overlay),
                    MAX_INK_WORK, rows, 1, r.paper, &r.images, None, None).unwrap();
                let front = r.front().unwrap();
                assert_eq!(front.bytes(), full.bytes());
                assert_eq!(front.ink_rows, full.ink_rows);
                assert_eq!(r.background.is_some(), !r.images.is_empty());
            }
        }
        let mut r = Renderer::default();
        let mut rows = GuideRows::default();
        r.images.push(picture(10));
        check(&mut r, view(0.), 143, 207, &rows);
        for scale in [1., 1.25, 2.5] { // horizontal pan, zoom and DPI scale
            check(&mut r, Viewport::with_offset(scale, 9.5, 0.).unwrap(), 143, 207, &rows);
        }
        let v = Viewport::with_offset(2.5, 9.5, 7.25).unwrap();
        check(&mut r, v, 143, 207, &rows);
        check(&mut r, v, 207, 143, &rows); // same byte count, different stride
        let redraw = |r: &mut Renderer, rows: &GuideRows| check(r, v, 207, 143, rows);
        r.paper.lines = Lines::Grid;
        redraw(&mut r, &rows);
        let normal = r.front().unwrap().bytes().to_vec();
        r.paper.spacing = crate::defaults::NARROW_SPACING_PT;
        redraw(&mut r, &rows);
        assert_ne!(r.front().unwrap().bytes(), normal);
        r.paper.spacing = crate::defaults::RULE_SPACING_PT;
        redraw(&mut r, &rows);
        assert_eq!(r.front().unwrap().bytes(), normal);
        rows.insert(3);
        rows.insert(50);
        redraw(&mut r, &rows);
        let old_page = Arc::downgrade(&r.images[0].picture);
        r.images[0] = picture(230); // new page, same ID and bounds
        assert!(old_page.upgrade().is_none());
        redraw(&mut r, &rows);
        r.images[0].rect = Rect::new((30., 10.), (80., 40.));
        redraw(&mut r, &rows);
        r.images.push(PlacedImage { id: 8, z: 10, ..picture(75) });
        redraw(&mut r, &rows);
        r.images.swap(0, 1);
        redraw(&mut r, &rows);
        let undone = r.images.pop().unwrap();
        redraw(&mut r, &rows);
        r.images.push(undone);
        redraw(&mut r, &rows);

        // The last frame has only a marker. Force the multi-band cache hit, even
        // on a single-core runner; it must retain the image footprint for late guides.
        let mark = marker(&[pt(50., 42., 0.5)], 10., [200, 140, 120]);
        let cached = &r.background.as_ref().unwrap().bitmap;
        let mut parallel = Bitmap::new(cached.layout).unwrap();
        Renderer::draw(&mut parallel, &mut vec![], v, [&mark].into_iter(),
            MAX_INK_WORK, &rows, 3, r.paper, &r.images, Some(cached), None).unwrap();
        assert_eq!(parallel.bytes(), r.front().unwrap().bytes());
        assert_eq!(parallel.ink_rows, r.front().unwrap().ink_rows);
        r.images.clear();
        redraw(&mut r, &rows);
    }

    #[test]
    fn bands_match_scalar_pixels_and_late_guide_footprints() {
        // Pre-banding reference: test every candidate, then blend once per stroke.
        fn scalar(layout: Layout, v: Viewport, ink: &[&Stroke], rows: &GuideRows, paper: Look) -> Bitmap {
            let mut frame = Bitmap::new(layout).unwrap();
            Band { layout, paper, rows: 0..layout.h as usize, bytes: &mut frame.bytes, ink_rows: &mut frame.ink_rows }
                .guides(v, &GuideRows::default());
            frame.page_ends(rows);
            let mut seen = vec![false; layout.bytes / 4];
            let mut work = MAX_INK_WORK;
            for marker in [true, false] {
                for s in ink.iter().filter(|s| s.highlighter == marker) {
                    if marker { seen.fill(false); }
                    segments(v, s, false, |a, b| {
                        let (dx, dy, dr) = (b.x - a.x, b.y - a.y, b.r - a.r);
                        let curve = dx * dx + dy * dy - dr * dr;
                        segment_rows(layout, a, b, &mut work, |y, cols| {
                            if !cols.is_empty() { frame.ink_rows.insert(y); }
                            for x in cols {
                                let (px, py) = (x as f64 + 0.5 - a.x, (a.row + y) as f64 + 0.5 - a.y);
                                let covers = |t: f64| {
                                    let (x, y, r) = (px - t * dx, py - t * dy, a.r + t * dr);
                                    x * x + y * y <= r * r
                                };
                                let inside = if curve > 0.0 {
                                    covers(((px * dx + py * dy + a.r * dr) / curve).clamp(0.0, 1.0))
                                } else { covers(0.0) || covers(1.0) };
                                if !inside { continue; }
                                let i = y * layout.w as usize + x;
                                let pixel = &mut frame.bytes[4 * i..4 * i + 4];
                                if !marker { pixel.copy_from_slice(&bgrx(s.color)); }
                                else if !seen[i] {
                                    seen[i] = true;
                                    for (dst, src) in pixel[..3].iter_mut().zip(bgrx(s.color)) {
                                        *dst = ((u16::from(src) * 45 + u16::from(*dst) * 55 + 50) / 100) as u8;
                                    }
                                }
                            }
                        })
                    }).unwrap();
                }
            }
            frame
        }

        let path = [pt(-10.0, 246.0, 0.0), pt(68.0, 62.498, 1.0), pt(150.0, 270.0, 0.3), pt(5.5, 65.0, 0.9)];
        let line = pen(&path, 4.0);
        let wash = marker(&path, 21.0, [48, 91, 150]);
        let tap = marker(&[pt(63.5, 127.5, 0.5); 5], 54.0, [210, 150, 73]);
        let draft = Stroke { color: PAGE, ..pen(&path[1..], 1.5) };
        let mut rows = GuideRows::default();
        for y in [0, 63, 64, 127, 128, 192, 256, 383] { rows.insert(y); }
        let mut mask = Vec::new();
        for (w, h, scale) in [(65, 257, 1.0), (192, 384, 1.25), (217, 395, 8.0 / 3.0)] {
            let layout = Layout::checked(w, h).unwrap();
            let v = Viewport::with_offset(scale, 3.125, 12.5).unwrap();
            let mut frame = Bitmap::new(layout).unwrap();
            for ink in [&[&line, &wash, &tap, &draft, &wash][..], &[&tap], &[&line, &draft], &[]] {
                for (lines, bands) in [Lines::Ruled, Lines::Grid, Lines::Blank].into_iter().flat_map(|l| [1, 3, MAX_BANDS].map(|b| (l, b))) {
                    let paper = Look { lines, ..Look::default() };
                    let expected = scalar(layout, v, ink, &rows, paper);
                    let used = Renderer::draw(&mut frame, &mut mask, v, ink.iter().copied(), MAX_INK_WORK, &rows, bands, paper, &[], None, None).unwrap();
                    assert_eq!(used, candidate_work(layout, v, ink));
                    assert_eq!(frame.ink_rows, expected.ink_rows);
                    assert!(frame.bytes == expected.bytes, "{w}x{h}, {bands} bands, {} strokes", ink.len());
                }
            }
        }
    }

    fn candidate_work(layout: Layout, view: Viewport, strokes: &[&Stroke]) -> usize {
        let mut work = usize::MAX;
        for stroke in strokes {
            segments(view, stroke, false, |a, b| segment_rows(layout, a, b, &mut work, |_, _| {})).unwrap();
        }
        usize::MAX - work
    }

    fn ceiling_marker(layout: Layout, view: Viewport, below_limit: bool) -> Stroke {
        // 187x187 candidates at 96 DPI, 376x376 at 192 DPI (plus one charge per
        // row); the fractional edge makes the new work a little more than four times old.
        let tap = pt(150.375, 150.375, 0.5);
        let mut dense = marker(&[tap], 140.7, INK);
        let cost = candidate_work(layout, view, &[&dense]);
        let segments = if below_limit { MAX_NATIVE_INK_WORK / cost - 1 } else { MAX_NATIVE_INK_WORK / cost + 1 };
        assert!(segments < MAX_DRAFT_SAMPLES);
        dense.samples.resize(segments + 1, tap);
        dense
    }

    #[test]
    fn native_and_legacy_rasters_share_lift_history_and_render_admission() {
        let (w, h) = (800, 640);
        let layout = Layout::checked(w, h).unwrap();
        let base = Viewport::new(BASE_PAGE_SCALE, 0.0).unwrap();
        let hi = Viewport::new(2.0 * BASE_PAGE_SCALE, 0.0).unwrap();
        let sharp = ceiling_marker(layout, hi, true);
        let fallback = ceiling_marker(layout, hi, false);
        assert!(matches!(raster_plan(layout, hi, [(&sharp, false)].into_iter()), Ok(RasterPlan::Native { budget: MAX_NATIVE_INK_WORK, .. })));
        let full_cost = candidate_work(layout, hi, &[&fallback]);
        assert!(full_cost > MAX_NATIVE_INK_WORK);
        assert!(matches!(raster_plan(layout, hi, [(&fallback, false)].into_iter()), Ok(RasterPlan::Legacy(_, _))));
        let tap = pen(&[pt(150.375, 150.375, 0.5)], 1.0);
        let live_page = [&fallback, &tap];
        // This lift, committed frame and its descendant render remain usable, at both DPIs.
        check_committed_lift(w / 2, h / 2, base, &[&fallback], &tap).unwrap();
        check_committed_lift(w, h, hi, &[&fallback], &tap).unwrap();
        check_committed_frame(w / 2, h / 2, base, &live_page).unwrap();
        check_committed_frame(w, h, hi, &live_page).unwrap();
        let mut renderer = Renderer::default();
        renderer.render(w / 2, h / 2, base, &live_page, None).unwrap();
        let legacy = renderer.front().unwrap().bytes().to_vec();
        renderer.render(w, h, hi, &live_page, None).unwrap();
        let frame = renderer.front().unwrap();
        assert_eq!((frame.width(), frame.height()), (w, h));
        for (i, dst) in frame.bytes().chunks_exact(4).enumerate() {
            let base_index = (((i / w as usize) / 2) * (w as usize / 2) + (i % w as usize) / 2) * 4;
            assert_eq!(dst, &legacy[base_index..base_index + 4]);
        }
        // Stroke positions stay physical and an overlay can be drawn on the fallback frame.
        assert_eq!(hi.to_page(401.0, 401.0).unwrap(), (150.375, 150.375));
        renderer.render(w, h, hi, &[&fallback], Some(&tap)).unwrap();
        assert_eq!(renderer.front().unwrap().bytes().len(), (w * h * 4) as usize);
    }

    #[test]
    fn scale_aware_work_applies_beyond_default_and_still_rejects_oversized_input() {
        let canvas = (576, 720);
        let pt = pt(80.0, 100.0, 0.5);
        let mark = marker(&vec![pt; 600], 130.0, INK);
        let severe = marker(&vec![pt; MAX_DRAFT_SAMPLES], 130.0, INK);
        // Exact matching page extents for 96, 120, 144, 192, 240 and a runtime-zoom scale.
        for ratio in [1.0, 1.25, 1.5, 2.0, 2.5, 3.75] {
            let view = Viewport::new(BASE_PAGE_SCALE * ratio, 0.0).unwrap();
            let (w, h) = ((f64::from(canvas.0) * ratio) as u32, (f64::from(canvas.1) * ratio) as u32);
            check_committed_frame(w, h, view, &[&mark]).unwrap();
            check_committed_lift(w, h, view, &[], &mark).unwrap();
            assert_eq!(check_committed_frame(w, h, view, &[&severe]), Err(Error::WorkLimit));
            assert_eq!(check_committed_lift(w, h, view, &[], &severe), Err(Error::WorkLimit));
        }
    }

    pub(super) fn handwriting(count: usize, samples: usize) -> Vec<Stroke> {
        (0..count).map(|i| {
            let band = (i / 9) % 38;
            let col = i % 9;
            let samples: Vec<_> = (0..samples).map(|j| {
                let x = 25.0 + 111.0 * col as f32 + 1.1 * j as f32;
                let y = 16.0 + 17.5 * band as f32 + (j as f32 * 0.58).sin() * 3.6;
                pt(x, y, 0.45 + 0.35 * (j as f32 * 0.13).cos())
            }).collect();
            pen(&samples, 1.3)
        }).collect()
    }

    fn highlighted_handwriting() -> Vec<Stroke> {
        let mut dense = handwriting(360, 85);
        for i in 0..10 {
            let row = (0..85).map(|j| pt(43.0 + 11.5 * j as f32, 51.0 + 63.0 * i as f32, 0.5)).collect::<Vec<_>>();
            dense.push(marker(&row, crate::ink::mm_to_pt(18.0), [67, 128, 45]));
        }
        dense
    }

    fn short_strokes(count: usize, n: usize) -> Vec<Stroke> {
        (0..count).map(|i| {
            let samples: Vec<_> = (0..n).map(|j| {
                let t = j as f32 / n as f32;
                let x = 4.0 + 6.5 * ((i * 97) % 164) as f32 + 5.5 * t;
                let y = 5.0 + 7.0 * (i % 101) as f32 + (t * 13.0).sin() * 2.7;
                pt(x, y, 0.45 + 0.35 * (t * 6.0).cos())
            }).collect();
            pen(&samples, 1.3)
        }).collect()
    }

    #[test]
    #[ignore = "manual release-profile bridge reply measurement on the same fixtures"]
    fn measure_ui_scale_raster_at_surface_resolution_owner() {
        use crate::bridge_port_tests::measure_navigation_reply;
        measure_navigation_reply("normal", handwriting(82, 50));
        measure_navigation_reply("dense+10 broad passes", highlighted_handwriting());
        for n in [50, 64] {
            measure_navigation_reply(&format!("8192 x {n}"), short_strokes(MAX_VISIBLE_STROKES, n));
        }
    }

    fn step_scroll(r: &mut Renderer, ink: &[&Stroke], pixels: u32) {
        let source = r.front().unwrap();
        let old = source.scroll.as_ref().unwrap().0;
        let next = DEFAULT(old.scale(), if old.scroll_y_pt() == 0. { f64::from(pixels) / old.scale() } else { 0. }).unwrap();
        let rows = GuideRows::default();
        assert!(source.scroll_strip(source.layout, old, next, r.paper, &rows).is_some());
        r.raster_navigation(2880, 1920, old, next, ink, &rows).unwrap();
        r.publish_prepared();
    }

    #[test]
    #[ignore = "manual release-profile CPU comparison; excludes all GDI and owner work"]
    fn measure_ui_scale_raster_at_surface_resolution_motion() {
        use crate::view_navigation::{MotionFrame, Navigation};
        use std::{hint::black_box, time::Instant};
        let (w, h) = (2880, 1920);
        let start = Viewport::new(BASE_PAGE_SCALE * 2., 0.).unwrap();
        for strokes in [handwriting(82, 50), highlighted_handwriting(), short_strokes(8192, 64)] {
            let ink = strokes.iter().collect::<Vec<_>>();
            let mut r = Renderer::default();
            for zoom in [false, true] {
                for local in [false, true] {
                    let mut times = [0.; 7];
                    let mut sharp = 0;
                    for ms in &mut times {
                        r.render(w, h, start, &ink, None).unwrap();
                        let mut old = start;
                        let mut nav = Navigation::default();
                        sharp = 0;
                        let began = Instant::now();
                        // Twenty spaced moves, then settle the final target. No rate limiting
                        // or queue simulation. Both paths use the same fixed stroke candidates.
                        for i in 1..=20 {
                            let v = if zoom {
                                let scale = start.scale() * (1. + 0.01 * i as f64);
                                let d = 1. / start.scale() - 1. / scale;
                                Viewport::with_offset(scale, 1440. * d, 960. * d).unwrap()
                            } else { Viewport::new(start.scale(), (i * 24) as f64 / start.scale()).unwrap() };
                            if local {
                                nav.set_motion(v, old);
                                if let MotionFrame::Preview(p) = nav.motion_frame(Instant::now(), old, w as i32, h as i32, None) {
                                    black_box(p);
                                    if i < 20 { continue; }
                                }
                            }
                            r.raster_navigation(w, h, old, v, &ink, &GuideRows::default()).unwrap();
                            r.publish_prepared();
                            black_box(r.front().unwrap().bytes());
                            old = v;
                            sharp += 1;
                        }
                        *ms = began.elapsed().as_secs_f64() * 1_000. / 20.;
                    }
                    times.sort_by(f64::total_cmp);
                    eprintln!("{} strokes zoom={zoom} local={local} sharp={sharp}/20 median CPU path {:.3} ms/move", ink.len(), times[3]);
                }
            }
        }
    }

    #[test]
    #[ignore = "manual release-profile CPU raster measurement"]
    fn measure_ui_scale_raster_at_surface_resolution() {
        use std::{hint::black_box, time::Instant};
        let (w, h) = (2880, 1920);
        let view = Viewport::new(BASE_PAGE_SCALE * 2.0, 0.0).unwrap();
        let layout = Layout::checked(w, h).unwrap();
        let normal = handwriting(82, 50);
        let dense = highlighted_handwriting();
        let near = [ceiling_marker(layout, view, true)];
        let fallback = [ceiling_marker(layout, view, false)];
        for (label, strokes, uses_fallback) in [("normal", normal.as_slice(), false), ("dense+10 broad passes", &dense, false),
            ("near native ceiling", &near, false), ("legacy safety net", &fallback, true)]
        {
            let ink = strokes.iter().collect::<Vec<_>>();
            let work = candidate_work(layout, view, &ink);
            let plan = raster_plan(layout, view, ink.iter().map(|s| (*s, false))).unwrap();
            assert_eq!(matches!(plan, RasterPlan::Legacy(_, _)), uses_fallback, "{label}");
            let mut r = Renderer::default();
            for _ in 0..2 { r.render(w, h, view, &ink, None).unwrap(); }
            let mut times = Vec::new();
            for _ in 0..7 {
                let start = Instant::now();
                black_box(r.render(w, h, view, black_box(&ink), None)).unwrap();
                black_box(r.front().unwrap().bytes());
                times.push(start.elapsed().as_secs_f64() * 1_000.0);
            }
            times.sort_by(f64::total_cmp);
            if label == "normal" || label.starts_with("dense") {
                for pixels in [24, 192] {
                    r.render(w, h, view, &ink, None).unwrap();
                    let mut scroll = [0.; 11];
                    for ms in &mut scroll {
                        let start = Instant::now();
                        step_scroll(&mut r, &ink, pixels);
                        *ms = start.elapsed().as_secs_f64() * 1_000.;
                    }
                    scroll.sort_by(f64::total_cmp);
                    eprintln!("{label}: {pixels}px scroll median={:.2} ms", scroll[5]);
                }
            }
            eprintln!("{label}: {w}x{h}, scale {:.6}, strokes={}, samples={}, work={work}, plan={}, min/median/max={:.2}/{:.2}/{:.2} ms",
                view.scale(), ink.len(), ink.iter().map(|s| s.samples.len()).sum::<usize>(),
                if uses_fallback { "legacy" } else { "native" }, times[0], times[3], times[6]);
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    #[ignore = "manual release-profile CPU raster and lift measurement"]
    fn measure_ui_scale_raster_at_surface_resolution_dense() {
        use std::{hint::black_box, time::Instant};
        let (w, h) = (2880, 1920);
        let view = Viewport::new(BASE_PAGE_SCALE * 2.0, 0.0).unwrap();
        let layout = Layout::checked(w, h).unwrap();
        // Linux x86_64 /proc: user and system ticks (100 Hz), including raster workers.
        fn cpu() -> f64 {
            let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
            stat.rsplit_once(')').unwrap().1.split_whitespace().skip(11).take(2)
                .map(|t| t.parse::<f64>().unwrap()).sum::<f64>() * 10.0
        }
        fn time(label: &str, mut run: impl FnMut()) {
            run(); run();
            let start_cpu = cpu();
            let mut wall = [0.0; 11];
            for ms in &mut wall {
                let start = Instant::now();
                run();
                *ms = start.elapsed().as_secs_f64() * 1_000.0;
            }
            let mean_cpu = (cpu() - start_cpu) / wall.len() as f64;
            wall.sort_by(f64::total_cmp);
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let memory: Vec<_> = status.lines().filter(|s| s.starts_with("VmRSS:") || s.starts_with("VmHWM:")).collect();
            eprintln!("{label}: median={:.2} ms CPU={mean_cpu:.1} ms {memory:?}", wall[5]);
        }
        let mut r = Renderer::default();
        for (count, n) in [(4096, 32), (4096, 50), (MAX_VISIBLE_STROKES, 50), (MAX_VISIBLE_STROKES, 64)] {
            let strokes = short_strokes(count, n);
            let ink = strokes.iter().collect::<Vec<_>>();
            let (lift, before) = ink.split_last().unwrap();
            eprintln!("{count} x {n}: work={}", candidate_work(layout, view, &ink));
            time("full", || r.render(w, h, view, black_box(&ink), None).unwrap());
            time("24px scroll", || step_scroll(&mut r, black_box(&ink), 24));
            time("admit", || check_committed_lift(w, h, view, black_box(before), lift).unwrap());
            time("admit + redraw", || {
                check_committed_lift(w, h, view, black_box(before), lift).unwrap();
                r.render(w, h, view, &ink, None).unwrap();
            });
        }
    }

    #[test]
    fn dense_writing_admits_the_last_whole_lift_but_never_a_prefix() {
        let view = Viewport::new(1.0, 0.).unwrap();
        let strokes = short_strokes(MAX_VISIBLE_STROKES, 64);
        let mut ink: Vec<_> = strokes[..8100].iter().collect();
        for lift in &strokes[8100..] {
            check_committed_lift(1200, 900, view, &ink, lift).unwrap();
            ink.push(lift);
        }
        assert_eq!(ink.len() * 64, MAX_FRAME_SAMPLES);
        let dot = pen(&[pt(1., 1., 0.5)], 1.);
        assert_eq!(check_committed_lift(1200, 900, view, &ink, &dot), Err(Error::SampleLimit));
        ink.pop();
        let mut oversized = strokes.last().unwrap().clone();
        oversized.samples.push(dot.samples[0]);
        assert_eq!(check_committed_lift(1200, 900, view, &ink, &oversized), Err(Error::SampleLimit));
        check_committed_lift(1200, 900, view, &ink, &dot).unwrap();
        ink.push(&dot);
        assert_eq!(check_committed_lift(1200, 900, view, &ink, &dot), Err(Error::SampleLimit));
    }

    #[test]
    fn dense_lift_bound_and_exact_row_walk_agree_on_admission() {
        for (scale, budget) in [(BASE_PAGE_SCALE, MAX_INK_WORK), (crate::demo_view::MAX_SCALE, MAX_NATIVE_INK_WORK)] {
            let view = Viewport::new(scale, 0.0).unwrap();
            for (width, highlighter) in [(0.1, false), (256.0, false), (256.0, true)] {
                let mut lift = pen(&[pt(0.015, 0.01, 0.3), pt(0.043, 0.04, 0.99)], width);
                lift.highlighter = highlighter;
                let mut stored = lift.clone();
                stored.samples.iter_mut().for_each(quantize);
                let ink = vec![&stored; 1024];
                let before = &ink[..ink.len() - 1];
                // The small canvas clips even the wide pens to a cheap raster. The larger
                // one also exercises outright rejection, without a lower-DPI fallback.
                for side in [8, 320] {
                    let layout = Layout::checked(side, side).unwrap();
                    let exact = candidate_work(layout, view, &ink);
                    let check = |limit| check_work(layout, view,
                        before.iter().map(|s| (*s, false)).chain([(&lift, true)]), limit);
                    assert!(check(usize::MAX).unwrap() >= exact);
                    assert_eq!(check(exact - 1), Err(Error::WorkLimit));
                    assert_eq!(check(exact), Ok(exact));
                    let expected = if exact <= budget { Ok(()) } else { Err(Error::WorkLimit) };
                    assert_eq!(check_committed_lift(side, side, view, before, &lift), expected);
                    assert_eq!(Renderer::default().render(side, side, view, &ink, None), expected);
                }
            }
        }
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
    fn text397_saved_box_leaves_rules_and_paints_the_letters() {
        use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
        use nightink::model::{Body, Item, PageStyle};
        let mut paper = PageStyle::default();
        paper.set_lines(Lines::Ruled);
        let bounds = Rect::new((30., 15.), (155., 95.));
        let saved = Item { id: 12, z: 12, bounds, shape: None, body: Body::Unknown {
            kind: nightink::page_edit::text::KIND, asset: None,
            data: b"\x01\0\x01\0\x0e\xff\0\0\x05Arial\x01\0X".to_vec(),
        }};
        let input = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &paper, items: &[saved] }]).unwrap();
        let planned = plan(&input, ExportMode::Continuous).unwrap();
        let page = planned.picture_sheet().unwrap();
        let mut r = Renderer { paper: *paper.look(), ..Renderer::default() };
        let v = Viewport::new(2., 0.).unwrap();
        r.render(340, 220, v, &[], None).unwrap();
        let without = r.front().unwrap().bytes().to_vec();
        r.images = page.images;
        let picture = r.images[0].picture.clone();
        r.render(340, 220, v, &[], None).unwrap();
        let out = r.front().unwrap().bytes();
        let (mut rules, mut glyphs) = (0, 0);
        for (i, &alpha) in picture.alpha().unwrap().iter().enumerate() {
            let x = 60 + i % picture.width();
            let y = 30 + i / picture.width();
            let offset = (y * 340 + x) * 4;
            if alpha == 0 {
                assert_eq!(&out[offset..offset+4], &without[offset..offset+4]);
                if without[offset..offset+4] != bgrx(paper.look().paper) { rules += 1; }
            } else if alpha == 255 {
                assert_eq!(&out[offset..offset+4], &bgrx([255, 0, 0]));
                glyphs += 1;
            }
        }
        assert!(rules > 0 && glyphs > 0, "rule pixels {rules}, glyph pixels {glyphs}");
    }

    #[test]
    fn bgrx_top_down_rows_stride_and_dark_guides() {
        let mut r = Renderer::default();
        r.render(43, 40, view(0.0), &[], None).unwrap();
        let frame = r.front().unwrap();
        assert_eq!((frame.width(), frame.height(), frame.stride(), frame.bytes().len()), (43, 40, 172, 6880));
        assert_eq!(pixel(&r, 12, 12), [0; 4]);
        assert_eq!(pixel(&r, 12, 33), [0x40, 0x3c, 0x30, 0]);
        assert_eq!(pixel(&r, 37, 33), [0x46, 0x46, 0x64, 0]);
        assert!(frame.bytes().chunks_exact(4).all(|p| p[3] == 0));
        let expected = frame.bytes().to_vec();
        r.render(43, 40, view(0.0), &[], None).unwrap();
        assert_eq!(r.front().unwrap().bytes(), expected);
    }

    #[test]
    fn pdf_ruling_matches_quiet_screen_colours() {
        use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
        use nightink::model::PageStyle;
        let mut r = Renderer::default();
        r.render(43, 40, view(0.0), &[], None).unwrap();
        assert_eq!(pixel(&r, 12, 33), bgrx([48, 60, 64]));
        assert_eq!(pixel(&r, 37, 33), bgrx([100, 70, 70]));

        let doc = ExportDocument::try_new(&[ExportPageInput {
            page_id: 1, style: &PageStyle::default(), items: &[],
        }]).unwrap();
        let bytes = nightink::export_pdf::encode_pdf(&plan(&doc, ExportMode::A4).unwrap()).unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        for [b, g, red, _] in [pixel(&r, 12, 33), pixel(&r, 37, 33)] {
            let [red, g, b] = [red, g, b].map(|c| f64::from(c) / 255.);
            assert!(pdf.contains(&format!("{red:.9} {g:.9} {b:.9} rg")));
        }
    }

    #[test]
    fn invalid_spacing_draws_default_bytes_without_repairing_the_style() {
        use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
        use nightink::model::PageStyle;
        let pdf = |style: &PageStyle| {
            let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style, items: &[] }]).unwrap();
            nightink::export_pdf::encode_pdf(&plan(&doc, ExportMode::A4).unwrap()).unwrap()
        };
        let mut r = Renderer::default();
        let draw = |r: &mut Renderer| r.render(96, 96, view(0.), &[], None).unwrap();
        draw(&mut r);
        let pixels = r.front().unwrap().bytes().to_vec();
        let default_pdf = pdf(&PageStyle::default());
        for spacing in [33.12, f32::NAN, f32::INFINITY, -1., 0., 1e-30] {
            let raw = format!("spacing={spacing};future=keep");
            let style = PageStyle::decode(&raw);
            assert_eq!(pdf(&style), default_pdf);
            assert!(style.encode().starts_with(&raw));
            r.paper.spacing = spacing; // Bypass the decoder as well.
            draw(&mut r);
            assert_eq!(r.front().unwrap().bytes(), pixels);
        }
    }

    fn a4_ends(strokes: &[Stroke]) -> PageGuides {
        use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
        use nightink::model::{Item, PageStyle};
        let items: Vec<_> = strokes.iter().enumerate().map(|(i, s)| {
            Item::ink(i as i64 + 1, i as i64, s.clone())
        }).collect();
        let doc = ExportDocument::try_new(&[ExportPageInput {
            page_id: 1, style: &PageStyle::default(), items: &items,
        }]).unwrap();
        PageGuides::from_plan(&plan(&doc, ExportMode::A4).unwrap(), 1).unwrap()
    }

    #[test]
    fn rejected_zoom_leaves_the_writable_front_and_guide_rows_unchanged() {
        let mut r = Renderer::default();
        let v = Viewport::with_offset(BASE_PAGE_SCALE, 26.0, 800.0).unwrap();
        let ink = marker(&vec![pt(46.0, 820.0, 0.5); 700], 120.0, INK);
        let rows = GuideRows::from_plan(&a4_ends(&[]), v, 512);
        r.render_with_rows(512, 512, v, &[&ink], None, &rows).unwrap();
        let original = r.front().unwrap().bytes().to_vec();
        let large = Viewport::with_offset(8.0, v.scroll_x_pt(), v.scroll_y_pt()).unwrap();
        assert_eq!(check_committed_frame(512, 512, large, &[&ink]), Err(Error::WorkLimit));
        assert_eq!(r.raster(512, 512, large, &[&ink], None, &GuideRows::default()), Err(Error::WorkLimit));
        assert_eq!(r.front().unwrap().bytes(), original);
        let lift = pen(&[pt(45.0, 830.0, 0.5)], 1.0);
        check_committed_lift(512, 512, v, &[&ink], &lift).unwrap();
    }

    #[test]
    fn late_guide_row_matches_full_paint_under_zoom_and_horizontal_pan() {
        let mut r = Renderer::default();
        let guides = a4_ends(&[]);
        for scale in [1.25, 8.0 / 3.0, 4.25] {
            let v = Viewport::with_offset(scale, 113.0, 821.0).unwrap();
            let ink = pen(&[pt(123.0, 826.0, 0.5)], 2.0);
            let rows = GuideRows::from_plan(&guides, v, 110);
            let y = v.guide_y(841.89).floor() as usize;
            assert_eq!(rows.iter().collect::<Vec<_>>(), vec![y]);
            r.render(128, 110, v, &[&ink], None).unwrap();
            let patch = r.front().unwrap().late_guide_patch(&rows).unwrap();
            let (row, bytes) = patch.rows().next().unwrap();
            assert_eq!(row, y);
            r.commit_late_guides(&rows);
            let late = r.front().unwrap().bytes().to_vec();
            r.render_with_page_guides(128, 110, v, &[&ink], None, Some(&guides)).unwrap();
            let frame = r.front().unwrap();
            assert_eq!(bytes, &frame.bytes()[y * frame.stride()..(y + 1) * frame.stride()]);
            assert_eq!(late, frame.bytes());
            assert_eq!(pixel(&r, (10.0 * scale) as usize, (5.0 * scale) as usize), bgrx(INK));
        }
    }

    #[test]
    fn seven_wide_marker_passes_charge_the_same_near_limit_after_scroll_and_resize() {
        // Scroll by 28 integral device pixels, preserving the near-limit fixture's subpixel row phase.
        let v = Viewport::new(4.0 / 3.0, 21.0).unwrap();
        let marks: Vec<_> = (0..100).map(|i| pt(150.0 + 3.0 * i as f32, 150.0, 0.5)).collect();
        let pass = marker(&marks, crate::ink::mm_to_pt(50.0), INK);
        let passes = [&pass; 7];
        let plan = a4_ends(&vec![pass.clone(); 7]);
        let no_rows = GuideRows::default();
        let mut r = Renderer::default();
        for (w, h) in [(800, 1160), (1000, 1250)] {
            let rows = GuideRows::from_plan(&plan, v, h);
            let y = rows.iter().next().expect("PDF end visible after scroll and after resize");
            // Measure the actual renderer's charged loop, not an estimate or a second call
            // to check_committed_frame. Each call is the one ordinary pass for its variant.
            let plain = r.raster(w, h, v, &passes, None, &no_rows).unwrap();
            let guided = r.raster(w, h, v, &passes, None, &rows).unwrap();
            assert_eq!(guided, plain);
            assert_eq!(plain, 25_144_812);
            let rendered = r.scratch.as_ref().unwrap();
            assert_eq!(&rendered.bytes()[y * rendered.stride()..y * rendered.stride() + 4], &bgrx(PDF_END_COLOR));
        }
    }

    #[test]
    fn bounded_late_rows_keep_even_invisible_ink_and_have_no_raster() {
        let v = view(800.0);
        let mut desired = GuideRows::default();
        for y in 40..65 { desired.insert(y); }
        // Paper-color ink must be protected too; comparing final colors would not prove it.
        let invisible = Stroke { color: PAGE, ..pen(&[pt(5.5, 843.5, 0.75)], 2.0) };
        let translucent = marker(&[pt(10.5, 846.5, 0.75)], 2.0, [180, 90, 30]);
        let mut r = Renderer::default();
        r.render(80, 90, v, &[&invisible, &translucent], None).unwrap();
        let baseline = r.front().unwrap().bytes().to_vec();
        let patch = r.front().unwrap().late_guide_patch(&desired).unwrap();
        assert_eq!(patch.rows().count(), LATE_GUIDE_ROW_LIMIT);
        let mut sent = GuideRows::default();
        for (y, bytes) in patch.rows() {
            assert_ne!(y, 43);
            assert_ne!(y, 46);
            assert_eq!(&bytes[..4], &bgrx(PDF_END_COLOR));
            sent.insert(y);
        }
        r.commit_late_guides(&sent);
        let updated = r.front().unwrap();
        for y in 0..90 {
            let row = y * updated.stride()..(y + 1) * updated.stride();
            assert_eq!(updated.bytes()[row.clone()] == baseline[row], !sent.contains(y));
        }
    }

    #[test]
    fn dashed_a4_end_projects_to_exact_row_beneath_marker_and_opaque_draft() {
        let mut r = Renderer::default();
        let viewport = Viewport::new(1.7, 830.12).unwrap();
        let guides = a4_ends(&[]);
        let end = guides.visible(viewport, 60)[0].y_pt;
        let row = viewport.guide_y(end).floor() as usize;
        assert_eq!(end, 841.89);
        r.render_with_page_guides(70, 60, viewport, &[], None, Some(&guides)).unwrap();
        assert_eq!(pixel(&r, 4, row), bgrx(PDF_END_COLOR));
        assert_ne!(pixel(&r, 10, row), bgrx(PDF_END_COLOR));
        assert_ne!(pixel(&r, 4, row - 1), bgrx(PDF_END_COLOR));
        assert_ne!(pixel(&r, 4, row + 1), bgrx(PDF_END_COLOR));

        // The draft can write straight through the guide. It does not feed back into planning.
        let y = end as f32;
        let brush = marker(&[pt(2.6, y, 0.75)], 3.0, [180, 90, 30]);
        r.render_with_page_guides(70, 60, viewport, &[&brush], None, Some(&guides)).unwrap();
        let mut mixed = bgrx(PDF_END_COLOR);
        for (dst, src) in mixed[..3].iter_mut().zip(bgrx(brush.color)) {
            *dst = ((u16::from(*dst) * (100 - HIGHLIGHT_PERCENT) + u16::from(src) * HIGHLIGHT_PERCENT + 50) / 100) as u8;
        }
        assert_eq!(pixel(&r, 4, row), mixed);
        let draft = pen(&[pt(2.6, y, 0.75)], 3.0);
        r.render_with_page_guides(70, 60, viewport, &[&brush], Some(&draft), Some(&guides)).unwrap();
        assert_eq!(pixel(&r, 4, row), bgrx(draft.color));
        assert_eq!(guides.visible(viewport, 60)[0].y_pt, end);
    }

    #[test]
    fn clipped_damage_copies_clear_reused_bitmap_rows_after_guide_moves_or_disappears() {
        // Software equivalent of clipped presentation: update only the damaged rectangles from
        // the newly published front; leave all other destination bytes untouched.
        fn damage_row(screen: &mut [u8], front: &Bitmap, y: usize) {
            for (x0, x1) in [(0, 7), (7, front.width() as usize)] {
                let a = y * front.stride() + x0 * 4;
                let b = y * front.stride() + x1 * 4;
                screen[a..b].copy_from_slice(&front.bytes()[a..b]);
            }
        }
        let viewport = view(800.0);
        let old = a4_ends(&[]);
        let moved = a4_ends(&[pen(&[pt(16.0, 824.0, 0.7), pt(21.0, 856.0, 0.7)], 2.0)]);
        let y = |ends: &PageGuides| viewport.guide_y(ends.visible(viewport, 90)[0].y_pt).floor() as usize;
        let (old_y, moved_y) = (y(&old), y(&moved));
        assert!(moved_y < old_y);
        let mut r = Renderer::default();
        for _ in 0..2 {
            r.render_with_page_guides(40, 90, viewport, &[], None, Some(&old)).unwrap();
        }
        let mut screen = r.front().unwrap().bytes().to_vec();
        r.render_with_page_guides(40, 90, viewport, &[], None, Some(&moved)).unwrap();
        let front = r.front().unwrap();
        damage_row(&mut screen, front, old_y);
        damage_row(&mut screen, front, moved_y);
        assert_eq!(screen, front.bytes());
        assert_ne!(pixel(&r, 3, old_y), bgrx(PDF_END_COLOR));
        assert_eq!(pixel(&r, 3, moved_y), bgrx(PDF_END_COLOR));

        r.render(40, 90, viewport, &[], None).unwrap();
        let front = r.front().unwrap();
        damage_row(&mut screen, front, moved_y);
        assert_eq!(screen, front.bytes());
        assert_ne!(pixel(&r, 3, moved_y), bgrx(PDF_END_COLOR));
    }

    #[test]
    fn undrawable_preview_keeps_exact_committed_pixels_with_guides() {
        let mut r = Renderer::default();
        let v = view(800.0);
        let guide = a4_ends(&[]);
        let row = v.guide_y(guide.visible(v, 90)[0].y_pt).floor() as usize;
        let stroke = pen(&[pt(4.5, 800.0 + row as f32 + 0.5, 0.75)], 2.0);
        let bad = pen(&[pt(8.0, f32::NAN, 1.0)], 2.0);
        r.render_with_page_guides(60, 90, v, &[&stroke], None, Some(&guide)).unwrap();
        let baseline = r.front().unwrap().bytes().to_vec();
        r.render_with_preview(60, 90, v, &[&stroke], Some(&bad), &[], &GuideRows::from_plan(&guide, v, 90)).unwrap();
        assert_eq!(r.front().unwrap().bytes(), baseline);
        assert_eq!(pixel(&r, 4, row), bgrx(INK));
        assert_eq!(pixel(&r, 15, row), bgrx(PDF_END_COLOR));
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
        assert_eq!(pixel(&r, 63, 0), bgrx(SCREEN_RULE));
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
        let many = marker(&vec![pt(48.0, 48.0, 1.0); MAX_DRAFT_SAMPLES], 256.0, INK);
        let zoom = Viewport::new(BASE_PAGE_SCALE * 2.0, 0.0).unwrap();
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
        assert_eq!(pixel(&r, 12, 32), [9, 45, 90, 0]); // Page.
        assert_eq!(pixel(&r, 12, 33), [44, 78, 116, 0]); // Rule.
        assert_eq!(pixel(&r, 37, 33), [48, 84, 145, 0]); // Margin.
        assert_eq!(pixel(&r, 12, 31), [9, 45, 90, 0]); // Closed disk boundary.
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
    fn shape_brush_keeps_blue_and_blends_only_the_marker() {
        use crate::shape_tool::Shape;
        use nightink::model::{decode_ink, encode_ink};
        let layout = Layout::checked(16, 16).unwrap();
        for highlighter in [false, true] {
            let draft = Stroke { color: [0, 79, 139], highlighter,
                ..pen(&[pt(2.5, 9.5, 0.5), pt(13.5, 9.5, 0.5)], 2.) };
            let outline = Shape::Line.outline(&draft, 1.).unwrap();
            let bytes = encode_ink(&outline);
            assert_eq!(&bytes[..5], &[1, highlighter as u8, 0, 79, 139]);
            let reopened = decode_ink(&bytes).unwrap();
            for stroke in [&outline, &reopened] {
                let mut buf = vec![0; layout.bytes];
                let mut mask = [CoverageWord::default(); 4];
                let mut band = Band { layout, rows: 0..16, paper: Look::default(),
                    bytes: &mut buf, ink_rows: &mut GuideRows::default() };
                band.draw(view(0.), &[], std::iter::once(stroke), &mut mask,
                    MAX_INK_WORK, &GuideRows::default(), None, None).unwrap();
                // #004F8B at 45% over black, or opaque #004F8B, in BGRX order.
                let expected = if highlighter { [63, 36, 0, 0] } else { [139, 79, 0, 0] };
                let i = 9 * layout.stride + 9 * 4;
                assert_eq!(&buf[i..i + 4], &expected);
                assert_eq!(encode_ink(stroke), bytes);
            }
        }
    }

    #[test]
    fn independently_ordered_layers_keep_marker_draft_behind_committed_pen() {
        let mut r = Renderer::default();
        let point = [pt(9.5, 9.5, 0.5)];
        let red = marker(&point, 4.0, [255, 0, 0]);
        let blue = marker(&point, 4.0, [0, 0, 255]);
        r.render(16, 16, view(0.0), &[&red], Some(&blue)).unwrap();
        assert_eq!(pixel(&r, 9, 9), bgrx([63, 0, 115]));
        r.render(16, 16, view(0.0), &[&blue, &red], None).unwrap();
        assert_eq!(pixel(&r, 9, 9), bgrx([115, 0, 63]));

        let opaque = pen(&point, 1.0);
        let mut opaque_later = opaque.clone();
        opaque_later.color = [9, 200, 21];
        r.render(16, 16, view(0.0), &[&opaque, &red, &opaque_later], Some(&blue)).unwrap();
        assert_eq!(pixel(&r, 9, 9), bgrx(opaque_later.color));
        assert_eq!(pixel(&r, 10, 9), bgrx([63, 0, 115]));
        r.render(16, 16, view(0.0), &[&opaque_later, &red, &blue], Some(&opaque)).unwrap();
        assert_eq!(pixel(&r, 9, 9), bgrx(opaque.color));
        assert_eq!(pixel(&r, 10, 9), bgrx([63, 0, 115]));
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
        assert_eq!(pixel(&r, 6, 6), [5, 55, 104, 0]); // Both diagonals cover this only once.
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
            assert_eq!(pixel(&r, 4, 6), [5, 55, 104, 0]);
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
        assert_eq!(pixel(&r, 6, 6), [5, 55, 104, 0]);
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
        assert_ne!(pixel(&r, 0, 0), bgrx(SCREEN_RULE));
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
        let full = vec![&long; count];
        let tap = pen(&[pt(1., 1., 0.5)], 1.);
        assert_eq!(check_counts(&full, None, false), Ok(()));
        assert_eq!(check_committed_lift(10, 10, view(0.0), &full, &tap), Err(Error::SampleLimit));
        assert_eq!(r.render(10, 10, view(0.0), &full, Some(&long)), Err(Error::SampleLimit));
        assert!(r.front().is_none());
    }
}

#[cfg(test)]
#[path = "demo_bitmap/live_tests.rs"]
mod live_tests;
