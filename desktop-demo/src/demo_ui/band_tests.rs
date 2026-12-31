//! Tests of the production scene and paint boundary.
use super::paint::PanelPaint;
use super::tests::{actions, fixture, normal, repaint, validate};
use super::*;
use crate::demo_lifecycle::PaintTag;
use crate::demo_ui::band::{Art, Icon, Tool};
use crate::demo_ui::painter::{Cache, Rgb, Surface};

struct Drawing {
    page: Box2,
    patches: Vec<(Box2, usize)>,
}
impl Drawing {
    fn check(&self, b: Box2) {
        assert!(b.w > 0 && b.h > 0);
        assert!(b.y + b.h <= self.page.y || b.x >= self.page.x + self.page.w, "over the page: {b:?}");
    }
}
impl Surface for Drawing {
    fn fill(&mut self, b: Box2, _: Rgb) -> Result<(), ()> {
        self.check(b);
        Ok(())
    }
    fn patch(&mut self, b: Box2, pixels: &[u8]) -> Result<(), ()> {
        self.check(b);
        assert_eq!(pixels.len(), (b.w * b.h * 4) as usize);
        self.patches.push((b, pixels.as_ptr() as usize));
        Ok(())
    }
    fn label(&mut self, b: Box2, _: &str, _: Rgb, size: i32, weight: i32, _: painter::Align) -> Result<(), ()> {
        self.check(b);
        assert!(matches!(size, 12 | 14 | 15 | 16 | 18));
        assert!(matches!(weight, 400 | 600));
        Ok(())
    }
}

#[test]
fn exact_full_layout_and_cached_patches_at_each_scale() {
    let mut s = fixture();
    s.pens = PenPalette::default();
    assert!(s.pens.select(3));
    for dpi in [96, 144, 192, 288] {
        let m = Metrics::new(dpi);
        let g = Geometry::new(m, m.px(1440), m.px(880)).unwrap();
        assert_eq!(g.canvas, Box2 { x: 0, y: m.px(108), w: m.px(1200), h: m.px(772) });
        assert_eq!(g.panel.w, m.px(240));
        let scene = normal(&s).scene(g, 0);
        validate(&scene);
        let hit = |x| &scene.cells[scene.hit(m.px(x).into(), m.px(26).into()).unwrap()];
        assert!(matches!(hit(146).art, Some(Art::Command(Icon::Undo))));
        assert!(matches!(hit(198).art, Some(Art::Command(Icon::Redo))));
        let lasso = scene.cells.iter().find(|c| c.action == Some(Act::Lasso)).unwrap().rect;
        let x = (lasso.x * 96 + dpi as i32 / 2) / dpi as i32;
        assert!(matches!(hit(x + 24).action, Some(Act::Lasso)));
        assert!(matches!(hit(x + 120).action, Some(Act::InsertSpace)));
        assert_eq!(hit(x + 120).rect, Box2 { x: lasso.x + 2 * lasso.w, w: m.px(48), ..lasso });
        assert_eq!(hit(x + 120).text, "Insert space");
        assert!(matches!(hit(x + 168).action, Some(Act::Eraser)));
        assert!(matches!(hit(1184).action, Some(Act::Shapes)));
        assert!(matches!(hit(1232).action, Some(Act::Ruler)));
        assert_eq!(hit(1232).text, "Ruler");
        assert_eq!(hit(1232).rect.w, m.px(48));
        let mut active = normal(&s).scene(g, 0);
        active.mark_ruler(true);
        assert!(active.cells.iter().any(|c| c.action == Some(Act::Ruler) && c.selected));
        active.mark_ruler(false);
        assert!(active == scene);
        assert_eq!(x, 256);
        let pen_x = 464;
        let readout = pen_x + 10 * 44 + 8 + 8 + 44 + 8;
        assert!(matches!(hit(readout + 18).action, Some(Act::EditPen)));
        assert_eq!(hit(readout + 18).rect.x, m.px(readout));
        assert_eq!(hit(readout + 18).text, "0.35 mm");
        for i in 0..10 {
            let pen_x = pen_x + if i == 9 { 8 } else { 0 };
            let cell = hit(pen_x + 22 + i * 44);
            assert_eq!(cell.rect, Box2 { x: m.px(pen_x + i * 44), y: 0, w: m.px(44), h: m.px(68) });
            assert_eq!(cell.selected, i == 3);
            assert_eq!(cell.art, Some(Art::Tool(Tool::Pen(s.pens.presets()[i as usize].clone()))));
            if i == 3 {
                assert!(matches!(cell.action, Some(Act::EditPen)));
            } else {
                assert!(matches!(cell.action,Some(Act::Pen(n)) if n==i as usize));
            }
        }
        let mut cache = Cache::default();
        let mut draw = |scene: &Chrome| {
            let mut out = Drawing { page: g.canvas, patches: vec![] };
            scene.draw(&mut out, &mut cache).unwrap();
            out.patches
        };
        let first = draw(&scene);
        // Six switch corners, five commands, seven tools, ten pens, one readout,
        // and four corners on the managed format field. Selection keeps all of them.
        assert_eq!(first.len(), 6 + 5 + 7 + 10 + 1 + 4);
        assert_eq!(draw(&scene), first);
        let mut changed = normal(&s);
        changed.ink_selected = true;
        let selection = changed.scene(g, 0);
        validate(&selection);
        let after = draw(&selection);
        assert_eq!(after.len(), first.len());
        for (r, address) in first {
            assert!(after.iter().any(|(rect, _)| *rect == r));
            if ![x, pen_x + 3 * 44, readout].iter().any(|&x| r.x == m.px(x)) {
                assert!(after.contains(&(r, address)), "unchanged patch recomputed: {r:?}");
            }
        }
    }
}

