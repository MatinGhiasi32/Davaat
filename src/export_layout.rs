//! Pure paper planning. The caller supplies complete, ordered logical pages (never a viewport).
//! Coordinates are points (1/72 in), positive down. Only this plan decides where to break.

use crate::ink::{radius, Stroke};
use crate::image_asset::Picture;
use crate::model::{Body, Id, Item, Look, PageStyle, Size};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::ops::Range;
use std::sync::Arc;

pub const MAX_LOGICAL_PAGES: usize = 256;
pub const MAX_SHEETS: usize = 1_024;
pub const MAX_ITEMS: usize = 65_536;
pub const MAX_SAMPLES_PER_STROKE: usize = 16_384;
pub const MAX_TOTAL_SAMPLES: usize = 2_097_152; // 24 MiB of packed Sample values
pub const MAX_COORD_PT: f32 = 16_777_216.0;
pub const MAX_WIDTH_PT: f32 = 512.0; // same upper bound as the editor
pub const MIN_WIDTH_PT: f32 = 0.001; // reject unrepresentably fine ink rather than silently dropping it
pub const MAX_PDF_SIDE_PT: f64 = 14_400.0; // maximum MediaBox side in PDF user units
const MIN_PDF_SIDE_PT: f64 = 3.0;
pub(crate) const MAX_STYLE_PER_PAGE: usize = 256 * 1024;
const MAX_STYLE_TOTAL: usize = 4 * 1024 * 1024;
const MAX_HINTS_PER_PAGE: usize = 1_000;
const MAX_KEEP_PER_PAGE: usize = 10_000;
const MAX_HINTS_TOTAL: usize = 16_384;
const MAX_KEEP_TOTAL: usize = 65_536;
const CLEARANCE_PT: f64 = 0.5;
const MIN_PAGE_SCALE: f64 = 0.4;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExportMode {
    #[default]
    A4,
    Continuous,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Limit {
    LogicalPages,
    Items,
    SamplesPerStroke,
    TotalSamples,
    StyleBytes,
    BreakHints,
    KeepMembers,
    Sheets,
    GuideGeometry,
    InkGeometry,
    PdfObjects,
    PdfBytes,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportError {
    EmptyScope,
    InvalidPage { page_id: Id },
    DuplicatePage { page_id: Id },
    InvalidItem { page_id: Id, item_id: Id },
    DuplicateItem { page_id: Id, item_id: Id },
    UnsupportedImage { page_id: Id, item_id: Id },
    UnknownItem { page_id: Id, item_id: Id },
    Limit(Limit),
    Allocation,
}

impl ExportError {
    pub fn pdf_message(self) -> String {
        match self {
            Self::Limit(limit) => match limit {
                Limit::LogicalPages => format!("PDF limit: {MAX_LOGICAL_PAGES} pages"),
                Limit::Items => format!("PDF limit: {MAX_ITEMS} items"),
                Limit::SamplesPerStroke => format!("PDF limit: {MAX_SAMPLES_PER_STROKE} points per stroke"),
                Limit::TotalSamples => format!("PDF limit: {MAX_TOTAL_SAMPLES} ink points"),
                Limit::Sheets => format!("PDF limit: {MAX_SHEETS} sheets"),
                Limit::StyleBytes => "Page styles too large for PDF".into(),
                Limit::BreakHints => "Too many PDF page breaks".into(),
                Limit::KeepMembers => "Too many items grouped for PDF".into(),
                Limit::GuideGeometry => "Paper guides too large for PDF".into(),
                Limit::InkGeometry => "Ink too small at PDF scale".into(),
                Limit::PdfObjects => "Too many PDF objects".into(),
                Limit::PdfBytes => "PDF file size limit reached".into(),
            },
            Self::Allocation => "Not enough memory to export PDF".into(),
            Self::EmptyScope => "No pages to export".into(),
            Self::InvalidPage { page_id } | Self::DuplicatePage { page_id }
            | Self::InvalidItem { page_id, .. } | Self::DuplicateItem { page_id, .. }
            | Self::UnsupportedImage { page_id, .. } | Self::UnknownItem { page_id, .. } =>
                format!("Could not draw page ID {page_id}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BreakRejection {
    OutsideWriting,
    InkOrKeepGroup,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExportWarning {
    IgnoredBreak {
        page_id: Id,
        y_pt: f64,
        reason: BreakRejection,
    },
    MalformedBreakHints {
        page_id: Id,
        count: usize,
    },
    ScaledSheet {
        page_id: Id,
        sheet_number: usize,
        scale: f64,
    },
}

/// The producer must supply each complete, authoritative page, once, in hierarchy order.
/// No lazy/visible, preview, or partially loaded list is a valid producer. The planner can
/// validate the supplied contents, not infer which pages/items were omitted by a producer.
pub struct ExportPageInput<'a> {
    pub page_id: Id,
    pub style: &'a PageStyle,
    pub items: &'a [Item],
}

/// A validated immutable snapshot (clones share it). Only decoded RGB, not original
/// asset bytes, survive this seam. Ink is in deterministic stacking order regardless of input order.
#[derive(Clone)]
pub struct ExportDocument {
    pages: Arc<[Page]>,
    picture_area: Option<PictureArea>,
}

/// A Save As confirmation belongs to this immutable allocation. A weak
/// identity does not retain the page's ink or decoded assets across the dialog.
pub struct PictureCapture {
    pages: std::sync::Weak<[Page]>,
    pub area: Option<PictureArea>,
}

impl ExportDocument {
    /// Individual marks on a single page, before any PDF cuts, keep-together groups
    /// or clearance. Borrow the stroke so a jump can inspect only its landing line.
    pub fn item_bounds(&self) -> Option<impl Iterator<Item = (crate::model::Rect, Option<&Stroke>)> + '_> {
        let [page] = self.pages.as_ref() else { return None };
        let ink = page.ink.iter().map(|item| {
            let b = item.bounds;
            let rect = crate::model::Rect { x0: b.x0 as f32, y0: b.y0 as f32, x1: b.x1 as f32, y1: b.y1 as f32 };
            (rect, Some(&item.stroke))
        });
        Some(ink.chain(page.images.iter().map(|image| (image.rect, None))))
    }

    /// A preview must not use a neighbouring page's geometry.
    pub fn item_bounds_for(&self, id: Id) -> Option<impl Iterator<Item = crate::model::Rect> + '_> {
        if self.pages.first()?.id != id { return None; }
        Some(self.item_bounds()?.map(|(rect, _)| rect))
    }

    pub fn picture_capture(&self) -> PictureCapture {
        PictureCapture { pages: Arc::downgrade(&self.pages), area: self.picture_area }
    }
}

impl PictureCapture {
    pub fn matches(&self, document: &ExportDocument) -> bool {
        self.pages.ptr_eq(&Arc::downgrade(&document.pages))
    }
}

impl fmt::Debug for ExportDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportDocument")
            .field("logical_pages", &self.pages.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
}

impl Bounds {
    fn union(self, other: Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }
}

#[derive(Debug)]
struct Page {
    id: Id,
    heading: Option<PrintHeading>,
    screen_heading_top: Option<f32>,
    look: Look,
    size: Size,
    hints: Vec<f32>,
    written_over: Vec<bool>,
    malformed_hints: usize,
    // Closed, disjoint, vertically sorted protected intervals (entire strokes and groups).
    protected: Vec<Bounds>,
    ink: Vec<Ink>,
    images: Vec<PlannedImage>,
}

/// Height of the pattern-free heading strip, in written page coordinates.
pub const HEADING_BAND_PT: f64 = 75.;

/// Reconstruct the display pin for an unopened page, from its original items.
/// Open-page exports use the live pin instead, which can survive subsequent edits.
pub(crate) fn pin_heading_top<'a>(start: crate::model::WritingStart, items: impl Iterator<Item = &'a Item>) -> Option<f32> {
    let x = start.edge() as f32 + if start.right() { -555. } else { 45. };
    let max = crate::editor::MAX_COORD;
    if x < -max || x + 510. > max { return None; }
    let mut remaining = MAX_TOTAL_SAMPLES;
    let mut conflicts = Vec::new();
    let near = |b: crate::model::Rect| b.y0 < 0. && b.x1 > x - 4. && b.x0 < x + 514.;
    for item in items.filter(|i| near(i.bounds)) {
        let b = match &item.body {
            Body::Image { rect, .. } => *rect,
            Body::Ink(s) => {
                remaining = remaining.checked_sub(s.samples.len())?;
                crate::model::ink_bounds(s)
            }
            Body::Unknown { .. } => item.bounds,
        };
        if near(b) { conflicts.push(b); }
    }
    conflicts.sort_unstable_by(|a, b| b.y1.total_cmp(&a.y1));
    let mut top = -(HEADING_BAND_PT as f32);
    for b in conflicts {
        if b.y1 <= top - 4. { break; }
        if b.y0 < top + 79. {
            top = b.y0 - 79.;
            if f64::from(top) + 79. > f64::from(b.y0) { top = top.next_down(); }
        }
    }
    (top >= -max).then_some(top)
}

/// A decoration, not a document item. It has no item, asset, or stacking
/// identity and never participates in selection, room, or keep hints.
#[derive(Debug)]
pub(crate) struct PrintHeading {
    pub rect: crate::model::Rect,
    title: String,
    title_look: crate::model::TitleLook,
    label: String,
    pub preview: Option<Arc<Picture>>,
}

impl PrintHeading {
    fn light(look: Look) -> bool {
        let [r, g, b] = look.paper.map(|v| {
            let x = f32::from(v) / 255.;
            if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05 > 0.4
    }

    fn row(text: &str, title: Option<&crate::model::TitleLook>, look: Look) -> Option<crate::page_edit::text::Editor> {
        let mut e = crate::page_edit::text::Editor::default();
        e.doc.right = look.start.right();
        if let Some(t) = title {
            e.next.size = t.size;
            e.next.face = t.font.as_str().into();
            e.next.color = t.ink(look.paper);
        } else {
            e.next.size = 10;
            e.next.color = if Self::light(look) { [106, 101, 96] } else { [184, 178, 171] };
        }
        e.paste_plain(text).then_some(e)
    }

    fn new(page: &Page, mut h: crate::model::PageHeading) -> Option<Self> {
        // Print always starts above *all* protected marks (also when the
        // screen strip is separate or pinned alongside an earlier mark).
        let first = page.protected.first().map_or(0., |b| b.y0.min(0.));
        let top = (first - HEADING_BAND_PT).floor() as f32;
        if f64::from(top) + 75. > first || top + 75. - top != 75. { return None; }
        h.top_pt = Some(top);
        let mut title = h.name.replace(char::is_control, " ");
        if h.clipped { title.push('…'); }
        let editor = Self::row(&title, Some(&h.title_look), page.look)?;
        let width = crate::page_edit::text::title_width(&editor)?.clamp(360., 510.);
        let rect = h.area(page.look.start, width)?;
        let label = h.date_label().unwrap_or_else(|| "Creation time unavailable".into());
        Some(Self { rect, title, title_look: h.title_look, label, preview: None })
    }

    pub(crate) fn picture(&self, look: Look) -> Option<Arc<Picture>> {
        if let Some(p) = &self.preview { return Some(p.clone()); }
        let title = crate::page_edit::text::title_line(&Self::row(&self.title, Some(&self.title_look), look)?,
            self.rect.w(), look.paper, None)?.1;
        let date = crate::page_edit::text::heading_line(&Self::row(&self.label, None, look)?,
            self.rect.w(), 400, look.paper, None)?.1;
        let w = title.width();
        let mut pixels = vec![look.paper; (84 - title.height()) * w];
        pixels.extend_from_slice(title.pixels());
        pixels.extend_from_slice(date.pixels());
        // The rule is 0.75 pt, centred at y = 42 pt on the 2 px/pt bitmap.
        let color: [u16; 3] = if Self::light(look) {
            [138, 133, 128]
        } else { [106, 101, 96] };
        let stripe = std::array::from_fn(|i| ((3 * color[i] + u16::from(look.paper[i])) / 4) as u8);
        pixels[83 * w..85 * w].fill(stripe);
        crate::page_edit::text::rgb_picture(w, pixels)
    }
}

/// The open-page plan shares its pixels. Stored collections keep only the reference
/// and resolve it against their pinned snapshot as the encoder reaches the page.
#[derive(Debug)]
pub(crate) struct PlannedImage {
    id: Id,
    z: i64,
    pub rect: crate::model::Rect,
    pub asset: Id,
    pub picture: Option<Arc<Picture>>,
}

#[derive(Debug)]
struct Ink {
    stroke: Stroke,
    bounds: Bounds,
}

fn budget(used: &mut usize, add: usize, cap: usize, limit: Limit) -> Result<(), ExportError> {
    *used = used
        .checked_add(add)
        .filter(|&n| n <= cap)
        .ok_or(ExportError::Limit(limit))?;
    Ok(())
}

impl ExportDocument {
    pub fn try_new(inputs: &[ExportPageInput<'_>]) -> Result<Self, ExportError> {
        DocumentBuilder::build(|doc| doc.extend(inputs, Some(&HashMap::new()))?.finish())
    }
}

/// One aggregate budget even when loading one page at a time. A failed addition consumes
/// the builder, so no caller can accidentally export a valid prefix of a failed read.
#[derive(Default)]
pub(crate) struct DocumentBuilder<'a> {
    pages: Vec<Page>,
    page_ids: BTreeSet<Id>,
    item_ids: BTreeSet<Id>,
    text: crate::page_edit::text::TextBudget<'a>,
    deferred_header_pixels: usize,
    style_bytes: usize,
    items: usize,
    samples: usize,
    hints: usize,
    keeps: usize,
}

impl DocumentBuilder<'_> {
    // Retry from page one, not just the item where the shared budget ran out.
    pub(crate) fn build<E>(mut pages: impl FnMut(DocumentBuilder<'_>) -> Result<ExportDocument, E>)
        -> Result<ExportDocument, E> {
        crate::page_edit::text::with_text_budget(|text| pages(DocumentBuilder { text, ..Default::default() }))
    }

    /// Both the open-page guide plan and a stored collection supply complete pages here.
    /// None defers pixel reads to the collection's pinned SQLite snapshot during encoding.
    pub(crate) fn push_page(
        self, page_id: Id, style: &PageStyle, items: &[Item], pictures: Option<&HashMap<Id, Arc<Picture>>>,
    ) -> Result<Self, ExportError> {
        self.extend(&[ExportPageInput { page_id, style, items }], pictures)
    }

    pub(crate) fn with_paper_heading(mut self, top_pt: Option<f32>) -> Result<Self, ExportError> {
        self.pages.last_mut().ok_or(ExportError::EmptyScope)?.screen_heading_top = top_pt;
        Ok(self)
    }

    pub(crate) fn with_heading(mut self, heading: Option<crate::model::PageHeading>, preview: bool) -> Result<Self, ExportError> {
        if let Some(h) = heading {
            let page = self.pages.last_mut().ok_or(ExportError::EmptyScope)?;
            page.screen_heading_top = h.top_pt;
            if !h.export || h.name.trim().is_empty() { return Ok(self); }
            let invalid = ExportError::InvalidPage { page_id: page.id };
            let mut head = PrintHeading::new(page, h).ok_or(invalid)?;
            // Keep the existing aggregate decoded text budget. Charge only
            // the largest deferred collection header: they never coexist.
            let pixels = (head.rect.w() * 2.).round() as usize * 150;
            let added = if preview { pixels } else { pixels.saturating_sub(self.deferred_header_pixels) };
            self.text.charge(added).ok_or(invalid)?;
            if preview { head.preview = Some(head.picture(page.look).ok_or(invalid)?); }
            else { self.deferred_header_pixels += added; }
            page.heading = Some(head);
        }
        Ok(self)
    }

    fn extend(
        mut self, inputs: &[ExportPageInput<'_>], pictures: Option<&HashMap<Id, Arc<Picture>>>,
    ) -> Result<Self, ExportError> {
        if inputs.len() > MAX_LOGICAL_PAGES - self.pages.len() {
            return Err(ExportError::Limit(Limit::LogicalPages));
        }
        // Preflight every borrowed style length before allocating the snapshot or parsing any
        // style. Count it per logical page, even when inputs share the same style reference.
        for input in inputs {
            let len = input.style.encoded_text().len();
            if len > MAX_STYLE_PER_PAGE {
                return Err(ExportError::Limit(Limit::StyleBytes));
            }
            budget(&mut self.style_bytes, len, MAX_STYLE_TOTAL, Limit::StyleBytes)?;
        }
        for input in inputs {
            let page_id = input.page_id;
            if page_id <= 0 {
                return Err(ExportError::InvalidPage { page_id });
            }
            if !self.page_ids.insert(page_id) {
                return Err(ExportError::DuplicatePage { page_id });
            }
            budget(&mut self.items, input.items.len(), MAX_ITEMS, Limit::Items)?;
            // Parse the bounded borrow. Only known values survive in the owned snapshot.
            let style_text = input.style.encoded_text();
            let (mut page_hints, mut page_keeps, mut malformed_hints) = (0, 0, 0);
            for part in style_text.split(';') {
                let Some((key, value)) = part.split_once('=') else {
                    malformed_hints += usize::from(part == "breaks");
                    continue;
                };
                match key {
                    "breaks" => {
                        for token in value.split(',') {
                            if token.parse::<f32>().is_ok_and(|y| y > 0.0 && y <= 1e6) {
                                budget(&mut page_hints, 1, MAX_HINTS_PER_PAGE, Limit::BreakHints)?;
                            } else {
                                malformed_hints += 1;
                            }
                        }
                    }
                    "keep" => {
                        for token in value.split([',', '+']) {
                            if token.parse::<Id>().is_ok_and(|id| id > 0) {
                                budget(&mut page_keeps, 1, MAX_KEEP_PER_PAGE, Limit::KeepMembers)?;
                            }
                        }
                    }
                    _ => {}
                }
            }
            budget(
                &mut self.hints,
                page_hints + malformed_hints,
                MAX_HINTS_TOTAL,
                Limit::BreakHints,
            )?;
            budget(&mut self.keeps, page_keeps, MAX_KEEP_TOTAL, Limit::KeepMembers)?;

            let mut ordered: Vec<_> = input.items.iter().collect();
            ordered.sort_unstable_by_key(|i| (!i.is_highlighter(), i.z, i.id));
            let mut ink = Vec::with_capacity(ordered.len());
            let mut images = Vec::new();
            let mut by_id = BTreeMap::new();
            for item in ordered {
                let item_id = item.id;
                let invalid = ExportError::InvalidItem { page_id, item_id };
                if item_id <= 0 {
                    return Err(invalid);
                }
                if !self.item_ids.insert(item_id) {
                    return Err(ExportError::DuplicateItem { page_id, item_id });
                }
                let stroke = match &item.body {
                    Body::Ink(s) => s,
                    Body::Image { asset, rect, more } => {
                        if !more.is_empty() || *asset <= 0 { return Err(invalid); }
                        let picture = pictures.map(|map| map.get(asset).cloned()
                            .ok_or(ExportError::UnsupportedImage { page_id, item_id })).transpose()?;
                        if rect.w() <= 0.0 || rect.h() <= 0.0 || !item.bounds.contains(rect)
                            || ![rect.x0, rect.x1, rect.y0, rect.y1].iter().all(|v| v.abs() <= MAX_COORD_PT)
                        { return Err(invalid); }
                        by_id.insert(item_id, Bounds { x0: rect.x0.into(), y0: rect.y0.into(), x1: rect.x1.into(), y1: rect.y1.into() });
                        images.push(PlannedImage { id: item.id, z: item.z, asset: *asset, rect: *rect, picture });
                        continue;
                    }
                    Body::Unknown { kind: crate::page_edit::text::KIND, asset: None, .. } => {
                        let (rect, picture) = self.text.projected_picture(item, None).flatten().ok_or(invalid)?;
                        by_id.insert(item_id, Bounds { x0: rect.x0.into(), y0: rect.y0.into(), x1: rect.x1.into(), y1: rect.y1.into() });
                        images.push(PlannedImage { id: item.id, z: item.z, asset: -item.id, rect, picture: Some(picture) });
                        continue;
                    }
                    Body::Unknown { .. } => {
                        return Err(ExportError::UnknownItem { page_id, item_id })
                    }
                };
                if stroke.samples.len() > MAX_SAMPLES_PER_STROKE {
                    return Err(ExportError::Limit(Limit::SamplesPerStroke));
                }
                budget(
                    &mut self.samples,
                    stroke.samples.len(),
                    MAX_TOTAL_SAMPLES,
                    Limit::TotalSamples,
                )?;
                let b = item.bounds;
                if b.is_empty()
                    || ![b.x0, b.y0, b.x1, b.y1].into_iter().all(f32::is_finite)
                    || !(MIN_WIDTH_PT..=MAX_WIDTH_PT).contains(&stroke.width_pt)
                {
                    return Err(invalid);
                }
                // The stored f32 index rectangle can round inward; never use it to cut ink.
                let mut bounds: Option<Bounds> = None;
                for s in &stroke.samples {
                    if !(s.x.abs() <= MAX_COORD_PT
                        && s.y.abs() <= MAX_COORD_PT
                        && (0.0..=1.0).contains(&s.p))
                    {
                        return Err(invalid);
                    }
                    let (x, y, r) = (
                        f64::from(s.x),
                        f64::from(s.y),
                        f64::from(radius(stroke, s.p)),
                    );
                    let dot = Bounds {
                        x0: x - r,
                        x1: x + r,
                        y0: y - r,
                        y1: y + r,
                    };
                    bounds = Some(bounds.map_or(dot, |b| b.union(dot)));
                }
                let bounds = bounds.ok_or(invalid)?;
                by_id.insert(item_id, bounds);
                ink.push(Ink {
                    stroke: stroke.clone(),
                    bounds,
                });
            }

            let mut spans: Vec<Bounds> = by_id.values().copied().collect();
            // Distinguish writing over a cut from a keep-together group
            // spanning an otherwise empty gap (the latter stays ignored).
            let hints = input.style.breaks();
            let mut written_over = vec![false; hints.len()];
            if !hints.is_empty() {
                let mut events = vec![0i32; hints.len() + 1];
                for b in &spans {
                    events[hints.partition_point(|&y| f64::from(y) < b.y0 - CLEARANCE_PT)] += 1;
                    events[hints.partition_point(|&y| f64::from(y) <= b.y1 + CLEARANCE_PT)] -= 1;
                }
                let mut count = 0;
                for (over, delta) in written_over.iter_mut().zip(events) {
                    count += delta;
                    *over = count > 0;
                }
            }
            for mut group in input.style.groups() {
                group.sort_unstable();
                group.dedup();
                let mut present = group.iter().filter_map(|id| by_id.get(id).copied());
                if let (Some(a), Some(b)) = (present.next(), present.next()) {
                    spans.push(present.fold(a.union(b), Bounds::union));
                }
            }
            for span in &mut spans {
                span.y0 -= CLEARANCE_PT;
                span.y1 += CLEARANCE_PT;
            }
            spans.sort_unstable_by(|a, b| a.y0.total_cmp(&b.y0));
            let mut protected: Vec<Bounds> = Vec::new();
            for span in spans {
                match protected.last_mut() {
                    Some(last) if span.y0 <= last.y1 => *last = last.union(span),
                    _ => protected.push(span),
                }
            }
            self.pages.push(Page {
                id: page_id,
                heading: None,
                screen_heading_top: None,
                look: *input.style.look(),
                size: input.style.size(),
                hints, written_over,
                malformed_hints,
                protected,
                ink,
                images,
            });
        }
        Ok(self)
    }

    pub(crate) fn finish(self) -> Result<ExportDocument, ExportError> {
        if self.pages.is_empty() {
            return Err(ExportError::EmptyScope);
        }
        // Cache complete bounds on the producer, before any A4 cuts. Never
        // scan ink, plan sheets or load pictures in the Save As event path.
        let picture_area = match self.pages.as_slice() {
            [page] if page.images.iter().all(|image| image.picture.is_some()) => {
                let (left, right) = page.look.start.sheet(points(page.size).0);
                let area = page.protected.iter().copied().reduce(Bounds::union).map(|b| PictureArea {
                    // The brush is at least 0.75 px even at one pixel per point.
                    left: left.min(b.x0 - 0.75), right: right.max(b.x1 + 0.75),
                    top: 0.0_f64.min(b.y0 - 0.75), bottom: 0.0_f64.max(b.y1 + 36.),
                });
                if let Some(head) = &page.heading {
                    let mut area = area.unwrap_or(PictureArea { left, right, top: 0., bottom: points(page.size).1 });
                    area.left = area.left.min(head.rect.x0.into());
                    area.right = area.right.max(head.rect.x1.into());
                    area.top = area.top.min(head.rect.y0.into());
                    Some(area)
                } else { area }
            }
            _ => None,
        };
        Ok(ExportDocument { pages: self.pages.into(), picture_area })
    }
}

/// On-screen right edge and index range into the document's physical sheets, in caller order.
#[derive(Clone, Debug, PartialEq)]
pub struct LogicalPage {
    pub page_id: Id,
    pub right_edge_pt: f64,
    pub sheet_range: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EndGuide {
    pub page_id: Id,
    pub sheet_number: usize, // 1-based within the exported document
    pub y_pt: f64,
}

/// One physical sheet. A source rectangle is mapped uniformly, positive down from its top left;
/// the PDF encoder flips Y at the final coordinate conversion, not at pagination time.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetLayout {
    pub page_id: Id,
    pub sheet_number: usize,
    pub width_pt: f64,
    pub height_pt: f64,
    pub start_y_pt: f64,
    pub end_y_pt: f64,
    pub source_left_pt: f64,
    pub source_right_pt: f64,
    pub source_top_pt: f64,
    pub scale: f64,
}

impl SheetLayout {
    /// Maps writing coordinates to physical sheet points, measured right/down from its top left.
    pub fn to_sheet_pt(&self, x: f64, y: f64) -> (f64, f64) {
        (
            (x - self.source_left_pt) * self.scale,
            (y - self.source_top_pt) * self.scale,
        )
    }
}

#[derive(Debug)]
struct Sheet {
    omitted: bool,
    layout: SheetLayout,
    cut: CutStop,
    // The paper edge may be blank, especially on a short RTL sheet. Keep
    // the leftmost actual mark for signed navigation without a tap-time scan.
    content_left: Option<f64>,
    page_index: usize,
    ink: Vec<usize>,
    images: Vec<usize>,
}

/// Can only be created by planning an immutable export snapshot. The encoder has read-only
/// access to the exact layout used for the right edge and numbered end guides.
#[derive(Debug)]
pub struct ExportPlan {
    picture_area: Option<PictureArea>,
    document: ExportDocument,
    mode: ExportMode,
    pages: Vec<LogicalPage>,
    sheets: Vec<Sheet>,
    guides: Vec<EndGuide>,
    warnings: Vec<ExportWarning>,
}

#[derive(Clone, Copy, Debug)]
pub struct PictureArea {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

/// Borrow a complete, validated page without duplicating stroke or RGB data.
/// Unlike a PDF collection, this view never permits deferred image reads.
pub struct PictureSheet<'a> {
    pub layout: &'a SheetLayout,
    pub paper: Look,
    pub paper_heading_top_pt: Option<f32>,
    pub images: Vec<crate::image_asset::PlacedImage>,
    pub strokes: Vec<&'a Stroke>,
}

impl ExportPlan {
    pub fn title_left_out(&self) -> bool { self.sheets.iter().any(|s| s.omitted) }
    pub(crate) fn omitted(&self, index: usize) -> bool { self.sheets[index].omitted }
    pub(crate) fn sheet_heading(&self, index: usize) -> Option<&PrintHeading> {
        let sheet = &self.sheets[index];
        if sheet.omitted || self.pages[sheet.page_index].sheet_range.start != index { return None; }
        self.document.pages[sheet.page_index].heading.as_ref()
    }
    pub(crate) fn sheet_paper_heading_top(&self, index: usize) -> Option<f32> {
        let page_index = self.sheets[index].page_index;
        let page = &self.document.pages[page_index];
        // Print may move the requested heading above all marks. If it is
        // hidden or omitted, use the screen pin without altering pagination.
        self.sheet_heading(self.pages[page_index].sheet_range.start).map(|h| h.rect.y0).or(page.screen_heading_top)
    }
    /// Even a navigation prefix owns the entire validated document, not just its sheet items.
    pub(crate) fn document(&self) -> &ExportDocument {
        &self.document
    }

    /// Only for an already admitted, single-page snapshot (never an Overview map).
    pub fn picture_area(&self) -> Option<PictureArea> {
        self.picture_area
    }

    pub fn picture_sheet(&self) -> Option<PictureSheet<'_>> {
        let [sheet] = self.sheets.as_slice() else { return None };
        let [page] = self.document.pages.as_ref() else { return None };
        if self.mode != ExportMode::Continuous || sheet.ink.len() != page.ink.len()
            || sheet.images.len() != page.images.len()
        {
            return None;
        }
        // Negative assets are derived text bitmaps, already charged to the
        // builder's text pixel budget. Keep the editor's two placement limits.
        const PAGE_TEXT_BOXES: usize = 256; // text::ChangeBox::plan
        let boxes = page.images.iter().filter(|image| image.asset < 0).count();
        if boxes > PAGE_TEXT_BOXES || page.images.len() - boxes > crate::image_asset::PAGE_IMAGES {
            return None;
        }
        let (layout, paper, ink) = self.sheet_parts(0);
        let mut images: Vec<_> = self.sheet_images(0).map(|p| Some(crate::image_asset::PlacedImage {
            id: p.id, asset: p.asset, z: p.z, rect: p.rect, picture: p.picture.clone()?,
        })).collect::<Option<_>>()?;
        // The PNG raster borrows an ordered list of pixel placements. Tag the
        // decorative layer with its page (never allocate an item or asset).
        if let Some(head) = self.sheet_heading(0) {
            images.insert(0, crate::image_asset::PlacedImage { id: page.id, z: i64::MIN,
                asset: 0, rect: head.rect, picture: head.picture(paper)? });
        }
        let paper_heading_top_pt = self.sheet_paper_heading_top(0).filter(|_| self.picture_area.is_some_and(|a| a.top < 0.));
        Some(PictureSheet { layout, paper, paper_heading_top_pt, images, strokes: ink.collect() })
    }

    /// Reuse the complete validated snapshot, without changing the displayed A4 guides.
    pub fn replan(&self, mode: ExportMode) -> Result<Self, ExportError> {
        plan(&self.document, mode)
    }

    pub fn mode(&self) -> ExportMode {
        self.mode
    }
    pub fn pages(&self) -> &[LogicalPage] {
        &self.pages
    }
    pub fn sheets(&self) -> impl ExactSizeIterator<Item = &SheetLayout> {
        self.sheets.iter().map(|s| &s.layout)
    }
    pub fn end_guides(&self) -> &[EndGuide] {
        &self.guides
    }
    pub fn warnings(&self) -> &[ExportWarning] {
        &self.warnings
    }

    pub(crate) fn content_left(&self, index: usize) -> Option<f64> {
        self.sheets[index].content_left
    }

    pub(crate) fn sheet_parts(
        &self,
        index: usize,
    ) -> (&SheetLayout, Look, impl Iterator<Item = &Stroke>) {
        let s = &self.sheets[index];
        let page = &self.document.pages[s.page_index];
        (
            &s.layout,
            page.look,
            s.ink.iter().map(|&i| &page.ink[i].stroke),
        )
    }

    pub(crate) fn sheet_images(&self, index: usize) -> impl ExactSizeIterator<Item = &PlannedImage> {
        let s = &self.sheets[index];
        let page = &self.document.pages[s.page_index];
        s.images.iter().map(|&i| &page.images[i])
    }

    fn push(&mut self, layout: SheetLayout, page_index: usize) -> Result<(), ExportError> {
        if self.sheets.len() == MAX_SHEETS {
            return Err(ExportError::Limit(Limit::Sheets));
        }
        if self.mode == ExportMode::A4 {
            self.guides.push(EndGuide {
                page_id: layout.page_id,
                sheet_number: layout.sheet_number,
                y_pt: layout.end_y_pt,
            });
        }
        if layout.scale < 1.0 {
            self.warnings.push(ExportWarning::ScaledSheet {
                page_id: layout.page_id,
                sheet_number: layout.sheet_number,
                scale: layout.scale,
            });
        }
        self.sheets.push(Sheet {
            omitted: false,
            cut: CutStop::default(),
            layout,
            content_left: None,
            page_index,
            ink: Vec::new(),
            images: Vec::new(),
        });
        Ok(())
    }
}

/// Plan single/section/notebook export identically: physical sheets never mix logical pages.
pub fn plan(document: &ExportDocument, mode: ExportMode) -> Result<ExportPlan, ExportError> {
    plan_checked(document, mode, false).map(|(plan, _)| plan)
}

/// The guide worker alone may keep the first MAX_SHEETS for navigation. Never
/// pass a truncated result to the encoder or present it as a complete guide.
pub(crate) fn plan_checked(document: &ExportDocument, mode: ExportMode, allow_prefix: bool)
    -> Result<(ExportPlan, bool), ExportError> {
    let mut truncated = false;
    let empty = || ExportPlan {
        picture_area: None,
        document: document.clone(),
        mode,
        pages: Vec::new(),
        sheets: Vec::new(),
        guides: Vec::new(),
        warnings: Vec::new(),
    };
    let mut out = empty();
    let (a4_w, a4_h) = points(Size::A4);
    for (page_index, page) in document.pages.iter().enumerate() {
        let (nominal_w, nominal_h) = match mode {
            ExportMode::A4 => (a4_w, a4_h),
            ExportMode::Continuous => points(page.size),
        };
        let (sheet_left, sheet_right) = page.look.start.sheet(nominal_w);
        let first = out.sheets.len();
        let span_top = page.protected.first().map_or(0.0, |b| 0.0f64.min(b.y0));
        let end_of_ink = page.protected.last().map_or(span_top, |b| b.y1);
        let mut top = page.heading.as_ref().map_or(span_top, |h| f64::from(h.rect.y0));
        match mode {
            ExportMode::A4 => {
                let hints = safe_hints(page, &mut out.warnings);
                // A manual first break must still end the first sheet, not
                // become a sliver after a new automatic break. Also protect
                // effective breaks above overwritten marks later on the page.
                let mut omitted = false;
                if page.heading.is_some() && !hints.is_empty() {
                    let mut old = empty();
                    let mut headed = empty();
                    let run = |plan: &mut ExportPlan, y| paginate(plan, page, page_index, a4_w, a4_h, y, &hints);
                    let old_ok = run(&mut old, span_top).is_ok();
                    let headed_ok = run(&mut headed, top).is_ok();
                    let manual = |s: &Sheet| s.cut.stored.map(|y| (y, s.cut.end));
                    if (old_ok && !headed_ok) || (old.sheets.first().and_then(manual).is_some()
                        && old.sheets.first().and_then(manual) != headed.sheets.first().and_then(manual))
                        || old.sheets.iter().filter_map(manual).ne(headed.sheets.iter().filter_map(manual)) {
                        omitted = true;
                        top = span_top;
                    }
                }
                match paginate(&mut out, page, page_index, a4_w, a4_h, top, &hints) {
                    Err(ExportError::Limit(Limit::Sheets)) if allow_prefix && document.pages.len() == 1 => truncated = true,
                    result => result?,
                }
                out.sheets[first].omitted = omitted;
                let planned_end = out.sheets.last().unwrap().layout.end_y_pt;
                for &(_, y_pt) in hints.iter().filter(|&&(_, y)| y > planned_end) {
                    out.warnings.push(ExportWarning::IgnoredBreak {
                        page_id: page.id,
                        y_pt,
                        reason: BreakRejection::OutsideWriting,
                    });
                }
            }
            ExportMode::Continuous => {
                let (sheet_left, sheet_right) = page.heading.as_ref().map_or((sheet_left, sheet_right), |h|
                    (sheet_left.min(h.rect.x0.into()), sheet_right.max(h.rect.x1.into())));
                let left = page.protected.iter().fold(sheet_left, |x, b| x.min(b.x0));
                let right = page.protected.iter().fold(sheet_right, |x, b| x.max(b.x1));
                // Protected spans include images and the full stroke radii. Keep a blank
                // page at its paper size; otherwise leave half an inch below the last mark.
                let bottom = if page.protected.is_empty() { nominal_h } else { end_of_ink + 36.0 };
                let (w, h) = (right - left, bottom - top);
                let scale = 1.0f64.min(MAX_PDF_SIDE_PT / w.max(h));
                let media_side = |dimension: f64, other: f64| {
                    if dimension >= other && scale < 1.0 {
                        MAX_PDF_SIDE_PT
                    } else {
                        (dimension * scale).clamp(MIN_PDF_SIDE_PT, MAX_PDF_SIDE_PT)
                    }
                };
                let layout = SheetLayout {
                    page_id: page.id,
                    sheet_number: first + 1,
                    width_pt: media_side(w, h),
                    height_pt: media_side(h, w),
                    start_y_pt: top,
                    end_y_pt: bottom,
                    source_left_pt: left,
                    source_right_pt: right,
                    source_top_pt: top,
                    scale,
                };
                out.push(layout, page_index)?;
            }
        }
        let past = out.sheets.len();
        let sheets = &mut out.sheets[first..past];
        for (i, image) in page.images.iter().enumerate() {
            let b = image.rect;
            let idx = sheets.partition_point(|s| s.layout.end_y_pt <= f64::from(b.y0));
            if truncated && idx == sheets.len() { continue; }
            let s = sheets.get_mut(idx).ok_or(ExportError::InvalidPage { page_id: page.id })?;
            if f64::from(b.y1) > s.layout.end_y_pt { return Err(ExportError::InvalidPage { page_id: page.id }); }
            let left = f64::from(b.x0);
            s.content_left = Some(s.content_left.map_or(left, |x| x.min(left)));
            s.images.push(i);
        }
        for (i, ink) in page.ink.iter().enumerate() {
            let b = ink.bounds;
            let idx = sheets.partition_point(|s| s.layout.end_y_pt <= b.y0);
            if truncated && idx == sheets.len() { continue; }
            let s = sheets
                .get_mut(idx)
                .ok_or(ExportError::InvalidPage { page_id: page.id })?;
            let l = &s.layout;
            if b.y0 < l.source_top_pt
                || b.y1 > l.end_y_pt
                || b.x0 < l.source_left_pt
                || b.x1 > l.source_right_pt
            {
                return Err(ExportError::InvalidPage { page_id: page.id });
            }
            s.content_left = Some(s.content_left.map_or(b.x0, |x| x.min(b.x0)));
            s.ink.push(i);
        }
        out.pages.push(LogicalPage {
            page_id: page.id,
            right_edge_pt: sheet_right,
            sheet_range: first..past,
        });
    }
    // A navigation prefix is never itself an export source.
    if !truncated { out.picture_area = document.picture_area; }
    Ok((out, truncated))
}

fn points(size: Size) -> (f64, f64) {
    let (w, h) = size.points();
    // Write the exact conventional A4 decimals, not the f32 binary error in Size::points.
    if matches!(size, Size::A4) {
        (595.28, 841.89)
    } else {
        (f64::from(w), f64::from(h))
    }
}

const THREE_CM: f64 = 3. * 72. / 2.54;

// Closed protected intervals include the planner's clearance. When saving
// the closest gap, round *outwards* on the storage lattice, not to nearest.
fn before(y: f64) -> f32 {
    let v = y as f32;
    if f64::from(v) < y { v } else { v.next_down() }
}
fn after(y: f64) -> f32 {
    let v = y as f32;
    if f64::from(v) > y { v } else { v.next_up() }
}

/// The ordinary scale and limit before considering the chosen hint.
/// A special oversized block can print at a different scale.
#[derive(Clone, Copy, Debug, Default)]
pub struct CutStop {
    pub top: f64,
    pub scale: f64,
    pub automatic: f64,
    pub ceiling: f64,
    pub stored: Option<f32>,
    end: f64,
}

/// Immutable drag geometry. No ink, images or database handles on the UI thread.
#[derive(Debug)]
pub struct CutMap {
    page: Id,
    hints: Vec<f32>,
    blocked: Vec<(f64, f64)>,
    pub stops: Vec<CutStop>,
}

impl ExportPlan {
    pub(crate) fn cut_map(&self, range: Range<usize>) -> CutMap {
        let sheets = &self.sheets[range];
        let page = &self.document.pages[sheets[0].page_index];
        CutMap { page: page.id, hints: page.hints.clone(),
            blocked: page.protected.iter().map(|b| (b.y0, b.y1)).collect(),
            stops: sheets.iter().map(|s| s.cut).collect() }
    }
}

impl CutMap {
    pub fn has_cuts(&self) -> bool { !self.hints.is_empty() }

    /// Nearest representable free place. Walk only when a clear gap is
    /// smaller than the f32 lattice. Negative breaks have no legacy encoding.
    pub fn nearest(&self, index: usize, y: f64) -> Option<f32> {
        let stop = self.stops.get(index)?;
        let lo = after((stop.top + THREE_CM / stop.scale).next_down()).max(f32::MIN_POSITIVE);
        // An ignored hint (e.g. no gap above writing) cannot pin the handle
        // inside that very writing. Only the next effective cut limits a move.
        let mut hi = before(stop.ceiling).min(1e6);
        if let Some(next) = self.stops.get(index + 1).filter(|s| s.stored.is_some()) {
            hi = hi.min(before((next.end - THREE_CM / stop.scale).next_up()));
        }
        if !y.is_finite() || lo > hi { return None; }
        let want = (y as f32).clamp(lo, hi);
        let i = self.blocked.partition_point(|&(_, end)| end < f64::from(want));
        let mut a = want;
        for &(start,end) in self.blocked.iter().take(i + 1).rev() {
            if !(start..=end).contains(&f64::from(a)) || a < lo { break; }
            a = before(start);
        }
        let mut b = want;
        for &(start, end) in &self.blocked[i..] {
            if f64::from(b) < start || b > hi { break; }
            b = after(end);
        }
        [a,b].into_iter().filter(|v| (lo..=hi).contains(v))
            .min_by(|a,b| (want-a).abs().total_cmp(&(want-b).abs()))
    }

    pub fn change(&self, index: usize, value: Option<f32>) -> Option<crate::page_edit::PageEdit> {
        let old = self.stops.get(index)?.stored;
        if old == value || value.is_some_and(|v| self.nearest(index, f64::from(v)) != Some(v)) { return None; }
        let mut next = self.hints.clone();
        if let Some(y) = old { next.retain(|v| *v != y); }
        if let Some(y) = value { next.push(y); }
        next.sort_by(f32::total_cmp);
        Some(self.edit(next))
    }

    pub fn clear(&self) -> Option<crate::page_edit::PageEdit> {
        self.has_cuts().then(|| self.edit(vec![]))
    }

    fn edit(&self, next: Vec<f32>) -> crate::page_edit::PageEdit {
        crate::page_edit::PageEdit::PageCuts(CutChange { page: self.page, old: self.hints.clone(), next })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CutChange {
    pub(crate) page: Id,
    pub(crate) old: Vec<f32>,
    pub(crate) next: Vec<f32>,
}

fn safe_hints(page: &Page, warnings: &mut Vec<ExportWarning>) -> Vec<(f32, f64)> {
    if page.malformed_hints > 0 {
        warnings.push(ExportWarning::MalformedBreakHints {
            page_id: page.id,
            count: page.malformed_hints,
        });
    }
    let mut safe = Vec::new();
    for (&stored, &over) in page.hints.iter().zip(&page.written_over) {
        let y = f64::from(stored);
        let next = page.protected.partition_point(|b| b.y1 < y);
        if page.protected.get(next).is_some_and(|b| b.y0 <= y) {
            if over {
                // The effective position is not saved. A later erase restores
                // the chosen position without consuming another Undo slot.
                safe.push((stored, page.protected[next].y0));
                continue;
            }
            warnings.push(ExportWarning::IgnoredBreak {
                page_id: page.id,
                y_pt: y,
                reason: BreakRejection::InkOrKeepGroup,
            });
        } else {
            safe.push((stored, y));
        }
    }
    safe
}

// Keep the nominal sheet and as many whole blocks as possible. A block that
// cannot fit even at the scale floor must not shrink the rest of the writing.
fn a4_frame(page: &Page, w: f64, h: f64) -> (f64, f64) {
    let sheet = page.look.start.sheet(w);
    let width = w / MIN_PAGE_SCALE;
    let height = h / MIN_PAGE_SCALE;
    let eligible = page.protected.iter().filter(|b| {
        b.y1 - b.y0 <= height && sheet.1.max(b.x1) - sheet.0.min(b.x0) <= width
    });
    let include = |(left, right): (f64, f64), b: &Bounds| (left.min(b.x0), right.max(b.x1));
    let all = eligible.clone().fold(sheet, include);
    if all.1 - all.0 <= width { return all; }

    // Each block permits a closed interval of frame-left positions. Sweep
    // starts before ends at a tie, preferring the writing-start edge among
    // equally good positions (leftmost frame for RTL, rightmost for LTR).
    let mut events = Vec::new();
    for b in eligible.clone() {
        events.push((sheet.1.max(b.x1) - width, false));
        events.push((sheet.0.min(b.x0), true));
    }
    events.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let (mut count, mut best, mut left) = (0, 0, sheet.0);
    for (x, end) in events {
        if !end { count += 1; }
        if count > best || (count == best && !page.look.start.right()) {
            best = count;
            left = x;
        }
        if end { count -= 1; }
    }
    // Trim unused width instead of forcing the winning frame down to 40%.
    eligible.filter(|b| b.x0 >= left && b.x1 - width <= left).fold(sheet, include)
}

fn paginate(
    out: &mut ExportPlan,
    page: &Page,
    page_index: usize,
    w: f64,
    h: f64,
    mut top: f64,
    hints: &[(f32, f64)],
) -> Result<(), ExportError> {
    // A non-item first block keeps even an oversized first ink group from
    // consuming the title or changing its source origin. Its x-span is always
    // inside nominal A4, so it cannot change the common page scale.
    let mut headed = Vec::new();
    let blocks = if let Some(h) = page.heading.as_ref().filter(|h| f64::from(h.rect.y0) == top) {
        headed.push(Bounds { x0: h.rect.x0.into(), y0: top, x1: h.rect.x1.into(), y1: h.rect.y1.into() });
        headed.extend_from_slice(&page.protected);
        &headed
    } else { &page.protected };
    let mut i = 0;
    let mut hint_index = 0;
    let (sheet_left, sheet_right) = page.look.start.sheet(w);
    let (page_left, page_right) = a4_frame(page, w, h);
    // Keep an exact 1 for an unexpanded sheet even at a nonzero origin.
    let page_scale = if (page_left, page_right) == (sheet_left, sheet_right) {
        1.0
    } else {
        (w / (page_right - page_left)).clamp(MIN_PAGE_SCALE, 1.0)
    };
    let height = h / page_scale;
    let oversized = |b: Bounds| b.y1 - b.y0 > height || b.x0 < page_left || b.x1 > page_right;
    loop {
        let nominal = top + height;
        let mut bottom = nominal;
        // If the last possible cut is occupied, retreat to the end of the last clear gap.
        // Isolate only blocks that still cannot fit at the common page scale.
        // Only local blocks up to the nominal boundary may affect this decision.
        let mut special = None;
        for (j, b) in blocks
            .iter()
            .enumerate()
            .skip(i)
            .take_while(|(_, b)| b.y0 < nominal)
        {
            if oversized(*b) {
                if j == i {
                    special = Some(*b);
                }
                bottom = b.y0;
                break;
            }
            if b.y1 > nominal {
                bottom = b.y0;
                break;
            }
        }
        let mut cut = CutStop { top, scale: page_scale, automatic: special.map_or(bottom, |b| b.y1),
            ceiling: bottom, stored: None, end: bottom };
        while hints.get(hint_index).is_some_and(|&(stored,y)| y <= top
            || (f64::from(stored) != y && (y - top) * page_scale < THREE_CM)) {
            hint_index += 1;
        }
        let (mut left, mut right, mut source_top, mut scale) = (page_left, page_right, top, page_scale);
        // An existing safe hint in the current interval also governs a final sheet with no
        // subsequent writing yet; appending non-intersecting ink must not activate it retroactively.
        if let Some((stored, y)) = hints.get(hint_index).copied().filter(|&(_,y)| y <= bottom) {
            cut.stored = Some(stored);
            bottom = y;
            hint_index += 1;
        } else if let Some(b) = special {
            left = sheet_left.min(b.x0);
            right = sheet_right.max(b.x1);
            bottom = b.y1;
            scale = 1.0_f64.min(w / (right - left)).min(h / (bottom - b.y0));
            source_top = (bottom - h / scale).clamp(top, b.y0);
        }
        if bottom <= top {
            return Err(ExportError::InvalidPage { page_id: page.id });
        }
        let layout = SheetLayout {
            page_id: page.id,
            sheet_number: out.sheets.len() + 1,
            width_pt: w,
            height_pt: h,
            start_y_pt: top,
            end_y_pt: bottom,
            source_left_pt: left,
            source_right_pt: right,
            source_top_pt: source_top,
            scale,
        };
        out.push(layout, page_index)?;
        cut.end = bottom;
        out.sheets.last_mut().unwrap().cut = cut;
        while blocks.get(i).is_some_and(|b| b.y1 <= bottom) {
            i += 1;
        }
        if i == blocks.len() {
            return Ok(());
        }
        top = bottom;
    }
}

#[cfg(test)]
mod png_limits {
    use super::*;
    use crate::model::Rect;
    use crate::page_edit::{text, PageEdit};

    fn text_box() -> Item {
        let mut editor = text::Editor::default();
        assert!(editor.paste_plain("X"));
        let mut page = crate::page::Page::new(1);
        let bounds = Rect::new((-48., -20.), (0., 20.));
        PageEdit::Text(text::ChangeBox { before: None, doc: editor.doc, bounds })
            .plan(&mut page, &[], || 100).unwrap();
        page.items[&100].as_ref().clone()
    }

    fn with_pictures(count: Id, text: Option<Item>) -> ExportPlan {
        let mut dib = [0u8; 44];
        dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
        let pixel = Arc::new(crate::image_asset::parse_dib(&dib).unwrap());
        let pictures = HashMap::from([(9, pixel)]);
        // Multiple placements of one asset still count separately. Input is
        // deliberately out of order; the text lies between pictures 32 and 33.
        let mut items: Vec<_> = (1..=count).rev().map(|id| {
            let x = id as f32;
            Item::image(id, 2 * id, 9, Rect::new((x, 4.), (x + 4., 8.)))
        }).collect();
        if let Some(item) = text { items.push(Item { z: 65, ..item }); }
        let doc = DocumentBuilder::default().push_page(1, &PageStyle::default(), &items, Some(&pictures))
            .unwrap().finish().unwrap();
        plan(&doc, ExportMode::A4).unwrap().replan(ExportMode::Continuous).unwrap()
    }

    #[test]
    fn mixed_64_pictures_and_text_retain_signed_positions_and_stacking() {
        let item = text_box();
        let output = with_pictures(64, Some(item.clone()));
        let sheet = output.picture_sheet().expect("64 pictures plus a text box");
        assert_eq!(sheet.images.len(), 65);
        let middle = &sheet.images[32];
        assert_eq!((middle.id, middle.asset, middle.z, middle.rect), (100, -100, 65, item.bounds));
        assert!(output.picture_area().unwrap().left <= -48. && output.picture_area().unwrap().top <= -20.);
        for (i, p) in sheet.images.iter().filter(|p| p.asset > 0).enumerate() {
            let id = i as Id + 1;
            assert_eq!((p.id, p.asset, p.z), (id, 9, 2 * id));
            assert_eq!(p.rect, Rect::new((id as f32, 4.), (id as f32 + 4., 8.)));
        }
    }

    #[test]
    fn still_refuses_65_real_picture_placements() {
        assert!(with_pictures(65, None).picture_sheet().is_none());
    }

    #[test]
    fn text_count_and_cached_pixel_budget_are_independent_limits() {
        let style = PageStyle::default();
        let template = text_box();
        let mut items: Vec<_> = (1..=257).map(|id| Item { id, z: id, ..template.clone() }).collect();
        let build = |items: &[Item]| ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items }]);
        let too_many = plan(&build(&items).unwrap(), ExportMode::Continuous).unwrap();
        assert!(too_many.picture_sheet().is_none());
        // Identical boxes share cached RGB but must each spend 500 x 500 pixels.
        for item in &mut items { item.bounds = Rect::new((0., 0.), (250., 250.)); }
        assert!(build(&items[..128]).is_ok());
        assert_eq!(build(&items[..129]).unwrap_err(), ExportError::InvalidItem { page_id: 1, item_id: 129 });
    }
}

#[cfg(test)]
#[test]
fn b33_png_single_complete_sheet_only_including_signed_pictures() {
    use crate::model::Rect;
    let style = PageStyle::decode("dir=rtl;edge=300;size=120x180");
    let items = [Item::image(17, 7, 9, Rect::new((-330., -40.), (450., 123.)))];
    let build = |pictures| DocumentBuilder::default().push_page(11, &style, &items, pictures).unwrap().finish().unwrap();
    let deferred = plan(&build(None), ExportMode::Continuous).unwrap();
    assert!(deferred.picture_sheet().is_none() && deferred.picture_area().is_none());
    let mut tga = [0u8; 22];
    tga[2] = 10;
    tga[12] = 1;
    tga[14] = 1;
    tga[16] = 24;
    tga[17] = 0x20;
    tga[18..].copy_from_slice(&[0, 3, 5, 7]);
    let pixels = Arc::new(Picture::decode(&tga, 1).unwrap());
    let pictures = HashMap::from([(9, pixels.clone())]);
    let doc = build(Some(&pictures));
    assert!(doc.item_bounds().unwrap().eq([(items[0].bounds, None)]));
    let a4 = plan(&doc, ExportMode::A4).unwrap();
    assert!(a4.picture_sheet().is_none());
    let sheet = a4.sheets().next().unwrap();
    assert_eq!((sheet.source_left_pt, sheet.source_right_pt), (-330., 450.));
    assert_eq!(sheet.scale, 595.28 / 780.);
    let area = a4.picture_area().unwrap();
    assert!(area.left <= -330. && area.top <= -40. && area.right >= 450. && area.bottom >= 159.);
    let long = a4.replan(ExportMode::Continuous).unwrap();
    let sheet = long.picture_sheet().unwrap();
    assert_eq!(sheet.images.len(), 1);
    let image = &sheet.images[0];
    assert_eq!((image.id, image.z, image.asset), (17, 7, 9));
    assert!(Arc::ptr_eq(&pixels, &image.picture));
    let multi = ExportDocument::try_new(&[
        ExportPageInput { page_id: 1, style: &style, items: &[] },
        ExportPageInput { page_id: 2, style: &style, items: &[] },
    ]).unwrap();
    assert!(multi.item_bounds().is_none());
    let many = plan(&multi, ExportMode::Continuous).unwrap();
    assert!(many.picture_sheet().is_none() && many.picture_area().is_none());
}

#[cfg(test)]
#[test]
fn b33_png_overview_prefix_has_no_preflight_area() {
    let style = PageStyle::default();
    let items = [Item::ink(10, 4, Stroke {
        samples: vec![crate::ink::Sample { x: 7., y: 920_000., p: 0.5 }],
        width_pt: 2., color: [0; 3], highlighter: false,
    })];
    let document = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items: &items }]).unwrap();
    let (overview, prefix) = plan_checked(&document, ExportMode::A4, true).unwrap();
    assert!(prefix && overview.picture_area().is_none() && overview.picture_sheet().is_none());
    let captured = document.picture_capture();
    assert!(captured.area.unwrap().bottom >= 920_000.);
    assert!(captured.matches(&overview.document().clone()));
    let replacement = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items: &items }]).unwrap();
    assert!(!captured.matches(&replacement));
}

