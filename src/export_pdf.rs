//! Pages in the exact order, cut positions and stacking order of the display plan.
use crate::defaults::{RULE_WIDTH_PT, SCREEN_MARGIN, SCREEN_RULE};
use crate::export_layout::{ExportError, ExportMode, ExportPlan, Limit, SheetLayout, MAX_SAMPLES_PER_STROKE};
use crate::ink::{radius, Sample, Stroke};
use crate::image_asset::Picture;
use crate::model::{Id, Lines, Look};
use std::fmt::{self, Write};
use std::sync::Arc;

mod flate;
mod pattern;

const OPEN: &str = " >>\nstream\n";
const FILTER: &str = " /Filter /FlateDecode";
const MAX_PDF_BYTES: usize = 448 * 1024 * 1024; // includes the current uncompressed tail
const HEADER: &[u8] = b"%PDF-1.4\n%\xd0\xd4\xc5\xd8\n";
const HOUSE_OBJECTS: usize = 3; // catalog, flat page tree, highlight graphics state
const OBJECTS_PER_STREAM: usize = 2; // content stream, indirect stream length
const OBJECTS_PER_FORM: usize = 2; // long-highlight transparency group, indirect stream length

// Keep each fill below PDF 1.4's 1,500 path segment implementation limit.
const SAMPLES_PER_FILL: usize = 128;
// Budget 0.015 pt for reduction, leaving space for decimal and circle approximation.
const PATH_TOLERANCE: f64 = 0.015;

// The plan already bounds the number of sheets, strokes and samples. Only the serialized
// bytes need a separate cap. Compression scratch is bounded by the current stream.
pub fn encode_pdf(plan: &ExportPlan) -> Result<Vec<u8>, ExportError> {
    encode_with_pictures(plan, |_, _| None)
}

pub(crate) fn encode_with_pictures(
    plan: &ExportPlan,
    mut load: impl FnMut(Id, Id) -> Option<Arc<Picture>>,
) -> Result<Vec<u8>, ExportError> {
    let mut buffer = Buffer::default();
    match encode(plan, &mut buffer, &mut load) {
        Ok(()) => Ok(buffer.bytes),
        Err(_) => Err(buffer
            .failure
            .unwrap_or(ExportError::Limit(Limit::PdfBytes))),
    }
}

#[derive(Default)]
struct Buffer {
    bytes: Vec<u8>,
    failure: Option<ExportError>,
}

impl Buffer {
    fn add(&mut self, data: &[u8]) -> fmt::Result {
        let len = self.bytes.len();
        if data.len() > MAX_PDF_BYTES - len {
            self.failure = Some(ExportError::Limit(Limit::PdfBytes));
            return Err(fmt::Error);
        }
        let needed = len + data.len();
        if needed > self.bytes.capacity() {
            let next = needed
                .max(self.bytes.capacity().saturating_mul(2))
                .min(MAX_PDF_BYTES);
            if self.bytes.try_reserve_exact(next - len).is_err() {
                self.failure = Some(ExportError::Allocation);
                return Err(fmt::Error);
            }
        }
        self.bytes.extend_from_slice(data);
        Ok(())
    }

    fn object(&mut self, offsets: &mut Vec<usize>) -> fmt::Result {
        offsets.push(self.bytes.len());
        writeln!(self, "{} 0 obj", offsets.len() - 1)
    }
}

impl fmt::Write for Buffer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.add(s.as_bytes())
    }
}

fn long_highlight(s: &Stroke) -> bool {
    s.highlighter && s.samples.len() > SAMPLES_PER_FILL
}

// PDF concatenates /Contents in array order. End a stream only between whole
// strokes, never inside a fill or a highlight group. This caps uncompressed
// ink at one maximum stroke's worth of samples even on a continuous sheet.
// Use the same rule to allocate object IDs and to write their streams.
fn new_stream(samples: &mut usize, s: &Stroke) -> bool {
    let next = *samples + s.samples.len();
    let split = next > MAX_SAMPLES_PER_STROKE;
    *samples = if split { s.samples.len() } else { next };
    split
}

fn begin_stream(out: &mut Buffer, offsets: &mut Vec<usize>) -> Result<usize, fmt::Error> {
    out.object(offsets)?;
    write!(out, "<< /Length {} 0 R{OPEN}", offsets.len())?;
    Ok(out.bytes.len())
}