#[test]
fn toolbar_widths_keep_the_active_pen_and_all_wide_commands() {
    let mut s = fixture();
    let pens = s.pens.clone();
    let pos = PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
        index: 0, total: 1, previous: None, next: None };
    for count in [10, 14, 15, 16] {
        s.pens = PenPalette::new(pens.presets()[..count].to_vec(), count - 1).unwrap();
        for (width, capacity) in [(480, 2), (584, 5), (720, 5), (976, 9), (1025, 10), (1064, 10), (1136, 11), (1244, 14), (1440, 16), (1600, 16)] {
            for dpi in [96, 144, 192] {
                let m = Metrics::new(dpi);
                let g = Geometry::new(m, m.px(width), m.px(880)).unwrap();
                let mut p = normal(&s);
                p.position = Some(&pos);
                let scene = p.scene(g, 0);
                validate(&scene);
                let mut cells = scene.cells.iter().filter(|c| c.rect.y == 0).collect::<Vec<_>>();
                cells.sort_by_key(|c| c.rect.x);
                assert!(cells.iter().all(|c| c.rect.w >= m.px(if matches!(c.art,
                    Some(Art::Tool(Tool::Pen(_) | Tool::Laser(_)))) { 40 } else { 44 })));
                assert_eq!(cells.iter().filter(|c| c.role == Role::Pen).count(), count.min(capacity));
                assert!(cells.iter().any(|c| c.selected && c.action == Some(Act::EditPen)));
                let labels: Vec<_> = cells.iter().filter(|c| c.role != Role::Pen && !matches!(c.art, Some(Art::Slot(..))))
                    .map(|c| c.text.as_str()).collect();
                let mut expected = vec!["Draw", "Page", "Undo", "Redo", "Lasso", "Select"];
                if width >= 640 { expected.push("Insert space"); }
                expected.push("Eraser");
                if width >= 900 { expected.push("Laser pointer"); }
                if width >= 640 { expected.push("Shapes"); }
                if width >= 1064 { expected.push("Ruler"); }
                if width >= 700 { expected.push("Page cuts"); }
                if width >= 900 { expected.push("Paste"); }
                expected.push("Hide");
                assert_eq!(labels, expected);
                let readout = width >= 912 + count as i32 * 44;
                assert_eq!(cells.iter().any(|c| matches!(c.art, Some(Art::Slot(..)))), readout);
            }
        }
    }
}

#[test]
fn page_and_both_chrome_edges_are_disjoint_for_input_and_damage() {
    for strip in [false, true] {
        let g = Geometry::layout(Metrics::new(96), 1440, 880, strip).unwrap();
        let c = g.canvas;
        assert!(g.canvas_input(0., c.y.into(), true));
        assert!(!g.canvas_input(0., (c.y - 1).into(), true));
        assert!(g.canvas_input(-1., 500., true));
        assert!(g.canvas_input(100., 900., true));
        assert_eq!(g.canvas_input(c.w.into(), 500., true), strip);
        assert!(repaint(g, Some(c)).canvas);
        assert!(!repaint(g, Some(c)).panel);
        let band = repaint(g, Some(g.band));
        assert!(band.panel && !band.canvas);
        if !strip {
            let column = repaint(g, Some(g.panel));
            assert!(column.panel && !column.canvas);
            let evidence = PanelPaint::default();
            let tag = PaintTag { generation: 1, raster: 1 };
            for damage in [band, column, repaint(g, Some(c))] {
                assert_eq!(evidence.painted(damage, Some(tag)), None);
            }
            assert_eq!(evidence.painted(repaint(g, None), Some(tag)), Some(tag));
        }
    }
}

#[test]
fn every_build_15_action_keeps_its_destination_on_both_sides_of_more() {
    let mut s = fixture();
    let pos = PagePosition {
        notebook: (17, "Studio".into()),
        section: (23, "Lighting".into()),
        index: 2,
        total: 8,
        previous: Some(21),
        next: Some(22),
    };
    for row in &mut s.rows {
        row.deleted = Some(1);
    }
    let form = Form::new(FormKind::Rename(2), "");
    for (width, height) in [(1440, 880), (720, 880), (320, 180)] {
        let g = Geometry::new(Metrics::new(96), width, height).unwrap();
        let mut expected = vec![
            Act::Books,
            Act::Up,
            Act::Trash,
            Act::New,
            Act::Prev,
            Act::Next,
            Act::TogglePanel,
            Act::History(History::Undo),
            Act::History(History::Redo),
            Act::Jump(Jump::Top),
            Act::Jump(Jump::Last),
            Act::Jump(Jump::Normal),
            Act::ExportPdf(None),
            Act::Page(LibraryAction::SelectPage { id: 21 }),
            Act::Page(LibraryAction::SelectPage { id: 22 }),
            Act::Page(LibraryAction::NewPage),
            Act::Lasso,
            Act::Eraser,
            Act::EditPen,
            Act::Rename,
            Act::Delete,
            Act::Move,
            Act::Indent,
            Act::Outdent,
            Act::CopyInk,
            Act::CutInk,
            Act::DeleteInk,
            Act::PasteInk,
            Act::Place(Placement::End),
            Act::Confirm,
            Act::Cancel,
            Act::Acknowledge(2),
        ];
        expected.extend((0..s.pens.presets().len()).map(Act::Pen));
        for row in &s.rows {
            expected.extend([
                Act::Open(row.clone()),
                Act::Pick(row.clone()),
                Act::Place(Placement::Before(row.id)),
                Act::Restore(row.id),
            ]);
        }
        for mode in ["open", "ink", "manage", "move", "trash", "form", "loss"] {
            actions(|i| {
                let mut p = normal(&s);
                p.position = Some(&pos);
                p.title.clear();
                p.selected = None;
                match mode {
                    "ink" => p.ink_selected = true,
                    "manage" => {
                        p.selected = Some(&s.rows[1]);
                        p.pdf_mode = ExportMode::Continuous;
                    }
                    "move" => {
                        // Source outside this window: every displayed Before is legal.
                        p.moving = Some((ROWS as Id + 1, Some(23)));
                        p.moving_here = true;
                    }
                    "trash" => p.trash = true,
                    "form" => p.form = Some(&form),
                    "loss" => p.lost = 2,
                    _ => (),
                }
                let scene = p.scene(g, i);
                for cell in &scene.cells {
                    let r = cell.rect;
                    if let Some(index) = scene.hit((r.x + r.w / 2).into(), (r.y + r.h / 2).into()) {
                        let action = scene.cells[index].action.as_ref().unwrap();
                        expected.retain(|a| a != action);
                    }
                }
                scene
            });
        }
        assert!(expected.is_empty(), "{} missing destinations at width {width}", expected.len());
    }
}

