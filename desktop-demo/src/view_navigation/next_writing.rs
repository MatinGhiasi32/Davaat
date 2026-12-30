//! A tap reads only the current frame's complete, in-memory page.
use super::{Limits, Viewport};
use crate::demo_ui::Status;
use nightink::export_layout::ExportDocument;
use nightink::ink::{radius, Sample, Stroke};
use nightink::model::Rect;

const WAIT: &str = "Page not ready";
const UNAVAILABLE: &str = "Next writing unavailable";
const EMPTY: &str = "Page is empty";
const END: &str = "No more writing below";

impl Status {
    /// A canvas-only jump does not repaint an old hint. Request a control repair.
    pub(crate) fn clear_writing_hint(&mut self) -> bool {
        if !matches!(self, Self::Info(WAIT | UNAVAILABLE | EMPTY | END)) { return false; }
        *self = Self::default();
        true
    }
}

impl Limits {
    pub(crate) fn next_writing(self, view: Viewport, page: Result<(String, ExportDocument), &'static str>)
        -> Result<Viewport, &'static str>
    {
        let (_, doc) = page.map_err(|why| match why {
            "Preparing page; try Export PDF again" | "Wait for the page to save, then retry" | "Page changed; retry" => WAIT,
            _ => UNAVAILABLE,
        })?;
        let bounds = doc.item_bounds().ok_or(UNAVAILABLE)?;
        self.after_gap(view, bounds)
    }

    fn after_gap<'a>(self, view: Viewport, bounds: impl Iterator<Item = (Rect, Option<&'a Stroke>)>)
        -> Result<Viewport, &'static str>
    {
        let mut bounds = bounds.peekable();
        if bounds.peek().is_none() { return Err(EMPTY); }
        let (x, y) = (view.scroll_x_pt(), view.scroll_y_pt());
        let (w, h) = (self.width / view.scale(), self.height / view.scale());
        let mut items: Vec<_> = bounds.filter(|(b, _)| f64::from(b.y1) > y).collect();
        items.sort_unstable_by(|(a, _), (b, _)| a.y0.total_cmp(&b.y0));

        // The entire page width counts, even when panned. A small mark inside
        // a taller one must not move the start of the next blank band upwards.
        let mut bottom = y;
        for (i, (mark, _)) in items.iter().enumerate() {
            let top = f64::from(mark.y0);
            if top - bottom < h / 2. {
                bottom = bottom.max(f64::from(mark.y1));
                continue;
            }
            // Look at individual marks on the first line, not their union:
            // two columns may have only empty paper between them.
            let mut line = Rect::EMPTY;
            let mut visible = false;
            for &(mut b, ink) in &items[i..] {
                if b.y0 > mark.y1 || f64::from(b.y0) >= top + h / 2. { break; }
                // A tall diagonal can cross the current pan only below the landing.
                // Use the top pressure disc, not the empty corner of its bounds.
                if let Some(s) = ink.filter(|_| f64::from(b.y1) > top + 0.9 * h) {
                    let edge = |p: &Sample| p.y - radius(s, p.p);
                    let p = s.samples.iter().min_by(|a, b| edge(a).total_cmp(&edge(b))).ok_or(UNAVAILABLE)?;
                    let r = radius(s, p.p);
                    b.x0 = p.x - r;
                    b.x1 = p.x + r;
                }
                line = line.union(&b);
                visible |= f64::from(b.x0) < x + w && f64::from(b.x1) > x;
            }
            let left = if visible { x }
                else if self.right { f64::from(line.x1) - 0.9 * w }
                else { f64::from(line.x0) - 0.1 * w };
            let target = self.bound(view.scale(), left, top - 0.1 * h);
            if target != view { return Ok(target); }
            break; // Already at the lower pan limit.
        }
        Err(END)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightink::export_layout::ExportPageInput;
    use nightink::model::{Item, PageStyle, WritingStart};

    #[test]
    fn repeated_taps_start_at_the_visible_top_and_count_full_width_gaps() {
        let limits = Limits::new(600, 800, 1.);
        let mut view = limits.bound(2., 500., 100.); // 300 by 400 points
        let picture = Item::image(1, 1, 1, Rect::new((-200., 640.), (1200., 870.)));
        let bounds = [
            Rect::new((550., 1070.), (580., 1100.)),
            Rect::new((10., 50.), (80., 250.)), // spans the top, outside the horizontal pan
            Rect::new((100., 110.), (110., 130.)),
            Rect::new((550., 449.), (560., 500.)), // only 199 points of blank paper
            picture.bounds,
            Rect::new((520., 1300.), (550., 1400.)),
        ];
        let tap = |v| limits.after_gap(v, bounds.into_iter().map(|b| (b, None)));
        for top in [1030., 1260.] {
            view = tap(view).unwrap();
            assert_eq!(view, Viewport::with_offset(2., 500., top).unwrap());
        }
        assert_eq!(tap(view), Err("No more writing below"));
        // Count only the part of the gap below the visible top.
        assert_eq!(tap(limits.bound(2., 500., 900.)).unwrap(), view);
    }

    #[test]
    fn signed_picture_and_wide_ink_keep_visible_pan_or_reveal_the_start_side() {
        let limits = Limits::new(300, 400, 1.).with_content((-1600., 0.));
        let picture = Item::image(1, 1, 1, Rect::new((-1500., 200.), (-400., 400.)));
        let mark = Item::ink(2, 2, Stroke {
            samples: vec![Sample { x: 401., y: 601., p: 0.5 }, Sample { x: 1399., y: 601., p: 0.5 }],
            color: [0; 3], width_pt: 2., highlighter: false,
        });
        let doc = ExportDocument::try_new(&[ExportPageInput {
            page_id: 1, style: &PageStyle::default(), items: &[mark],
        }]).unwrap();
        for (start, first, second) in [(WritingStart::LEFT, -1530., 370.), (WritingStart::RIGHT, -670., 1130.)] {
            let l = limits.for_start(start);
            let tap = |x, y| l.after_gap(l.bound(1., x, y), doc.item_bounds().unwrap().chain([(picture.bounds, None)])).unwrap();
            assert_eq!(tap(0., 0.), l.bound(1., first, 160.));
            assert_eq!(tap(-1000., 0.), l.bound(1., -1000., 160.));
            assert_eq!(tap(first, 160.), l.bound(1., second, 560.));
            assert_eq!(tap(800., 160.), l.bound(1., 800., 560.));
        }
    }

    #[test]
    fn empty_unavailable_and_end_of_page_produce_no_target() {
        let l = Limits::new(600, 400, 1.);
        let v = l.bound(1., 600., 900.);
        assert_eq!(l.next_writing(v, Err("Preparing page; try Export PDF again")), Err("Page not ready"));
        assert_eq!(l.after_gap(v, std::iter::empty()), Err("Page is empty"));
        assert_eq!(l.after_gap(v, [(Rect::new((1., 5.), (2., 6.)), None)].into_iter()), Err("No more writing below"));
    }

    fn diagonal() -> ExportDocument {
        let mark = Item::ink(1, 1, Stroke {
            samples: vec![Sample { x: 900., y: 600., p: 0.5 }, Sample { x: 100., y: 1400., p: 0.5 }],
            color: [0; 3], width_pt: 2., highlighter: false,
        });
        ExportDocument::try_new(&[ExportPageInput {
            page_id: 1, style: &PageStyle::default(), items: &[mark],
        }]).unwrap()
    }

    #[test]
    fn tall_diagonal_lands_on_its_top_not_a_blank_corner() {
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            let l = Limits::new(300, 400, 1.).for_start(start);
            let tap = |x| l.next_writing(l.bound(1., x, 0.), Ok((String::new(), diagonal()))).unwrap();
            let v = tap(0.);
            assert_eq!(v.scroll_y_pt(), 559.);
            assert!((0. ..300.).contains(&(900. - v.scroll_x_pt())));
            assert_eq!(tap(800.).scroll_x_pt(), 800.);
        }
    }

    #[test]
    fn refusal_is_not_pending_and_success_requests_a_hint_repair() {
        let l = Limits::new(300, 400, 1.);
        let view = l.bound(1., 0., 0.);
        let why = l.next_writing(view, Err("Page too large or contains unsupported items")).unwrap_err();
        assert_eq!(why, "Next writing unavailable");
        assert!(l.next_writing(view, Ok((String::new(), diagonal()))).is_ok());
        for hint in [why, "Page not ready", "No more writing below", "Page is empty"] {
            let mut status = Status::Info(hint);
            assert!(status.clear_writing_hint());
            assert_eq!(status.text(), "");
            assert!(!status.clear_writing_hint());
        }
        assert!(!Status::Warning("Save failed").clear_writing_hint());
        assert!(!Status::Info("Library updated").clear_writing_hint());
    }

    #[test]
    fn thirty_thousand_unordered_marks_and_a_gap() {
        let l = Limits::new(600, 400, 1.);
        let marks = (0..30_000).map(|i| {
            let y = ((i * 7919) % 30_000) as f32;
            Rect::new((50., y), (80., y + 1.))
        });
        let all = marks.chain([Rect::new((20., 30_200.), (30., 30_210.))]);
        assert_eq!(l.after_gap(l.bound(1., 0., 0.), all.map(|b| (b, None))).unwrap().scroll_y_pt(), 30_160.);
    }
}
