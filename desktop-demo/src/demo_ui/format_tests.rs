use super::*;
use crate::demo_ui::painter::{Align, Cache, Surface, OFF, RIM, SOFT};
use crate::demo_ui::{
    tests::{fixture, normal},
    Geometry, Nav, PagePosition, PenPalette, Tab,
};

fn scene(width: i32, dpi: u32) -> Chrome {
    let mut snapshot = fixture();
    snapshot.pens = PenPalette::default();
    let mut panel = normal(&snapshot);
    panel.toolbar = Tab::Page;
    let position = PagePosition {
        notebook: (17, "Studio".into()),
        section: (23, "Light".into()),
        index: 0,
        total: 1,
        previous: None,
        next: None,
    };
    panel.position = Some(&position);
    let m = Metrics::new(dpi);
    panel.scene(Geometry::new(m, m.px(width), m.px(880)).unwrap(), 0)
}

fn context(value: &Value) -> Context<'_> {
    Context {
        value,
        fonts: &[],
        recent: &[],
        sample: "",
        rtl: false,
        title: false,
        automatic: false,
        keyboard_top: None,
        paper: [240; 3],
    }
}

fn at_kind(s: &Chrome, kind: Kind) -> Box2 {
    s.format_anchor(&Command::Open(kind)).unwrap()
}

#[test]
fn format398_narrow_tools_reachable_while_editing_and_no_legacy_row() {
    use crate::demo_ui::{browser::Browser, heading, text};
    use crate::demo_lifecycle::Scope;
    use crate::demo_view::Viewport;
    let mut t = text::State::default();
    t.start(Scope { session: 1, library: 1, activation: 1, page: 1 });
    let m = Metrics::new(96);
    let mut b = Browser::default();
    b.position = Some(PagePosition { notebook:(17,"Studio".into()),section:(23,"Waves".into()),
        index:0, total:1, previous:None,next:None });
    b.scope = Some(nightink::demo_bridge::LibraryScope { opening:1,activation:1,page:Some(1) });
    for w in [320,480,495] {
        b.strip = true;
        let g = b.geometry(m,w,700,false).unwrap();
        b.toggle_strip();
        b.route_at(g, Act::Utilities, false, None);
        t.reserve_canvas(&mut b,m,w);
        assert!(!b.strip && b.shelf.tools && t.enabled());
        let g = b.geometry(m,w,700,false).unwrap();
        let mut seen = false;
        for page in 0..12 {
            b.panel_page = page;
            let mut s = b.scene(g, nightink::export_layout::ExportMode::A4, Some(&PenPalette::default()), Default::default(),
                Default::default(), Default::default(), None, 0, None);
            t.page_controls(&mut s, Viewport::new(1.,0.).unwrap(), &PenPalette::default());
            t.decorate(&mut s, &heading::State::default(), Default::default());
            if let Some(a) = s.format_anchor(&Command::Open(Kind::Combined)) {
                assert!(a.h >= 44 && a.w >= 44);
                assert_eq!(s.cells[s.hit(f64::from(a.x+2),f64::from(a.y+2)).unwrap()].text,"Font");
                seen = true;
                break;
            }
        }
        assert!(seen, "missing Font at {w}");
    }
}

#[test]
fn format398_toolbar_keeps_legacy_hit_rectangles_and_uses_svg_slots() {
    for (width, font_box, legacy_text_right, legacy_export_left) in [
        (1440, (736, 136), 728, 1320),
        (1136, (676, 136), 668, 1044),
        (1025, (676, 136), 668, 933),
        (1000, (676, 120), 668, 908),
        (880, (560, 116), 552, 788),
        (720, (552, 72), 552, 628),
        (496, (360, 44), 360, 404),
    ] {
        let s = scene(width, 96);
        let text = s
            .cells
            .iter()
            .find(|c| c.action == Some(Act::TextBox))
            .unwrap()
            .rect;
        let export = s
            .cells
            .iter()
            .find(|c| c.nav == Some(Nav::Export))
            .unwrap()
            .rect;
        assert_eq!(
            (text.x + text.w, export.x),
            (legacy_text_right, legacy_export_left)
        );
        let combined = width <= 720;
        let r = at_kind(&s, if combined { Kind::Combined } else { Kind::Font });
        assert_eq!((r.x, r.w), font_box);
        if combined {
            assert_eq!(s.format_anchor(&Command::Open(Kind::Size)), None);
            assert!(r.x + r.w <= export.x);
        } else {
            let size = at_kind(&s, Kind::Size);
            let colour = at_kind(&s, Kind::Color);
            assert_eq!(
                (size.x, size.w, colour.x, colour.w),
                (r.x + r.w, 48, r.x + r.w + 48, 56)
            );
            assert!(colour.x + colour.w <= export.x);
        }
    }
    let s = scene(1440, 192);
    assert_eq!(
        at_kind(&s, Kind::Font),
        Box2 {
            x: 1472,
            y: 0,
            w: 272,
            h: 136
        }
    );
    assert_eq!(
        scene(495, 96).format_anchor(&Command::Open(Kind::Combined)),
        None
    );
}

