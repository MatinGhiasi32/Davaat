//! Review regressions using the same browser decisions and held-lift queue as the shell.
use super::*;
use crate::demo_ui::interaction::normal_view;

#[test]
fn review_1_ink_outlives_dots_move_escape_and_close() {
    for mode in ["open", "shelf", "dots", "move", "delete", "rename", "new", "bin", "closing", "export"] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, 1440);
        if matches!(mode, "shelf" | "new" | "bin") {
            d.choose(Act::Shelf);
        }
        if matches!(mode, "dots" | "move" | "delete" | "rename" | "closing") {
            d.tap(|c| matches!(c.action, Some(Act::OpenPageMenu(_))));
            match mode {
                "move" | "closing" => d.choose(Act::Move),
                "delete" => d.choose(Act::Delete),
                "rename" => d.choose(Act::Rename),
                _ => (),
            }
        }
        if mode == "export" {
            d.choose(Act::OpenExport);
        }
        if mode == "new" {
            d.choose(Act::NewBook);
        }
        if mode == "bin" {
            d.choose(Act::ShelfBin);
        }
        let scene = d.scene();
        let tag = frame(d.life).0;
        paint(d.life, tag, false);
        quick_lift(d.life, 1, 10., true);
        quick_lift(d.life, 4, 20., true);
        d.life.begin_dispatch(false, false);
        quick_packet(d.life, Kind::Down, 7, 30.);
        d.life.pump_after(After::default());
        let live = d.life.bound().unwrap();
        if mode == "closing" {
            d.life.begin_dispatch(true, false);
            d.life.pump_after(After::default());
            assert_eq!(d.life.close(), Close::AwaitingContact);
        }
        assert!(!d.browser.escape(d.life));
        assert_eq!(d.life.bound(), Some(live));
        d.life.begin_dispatch(false, false);
        quick_packet(d.life, Kind::Up, 9, 30.);
        d.life.pump_after(After::default());
        d.life.snapshot(|_, first, rest| assert!(first.is_some() && rest.len() == 2));
        if mode == "closing" {
            assert_eq!(d.life.close(), Close::RetainingEdits);
        }
        let generation = d.life.desired();
        assert!(!d.browser.escape(d.life), "{mode}");
        // Every live cell in the original menu, including Delete and Keep,
        // goes through the shared preflight before dispatch can change state.
        for cell in scene.cells.iter().filter(|c| c.action.is_some()) {
            assert!(d.tap(|c| c.rect == cell.rect && c.action == cell.action).is_none());
        }
        assert!(d.current_scene() == scene, "{mode}");
        assert_eq!(generation, d.life.desired());
        d.life.snapshot(|_, first, rest| assert!(first.is_some() && rest.len() == 2));
        await_result(|| {
            d.life.drive();
            d.life.accepted().next()
        });
        assert!(!d.browser.escape(d.life));
        for n in 1..=3 {
            quick_durable(d.life);
            let (tag, ink, _) = frame(d.life);
            assert_eq!(ink.len(), n, "{mode}");
            paint(d.life, tag, false);
        }
        assert_eq!(d.life.lost_strokes(), 0);
        if mode == "closing" {
            assert_eq!(d.life.close(), Close::Clean);
        }
        quit(life, owner);
        let (mut life, owner, _) = open(&t.path());
        assert_eq!(frame(&mut life).1.iter().map(|s| s.samples[0].x).collect::<Vec<_>>(), [10., 20., 30.]);
        quit(life, owner);
    }
}

