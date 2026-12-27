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
struct Labels(Vec<(String, Box2, Align, Rgb)>, Vec<(Box2, Rgb)>, Vec<(Box2, i32, i32)>);
impl Surface for Labels {
    fn fill(&mut self, bounds: Box2, color: Rgb) -> Result<(), ()> {
        self.1.push((bounds, color));
        Ok(())
    }
    fn patch(&mut self, _: Box2, _: &[u8]) -> Result<(), ()> {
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
        assert!(x >= g.panel.x || x + w <= g.canvas.x || y + h <= g.canvas.y);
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
        let initial = fit(&mut d, dpi, w, h, true, A4);
        assert!(find(&initial, "Export").action == Some(Act::OpenExport));
        d.scene();
        d.browser.status = Status::Warning("Check the destination");
        let main = fit(&mut d, dpi, w, h, false, A4);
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
                    Some(Act::History(History::CyclePaper)) => paper = true,
                    Some(Act::History(History::SwitchStart(n))) if n == dpi => start = true,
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
        assert!(paper && start, "{w}x{h}@{dpi}");
        // The active pen itself can be EditPen instead of Pen(i).
        pens.insert(version.palette.selected());
        assert_eq!(pens.len(), version.palette.presets().len(), "{w}x{h}@{dpi}");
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
    let act = d.tap(|c| c.action == Some(Act::Section(ids[3], None))).unwrap();
    d.commit(act);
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
            let scene = fit(&mut d, dpi, w, m.px(880), true, A4);
            visible(&scene, &mut cache, &["Research", "Projects", "Export"]);
            assert_eq!(
                scene.cells.iter().any(|c| c.text == "Tools" && c.action == Some(Act::Utilities)),
                w >= m.px(1100)
            );
            if w == 720 && dpi == 96 {
                for (title, x, w) in [("Research", 136, 104), ("Projects", 244, 104), ("Ideas", 352, 88)] {
                    assert_eq!(find(&scene, title).rect, Box2 { x, y: 68, w, h: 40 });
                }
                let more = scene.cells.iter().find(|c| c.action == Some(Act::Sections(book))).unwrap();
                assert_eq!(more.rect, Box2 { x: 444, y: 68, w: 44, h: 40 });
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
            let bank = m.px(40 * n as i32) + m.px(88) + m.px(132) + m.px(4);
            let full = bank + m.px(92);
            let extra = bank + m.px(96) + m.px(64);
            for w in [full - 1, full, bank + m.px(96), full + m.px(64), extra - 1, extra] {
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
                let hidden = scene(&d, false);
                let entry = find(&hidden, "Export");
                assert!(entry.action == Some(Act::OpenExport));
                assert_eq!(entry.rect.y, 0);
                assert_eq!(hidden.cells.iter().filter(|c| c.text == "Export").count(), 1);
                assert_eq!(pens(&hidden), pens(&scene(&d, true)));
                if w >= full { assert_eq!(pens(&hidden).len(), n); }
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
fn selected_compact_export_is_either_dim_or_a_guarded_cut_without_moving_pens() {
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
            let plain = fit(&mut d, dpi, m.px(w), m.px(h), (w, h) != (320, 880), A4);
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
            let swap = w == 720 || w == 800;
            if swap {
                assert!(ink.cells.iter().any(|c| c.rect == r && c.action == Some(Act::CutInk)));
            } else {
                let disabled = find(&ink, "Export");
                assert_eq!(r, disabled.rect);
                assert!(disabled.role == Role::Disabled && disabled.action.is_none());
                assert!(labels.0.iter().any(|(s, b, _, color)| {
                    s == "Export" && b.x == r.x && b.w == r.w && *color == [0x6a, 0x65, 0x60]
                }));
            }
            if (dpi, w, h) == (96, 320, 880) {
                assert!(!ink.geometry.strip);
                for x in [235., 260.] {
                    assert!(r.contains(x, 32.) && ink.hit(x, 32.).is_none());
                }
            }
            assert_eq!(pens(&plain), pens(&ink));
            if w == 800 {
                assert_eq!(pens(&ink).len(), 10);
                for act in [Act::CopyInk, Act::CutInk, Act::DeleteInk] {
                    assert!(ink.cells.iter().any(|c| c.rect.y == 0 && c.action.as_ref() == Some(&act)));
                }
            }
            if pens(&plain).len() < palette.presets().len() {
                assert!(ink.cells.iter().any(|c| c.action == Some(Act::TogglePanel)));
            }
            let proof = PanelPaint::default();
            let hit =
                |s, down| proof.command_hit(s, (r.x + r.w / 2).into(), (r.y + r.h / 2).into(), Some(down), || 1300);
            proof.presented_commands(&plain, || 100);
            proof.presented_commands(&ink, || 500);
            assert!(hit(&ink, 499).is_none() && hit(&ink, 699).is_none());
            assert_eq!(hit(&ink, 700).is_some(), swap);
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
    d.choose(Act::PanelPage(1));
    let page = d.scene();
    d.choose(Act::OpenExport);
    let chooser = d.scene();
    route(&mut d, &chooser, "Back");
    let closed = d.scene();
    let index = |scene: &Chrome| scene.hit(126., 138.).unwrap();
    assert!(page.cells[index(&page)].action == Some(Act::PanelPage(0)));
    assert!(chooser.cells[index(&chooser)].action == Some(Act::CloseExport));
    assert!(closed.cells[index(&closed)].action == Some(Act::PanelPage(0)));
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
        let action = Act::PanelPage(n as usize % 2);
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
        let scene = d.scene();
        let i = scene.cells.iter().position(|c| matches!(c.action, Some(Act::PagePart(_)))
            && c.text.contains(if n % 2 == 0 { "more pages" } else { "earlier pages" })).unwrap();
        let (r, action) = (scene.cells[i].rect, scene.cells[i].action.clone().unwrap());
        let time = if n == 0 { 1500 } else { 1700 + 25 * n };
        proof.presented_commands(&scene, || time);
        let hit = |down| proof.command_hit(&scene, r.x.into(), r.y.into(), Some(down), || time + 250);
        // Later command changes must neither forget the boundary nor move it.
        assert_eq!(hit(1499), None);
        assert_eq!(hit(1699), None);
        assert_eq!(hit(time.max(1700) as u32), Some(i));
        d.choose(action);
    }
    quit(life, owner);
}

pub(super) fn assert_dimmed(scene: &Chrome, cell: &CellPaint) {
    let mut labels = Labels::default();
    scene.draw(&mut labels, &mut Cache::default()).unwrap();
    assert!(labels.0.iter().any(|(s, b, _, color)| {
        *s == cell.text && cell.rect.contains(b.x.into(), b.y.into()) && *color == [0x6a, 0x65, 0x60]
    }));
}

#[test]
fn acknowledged_loss_cannot_turn_a_queued_press_into_an_export() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    for width in [1000, 320] {
        let mut d = Desk::new(&mut life, width);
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
            let eraser = find(&menu, "Eraser").rect;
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
        assert!(labels.0.iter().any(|(s, b, a, _)| s == "Export section" && b.x == m.px(56)
            && b.x + b.w == export.rect.x + export.rect.w && *a == Align::Left));
        assert!(!menu.cells.iter().any(|c| matches!(c.action, Some(Act::Delete | Act::Move | Act::Rename))));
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
    for (w, h, paper, paste, x, toggle) in [
        (1440, 880, Some(1208), Some(1264), 1320, 1376),
        (800, 400, Some(620), Some(664), 708, 752),
        (764, 880, Some(584), Some(628), 672, 716),
        (763, 880, None, Some(627), 671, 715),
        (720, 880, None, Some(584), 628, 672),
        (480, 530, None, Some(344), 388, 432),
        (320, 232, None, None, 212, 276),
    ] {
        let regular = Geometry::fits_lists(Metrics::new(96), w, h);
        let mut d = Desk::new(&mut life, if regular { 1440 } else { 320 });
        d.scene();
        for strip in [false, true] {
            d.browser.strip = strip;
            let before = fit(&mut d, 96, w, h, false, A4);
            let top = |text| before.cells.iter().find(|c| c.text == text && c.rect.y == 0).map(|c| c.rect.x);
            assert_eq!(top("Paper"), paper);
            assert_eq!(top("Paste"), paste);
            assert_eq!(top(if strip { "Show" } else { "Hide" }), Some(toggle));
            assert_eq!(top("Export"), Some(x));
            assert_eq!(before.cells.iter().filter(|c| c.text == "Export").count(), 1);
            let entry = find(&before, "Export");
            assert_eq!(entry.rect, Box2 { x, y: 0, w: toggle - x, h: if h < 360 { 44 } else { 68 } });
            let field = match entry.rect.w {
                56 => Box2 { x: x + 2, y: 8, w: 52, h: 52 },
                44 => Box2 { x: x + 1, y: 8, w: 42, h: 52 },
                64 => Box2 { x: x + 2, y: 6, w: 60, h: 32 },
                _ => unreachable!(),
            };
            let labels = visible(&before, &mut cache, &["Export"]);
            assert!(labels.1.contains(&(field, RAISED)));
            if h >= 360 {
                let caption = Box2 { y: 40, h: 20, ..entry.rect };
                assert!(labels.0.contains(&("Export".into(), caption, Align::Center, TEXT)));
                assert!(labels.2.contains(&(caption, 12, 600)));
            }
            if w == 1440 && !strip {
                assert_eq!(find(&before, "Tools").rect, Box2 { x: 1156, y: 68, w: 60, h: 40 });
            }
            if matches!(w, 720 | 800) {
                assert_eq!(pens(&before), (0..10).map(|i| Box2 { x: 184 + 40*i, y: 0, w: 40, h: 68 }).collect::<Vec<_>>());
            }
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
fn export_preserves_shelf_and_guards_actual_cut_and_delete_overlaps() {
    let t = Temp::new();
    seed(&t.path());
    let (mut life, owner, _) = open(&t.path());
    for w in [720, 999, 1000, 1440] {
        let mut d = Desk::new(&mut life, w);
        d.choose(Act::Shelf);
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
            let disabled = find(&recovery, "Export");
            assert!(disabled.action.is_none());
            assert_dimmed(&recovery, disabled);
            let ink = scene(Some(&[1]), Some(&version.palette));
            assert_eq!(pens(&main), pens(&ink));
            if w == 1440 {
                for (title, x) in [("Copy", 1096), ("Cut", 1152), ("Delete", 1208), ("Paste", 1264), ("Export", 1320)] {
                    assert_eq!(find(&ink, title).rect.x, x);
                }
                assert!(find(&ink, "Export").action.is_none());
                assert_dimmed(&ink, find(&ink, "Export"));
            }
            if w != 720 { continue; }
            for (name, action) in [("Export", Act::CutInk), (if strip { "Show" } else { "Hide" }, Act::DeleteInk)] {
                let r = find(&main, name).rect;
                assert!(ink.cells.iter().any(|c| c.rect == r && c.action.as_ref() == Some(&action)));
                let proof = PanelPaint::default();
                let hit = |scene, down| proof.command_hit(scene, (r.x + 22).into(), 32., Some(down), || 3000);
                proof.presented_commands(&main, || 500);
                for (new, time) in [(&ink, 1000), (&main, 2000)] {
                    proof.presented_commands(new, || time);
                    assert!(hit(new, time as u32 - 1).is_none());
                    assert!(hit(new, time as u32 + 199).is_none());
                    assert!(hit(new, time as u32 + 200).is_some());
                }
            }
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
