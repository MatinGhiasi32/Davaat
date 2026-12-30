//! Display only. The original, ordered draft still goes to lift preflight and the writer.
use super::*;
use crate::demo_adapter::Visible;
use crate::demo_lifecycle::Token;
use crate::demo_ui::Box2;

// A Visible generation pins one immutable page. Adoption retires that generation;
// an unverified base can precede its exact replacement at the same generation.
// While a pen is down, preceding queued lifts are immutable and always drawn first.
pub(super) struct Prefix {
    page: Visible,
    unverified: bool,
    following: usize,
    paper: Look,
    ruler: Option<Ruler>,
    pub(super) rows: GuideRows,
    px: f64,
    token: Option<(Token, u64)>,
    samples: usize,
    base_samples: usize,
}

impl Renderer {
    /// Down and every new freehand batch bypass the ordinary frame timer.
    /// Repeated save polls and pages that need the low-resolution fallback
    /// must not start doing full repaints at pen packet frequency.
    pub(crate) fn new_pen_samples<P: crate::demo_lifecycle::Port>(&self, life: &crate::demo_lifecycle::Life<P>) -> bool {
        let Some(token) = life.live_pen() else { return false };
        self.last_pen != Some(token) || self.live.as_ref().is_some_and(|prefix|
            life.preview().is_some_and(|s| s.samples.len() > prefix.samples))
    }

    /// Call for a plain committed page (no overlay) or a freehand pen draft
    /// (the final overlay). Only an incremental update may limit the paint area.
    pub(crate) fn render_pen(&mut self, page: Visible, token: Option<(Token, u64)>, unverified: bool,
        committed: &[&Stroke], preview: Option<&Stroke>, following: &[&Stroke], rows: &GuideRows,
    ) -> Result<Option<Box2>, Error> {
        self.last_pen = token;
        let draft = following.last().copied().or(preview);
        let Visible { width, height, viewport, .. } = page;
        if let (Some(key), Some(stroke), Some(prefix)) = (token, draft, self.live.as_ref()) {
            let same = prefix.token == Some(key);
            let down = prefix.token.is_none() && !stroke.highlighter;
            if (same || down) && prefix.page == page && prefix.unverified == unverified
                && prefix.following == following.len() && prefix.paper == self.paper
                && prefix.ruler == self.ruler && prefix.px == self.px_per_dip && &prefix.rows == rows
                && stroke.samples.len() >= prefix.samples && stroke.samples.len() <= MAX_DRAFT_SAMPLES
                && stroke.samples.len() <= MAX_FRAME_SAMPLES - prefix.base_samples
            {
                if same && stroke.samples.len() == prefix.samples { return Ok(None); }
                if let Ok(damage) = self.extend_pen(stroke) {
                    let prefix = self.live.as_mut().unwrap();
                    prefix.token = token;
                    prefix.samples = stroke.samples.len();
                    return Ok(damage);
                }
            }
        }

        // Rebase exactly once on a new page or queue. If admission fails retain
        // the existing fallback order: first lift alone, then committed page.
        let mut combined = Vec::new();
        let base = if let (Some(first), Some((_, rest))) = (preview, following.split_last()) {
            if combined.try_reserve_exact(committed.len() + following.len()).is_err() {
                self.render_with_preview(width, height, viewport, committed, preview, &[], rows)?;
                return Ok(None);
            }
            combined.extend_from_slice(committed);
            combined.push(first);
            combined.extend_from_slice(rest);
            &combined[..]
        } else { committed };
        let marker = draft.is_some_and(|s| s.highlighter);
        match self.prepare(width, height, viewport, base, draft, rows, None, false, marker) {
            Ok(_) => self.publish_prepared(),
            Err(e) if draft.is_none() => return Err(e),
            Err(_) => {
                let first = if following.is_empty() { None } else { preview };
                self.render_with_preview(width, height, viewport, committed, first, &[], rows)?;
                return Ok(None);
            }
        }
        if self.native_left.is_some() && token.is_some() == draft.is_some() {
            if marker { self.seed_marker(); }
            self.live = Some(Prefix {
                page, unverified, following: following.len(), paper: self.paper, ruler: self.ruler,
                rows: rows.clone(), px: self.px_per_dip, token, samples: draft.map_or(0, |s| s.samples.len()),
                base_samples: base.iter().map(|s| s.samples.len()).sum(),
            });
        }
        Ok(None)
    }

    // Reuse the existing bounded coverage allocation. X was set only by opaque
    // strokes and this marker. Restore BGRX before the next paint can borrow it.
    fn seed_marker(&mut self) {
        let front = self.front.as_mut().unwrap();
        for (word, pixels) in self.coverage.iter_mut().zip(front.bytes.chunks_mut(4 * COVERAGE_BITS)) {
            *word = CoverageWord { bits: 0, stamp: 1 };
            for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
                if std::mem::take(&mut pixel[3]) != 0 { word.bits |= 1 << i; }
            }
        }
    }

    fn extend_pen(&mut self, stroke: &Stroke) -> Result<Option<Box2>, Error> {
        let prefix = self.live.as_ref().unwrap();
        let view = prefix.page.viewport;
        let first = prefix.samples.saturating_sub(1);
        let front = self.front.as_mut().unwrap();
        let layout = front.layout;
        let (mut left, mut top, mut right, mut bottom) = (layout.w as usize, layout.h as usize, 0, 0);
        let mut work = self.native_left.unwrap();
        // Preflight the complete tail before touching even one published pixel.
        // Include the previous endpoint so a fast, long sweep has no seam.
        segments_from(view, stroke, false, first, |a, b| {
            segment_rows(layout, a, b, &mut work, |y, cols| {
                if !cols.is_empty() {
                    left = left.min(cols.start); right = right.max(cols.end);
                    top = top.min(y); bottom = bottom.max(y + 1);
                }
            })
        })?;
        let coverage = stroke.highlighter.then_some((self.coverage.as_mut_slice(), 1));
        let mut brush = Brush { color: bgrx(stroke.color), coverage };
        let mut band = Band { layout, paper: self.paper, rows: 0..layout.h as usize,
            bytes: &mut front.bytes, ink_rows: &mut front.ink_rows };
        let mut draw = self.native_left.unwrap();
        segments_from(view, stroke, false, first, |a, b| {
            band.segment(a, b, &mut brush, &mut draw, false, |cols| cols)
        }).expect("identical preflight and draw row walker");
        debug_assert_eq!(draw, work);
        self.native_left = Some(work);
        front.scroll = None;
        Ok((left < right && top < bottom).then(|| Box2 { x: left as i32, y: top as i32,
            w: (right - left) as i32, h: (bottom - top) as i32 }))
    }
}
