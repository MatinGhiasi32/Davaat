use super::{Theme::{Dark, Light}, CURRENT};
use crate::defaults::{PAGE, PENS};
use crate::demo_presets::PenPalette;
use crate::ink::Stroke;
use crate::model::{decode_ink, encode_ink, PenKind::{Highlighter, Pen}, HIGHLIGHT_ALPHA};

// Historical inputs only. Each is its own expected RGB.
#[rustfmt::skip]
const INPUTS: [u32; 66] = [
    0x000000, 0xFFFFFF, 0xFFC114, 0xF6630D, 0xFF0066, 0xE71225, 0x5B2D90, 0xAB008B,
    0xCC0066, 0x004F8B, 0x00A0D7, 0x33CCFF, 0x008C3A, 0x66CC00, 0x333333, 0x849398,
    0x8A003B, 0xFF2D87, 0xFFA6CC, 0xFFD5E7, 0x800A10, 0xED1C24, 0xF57F85, 0xFCD4D6,
    0xBC5E00, 0xFF8000, 0xFFB265, 0xFFDBB7, 0xC4BB00, 0xFFF200, 0xFFF981, 0xFFFDCD,
    0x398E00, 0x5ADE00, 0xA1FF61, 0xE4FFD1, 0x0D471F, 0x177D36, 0x4FDF7C, 0xC2F4D1,
    0x00809E, 0x00CCFF, 0x89E9FF, 0xD1F6FF, 0x20427A, 0x3165BB, 0x8EAEE2, 0xDBE5F5,
    0x381C54, 0x68349C, 0x9966CC, 0xDECDEF, 0x4C2F20, 0x774931, 0xC2896C, 0xE6FCC4,
    0x363636, 0x606060, 0xA3A3A3, 0xE0E0E0, 0xFFFF00, 0x00FF00, 0x00FFFF, 0xFF00FF,
    0xB51DFC, 0xFF7321,
];

fn rgb(value: u32) -> [u8; 3] {
    [(value >> 16) as u8, (value >> 8) as u8, value as u8]
}

fn check_ink(raw: u32) {
    let [r, g, b] = rgb(raw);
    for (flag, kind) in [(0, Pen), (1, Highlighter)] {
        // INK_V1: 2 pt, one point at (0, 0), pressure 0.5.
        let bytes = [1, flag, r, g, b, 0, 0, 0, 0x40, 2, 0, 0, 0x80, 8];
        let stroke = decode_ink(&bytes).unwrap();
        assert_eq!(stroke.highlighter, flag == 1);
        assert_eq!(stroke.color, [r, g, b]);
        for theme in [Light, Dark, Light, Dark] {
            assert_eq!(theme.stroke(&stroke), [r, g, b], "{raw:06X} {theme:?}");
            assert_eq!(theme.swatch(kind, stroke.color), [r, g, b]);
            assert_eq!(encode_ink(&stroke), bytes);
        }
    }
}

#[test]
fn historical_ink_and_swatches_keep_rgb_in_both_themes() {
    assert_eq!(INPUTS.into_iter().collect::<std::collections::BTreeSet<_>>().len(), 66);
    for raw in INPUTS {
        check_ink(raw);
    }
    assert_eq!(HIGHLIGHT_ALPHA, 0.45);
}

