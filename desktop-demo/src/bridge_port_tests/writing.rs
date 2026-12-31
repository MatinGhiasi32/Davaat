//! Synthetic pages through the desktop controller, exact frames, owner, SQLite and reopen.
use super::*;
use crate::demo_lifecycle::SelectionAction;
use crate::demo_ui::{browser::Browser, Act, Geometry, Metrics};
use crate::view_navigation::{Jump, Limits, Navigation};
use nightink::library::LibraryAction;
use nightink::model::{PageStyle, WritingStart};

fn start(life: &mut Life<BridgePort>) -> WritingStart {
    life.transport().library_version().unwrap().start
}

fn show(life: &mut Life<BridgePort>) -> (PaintTag, Vec<Stroke>) {
    settle(life);
    life.finish_lasso(1.);
    let (tag, ink, _) = frame(life);
    paint(life, tag, false);
    assert_eq!(life.transport().paper().start, start(life));
    (tag, ink)
}

fn gesture(life: &mut Life<BridgePort>, t: u32, points: &[(f64, f64)]) {
    for (i, &(x, y)) in points.iter().chain(points.last()).enumerate() {
        let kind = if i == 0 { Kind::Down } else if i == points.len() { Kind::Up } else { Kind::Move };
        let mut p = mouse(kind, t + i as u32, x);
        p.point.as_mut().unwrap().y = y;
        life.pump_before(Before::default());
        life.packet(p);
        life.pump_after(After::default());
        life.finish_lasso(1.);
        life.finish_eraser();
    }
}

fn switch(life: &mut Life<BridgePort>, nav: &mut Navigation, action: LibraryAction) {
    let tag = show(life).0;
    let revision = life.transport().library_version().unwrap().revision;
    life.transport().try_library_action(revision, tag.generation, action).unwrap();
    assert!(matches!(owner_list_reply(life).result, bridge::LibraryResult::Action(Ok(_))));
    let next = life.transport().scope().unwrap();
    let previous = (life.scope(), life.viewport());
    assert!(life.change_scope(next, Viewport::new(1., 0.).unwrap()));
    let start = start(life);
    nav.switched(previous.0, previous.1, 1., next, start);
    let limits = Limits::new(96, 96, 1.);
    assert!(life.set_viewport(nav.reflow(limits, life.viewport(), 1., start)));
    assert_eq!(nav.applied(limits, start), None);
}

fn picture() -> nightink::image_asset::Picture {
    // 8×4 is still at least one physical pixel high at 25% / 96 DPI.
    // These are normal sheet-placement tests; paste_view covers smaller projections.
    let mut dib = vec![0u8; 40];
    dib[0] = 40; dib[4] = 8; dib[8] = 4; dib[12] = 1; dib[14] = 32;
    for _ in 0..16 { dib.extend([1, 2, 3, 0, 7, 8, 9, 0]); }
    nightink::image_asset::parse_dib(&dib).unwrap()
}

fn stored(path: &Path) -> Vec<String> {
    let db = Db::open_existing(path).unwrap();
    let mut q = db.prepare("SELECT printf('%d:%d:%d:%d:%!.26g:%!.26g:%!.26g:%!.26g:%d:%d:%s:%s',
        i.id, i.page, i.kind, i.z, x0, y0, x1, y1, tall, asset, hex(i.data), hex(a.data))
        FROM item i LEFT JOIN asset a ON i.asset=a.id ORDER BY i.id").unwrap();
    let mut content = Vec::new();
    while q.next().unwrap() { content.push(q.text(0)); }
    content
}

