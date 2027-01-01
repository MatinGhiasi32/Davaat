//! Production fit, accepted snapshots, visible paint labels and physical hit
//! rectangles. Synthetic PDF checks stay in memory; no desktop or output file.
use super::*;
use crate::demo_ui::paint::PanelPaint;
use crate::demo_ui::painter::{Align, Cache, Rgb, Surface};
use crate::demo_ui::{Box2, Role, Status};
use nightink::export_layout::ExportMode::{self, Continuous, A4};

const TEXT: Rgb = [244, 241, 237];
const RAISED: Rgb = [41, 39, 38];
const PRESS: Rgb = [58, 55, 53];

#[derive(Default)]
struct Labels(Vec<(String, Box2, Align, Rgb)>, Vec<(Box2, Rgb)>, Vec<(Box2, i32, i32)>, Vec<Box2>, Vec<(Box2, u8)>);
impl Surface for Labels {
    fn fill(&mut self, bounds: Box2, color: Rgb) -> Result<(), ()> {
        self.1.push((bounds, color));
        Ok(())
    }
    fn patch(&mut self, bounds: Box2, bytes: &[u8]) -> Result<(), ()> {
        self.3.push(bounds);
        self.4.push((bounds, bytes.chunks_exact(4).map(|p| p[2]).max().unwrap()));
        Ok(())
    }
    fn label(&mut self, b: Box2, text: &str, color: Rgb, size: i32, weight: i32, align: Align) -> Result<(), ()> {
        self.0.push((text.to_owned(), b, align, color));
        self.2.push((b, size, weight));
        Ok(())
    }
}

fn find<'a>(scene: &'a Chrome, name: &str) -> &'a CellPaint {
    scene.cells.iter().find(|c| c.text == name).unwrap_or_else(|| panic!("missing {name} in {:?}", scene.geometry))
}

// A compact command has a centred glyph rather than a caption. Check the
// actual raster (including disabled contrast), not only the action label.
fn export_glyph(labels: &Labels, m: Metrics, r: Box2, disabled: bool) {
    let size = m.px(20);
    let icon = Box2 { x: r.x + r.w / 2 - size / 2, y: r.y + r.h / 2 - size / 2, w: size, h: size };
    let (_, red) = labels.4.iter().find(|(b, _)| *b == icon).unwrap();
    if disabled { assert!((70..=106).contains(red)); } else { assert!(*red > 150); }
    assert!(!labels.0.iter().any(|(s, b, _, _)| s == "Export" && b.x == r.x && b.y < r.h));
}

fn visible(scene: &Chrome, cache: &mut Cache, names: &[&str]) -> Labels {
    let g = scene.geometry;
    let client = g.client();
    let mut labels = Labels::default();
    scene.draw(&mut labels, cache).unwrap();
    for (i, c) in scene.cells.iter().enumerate() {
        let Box2 { x, y, w, h } = c.rect;
        assert!(
            x >= 0 && y >= 0 && w > 0 && h > 0 && x + w <= client.w && y + h <= client.h,
            "{} {:?} {g:?}",
            c.text,
            c.rect
        );
        if c.floating_message(g) {
            assert!(g.strip && c.action.is_none());
            assert_eq!((y, h), (g.canvas.y + g.metrics.px(8), g.metrics.px(36)));
            assert!(x >= g.canvas.x && x + w <= g.panel.x);
        } else {
            assert!(x >= g.panel.x || x + w <= g.canvas.x || y + h <= g.canvas.y);
        }
        let hit = c.action.as_ref().map(|_| i);
        for (u, v) in [(0, 0), (w / 2, h / 2), (w - 1, h - 1)] {
            assert_eq!(scene.hit((x + u).into(), (y + v).into()), hit, "{} {:?} {g:?}", c.text, c.rect);
        }
        for other in &scene.cells[i + 1..] {
            let b = other.rect;
            assert!(
                b.x + b.w <= x || b.x >= x + w || b.y + b.h <= y || b.y >= y + h,
                "{} over {} {g:?}",
                c.text,
                other.text
            );
        }
    }
    for &name in names {
        let cell = find(scene, name);
        let r = cell.rect;
        assert!(cell.action.is_some() && r.h + 1 >= g.metrics.px(40) && r.w + 1 >= g.metrics.px(40));
        if name == "Export" && r.w < g.metrics.px(50) {
            export_glyph(&labels, g.metrics, r, false);
            continue;
        }
        assert!(
            labels.0.iter().any(|(s, b, _, _)| s == name
                && b.x >= r.x
                && b.y >= r.y
                && b.x + b.w <= r.x + r.w
                && b.y + b.h <= r.y + r.h),
            "no visible label for {name}"
        );
    }
    labels
}

const PAGE: &str = "Export current page";
const TAB: &str = "Export whole section";
const BOOK: &str = "Export notebook";
fn fit(d: &mut Desk<'_>, dpi: u32, w: i32, h: i32, startup: bool, mode: ExportMode) -> Chrome {
    let m = Metrics::new(dpi);
    d.browser.fit_client(m, w, h, startup, false);
    let g = d.browser.geometry(m, w, h, false).unwrap();
    let version = d.life.transport().library_version().unwrap();
    d.browser.scene(
        g,
        mode,
        Some(&version.palette),
        Look::default(),
        Default::default(),
        Default::default(),
        None,
        0,
        None,
    )
}
// Reach the Export entry through the real switch, or through Show and the
// compact menu. Keep fit() itself neutral for tests of a live resize.
fn export_entry(d: &mut Desk<'_>, dpi: u32, w: i32, h: i32, mode: ExportMode) -> Chrome {
    let mut scene = fit(d, dpi, w, h, true, mode);
    if w >= scene.geometry.metrics.px(480) {
        route(d, &scene, "Page");
    } else {
        if scene.geometry.strip {
            assert!(find(&scene, "Show").action == Some(Act::TogglePanel));
            d.browser.toggle_strip();
        }
        d.browser.panel_page = 0;
        for _ in 0..40 {
            scene = fit(d, dpi, w, h, false, mode);
            if scene.cells.iter().any(|c| c.action == Some(Act::OpenExport)) { return scene; }
            let Some(Act::PanelPage(next)) = find(&scene, "More").action else { panic!("missing compact Export") };
            d.browser.panel_page = next;
        }
        panic!("compact menu did not terminate");
    }
    fit(d, dpi, w, h, false, mode)
}
fn route(d: &mut Desk<'_>, scene: &Chrome, name: &str) {
    let r = find(scene, name).rect;
    let index = scene.hit((r.x + r.w / 2).into(), (r.y + r.h / 2).into()).unwrap();
    assert!(d.browser.can_change(d.life));
    let act = scene.cells[index].action.clone().unwrap();
    assert!(d.browser.route_at(scene.geometry, act, false, None).is_none());
}