#[test]
fn review_3_clearing_or_changing_a_real_lasso_repaints_the_paper() {
    for eraser in [true, false] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        genuine_lift(&mut life, 10);
        settle(&mut life);
        let (tag, ink, _) = frame(&mut life);
        paint(&mut life, tag, false);
        life.lasso.select();
        for (i, (x, y)) in [(2., 12.), (42., 12.), (42., 29.), (2., 29.), (2., 29.)].into_iter().enumerate() {
            life.pump_before(Before::default());
            let mut p = mouse(
                match i {
                    0 => Kind::Down,
                    4 => Kind::Up,
                    _ => Kind::Move,
                },
                20 + i as u32,
                x,
            );
            p.point.as_mut().unwrap().y = y;
            life.packet(p);
            life.pump_after(After::default());
            life.finish_lasso(1.);
        }
        // A settled lasso retires the old generation. As in sync_frame, obtain
        // the new exact snapshot before resolving selected IDs for its raster.
        let (tag, current, _) = frame(&mut life);
        assert_eq!(current, ink);
        paint(&mut life, tag, false);
        let outline = life.selection_box(1.).unwrap().0;
        let mut renderer = Renderer::default();
        let draw = |r: &mut Renderer| r.render(96, 96, life.viewport(), &ink.iter().collect::<Vec<_>>(), None).unwrap();
        draw(&mut renderer);
        let clean = renderer.front().unwrap().bytes().to_vec();
        renderer.raster_selected(96, 96, life.viewport(), &ink.iter().collect::<Vec<_>>(), &Default::default()).unwrap();
        renderer.publish_prepared();
        life.paint_selection(&mut renderer, query(&life), Some((outline, false)), 1.);
        // Look only beside ink, away from the dashed outline or handle.
        assert!(renderer.front().unwrap().bytes().chunks_exact(4).zip(clean.chunks_exact(4)).enumerate()
            .any(|(i, (p, q))| (16..25).contains(&(i / 96)) && (10..28).contains(&(i % 96)) && p[..3] != q[..3]));
        let mut d = Desk::new(&mut life, 1440);
        let selected = d.scene();
        assert!(selected.repairs(&selected, Some(outline), Some(outline)).is_some());
        let mut moved = outline;
        moved.x0 += 1.;
        assert!(selected.repairs(&selected, Some(outline), Some(moved)).is_none());
        if eraser {
            d.choose(Act::Eraser);
        } else {
            assert!(d.browser.escape(d.life));
        }
        assert!(d.life.selection_box(1.).is_none());
        assert!(selected.repairs(&d.scene(), Some(outline), None).is_none());
        renderer.render(96, 96, d.life.viewport(), &ink.iter().collect::<Vec<_>>(), None).unwrap();
        assert!(renderer.front().unwrap().bytes() == clean);
        quit(life, owner);
    }
}

#[test]
fn review_4_retry_reduces_the_raster_or_stops_and_keeps_shelf_origin() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 840);
    d.choose(Act::Shelf);
    let m = Metrics::new(96);
    let g = d.browser.geometry(m, 840, 850, false).unwrap();
    assert_eq!((g.canvas.x, g.panel.w), (280, 0));
    assert!(!d.browser.shrink_canvas(g));
    assert!(g == d.browser.geometry(m, 840, 850, false).unwrap());
    assert_eq!(normal_view(g, 2.).scroll_x_pt(), 140.);
    d.choose(Act::Shelf);
    d.browser.listed = Some(false);
    let wide = d.browser.geometry(m, 1440, 850, false).unwrap();
    assert!(d.browser.shrink_canvas(wide));
    let smaller = d.browser.geometry(m, 1440, 850, false).unwrap();
    assert!(smaller.canvas.w < wide.canvas.w);
    assert!(!d.browser.shrink_canvas(smaller));
    quit(life, owner);
}

#[test]
fn review_5_page_form_and_move_keep_visible_controls_across_narrowing() {
    for mode in ["rename", "delete", "move"] {
        let t = Temp::new();
        let mut e = Editor::open(&t.path(), 0).unwrap();
        let id = e.page_id().unwrap();
        e.apply_library_action(A::Rename { id, name: "Actual page".into() }, 1).unwrap();
        assert!(matches!(e.close(2), CloseOutcome::Closed(_)));
        let (mut life, owner, _) = open(&t.path());
        let mut d = Desk::new(&mut life, 1000);
        if mode != "move" {
            d.choose(Act::Shelf);
        }
        d.tap(|c| matches!(c.action, Some(Act::OpenPageMenu(_))));
        d.choose(match mode {
            "rename" => Act::Rename,
            "delete" => Act::Delete,
            _ => Act::Move,
        });
        for width in [1000, 999, 720, 540, 420, 720] {
            d.width = width;
            d.browser.fit_client(Metrics::new(96), width, 880, true, false);
            let scene = d.scene();
            let has = |a| scene.cells.iter().any(|c| c.action.as_ref() == Some(&a));
            assert!(!scene.geometry.strip && has(d.browser.dismissal().unwrap()), "{mode} {width}");
            assert!(!scene.cells.iter().any(|c| matches!(c.action, Some(Act::History(_)))));
            if mode == "move" {
                assert_eq!(scene.cells.iter().any(|c| matches!(c.action, Some(Act::Put(..)))), width >= 480);
            } else {
                assert!(scene.cells.iter().any(|c| c.text == "Actual page"), "{mode} {width}");
                assert!(has(Act::Confirm));
                assert_eq!(scene.cells.iter().filter(|c| c.action.is_some()).count(), 2);
            }
        }
        quit(life, owner);
    }
}