#[test]
fn switch_picture_only_then_ink_switch_back_undo_redo_reopen_and_inherit() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut nav = Navigation::default();
    let (left, right) = (WritingStart::LEFT, WritingStart::RIGHT);
    let limits = Limits::new(96, 96, 1.);
    let change = History::SwitchStart(72);
    assert!(!life.history(change)); // no presented frame
    show(&mut life);
    assert!(life.paste(picture()));
    show(&mut life);
    let only = stored(&t.path());
    assert_eq!(only.len(), 1);
    assert!(life.history(change));
    show(&mut life);
    let custom = start(&mut life);
    assert!(custom.right());
    assert_eq!(custom.edge(), 96.);
    assert_eq!(stored(&t.path()), only);
    assert!(life.history(History::Undo));
    show(&mut life);
    assert_eq!(start(&mut life), left);
    genuine_lift(&mut life, 10);
    let ink = show(&mut life).1;
    let original = stored(&t.path());
    assert_eq!(original.len(), 2);
    for (action, expected) in [(change, custom), (change, left), (History::Undo, custom),
        (History::Undo, left), (History::Redo, custom), (History::Redo, left), (History::Undo, custom)] {
        assert!(life.history(action));
        assert_eq!(show(&mut life).1, ink);
        assert_eq!(start(&mut life), expected);
        let v = nav.reflow(limits, life.viewport(), 1., expected);
        assert_eq!(v, life.viewport());
        let msg = nav.applied(limits, expected).unwrap();
        assert_eq!(msg, if expected.right() { "Writing starts at the right" } else { "Writing starts at the left" });
        assert_eq!(stored(&t.path()), original);
    }
    let old_id = life.scope().unwrap().page;
    switch(&mut life, &mut nav, LibraryAction::NewPage);
    assert_eq!(start(&mut life), right);
    assert_eq!(life.viewport().scroll_x_pt(), 2976.);
    assert!(show(&mut life).1.is_empty());
    let new_id = life.scope().unwrap().page;
    let here = limits.bound(2., 2345., 500.);
    assert!(life.set_viewport(here));
    switch(&mut life, &mut nav, LibraryAction::SelectPage { id: old_id as i64 });
    assert_eq!(start(&mut life), custom);
    assert_eq!(show(&mut life).1, ink);
    switch(&mut life, &mut nav, LibraryAction::SelectPage { id: new_id as i64 });
    assert_eq!(life.viewport(), here);
    let scope = life.scope().unwrap();
    life.transport().remember_on_close(scope, nav.place(here, 1., right));
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    let mut nav = Navigation::default();
    let version = life.transport().library_version().unwrap();
    assert_eq!(version.start, right);
    nav.open(version.start, version.resume);
    let larger = Limits::new(256, 192, 2.);
    let restored = nav.reflow(larger, life.viewport(), 2., right);
    assert_eq!(restored, larger.bound(4., 2329., 500.));
    assert_eq!(larger.page_jump(restored, Jump::Top, None, right), larger.bound(4., 3008., 0.));
    switch(&mut life, &mut nav, LibraryAction::SelectPage { id: old_id as i64 });
    assert_eq!(start(&mut life), custom);
    assert_eq!(show(&mut life).1, ink);
    assert_eq!(life.transport().images(false)[0].picture.as_ref(), &picture());
    assert_eq!(stored(&t.path()), original);
    quit(life, owner);
}

fn normalize(mut stroke: Stroke, x: f32) -> Stroke {
    for s in &mut stroke.samples { s.x -= x; }
    stroke
}

const LOOP: &[(f64, f64)] = &[(2., 12.), (42., 12.), (42., 29.), (2., 29.)];

