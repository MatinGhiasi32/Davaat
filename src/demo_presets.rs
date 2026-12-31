//! Validated pen slots for the CPU desktop demo. The slots and selection live atomically in one
//! V4 setting, not in the stroke data or in the legacy pen-settings codec.

use crate::model::{default_pens, Pen, PenKind};

/// Screen-space pointer style, independent of the pen palette and ink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaserStyle { pub color: [u8; 3], pub width: u8 }

impl LaserStyle {
    pub const WIDTHS: [u8; 4] = [3, 5, 8, 12];
    pub const COLORS: [[u8; 3]; 6] = [
        [255, 45, 32], [232, 89, 12], [18, 161, 80], [47, 123, 255], [155, 92, 255], [240, 36, 154],
    ];

    pub(crate) fn decode(value: &str) -> Option<Self> {
        let (rgb, size) = value.split_once(';')?;
        if rgb.len() != 6 || !rgb.bytes().all(|c| c.is_ascii_hexdigit()) { return None; }
        let width = match size { "3" => 3, "5" => 5, "8" => 8, "12" => 12, _ => return None };
        let [_, r, g, b] = u32::from_str_radix(rgb, 16).ok()?.to_be_bytes();
        Some(Self { color: [r, g, b], width })
    }

    pub(crate) fn encode(self) -> String {
        let [r, g, b] = self.color;
        format!("{r:02X}{g:02X}{b:02X};{}", self.width)
    }
}

impl Default for LaserStyle {
    fn default() -> Self { Self { color: [255, 45, 32], width: 5 } }
}

pub const PEN_PALETTE_KEY: &str = "demo_pen_palette";
pub const MAX_PRESETS: usize = 16;
pub const MIN_WIDTH_MM: f32 = 0.05;
pub const MAX_WIDTH_MM: f32 = 50.0;

// v1:<decimal slot>;<p|h>:<six lowercase RGB digits>:<eight lowercase f32 bit digits>[;...].
// The bit form preserves the exact validated f32 width through save/reopen.
const PREFIX: &str = "v1:";
const RECORD_BYTES: usize = 17;
const MAX_BYTES: usize = PREFIX.len() + 2 + (RECORD_BYTES + 1) * MAX_PRESETS;

#[derive(Clone, Debug, PartialEq)]
pub struct PenPalette {
    presets: Vec<Pen>,
    selected: usize,
}

impl Default for PenPalette {
    fn default() -> Self { Self { presets: default_pens(), selected: 0 } }
}

impl PenPalette {
    /// Rejects invalid direct values using the same limits as the persisted setting.
    pub fn new(presets: Vec<Pen>, selected: usize) -> Option<Self> {
        ((1..=MAX_PRESETS).contains(&presets.len()) && selected < presets.len()
            && presets.iter().all(|pen| valid_width(pen.width_mm)))
            .then_some(Self { presets, selected })
    }

    pub fn presets(&self) -> &[Pen] { &self.presets }
    pub fn selected(&self) -> usize { self.selected }
    pub fn active_pen(&self) -> &Pen { &self.presets[self.selected] }

    /// Returns true for any valid slot, including reselecting the current one.
    pub fn select(&mut self, slot: usize) -> bool {
        if slot >= self.presets.len() { return false; }
        self.selected = slot;
        true
    }

    /// A missing V4 setting (or any invalid setting) gets the stored defaults and White.
    pub fn from_setting(text: Option<&str>) -> Self {
        text.and_then(Self::decode).unwrap_or_default()
    }

    pub fn encode(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(PREFIX.len() + 2 + (RECORD_BYTES + 1) * self.presets.len());
        write!(out, "{PREFIX}{}", self.selected).expect("writing to String");
        for pen in &self.presets {
            let kind = match pen.kind { PenKind::Pen => 'p', PenKind::Highlighter => 'h' };
            let [r, g, b] = pen.color;
            write!(out, ";{kind}:{r:02x}{g:02x}{b:02x}:{:08x}", pen.width_mm.to_bits()).expect("writing to String");
        }
        out
    }

    /// Strictly validates the whole versioned value or rejects it. Checks size before parsing and
    /// checks the slot against the decoded list. Never salvages a partial palette or selection.
    pub fn decode(text: &str) -> Option<Self> {
        if !(PREFIX.len() + 2 + RECORD_BYTES..=MAX_BYTES).contains(&text.len()) { return None; }
        let (slot, body) = text.strip_prefix(PREFIX)?.split_once(';')?;
        let selected = match slot.as_bytes() {
            [digit @ b'0'..=b'9'] => usize::from(digit - b'0'),
            [first @ b'1'..=b'9', second @ b'0'..=b'9'] => usize::from(first - b'0') * 10 + usize::from(second - b'0'),
            _ => return None,
        };
        if (body.len() + 1) % (RECORD_BYTES + 1) != 0 { return None; }
        let count = (body.len() + 1) / (RECORD_BYTES + 1);
        if !(1..=MAX_PRESETS).contains(&count) || selected >= count { return None; }
        let mut presets = Vec::with_capacity(count);
        for (i, record) in body.split(';').enumerate() {
            if i >= count { return None; }
            let record = record.as_bytes();
            if record.len() != RECORD_BYTES || record[1] != b':' || record[8] != b':' { return None; }
            let kind = match record[0] { b'p' => PenKind::Pen, b'h' => PenKind::Highlighter, _ => return None };
            let color = [hex_number(&record[2..4])? as u8, hex_number(&record[4..6])? as u8, hex_number(&record[6..8])? as u8];
            let width_mm = f32::from_bits(hex_number(&record[9..17])?);
            if !valid_width(width_mm) { return None; }
            presets.push(Pen { kind, color, width_mm });
        }
        (presets.len() == count).then_some(Self { presets, selected })
    }
}