#[cfg(test)]
#[test]
fn a4_outliers_do_not_move_or_shrink_ordinary_rows() {
    use crate::ink::Sample;
    let stroke = |id, x0, x1, y0, y1| Item::ink(id, id, Stroke {
        samples: vec![Sample { x: x0, y: y0, p: 0.5 }, Sample { x: x1, y: y1, p: 0.5 }],
        width_pt: 2., color: [0; 3], highlighter: false,
    });
    let mark = |id, x, y| stroke(id, x, x, y, y);
    let check = |text, items: &[Item], expected| {
        let style = PageStyle::decode(text);
        let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items }]).unwrap();
        let out = plan(&doc, ExportMode::A4).unwrap();
        assert_eq!(out.sheets.len(), expected);
        let mut indices: Vec<_> = out.sheets.iter().flat_map(|s| s.ink.iter().copied()).collect();
        indices.sort_unstable();
        assert_eq!(indices, (0..items.len()).collect::<Vec<_>>());
        out
    };
    let ltr = "dir=ltr;edge=900";
    for (style, mut items) in [
        (ltr, vec![mark(41, 90., 10.)]),
        ("dir=rtl", vec![mark(41, 90., 10.)]),
        (ltr, vec![stroke(41, 90., 90., 1400., 3600.)]),
        (ltr, vec![mark(41, 90., 10.), mark(42, 2500., 1400.)]),
    ] {
        let count = items.len() + 2;
        let (x0, x1) = if style == ltr { (910., 1630.) } else { (2510., 3000.) };
        items.extend((1..=40).map(|i| {
            let y = i as f32 * 33.12;
            stroke(i, x0, x1, y, y)
        }));
        let out = check(style, &items, count);
        let rows: Vec<_> = out.sheets.iter().filter(|s| s.ink.len() > 1).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.iter().map(|s| s.ink.len()).sum::<usize>(), 40);
        for row in rows {
            if style == ltr {
                assert_eq!(row.layout.source_left_pt, 900.);
                assert!((0.8..0.82).contains(&row.layout.scale));
            } else {
                assert_eq!(row.layout.source_right_pt, 3072.);
                assert_eq!(row.layout.scale, 1.);
            }
        }
    }
    // Equal coverage: keep the writing start at the corresponding sheet edge.
    let marks = [mark(1, 90., 10.), mark(2, 1200., 50.), mark(3, 1630., 100.)];
    let left = check(ltr, &marks, 2);
    let right = check("dir=rtl;edge=1500", &marks, 2);
    assert_eq!(left.sheets[1].ink, [1, 2]);
    assert_eq!(right.sheets[0].ink, [0, 1]);
}