#[test]
fn tabs_keep_history_and_geometry_stable_and_never_redirect_selection_actions() {
    use nightink::model::WritingStart;
    let s = fixture();
    let mut b = browser::Browser::default();
    b.position = Some(PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
        index: 0, total: 1, previous: None, next: None });
    let position = b.position.clone();
    for dpi in [96, 101, 144, 192] {
        let m = Metrics::new(dpi);
        for width in [320, 479, 480, 543, 544, 584, 639, 640, 719, 720, 931, 932, 975, 976, 1440, 1600] {
            for (height, strip, start) in [(232, true, WritingStart::LEFT), (880, false, WritingStart::RIGHT)] {
                let g = Geometry::layout(m, m.px(width), m.px(height), strip).unwrap();
                let scene = |b: &browser::Browser, ink| {
                    let frame = b.scene(g, ExportMode::A4, Some(&s.pens), Look { start, ..Look::default() },
                        Default::default(), Default::default(), ink, 0, None);
                    validate(&frame);
                    assert_eq!(frame.geometry, g);
                    assert!(!frame.cells.iter().any(|c| c.rect.y == 0 && matches!(c.action,
                        Some(Act::CopyInk | Act::CutInk | Act::DeleteInk))));
                    frame
                };
                let draw = scene(&b, None);
                assert_eq!(b.toolbar, Tab::Draw);
                assert!(!draw.cells.iter().any(|c| c.rect.y == 0 && matches!(c.action,
                    Some(Act::OpenExport | Act::Paper))));
                assert_eq!(draw.cells.iter().any(|c| c.rect.y == 0 && c.action == Some(Act::PageCuts)), width >= 700);
                assert_eq!(draw.cells.iter().filter(|c| matches!(c.action, Some(Act::Toolbar(_)))).count(),
                    if width < 480 { 0 } else { 2 });
                if width < 480 { continue; }
                let switch = |b: &mut browser::Browser, frame: &Chrome, tab| {
                    let r = frame.cells.iter().find(|c| c.action == Some(Act::Toolbar(tab))).unwrap().rect;
                    let hit = frame.hit((r.x + r.w / 2).into(), (r.h / 2).into()).unwrap();
                    assert!(b.route_at(g, frame.cells[hit].action.clone().unwrap(), false, None).is_none());
                    assert_eq!(b.toolbar, tab);
                    assert_eq!(b.position, position);
                };
                let ids = [12, 31];
                let selected = scene(&b, Some(&ids));
                b.note_band_drawn(&selected);
                switch(&mut b, &selected, Tab::Page);
                let page = scene(&b, Some(&ids));
                b.note_band_drawn(&page);
                assert!(page.targets.ink == selected.targets.ink && page.targets.pen == selected.targets.pen);
                let plain = scene(&b, None);
                let has = |act| plain.cells.iter().any(|c| c.rect.y == 0 && c.action.as_ref() == Some(&act));
                assert!(has(Act::Paper) && has(Act::OpenExport));
                assert!(!has(Act::PageCuts));
                assert_eq!(has(Act::PageSetup), width >= 544);
                let mut end = 0;
                for action in [Act::Picture(crate::picture::Source::Gallery), Act::Picture(crate::picture::Source::Camera), Act::TextBox, Act::OpenExport] {
                    let rect = plain.cells.iter().find(|c| c.rect.y == 0 && c.action.as_ref() == Some(&action)).unwrap().rect;
                    assert!(rect.x >= end && rect.w + 1 >= m.px(44));
                    end = rect.x + rect.w;
                }
                assert!(!has(Act::Lasso) && !has(Act::EditPen));
                assert!(page.cells.iter().any(|c| c.nav == Some(Nav::Export) && c.disabled(false)));
                let proof = PanelPaint::default();
                for (scene, tick) in [(&draw, 100), (&page, 500)] {
                    proof.presented_commands(scene, || tick);
                    assert!(proof.shortcut_ready(false, tick as u32 + 201, tick + 201));
                    for (key, action) in [(b'Z', Act::History(History::Undo)), (b'Y', Act::History(History::Redo)),
                        (b'V', Act::PasteInk), (b'C', Act::CopyInk), (b'X', Act::CutInk)] {
                        assert!(interaction::pen_shortcut(key.into(), false) == Some(action));
                    }
                }
                for action in [Act::History(History::Undo), Act::History(History::Redo), Act::TogglePanel] {
                    let rect = |f: &Chrome| f.cells.iter().find(|c| c.action.as_ref() == Some(&action)).unwrap().rect;
                    assert_eq!(rect(&page), rect(&draw));
                    assert!(rect(&page).h >= m.px(44));
                }
                switch(&mut b, &page, Tab::Draw);
                assert!(scene(&b, Some(&ids)) == selected);
            }
        }
    }
}