fn same_edits(right: bool, at_far_end: bool) -> Vec<Vec<Stroke>> {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    show(&mut life);
    if right {
        assert!(life.history(History::SwitchStart(72)));
        settle(&mut life);
        assert_eq!(start(&mut life), WritingStart::RIGHT);
        show(&mut life);
    }
    if at_far_end {
        let limits = Limits::new(96, 96, 1.);
        assert!(life.set_viewport(limits.bound(1., 2976., 0.)));
        show(&mut life);
    }
    let x = life.viewport().scroll_x_pt();
    let mut stages = Vec::new();
    let mut record = |life: &mut Life<BridgePort>, n: usize| {
        let ink = show(life).1;
        assert_eq!(ink.len(), n);
        stages.push(ink.into_iter().map(|s| normalize(s, x as f32)).collect::<Vec<_>>());
    };
    genuine_lift(&mut life, 1);
    record(&mut life, 1);
    life.select_lasso();
    gesture(&mut life, 10, LOOP);
    record(&mut life, 1);
    assert_eq!(life.selection.as_ref().unwrap().ids.len(), 1);
    Act::CopyInk.edit_ink(&mut life, || 11);
    assert_eq!(show(&mut life).1.len(), 1);
    life.paste_selection();
    record(&mut life, 2);
    assert!(life.paste_internal(11));
    gesture(&mut life, 20, &[(48., 48.), (58., 68.)]);
    record(&mut life, 2);
    assert!(life.selection.is_none());
    gesture(&mut life, 30, LOOP);
    show(&mut life);
    let (r, _) = life.selection_box(1.).unwrap();
    let (a, b) = (f64::from(r.x1) - x, f64::from(r.y1));
    gesture(&mut life, 40, &[(a, b), (a + 10., b + 3.)]);
    record(&mut life, 2);
    gesture(&mut life, 50, LOOP);
    show(&mut life);
    life.selection_action(SelectionAction::Recolor([17, 91, 225]));
    record(&mut life, 2);
    assert!(!life.lasso.selected);
    assert!(life.paste_or_read_picture(11, || panic!("app copy")).is_none());
    record(&mut life, 3);
    life.selection_action(SelectionAction::Cut(12));
    record(&mut life, 3);
    assert!(life.paste_internal(12));
    assert!(life.paste_or_read_picture(12, || panic!("app cut")).is_none());
    record(&mut life, 3);
    Act::Eraser.select_tool(&mut life);
    life.eraser.whole = true;
    gesture(&mut life, 60, &[(18., 14.), (18., 27.)]);
    record(&mut life, 2);
    assert!(life.history(History::Undo));
    record(&mut life, 3);
    assert!(life.history(History::Redo));
    record(&mut life, 2);
    assert_eq!(stages[2][0], stages[0][0]);
    assert_eq!(stages[3][1].samples[0].y, stages[2][1].samples[0].y + 20.);
    assert!(stages[4][0].width_pt > stages[3][0].width_pt);
    assert_eq!(stages[5][0].color, [17, 91, 225]);
    assert_eq!(stages[8], stages[10]);
    assert_eq!(stages[9], stages[11]);
    quit(life, owner);
    stages
}

#[test]
fn selections_and_edits_have_the_same_shapes_on_both_sides() {
    // At either location changing dir alone gives bit-for-bit identical results.
    let (l, r) = (same_edits(false, false), same_edits(true, true));
    assert_eq!(l, same_edits(true, false));
    assert_eq!(r, same_edits(false, true));
    // Across 2976 pt the existing f32 bounds used by the resize handle round differently.
    // Compare every quantized sample exactly, allowing only sub-grid width roundoff.
    for (i, (a, b)) in l.iter().zip(&r).enumerate() {
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(b) {
            assert_eq!(a.samples, b.samples, "same samples and pressure after stage {i}");
            assert_eq!((a.color, a.highlighter), (b.color, b.highlighter));
            assert!((a.width_pt - b.width_pt).abs() < 0.00001);
        }
    }
}

