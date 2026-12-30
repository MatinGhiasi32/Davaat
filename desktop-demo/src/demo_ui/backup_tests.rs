use super::*;

#[test]
fn duplicate_and_delete_are_distinct_and_leave_room_at_both_scales() {
    let mut cache = Cache::default();
    let sample = Sample::new(1, 0, 1);
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        let mut shelf = Shelf::default();
        let page = &sample.pages.rows[0];
        shelf.picked = Some(page.clone());
        let g = Geometry::new(m, m.px(720), m.px(880)).unwrap();
        let scene =
            sample
                .panel()
                .workspace(g, &sample.lists(), &Widths::default(), None, false, &shelf);
        let surface = inspect(&scene, &mut cache, true);
        let rect = |s: &str| scene.cells.iter().find(|c| c.text == s).unwrap().rect;
        let duplicate = rect("Duplicate");
        let delete = rect("Delete");
        assert_eq!(
            (duplicate.w, delete.w, duplicate.h),
            (m.px(107), m.px(107), m.px(44))
        );
        assert_eq!(duplicate.x + duplicate.w, delete.x);
        for (r, label) in [(duplicate, "Duplicate"), (delete, "Delete")] {
            let (b, _, _) = surface.labels.iter().find(|(_, s, _)| s == label).unwrap();
            // Headless Surface uses 8 DIP per letter. The shell measures
            // the selected font before positioning the text and icon.
            assert!(b.w >= m.px(label.len() as i32 * 8));
            assert!(b.x + b.w <= r.x + r.w - m.px(4));
        }
        let mut panel = sample.panel();
        panel.snapshot = Some(&sample.pages);
        panel.selected = Some(page);
        let small = panel.scene(Geometry::new(m, m.px(340), m.px(800)).unwrap(), 0);
        let narrow = small.cells.iter().find(|c| c.text == "Duplicate").unwrap();
        assert_eq!(narrow.rect.w, m.px(118));
        let star = small.cells.iter().find(|c| c.text == "Add star").unwrap();
        assert_eq!((star.rect.y, star.rect.h), (narrow.rect.y, m.px(44)));
        assert_eq!((narrow.rect.x, star.rect.x, star.rect.w),
            (small.geometry.panel.x + m.px(8), small.geometry.panel.x + m.px(130), m.px(102)));
        assert!(matches!(star.action, Some(Act::Star { id, starred: true }) if id == page.id));
        assert!(narrow.rect.w >= m.px(9 * 8 + 16));
        assert!(
            matches!(narrow.action,Some(Act::Page(LibraryAction::Duplicate{id})) if id==page.id)
        );
        let mut shelf = Shelf::default();
        shelf.open = true;
        shelf.bin = true;
        for width in [480, 720, 1000] {
            let g = shelf.geometry(Geometry::new(m, m.px(width), m.px(530)).unwrap());
            let scene = sample.panel().workspace(
                g,
                &sample.lists(),
                &Widths::default(),
                None,
                false,
                &shelf,
            );
            inspect(&scene, &mut cache, true);
            let foot = scene
                .cells
                .iter()
                .find(|c| c.text == "Look in a backup")
                .unwrap();
            assert_eq!(foot.rect.y + foot.rect.h, g.client().h);
        }
    }
}