#[test]
fn format398_compact_panel_back_and_keyboard_clearance_keep_one_hit_layer() {
    let mut s = scene(720, 96);
    let mut state = State::default();
    let anchor = at_kind(&s, Kind::Combined);
    assert_eq!(
        state.activate(Command::Open(Kind::Combined), Some(anchor)),
        Effect::Redraw
    );
    state.decorate(&mut s, context(&Value::default()));
    let p = s.format_bounds().unwrap();
    assert_eq!(
        p,
        Box2 {
            x: 480,
            y: 64,
            w: 232,
            h: 148
        }
    );
    let i = s.hit(490., 170.).unwrap();
    assert!(s.cells[i].action == Some(Act::Format(Command::Open(Kind::Color))));
    assert_eq!(
        state.activate(Command::Open(Kind::Color), Some(s.cells[i].rect)),
        Effect::Redraw
    );
    let mut s = scene(720, 96);
    state.decorate(
        &mut s,
        Context {
            keyboard_top: Some(236),
            ..context(&Value::default())
        },
    );
    let p = s.format_bounds().unwrap();
    assert_eq!((p.x, p.w), (432, 280));
    assert!(p.y + p.h <= 212);
    assert!(s.format_scroll_bounds().is_some());
    assert!(s.cells[s.hit(442., 98.).unwrap()].action == Some(Act::Format(Command::Back)));
    assert!(state.scroll(3));
    assert_eq!(state.activate(Command::Back, None), Effect::Redraw);
    assert_eq!(state.open.as_ref().unwrap().kind, Kind::Combined);
    assert_eq!(state.key(0x1b, false), Some(Effect::Redraw));
    assert!(!state.is_open());
    assert_eq!(state.key(0x1b, false), None);
}

#[test]
fn format398_search_folds_names_and_enter_chooses_first_nonduplicate_result() {
    let mut state = State::default();
    state.activate(Command::Open(Kind::Font), None);
    let fonts = ["Zulu", "Apa Rai", "اپا كي", "Dapa Rai", "Bapa Rai"].map(str::to_owned);
    state.fonts.refresh(&fonts, &["Zulu".to_owned()], &[]);
    assert_eq!(state.fonts.matches.first().unwrap(), "Zulu");
    for c in " pA rA".encode_utf16() {
        assert!(state.unit(c));
    }
    assert_eq!(state.fonts.matches, ["Apa Rai", "Bapa Rai", "Dapa Rai"]);
    assert_eq!(state.key(0x41, true), Some(Effect::None));
    for c in "ک ی".encode_utf16() {
        state.unit(c);
    }
    assert_eq!(state.fonts.matches, ["اپا كي"]);
    assert_eq!(
        state.key(0x0d, false),
        Some(Effect::Apply(Choice::Font("اپا كي".into())))
    );
    state.activate(Command::Open(Kind::Font), None);
    assert_eq!(state.activate(Command::Search, None), Effect::Keyboard);
    state.unit('?' as u16);
    assert!(state.fonts.matches.is_empty());
    assert_eq!(state.key(0x0d, false), Some(Effect::None));
    assert!(state.is_open());
}

#[test]
fn format398_size_centres_current_custom_value_and_accepts_persian_digits() {
    let mut state = State::default();
    let mut s = scene(1440, 96);
    state.activate(Command::Open(Kind::Size), Some(at_kind(&s, Kind::Size)));
    let value = Value {
        size: Some(84),
        ..Value::default()
    };
    state.decorate(&mut s, context(&value));
    let b = s.format_bounds().unwrap();
    assert_eq!(
        b,
        Box2 {
            x: 860,
            y: 64,
            w: 72,
            h: 352
        }
    );
    let row = s
        .cells
        .iter()
        .find(|c| c.action == Some(Act::Format(Command::Pick(Choice::Size(84)))))
        .unwrap();
    assert!(row.selected);
    for c in "۹۷".encode_utf16() {
        state.unit(c);
    }
    assert_eq!(state.key(0x0d, false), Some(Effect::None));
    state.unit(8);
    state.unit('۶' as u16);
    assert_eq!(
        state.key(0x0d, false),
        Some(Effect::Apply(Choice::Size(96)))
    );
    assert_eq!(
        typed_size(&"۲۸".encode_utf16().collect::<Vec<_>>(), true),
        Some(28)
    );
    assert_eq!(
        typed_size(&"٢٩".encode_utf16().collect::<Vec<_>>(), true),
        None
    );
    assert_eq!(
        typed_size(&"1a8".encode_utf16().collect::<Vec<_>>(), false),
        None
    );
}