#[cfg(test)]
#[test]
fn page_cuts_build38_no_hints_pdf() {
    use crate::ink::Sample;
    // Build 38 (5290936e) deterministic PDF bytes. Each pair is A4, Long.
    let mut baseline = [9664736262376874467u64, 15094259785358554635,
        11966546851171125472, 5626284486416992571, 14477717319427465211,
        3346392535363863064, 14360648241366833287, 815179629096898405].into_iter();
    for (name, style, x, ys) in [
        ("ordinary", "lines=ruled", 100., vec![90., 240.]),
        ("long", "lines=grid", 140., vec![120., 835., 1700., 3300.]),
        ("rtl", "dir=rtl;lines=columns", 520., vec![20., 900.]),
        ("infinite", "canvas=infinite", -230., vec![-120., 590., 1600.]),
    ] {
        let style = PageStyle::decode(style);
        assert_eq!(style.look().start.infinite(), name == "infinite");
        assert_eq!(style.look().start.right(), name == "rtl");
        let items: Vec<_> = ys.into_iter().enumerate().map(|(i, y)| Item::ink(i as Id + 1, i as Id + 1,
            Stroke { color: [55,110,220], width_pt: 3., highlighter: i == 1,
                samples: vec![Sample { x, y, p: 0.6 }, Sample { x: x + 24., y: y + 22., p: 0.8 }] })).collect();
        let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 7, style: &style, items: &items }]).unwrap();
        for mode in [ExportMode::A4, ExportMode::Continuous] {
            let pdf = crate::export_pdf::encode_pdf(&plan(&doc, mode).unwrap()).unwrap();
            let fingerprint = pdf.iter().fold(0xcbf29ce484222325u64, |v,b| (v ^ u64::from(*b)).wrapping_mul(0x100000001b3));
            assert_eq!(fingerprint, baseline.next().unwrap(), "{name} {mode:?}");
        }
    }
}