#[test]
fn startup_to_unpaged_targets_and_tools() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut cache = Cache::default();
    for (dpi, w, h) in [
        (96, 1440, 880),
        (96, 800, 400),
        (192, 1120, 1400),
        (192, 2880, 1810),
        (144, 2880, 1800),
        (288, 2880, 1800),
        (96, 320, 180),
        (96, 320, 232),
        (96, 480, 529),
        (96, 480, 530),
        (96, 583, 700),
        (96, 584, 720),
        (96, 639, 560),
        (96, 640, 560),
        (96, 720, 880),
        (96, 999, 720),
        (96, 1000, 720),
        (110, 399, 266),
        (120, 900, 450),
        (240, 900, 452),
    ] {
        // Desk only supplies keyed rows here. Select the same query family
        // as the shell, including the compact fallback on short clients.
        let m = Metrics::new(dpi);
        let regular = Geometry::fits_lists(m, w, h);
        let mut d = Desk::new(&mut life, if regular { 1440 } else { 320 });
        let initial = export_entry(&mut d, dpi, w, h, A4);
        assert!(find(&initial, "Export").action == Some(Act::OpenExport));
        d.scene();
        d.browser.status = Status::Warning("Check the destination");
        let main = export_entry(&mut d, dpi, w, h, A4);
        visible(&main, &mut cache, &["Export"]);
        let p = d.browser.position.clone().unwrap();
        let version = d.life.transport().library_version().unwrap().clone();
        route(&mut d, &main, "Export");
        let menu = fit(&mut d, dpi, w, h, false, A4);
        visible(&menu, &mut cache, &[PAGE, TAB, "PDF: A4", "Tools", "Back"]);
        assert!(!menu.cells.iter().any(|c| matches!(c.action, Some(Act::PanelPage(_)))));
        println!(
            "{w}x{h}@{dpi} strip={} regular={regular} entry={:?} page={:?} section={:?}",
            main.geometry.strip,
            find(&main, "Export").rect,
            find(&menu, PAGE).rect,
            find(&menu, TAB).rect
        );
        for (text, root) in [(PAGE, None), (TAB, Some(p.section.0)), (BOOK, Some(p.notebook.0))] {
            if text == BOOK && h < m.px(232) {
                continue;
            }
            let Some(Act::ExportCurrent(choice)) = find(&menu, text).action else { panic!("inactive {text}") };
            assert_eq!(d.browser.export_root(choice, menu.geometry, &version, A4, false), Some(root));
            assert_eq!(d.browser.export_root(choice, menu.geometry, &version, Continuous, false), None);
        }
        assert!(find(&menu, "PDF: A4").action == Some(Act::SetPdfMode(Continuous)));
        let long = fit(&mut d, dpi, w, h, false, Continuous);
        assert!(find(&long, "PDF: long").action == Some(Act::SetPdfMode(A4)));
        route(&mut d, &long, "Back");
        assert_eq!(fit(&mut d, dpi, w, h, false, Continuous).geometry, main.geometry);
        route(&mut d, &main, "Export");
        route(&mut d, &menu, "Tools");
        let mut paper = false;
        let mut start = false;
        let mut pens = std::collections::BTreeSet::new();
        for _ in 0..32 {
            let tools = fit(&mut d, dpi, w, h, false, A4);
            let mut next = None;
            for cell in &tools.cells {
                match cell.action {
                    Some(Act::Paper) => paper = true,
                    Some(Act::PageSetup) => start = true,
                    Some(Act::Pen(n)) => {
                        pens.insert(n);
                    }
                    Some(Act::PanelPage(n)) if cell.text == "More" => next = Some(n),
                    _ => {}
                }
            }
            let Some(n) = next else { break };
            d.browser.panel_page = n;
        }
        assert!(paper, "{w}x{h}@{dpi}");
        let tools = fit(&mut d, dpi, w, h, false, A4);
        assert!(start, "missing Page setup {w}x{h}@{dpi}");
        d.browser.route(Act::Paper, false, None);
        let mut chooser = fit(&mut d, dpi, w, h, false, A4);
        for label in ["Lines", "Styles"] {
            if chooser.cells.iter().any(|c| c.text == label && c.action.is_some()) {
                route(&mut d, &chooser, label);
                chooser = fit(&mut d, dpi, w, h, false, A4);
            }
        }
        assert!(chooser.cells.iter().any(|c| c.text == "Dots"));
        assert!(!chooser.cells.iter().any(|c| c.action == Some(Act::History(History::SwitchStart(dpi)))));
        d.browser.route(Act::PageSetup, false, None);
        let setup = fit(&mut d, dpi, w, h, false, A4);
        assert!(setup.cells.iter().any(|c| c.action == Some(Act::History(History::SetSetup(nightink::demo_bridge::PageSetup::Right, dpi)))));
        d.browser.route(Act::ClosePaper, false, None);
        if w >= m.px(480) {
            route(&mut d, &tools, "Draw");
            for cell in &fit(&mut d, dpi, w, h, false, A4).cells {
                if let Some(Act::Pen(n)) = cell.action { pens.insert(n); }
            }
        }
        // The active pen itself can be EditPen instead of Pen(i).
        pens.insert(version.palette.selected());
        assert_eq!(pens.len(), version.palette.presets().len(), "{w}x{h}@{dpi}");
    }
    quit(life, owner);
}

#[test]
fn short_chooser_keeps_the_path_and_separate_bidi_names_inside_their_cards() {
    use crate::demo_ui::painter::fit_name;
    let t = Temp::new();
    let mut editor = Editor::open(&t.path(), 0).unwrap();
    let page = editor.page_id().unwrap();
    let parent = |id| editor.nodes().find(|n| n.id == id).unwrap().parent.unwrap();
    let section = parent(page);
    let book = parent(section);
    let color = editor.nodes().find(|n| n.id == section).unwrap().color;
    let notebook = "Research on mirrors and refraction in glass ".repeat(5);
    let tab = "آزمایشگاه نور و آینه برای کلاس فیزیک ".repeat(3);
    let sheet = "۲۰۲۶ فصل اول اندازه گیری زاویه تابش در آزمایشگاه ".repeat(2);
    for (id, name) in [(book, &notebook), (section, &tab), (page, &sheet)] {
        editor.apply_library_action(A::Rename { id, name: name.clone() }, 1).unwrap();
    }
    assert!(matches!(editor.close(2), CloseOutcome::Closed(r) if r.clean()));
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 320);
    d.scene(); // only the compact page query, no tab rows
    assert_eq!(d.life.transport().library_version().unwrap().section_color, Some(color));
    for dpi in [96, 110, 120, 144, 192, 240] {
        let m = Metrics::new(dpi);
        let (w, h) = (m.px(800), m.px(400));
        d.browser.status = Status::Info("Saved");
        d.browser.widths.path = [m.px(1100), m.px(900)];
        let main = export_entry(&mut d, dpi, w, h, A4);
        route(&mut d, &main, "Export");
        let menu = fit(&mut d, dpi, w, h, false, A4);
        let labels = visible(&menu, &mut Cache::default(), &[PAGE, TAB, BOOK, "Back", "Tools", "PDF: A4"]);
        assert!(!menu.cells.iter().any(|c| c.text == "Saved"));
        let (_, field, _, _) = labels.0.iter().find(|(t, ..)| t == "PDF: A4").unwrap();
        let target = find(&menu, "PDF: A4").rect;
        assert_eq!((target.y, target.y + target.h), (menu.geometry.band.h, menu.geometry.canvas.y));
        assert_eq!((field.y, field.h), (target.y + m.px(3), m.px(32)));
        assert!(field.y + field.h < target.y + target.h);
        let radius = m.px(8);
        for x in [field.x, field.x + field.w - radius] {
            for y in [field.y, field.y + field.h - radius] {
                assert!(labels.3.contains(&Box2 { x, y, w: radius, h: radius }));
            }
        }
        for name in [notebook.as_str(), tab.as_str(), "1 of 1"] {
            let r = find(&menu, name).rect;
            assert_eq!(r.y, menu.geometry.band.h);
            assert!(r.x + r.w <= menu.geometry.panel.x);
        }
        for (title, name, rtl) in [(PAGE, &sheet, true), (TAB, &tab, true), (BOOK, &notebook, false)] {
            let r = find(&menu, title).rect;
            let line = |text: &str| labels.0.iter().find(|(t, b, _, _)| {
                t == text && r.contains(b.x.into(), b.y.into())
            }).unwrap();
            let (_, caption, direction, _) = line(title);
            let (_, b, align, _) = line(name);
            assert!(!direction.rtl(title));
            assert_eq!(align.rtl(name), rtl);
            assert_eq!(caption.y + caption.h, b.y, "shared edge at {dpi} DPI");
            assert!(b.y + b.h <= r.y + r.h && b.x + b.w <= r.x + r.w);
            let advance = |s: &str| Ok(m.px(s.chars().count() as i32 * 8));
            let clipped = fit_name(name, b.w, advance).unwrap();
            assert!(advance(&clipped).unwrap() <= b.w && name.starts_with(clipped.strip_suffix('…').unwrap()));
            if title == TAB {
                let chip = labels.1.iter().map(|(r, _)| *r).find(|chip| chip.w == m.px(20) && chip.h == m.px(16)
                    && chip.x == caption.x + caption.w + m.px(8) && chip.x + chip.w == b.x + b.w
                    && chip.y >= caption.y && chip.y + chip.h <= b.y).unwrap();
                assert_eq!(chip.x + chip.w, r.x + r.w - m.px(12));
                let d = m.px(5);
                for x in [chip.x, chip.x + chip.w - d] {
                    assert!(labels.3.contains(&Box2 { x, y: chip.y, w: d, h: d }));
                    assert!(!labels.3.contains(&Box2 { x, y: chip.y + chip.h - d, w: d, h: d }));
                }
            }
        }
        for status in [Status::Warning("Check the destination"), Status::Uncertain] {
            d.browser.status = status;
            let warning = fit(&mut d, dpi, w, h, false, A4);
            let message = find(&warning, status.panel().0);
            assert_eq!(message.role, Role::Warning);
            assert_eq!(message.rect.y, warning.geometry.band.h);
            assert!(message.rect.x + message.rect.w <= warning.geometry.panel.x);
            assert!(!warning.cells.iter().any(|c| c.text == notebook || c.text == tab || c.text == "1 of 1"));
        }
        let warning = fit(&mut d, dpi, w, h, false, A4);
        route(&mut d, &warning, "Back");
    }
    quit(life, owner);
}