fn encode(plan: &ExportPlan, out: &mut Buffer, load: &mut impl FnMut(Id, Id) -> Option<Arc<Picture>>) -> fmt::Result {
    let sheets = plan.sheets().len();
    let image_count = |i| plan.sheet_images(i).len() + usize::from(plan.sheet_heading(i).is_some());
    let mask_count = |i| plan.sheet_images(i).filter(|image| image.picture.as_ref().is_some_and(|p| p.alpha().is_some())).count();
    let mut next = HOUSE_OBJECTS + 1;
    let mut page_ids = Vec::with_capacity(sheets);
    for i in 0..sheets {
        let (_, look, strokes) = plan.sheet_parts(i);
        let (mut samples, mut streams, mut forms) = (0, 1, 0);
        for s in strokes {
            streams += usize::from(new_stream(&mut samples, s));
            forms += usize::from(long_highlight(s));
        }
        page_ids.push((next, streams, forms));
        next += 1 + streams * OBJECTS_PER_STREAM + forms * OBJECTS_PER_FORM + image_count(i) + mask_count(i);
        next += usize::from(pattern::needed(look));
    }
    let count = next - 1;
    // At most one extra form per 129 highlighter samples, in addition to the page objects.
    let mut offsets = Vec::with_capacity(count + 1);
    offsets.push(0); // xref entry 0 is permanently free
    // The planner fits the whole sheet in a 14,400-unit MediaBox. Restore the
    // original physical size with PDF 1.6 UserUnit only for oversized long pages.
    // Older readers ignoring it still see the entire page, uniformly reduced.
    let long = plan.mode() == ExportMode::Continuous;
    if long && plan.sheets().any(|s| s.scale < 1.0) {
        out.add(b"%PDF-1.6\n%\xd0\xd4\xc5\xd8\n")?;
    } else {
        out.add(HEADER)?;
    }
    out.object(&mut offsets)?;
    out.write_str("<< /Type /Catalog /Pages 2 0 R >>\nendobj\n")?;
    out.object(&mut offsets)?;
    write!(out, "<< /Type /Pages /Count {sheets} /Kids [")?;
    for (id, _, _) in &page_ids {
        write!(out, " {id} 0 R")?;
    }
    out.write_str(" ] >>\nendobj\n")?;
    out.object(&mut offsets)?;
    out.write_str("<< /Type /ExtGState /ca 0.45 /BM /Normal >>\nendobj\n")?;

    for (i, (page_id, streams, forms)) in page_ids.into_iter().enumerate() {
        let (sheet, look, strokes) = plan.sheet_parts(i);
        let stream = page_id + 1;
        let first_form = stream + streams * OBJECTS_PER_STREAM;
        debug_assert_eq!(offsets.len(), page_id);
        out.object(&mut offsets)?;
        write!(
            out,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.9} {:.9}] ",
            sheet.width_pt, sheet.height_pt
        )?;
        if long && sheet.scale < 1.0 {
            write!(out, "/UserUnit {:.9} ", sheet.scale.recip())?;
        }
        out.write_str("/Resources << /ExtGState << /HL 3 0 R >>")?;
        if pattern::needed(look) {
            let id = first_form + forms * OBJECTS_PER_FORM + image_count(i) + mask_count(i);
            write!(out, " /Pattern << /Paper {id} 0 R >>")?;
        }
        if forms > 0 || image_count(i) > 0 {
            out.write_str(" /XObject <<")?;
            for k in 0..forms {
                write!(out, " /H{k} {} 0 R", first_form + k * OBJECTS_PER_FORM)?;
            }
            for k in 0..image_count(i) {
                write!(out, " /I{k} {} 0 R", first_form + forms * OBJECTS_PER_FORM + k)?;
            }
            out.write_str(" >>")?;
        }
        out.write_str(" >> /Group << /Type /Group /S /Transparency /CS /DeviceRGB >> /Contents ")?;
        if streams == 1 {
            write!(out, "{stream} 0 R")?;
        } else {
            out.write_str("[")?;
            for id in (stream..first_form).step_by(OBJECTS_PER_STREAM) {
                write!(out, " {id} 0 R")?;
            }
            out.write_str(" ]")?;
        }
        out.write_str(" >>\nendobj\n")?;
        let mut start = begin_stream(out, &mut offsets)?;
        paper(out, sheet, look, plan.sheet_paper_heading_top(i))?;
        let heading = plan.sheet_heading(i);
        let rects = heading.map(|h| h.rect).into_iter().chain(plan.sheet_images(i).map(|p| p.rect));
        for (k, r) in rects.enumerate() {
            let (x, y) = xy(sheet, r.x0.into(), r.y1.into());
            let (right, top) = xy(sheet, r.x1.into(), r.y0.into());
            let clearance = if k == 0 && heading.is_some() {
                let radius = match look.lines {
                    Lines::Blank | Lines::Vertical => 0.,
                    Lines::Dotted => crate::defaults::DOT_RADIUS_PT,
                    _ => f64::from(RULE_WIDTH_PT) * 0.5,
                };
                radius * sheet.scale
            } else { 0. };
            if clearance > 0. {
                // The rectangular title bitmap must not cover the upper edge
                // of a rule (or dot) centered on the first writing baseline.
                write!(out, "q {x:.9} {:.9} {:.9} {:.9} re W n ", y + clearance, right - x, top - y - clearance)?;
            } else {
                out.write_str("q ")?;
            }
            writeln!(out, "{:.9} 0 0 {:.9} {x:.9} {y:.9} cm /I{k} Do Q", right - x, top - y)?;
        }
        let mut group_count = 0;
        let mut samples = 0;
        for s in strokes {
            if new_stream(&mut samples, s) {
                finish_stream(out, &mut offsets, start)?;
                start = begin_stream(out, &mut offsets)?;
            }
            if long_highlight(s) {
                writeln!(out, "q\n/HL gs\n/H{group_count} Do\nQ")?;
                group_count += 1;
            } else {
                if s.highlighter {
                    out.write_str("q\n/HL gs\n")?;
                }
                stroke(out, sheet, s)?;
                if s.highlighter {
                    out.write_str("Q\n")?;
                }
            }
        }
        finish_stream(out, &mut offsets, start)?;
        debug_assert_eq!(offsets.len(), first_form);
        debug_assert_eq!(group_count, forms);
        for s in plan.sheet_parts(i).2.filter(|s| long_highlight(s)) {
            highlight_form(out, &mut offsets, sheet, s)?;
        }
        // Exactly the order of the placement operators. Generate one
        // collection header here, not a document full of decoded bitmaps.
        let images = plan.sheet_images(i).map(|image|
            image.picture.clone().or_else(|| load(sheet.page_id, image.asset)));
        let first_mask = first_form + forms * OBJECTS_PER_FORM + image_count(i);
        let mut next_mask = first_mask;
        for picture in heading.map(|h| h.picture(look)).into_iter().chain(images) {
            out.object(&mut offsets)?;
            let Some(p) = picture else {
                out.failure = Some(ExportError::InvalidPage { page_id: sheet.page_id });
                return Err(fmt::Error);
            };
            let mask = p.alpha().map(|_| { let id = next_mask; next_mask += 1; id });
            picture_stream(out, &p, p.pixels().as_flattened(), "DeviceRGB", mask)?;
        }
        debug_assert_eq!(offsets.len(), first_mask);
        for p in plan.sheet_images(i).filter_map(|image| image.picture.as_ref()) {
            if let Some(alpha) = p.alpha() {
                out.object(&mut offsets)?;
                picture_stream(out, p, alpha, "DeviceGray", None)?;
            }
        }
        debug_assert_eq!(offsets.len(), next_mask);
        if pattern::needed(look) {
            pattern::tile(out, &mut offsets, sheet, look)?;
        }
    }
    debug_assert_eq!(offsets.len(), count + 1);
    let xref = out.bytes.len();
    writeln!(out, "xref\n0 {}\n0000000000 65535 f ", count + 1)?;
    for offset in &offsets[1..] {
        writeln!(out, "{offset:010} 00000 n ")?;
    }
    writeln!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF",
        count + 1
    )?;
    Ok(())
}