#[cfg(test)]
#[test]
fn page_cuts_gaps_limits_covered_places_and_collection() {
    use crate::ink::Sample;
    use crate::demo_view::PageGuides;
    let mark = |id, a, b| Item::ink(id, id, Stroke { color: [15,25,55], width_pt: 4., highlighter: false,
        samples: vec![Sample { x: 25., y: a, p: 0.9 }, Sample { x: 180., y: b, p: 0.8 }] });
    let items = [mark(1, 200., 260.), mark(2, 920., 930.), mark(3, 1500., 1550.)];
    let a = PageStyle::decode("breaks=230,500,1100;future=keep");
    let b = PageStyle::decode("dir=rtl;breaks=280,560");
    let doc = ExportDocument::try_new(&[
        ExportPageInput { page_id: 7, style: &a, items: &items },
        ExportPageInput { page_id: 8, style: &b, items: &[mark(4, 920., 930.)] }]).unwrap();
    let plan = plan(&doc, ExportMode::A4).unwrap();
    let first = PageGuides::from_plan(&plan, 7).unwrap();
    let second = PageGuides::from_plan(&plan, 8).unwrap();
    assert!((196.0..200.0).contains(&first.sheets()[0].end_y_pt));
    assert_eq!(first.sheets()[1].end_y_pt, 500.);
    assert_eq!(first.sheets()[2].end_y_pt, 1100.);
    assert_eq!(second.sheets()[0].end_y_pt, 280.);
    assert_eq!(second.sheets()[1].end_y_pt, 560.);
    let map = first.cuts();
    assert_eq!(map.stops[0].stored, Some(230.));
    assert!(map.nearest(0, -900.).unwrap() >= THREE_CM as f32);
    assert!(map.nearest(0, 960.).unwrap() < 500.);
    assert!(map.nearest(0, 211.).unwrap() < 200.);
    assert!(map.nearest(0, 251.).unwrap() > 260.);
    assert!(map.change(0, Some(215.)).is_none());
    assert!(map.change(0, Some(20.)).is_none());
    assert!(map.change(0, Some(999.)).is_none());
    assert!(map.change(0, Some(333.)).is_some());
    assert_eq!(plan.replan(ExportMode::Continuous).unwrap().sheets().len(), 2);
    assert_eq!(a, PageStyle::decode("breaks=230,500,1100;future=keep"));
    let covered = [mark(1, 42., 280.), mark(2, 900., 915.)];
    let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 7, style: &PageStyle::decode("breaks=230"), items: &covered }]).unwrap();
    let auto = self::plan(&doc, ExportMode::A4).unwrap();
    assert_eq!(auto.sheets().next().unwrap().end_y_pt, 841.89);
    let map = auto.cut_map(0..2);
    assert!(map.nearest(0, 99.).unwrap() > 280.);
    assert!(map.nearest(0, 9999.).unwrap() < 841.89);
    assert!(map.clear().is_some());
}