#[test]
fn page_group_moves_to_the_compact_panel_only_where_needed() {
    let s = fixture();
    let pos = PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
        index: 0, total: 1, previous: None, next: None };
    for width in [320, 479, 480, 543, 544, 720, 1440] {
        let g = Geometry::new(Metrics::new(96), width, 232).unwrap();
        let mut page = [false; 7];
        actions(|i| {
            let mut p = normal(&s);
            p.selected = None;
            p.position = Some(&pos);
            let frame = p.utility_scene(g, i, false, &pages::Widths::default(), Some(23), true);
            for c in frame.cells.iter().filter(|c| c.rect.y >= g.canvas.y) {
                for (j, action) in [Act::Paper, Act::OpenExport, Act::PageCuts, Act::PageSetup,
                    Act::Picture(crate::picture::Source::Gallery), Act::Picture(crate::picture::Source::Camera), Act::TextBox].into_iter().enumerate() {
                    if c.action == Some(action) {
                        let r = c.rect;
                        assert!(frame.hit((r.x + 12).into(), (r.y + 12).into()).is_some());
                        page[j] = true;
                    }
                }
                if width >= 480 { assert!(!matches!(c.action, Some(Act::ExportPdf(_) | Act::SetPdfMode(_)))); }
            }
            frame
        });
        assert_eq!(page, [width < 480, width < 480, width < 700, width < 544, width < 480, width < 480, width < 480]);
    }
}

#[test]
fn guarded_commands_follow_the_previous_painted_action_and_rectangle() {
    let mut s = fixture();
    s.pens = PenPalette::default();
    let pos = PagePosition {
        notebook: (17, "Studio".into()),
        section: (23, "Lighting".into()),
        index: 1,
        total: 5,
        previous: Some(1),
        next: Some(3),
    };
    let scene = |width, hidden, ink, page, form: Option<&Form>, lost| {
        let mut p = normal(&s);
        p.position = Some(&pos);
        p.title.clear();
        p.form = form;
        p.ink_selected = ink;
        p.lost = lost;
        if ink {
            p.selected = None;
        }
        p.scene(Geometry::layout(Metrics::new(96), width, 880, hidden).unwrap(), page)
    };
    let swap = |old: &Chrome, other: &Chrome, target: &Act, blocked: bool| {
        let proof = PanelPaint::default();
        let c = old.cells.iter().find(|c| c.action.as_ref() == Some(target)).expect("expected visible target");
        let x = f64::from(c.rect.x + c.rect.w / 2);
        let y = f64::from(c.rect.y + c.rect.h / 2);
        for (when, frame) in [(500, old), (1000, other), (1500, old), (1650, old)] {
            let tag = PaintTag { generation: 1, raster: when };
            assert_eq!(proof.painted(repaint(frame.geometry, None), Some(tag)), Some(tag));
            proof.presented_commands(frame, || when);
        }
        for down in [1499, 1699, 1700] {
            assert_eq!(
                proof.command_hit(old, x, y, Some(down), || 1800).is_none(),
                blocked && down < 1700,
                "{} at {:?} down {}",
                c.text,
                c.rect,
                down
            );
        }
        for now in [(1_u64 << 31) + 2000, (1_u64 << 32) + 1501] {
            proof.presented_commands(old, || now);
            assert!(proof.command_hit(old, x, y, Some(now as u32), || now).is_some());
        }
    };
    let form = |kind| Form::new(kind, "");
    for w in [720, 1440] {
        let ink = scene(w, false, true, 0, None, 0);
        let rename = scene(w, false, false, 0, Some(&form(FormKind::Rename(1))), 0);
        let editor = scene(w, false, true, 0, Some(&form(FormKind::Pen(s.pens.clone()))), 0);
        let loss = scene(w, false, true, 0, None, 1);
        let resized = scene(w + 12, false, true, 0, None, 0);
        let hidden = scene(w, true, true, 0, None, 0);
        let other_page = scene(w, false, true, 1, None, 0);
        for act in [Act::TogglePanel] {
            for absent in [&rename, &editor, &resized] {
                swap(&ink, absent, &act, true);
            }
            // Loss disables a still-present control; it never grants a hit.
            let c = loss.cells.iter().find(|c| c.action.as_ref() == Some(&act)).unwrap();
            assert_eq!(loss.hit(c.rect.x.into(), c.rect.y.into()), None);
            swap(&ink, &loss, &act, false);
            // Identical band cells survive both menu paging and hiding the page list.
            swap(&ink, &other_page, &act, false);
            swap(&ink, &hidden, &act, false);
        }
        let menu = scene(w, false, false, 0, None, 0);
        let delete = scene(w, false, false, 0, Some(&form(FormKind::Delete(1))), 0);
        let other_delete = scene(w, false, false, 0, Some(&form(FormKind::Delete(2))), 0);
        swap(&menu, &rename, &Act::Delete, true);
        swap(&delete, &menu, &Act::Confirm, true);
        swap(&delete, &other_delete, &Act::Confirm, true);
        swap(&editor, &menu, &Act::Preset(preset::Edit::Remove), true);
        swap(&rename, &delete, &Act::Confirm, true);
        swap(&ink, &editor, &Act::History(History::Undo), true);
        swap(&ink, &editor, &Act::Pen(1), true);
        swap(&editor, &menu, &Act::Cancel, true);
    }
}

#[test]
fn guarded_menu_cut_and_delete_returning_after_hidden_or_paged_away() {
    let mut s = fixture();
    s.pens = PenPalette::default();
    let pos = PagePosition {
        notebook: (17, "Studio".into()),
        section: (23, "Lighting".into()),
        index: 1,
        total: 5,
        previous: Some(1),
        next: Some(3),
    };
    let scene = |hidden, page| {
        let mut p = normal(&s);
        p.position = Some(&pos);
        p.selected = None;
        p.ink_selected = true;
        p.title.clear();
        p.scene(Geometry::layout(Metrics::new(96), 720, 880, hidden).unwrap(), page)
    };
    let first = scene(false, 0);
    let hidden = scene(true, 0);
    for act in [Act::DeleteInk, Act::CutInk] {
        let page = (1..=4)
            .map(|p| scene(false, p))
            .find(|c| c.cells.iter().any(|cell| cell.rect.y >= 108 && cell.action.as_ref() == Some(&act)))
            .unwrap();
        let c = page.cells.iter().find(|c| c.rect.y >= 108 && c.action.as_ref() == Some(&act)).unwrap();
        for away in [&first, &hidden] {
            let proof = PanelPaint::default();
            proof.presented_commands(&page, || 100);
            proof.presented_commands(away, || 600);
            proof.presented_commands(&page, || 1000);
            let hit =
                |down| proof.command_hit(&page, (c.rect.x + 10).into(), (c.rect.y + 10).into(), Some(down), || 1250);
            assert!(hit(999).is_none() && hit(1200).is_some());
            assert!(!page.cells.iter().any(|c| c.rect.y == 0 && c.action.as_ref() == Some(&act)));
        }
    }
}