#[test]
fn hidden_tabs_reach_tools_then_back_to_pages_and_the_shelf() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    for width in [480, 720, 1440] {
        let mut d = Desk::new(&mut life, width);
        if !d.browser.strip { d.choose(Act::TogglePanel); }
        let position = d.browser.position.clone();
        d.choose(Act::OpenExport);
        assert!(d.scene().geometry.strip);
        d.choose(Act::Utilities);
        assert!(!d.scene().geometry.strip && d.browser.shelf.tools);
        d.choose(Act::ReturnToPages);
        d.choose(Act::Shelf);
        assert!(d.scene().geometry.canvas.x > 0 && !d.browser.shelf.tools);
        assert_eq!(d.browser.position, position);
    }
    quit(life, owner);
}

#[test]
fn accepted_tab_not_a_browsed_empty_destination_and_no_stale_exports() {
    let t = Temp::new();
    let ids = seed(&t.path());
    let mut e = Editor::open(&t.path(), 4).unwrap();
    let page = e.page_id().unwrap();
    let tab = e.nodes().find(|r| r.id == page).unwrap().parent.unwrap();
    let page_name = "طرح ۲ Studio";
    let tab_name = "برنامه‌ریزی";
    for (id, text) in [(page, page_name), (tab, tab_name)] {
        e.apply_library_action(A::Rename { id, name: text.to_owned() }, 4).unwrap();
    }
    assert!(matches!(e.close(5), CloseOutcome::Closed(r) if r.clean()));
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Toolbar(Tab::Page));
    let main = d.scene();
    assert!(find(&main, tab_name).selected);
    route(&mut d, &main, "Export");
    let menu = d.scene();
    let labels = visible(&menu, &mut Cache::default(), &[PAGE, TAB, BOOK]);
    for name in [page_name, tab_name] {
        assert!(labels.0.iter().any(|(s, _, a, _)| s == name && a.rtl(s)));
    }
    let version = d.life.transport().library_version().unwrap().clone();
    let proof = PanelPaint::default();
    proof.presented_commands(&main, || 100);
    proof.presented_commands(&menu, || 500);
    for title in [PAGE, TAB, BOOK] {
        let c = find(&menu, title);
        let Some(Act::ExportCurrent(choice)) = c.action else { panic!("missing target") };
        let r = c.rect;
        let timed = |time| proof.command_hit(&menu, (r.x + 1).into(), (r.y + 1).into(), Some(time), || 800);
        assert!(timed(499).is_none() && timed(699).is_none() && timed(700).is_some());
        let allowed =
            |d: &Desk<'_>, v: &bridge::LibraryVersion, ink| d.browser.export_root(choice, menu.geometry, v, A4, ink);
        assert!(allowed(&d, &version, false).is_some());
        assert!(allowed(&d, &version, true).is_none());
        let mut stale = version.clone();
        stale.revision += 1;
        assert!(allowed(&d, &stale, false).is_none());
        stale = version.clone();
        stale.scope.activation += 1;
        assert!(allowed(&d, &stale, false).is_none());
        d.browser.action_pending = true;
        assert!(allowed(&d, &version, false).is_none());
        assert!(find(&d.current_scene(), title).action.is_none());
        d.browser.action_pending = false;
        d.browser.querying_lists = true;
        assert!(allowed(&d, &version, false).is_none());
        d.browser.querying_lists = false;
    }
    let Some(Act::ExportCurrent(old)) = find(&menu, TAB).action else { unreachable!() };
    route(&mut d, &menu, "Back");
    assert!(d.browser.export_root(old, menu.geometry, &version, A4, false).is_none());
    proof.presented_commands(&d.scene(), || 1000);
    let r = find(&main, "New page").rect;
    assert!(proof.command_hit(&main, (r.x + 1).into(), (r.y + 1).into(), Some(999), || 1400).is_none());
    let act = d.tap(|c| c.action == Some(Act::Section(ids[0], None))).unwrap();
    d.commit(act);
    let after = d.scene();
    assert!(find(&after, "Botany").selected);
    route(&mut d, &after, "Export");
    let new = d.scene();
    let names = visible(&new, &mut Cache::default(), &[PAGE, TAB]);
    for name in ["Flowers", "Botany"] {
        assert!(names.0.iter().any(|(s, ..)| s == name), "missing active name {name}");
    }
    let owner_now = d.life.transport().library_version().unwrap().clone();
    assert!(d.browser.export_root(old, new.geometry, &owner_now, A4, false).is_none());
    let Some(Act::ExportCurrent(tab)) = find(&new, TAB).action else { unreachable!() };
    assert_eq!(d.browser.export_root(tab, new.geometry, &owner_now, A4, false), Some(Some(ids[0])));
    proof.presented_commands(&menu, || 1500);
    proof.presented_commands(&new, || 2000);
    let r = find(&new, PAGE).rect;
    assert!(proof.command_hit(&new, (r.x + 1).into(), (r.y + 1).into(), Some(1999), || 2300).is_none());
    route(&mut d, &new, "Back");
    // A move destination only browses, unlike a tab tap which now opens
    // the section and creates its first page if necessary.
    d.browser.show_section(ids[3]);
    let pending = d.current_scene();
    route(&mut d, &pending, "Export");
    assert!(find(&d.current_scene(), TAB).action.is_none());
    let empty = d.scene();
    let disabled = find(&empty, TAB);
    assert_eq!(disabled.role, Role::Disabled);
    assert_eq!(empty.hit((disabled.rect.x + 8).into(), (disabled.rect.y + 8).into()), None);
    assert!(d.browser.export_root(tab, empty.geometry, &owner_now, A4, false).is_none());
    let labels = visible(&empty, &mut Cache::default(), &[PAGE]);
    // With no row for the active page, use the accepted page position and
    // active path, not the name of a row in the newly browsed section.
    for name in ["Page 1 of 1", "Botany", "Empty", "No pages in this section"] {
        assert!(labels.0.iter().any(|(s, ..)| s == name), "missing {name}: {:?}", labels.0);
    }
    quit(life, owner);
}

