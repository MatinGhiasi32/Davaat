//! A place on the paper, never a transform on its contents. Decode once per style;
//! painting and navigation need only this small copy, not a scan of the style or ink.
use super::{key_of, PageStyle};
use crate::defaults::{MARGIN_X_PT, PAGE_WIDTH_PT};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WritingStart {
    right: bool,
    edge: f64,
    infinite: bool,
    // Extra room to revisit ink made past the usual right edge on Infinite paper.
    extra_right: f64,
}

impl WritingStart {
    pub const LEFT: Self = Self { right: false, edge: 0.0, infinite: false, extra_right: 0. };
    pub const RIGHT: Self = Self { right: true, edge: PAGE_WIDTH_PT, ..Self::LEFT };

    pub fn infinite(self) -> bool { self.infinite }
    /// On a bounded page overhang may still be viewed, not used to place new items.
    pub fn paper_width(self) -> f64 { self.extra_right.max(PAGE_WIDTH_PT) }
    pub fn item_x_limit(self) -> f64 {
        if self.infinite { f64::from(crate::editor::MAX_COORD) } else { PAGE_WIDTH_PT }
    }
    pub(crate) fn edit_min(self, content: (f64, f64), top: Option<f32>) -> (f64, f64) {
        if self.infinite { return content; }
        (content.0, content.1.min(f64::from(top.unwrap_or(0.))))
    }
    /// The editable surface is not the scrollable overhang. Ordinary pages
    /// keep the signed leading edge of their live marks, even on RTL paper.
    pub fn item_bounds(self, overhang: (f64, f64)) -> super::Rect {
        let max = crate::editor::MAX_COORD;
        let (x0, y0) = if self.infinite { (-max, -max) } else { (overhang.0 as f32, overhang.1 as f32) };
        super::Rect { x0, y0, x1: self.item_x_limit() as f32, y1: max }
    }
    pub fn right(self) -> bool { self.right }
    pub fn edge(self) -> f64 { self.edge }
    pub fn margin(self) -> f64 {
        let inset = f64::from(MARGIN_X_PT);
        if self.right { self.edge - inset } else { self.edge + inset }
    }
    pub(crate) fn sheet(self, width: f64) -> (f64, f64) {
        if self.right { (self.edge - width, self.edge) } else { (self.edge, self.edge + width) }
    }

    // Invalid or ambiguous keys invalidate the pair. Keep the original text verbatim.
    pub(super) fn read(text: &str) -> Option<Self> {
        let mut start = Self::read_anchor(text).unwrap_or_default();
        for part in text.split(';') {
            if let Some(value) = part.strip_prefix("canvas=") { start.infinite = value == "infinite"; }
            if let Some(value) = part.strip_prefix("canvas_right=") {
                start.extra_right = value.parse().ok().filter(|x| (PAGE_WIDTH_PT..=f64::from(crate::editor::MAX_COORD)).contains(x)).unwrap_or(0.);
            }
        }
        Some(start)
    }

    fn read_anchor(text: &str) -> Option<Self> {
        let (mut dir, mut edge) = (None, None);
        for part in text.split(';') {
            match key_of(part) {
                "dir" if dir.is_none() => dir = Some(match part {
                    "dir=ltr" => Self::LEFT,
                    "dir=rtl" => Self::RIGHT,
                    _ => return None,
                }),
                "edge" if edge.is_none() => {
                    let x = part.strip_prefix("edge=")?.parse::<f64>().ok()?;
                    if !(0.0..=PAGE_WIDTH_PT).contains(&x) { return None; }
                    edge = Some(x);
                }
                "dir" | "edge" => return None,
                _ => {}
            }
        }
        let mut start = dir.unwrap_or_default();
        if let Some(x) = edge { start.edge = x; }
        Some(start)
    }