// A fresh hit still resolves the precise current payload; only the timing key
// is shared between consecutive steps of the same operation.
fn timed_hit(scene: &Chrome, cell: &CellPaint, proof: &PanelPaint, down: u32) -> Option<Act> {
    let r = cell.rect;
    proof
        .command_hit(scene, (r.x + r.w / 2).into(), (r.y + r.h / 2).into(), Some(down), || 2000)
        .and_then(|i| scene.cells[i].action.clone())
}

#[test]
fn undo_redo_and_same_pen_repeat_through_repaint_and_temporary_disable() {
    let mut s = fixture();
    s.pens = PenPalette::default();
    let g = Geometry::new(Metrics::new(96), 720, 880).unwrap();
    let scene = |loss, ink, lasso| {
        let mut p = normal(&s);
        p.lost = loss;
        p.ink_selected = ink;
        p.lasso.selected = lasso;
        p.scene(g, 0)
    };
    let original = scene(0, false, false);
    let disabled = scene(1, false, false);
    let proof = PanelPaint::default();
    proof.presented_commands(&original, || 500);
    proof.presented_commands(&original, || panic!("repaint must not reset deadlines"));
    proof.presented_commands(&disabled, || 1000);
    for act in [Act::History(History::Undo), Act::History(History::Redo), Act::Pen(1)] {
        let c = original.cells.iter().find(|c| c.action.as_ref() == Some(&act)).unwrap();
        assert!(timed_hit(&disabled, c, &proof, 1050).is_none());
    }
    proof.presented_commands(&original, || 1100);
    for act in [Act::History(History::Undo), Act::History(History::Redo), Act::Pen(1)] {
        let c = original.cells.iter().find(|c| c.action.as_ref() == Some(&act)).unwrap();
        for down in [1101, 1140, 1180] {
            assert!(timed_hit(&original, c, &proof, down) == Some(act.clone()));
        }
    }
    for (time, frame) in [(1200, scene(0, true, false)), (1450, scene(0, false, true)), (1700, scene(0, false, false))]
    {
        let c = frame.cells.iter().find(|c| c.role == Role::Pen).unwrap();
        proof.presented_commands(&frame, || time);
        assert!(timed_hit(&frame, c, &proof, time as u32 + 199).is_none());
        assert!(timed_hit(&frame, c, &proof, time as u32 + 200) == c.action);
    }
}

#[test]
fn next_previous_repeat_at_the_live_destination_and_pagers_need_no_wait() {
    let s = fixture();
    let g = Geometry::new(Metrics::new(96), 1440, 880).unwrap();
    let pos = PagePosition {
        notebook: (17, "Book".into()),
        section: (23, "Section".into()),
        index: 1,
        total: 8,
        previous: Some(1),
        next: Some(3),
    };
    for notebook in [false, true] {
        let proof = PanelPaint::default();
        for (i, time) in [(1, 100), (2, 500), (0, 550), (3, 600)] {
            let mut p = pos.clone();
            let mut snapshot = s.clone();
            p.previous = (i != 0).then_some(i);
            p.next = (i != 0).then_some(i + 2);
            snapshot.next_offset = (i != 0).then_some(5);
            let mut panel = normal(&snapshot);
            panel.position = Some(&p);
            panel.selected = None;
            panel.prior_items = i != 0;
            let frame = if notebook {
                let lists = pages::Lists { owner: None, books: None, sections: None, pages: None };
                panel.notebook(g, &lists, &pages::Widths::default(), None, false)
            } else {
                panel.scene(g, 0)
            };
            proof.presented_commands(&frame, || time);
            if time == 100 {
                continue;
            }
            for dir in [false, true] {
                let c = frame.cells.iter().find(|c| c.intent == Some(Intent::PageStep(dir))).unwrap();
                let expected =
                    (i != 0).then_some(Act::Page(LibraryAction::SelectPage { id: if dir { i + 2 } else { i } }));
                assert!(timed_hit(&frame, c, &proof, time as u32 + 1) == expected);
                if !notebook {
                    let c = frame.cells.iter().find(|c| c.intent == Some(Intent::ListStep(dir))).unwrap();
                    let expected = (i != 0).then_some(if dir { Act::Next } else { Act::Prev });
                    assert!(timed_hit(&frame, c, &proof, time as u32 + 1) == expected);
                }
            }
        }
    }
    let mut frame = normal(&s).scene(g, 0);
    let proof = PanelPaint::default();
    for n in 1..4 {
        for act in [Act::PanelPage(n), Act::PagePart(Part::Pages { offset: 64 * n, first: 64 * n })] {
            frame.cells[0].action = Some(act.clone());
            proof.presented_commands(&frame, || 1000);
            assert!(timed_hit(&frame, &frame.cells[0], &proof, 999) == Some(act));
        }
    }
}