#[cfg(test)]
#[test]
fn page_cuts_scaled_minimum_and_overwriting_then_erasing() {
    use crate::ink::Sample;
    let mark = |id, x, y| Item::ink(id, id, Stroke { color: [15,25,55], width_pt: 4., highlighter: false,
        samples: vec![Sample { x, y, p: 0.9 }] });
    let style = PageStyle::decode("breaks=310");
    let items = [mark(1,930.,1800.), mark(2,55.,310.)];
    let doc = |n| ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items: &items[..n] }]).unwrap();
    let clean = plan(&doc(1), ExportMode::A4).unwrap();
    let map = clean.cut_map(0..clean.sheets.len());
    let scale = map.stops[0].scale;
    assert!(scale < 0.7);
    let minimum = map.nearest(0,0.).unwrap();
    assert!(f64::from(minimum) * scale >= THREE_CM);
    assert!(f64::from(minimum.next_down()) * scale < THREE_CM);
    assert!(f64::from(map.nearest(0,9999.).unwrap()) * scale <= 841.89);
    assert_eq!(clean.sheets[0].layout.end_y_pt,310.);
    let covered = plan(&doc(2), ExportMode::A4).unwrap();
    assert!((306.0..310.0).contains(&covered.sheets[0].layout.end_y_pt));
    assert_eq!(covered.sheets[0].cut.stored, Some(310.));
    assert_eq!(style.breaks(),[310.]);
    assert_eq!(plan(&doc(1),ExportMode::A4).unwrap().sheets[0].layout.end_y_pt,310.);
}