    /// V is the page area at 100%, independent of the current zoom. The owner supplies
    /// the bounds of *live* marks, including offscreen pictures, only on an explicit switch.
    pub(crate) fn switched(self, v: f64, ink: Option<(f64, f64)>) -> Self {
        let Some((left, right)) = ink else { return if self.right { Self::LEFT } else { Self::RIGHT } };
        let edge = if self.right {
            if left < v { 0.0 } else { (self.edge - v).min(left - 45.0).max(0.0) }
        } else if right > PAGE_WIDTH_PT - v {
            PAGE_WIDTH_PT
        } else {
            (self.edge + v).max(right + 45.0).min(PAGE_WIDTH_PT)
        };
        Self { right: !self.right, edge, ..Self::LEFT }
    }
}

impl PageStyle {
    /// None means Infinite. Keep dir and edge as the home position, text direction
    /// and fallback for old readers. The other edge belongs only to this page.
    pub(crate) fn setup(&mut self, right: Option<bool>, width: f64, ink: Option<(f64, f64)>) {
        let old = self.look.start;
        let Some(right) = right else {
            if !old.infinite {
                self.put("canvas", Some("infinite"));
                self.look.start.infinite = true;
            }
            return;
        };
        if !old.infinite && old.right == right { return; }
        if old.infinite {
            self.put("canvas", None);
            self.look.start.infinite = false;
            // Negative overhang is live-indexed. Leave ordinary positive limits in
            // place unless an Infinite page actually extended past its right edge.
            let end = ink.map_or(0., |(_, x)| x);
            let reach = if end > PAGE_WIDTH_PT { (end + 24.).min(old.item_x_limit()) } else { 0. };
            self.put("canvas_right", (reach > 0.).then(|| reach.to_string()).as_deref());
            self.look.start.extra_right = reach;
        }
        if right == old.right { return; }
        // Unlike recomputing from today's zoom/window/ink this is reversible,
        // even for an imported page with a short custom origin.
        let prefix = if right { "r:" } else { "l:" };
        let saved = self.values("other_edge").last().and_then(|v| v.strip_prefix(prefix)?.parse::<f64>().ok())
            .filter(|x| (0.0..=PAGE_WIDTH_PT).contains(x));
        let mut next = old.switched(width, ink);
        if let Some(edge) = saved { next.edge = edge; }
        let previous = if old.right { "r" } else { "l" };
        self.put("other_edge", Some(&format!("{previous}:{}", old.edge)));
        let reach = self.look.start.extra_right;
        self.set_start(next);
        self.look.start.extra_right = reach;
    }

    pub(crate) fn set_start(&mut self, start: WritingStart) {
        self.put("dir", Some(if start.right { "rtl" } else { "ltr" }));
        let natural = if start.right { WritingStart::RIGHT } else { WritingStart::LEFT };
        let edge = (start != natural).then(|| start.edge.to_string());
        self.put("edge", edge.as_deref());
        self.look.start = start;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_start_is_safe_but_preserved_until_explicit_choice() {
        let old = PageStyle::default();
        assert!(!old.encode().contains("dir="));
        assert!(!old.encode().contains("edge="));
        for broken in ["dir=rtl;edge=-1", "dir=rtl;edge=NaN", "edge=inf", "dir=rtl;edge=3072.001",
            "dir=x;edge=10", "dir=rtl;edge=", "dir=rtl;edge=oops", "dir=rtl;edge", "dir=rtl;dir=ltr",
            "dir=rtl;edge=75;edge=60", "edge=1e400"] {
            let mut style = PageStyle::decode(broken);
            assert_eq!(style.look(), old.look(), "{broken}");
            assert_eq!(style.for_new_page().look(), old.look());
            style.set_spacing(20.);
            assert!(style.encode().starts_with(broken));
            style.set_start(WritingStart::RIGHT);
            assert_eq!(PageStyle::decode(&style.encode()).look().start, WritingStart::RIGHT);
        }
        assert_eq!(PageStyle::decode("edge=140").look().start.margin(), 177.5);
    }

    #[test]
    fn a_switch_is_based_on_live_ink_and_normal_width_not_zoom() {
        let (l, r) = (WritingStart::LEFT, WritingStart::RIGHT);
        assert_eq!(l.switched(900., None), r);
        assert_eq!(r.switched(900., None), l);
        for (v, ink, edge) in [(900., (50., 850.), 900.), (900., (50., 890.), 935.),
            (540., (50., 870.), 915.), (900., (0., 400.), 900.), (900., (2200., 3072.), 3072.)] {
            let start = l.switched(v, Some(ink));
            assert!(start.right());
            assert_eq!(start.edge(), edge);
            assert_eq!(start.margin(), edge - 37.5);
            if ink.0 < v { assert_eq!(start.switched(v, Some(ink)), l); }
        }
        assert_eq!(r.switched(900., Some((2300., 3020.))).edge(), 2172.);
        assert_eq!(r.switched(900., Some((1200., 3020.))).edge(), 1155.);
        assert_eq!(r.switched(900., Some((0., 3072.))), l);
    }

    #[test]
    fn only_dir_carries_to_the_next_page() {
        let mut style = PageStyle::decode("future=abc;dir=rtl;edge=899.75;keep=1+2;breaks=100");
        let child = style.for_new_page();
        assert_eq!(child.look().start, WritingStart::RIGHT);
        assert_eq!(PageStyle::decode(&child.encode()), child);
        assert_eq!(PageStyle::text_for_any_page("dir=rtl;edge=9;breaks=11;keep=2+3"), "dir=rtl");
        assert!(!child.encode().contains("edge="));
        style.set_start(WritingStart::RIGHT.switched(900., Some((2500., 3072.))));
        assert_eq!(PageStyle::decode(&style.encode()), style);
        assert!(style.encode().contains("future=abc;dir=ltr;edge=2172;keep=1+2;breaks=100"));
        assert_eq!(style.for_new_page().look().start, WritingStart::LEFT);
    }
}

#[cfg(test)]
mod setup_tests {
    use super::*;