#[test]
fn fresh_palette_is_raw_and_in_reference_order() {
    assert_eq!(CURRENT, Dark);
    assert_eq!(PAGE, [0; 3]);
    assert_eq!(Dark.canvas(), [0; 3]);
    let style = crate::model::PageStyle::default();
    assert_eq!(style.look().paper, [0; 3]);
    assert!(style.encode().split(';').any(|p| p == "paper=000000"));
    let saved = crate::model::PageStyle::decode("paper=201F1E");
    assert_eq!(saved.look().paper, [32, 31, 30]);
    assert!(saved.encode().split(';').any(|p| p == "paper=201F1E"));
    assert_eq!(Light.canvas(), rgb(0xFFFFFF));
    let fresh = PenPalette::from_setting(None);
    assert_eq!(fresh.selected(), 0);
    assert_eq!(fresh.presets().len(), 10);
    assert_eq!(fresh.active_pen().color, [255; 3]);
    let expected = [
        ("White",  0xFFFFFF, 0.35),
        ("Yellow", 0xFFF421, 0.35),
        ("Blue 1", 0x3E78F8, 0.35),
        ("Blue 2", 0x004F8B, 0.35),
        ("Pink 1", 0xAB008B, 0.35),
        ("Pink 2", 0xFE22C4, 0.35),
        ("Green",  0x0ED83E, 0.35),
        ("Red",    0xE71225, 0.50),
        ("Black",  0x000000, 0.35),
    ];
    assert_eq!(PENS.len(), expected.len());
    for (i, (name, raw, width)) in expected.into_iter().enumerate() {
        let def = &PENS[i];
        let p = &fresh.presets()[i];
        assert_eq!((def.name, def.stored, def.color, def.width_mm), (name, rgb(raw), rgb(raw), width));
        assert_eq!((p.kind, p.color, p.width_mm), (Pen, rgb(raw), width));
        check_ink(raw);
        for theme in [Dark, Light] {
            assert_eq!(theme.swatch(p.kind, p.color), rgb(raw));
        }
    }
    let marker = &fresh.presets()[9];
    assert_eq!((marker.kind, marker.color, marker.width_mm), (Highlighter, rgb(0xFFF421), 5.));
}

#[test]
fn custom_and_neighboring_colors_survive_without_substitution() {
    for raw in [
        0xEDEBE9, 0x75BFFF, 0xFF66E3, 0x201F1E, 0x004F8A, 0x004F8C, 0x014F8B, 0x004E8B,
        0xFFFFFE, 0x000001, 0x123456, 0xF3F2F1, 0xC0FFEE, 0xAB008C, 0xEDEBE8, 0x201F1F,
    ] {
        check_ink(raw);
    }
    // A freehand lasso shares the stroke brush but uses the fixed overlay cyan.
    let trail = Stroke { color: [91, 211, 255], highlighter: false, width_pt: 2., samples: vec![] };
    assert_eq!(Dark.stroke(&trail), [91, 211, 255]);
    assert_eq!(Light.stroke(&trail), [91, 211, 255]);
    let original = "v1:2;p:edebe9:3eb33333;p:75bfff:3eb33333;p:ff66e3:3eb33333;p:201f1e:3eb33333";
    let old = PenPalette::from_setting(Some(original));
    assert_eq!(old.selected(), 2);
    for p in old.presets() {
        for theme in [Light, Dark] {
            assert_eq!(theme.swatch(p.kind, p.color), p.color);
        }
    }
    assert_eq!(old.encode(), original);
}

#[test]
fn alternating_views_never_change_canonical_ink_or_custom_settings() {
    // Fixed INK_V1: blue, 2 pt, one point at (0, 0), pressure 0.5.
    let bytes = [1, 0, 0, 0x4F, 0x8B, 0, 0, 0, 0x40, 2, 0, 0, 0x80, 8];
    let stroke = decode_ink(&bytes).unwrap();
    let original = "v1:0;p:004f8b:3f123456;p:004f8a:3eb33333;h:004f8b:40a00000;p:ffffff:3f000000";
    let palette = PenPalette::decode(original).unwrap();
    for _ in 0..1024 {
        for theme in [Dark, Light] {
            assert_eq!(theme.stroke(&stroke), rgb(0x004F8B));
            let colors: Vec<_> = palette.presets().iter().map(|p| theme.swatch(p.kind, p.color)).collect();
            assert_eq!(colors, [0x004F8B, 0x004F8A, 0x004F8B, 0xFFFFFF].map(rgb));
            assert_eq!(encode_ink(&stroke), bytes);
            assert_eq!(palette.encode(), original);
        }
    }
}
