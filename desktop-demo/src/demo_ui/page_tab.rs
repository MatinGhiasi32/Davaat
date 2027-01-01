//! The toolbar choice is a view setting only. It never selects a tool or a page.
use super::band::{Art, Icon};
use super::*;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    Draw,
    Page,
}

// Below each minimum width the same action moves to Tools.
// Export is separate: it stays anchored beside Hide, not after this group.
fn buttons() -> impl IntoIterator<Item = (&'static str, Act, Icon, i32)> {
    [
        ("Background & lines", Act::Paper, Icon::Paper, 480),
        ("Page setup", Act::PageSetup, Icon::Paper, 544),
        ("Picture", Act::Picture(crate::picture::Source::Gallery), Icon::Picture, 480),
        ("Camera", Act::Picture(crate::picture::Source::Camera), Icon::Camera, 480),
        ("Text box", Act::TextBox, Icon::TextBox, 480),
    ]
}

impl Panel<'_> {
    pub(super) fn page_buttons(&self, out: &mut Chrome, left: i32, export: Box2) {
        let g = out.geometry;
        let m = g.metrics;
        let captions = g.band.h > m.px(44) && g.band.w >= m.px(720);
        let wide = g.band.w >= m.px(976);
        let mut x = left;
        for (label, action, icon, minimum) in buttons() {
            if g.band.w < m.px(minimum) { continue; }
            let first = action == Act::Paper;
            let width = match (captions, wide, first) {
                (false, _, _) => 44,
                (true, true, true) => 128,
                (true, true, false) => 88,
                (true, false, true) => 80,
                (true, false, false) => 72,
            };
            let rect = Box2 { x: m.px(x), w: m.px(x + width) - m.px(x), ..g.band };
            let name = if first && captions && !wide { "Background" } else { label };
            let enabled = self.position.is_some();
            let cell = out.add(rect, name, if enabled { Role::Button } else { Role::Disabled }, enabled.then_some(action));
            // The live setup button shares its arrows with the Infinite tile.
            if cell.action == Some(Act::PageSetup) { cell.role = Role::SetupButton; }
            else { cell.art = Some(Art::Command(icon)); }
            x += width;
        }
        let enabled = self.position.is_some();
        if g.band.w >= m.px(496) {
            super::format::controls(out, x, export.x, captions, enabled);
        }
        let enabled = enabled && !self.ink_selected;
        out.nav(export, "Export", Nav::Export, enabled.then_some(Act::OpenExport), false);
    }

    pub(super) fn page_overflow(&self, g: Geometry, rows: &mut Vec<Row>, tools: bool) {
        if g.band.w < g.metrics.px(480) { rows.push(Row::info("Page")); }
        for (label, action, _, minimum) in buttons() {
            if g.band.w >= g.metrics.px(minimum) { continue; }
            let mut row = Row::new(44);
            row.put(8, 232, label, (action != Act::TextBox || self.position.is_some()).then_some(action));
            rows.push(row);
        }
        if tools && g.band.w < g.metrics.px(496) {
            let mut row = Row::new(44);
            row.put(8, 232, "Font", self.position.is_some().then_some(Act::Format(format::Command::Open(format::Kind::Combined))));
            rows.push(row);
        }
        if g.band.w < g.metrics.px(480) {
            let mut row = Row::new(44);
            row.put(8, 232, "Export", (!self.ink_selected).then_some(Act::OpenExport));
            rows.push(row);
            // Only Tools can resolve a displayed collection to a verified
            // destination. The compact browser can instead manage its rows.
            if let Some(p) = self.position.filter(|_| tools) {
                for (name, item) in [("Export section", &p.section), ("Export notebook", &p.notebook)] {
                    if item.1.is_empty() { continue; }
                    let mut row = Row::new(44);
                    row.put(8, 232, format!("{name}: {}", item.1), (!self.ink_selected).then_some(Act::ExportPdf(Some(item.0))));
                    rows.push(row);
                }
            }
        }
    }
}

