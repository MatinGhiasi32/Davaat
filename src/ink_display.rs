//! OneNote desktop 16.0.20625.20254, ordinary solid ink only. Pass stored RGB,
//! never a previous display result. The desktop and its PDF output use dark paper.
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
            Self::Dark => [0x20, 0x1F, 0x1E],
        }
    }

    pub fn stroke(self, stroke: &Stroke) -> Rgb {
        if stroke.highlighter { stroke.color } else { self.solid(stroke.color) }
    }

    pub fn swatch(self, kind: PenKind, stored: Rgb) -> Rgb {
        match kind {
            PenKind::Pen => self.solid(stored),
            PenKind::Highlighter => stored,
        }
    }

    fn solid(self, stored: Rgb) -> Rgb {
        if self == Self::Light {
            return if stored == [255; 3] { [0xF3, 0xF2, 0xF1] } else { stored };
        }
        let [r, g, b] = stored;
        let key = u32::from_be_bytes([0, r, g, b]);
        let Some(&(_, display)) = DARK.iter().find(|&&(raw, _)| raw == key) else { return stored };
        let [_, r, g, b] = display.to_be_bytes();
        [r, g, b]
    }
}

// Stored → dark, in reference order, including the four measured identities.
#[rustfmt::skip]
const DARK: [(u32, u32); 66] = [
    (0x000000, 0xEDEBE9), (0xFFFFFF, 0x201F1E), (0xFFC114, 0x705201),
    (0xF6630D, 0xB94909), (0xFF0066, 0xFF0066), (0xE71225, 0xE71225),
    (0x5B2D90, 0xD0B9E9), (0xAB008B, 0xFF66E3), (0xCC0066, 0xFF52A8),
    (0x004F8B, 0x75BFFF), (0x00A0D7, 0x007399), (0x33CCFF, 0x00526B),
    (0x008C3A, 0x008C3A), (0x66CC00, 0x306100), (0x333333, 0xCBC8C8),
    (0x849398, 0x849398), (0x8A003B, 0x970044), (0xFF2D87, 0xEE3F86),
    (0xFFA6CC, 0xF495BF), (0xFFD5E7, 0xEDBED3), (0x800A10, 0xA4262C),
    (0xED1C24, 0xD13438), (0xF57F85, 0xFF8C8C), (0xFCD4D6, 0xFFC0C0),
    (0xBC5E00, 0xB05E0D), (0xFF8000, 0xFF8C00), (0xFFB265, 0xFFC988),
    (0xFFDBB7, 0xFFDABB), (0xC4BB00, 0xC19C00), (0xFFF200, 0xFFF100),
    (0xFFF981, 0xFAEC6E), (0xFFFDCD, 0xF9F1A5), (0x398E00, 0x498205),
    (0x5ADE00, 0x7CD300), (0xA1FF61, 0xB7DF74), (0xE4FFD1, 0xD5E5AE),
    (0x0D471F, 0x0B6A0B), (0x177D36, 0x13A10E), (0x4FDF7C, 0x79DB75),
    (0xC2F4D1, 0xAAE5AA), (0x00809E, 0x006F94), (0x00CCFF, 0x00BCF2),
    (0x89E9FF, 0x69EAFF), (0xD1F6FF, 0x99ECFF), (0x20427A, 0x004E8C),
    (0x3165BB, 0x0063B1), (0x8EAEE2, 0x83BEEC), (0xDBE5F5, 0xB3DBF2),
    (0x381C54, 0x5C2E91), (0x68349C, 0x744DA9), (0x9966CC, 0xA992D4),
    (0xDECDEF, 0xCFC4F5), (0x4C2F20, 0x603D30), (0x774931, 0x8E562E),
    (0xC2896C, 0xBB9167), (0xE6FCC4, 0xF7D7C4), (0x363636, 0x4C4A48),
    (0x606060, 0x5D5A58), (0xA3A3A3, 0xB1ADAB), (0xE0E0E0, 0xCBC6C4),
    (0xFFFF00, 0xFCE100), (0x00FF00, 0x47D041), (0x00FFFF, 0x02FEFF),
    (0xFF00FF, 0x9A0089), (0xB51DFC, 0xB4009E), (0xFF7321, 0xF7630C),
];

#[cfg(test)]
mod tests;
