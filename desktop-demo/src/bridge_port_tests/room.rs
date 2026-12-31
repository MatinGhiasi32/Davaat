//! Synthetic contacts through the ordinary paint, offer and history gates.
use super::*;
use crate::demo_lifecycle::{PenMessage, PenRead};
use crate::demo_ui::{browser::Browser, Act, Status};

fn display(life: &mut Life<BridgePort>) -> Vec<Stroke> {
    settle(life);
    life.finish_lasso(1.);
    let (tag, ink, _) = frame(life);
    paint(life, tag, false);
    ink
}
fn select(life: &mut Life<BridgePort>) {
    Act::InsertSpace.select_tool(life);
    assert!(life.lasso.in_room());
}
fn send(life: &mut Life<BridgePort>, kind: Kind, tick: u32, y: f64, lost: bool) {
    life.pump_before(Before::default());
    let mut p = mouse(kind, tick, 20.);
    p.point.as_mut().unwrap().y = y;
    life.packet(p);
    life.pump_after(After { lost, ..After::default() });
    life.finish_lasso(1.);
}

#[test]
fn room_changes_only_at_lift_stays_selected_and_replays_in_one_step() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    display(&mut life);
    genuine_lift(&mut life, 10);
    let before = display(&mut life);
    let cuts = |life: &mut Life<BridgePort>| {
        let q = query(life);
        let guides = await_result(|| life.transport().page_guides(q).cloned());
        let (_, document) = life.transport().pdf_document(q.generation).unwrap();
        let export = nightink::export_layout::plan(&document, nightink::export_layout::ExportMode::A4).unwrap();
        assert_eq!(guides.sheets(), export.sheets().cloned().collect::<Vec<_>>());
        guides
    };
    let original_cuts = cuts(&mut life);
    let viewport = life.viewport();
    let mut browser = Browser::default();
    browser.take_tool(&mut life, Act::InsertSpace);
    assert_eq!(browser.status.text(), "Drag down to add space, up to remove it");
    browser.status = Status::default();
    browser.take_tool(&mut life, Act::InsertSpace);
    assert!(browser.status.text().is_empty());
    let cut = life.edit_cut();
    let paper = life.transport().paper();
    for (kind, tick, y, n) in [(Kind::Down, 20, 10., 0), (Kind::Move, 21, 44., 1)] {
        send(&mut life, kind, tick, y, false);
        assert_eq!(life.room_preview(query(&life), paper, 1.).unwrap().band.lines(), Some(n));
        if n == 1 { assert!(!browser.page_cuts && life.room_preview(query(&life), paper, 1.).unwrap().live); }
        assert!(life.selection_box(1.).is_none());
        assert_eq!(life.edit_cut(), cut);
        assert!(!life.transport().owner_needs_settlement());
    }
    send(&mut life, Kind::Up, 22, 44., false);
    assert_eq!(life.edit_cut(), cut + 1);
    assert!(life.room_preview(query(&life), paper, 1.).is_none());
    let after = display(&mut life);
    assert!(life.take_room_reply());
    assert!(life.lasso.in_room() && !life.eraser.selected && life.selection.is_none());
    assert_eq!(life.viewport(), viewport);
    let mut expected = before.clone();
    for sample in &mut expected[0].samples {
        sample.y += paper.rule_spacing_pt();
        nightink::model::quantize(sample);
    }
    assert_eq!(after, expected);
    assert!(!cuts(&mut life).same_plan(&original_cuts));
    assert!(life.transport().ink_basis().is_some());
    assert!(life.history(History::Undo));
    assert_eq!(display(&mut life), before);
    assert!(life.history(History::Redo));
    assert_eq!(display(&mut life), after);
    assert!(life.lasso.in_room());
    send(&mut life, Kind::Down, 30, 40., false);
    send(&mut life, Kind::Move, 31, 6., false);
    assert_eq!(life.room_preview(query(&life), paper, 1.).unwrap().band.lines(), Some(-1));
    send(&mut life, Kind::Up, 32, 6., false);
    assert_eq!(display(&mut life), before);
    assert!(life.lasso.in_room());
    life.cancel_without_ack();
    genuine_lift(&mut life, 40);
    let final_ink = display(&mut life);
    assert_eq!(final_ink.len(), 2);
    quit(life, owner);
    let (mut reopened, owner, _) = open(&t.path());
    assert_eq!(display(&mut reopened), final_ink);
    reopened.select_lasso();
    assert!(!reopened.lasso.room && !reopened.lasso.rectangle);
    quit(reopened, owner);
}