#[test]
fn width_rgb_and_reorder_repeat_on_the_same_preset_only() {
    use preset::Edit;
    let s = fixture();
    let g = Geometry::new(Metrics::new(96), 720, 880).unwrap();
    let render = |form: &Form| {
        let mut p = normal(&s);
        p.form = Some(form);
        p.scene(g, 0)
    };
    for label in ["+", "−", "+1", "-1", "+16", "-16", "Left", "Right"] {
        let mut form = Form::new(FormKind::Pen(PenPalette::new(s.pens.presets().to_vec(), 6).unwrap()), "");
        if ["+1", "-1", "+16", "-16"].contains(&label) { Edit::Fine(true).apply(&mut form); }
        let proof = PanelPaint::default();
        proof.presented_commands(&render(&form), || 100);
        for time in [500, 540, 580] {
            let scene = render(&form);
            proof.presented_commands(&scene, || time);
            let c = scene.cells.iter().find(|c| c.text == label).unwrap();
            let Some(Act::Preset(edit)) = timed_hit(&scene, c, &proof, time as u32 + 1) else {
                panic!("missing {label}")
            };
            let old = c.action.clone();
            edit.apply(&mut form);
            assert!(render(&form).cells.iter().find(|c| c.text == label).unwrap().action != old);
        }
        // Identical-looking slots are still different editing targets.
        Edit::Select(2).apply(&mut form);
        let scene = render(&form);
        proof.presented_commands(&scene, || 800);
        let c = scene.cells.iter().find(|c| c.text == label).unwrap();
        assert!(timed_hit(&scene, c, &proof, 999).is_none());
        assert!(timed_hit(&scene, c, &proof, 1000) == c.action);
    }
}

#[test]
fn shape_picker_keeps_the_ink_pen_and_the_paper_top_at_every_size() {
    let palette = fixture().pens;
    for dpi in [96, 120, 144, 192, 288] {
        let m = Metrics::new(dpi);
        for (width, height) in [(320,180), (320,232), (348,240), (480,300), (480,640), (720,880), (1440,880)] {
            for strip in [false, true] {
                let mut b = browser::Browser::default();
                b.position = Some(PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
                    index: 0, total: 1, previous: None, next: None });
                b.strip = strip;
                let geometry = |b: &browser::Browser| b.geometry(m, m.px(width), m.px(height), false).unwrap();
                let old = geometry(&b);
                b.shapes_open = true;
                let g = geometry(&b);
                assert_eq!(g.canvas.y, old.canvas.y);
                assert_eq!(g.panel.w, m.px(240));
                let scene = |lost| b.scene_with_shape(g, Default::default(), Some(&palette), Default::default(),
                    Default::default(), Default::default(), Some(Shape::Ellipse), None, lost, None);
                let open = scene(0);
                validate(&open);
                let tiles: Vec<_> = open.cells.iter().filter(|c| matches!(c.action, Some(Act::PickShape(_)))).collect();
                assert!(matches!(tiles.len(), 4 | 8 | 11 | 30));
                assert_eq!(tiles.iter().filter(|c| c.selected).count(), 1);
                assert!(tiles.iter().all(|c| c.selected == (c.action == Some(Act::PickShape(Shape::Ellipse)))));
                assert!(open.cells.iter().any(|c| c.action == Some(Act::CloseShapes)));
                assert!(open.cells.iter().any(|c| c.selected && c.action == Some(Act::Pen(palette.selected()))));
                assert_eq!(open.cells.iter().any(|c| c.action == Some(Act::Shapes) && c.selected), !g.overflow_shapes());
                let mut pixels = Drawing { page: g.canvas, patches: vec![] };
                open.draw(&mut pixels, &mut Cache::default()).unwrap();
                let warning = scene(1);
                validate(&warning);
                assert!(warning.cells.iter().filter(|c| matches!(c.action, Some(Act::PickShape(_)))).all(|c| c.disabled(true)));
            }
        }
    }
}

#[test]
fn shape_tool_or_tiny_tools_row_is_reachable_without_hiding_selected_pen() {
    let s = fixture();
    let pos = PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
        index: 0, total: 1, previous: None, next: None };
    for dpi in [96, 120, 144, 192] {
        let m = Metrics::new(dpi);
        let g = Geometry::new(m, m.px(320), m.px(232)).unwrap();
        let mut found = false;
        actions(|i| {
            let mut p = normal(&s);
            p.position = Some(&pos);
            let scene = p.scene(g, i);
            found |= scene.cells.iter().any(|c| c.action == Some(Act::OpenShapes));
            scene
        });
        assert!(found);
    }
    for dpi in [96, 101, 109, 120, 144, 168, 192] {
        let m = Metrics::new(dpi);
        for width in [320, 347, 348, 360, 480, 720, 839, 840, 960, 1412, 1440] {
            for height in [232, 880] {
                let geometry = Geometry::new(m, m.px(width), m.px(height)).unwrap();
                let mut out = Chrome { targets: Default::default(), section_line: None, geometry, cells: vec![], has_bitmap: true };
                normal(&s).band(&mut out);
                validate(&out);
                assert!(out.cells.iter().any(|c| c.selected && c.role == Role::Pen));
                assert_eq!(out.cells.iter().any(|c| c.action == Some(Act::Shapes)), !geometry.overflow_shapes());
            }
        }
    }
}