#[test]
fn backup_windows_keep_missing_names_amber_and_hit_boxes_separate() {
    use crate::demo_ui::backups::{Command, Panel};
    use crate::demo_ui::painter::WARNING;
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        let mut cache = Cache::default();
        for (w, h) in [(320, 180), (320, 232), (360, 232), (480, 530), (720, 880), (1100, 620)] {
            let compact = w < 480;
            let mut g = Geometry::new(m, m.px(w), m.px(h)).unwrap();
            if !compact {
                let mut shelf = Shelf::default();
                shelf.open = true;
                g = shelf.geometry(g);
            }
            let area = if compact {
                g.panel
            } else {
                Box2 {
                    x: 0,
                    w: g.canvas.x,
                    ..g.canvas
                }
            };
            let mut scene = Chrome {
                geometry: g,
                cells: vec![],
                targets: Default::default(),
                section_line: None,
                has_bitmap: true,
            };
            Panel::missing_rows().paint(&mut scene, area, compact);
            let p = inspect(&scene, &mut cache, true);
            let missing = p
                .labels
                .iter()
                .position(|(_, name, _)| name == "Not in your notes now")
                .unwrap();
            assert_eq!(p.styles[missing].1, WARNING);
            assert!(scene.cells.iter().any(|c| matches!(c.action, Some(Act::Backup(Command::Bring(_))))));
            for cmd in [Command::Back, Command::Row(10)] {
                assert!(scene
                    .cells
                    .iter()
                    .any(|c| c.action == Some(Act::Backup(cmd))));
            }
            assert!(scene
                .cells
                .iter()
                .any(|c| matches!(c.action, Some(Act::Backup(Command::Step(_))))));
        }
    }
}

#[test]
fn compact_scope_stable_progress_and_confirmed_rows_at_both_scales() {
    use crate::demo_ui::backups::{Command, Panel};
    use crate::demo_ui::painter::{SOFT, WARNING};
    use nightink::demo_bridge::LibraryResult;
    use nightink::library::LibraryReceipt;
    for dpi in [96, 192] {
        let m = Metrics::new(dpi);
        let mut cache = Cache::default();
        for (w, h) in [(320, 232), (480, 530), (1440, 880)] {
            let compact = w == 320;
            let mut g = Geometry::new(m, m.px(w), m.px(h)).unwrap();
            if !compact { g = Shelf { open: true, ..Default::default() }.geometry(g); }
            let area = if compact { g.panel } else { Box2 { x: 0, w: g.canvas.x, ..g.canvas } };
            let render = |p: &Panel| {
                let mut out = Chrome { geometry: g, cells: vec![], has_bitmap: true, targets: Default::default(), section_line: None };
                p.paint(&mut out, area, compact);
                out
            };
            for (mode, small, full) in [("all", "Bring back all 14", "Bring back all 14 pages"),
                ("subset", "Bring back 3", "Bring back 3 pages"), ("book", "Bring back notebook", "Bring back this notebook")] {
                let s = render(&Panel::for_probe(mode));
                let p = inspect(&s, &mut cache, true);
                let (r, text, _) = p.labels.iter().find(|(_, t, _)| t.starts_with("Bring back")).unwrap();
                assert_eq!(text, if compact { small } else { full });
                assert!(r.w >= m.px(8 * text.len() as i32));
                if mode == "subset" { assert!(s.cells.iter().any(|c| c.selected && c.action == Some(Act::Backup(Command::Row(10))))); }
            }
            let mut rect = None;
            for (mode, label) in [("unknown", "Bringing back…"), ("one", "Bringing back 1 page…"),
                ("sent", "Bringing back 14 pages…"), ("wait", "Bringing back 14 pages…")] {
                let s = render(&Panel::for_probe(mode));
                let p = inspect(&s, &mut cache, true);
                assert!(p.labels.iter().any(|(_, t, _)| t == label));
                let c = s.cells.iter().find(|c| c.text == "Cancel").unwrap();
                assert!(matches!(c.action, Some(Act::Backup(Command::Cancel(_)))));
                assert_eq!(*rect.get_or_insert(c.rect), c.rect);
            }
            if !compact {
                let mut b = browser::Browser::default();
                b.shelf.backups = Some(Panel::for_probe("done"));
                let result = LibraryResult::Action(Ok(LibraryReceipt { page: Some(1), created: Some(1), changed: true, affected: vec![1] }));
                b.finish_backup(&result, true);
                let s = render(b.shelf.backups.as_ref().unwrap());
                let p = inspect(&s, &mut cache, true);
                for (note, color) in [("Brought back", SOFT), ("Not in your notes now", WARNING)] {
                    let i = p.labels.iter().position(|(_, text, _)| text == note).unwrap();
                    assert_eq!(p.styles[i].1, color);
                }
                assert!(s.cells.iter().all(|c| !c.selected));
            }
        }
    }
}