#[test]
fn loss_selection_modal_and_recovery_cannot_start_a_job() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::Toolbar(Tab::Page));
    let g = d.scene().geometry;
    let version = d.life.transport().library_version().unwrap().clone();
    let scene = |d: &Desk<'_>, selection, lost, palette| {
        d.browser.scene(g, A4, palette, Look::default(), Default::default(), Default::default(), selection, lost, None)
    };
    assert!(find(&scene(&d, Some(&[1]), 0, Some(&version.palette)), "Export").action.is_none());
    d.choose(Act::OpenExport);
    for menu in [scene(&d, None, 1, Some(&version.palette)), scene(&d, Some(&[1]), 0, Some(&version.palette))] {
        for name in [PAGE, TAB, BOOK] {
            let r = find(&menu, name).rect;
            assert_eq!(menu.hit((r.x + 10).into(), (r.y + 10).into()), None);
        }
    }
    assert!(d.browser.escape(d.life));
    d.tap(|c| matches!(c.action, Some(Act::OpenPageMenu(_))));
    d.choose(Act::Delete);
    for menu in [d.current_scene(), scene(&d, None, 0, None)] {
        assert!(menu.cells.iter().all(|c| !matches!(c.action, Some(Act::OpenExport | Act::ExportCurrent(_)))));
    }
    quit(life, owner);
}

#[test]
fn half_screen_reserves_the_second_tab_but_not_tools() {
    use crate::demo_ui::pages::{Lists, Widths};
    let t = Temp::new();
    let mut ed = Editor::open(&t.path(), 0).unwrap();
    let page = ed.page_id().unwrap();
    let parent = |id| ed.nodes().find(|r| r.id == id).unwrap().parent.unwrap();
    let tab = parent(page);
    let book = parent(tab);
    for (id, name) in [(tab, "Research"), (book, "Studio")] {
        ed.apply_library_action(A::Rename { id, name: name.into() }, 1).unwrap();
    }
    for name in ["Projects", "Ideas", "Plans"] {
        ed.apply_library_action(
            A::Create { kind: Section, parent: Some(book), name: name.into(), placement: Placement::End },
            2,
        )
        .unwrap();
    }
    ed.select_page(page, 3).unwrap();
    assert!(matches!(ed.close(4),CloseOutcome::Closed(r) if r.clean()));
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 720);
    d.scene();
    let mut cache = Cache::default();
    for dpi in [96, 110, 144, 192, 288] {
        let m = Metrics::new(dpi);
        d.browser.widths =
            Widths::measure(&Lists::from_owner(&d.browser.lists), |t| Ok(m.px(t.chars().count() as i32 * 8))).unwrap();
        for w in [m.px(720), m.px(1100) - 1, m.px(1100)] {
            let scene = export_entry(&mut d, dpi, w, m.px(880), A4);
            visible(&scene, &mut cache, &["Research", "Projects", "Export"]);
            assert_eq!(
                scene.cells.iter().any(|c| c.text == "Tools" && c.action == Some(Act::Utilities)),
                w >= m.px(1100)
            );
            if w == 720 && dpi == 96 {
                for (title, x, w) in [("Research", 136, 104), ("Projects", 244, 104), ("Ideas", 352, 52)] {
                    assert_eq!(find(&scene, title).rect, Box2 { x, y: 68, w, h: 40 });
                }
                let more = scene.cells.iter().find(|c| c.action == Some(Act::Sections(book))).unwrap();
                assert_eq!(more.rect, Box2 { x: 408, y: 68, w: 44, h: 40 });
                let plus = scene.cells.iter().find(|c| c.action == Some(Act::NewSection(book))).unwrap();
                assert_eq!(plus.rect, Box2 { x: 452, y: 68, w: 44, h: 40 });
                assert_eq!(find(&scene, "Export").rect, Box2 { x: 628, y: 0, w: 44, h: 68 });
            }
        }
    }
    quit(life, owner);
}

fn pens(scene: &Chrome) -> Vec<Box2> {
    scene.cells.iter().filter(|c| c.role == Role::Pen && c.rect.y == 0).map(|c| c.rect).collect()
}

#[test]
fn hidden_and_shown_export_share_one_slot_and_the_same_pen_bank() {
    use nightink::demo_presets::PenPalette;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 720);
    d.scene();
    let pen = PenPalette::default().active_pen().clone();
    let mut cache = Cache::default();
    for dpi in [96, 110, 120, 144, 192, 288] {
        let m = Metrics::new(dpi);
        for n in [1, 5, 6, 7, 8, 10, 16] {
            let palette = PenPalette::new(vec![pen.clone(); n], n - 1).unwrap();
            let bank = (7 + n as i32) * m.px(44);
            // Include the fixed laser; the compact pitch is 40. The ruler
            // returns at 1064, so also exercise the bank just below it.
            let full = m.px(624 + (n as i32 + 1) * 40).max(m.px(1020));
            let extra = full + m.px(44);
            for w in [full - m.px(4), full - 1, full, (bank + m.px(96)).max(m.px(480)), full + m.px(64), extra - 1, extra,
                m.px(1064) - 1, m.px(1064), m.px(8 + (13 + n as i32) * 44).max(m.px(1020))] {
                let h = m.px(880);
                d.browser.fit_client(m, w, h, true, false);
                if !d.browser.strip {
                    d.browser.toggle_strip();
                }
                let scene = |d: &Desk<'_>, selected| {
                    let g = d.browser.geometry(m, w, h, false).unwrap();
                    d.browser.scene(
                        g,
                        A4,
                        Some(&palette),
                        Default::default(),
                        Default::default(),
                        Default::default(),
                        if selected { Some(&[1]) } else { None },
                        0,
                        None,
                    )
                };
                d.browser.toolbar = Tab::Draw;
                let draw = scene(&d, false);
                assert_eq!(pens(&draw), pens(&scene(&d, true)));
                let fixed = if w >= m.px(1064) { 624 } else { 580 };
                if w >= m.px(fixed + (n as i32 + 1) * 40) { assert_eq!(pens(&draw).len(), n); }
                d.browser.toolbar = Tab::Page;
                let hidden = scene(&d, false);
                let entry = find(&hidden, "Export");
                assert!(entry.action == Some(Act::OpenExport));
                assert_eq!(entry.rect.y, 0);
                assert_eq!(hidden.cells.iter().filter(|c| c.text == "Export").count(), 1);
                assert_eq!(pens(&hidden), pens(&scene(&d, true)));
                assert!(pens(&hidden).is_empty());
                assert!(find(&hidden, "Show").action == Some(Act::TogglePanel));
                d.browser.toggle_strip();
                let shown = scene(&d, false);
                assert_eq!(pens(&shown), pens(&hidden));
                assert_eq!(find(&shown, "Export").rect, entry.rect);
                assert!(find(&shown, "Hide").action == Some(Act::TogglePanel));
                if w == full || w == extra {
                    visible(&hidden, &mut cache, &["Export"]);
                    visible(&shown, &mut cache, &["Export"]);
                }
            }
        }
    }
    quit(life, owner);
}