#[test]
fn room_escape_lost_contact_and_tiny_pulls_never_submit() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    display(&mut life);
    genuine_lift(&mut life, 10);
    let before = display(&mut life);
    select(&mut life);
    let cut = life.edit_cut();
    for tick in [20, 30, 40, 50] {
        let y = if tick == 50 { 14. } else { 48. };
        send(&mut life, Kind::Down, tick, 10., false);
        send(&mut life, Kind::Move, tick + 1, y, tick == 30);
        if tick == 20 { assert!(Browser::default().escape(&mut life)); }
        send(&mut life, Kind::Up, tick + 2, y, tick == 40);
        assert_eq!(life.edit_cut(), cut);
        assert_eq!(display(&mut life), before);
        assert!(life.lasso.in_room() && !life.has_local_overlay());
    }
    // Below all writing is a genuine owner-side no-op, not a successful move.
    send(&mut life, Kind::Down, 60, 42., false);
    send(&mut life, Kind::Up, 62, 82., false);
    assert_eq!(display(&mut life), before);
    assert!(life.take_room_reply() && life.lasso.in_room());
    quit(life, owner);
}

#[test]
fn room_never_uses_the_barrel_even_if_pressed_late_or_released_early() {
    for late in [false, true] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        display(&mut life);
        genuine_lift(&mut life, 10);
        let before = display(&mut life);
        Act::SelectRectangle.select_tool(&mut life); // Remember Rectangle for the barrel.
        select(&mut life);
        let cut = life.edit_cut();
        for (tick, kind, x, y) in [(21, Kind::Down, 2., 8.), (22, Kind::Move, 45., 48.), (23, Kind::Up, 45., 48.)] {
            life.pump_before(Before::default());
            let mut p = mouse(kind, tick, x);
            p.point.as_mut().unwrap().y = y;
            p.device = Device::Pen { id: 7, native_device: 9 };
            p.frame = tick;
            p.counter = tick.into();
            p.captured_mouse = false;
            p.buttons.barrel = kind == Kind::Move || (!late && kind == Kind::Down);
            if kind == Kind::Up { p.point = None; }
            life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(p));
            life.pump_after(After::default());
            life.finish_lasso(1.);
        }
        assert_eq!(display(&mut life), before);
        assert_eq!(life.edit_cut(), cut);
        assert_eq!(life.selection.as_ref().unwrap().ids.len(), 1);
        assert!(!life.lasso.in_room() && life.lasso.rectangle);
        quit(life, owner);
    }
}

#[test]
fn room_never_turns_a_following_pull_into_a_queued_stroke() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    display(&mut life);
    genuine_lift(&mut life, 10);
    let before = display(&mut life);
    select(&mut life);
    for (tick, kind, y) in [(21, Kind::Down, 8.), (22, Kind::Move, 48.), (23, Kind::Up, 48.)] {
        life.pump_before(Before::default());
        let mut p = mouse(kind, tick, 20.);
        p.point.as_mut().unwrap().y = y;
        p.device = Device::Pen { id: 7, native_device: 9 };
        p.frame = tick;
        p.counter = tick.into();
        p.captured_mouse = false;
        if kind == Kind::Up { p.point = None; }
        life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(p));
        life.pump_after(After::default());
        life.finish_lasso(1.);
    }
    assert!(life.transport().owner_needs_settlement());
    assert!(life.lasso.in_room());
    // Even the same pen can't queue handwriting in the gap before the reply.
    for (kind, tick) in [(Kind::Down, 30), (Kind::Up, 31)] {
        life.begin_dispatch(false, false);
        quick_packet(&mut life, kind, tick, 12.);
        life.pump_after(After::default());
    }
    life.snapshot(|_, first, rest| assert!(first.is_none() && rest.is_empty()));
    let ink = display(&mut life);
    assert_eq!(ink.len(), 1);
    assert!(ink[0].samples[0].y > before[0].samples[0].y);
    assert!(life.lasso.in_room());
    assert!(life.history(History::Undo));
    assert_eq!(display(&mut life), before);
    quit(life, owner);
}