#[test]
fn cut_left_paste_right_and_back_keeps_shape_and_centres_on_visible_paper() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut nav = Navigation::default();
    let left = life.scope().unwrap().page;
    switch(&mut life, &mut nav, LibraryAction::NewPage);
    let right = life.scope().unwrap().page;
    show(&mut life);
    assert!(life.history(History::SwitchStart(72)));
    settle(&mut life);
    let limits = Limits::new(96, 96, 1.);
    let rtl = start(&mut life);
    assert!(life.set_viewport(nav.reflow(limits, life.viewport(), 1., rtl)));
    nav.applied(limits, rtl);
    switch(&mut life, &mut nav, LibraryAction::SelectPage { id: left as i64 });
    show(&mut life);
    genuine_lift(&mut life, 1);
    let old = show(&mut life).1.remove(0);
    life.select_lasso();
    gesture(&mut life, 10, LOOP);
    show(&mut life);
    for (seq, page, x) in [(71, right, 2976.), (72, left, 0.)] {
        life.selection_action(SelectionAction::Cut(seq));
        assert_eq!(show(&mut life).1.len(), 1); // staged Cut
        switch(&mut life, &mut nav, LibraryAction::SelectPage { id: page as i64 });
        assert_eq!(life.viewport().scroll_x_pt(), x);
        assert!(show(&mut life).1.is_empty());
        assert!(life.paste_or_read_picture(seq, || panic!("staged cut")).is_none());
        let ink = show(&mut life).1;
        assert_eq!(ink.len(), 1);
        let b = life.selection.as_ref().unwrap().bounds;
        assert!(((b.x0 + b.x1) * 0.5 - x as f32 - 48.).abs() <= 0.01);
        assert!(((b.y0 + b.y1) * 0.5 - 48.).abs() <= 0.01);
        let mut shifted = old.clone();
        let dx = ink[0].samples[0].x - old.samples[0].x;
        let dy = ink[0].samples[0].y - old.samples[0].y;
        for p in &mut shifted.samples { p.x += dx; p.y += dy; }
        assert_eq!(ink, [shifted]);
        assert_eq!(stored(&t.path()).len(), 1);
    }
    quit(life, owner);
}

#[test]
fn menu_hit_uses_the_painted_width_and_dpi_not_zoom_and_shows_the_new_side() {
    use crate::demo_lifecycle::{PaintHit, Surface};
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut browser = Browser::default();
    browser.follow(life.transport().library_version().unwrap().clone(), true);
    let m = Metrics::new(144);
    let g = Geometry::with_list(m, m.px(1440), m.px(880), false, true).unwrap();
    assert!(life.set_viewport(Viewport::with_offset(m.page_scale() * 0.25, 0., 120.).unwrap()));
    let get_frame = |life: &mut Life<BridgePort>| {
        let tag = frame_for(life, g.canvas.w as u32, g.canvas.h as u32).0;
        paint(life, tag, false);
        tag
    };
    get_frame(&mut life);
    genuine_lift(&mut life, 10);
    settle(&mut life);
    let palette = life.transport().library_version().unwrap().palette.clone();
    let scene = |b: &Browser, life: &mut Life<BridgePort>| {
        let paper = life.transport().paper();
        b.scene(g, Default::default(), Some(&palette), paper, life.eraser, life.lasso, None, 0, None)
    };
    while browser.lists.send_next(|rev, query| life.transport().try_library_query(rev, query)).unwrap() {
        browser.lists.receive(owner_list_reply(&mut life)).unwrap();
    }
    for action in [Act::Shelf, Act::Utilities] {
        let geometry = browser.geometry(m, g.client().w, g.client().h, false).unwrap();
        let paper = life.transport().paper();
        let menu = browser.scene(geometry, Default::default(), Some(&palette), paper, life.eraser, life.lasso, None, 0, None);
        assert!(menu.cells.iter().any(|c| c.action.as_ref() == Some(&action)));
        assert!(browser.route_at(geometry, action, false, None).is_none());
    }
    assert_eq!(browser.geometry(m, g.client().w, g.client().h, false), Some(g));
    let tag = get_frame(&mut life);
    browser.panel_page = 0;
    let tools = scene(&browser, &mut life);
    assert!(!tools.cells.iter().any(|c| c.rect.y >= g.canvas.y && c.action == Some(Act::Paper)));
    assert!(browser.route_at(g, Act::Toolbar(crate::demo_ui::Tab::Page), false, None).is_none());
    assert!(scene(&browser, &mut life).cells.iter().any(|c| c.rect.y == 0 && c.action == Some(Act::Paper)));
    assert!(browser.route_at(g, Act::Paper, false, None).is_none());
    assert!(scene(&browser, &mut life).cells.iter().any(|c| c.text == "11.7 mm" && !c.disabled(false)));
    assert!(browser.route_at(g, Act::PageSetup, false, None).is_none());
    let chooser = scene(&browser, &mut life);
    let c = chooser.cells.iter().find(|c| c.text == "Right to left").unwrap();
    assert!(chooser.cells.iter().any(|c| c.text == "Left to right" && c.selected));
    let (x, y) = (f64::from(c.rect.x + c.rect.w / 2), f64::from(c.rect.y + c.rect.h / 2));
    let index = chooser.hit(x, y).unwrap();
    assert!(chooser.cells[index].action == Some(Act::History(History::SetSetup(nightink::demo_bridge::PageSetup::Right, 144))));
    let hit = PaintHit { ok: None, restore: None, export: false, tag, index, lost: 0 };
    for (tick, kind) in [(21, Kind::Down), (22, Kind::Up)] {
        life.pump_before(Before::default());
        let mut p = mouse(kind, tick, x);
        p.point.as_mut().unwrap().y = y;
        life.packet_on(p, Surface::Controls(Some(hit)));
        if kind == Kind::Down { life.pump_after(After::default()); }
    }
    let i = life.finish_control(Some(tag)).unwrap().index;
    let Some(Act::History(action)) = scene(&browser, &mut life).cells[i].action else { panic!() };
    assert!(life.history(action));
    life.pump_after(After::default());
    settle(&mut life);
    get_frame(&mut life);
    let start = start(&mut life);
    assert_eq!(start, PageStyle::decode("dir=rtl;edge=900").look().start);
    let mut nav = Navigation::default();
    let limits = Limits::new(g.canvas.w, g.canvas.h, m.page_scale());
    assert_eq!(nav.reflow(limits, life.viewport(), life.viewport().scale(), start), life.viewport());
    let message = nav.applied(limits, start).unwrap();
    browser.status = crate::demo_ui::Status::Info(message);
    let updated = scene(&browser, &mut life);
    let selected = updated.cells.iter().find(|c| c.text == "Right to left").unwrap();
    assert!(selected.rect.contains(x, y) && selected.selected && updated.hit(x, y).is_none());
    assert!(updated.cells.iter().any(|c| c.text == "Writing starts at the right"));
    quit(life, owner);
}