#[test]
fn manual_strip_without_a_tab_return_keeps_export() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 720);
    d.scene();
    d.browser.toggle_strip();
    d.browser.toolbar = Tab::Page;
    for (height, browsing) in [(400, false), (529, false), (880, true)] {
        d.browser.browsing = browsing;
        let hidden = fit(&mut d, 96, 720, height, true, A4);
        assert!(hidden.geometry.strip);
        assert!(find(&hidden, "Show").action == Some(Act::TogglePanel));
        // A non-normal browser still disables the command; it has no tab
        // row to return to even when its client could accommodate one.
        let entry = find(&hidden, "Export");
        assert!(entry.action == (!browsing).then_some(Act::OpenExport));
    }
    quit(life, owner);
}

#[test]
fn selected_compact_export_is_dim_and_never_redirects_to_delete() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 320);
    d.scene();
    let mut cache = Cache::default();
    for dpi in [96, 110, 144, 192, 288] {
        let m = Metrics::new(dpi);
        for (w, h) in [(320, 232), (320, 880), (560, 700), (720, 400), (800, 400), (1000, 400)] {
            // The pen editor returns to the shown panel, not the automatic strip.
            if (w, h) == (320, 880) && d.browser.strip {
                d.browser.toggle_strip();
            }
            let plain = export_entry(&mut d, dpi, m.px(w), m.px(h), A4);
            let palette = &d.life.transport().library_version().unwrap().palette;
            let ink = d.browser.scene(
                plain.geometry,
                A4,
                Some(palette),
                Default::default(),
                Default::default(),
                Default::default(),
                Some(&[1]),
                0,
                None,
            );
            let labels = visible(&ink, &mut cache, &[]);
            let r = find(&plain, "Export").rect;
            let disabled = find(&ink, "Export");
            assert_eq!(r, disabled.rect);
            assert!(disabled.role == Role::Disabled && disabled.action.is_none());
            if w >= 480 { export_glyph(&labels, m, r, true); }
            assert_eq!(pens(&plain), pens(&ink));
            assert!(ink.cells.iter().any(|c| c.action == Some(Act::TogglePanel)));
            let proof = PanelPaint::default();
            let hit =
                |s, down| proof.command_hit(s, (r.x + r.w / 2).into(), (r.y + r.h / 2).into(), Some(down), || 1300);
            proof.presented_commands(&plain, || 100);
            proof.presented_commands(&ink, || 500);
            assert!(hit(&ink, 499).is_none() && hit(&ink, 699).is_none());
            assert!(hit(&ink, 700).is_none());
            proof.presented_commands(&plain, || 1000);
            assert!(hit(&plain, 999).is_none() && hit(&plain, 1199).is_none() && hit(&plain, 1200).is_some());
        }
    }
    quit(life, owner);
}

#[test]
fn chooser_back_never_leaks_into_the_compact_pager_or_back_again() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 320);
    d.choose(Act::TogglePanel);
    while !d.scene().cells.iter().any(|c| c.action == Some(Act::OpenExport)) {
        d.tap(|c| c.text == "More" && c.action.is_some());
    }
    let current = d.browser.panel_page;
    assert!(current > 0);
    let page = d.scene();
    d.choose(Act::OpenExport);
    let chooser = d.scene();
    route(&mut d, &chooser, "Back");
    let closed = d.scene();
    let index = |scene: &Chrome| scene.hit(126., 138.).unwrap();
    assert!(page.cells[index(&page)].action == Some(Act::PanelPage(current - 1)));
    assert!(chooser.cells[index(&chooser)].action == Some(Act::CloseExport));
    assert!(closed.cells[index(&closed)].action == Some(Act::PanelPage(current - 1)));
    for (old, new) in [(&page, &chooser), (&chooser, &closed)] {
        let proof = PanelPaint::default();
        proof.presented_commands(old, || 500);
        proof.presented_commands(new, || 1500);
        proof.presented_commands(new, || 1600); // repeated paint must not reset or discard the deadline
        let hit = |down| proof.command_hit(new, 126., 138., Some(down), || 1750);
        assert_eq!(hit(1499), None);
        assert_eq!(hit(1699), None);
        assert_eq!(hit(1700), Some(index(new)));
    }
    // Outside a chooser transition the normal More/Back loop has no delay.
    let proof = PanelPaint::default();
    for n in 0..8 {
        let scene = d.scene();
        let time = 2000 + n * 25;
        let action = Act::PanelPage(current - 1 + n as usize % 2);
        let i = scene.cells.iter().position(|c| c.action.as_ref() == Some(&action)).unwrap();
        let r = scene.cells[i].rect;
        proof.presented_commands(&scene, || time);
        assert_eq!(proof.command_hit(&scene, r.x.into(), r.y.into(), Some(time as u32), || time), Some(i));
        d.choose(action);
    }
    quit(life, owner);
}

#[test]
fn changed_chooser_then_page_part_guards_only_the_transition() {
    let t = Temp::new();
    let mut ed = Editor::open(&t.path(), 0).unwrap();
    let page = ed.page_id().unwrap();
    let parent = ed.nodes().find(|r| r.id == page).unwrap().parent;
    for n in 0..36 {
        ed.apply_library_action(
            A::Create { kind: Page, parent, name: format!("Page {n}"), placement: Placement::End },
            1,
        )
        .unwrap();
    }
    ed.select_page(page, 2).unwrap();
    assert!(matches!(ed.close(3), CloseOutcome::Closed(r) if r.clean()));
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.choose(Act::OpenExport);
    let chooser = d.scene();
    let changed = fit(&mut d, 96, 1440, 880, false, Continuous);
    route(&mut d, &changed, "Back");
    let proof = PanelPaint::default();
    proof.presented_commands(&chooser, || 100);
    proof.presented_commands(&changed, || 700);
    let r = find(&changed, PAGE).rect;
    let choice = |down| proof.command_hit(&changed, r.x.into(), r.y.into(), Some(down), || 950);
    assert!(choice(699).is_none() && choice(899).is_none() && choice(900).is_some());
    for n in 0..6 {
        assert!(d.browser.wheel_pages(changed.geometry, if n % 2 == 0 { -400 } else { 400 }));
        let scene = d.scene();
        let bounds = scene.page_scroll_bounds().unwrap();
        let i = scene.cells.iter().position(|c| matches!(c.action, Some(Act::Page(nightink::library::LibraryAction::SelectPage { .. })))
            && c.rect.x == bounds.x && c.rect.y >= bounds.y).unwrap();
        let r = scene.cells[i].rect;
        let time = if n == 0 { 1500 } else { 1700 + 25 * n };
        proof.presented_commands(&scene, || time);
        let hit = |down| proof.command_hit(&scene, r.x.into(), r.y.into(), Some(down), || time + 250);
        // A newly exposed page is an ordinary command, not the removed
        // repeatable pager: its own full transition guard must elapse.
        assert_eq!(hit(1499), None);
        assert_eq!(hit(1699), None);
        assert_eq!(hit((time + 199) as u32), None);
        assert_eq!(hit((time + 200) as u32), Some(i));
    }
    quit(life, owner);
}

pub(super) fn assert_dimmed(scene: &Chrome, cell: &CellPaint) {
    let mut labels = Labels::default();
    scene.draw(&mut labels, &mut Cache::default()).unwrap();
    if cell.text == "Export" && cell.rect.w < scene.geometry.metrics.px(50) {
        export_glyph(&labels, scene.geometry.metrics, cell.rect, true);
        return;
    }
    assert!(labels.0.iter().any(|(s, b, _, color)| {
        *s == cell.text && cell.rect.contains(b.x.into(), b.y.into()) && *color == [0x6a, 0x65, 0x60]
    }));
}