#[cfg(test)]
mod heading395 {
    use super::*;
    use crate::demo_view::PageGuides;
    use crate::export_pdf::encode_pdf;
    use crate::model::PageHeading;
    use crate::ink::Sample;

    fn mark(id: Id, y: f32) -> Item {
        Item::ink(id, id, Stroke { color: [56, 125, 210], width_pt: 2., highlighter: false,
            samples: vec![Sample { x: 100., y, p: 0.8 }, Sample { x: 104., y: y + 9., p: 0.9 }] })
    }
    fn heading(enabled: bool, name: &str) -> PageHeading {
        PageHeading { title_look: Default::default(), name: name.into(), clipped: false, created_ms: 0, created: None, created_utc: false, top_pt: None,
            date: PageStyle::decode("date=2026-12-31T15:48").page_date(), export: enabled }
    }
    fn document(style: &PageStyle, items: &[Item], h: PageHeading) -> ExportDocument {
        DocumentBuilder::default().push_page(9, style, items, Some(&HashMap::new())).unwrap()
            .with_heading(Some(h), true).unwrap().finish().unwrap()
    }
    fn count_images(pdf: &[u8]) -> usize {
        let token = b"/Subtype /Image";
        pdf.windows(token.len()).filter(|p| *p == token).count()
    }