fn picture_stream(out: &mut Buffer, p: &Picture, raw: &[u8], space: &str, mask: Option<usize>) -> fmt::Result {
    let compressed = compress(raw, &mut out.failure)?;
    let filter = if compressed.is_some() { FILTER } else { "" };
    let bytes = compressed.as_deref().unwrap_or(raw);
    write!(out, "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /{space} /BitsPerComponent 8",
        p.width(), p.height())?;
    if let Some(id) = mask { write!(out, " /SMask {id} 0 R")?; }
    writeln!(out, " /Length {}{filter} >>\nstream", bytes.len())?;
    out.add(bytes)?;
    out.write_str("\nendstream\nendobj\n")
}

fn compress(data: &[u8], failure: &mut Option<ExportError>) -> Result<Option<Vec<u8>>, fmt::Error> {
    flate::smaller(data, FILTER.len()).map_err(|_| {
        *failure = Some(ExportError::Allocation);
        fmt::Error
    })
}

fn finish_stream(out: &mut Buffer, offsets: &mut Vec<usize>, start: usize) -> fmt::Result {
    // Replace only the tail of the current object. All earlier xref offsets stay valid.
    let length = if let Some(bytes) = compress(&out.bytes[start..], &mut out.failure)? {
        out.bytes.truncate(start - OPEN.len());
        out.write_str(FILTER)?;
        out.write_str(OPEN)?;
        out.add(&bytes)?;
        bytes.len()
    } else {
        out.bytes.len() - start
    };
    out.write_str("\nendstream\nendobj\n")?;
    out.object(offsets)?;
    writeln!(out, "{length}\nendobj")
}

fn highlight_form(
    out: &mut Buffer,
    offsets: &mut Vec<usize>,
    sheet: &SheetLayout,
    s: &Stroke,
) -> fmt::Result {
    // All fills in this isolated group are opaque and share a color. The calling page paints
    // the group once with /HL alpha. This unions long highlights at opacity 1 internally and
    // applies 0.45 to the union only once, without an unbounded single PDF path.
    let (mut left, mut bottom, mut right, mut top) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for sample in &s.samples {
        let d = Dot::new(s, sample);
        let (x0, y0) = xy(sheet, d.x - d.r, d.y + d.r);
        let (x1, y1) = xy(sheet, d.x + d.r, d.y - d.r);
        (left, bottom, right, top) = (left.min(x0), bottom.min(y0), right.max(x1), top.max(y1));
    }
    // Leave tiny decimal-rounding clearance around the exactly bounded geometry.
    let pad = 0.001;
    let length_id = offsets.len() + 1;
    out.object(offsets)?;
    write!(
        out,
        concat!(
            "<< /Type /XObject /Subtype /Form /FormType 1 /BBox [{:.9} {:.9} {:.9} {:.9}] ",
            "/Resources << >> /Group << /S /Transparency /I true /CS /DeviceRGB >> ",
            "/Length {} 0 R{}"
        ),
        left - pad,
        bottom - pad,
        right + pad,
        top + pad,
        length_id,
        OPEN
    )?;
    let start = out.bytes.len();
    stroke(out, sheet, s)?;
    finish_stream(out, offsets, start)
}

fn color(out: &mut Buffer, [r, g, b]: [u8; 3]) -> fmt::Result {
    writeln!(
        out,
        "{:.9} {:.9} {:.9} rg",
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0
    )
}

fn rect(out: &mut Buffer, x: f64, y: f64, w: f64, h: f64) -> fmt::Result {
    writeln!(out, "{x:.9} {y:.9} {w:.9} {h:.9} re f")
}

fn xy(sheet: &SheetLayout, x: f64, y: f64) -> (f64, f64) {
    let (x, y_down) = sheet.to_sheet_pt(x, y);
    (x, sheet.height_pt - y_down)
}

// Keep the original geometry on either side of the heading; never rephase it.
fn outside_heading(top: f64, bottom: f64, heading: Option<&std::ops::Range<f64>>)
    -> impl Iterator<Item = (f64, f64)> {
    let spans = if let Some(h) = heading {
        let (a, b) = (bottom.min(h.start), top.max(h.end));
        [(top < a).then_some((top, a)), (b < bottom).then_some((b, bottom))]
    } else {
        [Some((top, bottom)), None]
    };
    spans.into_iter().flatten()
}