#[test]
fn acknowledged_loss_cannot_turn_a_queued_press_into_an_export() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    for width in [1000, 480] {
        let mut d = Desk::new(&mut life, width);
        d.choose(Act::Toolbar(Tab::Page));
        let entry = d.scene();
        d.choose(Act::OpenExport);
        let menu = d.scene();
        let owner_version = d.life.transport().library_version().unwrap().clone();
        let proof = PanelPaint::default();
        let hit = |scene: &Chrome, r: Box2, down, now| {
            proof.command_hit(scene, (r.x + r.w / 2).into(), (r.y + r.h / 2).into(), Some(down), || now)
        };
        let warning = |d: &Desk<'_>, g, count| d.browser.scene(
            g, A4, Some(&owner_version.palette), Look::default(), Default::default(), Default::default(),
            None, count, None,
        );
        proof.presented_commands(&menu, || 100);
        for start in [500, 2500] {
            let loss = warning(&d, menu.geometry, 1);
            let ack = loss.cells.iter().position(|c| c.action == Some(Act::Acknowledge(1))).unwrap();
            proof.presented_commands(&loss, || start);
            let r = loss.cells[ack].rect;
            assert_eq!(hit(&loss, r, start as u32 - 1, start + 250), None);
            assert_eq!(hit(&loss, r, start as u32 + 200, start + 250), Some(ack));
            let paint = start + 1000;
            let now = paint + 250;
            proof.presented_commands(&menu, || paint);
            for name in [PAGE, TAB, BOOK, "PDF: A4", "Back", "Tools", "Export"] {
                let c = find(&menu, name);
                let covered = menu.geometry.strip && name == "Export";
                assert_eq!(loss.hit(c.rect.x.into(), c.rect.y.into()), covered.then_some(ack));
                assert!(loss.cells.iter().all(|cell| cell.text != name || cell.action.is_none()));
                assert_eq!(hit(&menu, c.rect, paint as u32 - 1, now), None, "queued {name}");
                assert_eq!(hit(&menu, c.rect, paint as u32 + 199, now), None);
                let i = hit(&menu, c.rect, paint as u32 + 200, now).expect("fresh tap");
                assert!(menu.cells[i].action == c.action);
                if let Some(Act::ExportCurrent(choice)) = c.action {
                    assert!(d.browser.export_root(choice, menu.geometry, &owner_version, A4, false).is_some());
                }
            }
            // Ordinary unchanged band tools still repeat immediately after the warning.
            let eraser = find(&menu, "Undo").rect;
            assert_eq!(loss.hit(eraser.x.into(), eraser.y.into()), menu.geometry.strip.then_some(ack));
            assert_eq!(hit(&menu, eraser, paint as u32 + 1, now).is_some(), !menu.geometry.strip);
        }
        route(&mut d, &menu, "Back");
        proof.presented_commands(&entry, || 4000);
        proof.presented_commands(&warning(&d, entry.geometry, 1), || 4500);
        proof.presented_commands(&entry, || 5500);
        let r = find(&entry, "Export").rect;
        assert_eq!(hit(&entry, r, 5499, 5750), None);
        assert!(hit(&entry, r, 5700, 5750).is_some());
    }
    quit(life, owner);
}

#[test]
fn chooser_preserves_the_actual_tab_row_instead_of_a_path() {
    let t = Temp::new();
    seed(&t.path());
    let (mut life, owner, _) = open(&t.path());
    for width in [584, 640, 720, 1440] {
        let mut d = Desk::new(&mut life, width);
        d.choose(Act::Toolbar(Tab::Page));
        let before = d.scene();
        let row = before.geometry.band.h;
        let entry = find(&before, "Export").rect;
        d.choose(Act::OpenExport);
        let chooser = d.scene();
        for c in before.cells.iter().filter(|c| c.rect.y == row && c.rect != entry) {
            assert!(chooser.cells.contains(c), "{width}: changed {} at {:?}", c.text, c.rect);
        }
        assert_eq!(find(&chooser, "Export").rect, entry);
        route(&mut d, &chooser, "Export");
        assert!(d.scene() == before);
        d.choose(Act::OpenExport);
        d.choose(Act::Shelf);
        assert!(d.browser.shelf.open && d.browser.dismissal().is_none());
        assert!(!d.scene().cells.iter().any(|c| c.text == PAGE));
    }
    quit(life, owner);
}


#[test]
fn row_exports_use_the_painted_item_without_activation_or_writes_to_the_library() {
    use bridge::PdfTarget::{Collection, Row};
    let t = Temp::new();
    let other = seed(&t.path())[0];
    let mut e = Editor::open(&t.path(), 0).unwrap();
    let active = e.page_id().unwrap();
    let section = e.nodes().find(|r| r.id == active).unwrap().parent.unwrap();
    let first = e.nodes().find(|r| r.parent == Some(other)).unwrap().id;
    let add = |e: &mut Editor, parent, title: &str| e.apply_library_action(A::Create {
        kind: Page, parent: Some(parent), name: title.into(), placement: Placement::End,
    }, 1).unwrap().created.unwrap();
    let sibling = add(&mut e, section, "یادداشت");
    let sub = add(&mut e, section, "یادداشت");
    let child = add(&mut e, other, "Flowers");
    for id in [sub, child] { e.apply_library_action(A::Indent { id }, 2).unwrap(); }
    let last = add(&mut e, other, "Last");
    e.select_page(active, 3).unwrap();
    assert!(matches!(e.close(4), CloseOutcome::Closed(r) if r.clean()));

    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.scene();
    let tag = frame(d.life).0;
    paint(d.life, tag, false);
    let version = d.life.transport().library_version().unwrap().clone();
    let book = version.position.as_ref().unwrap().notebook.0;
    let revision = version.revision;
    let db = Db::open_existing(&t.path()).unwrap();
    let writes = || db.int("PRAGMA data_version", &[]).unwrap().unwrap();
    let before = writes();
    for (id, kind, parent, pages) in [
        (active, Page, section, vec![active]),
        (sibling, Page, section, vec![sibling]),
        (sub, Page, section, vec![sub]),
        (section, Section, book, vec![active, sibling, sub]),
        (other, Section, book, vec![first, child, last]),
    ] {
        if kind == Section && !d.browser.shelf.open { d.choose(Act::Shelf); }
        assert!(d.tap(|c| matches!(&c.action, Some(Act::OpenPageMenu(r) | Act::ShelfDots(r) | Act::ExportMenu(r))
            if r.id == id)).is_none());
        let title = if kind == Page { "Export page" } else { "Export section" };
        let target = Row { id, kind, parent, revision };
        for mode in [A4, Continuous] {
            let menu = fit(&mut d, 96, 1440, 880, false, mode);
            let button = find(&menu, title);
            let r = button.rect;
            let i = menu.hit((r.x + 1).into(), (r.y + 1).into()).unwrap();
            let Some(Act::ExportRow(choice)) = menu.cells[i].action else { panic!("missing row export") };
            let allowed = |d: &Desk<'_>, v: &bridge::LibraryVersion, ink| d.browser.export_row(choice, menu.geometry, v, mode, ink);
            assert_eq!(allowed(&d, &version, false), Some(target));
            assert_eq!(allowed(&d, &version, true), None);
            let mut stale = version.clone();
            stale.revision += 1;
            assert_eq!(allowed(&d, &stale, false), None);
            d.browser.action_pending = true;
            assert_eq!(allowed(&d, &version, false), None);
            assert!(find(&d.current_scene(), title).action.is_none());
            d.browser.action_pending = false;
            let (label, next) = if mode == A4 { ("PDF: A4", Continuous) } else { ("PDF: long", A4) };
            assert!(find(&menu, label).action == Some(Act::SetPdfMode(next)));
            assert!(d.browser.export_row(choice, menu.geometry, &version, next, false).is_none());
            let (name, plan) = d.life.transport().pdf_collection(tag.generation, target).unwrap().plan_for(mode).unwrap();
            assert_eq!(plan.pages().iter().map(|p| p.page_id).collect::<Vec<_>>(), pages);
            if id == sub || id == sibling { assert_eq!(name, "یادداشت"); }
            let expected = plan.encode_pdf().unwrap();
            let mut export = crate::pdf_export::PdfExport::default();
            export.mode = mode;
            export.start_with(d.life, tag.generation, Some(target), move |title, bytes| {
                assert_eq!(title, name);
                assert_eq!(bytes, expected);
                Ok("Test.pdf".into())
            });
            await_result(|| (!export.status().starts_with("Exporting")).then_some(()));
            assert!(export.status().ends_with("Test.pdf"));
            if mode == Continuous {
                assert!(d.browser.escape(d.life));
                assert!(allowed(&d, &version, false).is_none());
            }
        }
        assert_eq!(d.life.transport().library_version().unwrap().scope, version.scope);
        assert_eq!(d.browser.position, version.position);
        assert_eq!(writes(), before);
    }
    // Manage in the compact layout must not quietly substitute the open page.
    let mut compact = Desk::new(d.life, 420);
    compact.choose(Act::TogglePanel);
    compact.tap(|c| matches!(&c.action, Some(Act::Pick(r)) if r.id == sub));
    let menu = compact.scene();
    let Some(Act::ExportRow(choice)) = find(&menu, "Export page").action else { panic!("managed page") };
    assert_eq!(compact.browser.export_row(choice, menu.geometry, &version, A4, false),
        Some(Row { id: sub, kind: Page, parent: section, revision }));
    compact.tap(|c| matches!(&c.action, Some(Act::Pick(r)) if r.id == sibling));
    assert!(compact.browser.export_row(choice, menu.geometry, &version, A4, false).is_none());
    for target in [Collection(sub), Row { id: sub, kind: Section, parent: section, revision },
        Row { id: sub, kind: Page, parent: other, revision }, Row { id: sub, kind: Page, parent: section, revision: revision + 1 }] {
        assert!(d.life.transport().pdf_collection(tag.generation, target).unwrap().plan().is_err());
    }
    drop(db);
    quit(life, owner);
}