    #[test]
    fn heading398_custom_print_title_matches_deferred_collection_and_keeps_date() {
        let style = PageStyle::default();
        let paper = *style.look();
        let build = |h, preview| {
            let doc = DocumentBuilder::default().push_page(9, &style, &[], Some(&HashMap::new())).unwrap()
                .with_heading(Some(h), preview).unwrap().finish().unwrap();
            let output = plan(&doc, ExportMode::A4).unwrap();
            let head = output.sheet_heading(0).unwrap();
            assert_eq!(head.preview.is_some(), preview);
            (head.picture(paper).unwrap(), encode_pdf(&output).unwrap())
        };
        let mut h = heading(true, "Sunrise");
        let (old, before) = build(h.clone(), true);
        h.title_look = crate::model::TitleLook { font: "Arial".into(), size: 28, color: Some([222, 6, 95]) };
        let (custom, after) = build(h.clone(), true);
        let (deferred, collection) = build(h, false);
        assert_eq!(custom.height(), 150);
        assert_eq!(custom, deferred);
        assert_eq!(after, collection);
        assert_ne!(before, after);
        let date = 83 * custom.width();
        assert!(custom.pixels()[..date].contains(&[222, 6, 95]));
        assert_eq!(&old.pixels()[date..], &custom.pixels()[date..]);
    }

