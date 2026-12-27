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
pub const MAX_ITEMS: usize = 32_768;
pub const MAX_SAMPLES_PER_STROKE: usize = 16_384;
pub const MAX_TOTAL_SAMPLES: usize = 1_048_576; // 30 dense A4 heights at ~33k samples each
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
    look: Look,
    size: Size,
    hints: Vec<f32>,
    malformed_hints: usize,
    // Closed, disjoint, vertically sorted protected intervals (entire strokes and groups).
    protected: Vec<Bounds>,
    ink: Vec<Ink>,
    images: Vec<PlannedImage>,
}

/// The open-page plan shares its pixels. Stored collections keep only the reference
/// and resolve it against their pinned snapshot as the encoder reaches the page.
#[derive(Debug)]
pub(crate) struct PlannedImage {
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
        DocumentBuilder::default().extend(inputs, Some(&HashMap::new()))?.finish()
    }
}

/// One aggregate budget even when loading one page at a time. A failed addition consumes
/// the builder, so no caller can accidentally export a valid prefix of a failed read.
#[derive(Default)]
pub(crate) struct DocumentBuilder {
    pages: Vec<Page>,
    page_ids: BTreeSet<Id>,
    item_ids: BTreeSet<Id>,
    style_bytes: usize,
    items: usize,
    samples: usize,
    hints: usize,
    keeps: usize,
}

impl DocumentBuilder {
    /// Both the open-page guide plan and a stored collection supply complete pages here.
    /// None defers pixel reads to the collection's pinned SQLite snapshot during encoding.
    pub(crate) fn push_page(
        self, page_id: Id, style: &PageStyle, items: &[Item], pictures: Option<&HashMap<Id, Arc<Picture>>>,
    ) -> Result<Self, ExportError> {
        self.extend(&[ExportPageInput { page_id, style, items }], pictures)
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
                        images.push(PlannedImage { asset: *asset, rect: *rect, picture });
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
                look: *input.style.look(),
                size: input.style.size(),
                hints: input.style.breaks(),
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
        Ok(ExportDocument { pages: self.pages.into() })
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
    layout: SheetLayout,
    page_index: usize,
    ink: Vec<usize>,
    images: Vec<usize>,
}

/// Can only be created by planning an immutable export snapshot. The encoder has read-only
/// access to the exact layout used for the right edge and numbered end guides.
#[derive(Debug)]
pub struct ExportPlan {
    document: ExportDocument,
    mode: ExportMode,
    pages: Vec<LogicalPage>,
    sheets: Vec<Sheet>,
    guides: Vec<EndGuide>,
    warnings: Vec<ExportWarning>,
}

impl ExportPlan {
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
            layout,
            page_index,
            ink: Vec::new(),
            images: Vec::new(),
        });
        Ok(())
    }
}

/// Plan single/section/notebook export identically: physical sheets never mix logical pages.
pub fn plan(document: &ExportDocument, mode: ExportMode) -> Result<ExportPlan, ExportError> {
    let mut out = ExportPlan {
        document: document.clone(),
        mode,
        pages: Vec::new(),
        sheets: Vec::new(),
        guides: Vec::new(),
        warnings: Vec::new(),
    };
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
        match mode {
            ExportMode::A4 => {
                let hints = safe_hints(page, &mut out.warnings);
                paginate(&mut out, page, page_index, a4_w, a4_h, span_top, &hints)?;
                let planned_end = out.sheets.last().unwrap().layout.end_y_pt;
                for &y_pt in hints.iter().filter(|&&y| y > planned_end) {
                    out.warnings.push(ExportWarning::IgnoredBreak {
                        page_id: page.id,
                        y_pt,
                        reason: BreakRejection::OutsideWriting,
                    });
                }
            }
            ExportMode::Continuous => {
                let left = page.protected.iter().fold(sheet_left, |x, b| x.min(b.x0));
                let right = page.protected.iter().fold(sheet_right, |x, b| x.max(b.x1));
                // Protected spans include images and the full stroke radii. Keep a blank
                // page at its paper size; otherwise leave half an inch below the last mark.
                let bottom = if page.protected.is_empty() { nominal_h } else { end_of_ink + 36.0 };
                let (w, h) = (right - left, bottom - span_top);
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
                    start_y_pt: span_top,
                    end_y_pt: bottom,
                    source_left_pt: left,
                    source_right_pt: right,
                    source_top_pt: span_top,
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
            let s = sheets.get_mut(idx).ok_or(ExportError::InvalidPage { page_id: page.id })?;
            if f64::from(b.y1) > s.layout.end_y_pt { return Err(ExportError::InvalidPage { page_id: page.id }); }
            s.images.push(i);
        }
        for (i, ink) in page.ink.iter().enumerate() {
            let b = ink.bounds;
            let idx = sheets.partition_point(|s| s.layout.end_y_pt <= b.y0);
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
            s.ink.push(i);
        }
        out.pages.push(LogicalPage {
            page_id: page.id,
            right_edge_pt: sheet_right,
            sheet_range: first..past,
        });
    }
    Ok(out)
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

fn safe_hints(page: &Page, warnings: &mut Vec<ExportWarning>) -> Vec<f64> {
    if page.malformed_hints > 0 {
        warnings.push(ExportWarning::MalformedBreakHints {
            page_id: page.id,
            count: page.malformed_hints,
        });
    }
    let mut safe = Vec::new();
    for &y in &page.hints {
        let y = f64::from(y);
        let next = page.protected.partition_point(|b| b.y1 < y);
        if page.protected.get(next).is_some_and(|b| b.y0 <= y) {
            warnings.push(ExportWarning::IgnoredBreak {
                page_id: page.id,
                y_pt: y,
                reason: BreakRejection::InkOrKeepGroup,
            });
        } else {
            safe.push(y);
        }
    }
    safe
}

fn paginate(
    out: &mut ExportPlan,
    page: &Page,
    page_index: usize,
    w: f64,
    h: f64,
    mut top: f64,
    hints: &[f64],
) -> Result<(), ExportError> {
    let blocks = &page.protected;
    let mut i = 0;
    let mut hint_index = 0;
    let (sheet_left, sheet_right) = page.look.start.sheet(w);
    let oversized = |b: Bounds| b.y1 - b.y0 > h || b.x0 < sheet_left || b.x1 > sheet_right;
    loop {
        let nominal = top + h;
        let mut bottom = nominal;
        // If the last possible cut is occupied, retreat to the end of the last clear gap.
        // A horizontally/vertically oversize block is isolated so no unrelated ink shrinks.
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
        while hints.get(hint_index).is_some_and(|&y| y <= top) {
            hint_index += 1;
        }
        let (mut left, mut right, mut source_top, mut scale) = (sheet_left, sheet_right, top, 1.0_f64);
        // An existing safe hint in the current interval also governs a final sheet with no
        // subsequent writing yet; appending non-intersecting ink must not activate it retroactively.
        if let Some(y) = hints.get(hint_index).copied().filter(|&y| y <= bottom) {
            bottom = y;
            hint_index += 1;
        } else if let Some(b) = special {
            left = left.min(b.x0);
            right = right.max(b.x1);
            bottom = b.y1;
            scale = scale.min(w / (right - left)).min(h / (bottom - b.y0));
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
        while blocks.get(i).is_some_and(|b| b.y1 <= bottom) {
            i += 1;
        }
        if i == blocks.len() {
            return Ok(());
        }
        top = bottom;
    }
}