#[test]
fn room_preview_stops_at_the_hidden_column_or_shows_only_the_band() {
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::ink::Sample;
    use nightink::model::{Body, Item, Lines, Xform};
    use nightink::store::{Op, Store};
    // A hidden column limits travel. An unseen mark entering the canvas
    // requires a band alone; a mark that stays below it does not.
    for (unknown, hidden_x, hidden_y, live) in [
        (false, 600., 188., true), (true, 600., 188., false),
        (false, 20., 450., false), (false, 20., 550., true),
    ] {
        let t = Temp::new();
        let mut e = Editor::open(&t.path(), 0).unwrap();
        let page = e.page_id().unwrap();
        e.set_lines(Lines::Blank, 1).unwrap();
        assert!(matches!(e.close(2), CloseOutcome::Closed(r) if r.clean()));
        let dot = |id, x, y| Item::ink(id, id, Stroke { color: [15, 123, 32], highlighter: false,
            width_pt: 4., samples: vec![Sample { x, y, p: 0.5 }] });
        let column = hidden_y < 200.;
        let mut items = [dot(1, 20., if column { 220. } else { 250. }), dot(2, hidden_x, hidden_y)];
        if column { assert_eq!(items[1].bounds.y1, 190.); }
        if unknown { items[1].body = Body::Unknown { kind: 77, asset: None, data: vec![1] }; }
        let (store, _) = Store::open(&t.path(), || {}).unwrap();
        store.save(items.iter().map(|i| Op::PutItem { page, item: i.clone().into() }).collect());
        assert!(store.close().is_ok());

        let (mut life, owner, _) = open(&t.path());
        let view = Visible { height: 400, ..query(&life) };
        let (tag, ink, _) = frame_for(&mut life, view.width, view.height);
        assert_eq!(ink.len(), 1);
        paint(&mut life, tag, false);
        let paper = life.transport().paper();
        assert_eq!(await_result(|| life.transport().visible_frame(view)?.overview()).is_err(), unknown);
        select(&mut life);
        send(&mut life, Kind::Down, 10, 200., false);
        send(&mut life, Kind::Move, 11, 100., false);
        let stale = Visible { generation: view.generation + 1, ..view };
        assert!(!life.room_preview(stale, paper, 1.).unwrap().live);
        let preview = life.room_preview(view, paper, 1.).unwrap();
        assert_eq!(preview.live, live);
        let dy = preview.band.distance();
        if column && !unknown { assert!(dy > -28. && dy < -27.99); }
        else { assert_eq!(dy, -100.); }
        let y = ink[0].samples[0].y + if live { dy } else { 0. };
        if !unknown {
            for i in items.iter_mut().filter(|i| preview.band.moves(i.bounds)) {
                *i = i.transformed(Xform::shift(0., dy));
            }
        }
        let mut r = Renderer::default();
        r.paper = paper;
        r.render_room(view.width, view.height, view.viewport, &[&ink[0]], &Default::default(), preview, 1.).unwrap();
        let b = r.front().unwrap();
        let at = y as usize * b.stride() + 20 * 4;
        assert_eq!(&b.bytes()[at..at + 3], &[32, 123, 15]);
        send(&mut life, Kind::Up, 12, 100., false);
        settle(&mut life);
        life.finish_lasso(1.);
        quit(life, owner);
        let (store, _) = Store::open(&t.path(), || {}).unwrap();
        assert_eq!(store.read_page(page).unwrap(), items);
        assert!(store.close().is_ok());
    }
}

