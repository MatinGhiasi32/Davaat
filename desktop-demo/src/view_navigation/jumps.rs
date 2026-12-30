//! View-only Tools and Overview commands. The saved place uses the same
//! DPI-independent zoom and writing-side anchor as a session page bookmark.
use super::{Limits, Navigation, Viewport};

// A paper edit (including Undo/Redo) can change which edge a new bookmark
// would measure. Decode Return with the edge used at the time of the jump.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct JumpOrigin {
    saved: Viewport,
    right: bool,
}

impl Limits {
    pub(crate) fn fit_width(self, view: Viewport, span: Option<(f32, f32)>) -> Viewport {
        let Some((left, right)) = span else { return view };
        let (left, right) = (f64::from(left), f64::from(right));
        let width = right - left;
        // Leave 12 page points on each side when possible. At minimum zoom
        // prefer the start of the line to losing both ends of a long line.
        let scale = self.scale(self.normal.min(self.width / (width + 24.)));
        let visible = self.width / scale;
        let x = if width <= visible {
            left - (visible - width) / 2.
        } else if self.right {
            right - visible
        } else {
            left
        };
        self.bound(scale, x, view.scroll_y_pt())
    }

    pub(crate) fn return_view(self, origin: JumpOrigin) -> Viewport {
        let saved = origin.saved;
        if !origin.right { return self.restore(saved); }
        let scale = self.scale(saved.scale() * self.normal);
        self.bound(scale, saved.scroll_x_pt() - self.width / scale, saved.scroll_y_pt())
    }
}

impl Navigation {
    /// A rejected, interrupted or no-op jump must not consume the old Return.
    /// Only publish this origin when the corresponding sharp view is adopted.
    pub(crate) fn set_jump(&mut self, target: Viewport, view: Viewport, normal: f64) {
        self.set_target(target, view);
        if self.target.is_some() {
            self.jump_from = Some(JumpOrigin {
                saved: self.place(view, normal, self.start),
                right: self.start.right(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view_navigation::Jump;
    use nightink::model::WritingStart;

    #[test]
    fn fit_width_keeps_top_and_caps_zoom_or_prefers_the_writing_side() {
        for start in [WritingStart::LEFT, WritingStart::RIGHT] {
            for w in [80, 480, 1200] {
                let l = Limits::new(w, 700, 2.).with_content((-500., -300.)).for_start(start);
                let v = l.bound(5., 500., -80.);
                assert_eq!(l.fit_width(v, None), v);
                let small = l.fit_width(v, Some((100., 110.)));
                assert_eq!((small.scale(), small.scroll_y_pt()), (l.normal, -80.));
                let fitted = l.fit_width(v, Some((-200., 1200.)));
                let left = fitted.scroll_x_pt();
                let right = left + l.width / fitted.scale();
                assert_eq!(fitted.scroll_y_pt(), -80.);
                if w == 1200 {
                    assert!(left <= -200. && right >= 1200. && fitted.scale() < l.normal);
                } else {
                    assert_eq!(fitted.scale(), 0.25 * l.normal);
                    if start.right() { assert_eq!(right, 1200.); } else { assert_eq!(left, -200.); }
                }
            }
        }
    }

    #[test]
    fn cancelled_superseded_and_noop_jumps_do_not_offer_an_origin() {
        let l = Limits::new(720, 880, 2.);
        let mut nav = Navigation::default();
        let here = l.bound(3., 40., 200.);
        let top = l.jump(here, Jump::Top, None);
        let last = l.jump(here, Jump::Last, Some((50., 4200.)));
        nav.set_jump(here, here, l.normal);
        assert_eq!(nav.settled(here), None);
        nav.set_jump(top, here, l.normal);
        nav.cancel();
        assert_eq!(nav.settled(top), None);
        nav.set_jump(top, here, l.normal);
        nav.set_jump(last, here, l.normal);
        assert_eq!(nav.settled(top), None);
        assert_eq!(l.return_view(nav.settled(last).unwrap()), here);
    }
}
