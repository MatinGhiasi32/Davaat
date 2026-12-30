//! Themes select the canvas only. Ink and swatches use stored RGB in every view.
use crate::ink::Stroke;
use crate::model::PenKind;

type Rgb = [u8; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

pub const CURRENT: Theme = Theme::Dark;

impl Theme {
    pub const fn canvas(self) -> Rgb {
        match self {
            Self::Light => [255; 3],
            Self::Dark => [0; 3],
        }
    }

    // Compatibility accessors. Neither the theme nor the tool changes RGB.
    pub fn stroke(self, stroke: &Stroke) -> Rgb {
        stroke.color
    }

    pub fn swatch(self, _kind: PenKind, stored: Rgb) -> Rgb {
        stored
    }
}

#[cfg(test)]
mod tests;
