//! One paper choice, shared by the drawable preview and the editor's single paper edit.
use crate::defaults::{NARROW_SPACING_PT, RULE_SPACING_PT, WIDE_SPACING_PT};
use crate::model::{Lines, Look, PageStyle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spacing {
    Narrow,
    Normal,
    Wide,
}

impl Spacing {
    pub fn points(self) -> f32 {
        match self {
            Self::Narrow => NARROW_SPACING_PT,
            Self::Normal => RULE_SPACING_PT,
            Self::Wide => WIDE_SPACING_PT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaperChoice {
    pub lines: Lines,
    /// None keeps the page's spacing, including a custom value. Blank hides spacing.
    pub spacing: Option<Spacing>,
}

impl PaperChoice {
    pub fn preview(self, mut look: Look) -> Look {
        look.lines = self.lines;
        if self.lines != Lines::Blank {
            if let Some(spacing) = self.spacing {
                look.spacing = spacing.points();
            }
        }
        look
    }

    pub fn apply(self, style: &mut PageStyle) {
        let next = self.preview(*style.look());
        if next.lines != style.look().lines {
            style.set_lines(next.lines);
        }
        if next.spacing != style.look().spacing {
            style.set_spacing(next.spacing);
        }
    }
}

/// Written coordinates, before zoom or clipping. The divider separates the
/// two study columns (Keywords or Columns); it is not the ordinary margin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaperGuides {
    pub spacing_pt: Option<f64>,
    pub margin_x_pt: Option<f64>,
    pub divider_x_pt: Option<f64>,
}

impl Look {
    fn from_start(&self, inset: f64) -> f64 {
        self.start.edge() + if self.start.right() { -inset } else { inset }
    }

    /// Written coordinates shared by the bitmap and PDF. Page contents never
    /// influence these positions, even if a wide stroke expands a PDF sheet.
    pub fn paper_guides(&self) -> PaperGuides {
        PaperGuides {
            spacing_pt: (self.lines != Lines::Blank).then(|| f64::from(self.rule_spacing_pt())),
            margin_x_pt: matches!(self.lines, Lines::Ruled | Lines::Columns | Lines::Checklist)
                .then(|| self.start.margin()),
            divider_x_pt: match self.lines {
                Lines::Keywords => Some(self.from_start(150.0)),
                Lines::Columns => Some(self.from_start(297.6)),
                _ => None,
            },
        }
    }

    pub fn check_center_x(&self) -> f64 {
        self.from_start(f64::from(crate::defaults::MARGIN_X_PT) / 2.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paper_tokens_are_lossless_and_inherited_without_page_content() {
        let original = "paper=0f1213;lines=grid;spacing=14.17;line=314355;margin=0;margin_color=64202B;dir=rtl;breaks=250;future=x";
        for (kind, token) in [
            (Lines::Blank, "blank"), (Lines::Ruled, "ruled"), (Lines::Grid, "grid"),
            (Lines::Dotted, "dotted"), (Lines::Keywords, "keywords"),
            (Lines::Columns, "columns"), (Lines::Checklist, "checklist"),
        ] {
            let mut s = PageStyle::decode(original);
            s.set_lines(kind);
            let text = original.replace("lines=grid", &format!("lines={token}"));
            assert_eq!(s.encode(), text);
            assert_eq!(PageStyle::decode(&text), s);
            let child = s.for_new_page();
            assert_eq!(child.look(), s.look());
            assert_eq!(PageStyle::decode(&child.encode()), child);
            assert!(child.breaks().is_empty());
            s.set_lines(Lines::Grid);
            assert_eq!(s.encode(), original);
        }
        // "dots" is reserved by the old unknown-value fixtures.
        let old = original.replace("lines=grid", "lines=grid;lines=dots");
        assert_eq!(PageStyle::decode(&old).look().lines, Lines::Grid);
        assert_eq!(PageStyle::decode(&old).encode(), old);
    }
}
