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
