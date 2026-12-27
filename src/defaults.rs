//! Defaults measured from the user's OneNote on 2026-12-23.
//!
//! Pens come from HKCU\Software\Microsoft\Office\16.0\OneNote\InkToolboxPens. OneNote stores
//! light-mode colors, so every `color` below was measured on screen in dark mode instead (a swatch of
//! each stored color was drawn on a scratch page and its pixels read back). `stored` is kept only as
//! a record of where the value came from.

pub struct PenDef {
    pub name: &'static str,
    pub color: [u8; 3],
    pub stored: [u8; 3],
    pub width_mm: f32,
}

const fn pen(name: &'static str, color: u32, stored: u32, width_mm: f32) -> PenDef {
    PenDef { name, color: rgb(color), stored: rgb(stored), width_mm }
}

const fn rgb(v: u32) -> [u8; 3] {
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

/// In toolbar order.
pub const PENS: [PenDef; 9] = [
    pen("White", 0xEDEBE9, 0x000000, 0.35),
    pen("Yellow", 0xFFF421, 0xFFF421, 0.35),
    pen("Blue", 0x3E78F8, 0x3E78F8, 0.35),
    pen("Light blue", 0x75BFFF, 0x004F8B, 0.35),
    pen("Light pink", 0xFF66E3, 0xAB008B, 0.35),
    pen("Pink", 0xFE22C4, 0xFE22C4, 0.35),
    pen("Green", 0x0ED83E, 0x0ED83E, 0.35),
    pen("Red", 0xE71225, 0xE71225, 0.5),
    // Stored as white; OneNote shows it in exactly the page color, so it cannot be seen on the page.
    pen("Page color", 0x201F1E, 0xFFFFFF, 0.35),
];

pub const PAGE: [u8; 3] = rgb(0x201F1E);
pub const RULE: [u8; 3] = rgb(0x133B57);
pub const MARGIN: [u8; 3] = rgb(0x910000);

/// Subdued desktop and PDF colours, distinct from the measured originals above.
pub const SCREEN_RULE: [u8; 3] = rgb(0x303C40);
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