#[test]
fn format398_palette_uses_the_24_existing_values_and_fine_applies_once() {
    let mut state = State::default();
    let mut s = scene(1440, 96);
    let v = Value {
        color: Some([252, 5, 0]),
        ..Value::default()
    };
    state.activate(Command::Open(Kind::Color), Some(at_kind(&s, Kind::Color)));
    state.decorate(&mut s, context(&v));
    assert_eq!(
        s.format_bounds(),
        Some(Box2 {
            x: 920,
            y: 64,
            w: 280,
            h: 240
        })
    );
    let swatches = s
        .cells
        .iter()
        .filter_map(|c| match c.action {
            Some(Act::Format(Command::Pick(Choice::Color(Some(rgb))))) => {
                assert_eq!(c.rect.w, 44);
                assert_eq!(c.rect.h, 44);
                Some(rgb)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        swatches,
        super::super::preset::PEN_COLORS.map(super::super::preset::rgb)
    );
    assert_eq!(state.activate(Command::Fine, None), Effect::Redraw);
    assert_eq!(
        state.activate(Command::Channel(0, 10), None),
        Effect::Redraw
    );
    assert_eq!(
        state.activate(Command::Channel(1, -10), None),
        Effect::Redraw
    );
    assert_eq!(state.activate(Command::Channel(2, 1), None), Effect::Redraw);
    assert_eq!(
        state.activate(Command::ApplyFine, None),
        Effect::Apply(Choice::Color(Some([255, 0, 1])))
    );
    assert_eq!(state.activate(Command::ApplyFine, None), Effect::None);
    assert_eq!(automatic([0; 3]), [255; 3]);
    assert_eq!(automatic([250; 3]), [0; 3]);
}

#[test]
fn format398_only_visible_sample_rows_are_shaped_and_missing_glyphs_are_cached() {
    let names = (0..24).map(|i| format!("Face {i:02}")).collect::<Vec<_>>();
    let mut state = State::default();
    let value = Value {
        font: Some(names[0].clone()),
        ..Value::default()
    };
    state.activate(Command::Open(Kind::Font), None);
    let env = || Context {
        fonts: &names,
        recent: &names[..3],
        sample: "  نور و\nموج  ",
        rtl: true,
        ..context(&value)
    };
    state.fonts.refresh(&names, &names[..3], &[]);
    let mut shaped = Vec::new();
    let mut render = |face: &str, text: &str, k: SampleKey| {
        assert_eq!(text, "نور و موج");
        assert_eq!((k.w, k.size, k.rtl), (100, 17, true));
        shaped.push(face.to_owned());
        (face != "Face 01").then(|| vec![0; k.w * k.h * 4])
    };
    let mut s = scene(1440, 96);
    panel(
        &mut s,
        state.open.as_mut().unwrap(),
        env(),
        &state.fonts,
        &mut state.samples,
        [0; 3],
        &mut render,
    );
    assert_eq!(
        s.format_bounds(),
        Some(Box2 {
            x: 736,
            y: 64,
            w: 280,
            h: 413
        })
    );
    assert_eq!(
        s.cells
            .iter()
            .filter(|c| matches!(c.art, Some(Art::Format(Paint::FontRow(_)))))
            .count(),
        8
    );
    let old = s
        .cells
        .iter()
        .find(|c| c.text == "Face 00")
        .unwrap()
        .art
        .clone();
    let mut again = scene(1440, 96);
    panel(
        &mut again,
        state.open.as_mut().unwrap(),
        env(),
        &state.fonts,
        &mut state.samples,
        [0; 3],
        &mut render,
    );
    assert_eq!(
        again
            .cells
            .iter()
            .find(|c| c.text == "Face 00")
            .unwrap()
            .art,
        old
    );
    assert!(state.scroll(3));
    let mut shifted = scene(1440, 96);
    panel(
        &mut shifted,
        state.open.as_mut().unwrap(),
        env(),
        &state.fonts,
        &mut state.samples,
        [0; 3],
        &mut render,
    );
    assert_eq!(shaped, names[..8]);
    assert!(shifted.cells.iter().any(|c| c.text == "Face 01"
        && matches!(c.art, Some(Art::Format(Paint::FontRow(None))))
        && c.action == Some(Act::Format(Command::Pick(Choice::Font(names[1].clone()))))));
}

#[derive(Default)]
struct Proof {
    labels: Vec<(String, Rgb, i32)>,
    patches: Vec<(Box2, Vec<u8>)>,
}
impl Surface for Proof {
    fn fill(&mut self, _: Box2, _: Rgb) -> Result<(), ()> {
        Ok(())
    }
    fn patch(&mut self, bounds: Box2, pixels: &[u8]) -> Result<(), ()> {
        assert_eq!(pixels.len(), (bounds.w * bounds.h * 4) as usize);
        self.patches.push((bounds, pixels.to_vec()));
        Ok(())
    }
    fn label(
        &mut self,
        _: Box2,
        text: &str,
        rgb: Rgb,
        size: i32,
        weight: i32,
        _: Align,
    ) -> Result<(), ()> {
        assert_eq!(weight, 400);
        self.labels.push((text.into(), rgb, size));
        Ok(())
    }
}

#[test]
fn format398_only_four_palette_discs_have_an_inner_rim_even_when_selected() {
    use crate::demo_ui::preset::rgb;
    let dark = [0x000000, 0x201F1E, 0x004F8B, 0xAB008B].map(rgb);
    let mut s = scene(1440, 192);
    let mut state = State::default();
    state.activate(Command::Open(Kind::Color), Some(at_kind(&s, Kind::Color)));
    state.decorate(&mut s, context(&Value::default()));
    let mut cache = Cache::default();
    let mut count = 0;
    for cell in &mut s.cells {
        let Some(Art::Format(Paint::Swatch)) = cell.art else {
            continue;
        };
        let Some(Swatch::Tile(fill)) = cell.swatch else {
            panic!("missing swatch");
        };
        count += 1;
        for selected in [false, true] {
            cell.selected = selected;
            let mut out = Proof::default();
            drawing::draw(&mut out, &mut cache, s.geometry.metrics, cell, &Paint::Swatch, false)
                .unwrap();
            assert_eq!(out.patches.len(), 1);
            let (b, pixels) = &out.patches[0];
            let side = if selected { 64 } else { 48 };
            assert_eq!((b.w, b.h), (side, side));
            // Horizontal radius at 2x, inside the antialiased outer boundary.
            let at = |x: usize| {
                let mid = side as usize / 2;
                let i = (mid * side as usize + mid + x) * 4;
                [pixels[i + 2], pixels[i + 1], pixels[i]]
            };
            assert_eq!(at(20), fill);
            assert_eq!(at(22), if dark.contains(&fill) { RIM } else { fill });
            if selected {
                assert_eq!(at(26), RAISED);
                assert_eq!(at(30), TEXT);
            }
        }
    }
    assert_eq!(count, 24);
}

#[test]
fn format398_toolbar_cpu_paint_has_value_ellipsis_and_eighteen_dip_disc() {
    let mut s = scene(1440, 96);
    let mut state = State::default();
    let value = Value {
        font: Some("An exceptionally long family name".into()),
        size: None,
        color: Some([0; 3]),
    };
    state.decorate(&mut s, context(&value));
    let mut out = Proof::default();
    let mut cache = Cache::default();
    for c in &s.cells {
        if let Some(Art::Format(p @ Paint::Toolbar(_))) = &c.art {
            drawing::draw(&mut out, &mut cache, s.geometry.metrics, c, p, false).unwrap();
        }
    }
    assert!(out
        .labels
        .iter()
        .any(|(s, ink, size)| s.ends_with('…') && *ink == TEXT && *size == 15));
    assert!(out
        .labels
        .iter()
        .any(|(s, ink, size)| s == "–" && *ink == TEXT && *size == 15));
    assert!(out
        .labels
        .iter()
        .any(|(s, ink, size)| s == "Colour" && *ink == SOFT && *size == 12));
    assert!(!out.labels.iter().any(|(_, ink, _)| *ink == OFF));
    let (b, p) = &out.patches[0];
    assert_eq!(
        *b,
        Box2 {
            x: 939,
            y: 17,
            w: 18,
            h: 18
        }
    );
    assert_eq!(&p[(9 * 18 + 9) * 4..][..3], &[0; 3]);
    assert!(p.chunks_exact(4).any(|p| p[0] > 45)); // Low contrast black has the RIM edge.
}