#[test]
fn room_counts_the_hidden_tail_and_reports_each_limit_without_a_partial_move() {
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::ink::Sample;
    use nightink::model::Item;
    use nightink::store::{Op, Store};
    for (count, last_y, title, panel) in [
        (8193, 10_000., "Too much writing below. Nothing moved.", "Too much writing below"),
        (2, 999_990., "Page cannot get longer. Nothing moved.", "Page cannot get longer"),
        // Above this boundary the same pull cannot preserve the hidden sample's grid position.
        (2, 524_287.96875, "Cannot move this writing safely. Nothing moved.", "Cannot move this safely"),
    ] {
        let t = Temp::new();
        let e = Editor::open(&t.path(), 0).unwrap();
        let page = e.page_id().unwrap();
        assert!(matches!(e.close(1), CloseOutcome::Closed(r) if r.clean()));
        let (store, _) = Store::open(&t.path(), || {}).unwrap();
        let items: Vec<_> = (1..=count).map(|id| {
            let y = if id == 1 { 22. } else { last_y };
            Item::ink(id, id, Stroke { color: [15, 123, 32], highlighter: false, width_pt: 2.,
                samples: vec![Sample { x: 40., y, p: 0.5 }] })
        }).collect();
        store.save(items.iter().map(|i| Op::PutItem { page, item: i.clone().into() }).collect());
        assert!(store.close().is_ok());
        let (mut life, owner, _) = open(&t.path());
        let before = display(&mut life);
        assert_eq!(before.len(), 1);
        select(&mut life);
        send(&mut life, Kind::Down, 10, 5., false);
        send(&mut life, Kind::Up, 12, 45., false);
        assert_eq!(display(&mut life), before);
        assert_eq!(life.transport().save_warning(), Some(title));
        let mut browser = Browser::default();
        assert!(browser.finish_room(&mut life));
        assert!(life.lasso.in_room());
        assert_eq!(browser.status.text(), title);
        assert_eq!(browser.status.panel(), (panel, true));
        assert_eq!(life.window_title("", "", ""), "Davaat");
        browser.update_messages(1, false, life.messages(), None, "");
        assert_eq!(browser.message_line(), (title, true));
        quit(life, owner);
        let (store, _) = Store::open(&t.path(), || {}).unwrap();
        assert_eq!(store.read_page(page).unwrap(), items);
        assert!(store.close().is_ok());
    }
}

#[test]
fn limits38_room_preview_and_save_agree_on_hidden_thick_ink() {
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::ink::Sample;
    use nightink::model::{Item, Lines};
    use nightink::store::{Op, Store};
    for (width, y, live) in [(300., 850., false), (256., 850., true), (300., -850., true)] {
        let t = Temp::new();
        let mut e = Editor::open(&t.path(),0).unwrap();
        e.set_lines(Lines::Blank, 1).unwrap();
        let page = e.page_id().unwrap();
        assert!(matches!(e.close(2), CloseOutcome::Closed(r) if r.clean()));
        let dot = |id, x, y, width_pt| Item::ink(id, id, Stroke { color: [15,123,32], highlighter: false,
            width_pt, samples: vec![Sample { x, y, p: 0.5 }] });
        let marks = [dot(1,20.,30.,2.), dot(2,800.,y,width)];
        let (store, _) = Store::open(&t.path(), || {}).unwrap();
        store.save(marks.iter().map(|m| Op::PutItem {page,item:m.clone().into()}).collect());
        assert!(store.close().is_ok());
        let (mut life, owner, _) = open(&t.path());
        let before = display(&mut life);
        assert_eq!(before.len(),1);
        let q = query(&life);
        await_result(|| life.transport().visible_frame(q)?.pdf_document().ok());
        let paper = life.transport().paper();
        select(&mut life);
        send(&mut life, Kind::Down, 10, 5., false);
        send(&mut life, Kind::Move, 11, 25., false);
        assert_eq!(life.room_preview(q, paper, 1.).unwrap().live, live);
        send(&mut life, Kind::Up, 12, 25., false);
        assert_eq!(display(&mut life) != before,live);
        if live {
            assert!(life.history(History::Undo));
            assert_eq!(display(&mut life),before);
        } else { assert!(life.transport().save_warning().unwrap().contains("Nothing moved")); }
        quit(life,owner);
        let (store, _) = Store::open(&t.path(), || {}).unwrap();
        assert_eq!(store.read_page(page).unwrap(), marks);
        assert!(store.close().is_ok());
    }
}

#[test]
fn review38_room_text_above_below_and_crossing_agrees_with_preview() {
    for y in [0., 64., 22., 26.] { room_with_text(y, true); }
}

#[test]
fn review38_room_unreadable_text_anywhere_blocks_preview_and_save() {
    for y in [0., 64.] { room_with_text(y, false); }
}