// Cover the entire sheet with its page's paper, without the dashed end-guide overlay.
// Keep the ruling aligned with its written origin after an early cut.
fn paper(out: &mut Buffer, s: &SheetLayout, look: Look, heading_top: Option<f32>) -> fmt::Result {
    color(out, look.paper)?;
    rect(out, 0.0, 0.0, s.width_pt, s.height_pt)?;
    if look.lines == Lines::Blank {
        return Ok(());
    }
    let (left, top, bottom) = (s.source_left_pt, s.source_top_pt, s.end_y_pt);
    let heading = heading_top.map(f64::from).map(|t| t..t + crate::export_layout::HEADING_BAND_PT)
        .filter(|h| top < 0. && top < h.end && h.start < bottom);
    if look.lines == Lines::Dotted {
        return pattern::paint(out, s, look, heading.as_ref());
    }
    let spacing = f64::from(look.rule_spacing_pt());
    let half = f64::from(RULE_WIDTH_PT) * 0.5;
    let width = (s.source_right_pt - left) * s.scale;
    color(out, look.guide_color(SCREEN_RULE))?;
    let offset = look.rule_offset_pt();
    let mut y = offset + ((top - half - offset) / spacing).ceil() * spacing;
    while look.lines != Lines::Vertical && y - half < bottom {
        let y0 = (y - half).max(top);
        let y1 = (y + half).min(bottom);
        // The rule centered on the lower boundary keeps its full stroke.
        for (y0, y1) in outside_heading(y0, y1, heading.as_ref().filter(|h| y < h.end)) {
            rect(out, 0.0, xy(s, left, y1).1, width, (y1 - y0) * s.scale)?;
        }
        y += spacing;
    }
    if look.lines.vertical() {
        let mut x = ((left - half) / spacing).ceil() * spacing;
        while x - half < s.source_right_pt {
            let x0 = (x - half).max(left);
            let x1 = (x + half).min(s.source_right_pt);
            for (top, bottom) in outside_heading(top, bottom, heading.as_ref()) {
                let (x_pt, y_pt) = xy(s, x0, bottom);
                rect(out, x_pt, y_pt, (x1 - x0) * s.scale, (bottom - top) * s.scale)?;
            }
            x += spacing;
        }
        return Ok(());
    }
    if look.lines == Lines::Checklist {
        pattern::paint(out, s, look, heading.as_ref())?;
    }
    let guides = look.paper_guides();
    color(out, look.guide_color(SCREEN_MARGIN))?;
    if let Some(margin) = guides.margin_x_pt {
        let (x, y) = xy(s, margin - half, bottom);
        rect(out, x, y, 2.0 * half * s.scale, (bottom - top) * s.scale)?;
    }
    if let Some(divider) = guides.divider_x_pt {
        for (top, bottom) in outside_heading(top, bottom, heading.as_ref()) {
            let (x, y) = xy(s, divider - half, bottom);
            rect(out, x, y, 2.0 * half * s.scale, (bottom - top) * s.scale)?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Dot {
    x: f64,
    y: f64,
    r: f64,
}

impl Dot {
    fn new(s: &Stroke, p: &Sample) -> Self {
        Self {
            x: f64::from(p.x),
            y: f64::from(p.y),
            r: f64::from(radius(s, p.p)),
        }
    }

    fn offset(self, x: f64, y: f64) -> (f64, f64) {
        (self.x + x * self.r, self.y + y * self.r)
    }
}

// Simplify one bounded fill, never the saved samples. Replacing a run by a tangent
// connector sweeps discs whose centers AND radii vary linearly. At each original
// sample the center displacement plus radius change bounds the error of the disc.
// Interpolate between those matches: the same bound holds along the whole sweep.
fn simplify(s: &Stroke, samples: &[Sample], keep: &mut [bool]) {
    if samples.len() <= 2 {
        return;
    }
    let last = samples.len() - 1;
    let a = Dot::new(s, &samples[0]);
    let b = Dot::new(s, &samples[last]);
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let length2 = dx * dx + dy * dy;
    let mut worst = PATH_TOLERANCE;
    let mut split = 0;
    for i in 1..last {
        let d = Dot::new(s, &samples[i]);
        let (x, y) = (d.x - a.x, d.y - a.y);
        let t = if length2 == 0.0 {
            0.0
        } else {
            ((x * dx + y * dy) / length2).clamp(0.0, 1.0)
        };
        let error = (x - t * dx).hypot(y - t * dy) + (d.r - a.r - t * (b.r - a.r)).abs();
        if error > worst {
            worst = error;
            split = i;
        }
    }
    if split == 0 {
        keep[1..last].fill(false);
    } else {
        simplify(s, &samples[..=split], &mut keep[..=split]);
        simplify(s, &samples[split..], &mut keep[split..]);
    }
}

fn point(out: &mut Buffer, s: &SheetLayout, p: (f64, f64), op: &str, digits: usize) -> fmt::Result {
    let (x, y) = xy(s, p.0, p.1);
    writeln!(out, "{x:.digits$} {y:.digits$} {op}")
}

fn reader_coordinate(value: f64) -> Option<f32> {
    // Parse the actual PDF decimal precision, not an f64-to-f32 cast of the projection:
    // decimal rounding can move a value across a binary32 midpoint. No heap/output copy.
    let mut text = [0; 32];
    let mut cursor = std::io::Cursor::new(&mut text[..]);
    std::io::Write::write_fmt(&mut cursor, format_args!("{value:.6}")).ok()?;
    std::str::from_utf8(&cursor.get_ref()[..cursor.position() as usize])
        .ok()?
        .parse()
        .ok()
}

fn reader_span(low: f64, high: f64) -> bool {
    matches!((reader_coordinate(low), reader_coordinate(high)),
        (Some(lo), Some(hi)) if lo.is_finite() && hi.is_finite() && lo < hi)
}

fn disc(out: &mut Buffer, s: &SheetLayout, d: Dot, digits: usize) -> fmt::Result {
    // These are the exact cardinal endpoints emitted below. If either axis collapses in
    // binary32 PDF user space, the fill can lose the dot. Refuse the whole export, without
    // choosing a minimum width, moving ink, or changing the shared layout transform.
    let (left, bottom) = xy(s, d.x - d.r, d.y + d.r);
    let (right, top) = xy(s, d.x + d.r, d.y - d.r);
    if digits == 6 && (!reader_span(left, right) || !reader_span(bottom, top)) {
        out.failure = Some(ExportError::Limit(Limit::InkGeometry));
        return Err(fmt::Error);
    }
    // Four cubics approximate the exact round disk (<0.028% radial error). Its axis extrema
    // are exact, and all subpaths have the same winding, including bridges at sharp reversals.
    const K: f64 = 0.552_284_749_830_793_6;
    point(out, s, d.offset(1.0, 0.0), "m", digits)?;
    for ((x, y), (a, b)) in [
        ((1.0, 0.0), (0.0, 1.0)),
        ((0.0, 1.0), (-1.0, 0.0)),
        ((-1.0, 0.0), (0.0, -1.0)),
        ((0.0, -1.0), (1.0, 0.0)),
    ] {
        let p = d.offset(x + K * a, y + K * b);
        let q = d.offset(a + K * x, b + K * y);
        let r = d.offset(a, b);
        let (px, py) = xy(s, p.0, p.1);
        let (qx, qy) = xy(s, q.0, q.1);
        let (rx, ry) = xy(s, r.0, r.1);
        writeln!(
            out,
            "{px:.digits$} {py:.digits$} {qx:.digits$} {qy:.digits$} {rx:.digits$} {ry:.digits$} c"
        )?;
    }
    out.write_str("h\n")
}

fn connector(out: &mut Buffer, s: &SheetLayout, a: Dot, b: Dot, digits: usize) -> fmt::Result {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx.hypot(dy);
    let dr = a.r - b.r;
    if len <= dr.abs() {
        return Ok(()); // One disc entirely contains the sweep, including stationary dots.
    }
    let (ux, uy) = (dx / len, dy / len);
    let t = dr / len;
    let n = (1.0 - t * t).max(0.0).sqrt();
    let minus = (t * ux + n * uy, t * uy - n * ux);
    let plus = (t * ux - n * uy, t * uy + n * ux);
    point(out, s, a.offset(minus.0, minus.1), "m", digits)?;
    point(out, s, b.offset(minus.0, minus.1), "l", digits)?;
    point(out, s, b.offset(plus.0, plus.1), "l", digits)?;
    point(out, s, a.offset(plus.0, plus.1), "l", digits)?;
    out.write_str("h\n")
}

fn stroke(out: &mut Buffer, sheet: &SheetLayout, s: &Stroke) -> fmt::Result {
    color(out, s.color)?;
    // Keep fine ink at its original precision and avoid removing large discs where
    // the existing cubic approximation itself can use up the remaining tolerance.
    let fine = f64::from(s.width_pt) * sheet.scale < 0.4;
    let digits = if fine { 6 } else { 3 };
    let mut previous = None;
    for samples in s.samples.chunks(SAMPLES_PER_FILL) {
        let mut keep = [true; SAMPLES_PER_FILL];
        if !fine && s.width_pt <= 16.0 {
            simplify(s, samples, &mut keep[..samples.len()]);
        }
        for (p, keep) in samples.iter().zip(keep) {
            if !keep {
                continue;
            }
            let dot = Dot::new(s, p);
            if let Some(last) = previous {
                connector(out, sheet, last, dot, digits)?;
            }
            disc(out, sheet, dot, digits)?;
            previous = Some(dot);
        }
        // Same-winding nonzero fill covers each overlap once. A small highlight has just one
        // fill; a large one reaches this code only inside its opaque transparency group.
        out.write_str("f\n")?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::export_layout::{plan, DocumentBuilder, ExportMode};
    use crate::model::{Item, PageStyle, Rect};

    // Follow xref offsets and /Length, never look for a delimiter inside compressed bytes.
    pub(crate) fn streams(pdf: &[u8]) -> Vec<Vec<u8>> {
        let mut trailer = pdf.rsplit(|&b| b == b'\n');
        let number = trailer.nth(2).unwrap();
        assert_eq!(trailer.next(), Some(&b"startxref"[..]));
        let xref = std::str::from_utf8(number).unwrap().parse::<usize>().unwrap();
        let mut lines = std::str::from_utf8(&pdf[xref..]).unwrap().lines();
        assert_eq!(lines.next(), Some("xref"));
        let count = lines.next().unwrap()[2..].parse::<usize>().unwrap();
        let mut offsets: Vec<_> =
            lines.by_ref().take(count).map(|s| s[..10].parse::<usize>().unwrap()).collect();
        assert_eq!(lines.next(), Some("trailer"));
        offsets.push(xref);
        let object = |i: usize| &pdf[offsets[i]..offsets[i + 1]];
        let mut decoded = Vec::new();
        for i in 1..count {
            let obj = object(i);
            assert!(obj.starts_with(format!("{i} 0 obj\n").as_bytes()));
            let mut parts = obj.splitn(4, |&b| b == b'\n').skip(1);
            let dict = std::str::from_utf8(parts.next().unwrap()).unwrap();
            if parts.next() != Some(&b"stream"[..]) {
                continue;
            }
            let length = dict.split_once("/Length ").unwrap().1;
            let mut n = length.split_whitespace().next().unwrap().parse::<usize>().unwrap();
            if length.contains(" 0 R") {
                n = std::str::from_utf8(object(n))
                    .unwrap()
                    .lines()
                    .nth(1)
                    .unwrap()
                    .parse()
                    .unwrap();
            }
            let (body, end) = parts.next().unwrap().split_at(n);
            assert_eq!(end, b"\nendstream\nendobj\n");
            decoded.push(if dict.contains(FILTER) { flate::decode(body) } else { body.to_vec() });
        }
        decoded
    }

    #[test]
    fn text397_legacy_box_has_soft_mask_on_ruled_pdf() {
        let mut style = PageStyle::default();
        style.set_lines(crate::model::Lines::Dotted);
        let item = Item { id: 8, z: 8, bounds: Rect::new((30., 10.), (190., 90.)), shape: None,
            body: crate::model::Body::Unknown {kind: crate::page_edit::text::KIND, asset: None,
                data: b"\x01\0\x01\0\x0e\xff\0\0\x05Arial\x01\0X".to_vec()} };
        let doc = DocumentBuilder::default().push_page(7, &style, &[item], None).unwrap().finish().unwrap();
        for mode in [ExportMode::A4, ExportMode::Continuous] {
            let plan = plan(&doc, mode).unwrap();
            let image = plan.sheet_images(0).next().unwrap().picture.as_ref().unwrap();
            let mask = image.alpha().unwrap();
            assert!(mask.contains(&0) && mask.contains(&255));
            let bytes = encode_pdf(&plan).unwrap();
            assert!(bytes.windows(b" /SMask ".len()).any(|x| x == b" /SMask "));
            assert!(bytes.windows(b"/ColorSpace /DeviceGray".len()).any(|x| x == b"/ColorSpace /DeviceGray"));
            let decoded = streams(&bytes); // also verifies every xref and independent stream length.
            assert!(decoded.iter().any(|b| b.as_slice() == mask));
            assert!(decoded.iter().any(|b| b.as_slice() == image.pixels().as_flattened()));
            let paint = String::from_utf8_lossy(&decoded[0]);
            assert!(paint.find("/Paper scn").unwrap() < paint.find("/I0 Do").unwrap());
        }
        let plain = DocumentBuilder::default().push_page(7, &style, &[], None).unwrap().finish().unwrap();
        assert!(!encode_pdf(&plan(&plain, ExportMode::A4).unwrap()).unwrap().windows(8).any(|x| x == b" /SMask "));
    }

    #[test]
    fn paper_axes_and_tints_match_the_screen_for_every_template() {
        use crate::defaults::{SCREEN_CHECK, SCREEN_DOT};
        let has = |stream: &str, rgb: [u8; 3], op| {
            let [r, g, b] = rgb.map(|c| f64::from(c) / 255.);
            stream.contains(&format!("{r:.9} {g:.9} {b:.9} {op}"))
        };
        for kind in [Lines::Blank, Lines::Horizontal, Lines::Vertical, Lines::Grid, Lines::Ruled,
            Lines::Columns, Lines::Keywords, Lines::Checklist, Lines::Dotted] {
            for text in ["paper=FAF6EC;spacing=24", "paper=557799;spacing=24;line=4F552A"] {
                let mut style = PageStyle::decode(text);
                style.set_lines(kind);
                let look = style.look();
                let doc = DocumentBuilder::default().push_page(7, &style, &[], None).unwrap().finish().unwrap();
                let bodies = streams(&encode_pdf(&plan(&doc, ExportMode::A4).unwrap()).unwrap());
                let page = std::str::from_utf8(&bodies[0]).unwrap();
                assert!(has(page, look.paper, "rg"));
                let rows = !matches!(kind, Lines::Blank | Lines::Vertical | Lines::Dotted);
                assert_eq!(page.contains("595.280000000 0.750000000 re f"), rows);
                assert_eq!(page.contains("23.625000000 0.000000000 0.750000000 841.890000000 re f"), kind.vertical());
                if rows || kind.vertical() { assert!(has(page, look.guide_color(SCREEN_RULE), "rg")); }
                if matches!(kind, Lines::Checklist | Lines::Dotted) {
                    let base = if kind == Lines::Dotted { SCREEN_DOT } else { SCREEN_CHECK };
                    assert!(has(std::str::from_utf8(&bodies[1]).unwrap(), look.guide_color(base), "RG"));
                }
            }
        }
    }

    #[test]
    fn pdf_fills_each_sheet_with_its_own_stored_paper() {
        let doc = DocumentBuilder::default()
            .push_page(7, &PageStyle::decode("paper=112A5D;lines=blank"), &[], None).unwrap()
            .push_page(8, &PageStyle::decode("paper=FFFFFF;lines=ruled"), &[], None).unwrap()
            .finish().unwrap();
        for mode in [ExportMode::A4, ExportMode::Continuous] {
            let bodies = streams(&encode_pdf(&plan(&doc, mode).unwrap()).unwrap());
            assert_eq!(bodies.len(), 2);
            assert!(bodies[0].starts_with(b"0.066666667 0.164705882 0.364705882 rg\n0.000000000 0.000000000 "));
            assert!(bodies[1].starts_with(b"1.000000000 1.000000000 1.000000000 rg\n0.000000000 0.000000000 "));
        }
    }

    #[test]
    fn dotted_sheet_keeps_picture_and_pattern_after_split_ink_streams() {
        let mut dib = [0; 44];
        dib[0] = 40;
        dib[4] = 1;
        dib[8] = 1;
        dib[12] = 1;
        dib[14] = 32;
        dib[40..].copy_from_slice(&[21, 43, 65, 0]);
        let picture = crate::image_asset::parse_dib(&dib).unwrap();
        let items = [
            Item::image(1, 1, 10, Rect::new((30., 40.), (94., 104.))),
            Item::ink(2, 2, Stroke {
                samples: vec![Sample { x: 65., y: 80., p: 0.5 }; MAX_SAMPLES_PER_STROKE],
                highlighter: true, width_pt: 6., color: [72, 0, 215],
            }),
            dot(3, 65., 80., false),
        ];
        let doc = DocumentBuilder::default()
            .push_page(7, &PageStyle::decode("lines=dotted"), &items, Some(&[(10, picture.into())].into())).unwrap()
            .push_page(8, &PageStyle::decode("lines=checklist"), &[], None).unwrap()
            .finish().unwrap();
        let bytes = encode_pdf(&plan(&doc, ExportMode::A4).unwrap()).unwrap();
        // streams walks startxref and verifies every object ID, offset and stream length.
        let bodies = streams(&bytes);
        assert_eq!(bodies.len(), 7);
        let file = String::from_utf8_lossy(&bytes);
        for entry in ["/Contents [ 5 0 R 7 0 R ]", "/H0 9 0 R", "/I0 11 0 R", "/Paper 12 0 R",
            "13 0 obj\n<< /Type /Page ", "/Contents 14 0 R", "/Paper 16 0 R", "xref\n0 17\n"] {
            assert!(file.contains(entry), "{entry}");
        }
        let first = std::str::from_utf8(&bodies[0]).unwrap();
        assert!(first.find("/Paper scn").unwrap() < first.find("/I0 Do").unwrap());
        assert!(first.find("/I0 Do").unwrap() < first.find("/H0 Do").unwrap());
        let second = std::str::from_utf8(&bodies[1]).unwrap();
        assert!(second.contains(" m\n") && !second.contains(" Do") && !second.contains("/Paper"));
        assert_eq!(bodies[3], [65, 43, 21]);
        assert!(std::str::from_utf8(&bodies[4]).unwrap().contains("1 J 1.8 w"));
        assert!(std::str::from_utf8(&bodies[6]).unwrap().contains("12.25 12.25 re S"));
    }

    #[test]
    fn compressed_page_form_and_rgb_match_original_bytes() {
        let mut dib = vec![0; 40];
        dib[0] = 40;
        dib[4] = 64;
        dib[8] = 64;
        dib[12] = 1;
        dib[14] = 32;
        for i in 0..4096 {
            dib.extend([i as u8, 24, 93, 0]);
        }
        let picture = crate::image_asset::parse_dib(&dib).unwrap();
        let rgb = picture.pixels().as_flattened().to_vec();
        let mut items = vec![Item::image(10, 10, 10, Rect::new((30., 40.), (94., 104.)))];
        // Self-overlapping short highlight, isolated long highlight, dot, sub-point
        // pressure change and a variable-width pen stroke, all on the same page.
        for (i, count) in [5, 180, 1, 2, 96].into_iter().enumerate() {
            let id = (i + 1) as i64;
            let samples = (0..count)
                .map(|k| Sample {
                    x: 65.
                        + (k % if count == 5 { 2 } else { 11 }) as f32
                            * if count == 2 { 0.001 } else { 1. },
                    y: 80. + if count == 2 { 0. } else { (k % 2) as f32 * 4. },
                    p: (k % 5) as f32 / 4.,
                })
                .collect();
            items.push(Item::ink(
                id,
                id,
                Stroke {
                    samples,
                    highlighter: i < 2,
                    width_pt: if i == 3 { 0.25 } else { 6. },
                    color: [72, i as u8, 215],
                },
            ));
        }
        let doc = DocumentBuilder::default()
            .push_page(7, &PageStyle::default(), &items, Some(&[(10, picture.into())].into()))
            .and_then(DocumentBuilder::finish)
            .unwrap();
        let plan = plan(&doc, ExportMode::A4).unwrap();
        let pdf = encode_pdf(&plan).unwrap();
        assert_eq!(pdf, encode_pdf(&plan).unwrap());
        assert_eq!(String::from_utf8_lossy(&pdf).matches(FILTER).count(), 3);
        let (sheet, style, _) = plan.sheet_parts(0);
        let mut page = Buffer::default();
        let mut form = Buffer::default();
        paper(&mut page, sheet, style, None).unwrap();
        page.write_str(
            "q 64.000000000 0 0 64.000000000 30.000000000 737.890000000 cm /I0 Do Q\nq\n/HL gs\n",
        )
        .unwrap();
        stroke(&mut page, sheet, items[1].stroke().unwrap()).unwrap();
        page.write_str("Q\nq\n/HL gs\n/H0 Do\nQ\n").unwrap();
        stroke(&mut form, sheet, items[2].stroke().unwrap()).unwrap();
        for item in &items[3..] {
            stroke(&mut page, sheet, item.stroke().unwrap()).unwrap();
        }
        let decoded = streams(&pdf);
        assert_eq!(decoded.len(), 3);
        assert_eq!(decoded[0], page.bytes);
        assert_eq!(decoded[1], form.bytes);
        assert_eq!(decoded[2], rgb);
    }

    fn dot(id: Id, x: f32, y: f32, highlighter: bool) -> Item {
        Item::ink(id, id, Stroke {
            samples: vec![Sample { x, y, p: 0.5 }],
            highlighter,
            width_pt: 2.,
            color: [72, 4, 215],
        })
    }

    #[test]
    fn pdf_keeps_pen_rgb_in_order_outside_the_marker_alpha_group() {
        use crate::model::encode_ink;
        let colors: Vec<_> = crate::defaults::PENS.iter().map(|p| p.color).chain([
            [237, 235, 233], [117, 191, 255], [255, 102, 227], [32, 31, 30],
            [0, 79, 138], [0, 79, 140], [18, 52, 86],
        ]).collect();
        let mut items: Vec<_> = colors.iter().enumerate().map(|(i, &color)| {
            let id = i as Id + 1;
            Item::ink(id, id, Stroke {
                samples: vec![Sample { x: 50. + i as f32 * 8., y: 40., p: 0.5 }],
                highlighter: false, width_pt: 2., color,
            })
        }).collect();
        // The last input, a marker, paints below the opaque blue stroke.
        items.push(Item::ink(50, 50, Stroke {
            samples: vec![Sample { x: 74., y: 40., p: 0.5 }],
            highlighter: true, width_pt: 2., color: [0, 79, 139],
        }));
        let doc = DocumentBuilder::default()
            .push_page(7, &PageStyle::default(), &items, None)
            .and_then(DocumentBuilder::finish).unwrap();
        let layout = plan(&doc, ExportMode::A4).unwrap();
        let stored = || layout.sheet_parts(0).2.map(encode_ink).collect::<Vec<_>>();
        let before = stored();
        assert_eq!(&before[0][..5], &[1, 1, 0, 79, 139]);
        assert_eq!(before.len(), colors.len() + 1);
        for (bytes, &[r, g, b]) in before[1..].iter().zip(&colors) {
            assert_eq!(&bytes[..5], &[1, 0, r, g, b]);
        }
        let pdf = encode_pdf(&layout).unwrap();
        assert!(String::from_utf8_lossy(&pdf).contains("/ca 0.45 /BM /Normal"));
        let decoded = streams(&pdf);
        let page = std::str::from_utf8(&decoded[0]).unwrap();
        assert_eq!(page.matches("/HL gs").count(), 1);
        assert!(page.contains("q\n/HL gs\n0.000000000 0.309803922 0.545098039 rg\n")); // #004F8B
        let (_, ink) = page.split_once("/HL gs\n").unwrap();
        let (_, solids) = ink.split_once("\nQ\n").unwrap();
        let actual: Vec<_> = solids.lines().filter(|s| s.ends_with(" rg")).map(str::to_owned).collect();
        let expected: Vec<_> = colors.iter().map(|&[r, g, b]| {
            format!("{:.9} {:.9} {:.9} rg", f64::from(r) / 255., f64::from(g) / 255., f64::from(b) / 255.)
        }).collect();
        assert_eq!(actual, expected);
        assert_eq!(actual[0], "1.000000000 1.000000000 1.000000000 rg");
        assert_eq!(actual[3], "0.000000000 0.309803922 0.545098039 rg"); // #004F8B
        assert_eq!(stored(), before);
    }

    #[test]
    fn long_sheet_keeps_picture_highlight_and_ink_in_writing_coordinates() {
        let mut dib = vec![0; 40];
        dib[0] = 40;
        dib[4] = 1;
        dib[8] = 1;
        dib[12] = 1;
        dib[14] = 32;
        dib.extend([3, 2, 1, 0]);
        let picture = crate::image_asset::parse_dib(&dib).unwrap();
        let items = [
            dot(1, 10., 20., false),
            dot(2, 639., 2900., true),
            Item::image(3, 3, 3, Rect::new((-20., 2800.), (80., 3000.))),
        ];
        let style = PageStyle::decode("size=640x14400;lines=grid;breaks=1000");
        let doc = DocumentBuilder::default()
            .push_page(7, &style, &items, Some(&[(3, picture.into())].into()))
            .and_then(DocumentBuilder::finish)
            .unwrap();
        let a4 = plan(&doc, ExportMode::A4).unwrap();
        let long = a4.replan(ExportMode::Continuous).unwrap();
        assert!(a4.end_guides().len() > 1 && long.end_guides().is_empty());
        let pdf = encode_pdf(&long).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Count 1 ") && text.contains("/ca 0.45"));
        assert!(text.contains("/MediaBox [0 0 660.000000000 3036.500000000]"));
        let decoded = streams(&pdf);
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[1], [1, 2, 3]);
        let page = std::str::from_utf8(&decoded[0]).unwrap();
        assert!(page.starts_with("0.000000000 0.000000000 0.000000000 rg\n")); // dark paper
        assert!(page.contains("19.625000000 0.000000000 0.750000000 3036.500000000 re f")); // grid x=0
        assert!(page.contains("100.000000000 0 0 200.000000000 0.000000000 36.500000000 cm /I0 Do Q\nq\n/HL gs"));
        let highlight = page.find("660.000 136.500 m\n").unwrap();
        let pen = page.find("31.000 3016.500 m\n").unwrap();
        assert!(page.find("/HL gs").unwrap() < highlight && highlight < pen);
    }

    #[test]
    fn long_sheets_use_each_pages_own_spacing_to_the_last_rule() {
        let doc = DocumentBuilder::default()
            .push_page(7, &PageStyle::decode("lines=ruled;spacing=24"), &[dot(1, 50., 1700., false)], None)
            .unwrap()
            .push_page(8, &PageStyle::decode("lines=grid;spacing=42"), &[dot(2, 50., 1700., false)], None)
            .and_then(DocumentBuilder::finish)
            .unwrap();
        let pdf = encode_pdf(&plan(&doc, ExportMode::Continuous).unwrap()).unwrap();
        let decoded = streams(&pdf);
        assert_eq!(decoded.len(), 2);
        for (page, step) in decoded.iter().zip([24, 42]) {
            let page = std::str::from_utf8(page).unwrap();
            // Exclude the clipped half-rule at the top. Check every other horizontal line.
            let rows = page.lines().filter(|s| s.ends_with(" 595.280000000 0.750000000 re f"));
            let expected = (step..=1737).step_by(step).map(|y| {
                format!("0.000000000 {:.9} 595.280000000 0.750000000 re f", 1737.5 - y as f64 - 0.375)
            });
            assert!(rows.eq(expected));
            assert_eq!(page.contains("41.625000000 0.000000000 0.750000000 1737.500000000 re f"), step == 42);
        }
    }

    #[test]
    fn oversized_long_sheet_restores_physical_size_without_a_cut() {
        let items = [dot(1, 40., 20., false), dot(2, 42., 28762.5, false)];
        let doc = DocumentBuilder::default()
            .push_page(7, &PageStyle::decode("size=600x800"), &items, None)
            .and_then(DocumentBuilder::finish)
            .unwrap();
        let pdf = encode_pdf(&plan(&doc, ExportMode::Continuous).unwrap()).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.starts_with("%PDF-1.6") && text.contains("/Count 1 "));
        assert!(text.contains("/MediaBox [0 0 300.000000000 14400.000000000] /UserUnit 2.000000000 "));
        let decoded = streams(&pdf);
        let page = std::str::from_utf8(&decoded[0]).unwrap();
        assert!(page.contains("20.500 14390.000 m\n") && page.contains("21.500 18.750 m\n"));
    }

    #[test]
    fn noisy_or_tiny_streams_stay_raw() {
        let mut state = 1u32;
        let noise: Vec<u8> = (0..32768)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect();
        for data in [&noise[..], &[1, 2, 3]] {
            assert_eq!(flate::smaller(data, FILTER.len()).unwrap(), None);
        }
    }
}