    #[test]
    fn setup_old_pages_round_trip_anchors_even_after_resize_and_ink() {
        for original in ["", "dir=rtl", "dir=ltr;edge=113.75", "dir=rtl;edge=90.25"] {
            let mut page = PageStyle::decode(&format!("{original};breaks=88;keep=1+2;size=180x360;future=keep;lines=grid"));
            let old = *page.look();
            let right = old.start.right();
            for i in 0..10 {
                page.setup(Some(!right), 120. + i as f64, Some((320., 590.)));
                assert_ne!(page.look().start.right(), right);
                let other = page.look().start;
                page.setup(None, 800., None);
                let raw = page.encode();
                // Build 36 reads the unchanged dir/edge pair and ignores the new keys.
                assert_eq!(WritingStart::read_anchor(&raw), Some(other));
                page = PageStyle::decode(&raw);
                assert!(page.look().start.infinite());
                assert_eq!(page.look().start.right(), other.right());
                assert_eq!(page.look().start.edge(), other.edge());
                page.setup(Some(right), 2000., Some((-90., 890.)));
                assert_eq!(*page.look(), old);
                assert_eq!(PageStyle::decode(&page.encode()), page);
                assert!(page.encode().contains("breaks=88;keep=1+2;size=180x360;future=keep"));
            }
        }
    }

    #[test]
    fn setup_infinite_preserves_home_and_does_not_change_default_paper() {
        let mut page = PageStyle::decode("dir=rtl;edge=200;future=a");
        page.setup(None, 300., None);
        assert!(page.encode().contains("dir=rtl;edge=200;future=a"));
        assert_eq!(page.look().start.item_x_limit(), 1_000_000.);
        assert_eq!(page.for_new_page().look().start, WritingStart::RIGHT);
        page.setup(Some(true), 500., Some((-1200., 7000.)));
        assert_eq!(page.look().start.paper_width(), 7024.);
        assert_eq!(page.look().start.item_x_limit(), 3072.);
        assert_eq!(page.look().start.edge(), 200.);
        assert_eq!(PageStyle::decode(&page.encode()), page);
        assert_eq!(page.for_new_page().look().start, WritingStart::RIGHT);
        for value in ["NaN", "-1", "inf", "1000001"] {
            assert_eq!(PageStyle::decode(&format!("canvas_right={value}")).look().start, WritingStart::LEFT);
        }
    }
}
