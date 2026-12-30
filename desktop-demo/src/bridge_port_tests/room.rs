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
    for _ in 0..3 { life.select_lasso(); }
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
fn room_changes_only_at_lift_returns_pen_and_replays_in_one_step() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    display(&mut life);
    genuine_lift(&mut life, 10);
    let before = display(&mut life);
    let viewport = life.viewport();
    let mut browser = Browser::default();
    for _ in 0..3 { browser.take_tool(&mut life, Act::Lasso); }
    assert_eq!(browser.status.text(), "Pull down to make room, up to close it");
    browser.status = Status::default();
    for _ in 0..3 { browser.take_tool(&mut life, Act::Lasso); }
    assert!(browser.status.text().is_empty());
    let cut = life.edit_cut();
    let paper = life.transport().paper();
    for (kind, tick, y, n) in [(Kind::Down, 20, 10., 0), (Kind::Move, 21, 44., 1)] {
        send(&mut life, kind, tick, y, false);
        assert_eq!(life.room_preview(paper, 1.).unwrap().lines(), Some(n));
        assert!(life.selection_box(1.).is_none());
        assert_eq!(life.edit_cut(), cut);
        assert!(!life.transport().owner_needs_settlement());
    }
    send(&mut life, Kind::Up, 22, 44., false);
    assert_eq!(life.edit_cut(), cut + 1);
    assert!(life.room_preview(paper, 1.).is_none());
    let after = display(&mut life);
    assert!(life.take_room_reply());
    assert!(!life.lasso.selected && !life.eraser.selected && life.selection.is_none());
    assert_eq!(life.viewport(), viewport);
    let mut expected = before.clone();
    for sample in &mut expected[0].samples {
        sample.y += paper.rule_spacing_pt();
        nightink::model::quantize(sample);
    }
    assert_eq!(after, expected);
    assert!(life.history(History::Undo));
    assert_eq!(display(&mut life), before);
    assert!(life.history(History::Redo));
    assert_eq!(display(&mut life), after);
    genuine_lift(&mut life, 30);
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
fn same_pen_can_write_while_the_owner_is_still_making_room() {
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
    assert!(!life.lasso.selected);
    // Deliberately leave the Room reply unread until both whole lifts arrive.
    quick_lift(&mut life, 30, 12., false);
    quick_lift(&mut life, 40, 35., true);
    life.snapshot(|_, first, rest| assert!(first.is_none() && rest.len() == 2));
    for n in 1..=3 {
        quick_durable(&mut life);
        life.finish_lasso(1.);
        let (tag, ink, _) = frame(&mut life);
        assert_eq!(ink.len(), n);
        assert!(ink[0].samples[0].y > before[0].samples[0].y);
        for s in &ink[1..] { assert_eq!(s.samples[0].y, 22.); }
        if n < 3 {
            paint(&mut life, tag, true);
            assert!(!life.transport().owner_needs_settlement());
        }
        paint(&mut life, tag, false);
    }
    assert_eq!(life.missed(), None);
    for _ in 0..3 {
        assert!(life.history(History::Undo));
        display(&mut life);
    }
    assert_eq!(display(&mut life), before);
    quit(life, owner);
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
        assert!(life.window_title("", "", "").contains(title));
        quit(life, owner);
        let (store, _) = Store::open(&t.path(), || {}).unwrap();
        assert_eq!(store.read_page(page).unwrap(), items);
        assert!(store.close().is_ok());
    }
}