    #[test]
    fn off_and_unnamed_are_byte_identical_and_negative_marks_are_never_cut() {
        let items: Vec<_> = (0..240).map(|i| mark(i + 1, (i as f32 - 7.) * 28.)).collect();
        for raw in ["lines=ruled", "dir=rtl;edge=100;lines=grid", "canvas=infinite"] {
            let style = PageStyle::decode(raw);
            let baseline = ExportDocument::try_new(&[ExportPageInput { page_id: 9, style: &style, items: &items }]).unwrap();
            for mode in [ExportMode::A4, ExportMode::Continuous] {
                let old = encode_pdf(&plan(&baseline, mode).unwrap()).unwrap();
                for h in [heading(false, "Named"), heading(true, "")] {
                    let output = plan(&document(&style, &items, h), mode).unwrap();
                    assert_eq!(encode_pdf(&output).unwrap(), old);
                    assert!(!output.title_left_out());
                }
                let doc = document(&style, &items, heading(true, "عنوان"));
                let output = plan(&doc, mode).unwrap();
                let first = output.sheets().next().unwrap();
                let r = output.sheet_heading(0).unwrap().rect;
                assert_eq!(first.start_y_pt, f64::from(r.y0));
                assert_eq!(first.source_top_pt, first.start_y_pt);
                assert!(r.y1 < items[0].bounds.y0);
                assert_eq!(r.h(), 75.);
                assert_eq!(count_images(&encode_pdf(&output).unwrap()), 1);
                assert_eq!(output.sheets.iter().map(|s| s.ink.len()).sum::<usize>(), items.len());
                assert_eq!(doc.item_bounds().unwrap().count(), items.len());
                let picture = output.replan(ExportMode::Continuous).unwrap();
                let sheet = picture.picture_sheet().unwrap();
                assert_eq!(sheet.images.len(), 1);
                assert_eq!(sheet.images[0].rect, r);
                assert_eq!(sheet.strokes.len(), items.len());
                assert!(picture.picture_area().unwrap().top <= f64::from(r.y0));
            }
        }
    }

    #[test]
    fn heading398_hidden_title_uses_screen_pin_without_changing_cuts_or_zero_sheet_bytes() {
        for direction in ["dir=ltr", "dir=rtl", "canvas=infinite"] {
            for kind in ["blank", "ruled", "horizontal", "vertical", "grid", "dotted", "keywords", "columns", "checklist"] {
                for offset in [0, 13] {
                    let style = PageStyle::decode(&format!("{direction};lines={kind};rule_offset={offset};breaks=250"));
                    for y in [65., -55., -150.] {
                        let items = [mark(1, y), mark(2, 400.)];
                        let pin = if y < -100. { -160. } else { -75. };
                        let mut h = heading(false, "Named");
                        h.top_pt = Some(pin);
                        let baseline = ExportDocument::try_new(&[ExportPageInput { page_id: 9, style: &style, items: &items }]).unwrap();
                        let with_pin = document(&style, &items, h);
                        for mode in [ExportMode::A4, ExportMode::Continuous] {
                            let before = plan(&baseline, mode).unwrap();
                            let after = plan(&with_pin, mode).unwrap();
                            assert!(before.sheets().eq(after.sheets()));
                            assert!(after.sheet_heading(0).is_none());
                            assert_eq!(after.sheet_paper_heading_top(0), Some(pin));
                            let old = encode_pdf(&before).unwrap();
                            let new = encode_pdf(&after).unwrap();
                            assert_eq!(old == new, y >= 0. || kind == "blank", "{direction} {kind} {offset} {y} {mode:?}");
                            assert_eq!(count_images(&new), 0);
                            if mode == ExportMode::Continuous {
                                assert_eq!(after.picture_sheet().unwrap().paper_heading_top_pt, (y < 0.).then_some(pin));
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn heading398_pdf_title_image_keeps_the_first_rule_across_the_page() {
        let style = PageStyle::decode("lines=grid;spacing=24");
        let output = plan(&document(&style, &[], heading(true, "Notes")), ExportMode::A4).unwrap();
        let bytes = encode_pdf(&output).unwrap();
        let pdf = String::from_utf8_lossy(&bytes);
        assert!(pdf.contains("0.000000000 766.515000000 595.280000000 0.750000000 re f"));
        assert!(pdf.contains("q 45.000000000 767.265000000 360.000000000 74.625000000 re W n"));
        assert_eq!(count_images(&bytes), 1);
    }

    #[test]
    fn manual_first_cut_controls_heading_not_the_other_way_round() {
        let items = [mark(1, 200.), mark(2, 1000.)];
        for (raw, first, omit) in [("breaks=800,1300", 800., true), ("breaks=300,950", 300., false), ("", 766.89, false)] {
            let style = PageStyle::decode(raw);
            let output = plan(&document(&style, &items, heading(true, "Title")), ExportMode::A4).unwrap();
            let guides = PageGuides::from_plan(&output, 9).unwrap();
            assert_eq!(guides.sheets()[0].end_y_pt, first);
            assert_eq!(guides.sheets()[0].start_y_pt, if omit { 0. } else { -75. });
            assert_eq!(output.title_left_out(), omit);
            assert_eq!(guides.title_left_out(), omit);
            assert_eq!(count_images(&encode_pdf(&output).unwrap()), usize::from(!omit));
            assert!(guides.cuts().nearest(0, -20.).unwrap() > 0.);
            assert_eq!(guides.cuts().hints, style.breaks());
            let long = output.replan(ExportMode::Continuous).unwrap();
            assert_eq!(count_images(&encode_pdf(&long).unwrap()), 1);
            assert!(!long.title_left_out());
        }
    }

    #[test]
    fn heading397_export_labels_utc_only_on_creation_fallback() {
        let style = PageStyle::default();
        let mut h = heading(true, "Title");
        h.created = crate::model::PageMinute::utc(h.created_ms);
        h.date = None;
        for (created_utc, date, expected) in [
            (true, None, "UTC · Thursday 1 January 1970 · 00:00"),
            (false, None, "Thursday 1 January 1970 · 00:00"),
            (true, h.created, "Thursday 1 January 1970 · 00:00"),
        ] {
            h.created_utc = created_utc;
            h.date = date;
            // Both the open-page and saved collection plans use this heading row.
            for preview in [true, false] {
                let doc = DocumentBuilder::default().push_page(9, &style, &[], None).unwrap()
                    .with_heading(Some(h.clone()), preview).unwrap().finish().unwrap();
                let export = plan(&doc, ExportMode::Continuous).unwrap();
                assert_eq!(export.sheet_heading(0).unwrap().label, expected);
            }
        }
    }

    #[test]
    fn heading_only_picture_and_collection_one_per_named_page() {
        let style = PageStyle::default();
        let output = plan(&document(&style, &[], heading(true, "Title")), ExportMode::Continuous).unwrap();
        let sheet = output.picture_sheet().unwrap();
        assert_eq!(sheet.images.len(), 1);
        assert_eq!(sheet.layout.source_top_pt, output.picture_area().unwrap().top);
        assert_eq!(sheet.layout.end_y_pt, output.picture_area().unwrap().bottom);
        let mut b = DocumentBuilder::default();
        for (id, name) in [(1, "One"), (2, ""), (3, "Three")] {
            b = b.push_page(id, &style, &[mark(id, 1200.)], None).unwrap()
                .with_heading(Some(heading(true, name)), false).unwrap();
        }
        let doc = b.finish().unwrap();
        for mode in [ExportMode::A4, ExportMode::Continuous] {
            let output = plan(&doc, mode).unwrap();
            assert_eq!(count_images(&encode_pdf(&output).unwrap()), 2);
            for (i, p) in output.pages.iter().enumerate() {
                for s in p.sheet_range.clone() {
                    assert_eq!(output.sheet_heading(s).is_some(), i != 1 && s == p.sheet_range.start);
                }
            }
        }
    }
}