#[test]
fn row_export_menu_refuses_lost_or_replaced_rows_and_fits_between_pagers() {
    let t = Temp::new();
    let other = seed(&t.path())[0];
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 720);
    d.choose(Act::Shelf);
    let old = d.scene();
    d.tap(|c| matches!(&c.action, Some(Act::ExportMenu(r)) if r.id == other));
    let version = d.life.transport().library_version().unwrap().clone();
    for dpi in [96, 110, 144, 192, 288] {
        let m = Metrics::new(dpi);
        let menu = fit(&mut d, dpi, m.px(480), m.px(530), false, A4);
        let export = find(&menu, "Export section");
        let Some(Act::ExportRow(choice)) = export.action else { panic!("section export") };
        let mut labels = Labels::default();
        menu.draw(&mut labels, &mut Cache::default()).unwrap();
        assert!(labels.0.iter().any(|(s, b, a, _)| s == "Export section" && b.x == export.rect.x + m.px(9)
            && b.x + b.w == export.rect.x + export.rect.w && *a == Align::Left));
        for action in [Act::Delete, Act::Move, Act::Rename] {
            assert!(menu.cells.iter().any(|c| c.action.as_ref() == Some(&action)));
        }
        for (ink, lost) in [(None, 1), (Some(&[1][..]), 0)] {
            let blocked = d.browser.scene(menu.geometry, A4, Some(&version.palette), Look::default(),
                Default::default(), Default::default(), ink, lost, None);
            let c = find(&blocked, "Export section");
            assert!(c.action.is_none());
            assert_dimmed(&blocked, c);
            assert!(blocked.hit(c.rect.x.into(), c.rect.y.into()).is_none());
        }
        assert!(d.browser.export_row(choice, menu.geometry, &version, A4, false).is_some());
    }
    let menu = d.scene();
    let proof = PanelPaint::default();
    proof.presented_commands(&old, || 500);
    proof.presented_commands(&menu, || 1000);
    let cell = find(&menu, "Export section");
    let hit = |time| proof.command_hit(&menu, cell.rect.x.into(), cell.rect.y.into(), Some(time), || 1500);
    assert!(hit(999).is_none() && hit(1199).is_none() && hit(1200).is_some());
    let Some(Act::ExportRow(choice)) = cell.action else { unreachable!() };
    d.browser.lists.show_part(Section, 64);
    assert!(d.browser.export_row(choice, menu.geometry, &version, A4, false).is_none());
    quit(life, owner);
}


#[test]
fn one_fixed_export_button_with_or_without_tabs_and_exact_restoration() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut cache = Cache::default();
    for (w, h, x, toggle) in [
        (1440, 880, 1320, 1376),
        (976, 400, 884, 928),
        (888, 400, 796, 840),
        (800, 400, 708, 752),
        (720, 880, 628, 672),
        (480, 530, 388, 432),
    ] {
        let regular = Geometry::fits_lists(Metrics::new(96), w, h);
        let mut d = Desk::new(&mut life, if regular { 1440 } else { 320 });
        d.scene();
        for strip in [false, true] {
            d.browser.strip = strip;
            d.browser.toolbar = Tab::Page;
            let before = fit(&mut d, 96, w, h, false, A4);
            let top = |text| before.cells.iter().find(|c| c.text == text && c.rect.y == 0).map(|c| c.rect.x);
            assert!(top("Background & lines").or(top("Background")).is_some());
            assert!(top("Paste").is_none());
            assert_eq!(top(if strip { "Show" } else { "Hide" }), Some(toggle));
            assert_eq!(top("Export"), Some(x));
            assert_eq!(before.cells.iter().filter(|c| c.text == "Export").count(), 1);
            let entry = find(&before, "Export");
            assert_eq!(entry.rect, Box2 { x, y: 0, w: toggle - x, h: if h < 360 { 44 } else { 68 } });
            let field = match entry.rect.w {
                56 => Box2 { x: x + 2, y: 8, w: 52, h: 52 },
                44 => Box2 { x: x + 1, y: 8, w: 42, h: 52 },
                40 => Box2 { x, y: 6, w: 40, h: 32 },
                _ => unreachable!(),
            };
            let labels = visible(&before, &mut cache, &["Export"]);
            assert!(labels.1.contains(&(field, RAISED)));
            if entry.rect.w == 56 {
                let caption = Box2 { y: 40, h: 20, ..entry.rect };
                assert!(labels.0.contains(&("Export".into(), caption, Align::Center, TEXT)));
                assert!(labels.2.contains(&(caption, 12, 600)));
            }
            if w == 1440 && !strip {
                assert_eq!(find(&before, "Tools").rect, Box2 { x: 1156, y: 68, w: 60, h: 40 });
            }
            assert!(pens(&before).is_empty());
            for close in ["Back", "Export"] {
                route(&mut d, &before, "Export");
                let chooser = fit(&mut d, 96, w, h, false, A4);
                let labels = visible(&chooser, &mut cache, &["Export", PAGE, TAB, "Back"]);
                assert!(labels.1.contains(&(field, PRESS)));
                assert_eq!(chooser.geometry.strip, strip);
                assert_eq!(chooser.geometry.canvas.y, before.geometry.canvas.y);
                assert_eq!(find(&chooser, "Export").rect, entry.rect);
                route(&mut d, &chooser, close);
                assert!(fit(&mut d, 96, w, h, false, A4) == before);
            }
        }
    }
    quit(life, owner);
}