#[test]
fn external_picture_fits_the_visible_sheet_or_visible_page_and_exports_after_reopen() {
    use nightink::export_layout::ExportMode;
    use nightink::export_pdf::encode_pdf;
    // The view is measured in physical pixels at 96 DPI. No OS clipboard is involved.
    let normal = Metrics::new(96).page_scale();
    let edge = 3072.0_f32;
    let sheet = edge - 595.28_f32;
    for (right, width, zoom, pan, expected_x) in [
        (true, 1200, 1., None, (sheet + edge) / 2.), // fresh, the sheet occupies part of the window
        (true, 720, 1., None, 2802.),                // narrow
        (true, 1200, 4., None, 2959.5),              // 225 pt visible
        (true, 1440, 0.25, None, (sheet + edge) / 2.),
        (true, 480, 1., Some(2200.), (sheet + 2560.) / 2.), // partial overlap
        (true, 480, 1., Some(120.), 300.),           // no overlap, use the visible area
        (false, 480, 1., Some(2712.), 2892.),        // previously refused on an ordinary left page
    ] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        if right {
            show(&mut life);
            assert!(life.history(History::SwitchStart(96)));
            settle(&mut life);
        }
        let side = start(&mut life);
        assert_eq!(side.right(), right);
        let limits = Limits::new(width, 256, normal);
        let origin = limits.page_jump(limits.bound(normal * zoom, 0., 0.), Jump::Top, None, side);
        let v = pan.map_or(origin, |x| limits.bound(normal * zoom, x, 20.));
        let present = |life: &mut Life<BridgePort>| {
            settle(life);
            let tag = frame_for(life, width as u32, 256).0;
            paint(life, tag, false);
            tag
        };
        assert!(life.set_viewport(v));
        present(&mut life);
        assert!(life.paste(picture()));
        present(&mut life);
        let images = life.transport().images(false);
        assert_eq!(images.len(), 1, "right={right}, width={width}, zoom={zoom}, pan={pan:?}");
        let rect = images[0].rect;
        assert_eq!(rect.center().0, expected_x);
        assert_eq!(rect.center().1, (v.scroll_y_pt() + 128. / v.scale()) as f32);
        assert_eq!((rect.w(), rect.h()), (6., 3.));
        assert!(life.history(History::Undo));
        present(&mut life);
        assert!(life.transport().images(false).is_empty());
        assert_eq!(start(&mut life), side);
        assert!(life.history(History::Redo));
        present(&mut life);
        assert_eq!(life.transport().images(false)[0].rect, rect);
        quit(life, owner);
        let (mut life, owner, _) = open(&t.path());
        assert_eq!(start(&mut life), side);
        assert!(life.set_viewport(v));
        let tag = present(&mut life);
        let again = &life.transport().images(false)[0];
        assert_eq!(again.rect, rect);
        assert_eq!(again.picture.as_ref(), &picture());
        let page = await_result(|| life.transport().pdf_page(tag.generation).ok()).1;
        for mode in [ExportMode::A4, ExportMode::Continuous] {
            let plan = page.replan(mode).unwrap();
            let s = plan.sheets().next().unwrap();
            assert!(s.source_left_pt <= rect.x0 as f64 && s.source_right_pt >= rect.x1 as f64);
            if right && pan.is_none() {
                assert_eq!(s.source_right_pt, 3072.);
                assert_eq!(s.scale, 1.);
            }
            let pdf = encode_pdf(&plan).unwrap();
            assert!(String::from_utf8_lossy(&pdf).contains("/I0 Do"));
            assert!(pdf.windows(6).any(|p| p == [3, 2, 1, 9, 8, 7]));
        }
        quit(life, owner);
    }
}

