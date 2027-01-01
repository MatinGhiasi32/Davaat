//! Pure-data viewport and single pen contact for the continuous dark-page demo.
//!
//! The caller owns contact routing and the page. Draw a borrowed draft separately from committed
//! ink. Only `Lift::Finished` is eligible for publication; a draft or cancelled stroke is not.

pub use crate::defaults::{MARGIN, MARGIN_X_PT, PAGE, RULE, RULE_SPACING_PT, RULE_WIDTH_PT};
use crate::defaults::PENS;
use crate::demo_presets::valid_width;
use crate::ink::{mm_to_pt, Sample, Stroke};
use crate::model::{Pen, PenKind};
use crate::tool::{Contact, PenButtons, Step, Tool};

mod straighten;
mod selection;
pub use selection::Selection;

mod page_guides;
pub use page_guides::{PageGuides, SheetMap};
pub(crate) use page_guides::{GuidePlanner, GuideTicket};

pub const MIN_SCALE: f64 = 1.0 / 64.0;
pub const MAX_SCALE: f64 = 64.0;
/// Numeric guard for f32 ink geometry and its downstream conversions, not a paper height.
/// Page precision decreases at large offsets. PDF guides never clamp the writing surface.
pub const MAX_PAGE_POINT_PT: f64 = 16_777_216.0;
pub use crate::defaults::PAGE_WIDTH_PT;
pub const MAX_DRAFT_SAMPLES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidScale,
    InvalidScroll,
    NonFinitePoint,
    PointOutOfRange,
    InvalidPressure,
    InvalidPen,
    InvalidTime,
    ContactActive,
    NoContact,
    DraftFull,
    DraftAllocation,
}

/// The view origin is `(scroll_x_pt, scroll_y_pt)` on the page. Both axes retain their direction (y down).
/// View units are supplied by the caller; scale is view units per page point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    scale: f64,
    scroll_x_pt: f64,
    scroll_y_pt: f64,
}

impl Viewport {
    pub fn new(scale: f64, scroll_y_pt: f64) -> Result<Self, Error> {
        // The original, vertical-only entry point describes ordinary paper.
        let view = Self::with_offset(scale, 0.0, scroll_y_pt)?;
        if scroll_y_pt < 0. { return Err(Error::InvalidScroll); }
        Ok(view)
    }

    pub fn with_offset(scale: f64, scroll_x_pt: f64, scroll_y_pt: f64) -> Result<Self, Error> {
        if !(MIN_SCALE..=MAX_SCALE).contains(&scale) {
            return Err(Error::InvalidScale);
        }
        // Which part of the signed coordinate space is reachable depends on live items.
        let range = -MAX_PAGE_POINT_PT..=MAX_PAGE_POINT_PT;
        if !range.contains(&scroll_x_pt) || !range.contains(&scroll_y_pt) {
            return Err(Error::InvalidScroll);
        }
        Ok(Self { scale, scroll_x_pt, scroll_y_pt })
    }

    pub fn scale(self) -> f64 {
        self.scale
    }

    /// Project a planner-validated written-coordinate guide without rounding to f32.
    pub fn guide_y(self, y_pt: f64) -> f64 {
        (y_pt - self.scroll_y_pt) * self.scale
    }
    pub fn scroll_x_pt(self) -> f64 { self.scroll_x_pt }

    pub fn scroll_y_pt(self) -> f64 {
        self.scroll_y_pt
    }

    /// Out-of-view coordinates are allowed within the signed page-coordinate guard.
    pub fn to_page(self, x: f64, y: f64) -> Result<(f32, f32), Error> {
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::NonFinitePoint);
        }
        let (x, y) = (self.scroll_x_pt + x / self.scale, self.scroll_y_pt + y / self.scale);
        check_page_point(x, y)?;
        Ok((x as f32, y as f32))
    }

    /// Inverse up to the precision of the supplied f32 page point.
    #[inline]
    pub fn to_view(self, x: f32, y: f32) -> Result<(f64, f64), Error> {
        let (x, y) = (f64::from(x), f64::from(y));
        if !x.is_finite() || !y.is_finite() {
            return Err(Error::NonFinitePoint);
        }
        check_page_point(x, y)?;
        Ok(((x - self.scroll_x_pt) * self.scale, (y - self.scroll_y_pt) * self.scale))
    }

    fn sample(self, point: ViewSample) -> Result<Sample, Error> {
        let (x, y) = self.to_page(point.x, point.y)?;
        if !(0.0..=1.0).contains(&point.pressure) {
            return Err(Error::InvalidPressure);
        }
        Ok(Sample { x, y, p: point.pressure })
    }
}