#[test]
fn overflow_bank_moves_only_enough_to_reveal_a_hidden_pen_or_fill_space() {
    let mut b = browser::Browser::default();
    let mut pens = fixture().pens;
    let frame = |b: &browser::Browser, pens: &PenPalette, w, selected| {
        let g = Geometry::layout(Metrics::new(96), w, 880, true).unwrap();
        b.scene(g, Default::default(), Some(pens), Default::default(), Default::default(), Default::default(), selected, 0, None)
    };
    let slots = |scene: &Chrome| scene.cells.iter().filter(|c| c.role == Role::Pen).map(|c| {
        let i = match c.action { Some(Act::Pen(i)) => i, Some(Act::EditPen) => scene.targets.pen.unwrap(), _ => unreachable!() };
        (c.rect, i)
    }).collect::<Vec<_>>();
    // Start at the end of a 16-pen bank. Every visible tap, including the
    // first pen shown, must keep every pen in the same position.
    let first = frame(&b, &pens, 720, None);
    b.note_band_drawn(&first);
    let row = slots(&first);
    let left = row[0].1;
    assert!(left > 0 && row.len() > 2);
    for &(_, i) in &row {
        assert!(pens.select(i));
        for selection in [None, Some(&[1_i64][..]), None] {
            let visible = frame(&b, &pens, 720, selection);
            assert_eq!(slots(&visible), row);
            b.note_band_drawn(&visible);
        }
    }
    assert!(pens.select(left - 1));
    let earlier = frame(&b, &pens, 720, None);
    assert_eq!(slots(&earlier)[0].1, left - 1);
    b.note_band_drawn(&earlier);
    assert!(pens.select(15));
    let narrow = frame(&b, &pens, 480, None);
    assert_eq!(slots(&narrow).last().unwrap().1, 15);
    b.note_band_drawn(&narrow);
    let wide = frame(&b, &pens, 720, None);
    assert_eq!(slots(&wide), row);
    b.note_band_drawn(&wide);
    let shorter = PenPalette::new(pens.presets()[..14].to_vec(), 13).unwrap();
    let removed = frame(&b, &shorter, 720, None);
    assert_eq!(slots(&removed).last().unwrap().1, 13);
    assert_eq!(slots(&removed)[0].1, 14 - slots(&removed).len());
}

#[test]
fn tiny_shape_mode_is_visible_and_write_is_a_guarded_pen_hit() {
    let pens = fixture().pens;
    for dpi in [96, 120, 144, 192, 240] {
        let m = Metrics::new(dpi);
        let mut b = browser::Browser::default();
        b.position = Some(PagePosition { notebook: (17, "دفتر".into()), section: (23, "نور".into()),
            index: 0, total: 1, previous: None, next: None });
        b.last_shape = Some(Shape::Triangle);
        let scene = |b: &browser::Browser, w, h, active| {
            let g = b.geometry(m, m.px(w), m.px(h), false).unwrap();
            b.scene_with_shape(g, Default::default(), Some(&pens), Default::default(), Default::default(),
                Default::default(), active, None, 0, None)
        };
        b.toggle_strip();
        for (w, h) in [(1440, 880), (348, 232), (347, 232), (320, 232), (320, 180), (720, 880)] {
            let ink = scene(&b, w, h, None);
            let active = scene(&b, w, h, b.last_shape);
            validate(&active);
            let pen = active.cells.iter().find(|c| c.selected && c.role == Role::Pen).unwrap();
            assert!(pen.action == Some(Act::Pen(pens.selected())));
            assert_eq!(pen.rect, ink.cells.iter().find(|c| c.action == Some(Act::EditPen)).unwrap().rect);
            if active.geometry.overflow_shapes() {
                assert_eq!(pen.art, Some(Art::Write(Shape::Triangle, pens.active_pen().clone(), [0; 3])));
                assert_eq!(pen.text, "Write");
                assert!(!active.cells.iter().any(|c| c.action == Some(Act::Shapes)));
            } else {
                assert!(active.cells.iter().any(|c| c.selected && c.action == Some(Act::Shapes)));
                assert!(matches!(pen.art, Some(Art::Tool(Tool::Pen(_)))));
            }
            let proof = PanelPaint::default();
            proof.presented_commands(&ink, || 100);
            proof.presented_commands(&active, || 500);
            assert!(timed_hit(&active, pen, &proof, 699).is_none());
            assert!(timed_hit(&active, pen, &proof, 700) == Some(Act::Pen(pens.selected())));
            b.note_band_drawn(&active);
        }
        b.toggle_strip();
        for (pick, label) in [(b.last_shape, "Shapes: Triangle"), (None, "Choose a shape")] {
            let (available, _) = actions(|i| {
                b.panel_page = i;
                let shown = scene(&b, 320, 232, pick);
                if let Some(row) = shown.cells.iter().find(|c| c.action == Some(Act::OpenShapes)) {
                    assert_eq!(row.selected, pick.is_some());
                    assert_eq!(row.text, label);
                }
                shown
            });
            assert!(available.contains(label));
        }
        b.toggle_strip();
        let hidden = scene(&b, 320, 232, b.last_shape);
        assert!(hidden.cells.iter().any(|c| c.selected && c.text == "Write"));
    }
}

#[test]
fn room_sign_and_centered_readout_at_both_scales_including_the_hidden_band() {
    struct Badge(Box2, i32, bool, &'static str);
    impl Surface for Badge {
        fn fill(&mut self, _: Box2, _: Rgb) -> Result<(), ()> { Ok(()) }
        fn patch(&mut self, _: Box2, _: &[u8]) -> Result<(), ()> { Ok(()) }
        fn label(&mut self, b: Box2, text: &str, _: Rgb, size: i32, weight: i32, align: painter::Align) -> Result<(), ()> {
            assert_eq!(text, self.3);
            assert_eq!((size, weight), (14, 600));
            assert!(matches!(align, painter::Align::Center));
            assert!((2 * b.x + b.w - 2 * self.0.x - self.0.w).abs() <= 1);
            assert_eq!(b.y + b.h / 2, self.0.y + self.1);
            self.2 = true;
            Ok(())
        }
    }
    let mut s = fixture();
    s.pens = PenPalette::default(); // Keep the wide readout; 16 pens no longer fit beside it.
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        for (width, height) in [(320, 800), (480, 250), (720, 800), (1440, 800)] {
            let g = Geometry::new(m, m.px(width), m.px(height)).unwrap();
            let mut p = normal(&s);
            p.paper.start = nightink::model::WritingStart::RIGHT;
            p.lasso = Lasso { selected: true, room: true, rectangle: false };
            let scene = p.scene(g, 0);
            validate(&scene);
            assert!(scene.cells.iter().any(|c| !c.selected && c.action == Some(Act::Lasso)));
            if width == 1440 {
                assert!(scene.cells.iter().any(|c| c.selected && c.action == Some(Act::InsertSpace) && c.art == Some(Art::Tool(Tool::Room))));
                assert!(scene.cells.iter().any(|c| c.text == "Space" && c.action == Some(Act::InsertSpace)));
            }
            if width == 320 {
                let strip = Geometry::layout(m, m.px(width), m.px(height), true).unwrap();
                let writing = normal(&s).scene(strip, 0);
                let mut room = normal(&s);
                room.lasso = Lasso { selected: true, room: true, rectangle: false };
                let active = room.scene(strip, 0);
                validate(&active);
                let pen = active.cells.iter().find(|c| c.role == Role::Pen && c.selected).unwrap();
                assert_eq!(pen.art, Some(Art::Tool(Tool::Room)));
                assert_eq!(pen.rect, writing.cells.iter().find(|c| c.action == Some(Act::EditPen)).unwrap().rect);
                let proof = PanelPaint::default();
                proof.presented_commands(&active, || 500);
                assert!(timed_hit(&active, pen, &proof, 700) == Some(Act::Pen(s.pens.selected())));
            }
            let mut cache = Cache::default();
            scene.draw(&mut Drawing { page: g.canvas, patches: vec![] }, &mut cache).unwrap();
            for (lines, full, compact) in [
                (-1, "up to 1 line less", "≤1 less"), (-5, "up to 5 lines less", "≤5 less"),
                (1, "1 line", "1 line"), (5, "5 lines", "5 lines"),
            ] {
                let mut probe = Badge(g.canvas, m.px(60), false, if width == 320 { compact } else { full });
                painter::room_label(&mut probe, &mut cache, g, (m.px(60), lines)).unwrap();
                assert!(probe.2);
            }
        }
    }
}