#[test]
fn return_keeps_the_saved_edge_across_a_writing_side_switch_undo_and_redo() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let mut nav = Navigation::default();
    let mut browser = Browser::default();
    let limits = Limits::new(96, 96, 1.);
    // Away from either edge, clamping cannot hide a full-width error.
    let here = limits.bound(2., 810., 4250.);
    assert!(life.set_viewport(here));
    nav.applied(limits, start(&mut life));
    for (action, right) in [(History::SwitchStart(72), true), (History::Undo, false), (History::Redo, true)] {
        let top = limits.for_start(nav.start).page_jump(here, Jump::Top, None, nav.start);
        nav.set_jump(top, here, limits.normal);
        assert!(life.set_viewport(top));
        browser.previous_view = nav.settled(top);
        show(&mut life);
        assert!(life.history(action));
        settle(&mut life);
        let side = start(&mut life);
        assert_eq!(side.right(), right);
        let moved = nav.reflow(limits, top, top.scale(), side);
        assert!(life.set_viewport(moved));
        assert!(nav.applied(limits, side).is_some());
        let restored = limits.for_start(side).return_view(browser.previous_view.unwrap());
        assert_eq!(restored, here);
        assert!(life.set_viewport(restored));
    }
    quit(life, owner);
}

#[test]
fn switches_see_offscreen_ink_at_both_paper_ends_and_keep_the_same_height() {
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::ink::Sample;
    let t = Temp::new();
    let mut editor = Editor::open(&t.path(), 0).unwrap();
    for (i, x) in [(1, 0.), (2, 3072.)] {
        let token = editor.reserve_contact(i, 0).unwrap();
        let stroke = Stroke { color: [15, 45, 75], highlighter: false, width_pt: 2.,
            samples: vec![Sample { x, y: 440., p: 0.5 }] };
        editor.accept_stroke(token, stroke, 0).unwrap();
        assert_eq!(editor.flush(0).waiting_ops, 0);
    }
    assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
    let original = stored(&t.path());
    let (mut life, owner, _) = open(&t.path());
    let mut nav = Navigation::default();
    let limits = Limits::new(96, 96, 1.);
    assert!(life.set_viewport(limits.bound(2., 0., 410.)));
    let change = History::SwitchStart(72);
    assert_eq!(show(&mut life).1[0].samples[0].x, 0.);
    for (action, right) in [(change, true), (History::Undo, false), (History::Redo, true), (change, false)] {
        assert!(life.history(action));
        settle(&mut life);
        let side = start(&mut life);
        assert_eq!(side, if right { WritingStart::RIGHT } else { WritingStart::LEFT });
        let v = nav.reflow(limits, life.viewport(), 2., side);
        assert_eq!(v, limits.bound(2., if right { 3024. } else { 0. }, 410.));
        assert!(life.set_viewport(v));
        assert!(nav.applied(limits, side).is_some());
        let ink = show(&mut life).1;
        assert_eq!(ink.len(), 1);
        assert_eq!(ink[0].samples[0].x, side.edge() as f32);
        assert_eq!(stored(&t.path()), original);
    }
    quit(life, owner);
}