fn room_with_text(y: f32, readable: bool) {
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::ink::Sample;
    use nightink::model::{Body, Item, Lines, Rect, Xform};
    use nightink::page_edit::text::{Document, KIND};
    use nightink::store::{Op, Store};
    let t = Temp::new();
    let mut e = Editor::open(&t.path(), 0).unwrap();
    e.set_lines(Lines::Blank, 1).unwrap();
    let page = e.page_id().unwrap();
    assert!(matches!(e.close(2), CloseOutcome::Closed(r) if r.clean()));
    let ink = Item::ink(1, 1, Stroke { color: [15,123,32], highlighter: false, width_pt: 2.,
        samples: vec![Sample { x: 20., y: 58., p: 0.5 }] });
    let mut text = ink.clone();
    text.id = 2;
    // Styled V1 box with an opaque future tail. Keep malformed text offscreen.
    let x = if readable { 32. } else { 600. };
    text.bounds = Rect::new((x,y),(x+60.,y+32.));
    let version = if readable { 1 } else { 7 };
    text.body = Body::Unknown { kind: KIND, asset: None,
        data: vec![version,1,1,0,12,101,12,87,5,b'A',b'r',b'i',b'a',b'l',1,0,b'X',0xff,0x84] };
    assert_eq!(Document::read(&text).is_some(), readable);
    let marks = [ink, text];
    let (store, _) = Store::open(&t.path(), || {}).unwrap();
    store.save(marks.iter().map(|m| Op::PutItem { page, item:m.clone().into() }).collect());
    assert!(store.close().is_ok());
    let (mut life, owner, _) = open(&t.path());
    let before = display(&mut life);
    let q = query(&life);
    assert_eq!(await_result(|| life.transport().visible_frame(q)?.overview()).is_ok(), readable);
    let paper = life.transport().paper();
    select(&mut life);
    send(&mut life, Kind::Down, 10, 40., false);
    send(&mut life, Kind::Move, 11, 60., false);
    let preview = life.room_preview(q, paper, 1.).unwrap();
    assert_eq!(preview.live, readable);
    assert_eq!(preview.band.distance(),20.);
    send(&mut life, Kind::Up, 12, 60., false);
    let after = display(&mut life);
    assert_eq!(after != before, readable, "box at {y}");
    if readable {
        assert!(life.history(History::Undo));
        assert_eq!(display(&mut life),before);
        assert!(life.history(History::Redo));
        assert_eq!(display(&mut life),after);
    } else { assert!(life.transport().save_warning().unwrap().contains("Nothing moved")); }
    quit(life,owner);
    let (store, _) = Store::open(&t.path(), || {}).unwrap();
    let expected = marks.map(|m| if readable && m.bounds.center().1 > 40. {
        m.transformed(Xform::shift(0.,20.))
    } else { m });
    assert_eq!(store.read_page(page).unwrap(), expected);
    assert!(store.close().is_ok());
}

#[test]
fn review38_unruled_far_tail_shows_only_the_band_even_for_a_safe_shift() {
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::ink::Sample;
    use nightink::model::{Item, Lines, Xform};
    use nightink::store::{Op, Store};
    for (tail, end, live, saves) in [(900.,25.03125,true,true),
        (999900.,25.03125,false,false), (999900.,25.,false,true)] {
        let t = Temp::new();
        let mut e = Editor::open(&t.path(),0).unwrap();
        e.set_lines(Lines::Blank, 1).unwrap();
        let page = e.page_id().unwrap();
        assert!(matches!(e.close(2), CloseOutcome::Closed(r) if r.clean()));
        let dot = |id, y| Item::ink(id, id, Stroke { color: [15,123,32], highlighter: false,
            width_pt: 2., samples: vec![Sample { x: 20., y, p: 0.5 }] });
        let marks = [dot(1,30.), dot(2,tail)];
        let (store, _) = Store::open(&t.path(), || {}).unwrap();
        store.save(marks.iter().map(|m| Op::PutItem { page, item:m.clone().into() }).collect());
        assert!(store.close().is_ok());
        let (mut life, owner, _) = open(&t.path());
        let before = display(&mut life);
        let q = query(&life);
        await_result(|| life.transport().visible_frame(q)?.pdf_document().ok());
        let paper = life.transport().paper();
        select(&mut life);
        send(&mut life, Kind::Down, 10, 5., false);
        send(&mut life, Kind::Move, 11, end, false);
        let p = life.room_preview(q, paper, 1.).unwrap();
        assert_eq!(p.band.distance(), end as f32 - 5.);
        assert_eq!(p.live, live, "tail {tail}, end {end}");
        send(&mut life, Kind::Up, 12, end, false);
        assert_eq!(display(&mut life) != before,saves);
        if !saves { assert!(life.transport().save_warning().unwrap().contains("Nothing moved")); }
        quit(life,owner);
        let (store, _) = Store::open(&t.path(), || {}).unwrap();
        let expected = marks.map(|m| if saves { m.transformed(Xform::shift(0.,end as f32 - 5.)) } else { m });
        assert_eq!(store.read_page(page).unwrap(),expected);
        assert!(store.close().is_ok());
    }
}