#[test]
fn setup_follows_page_cuts_and_overflows_below_544() {
    let mut list = buttons().into_iter();
    assert!(list.any(|(_, act, _, _)| act == Act::Paper));
    assert!(matches!(list.next(), Some(("Page setup", Act::PageSetup, _, 544))));
    for w in [320, 480, 543, 544, 720, 1440] {
        let m = Metrics::new(144);
        let g = Geometry::with_list(m, m.px(w), m.px(600), false, true).unwrap();
        let snap = tests::fixture();
        let mut panel = tests::normal(&snap);
        let pos = PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
            index: 0, total: 1, previous: None, next: None };
        panel.position = Some(&pos);
        if w >= 480 {
            let mut out = Chrome { targets: Default::default(), section_line: None, geometry: g, cells: vec![], has_bitmap: true };
            panel.page_buttons(&mut out, 176, Box2 { x: m.px(w - 88), w: m.px(44), ..g.band });
            let button = out.cells.iter().find(|c| c.action == Some(Act::PageSetup));
            assert_eq!(button.is_some(), w >= 544);
            if let Some(c) = button {
                assert!(c.role == Role::SetupButton && c.rect.w >= m.px(44));
                assert!(!out.cells.iter().any(|c| c.action == Some(Act::PageCuts)));
                let prev = out.cells.iter().find(|c| c.action == Some(Act::Paper)).unwrap();
                assert_eq!(prev.rect.x + prev.rect.w, c.rect.x);
                out.setup_column(Look::default(), 0);
                assert!(out.cells.iter().any(|c| c.action == Some(Act::PageSetup) && c.selected));
            }
        }
        let mut rows = vec![];
        panel.page_overflow(g, &mut rows, true);
        assert_eq!(rows.iter().flat_map(|r| &r.cells).any(|c| c.action == Some(Act::PageSetup)), w < 544);
    }
}

#[test]
fn text38_page_button_matches_camera_and_only_active_text_has_pressed_fill() {
    use crate::demo_lifecycle::Scope;
    use crate::demo_view::Viewport;
    let snap = tests::fixture();
    let mut panel = tests::normal(&snap);
    let pos = PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
        index: 0, total: 1, previous: None, next: None };
    panel.position = Some(&pos);
    for (width, captions) in [(640, false), (1000, true)] {
        let m = Metrics::new(96);
        let g = Geometry::with_list(m, width, 640, false, true).unwrap();
        let mut out = Chrome { targets: Default::default(), section_line: None, geometry: g,
            cells: vec![], has_bitmap: true };
        panel.page_buttons(&mut out, 176, Box2 { x: width - 88, w: 44, ..g.band });
        let button = out.cells.iter().position(|c| c.action == Some(Act::TextBox)).unwrap();
        let camera = &out.cells[button - 1];
        assert_eq!(camera.art, Some(Art::Command(Icon::Camera)));
        let cell = &out.cells[button];
        assert_eq!(cell.art, Some(Art::Command(Icon::TextBox)));
        assert_eq!(cell.text, "Text box");
        assert_eq!((cell.rect.w, cell.rect.h), (camera.rect.w, camera.rect.h));
        assert_eq!(cell.rect.w >= 72 && cell.rect.h > 44, captions);
        let background = |cell: &CellPaint| {
            let pixels = shapes::Picture { art: cell.art.clone().unwrap(), metrics: m,
                w: cell.rect.w, h: cell.rect.h, selected: cell.selected, disabled: false, captions }.render().unwrap();
            let y = if captions { 26 } else { 32 };
            let i = ((y * cell.rect.w + 6) * 4) as usize;
            [pixels[i + 2], pixels[i + 1], pixels[i]]
        };
        assert!(!cell.selected && !camera.selected);
        assert_eq!(background(cell), painter::CHROME);
        assert_eq!(background(cell), background(camera));
        let mut state = text::State::default();
        state.start(Scope { session: 1, library: 1, page: 1, activation: 1 });
        state.controls(&mut out, Viewport::new(1., 0.).unwrap(), &PenPalette::default());
        assert!(out.cells[button].selected && !out.cells[button - 1].selected);
        assert_eq!(background(&out.cells[button]), painter::PRESS);
        assert_eq!(background(&out.cells[button - 1]), painter::CHROME);
    }
}