#[test]
fn picture_on_a_custom_sheet_is_fixed_during_direction_changes() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    show(&mut life);
    genuine_lift(&mut life, 10);
    settle(&mut life);
    let wide = |life: &mut Life<BridgePort>| {
        settle(life);
        let tag = frame_for(life, 900, 200).0;
        paint(life, tag, false);
    };
    assert!(life.set_viewport(Viewport::new(1., 0.).unwrap()));
    wide(&mut life);
    assert!(life.history(History::SwitchStart(72)));
    wide(&mut life);
    assert_eq!(start(&mut life).edge(), 900.);
    assert!(life.paste(picture()));
    wide(&mut life);
    let rect = life.transport().images(false)[0].rect;
    assert_eq!(rect.center(), (900. - 595.28 / 2., 100.));
    let saved = stored(&t.path());
    assert!(life.history(History::SwitchStart(72)));
    wide(&mut life);
    assert_eq!(start(&mut life), WritingStart::LEFT);
    assert_eq!(life.transport().images(false)[0].rect, rect);
    assert_eq!(stored(&t.path()), saved);
    quit(life, owner);
}

#[test]
fn paper_column_keeps_writing_and_one_undo_per_choice() {
    use nightink::model::Lines;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let version = life.transport().library_version().unwrap().clone();
    let mut b = Browser::default();
    b.follow(version.clone(), true);
    b.route(Act::Paper, false, None);
    let g = b.geometry(Metrics::new(96), 520, 510, false).unwrap();
    let draw = |life: &mut Life<BridgePort>| {
        let (tag, ink, _) = frame_for(life, g.canvas.w as u32, g.canvas.h as u32);
        paint(life, tag, false);
        ink
    };
    let scene = |life: &mut Life<BridgePort>, b: &Browser| {
        let look = life.transport().paper();
        b.scene(g, Default::default(), Some(&version.palette), look, life.eraser, life.lasso, None, 0, None)
    };
    let menu = scene(&mut life, &b);
    if let Some(lines) = menu.cells.iter().find(|c| c.text == "Lines").and_then(|c| c.action.clone()) {
        b.route_at(g, lines, false, None);
    }
    draw(&mut life);
    genuine_lift(&mut life, 10);
    settle(&mut life);
    let ink = draw(&mut life);
    assert_eq!(ink.len(), 1);
    for (i, (label, lines, spacing)) in [
        ("Dots", Lines::Dotted, 33.12), ("+", Lines::Dotted, 13. * 72. / 25.4),
        ("+", Lines::Dotted, 42.),
        ("Columns", Lines::Columns, 42.), ("Undo", Lines::Dotted, 42.),
        ("Undo", Lines::Dotted, 13. * 72. / 25.4), ("Undo", Lines::Dotted, 33.12), ("Undo", Lines::Ruled, 33.12),
    ].into_iter().enumerate() {
        let menu = scene(&mut life, &b);
        let cell = menu.cells.iter().find(|c| c.text == label).unwrap();
        let r = cell.rect;
        let index = menu.hit((r.x + r.w / 2).into(), (r.y + r.h / 2).into()).unwrap();
        let Some(Act::History(command)) = menu.command(index) else { panic!("{label}") };
        assert!(life.history(command));
        life.drive();
        settle_at(&mut life, 3000 + 1000 * i as i64);
        assert_eq!(draw(&mut life), ink);
        let paper = life.transport().paper();
        assert_eq!((paper.lines, paper.spacing), (lines, spacing));
        assert_eq!(life.transport().library_version().unwrap().revision, version.revision);
        assert!(b.dismissal() == Some(Act::ClosePaper));
        if label == "+" {
            let mm = if spacing == 42. { "14.8 mm" } else { "13 mm" };
            assert!(scene(&mut life, &b).cells.iter().any(|c| c.text == mm));
        } else if label != "Undo" { assert!(scene(&mut life, &b).cells.iter().any(|c| c.text == label && c.selected)); }
    }
    assert!(b.escape(&mut life));
    assert!(b.dismissal().is_none());
    b.route(Act::Paper, false, None);
    b.take_tool(&mut life, Act::Lasso);
    assert!(b.dismissal().is_none());
    b.route(Act::Paper, false, None);
    b.route(Act::OpenExport, false, None);
    assert!(b.dismissal() == Some(Act::CloseExport));
    quit(life, owner);
}