#[test]
fn review_6_truncated_rename_requires_a_replacement_before_done() {
    let t = Temp::new();
    let e = Editor::open(&t.path(), 0).unwrap();
    let id = e.page_id().unwrap();
    assert!(matches!(e.close(1), CloseOutcome::Closed(_)));
    let long = "نقاشی".repeat(150);
    Db::open_existing(&t.path())
        .unwrap()
        .run("UPDATE node SET name=? WHERE id=?", &[long.as_str().into(), id.into()])
        .unwrap();
    let (mut life, owner, _) = open(&t.path());
    let mut d = Desk::new(&mut life, 1440);
    d.tap(|c| matches!(c.action, Some(Act::OpenPageMenu(_))));
    assert!(d.browser.shelf.picked.as_ref().unwrap().name_truncated);
    d.choose(Act::Rename);
    let done = Act::Confirm;
    assert!(d.scene().cells.iter().any(|c| c.text == "Done" && c.action.is_none()));
    assert!(d.browser.route(done.clone(), false, None).is_none());
    d.browser.form.as_mut().unwrap().text = "New title".encode_utf16().collect();
    let action = d.tap(|c| c.action.as_ref() == Some(&done)).unwrap();
    d.commit(action);
    quit(life, owner);
    let e = Editor::open(&t.path(), 4).unwrap();
    assert_eq!(e.nodes().find(|r| r.id == id).unwrap().name, "New title");
    assert!(matches!(e.close(5), CloseOutcome::Closed(_)));
}

#[test]
fn new_destination_does_not_inherit_the_previous_placement_or_change_the_open_paper() {
    for w in [1440, 720] {
        let t = Temp::new();
        let ids = seed(&t.path());
        let mut e = Editor::open(&t.path(), 5).unwrap();
        for id in &ids[4..6] {
            e.apply_library_action(A::Rename { id: *id, name: "Studio".into() }, 6).unwrap();
        }
        assert!(matches!(e.close(7), CloseOutcome::Closed(_)));
        let (mut life, owner, opened) = open(&t.path());
        let mut d = Desk::new(&mut life, w);
        let id = opened.scope.page;
        if w == 720 {
            d.choose(Act::ToggleList);
        }
        d.tap(|c| matches!(c.action, Some(Act::OpenPageMenu(_))));
        d.choose(Act::Move);
        let mut stale = None;
        for (i, title) in [(1, "Clay"), (2, "Drawing"), (4, "Studio"), (5, "Studio")] {
            let dest = ids[i];
            if !d.scene().cells.iter().any(|c| c.action == Some(Act::Section(dest, None))) {
                d.choose(Act::Shelf);
            }
            d.choose(Act::Section(dest, None));
            let pending = d.current_scene();
            assert!(!pending.cells.iter().any(|c| matches!(c.action, Some(Act::Put(..)))));
            let put = Act::Put(Some(dest), Placement::End);
            assert!(d.browser.route(put.clone(), false, None).is_none());
            let accepted = d.scene();
            assert!(accepted.cells.iter().any(|c| c.rect.x >= accepted.geometry.panel.x
                && c.rect.y >= accepted.geometry.panel.y
                && c.text == title));
            if let Some(old) = stale {
                assert!(d.browser.route(old, false, None).is_none());
            }
            assert_eq!(
                d.tap(|c| c.action.as_ref() == Some(&put)),
                Some(A::Move { id, parent: Some(dest), placement: Placement::End })
            );
            assert_eq!(d.life.scope().unwrap().page, id as u64);
            stale = Some(put);
        }
        d.choose(d.browser.dismissal().unwrap());
        quit(life, owner);
    }
}