#[test]
fn export_preserves_shelf_and_is_never_replaced_by_a_destructive_edit() {
    let t = Temp::new();
    seed(&t.path());
    let (mut life, owner, _) = open(&t.path());
    for w in [720, 999, 1000, 1440] {
        let mut d = Desk::new(&mut life, w);
        d.choose(Act::Shelf);
        d.choose(Act::Toolbar(Tab::Page));
        let before = d.scene();
        for close in ["Back", "Export"] {
            d.choose(Act::OpenExport);
            let chooser = d.scene();
            assert_eq!(chooser.geometry.canvas.x, if w >= 1000 { 280 } else { 0 });
            assert_eq!(chooser.geometry.panel.w, 240);
            if w >= 1000 {
                for c in before.cells.iter().filter(|c| c.rect.x < 280 && c.rect.y >= 108) {
                    assert!(chooser.cells.contains(c), "lost shelf row {}", c.text);
                }
            }
            route(&mut d, &chooser, close);
            assert!(d.scene() == before);
        }
        d.choose(Act::Shelf);
        let version = d.life.transport().library_version().unwrap().clone();
        for strip in [false, true] {
            d.browser.strip = strip;
            let main = d.scene();
            let scene = |selection, palette| d.browser.scene(main.geometry, A4, palette, Look::default(),
                Default::default(), Default::default(), selection, 0, None);
            let recovery = scene(None, None);
            assert!(!recovery.cells.iter().any(|c| c.action == Some(Act::OpenExport)));
            let ink = scene(Some(&[1]), Some(&version.palette));
            let disabled = find(&ink, "Export");
            assert_eq!(disabled.rect, find(&main, "Export").rect);
            assert!(disabled.action.is_none());
            assert_dimmed(&ink, disabled);
            assert!(!ink.cells.iter().any(|c| c.rect.y == 0 && matches!(c.action, Some(Act::CutInk | Act::DeleteInk))));
        }
    }
    quit(life, owner);
}

#[test]
fn chooser_list_exit_drops_only_the_hidden_shelf_menu_before_escape() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    for width in [720, 999, 1000, 1440] {
        let mut d = Desk::new(&mut life, width);
        d.choose(Act::Shelf);
        d.tap(|c| matches!(&c.action, Some(Act::ShelfDots(row)) if row.kind == Section));
        let picked = d.browser.shelf.picked.clone().unwrap();
        d.choose(Act::Toolbar(Tab::Page));
        let before = d.scene();
        for close in ["Back", "Export"] {
            d.choose(Act::OpenExport);
            let chooser = d.scene();
            route(&mut d, &chooser, close);
            assert!(d.scene() == before);
        }
        d.choose(Act::OpenExport);
        d.choose(Act::ToggleList);
        let list = d.scene();
        assert_eq!(list.geometry.panel.w, 240);
        if width >= 1000 {
            assert!(d.browser.shelf.open && list.geometry.canvas.x == 280);
            assert_eq!(d.browser.shelf.picked, Some(picked));
            assert!(d.browser.dismissal() == Some(Act::Cancel));
        } else {
            assert!(!d.browser.shelf.open && list.geometry.canvas.x == 0);
            assert!(d.browser.shelf.picked.is_none(), "hidden section menu at {width} DIP");
            assert!(d.browser.dismissal().is_none());
            d.choose(Act::Toolbar(Tab::Draw));
            d.choose(Act::Lasso);
            assert!(d.life.lasso.selected);
            assert!(d.browser.escape(d.life));
            assert!(!d.life.lasso.selected, "first Escape must cancel lasso");
        }
    }
    quit(life, owner);
}

#[path = "pdf_dispatch.rs"]
mod pdf_dispatch;

#[test]
fn chooser_warnings_survive_back_escape_and_late_arrival_on_short_strips() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut cache = Cache::default();
    for (w, h) in [(320, 180), (480, 232), (720, 300), (720, 880)] {
        let mut d = Desk::new(&mut life, if h >= 530 { 1440 } else { 320 });
        d.scene();
        let palette = d.life.transport().library_version().unwrap().palette.clone();
        for dpi in [96, 120, 144, 240] {
            let m = Metrics::new(dpi);
            let frame = |b: &Browser, lost| {
                let g = b.geometry(m, m.px(w), m.px(h), false).unwrap();
                b.scene(g, A4, Some(&palette), Look::default(), Default::default(), Default::default(), None, lost, None)
            };
            for strip in [false, true] {
                for shapes in [false, true] {
                    d.browser.strip = strip;
                    d.browser.status = Status::Uncertain;
                    let open = |d: &mut Desk<'_>| {
                        if shapes {
                            d.browser.take_tool(d.life, Act::OpenShapes);
                            assert!(d.life.shape.is_none());
                        } else {
                            let shown = frame(&d.browser, 0);
                            if w < 480 {
                                assert!(d.browser.open_pdf(shown.geometry, &palette));
                            } else {
                                route(d, &shown, "Page");
                                route(d, &frame(&d.browser, 0), "Export");
                            }
                        }
                    };
                    open(&mut d);
                    let first = frame(&d.browser, 0);
                    let save = Status::Uncertain.panel().0;
                    assert_eq!(find(&first, save).role, Role::Warning);
                    route(&mut d, &first, "Back");
                    assert_eq!(d.browser.status.panel(), (save, true));
                    assert!(d.life.shape.is_none());

                    d.browser.status = Status::default();
                    open(&mut d);
                    let plain = frame(&d.browser, 0);
                    let text = "ذخیره انجام نشد";
                    d.browser.status = Status::Warning(text);
                    let warning = frame(&d.browser, 0);
                    assert_eq!(plain.geometry, warning.geometry);
                    let message = find(&warning, text);
                    assert_eq!(message.role, Role::Warning);
                    assert!(message.action.is_none());
                    let labels = visible(&warning, &mut cache, &["Back"]);
                    assert!(labels.0.iter().any(|(s, r, align, color)| s == text && *r == message.rect
                        && align.rtl(s) && *color == [255, 201, 163]));
                    let proof = PanelPaint::default();
                    proof.presented_commands(&plain, || 100);
                    proof.presented_commands(&warning, || 500);
                    let names: &[&str] = if shapes { &["Line", "Dashed line", "Arrow", "Double arrow", "Back"] }
                        else if h == 180 { &[PAGE, TAB, "Back", "Tools", "PDF: A4"] }
                        else { &[PAGE, TAB, BOOK, "Back", "Tools", "PDF: A4"] };
                    for &name in names {
                        let old = find(&plain, name);
                        let now = find(&warning, name);
                        let r = now.rect;
                        assert!(now.action.is_some() && now.action == old.action && r.w >= m.px(40) && r.h >= m.px(40));
                        let hit = |down| proof.command_hit(&warning, (r.x + r.w / 2).into(), (r.y + r.h / 2).into(),
                            Some(down), || 900);
                        assert_eq!(hit(699).is_none(), old.rect != r);
                        assert!(hit(700).is_some());
                    }
                    d.browser.query_status = Status::Uncertain;
                    let uncertain = frame(&d.browser, 0);
                    assert_eq!(find(&uncertain, save).role, Role::Warning);
                    assert!(!uncertain.cells.iter().any(|c| c.text == text));
                    d.browser.query_status = Status::default();
                    let loss = frame(&d.browser, 2);
                    assert!(loss.cells[0].action == Some(Act::Acknowledge(2)));
                    assert!(loss.cells.iter().all(|c| c.text != text));
                    assert!(loss.cells.iter().skip(1).all(|c| c.action.is_none() || c.disabled(true)));
                    assert!(d.browser.escape(d.life));
                    assert!(d.browser.dismissal().is_none() && d.life.shape.is_none());
                    assert_eq!(d.browser.status.panel(), (text, true));
                }
            }
        }
    }
    quit(life, owner);
}