#[test]
fn paper_background_axes_and_default_use_real_history_and_preserve_every_ink_byte() {
    use nightink::model::Lines::*;
    use nightink::page::PaperChoice;
    use History::*;
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let first = frame(&mut life).0;
    paint(&mut life, first, false);
    genuine_lift(&mut life, 10);
    settle(&mut life);
    let (mut tag, ink, _) = frame(&mut life);
    let initial = life.transport().paper();
    let changed = [24, 112, 98];
    let same_ink = ink[0].color;
    let set = |lines| SetPaper(PaperChoice { lines, spacing: None });
    for (i, (cmd, color, lines, spacing, used)) in [
        (Background(same_ink), same_ink, Ruled, 33.12, false),
        (Undo, initial.paper, Ruled, 33.12, false),
        (Background(changed), changed, Ruled, 33.12, false),
        (set(Blank), changed, Blank, 33.12, false),
        (set(Vertical), changed, Vertical, 33.12, false),
        (set(Grid), changed, Grid, 33.12, false),
        (Undo, changed, Vertical, 33.12, false),
        (Redo, changed, Grid, 33.12, false),
        (set(Horizontal), changed, Horizontal, 33.12, false),
        (Distance(148), changed, Horizontal, 42., false),
        (Undo, changed, Horizontal, 33.12, false),
        (Redo, changed, Horizontal, 42., false),
        (UseForNewPages, changed, Horizontal, 42., true),
        (Undo, changed, Horizontal, 42., false),
        (Redo, changed, Horizontal, 42., true),
    ].into_iter().enumerate() {
        paint(&mut life, tag, false);
        assert!(life.history(cmd));
        life.drive();
        settle_at(&mut life, 3000 + 1000 * i as i64);
        let (fresh, strokes, _) = frame(&mut life);
        tag = fresh;
        assert_eq!(ink, strokes);
        let look = life.transport().paper();
        assert_eq!((look.paper, look.lines, look.spacing), (color, lines, spacing));
        let view = query(&life);
        let hints = life.transport().visible_frame(view).unwrap().paper_hints;
        assert_eq!(hints.used_for_new_pages, used);
        if i == 0 { assert!(hints.faint_ink); }
    }
    quit(life, owner);
    let (mut life, owner, _) = open(&t.path());
    assert_eq!(frame(&mut life).1, ink);
    let look = life.transport().paper();
    assert_eq!((look.paper, look.lines, look.spacing), (changed, Horizontal, 42.));
    let view = query(&life);
    assert!(life.transport().visible_frame(view).unwrap().paper_hints.used_for_new_pages);
    quit(life, owner);
}
