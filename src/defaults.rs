//! Default tools in toolbar order. Stored RGB is also the ink color on every canvas.

pub struct PenDef {
    pub name: &'static str,
    pub color: [u8; 3],
    /// Original RGB, retained as an alias for callers of the old definition.
    pub stored: [u8; 3],
    pub width_mm: f32,
}

const fn pen(name: &'static str, stored: u32, width_mm: f32) -> PenDef {
    let color = rgb(stored);
    PenDef { name, color, stored: color, width_mm }
}

const fn rgb(v: u32) -> [u8; 3] {
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

pub const PENS: [PenDef; 9] = [
    pen("White", 0xFFFFFF, 0.35),
    pen("Yellow", 0xFFF421, 0.35),
    pen("Blue 1", 0x3E78F8, 0.35),
    pen("Blue 2", 0x004F8B, 0.35),
    pen("Pink 1", 0xAB008B, 0.35),
    pen("Pink 2", 0xFE22C4, 0.35),
    pen("Green", 0x0ED83E, 0.35),
    pen("Red", 0xE71225, 0.50),
    pen("Black", 0x000000, 0.35),
];

pub const PAGE: [u8; 3] = crate::ink_display::CURRENT.canvas();
pub const NEW_PAGE_PAPER: [u8; 3] = rgb(0x201F1E);
pub const RULE: [u8; 3] = rgb(0x133B57);
pub const MARGIN: [u8; 3] = rgb(0x910000);

/// Subdued desktop and PDF colours, distinct from the measured originals above.
pub const SCREEN_RULE: [u8; 3] = rgb(0x303C40);
/// The small dots and box outlines need more contrast than full-width rules.
pub const SCREEN_DOT: [u8; 3] = rgb(0x5C6C72);
pub const SCREEN_CHECK: [u8; 3] = rgb(0x4A585D);
pub const DOT_RADIUS_PT: f64 = 0.9;
pub const CHECK_SIZE_PT: f64 = 13.0;
pub const CHECK_GAP_PT: f64 = 5.0;
pub const SCREEN_MARGIN: [u8; 3] = rgb(0x644646);

/// Distance between rule lines, in points (1/72 inch).
pub const RULE_SPACING_PT: f32 = 33.12;
pub const NARROW_SPACING_PT: f32 = 24.0;
pub const WIDE_SPACING_PT: f32 = 42.0;
pub const MARGIN_X_PT: f32 = 37.5;
/// How far right the view can scroll. Keeps the widest old 4096-pixel canvas reachable at 96 DPI.
pub const PAGE_WIDTH_PT: f64 = 3072.0;
/// Rule and margin lines are 2 physical pixels at 200% scaling.
pub const RULE_WIDTH_PT: f32 = 0.75;
