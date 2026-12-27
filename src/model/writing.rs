//! A place on the paper, never a transform on its contents. Decode once per style;
//! painting and navigation need only this small copy, not a scan of the style or ink.
use super::{key_of, PageStyle};
use crate::defaults::{MARGIN_X_PT, PAGE_WIDTH_PT};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WritingStart {
    right: bool,
    edge: f64,
}

impl WritingStart {
    pub const LEFT: Self = Self { right: false, edge: 0.0 };
    pub const RIGHT: Self = Self { right: true, edge: PAGE_WIDTH_PT };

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
        Self { right: !self.right, edge }
    }
}

impl PageStyle {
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
