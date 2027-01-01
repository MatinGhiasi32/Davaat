//! Right-hand list viewport, in fractional rows so DPI changes do not lose position.
use super::{Box2, Geometry};
use nightink::library::{ListRows, MAX_LIBRARY_OFFSET, MAX_LIBRARY_ROWS};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct View {
    pub bounds: Box2,
    pub offset: f64,
    pub row: i32,
}

impl View {
    pub fn new(g: Geometry, offset: f64) -> Self {
        let row = g.metrics.px(44);
        let header = g.metrics.px(68);
        // Whole resting slots keep the first and last targets fully hittable;
        // fractional travel exposes two clipped rows, never a partial command
        // at the initial position or after a held reorder step.
        let room = ((g.panel.h - header) / row).clamp(0, MAX_LIBRARY_ROWS as i32 - 2);
        let bounds = Box2 { y: g.panel.y + header, h: room * row, ..g.panel };
        Self { bounds, row, offset }
    }
    pub fn room(self) -> f64 { f64::from(self.bounds.h) / f64::from(self.row) }
    pub fn wheel(delta: i16) -> f64 { -f64::from(delta) / 40. }
    pub fn visible(self, rows: &ListRows<'_>) -> (f64, f64) {
        let low = rows.offset as f64;
        let high = (low + rows.snapshot.rows.len() as f64 - self.room()).max(low);
        (low, high)
    }
    pub fn initially(self, rows: &ListRows<'_>, first: Option<usize>, current: bool) -> f64 {
        let (low, high) = self.visible(rows);
        if let Some(first) = first { return (first as f64).clamp(low, high); }
        let active = current.then(|| rows.indexed().find(|(_, r)| Some(r.id) == rows.snapshot.page)).flatten();
        let Some((index, _)) = active else { return low };
        let index = index as f64;
        if index + 1. <= low + self.room() { low }
        else { (index - (self.room() / 2.).floor()).clamp(low, high) }
    }
    pub fn replacement(self, rows: &ListRows<'_>, wanted: f64) -> Option<usize> {
        let (low, high) = self.visible(rows);
        // Leave at least one row of overlap even in unusually tall clients.
        let stride = ((MAX_LIBRARY_ROWS as f64 - self.room()).floor() as usize / 2).clamp(1, MAX_LIBRARY_ROWS / 2);
        if wanted < low && rows.offset > 0 {
            Some(rows.offset.saturating_sub(stride))
        } else if wanted > high && rows.snapshot.next_offset.is_some() && rows.offset < MAX_LIBRARY_OFFSET {
            Some((rows.offset + stride).min(MAX_LIBRARY_OFFSET))
        } else { None }
    }
}

/// The ordinary navigation recognizer still admits/rejects the touch. This
/// only decides whether a contact already on the list becomes a scroll.
#[derive(Clone, Copy)]
pub(crate) struct Finger {
    pub id: u32,
    down: (f64, f64),
    last: f64,
    time: u32,
    can_hold: bool,
    scrolling: bool,
}
impl Finger {
    pub fn new(id: u32, at: (f64, f64), time: u32, can_hold: bool) -> Self {
        Self { id, down: at, last: at.1, time, can_hold, scrolling: false }
    }
    pub fn update(&mut self, at: (f64, f64), time: u32, slop: f64, hold_slop: f64) -> Option<f64> {
        if !self.scrolling {
            if self.can_hold && time.wrapping_sub(self.time) >= super::hold::HOLD_MS { return None; }
            let distance = (at.0 - self.down.0).hypot(at.1 - self.down.1);
            let within = if self.can_hold { distance < hold_slop } else { distance <= slop };
            if within { return None; }
            self.scrolling = true;
        }
        let delta = self.last - at.1;
        self.last = at.1;
        Some(delta)
    }
    pub fn scrolling(self) -> bool { self.scrolling }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_ui::Metrics;
    use nightink::library::{LibraryKind, LibraryRow, LibrarySnapshot};

    fn rows(count: usize, next: Option<usize>) -> LibrarySnapshot {
        LibrarySnapshot { next_offset: next, page_list: None, truncated: false, page: None,
            pens: Default::default(), rows: (0..count).map(|id| LibraryRow {
                id: id as nightink::model::Id + 2, parent: Some(1), kind: LibraryKind::Page, name: String::new(),
                name_truncated: false, starred: false, color: [0; 3], level: 0, deleted: None,
            }).collect() }
    }

    #[test]
    fn scroll_window_keeps_boundary_coordinates_and_clamps_ends() {
        let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
        let view = View::new(g, 0.);
        let first = rows(64, Some(64));
        let first = ListRows { parent: Some(1), offset: 0, snapshot: &first };
        let (top, edge) = view.visible(&first);
        assert_eq!(top, 0.);
        assert_eq!(view.replacement(&first, -1.), None);
        let next_offset = view.replacement(&first, edge + 0.25).unwrap();
        let next = rows(70 - next_offset, None);
        let next = ListRows { parent: Some(1), offset: next_offset, snapshot: &next };
        let (low, bottom) = view.visible(&next);
        assert!(low < edge && edge + 0.25 < bottom, "the viewport fits both windows at the seam");
        assert_eq!(view.replacement(&next, bottom + 2.), None);
        assert_eq!(view.replacement(&next, low - 0.25), Some(0));
    }

    #[test]
    fn a_released_quick_flick_moves_in_dip_without_a_tap() {
        use crate::view_navigation::Glide;
        use std::time::{Duration, Instant};
        let mut f = Finger::new(7, (0., 100.), 100, true);
        let mut glide = Glide::default();
        glide.sample(100, (0., 100.));
        assert_eq!(f.update((0., 90.), 115, 5., 8.), Some(10.));
        glide.sample(115, (0., 90.));
        assert_eq!(f.update((0., 72.), 130, 5., 8.), Some(18.));
        glide.sample(130, (0., 72.));
        let now = Instant::now();
        glide.release(130, now);
        assert!(f.scrolling() && glide.active());
        assert!(glide.step(now + Duration::from_millis(16)).is_some_and(|(_, dy)| dy < 0.));
        glide.clear();
        assert!(!glide.active());
    }

    #[test]
    fn wheel_keeps_small_deltas() {
        assert_eq!(View::wheel(-120), 3.);
        assert_eq!(View::wheel(1), -0.025);
    }

    #[test]
    fn quick_drag_is_not_a_tap_and_holding_does_not_scroll() {
        let mut f = Finger::new(1, (4., 40.), 50, true);
        assert_eq!(f.update((4., 38.), 55, 6., 8.), None);
        assert_eq!(f.update((4., 30.), 60, 6., 8.), Some(10.));
        assert_eq!(f.update((4., 29.5), 65, 6., 8.), Some(0.5));
        assert!(f.scrolling());
        let mut hold = Finger::new(1, (4., 40.), 50, true);
        assert_eq!(hold.update((4., 33.), 200, 6., 8.), None); // wobble stays eligible for a hold
        assert_eq!(hold.update((4., 30.), 550, 6., 8.), None);
        assert!(!hold.scrolling());
    }
}
