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
        assert!(matches!(hit(34).art, Some(Art::Command(Icon::Undo))));
        assert!(matches!(hit(86).art, Some(Art::Command(Icon::Redo))));
        assert!(matches!(hit(426).action, Some(Act::Lasso)));
        assert!(matches!(hit(474).action, Some(Act::Eraser)));
        assert!(matches!(hit(996).action, Some(Act::EditPen)));
        assert_eq!(hit(996).rect.x, m.px(954));
        assert_eq!(hit(996).text, "0.35 mm");
        for i in 0..10 {
            let cell = hit(528 + i * 44);
            assert_eq!(cell.rect, Box2 { x: m.px(506 + i * 44), y: 0, w: m.px(44), h: m.px(68) });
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
        assert_eq!(first.len(), 27); // including the export field, arrow and managed mode field
        assert_eq!(draw(&scene), first);
        let mut changed = normal(&s);
        changed.ink_selected = true;
        let selection = changed.scene(g, 0);
        validate(&selection);
        let after = draw(&selection);
        assert_eq!(after.len(), 29); // Copy and Cut added; Delete replaces Paper
        for (r, address) in first {
            assert!(after.iter().any(|(rect, _)| *rect == r));
            if ![402, 638, 954, 1208].iter().any(|&x| r.x == m.px(x)) {
                assert!(after.contains(&(r, address)), "unchanged patch recomputed: {r:?}");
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
            Act::History(History::CyclePaper),
            Act::History(History::CycleSpacing),
            Act::Jump(Jump::Top),
            Act::Jump(Jump::Last),
            Act::Jump(Jump::Normal),
            Act::SetPdfMode(ExportMode::A4),
            Act::SetPdfMode(ExportMode::Continuous),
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
                        p.moving = Some((2, Some(23)));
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
fn half_screen_ink_replaces_only_the_three_command_cells_when_all_pens_fit() {
    let mut s = fixture();
    let pens = PenPalette::default();
    for (count, minimum, six) in [(10, 716, 852), (8, 636, 772)] {
        s.pens = PenPalette::new(pens.presets()[..count].to_vec(), 3).unwrap();
        for width in [minimum - 1, minimum, minimum + 3, minimum + 4, six - 1, six] {
            for dpi in [96, 192] {
                let m = Metrics::new(dpi);
                let w = m.px(width);
                for listed in [true, false] {
                    let g = Geometry::with_list(m, w, m.px(880), false, listed).unwrap();
                    let position = PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
                        index: 0, total: 1, previous: None, next: None };
                    let scene = |selected| {
                        let mut p = normal(&s);
                        p.position = Some(&position);
                        p.lasso.selected = true;
                        p.ink_selected = selected;
                        let mut out = Chrome { targets: Default::default(), section_line: None, geometry: g, cells: vec![], has_bitmap: true };
                        p.band(&mut out);
                        validate(&out);
                        out
                    };
                    let before = scene(false);
                    let mut after = scene(true);
                    let swap = (minimum..six).contains(&width);
                    for c in [&before, &after] {
                        let visible = c.cells.iter().filter(|c| c.role == Role::Pen).count();
                        assert_eq!(visible == count, width >= minimum, "{count} pens at {width} DIP");
                        assert!(!c.cells.iter().any(|c| matches!(c.art, Some(Art::Slot(_)))));
                    }
                    let normal = [Act::PasteInk, Act::OpenExport, Act::TogglePanel];
                    let editing = [Act::CopyInk, Act::CutInk, Act::DeleteInk];
                    for (scene, commands, selected) in [(&before, &normal, false), (&after, if swap { &editing } else { &normal }, true)] {
                        for (i, act) in commands.iter().enumerate() {
                            let x = w - m.px(136 - 44 * i as i32);
                            let rect = Box2 { x, y: 0, w: m.px(44), h: m.px(68) };
                            let cell = scene.cells.iter().find(|c| c.rect == rect).unwrap();
                            let hit = scene.hit((x + m.px(22)).into(), m.px(32).into());
                            if *act == Act::OpenExport && selected {
                                assert!(cell.action.is_none() && hit.is_none());
                            } else {
                                assert!(cell.action.as_ref() == Some(act) && hit.is_some());
                            }
                        }
                    }
                    if width < six {
                        assert_eq!(before.cells.len(), after.cells.len());
                        for (old, new) in before.cells.iter().zip(&mut after.cells) {
                            // Same artwork and slot, but selection makes this a recolour command.
                            if let Some(Act::Pen(slot)) = old.action {
                                assert!(new.intent == Some(Intent::Recolour(slot, s.pens.presets()[slot].color)));
                                new.intent = old.intent;
                            }
                            assert_eq!(old.rect, new.rect);
                            assert_eq!(old != new, old.action == Some(Act::OpenExport) || swap && old.rect.x >= w - m.px(136));
                        }
                    } else {
                        for act in &editing {
                            assert!(after.cells.iter().any(|c| c.action.as_ref() == Some(act)));
                        }
                    }
                }
            }
        }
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
        for act in [Act::DeleteInk, Act::CutInk] {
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
            // The identical action in the band did not move or vanish.
            let band = page.cells.iter().find(|c| c.rect.y == 0 && c.action.as_ref() == Some(&act)).unwrap();
            assert!(proof.command_hit(&page, (band.rect.x + 10).into(), 32., Some(999), || 1250).is_some());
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
