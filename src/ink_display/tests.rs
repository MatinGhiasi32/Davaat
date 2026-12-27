use super::{Theme::{Dark, Light}, CURRENT, DARK};
use crate::defaults::{PAGE, PENS};
use crate::demo_presets::PenPalette;
use crate::ink::Stroke;
use crate::model::{decode_ink, encode_ink, PenKind::{Highlighter, Pen}, HIGHLIGHT_ALPHA};

// Reference measurements, not generated from the implementation. Keep the four
// identity rows too: output equality alone would not detect their omission.
const REFERENCE: &str = "
000000:EDEBE9 FFFFFF:201F1E FFC114:705201 F6630D:B94909 FF0066:FF0066 E71225:E71225
5B2D90:D0B9E9 AB008B:FF66E3 CC0066:FF52A8 004F8B:75BFFF 00A0D7:007399 33CCFF:00526B
008C3A:008C3A 66CC00:306100 333333:CBC8C8 849398:849398 8A003B:970044 FF2D87:EE3F86
FFA6CC:F495BF FFD5E7:EDBED3 800A10:A4262C ED1C24:D13438 F57F85:FF8C8C FCD4D6:FFC0C0
BC5E00:B05E0D FF8000:FF8C00 FFB265:FFC988 FFDBB7:FFDABB C4BB00:C19C00 FFF200:FFF100
FFF981:FAEC6E FFFDCD:F9F1A5 398E00:498205 5ADE00:7CD300 A1FF61:B7DF74 E4FFD1:D5E5AE
0D471F:0B6A0B 177D36:13A10E 4FDF7C:79DB75 C2F4D1:AAE5AA 00809E:006F94 00CCFF:00BCF2
89E9FF:69EAFF D1F6FF:99ECFF 20427A:004E8C 3165BB:0063B1 8EAEE2:83BEEC DBE5F5:B3DBF2
381C54:5C2E91 68349C:744DA9 9966CC:A992D4 DECDEF:CFC4F5 4C2F20:603D30 774931:8E562E
C2896C:BB9167 E6FCC4:F7D7C4 363636:4C4A48 606060:5D5A58 A3A3A3:B1ADAB E0E0E0:CBC6C4
FFFF00:FCE100 00FF00:47D041 00FFFF:02FEFF FF00FF:9A0089 B51DFC:B4009E FF7321:F7630C";

fn rgb(value: u32) -> [u8; 3] {
    [(value >> 16) as u8, (value >> 8) as u8, value as u8]
}

#[test]
fn exact_reference_in_both_modes_and_marker_bypass() {
    let mut keys = std::collections::BTreeSet::new();
    let mut changed = 0;
    for (i, pair) in REFERENCE.split_whitespace().enumerate() {
        let (key, value) = pair.split_once(':').unwrap();
        let raw = u32::from_str_radix(key, 16).unwrap();
        let dark = u32::from_str_radix(value, 16).unwrap();
        assert_eq!(DARK[i], (raw, dark));
        assert!(keys.insert(raw));
        if raw != dark { changed += 1; }
        let light = if raw == 0xFFFFFF { 0xF3F2F1 } else { raw };
        let pen = Stroke { color: rgb(raw), highlighter: false, width_pt: 1., samples: vec![] };
        let marker = Stroke { highlighter: true, ..pen.clone() };
        for (theme, want) in [(Dark, dark), (Light, light)] {
            assert_eq!(theme.stroke(&pen), rgb(want), "{pair} {theme:?}");
            assert_eq!(theme.swatch(Pen, pen.color), rgb(want));
            assert_eq!(theme.stroke(&marker), rgb(raw));
            assert_eq!(theme.swatch(Highlighter, marker.color), rgb(raw));
        }
    }
    assert_eq!((keys.len(), changed), (66, 62));
    assert_eq!(HIGHLIGHT_ALPHA, 0.45);
}

#[test]
fn fresh_palette_is_raw_and_in_reference_order() {
    assert_eq!(CURRENT, Dark);
    assert_eq!(PAGE, rgb(0x201F1E));
    assert_eq!(Dark.canvas(), rgb(0x201F1E));
    assert_eq!(Light.canvas(), rgb(0xFFFFFF));
    let fresh = PenPalette::from_setting(None);
    assert_eq!(fresh.selected(), 0);
    assert_eq!(fresh.presets().len(), 10);
    assert_eq!(fresh.active_pen().color, [0; 3]);
    let expected = [
        ("Black",  0x000000, 0x000000, 0xEDEBE9, 0.35),
        ("Yellow", 0xFFF421, 0xFFF421, 0xFFF421, 0.35),
        ("Blue 1", 0x3E78F8, 0x3E78F8, 0x3E78F8, 0.35),
        ("Blue 2", 0x004F8B, 0x004F8B, 0x75BFFF, 0.35),
        ("Pink 1", 0xAB008B, 0xAB008B, 0xFF66E3, 0.35),
        ("Pink 2", 0xFE22C4, 0xFE22C4, 0xFE22C4, 0.35),
        ("Green",  0x0ED83E, 0x0ED83E, 0x0ED83E, 0.35),
        ("Red",    0xE71225, 0xE71225, 0xE71225, 0.50),
        ("White",  0xFFFFFF, 0xF3F2F1, 0x201F1E, 0.35),
    ];
    assert_eq!(PENS.len(), expected.len());
    for (i, (name, raw, light, dark, width)) in expected.into_iter().enumerate() {
        let def = &PENS[i];
        let p = &fresh.presets()[i];
        assert_eq!((def.name, def.stored, def.color, def.width_mm), (name, rgb(raw), rgb(raw), width));
        assert_eq!((p.kind, p.color, p.width_mm), (Pen, rgb(raw), width));
        assert_eq!(Light.swatch(p.kind, p.color), rgb(light));
        assert_eq!(Dark.swatch(p.kind, p.color), rgb(dark));
    }
    let marker = &fresh.presets()[9];
    assert_eq!((marker.kind, marker.color, marker.width_mm), (Highlighter, rgb(0xFFF421), 5.));
}

#[test]
fn exact_keys_only_and_no_reverse_mapping_of_old_settings() {
    for key in [0x004F8A, 0x004F8C, 0xFFFFFE, 0x000001, 0x123456, 0xF3F2F1, 0xC0FFEE] {
        for theme in [Light, Dark] {
            assert_eq!(theme.swatch(Pen, rgb(key)), rgb(key));
        }
    }
    assert_eq!(Dark.swatch(Pen, rgb(0x004F8B)), rgb(0x75BFFF));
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
        for (theme, blue, white) in [(Dark, 0x75BFFF, 0x201F1E), (Light, 0x004F8B, 0xF3F2F1)] {
            assert_eq!(theme.stroke(&stroke), rgb(blue));
            let colors: Vec<_> = palette.presets().iter().map(|p| theme.swatch(p.kind, p.color)).collect();
            assert_eq!(colors, [blue, 0x004F8A, 0x004F8B, white].map(rgb));
            assert_eq!(encode_ink(&stroke), bytes);
            assert_eq!(palette.encode(), original);
        }
    }
}