pub(crate) fn valid_width(width_mm: f32) -> bool { (MIN_WIDTH_MM..=MAX_WIDTH_MM).contains(&width_mm) }

// Callers pass exactly two or eight bytes; accumulation fits a u32.
fn hex_number(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0, |n, &digit| {
        let digit = match digit { b'0'..=b'9' => digit - b'0', b'a'..=b'f' => digit - b'a' + 10, _ => return None };
        Some((n << 4) | u32::from(digit))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(width_mm: f32) -> Pen { Pen { kind: PenKind::Highlighter, color: [0, 0x7f, 0xff], width_mm } }

    #[test]
    fn missing_or_invalid_settings_select_white_and_all_stored_defaults() {
        let old = PenPalette::from_setting(None);
        assert_eq!(old.presets(), default_pens());
        assert_eq!(old.selected(), 0);
        assert_eq!(old.active_pen().color, [255; 3]);
        assert!(old.encode().starts_with("v1:0;p:ffffff:3eb33333;"));
        let explicit = "v1:0;p:000000:3eb33333;p:ffffff:3eb33333";
        let saved = PenPalette::from_setting(Some(explicit));
        assert_eq!(saved.active_pen().color, [0; 3]);
        assert_eq!(saved.encode(), explicit);
        assert_eq!(old.active_pen().kind, PenKind::Pen);
        assert_eq!(PenPalette::from_setting(Some("v2:0;p:000000:3f800000")), old);
        assert_eq!(PenPalette::from_setting(Some("v1:1;h:007fff:3f800000")), old);
        assert_eq!(PenPalette::from_setting(Some("v1:0;h:007fff:3f800000")).active_pen(), &marker(1.0));
    }

    #[test]
    fn exact_roundtrip_for_full_custom_list_and_every_slot() {
        let mut pens = vec![marker(MIN_WIDTH_MM); MAX_PRESETS];
        pens[1] = Pen { kind: PenKind::Pen, color: [1, 0xef, 2], width_mm: f32::from_bits(0x3f123456) };
        pens[MAX_PRESETS - 1] = marker(MAX_WIDTH_MM);
        let mut p = PenPalette::new(pens, 0).unwrap();
        for slot in 0..MAX_PRESETS {
            assert!(p.select(slot));
            let encoded = p.encode();
            assert!(encoded.starts_with(&format!("v1:{slot};")));
            assert!(encoded.contains(";p:01ef02:3f123456;"));
            assert_eq!(PenPalette::decode(&encoded).as_ref(), Some(&p));
        }
        assert_eq!(p.encode().len(), MAX_BYTES);
        assert_eq!(p.active_pen(), &marker(MAX_WIDTH_MM));
    }

    #[test]
    fn direct_constructor_and_selection_do_not_admit_invalid_values() {
        let mut p = PenPalette::default();
        assert_eq!(p.presets().len(), 10);
        assert!(p.select(9));
        assert!(p.select(9));
        for slot in [10, MAX_PRESETS, usize::MAX] { assert!(!p.select(slot)); }
        assert_eq!(p.selected(), 9);
        assert_eq!(p.active_pen().kind, PenKind::Highlighter);
        assert!(PenPalette::new(vec![], 0).is_none());
        assert!(PenPalette::new(vec![marker(1.0); MAX_PRESETS + 1], 0).is_none());
        assert!(PenPalette::new(vec![marker(1.0)], 1).is_none());
        for width in [f32::NAN, f32::NEG_INFINITY, f32::INFINITY, -0.0, -1.0, 0.049, 50.01] {
            assert!(PenPalette::new(vec![marker(width)], 0).is_none());
            assert!(PenPalette::decode(&format!("v1:0;h:000000:{:08x}", width.to_bits())).is_none());
        }
    }

    #[test]
    fn strict_persisted_value_grammar_rejects_malformed_and_oversized_input() {
        let record = "h:007fff:3f800000";
        for invalid in ["", "v1:0;", "v0:0;h:007fff:3f800000", "v1:0;H:007fff:3f800000", "v1:0;x:007fff:3f800000",
            "v1:0;h:007fFF:3f800000", "v1:0;h:007fgg:3f800000", "v1:0;h:007fff:3F800000", "v1:0;h:007fff:3f80000", "v1:0;h:007fff:03f800000",
            "v1:0;h:007fff,3f800000", "v1:0;h:007f\u{e9}:3f800000", "v1:0;h:007fff:3f800000\0", "v1:0;h:007fff:3f800000;",
            "v1:0;;h:007fff:3f800000", " v1:0;h:007fff:3f800000", "v1:0;h:007fff:3f800000;x:000000:3f800000"] {
            assert_eq!(PenPalette::decode(invalid), None, "{invalid:?}");
        }
        for slot in ["", "+1", "01", " 1", "1\n", "1\0", "1", "16", "123", "١"] {
            assert!(PenPalette::decode(&format!("v1:{slot};{record}")).is_none(), "{slot:?}");
        }
        let too_many = format!("v1:0;{}", vec![record; MAX_PRESETS + 1].join(";"));
        assert!(PenPalette::decode(&too_many).is_none());
        assert!(PenPalette::decode(&"x".repeat(16_384)).is_none());
    }
}