#[test]
fn paper_picker_has_both_axes_and_four_styles_across_sizes_dpi_warnings_and_rtl() {
    use nightink::model::WritingStart;
    let palette = fixture().pens;
    for dpi in [96, 120, 144, 192, 288] {
        let m = Metrics::new(dpi);
        for (width, height) in [(320,180), (320,232), (480,300), (480,408), (480,423), (480,424), (720,880), (1440,880)] {
            for strip in [false, true] {
                let mut b = browser::Browser::default();
                b.position = Some(PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
                    index: 0, total: 1, previous: None, next: None });
                b.strip = strip;
                b.status = Status::Warning("Check the destination");
                let geometry = |b: &browser::Browser| b.geometry(m, m.px(width), m.px(height), false).unwrap();
                let old = geometry(&b);
                b.route_at(old, Act::Paper, false, None);
                let g = geometry(&b);
                assert_eq!((g.panel.w, g.canvas.y), (m.px(240), old.canvas.y));
                assert!(b.dismissal() == Some(Act::ClosePaper));
                for (start, lines) in [(WritingStart::LEFT, Lines::Blank), (WritingStart::RIGHT, Lines::Keywords)] {
                    let paper = Look { lines, start, spacing: 14.17, ..Look::default() };
                    let scene = |b: &browser::Browser, lost| b.scene(g, Default::default(), Some(&palette), paper,
                        Default::default(), Default::default(), None, lost, None);
                    let mut open = scene(&b, 0);
                    validate(&open);
                    if let Some(cmd) = open.cells.iter().find(|c| c.text == "Lines").and_then(|c| c.action.clone()) {
                        b.route_at(g, cmd, false, None);
                        open = scene(&b, 0);
                        validate(&open);
                    }
                    for (label, axis) in [("Horizontal", Lines::Horizontal), ("Vertical", Lines::Vertical)] {
                        let button = open.cells.iter().find(|c| c.text == label).unwrap();
                        assert!(!button.selected);
                        assert!(matches!(button.action, Some(Act::History(History::SetPaper(choice))) if choice.lines == axis));
                    }
                    let spacing = open.cells.iter().filter(|c| matches!(c.text.as_str(), "−" | "+"));
                    assert_eq!(spacing.clone().count(), 2);
                    // Imported 14.17 pt is already below the first 5 mm step.
                    for c in spacing { assert!(!c.selected && c.disabled(false) == (lines == Lines::Blank || c.text == "−")); }
                    if let Some(cmd) = open.cells.iter().find(|c| c.text == "Styles").and_then(|c| c.action.clone()) {
                        b.route_at(g, cmd, false, None);
                        open = scene(&b, 0);
                        validate(&open);
                    }
                    let tiles: Vec<_> = open.cells.iter().filter(|c| matches!(c.art, Some(Art::PaperTile(kind, _))
                        if !matches!(kind, Lines::Horizontal | Lines::Vertical))).collect();
                    assert_eq!(tiles.len(), 4);
                    for c in tiles {
                        let Some(Art::PaperTile(kind, right)) = c.art else { panic!() };
                        assert_eq!(right, start.right());
                        assert_eq!(c.selected, kind == lines);
                        assert_eq!(c.action.is_none(), c.selected);
                        if let Some(action) = &c.action {
                            let Act::History(History::SetPaper(choice)) = action else { panic!() };
                            assert_eq!((choice.lines, choice.spacing), (kind, None));
                        }
                    }
                    assert!(open.cells.iter().any(|c| c.text == "Back" && c.action.is_some()));
                    assert!(!open.cells.iter().any(|c| matches!(c.text.as_str(), "Starts left" | "Starts right")));
                    let mut pixels = Drawing { page: g.canvas, patches: vec![] };
                    open.draw(&mut pixels, &mut Cache::default()).unwrap();
                    let loss = scene(&b, 1);
                    validate(&loss);
                    b.route_at(g, Act::PaperPane(paper_picker::Pane::Background), false, None);
                    assert!(loss.cells.iter().filter(|c| matches!(c.action, Some(Act::History(_)))).all(|c| c.disabled(true)));
                }
                b.route_at(g, Act::ClosePaper, false, None);
                assert_eq!(geometry(&b), old);
            }
        }
    }
}
