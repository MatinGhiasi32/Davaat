//! Display-only evidence for bounded late guide rows. No input or ordinary paint authority.
use crate::demo_adapter::Visible;
use crate::demo_bitmap::GuideRows;
use crate::demo_lifecycle::PaintTag;
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct GuideKey {
    pub view: Visible,
    pub tag: PaintTag,
}

#[derive(Clone, Copy)]
pub(crate) struct PaintRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Bounding edges are evidence only for an affirmatively single rectangular effective clip.
pub(crate) fn clip_covers_canvas(
    single_rectangle: bool,
    clip: PaintRect,
    canvas: PaintRect,
) -> bool {
    single_rectangle
        && canvas.left < canvas.right
        && canvas.top < canvas.bottom
        && clip.left <= canvas.left
        && clip.top <= canvas.top
        && clip.right >= canvas.right
        && clip.bottom >= canvas.bottom
}

/// Native row proof is independent of ordinary canvas authority. Each row has its own complete
/// one-scanline report, and a short copy or a sent-event veto stops the one bounded batch.
pub(crate) fn copy_late_rows<'a>(
    rows: impl Iterator<Item = (usize, &'a [u8])>,
    mut continuing: impl FnMut() -> bool,
    mut copy: impl FnMut(usize, &[u8]) -> i32,
) -> GuideRows {
    let mut copied = GuideRows::default();
    for (y, bytes) in rows {
        if !continuing() || copy(y, bytes) != 1 {
            break;
        }
        copied.insert(y);
    }
    copied
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Late {
    AwaitingPlan,
    InFlight,
    Done,
}

struct Display {
    key: GuideKey,
    rows: GuideRows,
    late: Late,
}

#[derive(Default)]
pub(crate) struct GuidePaint {
    staged: RefCell<Option<Display>>,
    shown: RefCell<Option<Display>>,
    // Checked around optional native operations. Sent callbacks never borrow a display or bitmap.
    veto: Cell<bool>,
}

impl GuidePaint {
    pub fn shown_rows(&self, view: Visible) -> GuideRows {
        self.shown
            .borrow()
            .as_ref()
            .filter(|d| {
                d.key.view
                    == Visible {
                        generation: d.key.view.generation,
                        ..view
                    }
            })
            .map_or_else(GuideRows::default, |d| d.rows.clone())
    }

    pub fn stage(&self, key: GuideKey, rows: GuideRows, awaiting_plan: bool) {
        self.defer();
        let late = if awaiting_plan {
            Late::AwaitingPlan
        } else {
            Late::Done
        };
        *self.staged.borrow_mut() = Some(Display { key, rows, late });
    }

    pub fn withdraw(&self) {
        self.defer();
        *self.staged.borrow_mut() = None;
    }

    pub fn defer(&self) {
        self.veto.set(true);
    }

    // Invoke only on actual ordinary complete paint success, not on worker readiness or staging.
    // Repainting the same ordinary tag doesn't rearm or undo a completed late update.
    pub fn painted(&self, key: GuideKey) {
        let mut staged = self.staged.borrow_mut();
        if staged.as_ref().is_some_and(|d| d.key == key) {
            *self.shown.borrow_mut() = staged.take();
        }
    }

    pub fn awaiting(&self, key: GuideKey) -> bool {
        self.has_state(key, Late::AwaitingPlan)
    }

    pub fn begin_late(&self, key: GuideKey, idle: bool) -> bool {
        if !idle {
            return false;
        }
        let mut shown = self.shown.borrow_mut();
        let Some(display) = shown
            .as_mut()
            .filter(|d| d.key == key && d.late == Late::AwaitingPlan)
        else {
            return false;
        };
        display.late = Late::InFlight;
        self.veto.set(false);
        true
    }

    pub fn continuing(&self, key: GuideKey) -> bool {
        !self.veto.get() && self.has_state(key, Late::InFlight)
    }

    pub fn finish_late(&self, key: GuideKey, copied: GuideRows) -> bool {
        let mut shown = self.shown.borrow_mut();
        let Some(display) = shown
            .as_mut()
            .filter(|d| d.key == key && d.late == Late::InFlight)
        else {
            return false;
        };
        display.late = Late::Done; // no retry loop, even if allocation, coverage or copying failed
        if self.veto.get() {
            return false;
        }
        display.rows = copied; // late is armed only on an otherwise guide-free ordinary frame
        true
    }

    fn has_state(&self, key: GuideKey, state: Late) -> bool {
        self.shown
            .borrow()
            .as_ref()
            .is_some_and(|d| d.key == key && d.late == state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_lifecycle::Scope;
    use crate::demo_view::Viewport;

    fn key(n: u64) -> GuideKey {
        GuideKey {
            view: Visible {
                scope: Scope {
                    session: 1,
                    library: 2,
                    page: 3,
                    activation: n,
                },
                generation: n,
                viewport: Viewport::new(1.0, 800.0).unwrap(),
                width: 40,
                height: 90,
            },
            tag: PaintTag {
                generation: n,
                raster: n,
            },
        }
    }

    #[test]
    fn simple_full_coverage_only_complex_and_clipped_are_refused() {
        let canvas = PaintRect {
            left: 360,
            top: 0,
            right: 400,
            bottom: 90,
        };
        let whole = PaintRect { left: 0, ..canvas };
        assert!(clip_covers_canvas(true, whole, canvas));
        assert!(!clip_covers_canvas(false, whole, canvas)); // complex/hollow, or unknown
        for bounds in [
            PaintRect {
                right: 399,
                ..whole
            },
            PaintRect { top: 1, ..whole },
            PaintRect {
                bottom: 89,
                ..whole
            },
            PaintRect { left: 361, ..whole },
        ] {
            assert!(!clip_covers_canvas(true, bounds, canvas));
        }
    }

    #[test]
    fn no_late_work_before_real_paint_or_while_busy_and_no_second_attempt() {
        let state = GuidePaint::default();
        let exact = key(1);
        state.stage(exact, GuideRows::default(), true);
        assert!(!state.begin_late(exact, true));
        state.painted(exact);
        assert!(state.awaiting(exact));
        assert!(!state.begin_late(exact, false));
        assert!(state.awaiting(exact));
        assert!(state.begin_late(exact, true));
        assert!(state.continuing(exact));
        state.defer();
        assert!(!state.continuing(exact));
        assert!(!state.finish_late(exact, GuideRows::default()));
        state.painted(exact);
        assert!(!state.begin_late(exact, true));
    }

    #[test]
    fn a_short_or_failed_row_never_enters_the_painted_set_and_ends_the_batch() {
        for failure in [-1, 0, 2] {
            let mut observed = Vec::new();
            let copied = copy_late_rows(
                [(40, &[][..]), (41, &[][..]), (42, &[][..])].into_iter(),
                || true,
                |y, _| {
                    observed.push(y);
                    if y == 41 {
                        failure
                    } else {
                        1
                    }
                },
            );
            assert_eq!(observed, [40, 41]);
            assert_eq!(copied.iter().collect::<Vec<_>>(), [40]);
        }
        assert!(copy_late_rows(
            [(40, &[][..])].into_iter(),
            || false,
            |_, _| panic!("a deferred late draw may not copy a row")
        )
        .is_empty());
    }

    #[test]
    fn stale_activation_cannot_commit_and_completed_rows_stay_fixed() {
        let state = GuidePaint::default();
        let a = key(1);
        let b = key(2);
        let mut rows = GuideRows::default();
        rows.insert(41);
        state.stage(a, GuideRows::default(), true);
        state.painted(a);
        assert!(state.begin_late(a, true));
        state.stage(b, GuideRows::default(), true);
        state.painted(b);
        assert!(!state.finish_late(a, rows.clone()));
        assert!(state.awaiting(b));
        assert!(state.begin_late(b, true));
        assert!(state.finish_late(b, rows.clone()));
        state.painted(b);
        assert!(!state.awaiting(b));
        assert_eq!(state.shown_rows(b.view), rows);
        assert_eq!(state.shown_rows(a.view), GuideRows::default());
    }
}