#[inline]
fn check_page_point(x: f64, y: f64) -> Result<(), Error> {
    let range = -MAX_PAGE_POINT_PT..=MAX_PAGE_POINT_PT;
    if !(range.contains(&x) && range.contains(&y)) {
        return Err(Error::PointOutOfRange);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewSample {
    pub x: f64,
    pub y: f64,
    pub pressure: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unsupported {
    Eraser,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Draft,
    Lasso,
    Unsupported(Unsupported),
}

#[derive(Debug, PartialEq)]
pub enum Lift {
    Finished(Stroke),
    Lasso(Vec<(f32, f32)>),
    Unsupported(Unsupported),
}

#[derive(Debug, PartialEq)]
pub struct Cancelled {
    /// Retained for inspection if there was a draft, even if it was blocked. Not a final stroke.
    pub draft: Option<Stroke>,
}

#[derive(Debug, PartialEq)]
pub struct Draft<'a> {
    pub stroke: &'a Stroke,
    /// A blocked prefix stays visible for inspection, but cannot finish. Call `cancel` to clear it.
    pub error: Option<Error>,
}

enum Phase {
    Ink { stroke: Stroke, error: Option<Error>, history: Vec<usize>, hold: Option<straighten::Hold> },
    Lasso { stroke: Stroke, error: Option<Error>, closed: bool },
    Unsupported(Unsupported),
}

struct Active {
    contact: Contact,
    last_ms: f64,
    phase: Phase,
}

pub struct DemoView {
    viewport: Viewport,
    active: Option<Active>,
    pen: Pen,
}

impl DemoView {
    pub fn new(viewport: Viewport) -> Self {
        let first = &PENS[0];
        let pen = Pen { kind: PenKind::Pen, color: first.color, width_mm: first.width_mm };
        Self { viewport, active: None, pen }
    }

    /// Selects the pen for the next Down. An active contact of any kind prevents changes;
    /// the draw draft already owns the color, width, and highlighter flag captured at Down.
    pub fn set_pen(&mut self, pen: Pen) -> Result<(), Error> {
        if self.active.is_some() {
            return Err(Error::ContactActive);
        }
        if !valid_width(pen.width_mm) {
            return Err(Error::InvalidPen);
        }
        self.pen = pen;
        Ok(())
    }

    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Reject scroll and zoom until contact ends or is cancelled. Already recorded points are
    /// never remapped. Schedule any deferred scroll in the caller, not here.
    pub fn set_viewport(&mut self, viewport: Viewport) -> Result<(), Error> {
        if self.active.is_some() {
            return Err(Error::ContactActive);
        }
        self.viewport = viewport;
        Ok(())
    }

    pub fn draft(&self) -> Option<Draft<'_>> {
        match &self.active.as_ref()?.phase {
            Phase::Ink { stroke, error, .. } => Some(Draft { stroke, error: *error }),
            Phase::Lasso { .. } | Phase::Unsupported(_) => None,
        }
    }

    pub fn lasso_trail(&self) -> Option<&Stroke> {
        match &self.active.as_ref()?.phase {
            Phase::Lasso { stroke, error: None, .. } => Some(stroke),
            _ => None,
        }
    }

    /// `now_ms` is caller-supplied, finite and nonnegative. It must not go backwards during
    /// contact. Lasso geometry can only finish as a selection path, never as ink.
    pub fn begin(&mut self, point: ViewSample, buttons: PenButtons, now_ms: f64) -> Result<Progress, Error> {
        self.begin_with_lasso(point, buttons, now_ms, false)
    }

    pub fn begin_with_lasso(&mut self, point: ViewSample, buttons: PenButtons, now_ms: f64, select: bool) -> Result<Progress, Error> {
        if self.active.is_some() {
            return Err(Error::ContactActive);
        }
        if !now_ms.is_finite() || now_ms < 0.0 {
            return Err(Error::InvalidTime);
        }
        let (contact, tool) = Contact::down(buttons, now_ms);
        let (phase, progress) = match tool {
            Tool::Draw if !select => {
                let sample = self.viewport.sample(point)?;
                let mut samples = Vec::new();
                push_sample(&mut samples, sample)?;
                let pen = &self.pen;
                let stroke = Stroke {
                    samples,
                    color: pen.color,
                    width_pt: mm_to_pt(pen.width_mm),
                    highlighter: pen.kind == PenKind::Highlighter,
                };
                let hold = Some(straighten::Hold::down(now_ms, self.viewport.scale()));
                (Phase::Ink { stroke, error: None, history: Vec::new(), hold }, Progress::Draft)
            }
            Tool::Draw | Tool::Lasso => {
                let (x, y) = self.viewport.to_page(point.x, point.y)?;
                (lasso_phase(vec![Sample { x, y, p: 0.5 }], self.viewport), Progress::Lasso)
            }
            Tool::Erase => (Phase::Unsupported(Unsupported::Eraser), Progress::Unsupported(Unsupported::Eraser)),
        };
        self.active = Some(Active { contact, last_ms: now_ms, phase });
        Ok(progress)
    }

    pub fn update(&mut self, point: ViewSample, buttons: PenButtons, now_ms: f64) -> Result<Progress, Error> {
        self.update_with_history(point, buttons, now_ms, &[])
    }

    /// One authoritative update, optionally preceded by checked, oldest-first page samples.
    /// Extras have no tool/time transitions of their own and never consume the last space
    /// needed for a normal update. Their indices live only for this draft.
    pub fn update_with_history(&mut self, point: ViewSample, buttons: PenButtons, now_ms: f64, earlier: &[Sample]) -> Result<Progress, Error> {
        self.update_with_pixel_history(point, buttons, now_ms, earlier, None, std::iter::empty())
    }

    /// While drawing with refined geometry, mirror only the samples actually
    /// admitted to the draft in the caller's pre-reserved ordinary pixel buffer.
    pub fn update_with_pixel_history(&mut self, point: ViewSample, buttons: PenButtons, now_ms: f64, earlier: &[Sample],
        mut pixels: Option<(&mut Vec<(f64, f64)>, ViewSample)>, earlier_pixels: impl Iterator<Item = (f64, f64)>,
    ) -> Result<Progress, Error> {
        let viewport = self.viewport;
        match self.advance(buttons, now_ms)? {
            Phase::Ink { stroke, error, history, hold } => {
                let accepted = viewport.sample(point).and_then(|sample| {
                    let samples = &mut stroke.samples;
                    if samples.len() == MAX_DRAFT_SAMPLES {
                        *hold = None; // Never classify from an incomplete path or use a stale anchor.
                        remove_history(samples, history, pixels.as_mut().map(|(positions, _)| &mut **positions));
                    }
                    let first = samples.len();
                    if !earlier.is_empty() && buttons == PenButtons::default()
                        && earlier.len() < (MAX_DRAFT_SAMPLES / 2).saturating_sub(first)
                        && earlier.iter().all(|p| check_page_point(p.x.into(), p.y.into()).is_ok() && (0.0..=1.0).contains(&p.p))
                        && history.try_reserve(earlier.len()).is_ok()
                        && samples.try_reserve(earlier.len() + 1).is_ok()
                    {
                        history.extend(first..first + earlier.len());
                        samples.extend_from_slice(earlier);
                        if let Some((positions, _)) = &mut pixels { positions.extend(earlier_pixels); }
                    } else if !earlier.is_empty() {
                        *hold = None;
                    }
                    push_sample(samples, sample)?;
                    if let Some((positions, raw)) = pixels {
                        positions.push((raw.x, raw.y));
                        debug_assert_eq!(positions.len(), samples.len());
                    }
                    if let Some(h) = hold { h.update(samples, first, now_ms); }
                    Ok(())
                });
                if let Err(cause) = accepted {
                    *error = Some(cause);
                    return Err(cause);
                }
                Ok(Progress::Draft)
            }
            Phase::Lasso { stroke, error, closed } => {
                if !*closed {
                    viewport.to_page(point.x, point.y).and_then(|(x, y)|
                        push_sample(&mut stroke.samples, Sample { x, y, p: 0.5 }))
                        .inspect_err(|cause| *error = Some(*cause))?;
                }
                Ok(Progress::Lasso)
            }
            Phase::Unsupported(kind) => Ok(Progress::Unsupported(*kind)),
        }
    }

    /// Revert an active contact whose digitizer mapping could not be verified.
    /// Keep all accepted samples (including bends from coalesced packets) in
    /// order with their original pressures and optional-history indices.
    pub fn restore_pixel_draft(&mut self, positions: &[(f64, f64)]) -> Result<(), Error> {
        let Phase::Ink { stroke, hold, .. } = &mut self.active.as_mut().ok_or(Error::NoContact)?.phase
            else { return Err(Error::NoContact) };
        *hold = None;
        if stroke.samples.len() != positions.len() { return Err(Error::NoContact); }
        for (sample, &(x, y)) in stroke.samples.iter_mut().zip(positions) {
            (sample.x, sample.y) = self.viewport.to_page(x, y)?;
        }
        Ok(())
    }

    /// Suppress recognition for this contact only (e.g. mouse or untrusted history).
    pub fn keep_freehand(&mut self) {
        if let Some(Active { phase: Phase::Ink { hold, .. }, .. }) = &mut self.active {
            *hold = None;
        }
    }

    /// Applies final tool state but does not append coordinates or lift pressure. Feed any last
    /// valid in-contact geometry through `update` first. A down followed by lift is a one-point tap.
    /// Only here may an eligible pen hold straighten a line, before the one ordinary ink edit.
    /// On a blocked draft the error is sticky and nothing moves out; the caller must cancel.
    pub fn finish(&mut self, buttons: PenButtons, now_ms: f64) -> Result<Lift, Error> {
        self.advance(buttons, now_ms)?;
        match self.active.take().ok_or(Error::NoContact)?.phase {
            Phase::Ink { mut stroke, hold, .. } => {
                if let Some(h) = hold { h.finish(&mut stroke.samples, now_ms, self.viewport.scale()); }
                Ok(Lift::Finished(stroke))
            }
            Phase::Lasso { stroke, .. } => Ok(Lift::Lasso(stroke.samples.into_iter().map(|p| (p.x, p.y)).collect())),
            Phase::Unsupported(kind) => Ok(Lift::Unsupported(kind)),
        }
    }

    pub fn cancel(&mut self) -> Result<Cancelled, Error> {
        let draft = match self.active.take().ok_or(Error::NoContact)?.phase {
            Phase::Ink { stroke, .. } => Some(stroke),
            Phase::Lasso { .. } | Phase::Unsupported(_) => None,
        };
        Ok(Cancelled { draft })
    }

    fn advance(&mut self, buttons: PenButtons, now_ms: f64) -> Result<&mut Phase, Error> {
        let active = self.active.as_mut().ok_or(Error::NoContact)?;
        if let Phase::Ink { error: Some(cause), .. } | Phase::Lasso { error: Some(cause), .. } = &active.phase {
            return Err(*cause);
        }
        if !now_ms.is_finite() || now_ms < active.last_ms {
            if let Phase::Ink { error, .. } | Phase::Lasso { error, .. } = &mut active.phase {
                *error = Some(Error::InvalidTime);
            }
            return Err(Error::InvalidTime);
        }
        active.last_ms = now_ms;
        let step = active.contact.update(buttons, now_ms);
        match &mut active.phase {
            Phase::Ink { .. } if buttons.eraser => active.phase = Phase::Unsupported(Unsupported::Eraser),
            Phase::Ink { stroke, history, .. } if step == Step::TurnIntoLasso => {
                // Preserve only the ordinary short prefix for the selection tool.
                remove_history(&mut stroke.samples, history, None);
                active.phase = lasso_phase(std::mem::take(&mut stroke.samples), self.viewport);
            }
            // A late barrel press can leave ink active, but never authorizes straightening.
            Phase::Ink { hold, .. } if buttons.barrel => *hold = None,
            Phase::Lasso { closed, .. } if step == Step::FinishLasso => *closed = true,
            _ => {}
        }
        Ok(&mut active.phase)
    }
}

fn lasso_phase(samples: Vec<Sample>, viewport: Viewport) -> Phase {
    let stroke = Stroke { samples, color: [91, 211, 255], width_pt: 2.0 / viewport.scale() as f32, highlighter: false };
    Phase::Lasso { stroke, error: None, closed: false }
}

// At the hard limit, recover the original one-per-message draft in one pass. Even
// after the densest start, the longest stroke still fits all 4,096 ordinary points.
fn remove_history(samples: &mut Vec<Sample>, history: &mut Vec<usize>, pixels: Option<&mut Vec<(f64, f64)>>) {
    if history.is_empty() { return; }
    fn retain_ordinary<T>(samples: &mut Vec<T>, history: &[usize]) {
        let mut extra = history.iter().copied().peekable();
        let mut index = 0;
        samples.retain(|_| {
            let keep = extra.next_if_eq(&index).is_none();
            index += 1;
            keep
        });
    }
    retain_ordinary(samples, history);
    if let Some(pixels) = pixels { retain_ordinary(pixels, history); }
    history.clear();
}

fn push_sample(samples: &mut Vec<Sample>, point: Sample) -> Result<(), Error> {
    if samples.len() >= MAX_DRAFT_SAMPLES {
        return Err(Error::DraftFull);
    }
    samples.try_reserve(1).map_err(|_| Error::DraftAllocation)?;
    samples.push(point);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIP: PenButtons = PenButtons { barrel: false, eraser: false };
    const SIDE: PenButtons = PenButtons { barrel: true, eraser: false };
    const BACK: PenButtons = PenButtons { barrel: false, eraser: true };

    fn point(x: f64, y: f64, pressure: f32) -> ViewSample {
        ViewSample { x, y, pressure }
    }

    fn demo() -> DemoView {
        DemoView::new(Viewport::new(2.0, 100.0).unwrap())
    }

    fn finished(lift: Lift) -> Stroke {
        let Lift::Finished(stroke) = lift else { panic!("expected a finished stroke") };
        stroke
    }

    #[test]
    fn defaults_match_the_project() {
        assert_eq!((PAGE, RULE, MARGIN), (crate::defaults::PAGE, crate::defaults::RULE, crate::defaults::MARGIN));
        assert_eq!(RULE_SPACING_PT, crate::defaults::RULE_SPACING_PT);
        assert_eq!(RULE_WIDTH_PT, crate::defaults::RULE_WIDTH_PT);
        assert_eq!(MARGIN_X_PT, crate::defaults::MARGIN_X_PT);
    }

    #[test]
    fn viewport_maps_y_down_without_pagination() {
        let view = Viewport::new(2.0, 10_000.0).unwrap();
        assert_eq!(view.scale(), 2.0);
        assert_eq!(view.scroll_y_pt(), 10_000.0);
        assert_eq!(view.to_page(0.0, 0.0), Ok((0.0, 10_000.0)));
        assert_eq!(view.to_page(-6.0, -4.0), Ok((-3.0, 9_998.0)));
        assert_eq!(view.to_page(12.0, 1400.0), Ok((6.0, 10_700.0)));
        assert_eq!(view.to_view(6.0, 10_700.0), Ok((12.0, 1400.0)));
        let large = Viewport::new(0.5, 1_000_000.0).unwrap();
        assert_eq!(large.to_view(-7.0, 1_000_001.0), Ok((-3.5, 0.5)));
        assert_eq!(large.to_page(-3.5, 0.5), Ok((-7.0, 1_000_001.0)));
    }

    #[test]
    fn signed_offsets_round_trip_both_sides_of_the_stored_grid() {
        for scale in [0.25, 1., 4.] {
            for x in [-7800., 7800.] {
                let view = Viewport::with_offset(scale, x - 12.5, -52.25).unwrap();
                for i in 0..256 {
                    let p = (x as f32 + i as f32 / 256., -28.);
                    let (u, v) = view.to_view(p.0, p.1).unwrap();
                    assert_eq!(view.to_page(u, v), Ok(p));
                }
            }
        }
        for bad in [f64::NAN, f64::NEG_INFINITY, -MAX_PAGE_POINT_PT - 1., MAX_PAGE_POINT_PT + 1.] {
            assert_eq!(Viewport::with_offset(1., bad, -1.), Err(Error::InvalidScroll));
            assert_eq!(Viewport::with_offset(1., -1., bad), Err(Error::InvalidScroll));
        }
    }

    #[test]
    fn invalid_scale_scroll_and_transform_overflow_are_explicit() {
        for scale in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, 0.0, MIN_SCALE / 2.0, MAX_SCALE * 2.0] {
            assert_eq!(Viewport::new(scale, 0.0), Err(Error::InvalidScale));
        }
        for scroll in [f64::NAN, f64::INFINITY, -1.0, MAX_PAGE_POINT_PT + 1.0] {
            assert_eq!(Viewport::new(1.0, scroll), Err(Error::InvalidScroll));
        }
        let view = Viewport::new(MIN_SCALE, MAX_PAGE_POINT_PT).unwrap();
        assert_eq!(view.to_page(0.0, 0.0), Ok((0.0, MAX_PAGE_POINT_PT as f32)));
        assert_eq!(view.to_page(0.0, f64::NAN), Err(Error::NonFinitePoint));
        assert_eq!(view.to_page(f64::MAX, 0.0), Err(Error::PointOutOfRange));
        assert_eq!(view.to_page(0.0, 1.0), Err(Error::PointOutOfRange));
        assert_eq!(view.to_view(f32::INFINITY, 0.0), Err(Error::NonFinitePoint));
        assert_eq!(view.to_view(-f32::MAX, 0.0), Err(Error::PointOutOfRange));
        assert!(Viewport::new(MAX_SCALE, 0.0).is_ok());
    }

    #[test]
    fn stroke_is_continuous_across_a_rejected_scroll_and_zoom() {
        let mut d = demo();
        assert_eq!(d.begin(point(2.0, 4.0, 0.0), TIP, 10.0), Ok(Progress::Draft));
        let next = Viewport::new(4.0, 100_000.0).unwrap();
        assert_eq!(d.set_viewport(next), Err(Error::ContactActive));
        assert_eq!(d.viewport(), Viewport::new(2.0, 100.0).unwrap());
        assert_eq!(d.update(point(6.0, 8.0, 1.0), TIP, 11.0), Ok(Progress::Draft));
        let expected = [Sample { x: 1.0, y: 102.0, p: 0.0 }, Sample { x: 3.0, y: 104.0, p: 1.0 }];
        let draft = d.draft().unwrap();
        assert_eq!(draft.stroke.samples, expected);
        assert_eq!(draft.error, None);
        assert_eq!(finished(d.finish(TIP, 12.0).unwrap()).samples, expected);
        assert!(d.draft().is_none());
        assert_eq!(d.finish(TIP, 12.0), Err(Error::NoContact));
        assert_eq!(d.set_viewport(next), Ok(()));
        d.begin(point(4.0, 8.0, 0.5), TIP, 20.0).unwrap();
        assert_eq!(d.draft().unwrap().stroke.samples, [Sample { x: 1.0, y: 100_002.0, p: 0.5 }]);
    }

    #[test]
    fn tap_is_one_pressure_sample_and_stores_the_raw_white_pen() {
        let mut d = demo();
        d.begin(point(0.0, 0.0, 0.5), TIP, 1.0).unwrap();
        let stroke = finished(d.finish(TIP, 1.0).unwrap());
        assert_eq!(stroke.samples, [Sample { x: 0.0, y: 100.0, p: 0.5 }]);
        assert_eq!(stroke.color, [255; 3]);
        assert_eq!(&crate::model::encode_ink(&stroke)[..5], &[1, 0, 255, 255, 255]);
        assert_eq!(stroke.width_pt, mm_to_pt(PENS[0].width_mm));
        assert!(!stroke.highlighter);
    }

    #[test]
    fn selected_style_is_captured_at_down_and_does_not_change_old_ink() {
        let mut d = demo();
        let p = point(2.0, 4.0, 0.0);
        let marker = Pen { kind: PenKind::Highlighter, color: [10, 20, 230], width_mm: 6.0 };
        let pen = Pen { kind: PenKind::Pen, color: [230, 10, 20], width_mm: 0.5 };
        d.set_pen(marker.clone()).unwrap();
        d.begin(p, TIP, 1.0).unwrap();
        assert_eq!(d.set_pen(pen.clone()), Err(Error::ContactActive));
        let draft = d.draft().unwrap().stroke;
        assert_eq!((draft.color, draft.width_pt, draft.highlighter), (marker.color, mm_to_pt(marker.width_mm), true));
        d.update(point(6.0, 8.0, 1.0), TIP, 2.0).unwrap();
        let written_marker = finished(d.finish(TIP, 3.0).unwrap());
        d.set_pen(pen.clone()).unwrap();
        d.begin(p, TIP, 4.0).unwrap();
        let written_pen = finished(d.finish(TIP, 5.0).unwrap());
        assert_eq!((written_pen.color, written_pen.width_pt, written_pen.highlighter), (pen.color, mm_to_pt(pen.width_mm), false));
        assert_eq!((written_marker.color, written_marker.width_pt, written_marker.highlighter), (marker.color, mm_to_pt(marker.width_mm), true));
        assert_eq!([written_marker.samples[0].p, written_marker.samples[1].p], [0.0, 1.0]);
    }

    #[test]
    fn invalid_or_busy_pen_changes_do_not_replace_the_last_accepted_pen() {
        let mut d = demo();
        let p = point(0.0, 0.0, 0.5);
        let good = Pen { kind: PenKind::Pen, color: [20, 210, 80], width_mm: 0.55 };
        d.set_pen(good.clone()).unwrap();
        for width_mm in [f32::NAN, f32::INFINITY, -0.5, 0.0, 50.01] {
            let bad = Pen { kind: PenKind::Highlighter, color: [0; 3], width_mm };
            assert_eq!(d.set_pen(bad), Err(Error::InvalidPen));
        }
        d.begin(p, BACK, 1.0).unwrap();
        let other = Pen { kind: PenKind::Highlighter, color: [0; 3], width_mm: 3.0 };
        assert_eq!(d.set_pen(other.clone()), Err(Error::ContactActive));
        d.cancel().unwrap();
        d.begin(p, TIP, 2.0).unwrap();
        let stroke = finished(d.finish(TIP, 3.0).unwrap());
        assert_eq!((stroke.color, stroke.width_pt, stroke.highlighter), (good.color, mm_to_pt(good.width_mm), false));
        assert_eq!(d.set_pen(other), Ok(()));
    }

    #[test]
    fn cancel_returns_the_preview_but_does_not_finish_it() {
        let mut d = demo();
        d.begin(point(0.0, 0.0, 0.5), TIP, 1.0).unwrap();
        let draft = d.draft().unwrap().stroke.clone();
        assert_eq!(d.begin(point(2.0, 1.0, 0.9), TIP, 2.0), Err(Error::ContactActive));
        assert_eq!(d.cancel(), Ok(Cancelled { draft: Some(draft) }));
        assert!(d.draft().is_none());
        assert_eq!(d.finish(TIP, 2.0), Err(Error::NoContact));
        assert_eq!(d.cancel(), Err(Error::NoContact));
        assert_eq!(d.begin(point(2.0, 1.0, 0.9), TIP, 3.0), Ok(Progress::Draft));
    }

    #[test]
    fn initial_lasso_and_eraser_do_not_draw_after_releasing_buttons() {
        let both = PenButtons { barrel: true, eraser: true };
        let mut d = demo();
        assert_eq!(d.begin(point(f64::NAN, 0.0, 0.5), SIDE, 1.0), Err(Error::NonFinitePoint));
        assert_eq!(d.begin(point(2., 2., 0.5), SIDE, 1.0), Ok(Progress::Lasso));
        assert_eq!(d.set_viewport(Viewport::new(1.0, 0.0).unwrap()), Err(Error::ContactActive));
        assert_eq!(d.update(point(20., 2., 0.5), SIDE, 2.0), Ok(Progress::Lasso));
        assert_eq!(d.update(point(40., 4., 0.5), TIP, 3.0), Ok(Progress::Lasso));
        assert_eq!(d.update(point(80., 8., 0.5), TIP, 4.0), Ok(Progress::Lasso));
        assert_eq!(d.finish(TIP, 5.0), Ok(Lift::Lasso(vec![(1.,101.), (10.,101.)])));
        d.begin(point(4., 2., 0.5), SIDE, 6.0).unwrap();
        assert_eq!(d.finish(TIP, f64::NAN), Err(Error::InvalidTime));
        assert_eq!(d.cancel(), Ok(Cancelled { draft: None }));
        assert_eq!(d.begin(point(4., 2., 0.5), TIP, 7.0), Ok(Progress::Draft));
        for (buttons, kind) in [(BACK, Unsupported::Eraser), (both, Unsupported::Eraser)] {
            let mut d = demo();
            assert_eq!(d.begin(point(f64::NAN, 0.0, f32::NAN), buttons, 1.0), Ok(Progress::Unsupported(kind)));
            assert_eq!(d.update(point(3.0, 2.0, 0.5), TIP, 2.0), Ok(Progress::Unsupported(kind)));
            assert_eq!(d.update(point(4.0, 2.0, 0.5), TIP, 3.0), Ok(Progress::Unsupported(kind)));
            assert_eq!(d.set_viewport(Viewport::new(1.0, 0.0).unwrap()), Err(Error::ContactActive));
            assert_eq!(d.finish(TIP, f64::NAN), Err(Error::InvalidTime));
            assert!(d.draft().is_none());
            assert_eq!(d.finish(TIP, 4.0), Ok(Lift::Unsupported(kind)));
            d.begin(point(4.0, 2.0, 0.5), buttons, 5.0).unwrap();
            assert_eq!(d.cancel(), Ok(Cancelled { draft: None }));
            assert_eq!(d.begin(point(4.0, 2.0, 0.5), TIP, 6.0), Ok(Progress::Draft));
        }
    }

    #[test]
    fn late_button_conversion_retracts_draft_until_lift() {
        let mut d = demo();
        let p = point(2.0, 3.0, 0.5);
        d.begin(p, TIP, 4.0).unwrap();
        d.update(p, TIP, 23.0).unwrap();
        assert_eq!(d.update(p, SIDE, 124.0), Ok(Progress::Lasso));
        assert!(d.draft().is_none());
        assert_eq!(d.update(p, TIP, 125.0), Ok(Progress::Lasso));
        assert_eq!(d.update(p, TIP, 126.0), Ok(Progress::Lasso));
        assert_eq!(d.finish(TIP, 127.0), Ok(Lift::Lasso(vec![(1., 101.5); 3])));
        d.begin(p, TIP, 130.0).unwrap();
        assert_eq!(d.update(p, SIDE, 251.0), Ok(Progress::Draft)); // Outside Contact's grace period.
        assert_eq!(finished(d.finish(TIP, 252.0).unwrap()).samples.len(), 2);
    }

    #[test]
    fn tool_changes_during_draw_or_first_seen_on_lift_cannot_publish_ink() {
        let mut d = demo();
        let p = point(2.0, 3.0, 0.5);
        d.begin(p, TIP, 3.0).unwrap();
        assert_eq!(d.update(p, BACK, 300.0), Ok(Progress::Unsupported(Unsupported::Eraser)));
        assert!(d.draft().is_none());
        assert_eq!(d.update(p, TIP, 301.0), Ok(Progress::Unsupported(Unsupported::Eraser)));
        assert_eq!(d.finish(TIP, 302.0), Ok(Lift::Unsupported(Unsupported::Eraser)));
        for (buttons, lift) in [(SIDE, Lift::Lasso(vec![(1., 101.5)])), (BACK, Lift::Unsupported(Unsupported::Eraser))] {
            d.begin(p, TIP, 310.0).unwrap();
            assert_eq!(d.finish(buttons, 320.0), Ok(lift));
            assert!(d.draft().is_none());
        }
    }

    #[test]
    fn invalid_begin_does_not_create_contact() {
        let mut d = demo();
        assert_eq!(d.update(point(0.0, 0.0, 0.5), TIP, 0.0), Err(Error::NoContact));
        assert_eq!(d.begin(point(0.0, 0.0, 1.01), TIP, 0.0), Err(Error::InvalidPressure));
        assert_eq!(d.begin(point(f64::NAN, 0.0, 0.5), TIP, 0.0), Err(Error::NonFinitePoint));
        assert_eq!(d.begin(point(0.0, 0.0, 0.5), TIP, f64::INFINITY), Err(Error::InvalidTime));
        assert_eq!(d.begin(point(0.0, 0.0, 0.5), TIP, -1.0), Err(Error::InvalidTime));
        assert!(d.draft().is_none());
        assert_eq!(d.begin(point(0.0, 0.0, 0.5), TIP, 0.0), Ok(Progress::Draft));
    }

    #[test]
    fn bad_draw_input_blocks_publication_and_keeps_all_prior_points() {
        let valid = point(4.0, 2.0, 0.75);
        for (bad, at, cause) in [
            (point(f64::INFINITY, 0.0, 0.5), 6.0, Error::NonFinitePoint),
            (point(0.0, f64::MAX, 0.5), 6.0, Error::PointOutOfRange),
            (point(0.0, 0.0, f32::NAN), 6.0, Error::InvalidPressure),
            (point(0.0, 0.0, -0.1), 6.0, Error::InvalidPressure),
            (valid, 4.0, Error::InvalidTime),
        ] {
            let mut d = demo();
            d.begin(point(0.0, 0.0, 0.5), TIP, 5.0).unwrap();
            d.update(valid, TIP, 5.0).unwrap();
            let prefix = d.draft().unwrap().stroke.clone();
            assert_eq!(d.update(bad, TIP, at), Err(cause));
            assert_eq!(d.update(valid, TIP, 7.0), Err(cause));
            assert_eq!(d.finish(TIP, 8.0), Err(cause));
            assert_eq!(d.draft(), Some(Draft { stroke: &prefix, error: Some(cause) }));
            assert_eq!(d.cancel(), Ok(Cancelled { draft: Some(prefix) }));
        }
    }

    #[test]
    fn invalid_lift_keeps_the_draft_blocked() {
        let mut d = demo();
        d.begin(point(0.0, 0.0, 0.5), TIP, 5.0).unwrap();
        assert_eq!(d.finish(TIP, f64::NEG_INFINITY), Err(Error::InvalidTime));
        assert_eq!(d.finish(TIP, 6.0), Err(Error::InvalidTime));
        assert_eq!(d.draft().unwrap().stroke.samples.len(), 1);
        assert_eq!(d.draft().unwrap().error, Some(Error::InvalidTime));
    }

    #[test]
    fn history_never_partially_fits_or_enters_a_late_lasso() {
        let mut d = demo();
        let q = point(2., 3., 0.5);
        let extra = Sample { x: 8., y: 9., p: 0.7 };
        d.begin(q, TIP, 0.).unwrap();
        d.update_with_history(q, TIP, 1., &[extra, Sample { p: f32::NAN, ..extra }]).unwrap();
        assert_eq!(d.draft().unwrap().stroke.samples.len(), 2);
        d.update_with_history(q, TIP, 2., &[extra, extra]).unwrap();
        assert_eq!(d.draft().unwrap().stroke.samples.len(), 5);
        assert_eq!(d.finish(SIDE, 3.), Ok(Lift::Lasso(vec![(1., 101.5); 3])));

        d.begin(q, TIP, 0.).unwrap();
        let half = MAX_DRAFT_SAMPLES / 2;
        for i in 1..half - 2 { d.update(q, TIP, i as f64).unwrap(); }
        d.update_with_history(q, TIP, half as f64, &[extra, extra]).unwrap();
        let prefix = d.draft().unwrap().stroke;
        assert_eq!(prefix.samples.len(), half - 1);
        assert!(!prefix.samples.contains(&extra));
    }

    #[test]
    fn pixel_draft_replay_stays_aligned_after_history_reclamation() {
        let mut d = demo();
        let raw = point(2., 4., 0.5);
        let refined = point(2.5, 4.5, raw.pressure);
        let mut pixels = Vec::with_capacity(MAX_DRAFT_SAMPLES);
        pixels.push((raw.x, raw.y));
        d.begin(refined, TIP, 0.).unwrap();
        let extra = Sample { x: 8., y: 109., p: 0.7 };
        d.update_with_pixel_history(refined, TIP, 1., &[extra], Some((&mut pixels, raw)),
            std::iter::once((16., 18.))).unwrap();
        for i in 2..MAX_DRAFT_SAMPLES - 1 {
            d.update_with_pixel_history(refined, TIP, i as f64, &[], Some((&mut pixels, raw)), std::iter::empty()).unwrap();
        }
        assert_eq!(pixels.len(), MAX_DRAFT_SAMPLES);
        assert_eq!(pixels[1], (16., 18.));
        let tail = point(20., 24., 0.6);
        d.update_with_pixel_history(tail, TIP, MAX_DRAFT_SAMPLES as f64, &[],
            Some((&mut pixels, tail)), std::iter::empty()).unwrap();
        d.restore_pixel_draft(&pixels).unwrap();
        let samples = &d.draft().unwrap().stroke.samples;
        let (last, prefix) = samples.split_last().unwrap();
        assert_eq!(samples.len(), MAX_DRAFT_SAMPLES);
        assert!(prefix.iter().all(|p| *p == Sample { x: 1., y: 102., p: 0.5 }));
        assert_eq!(*last, Sample { x: 10., y: 112., p: tail.pressure });
    }

    #[test]
    fn full_draft_finishes_at_limit_but_one_extra_point_blocks_it() {
        for overflow in [false, true] {
            let mut d = demo();
            d.begin(point(0.0, 0.0, 0.5), TIP, 0.0).unwrap();
            for i in 1..MAX_DRAFT_SAMPLES {
                let x = i as f64;
                d.update(point(x, x, 0.75), TIP, x).unwrap();
            }
            let prefix = d.draft().unwrap().stroke.clone();
            assert_eq!(prefix.samples.len(), MAX_DRAFT_SAMPLES);
            let end = MAX_DRAFT_SAMPLES as f64;
            if overflow {
                assert_eq!(d.update(point(end, end, 1.0), TIP, end), Err(Error::DraftFull));
                assert_eq!(d.draft(), Some(Draft { stroke: &prefix, error: Some(Error::DraftFull) }));
                assert_eq!(d.finish(TIP, end), Err(Error::DraftFull));
                assert_eq!(d.cancel(), Ok(Cancelled { draft: Some(prefix) }));
            } else {
                assert_eq!(d.finish(TIP, end), Ok(Lift::Finished(prefix)));
            }
            assert!(d.draft().is_none());
        }
    }
}
