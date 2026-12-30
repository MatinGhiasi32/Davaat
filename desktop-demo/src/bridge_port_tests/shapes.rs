//! Synthetic data only. Exercise the same contact reservations, owner and PDF plan as handwriting.
use super::*;
use crate::demo_lifecycle::{PenMessage, PenRead};
use crate::shape_tool::Shape;
use nightink::model::{Pen, PenKind};

fn send(life: &mut Life<BridgePort>, kind: Kind, tick: u32, x: f64, y: f64, buttons: PenButtons) {
    let p = Packet {
        device: Device::Pen { id: 7, native_device: 9 }, kind, queued_ms: tick, input_ms: tick,
        counter: tick.into(), frame: tick, buttons,
        point: (kind != Kind::Up).then_some(ViewSample { x, y, pressure: if kind == Kind::Down { 0.125 } else { 0.875 } }),
        verified_start: kind == Kind::Down, captured_mouse: false,
    };
    life.begin_dispatch(false, false);
    life.pen_retrieved(PenMessage { id: 7, kind, queued_ms: tick }, PenRead::Decoded(p));
    life.pump_after(After::default());
}

fn saved(life: &mut Life<BridgePort>) -> Vec<Stroke> {
    settle(life);
    let (tag, ink, _) = frame(life);
    paint(life, tag, false);
    ink
}

fn pdf(life: &mut Life<BridgePort>) -> Vec<u8> {
    let generation = life.desired().unwrap();
    let (_, plan) = await_result(|| life.transport().pdf_page(generation).ok());
    nightink::export_pdf::encode_pdf(&plan).unwrap()
}

#[test]
fn arrow_preview_is_one_ordinary_edit_through_undo_redo_pdf_and_reopen() {
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    assert!(life.set_pen(Pen { kind: PenKind::Pen, color: [10, 170, 140], width_mm: 0.75 }));
    let tip = PenButtons::default();
    assert!(saved(&mut life).is_empty());
    // Handwriting before tool selection keeps every sample and its pressure.
    send(&mut life, Kind::Down, 1, 8., 10., tip);
    send(&mut life, Kind::Move, 2, 45., 80., tip);
    send(&mut life, Kind::Move, 3, 83., 20., tip);
    send(&mut life, Kind::Up, 4, 0., 0., tip);
    let handwriting = saved(&mut life);
    assert_eq!(handwriting.len(), 1);
    let raw: Vec<_> = handwriting[0].samples.iter().map(|p| (p.x, p.y, p.p)).collect();
    assert_eq!(raw, [(8., 10., 0.125), (45., 80., 0.875), (83., 20., 0.875)]);
    let before = pdf(&mut life);

    life.select_shape(Shape::Arrow);
    send(&mut life, Kind::Down, 10, 8., 10., tip);
    assert!(life.preview().is_none());
    send(&mut life, Kind::Move, 11, 45., 80., tip);
    let early = life.preview().unwrap().clone();
    send(&mut life, Kind::Move, 12, 83., 20., tip);
    let arrow = life.snapshot(|_, preview, _| preview.unwrap().clone());
    assert_ne!(early, arrow);
    assert_eq!(arrow.color, [10, 170, 140]);
    assert_eq!(arrow.width_pt, crate::ink::mm_to_pt(0.75));
    assert!(arrow.samples.iter().all(|p| p.p == 0.5 && p.y < 30.));
    send(&mut life, Kind::Up, 999, 0., 0., tip);
    let pair = saved(&mut life);
    assert_eq!(pair, [handwriting[0].clone(), arrow]);
    assert_eq!(life.shape, Some(Shape::Arrow));
    let after = pdf(&mut life);
    assert!(after.starts_with(b"%PDF-") && after != before);
    assert!(life.history(History::Undo));
    assert_eq!(saved(&mut life), handwriting);
    assert_eq!(pdf(&mut life), before);
    assert!(life.history(History::Redo));
    assert_eq!(saved(&mut life), pair);
    quit(life, owner);
    let (mut reopened, owner, _) = open(&temp.path());
    assert_eq!(saved(&mut reopened), pair);
    assert_eq!(pdf(&mut reopened), after);
    quit(reopened, owner);
}

#[test]
fn empty_cancelled_and_overridden_drags_never_publish_the_raw_path() {
    let temp = Temp::new();
    let (mut life, owner, _) = open(&temp.path());
    assert!(saved(&mut life).is_empty());
    life.select_shape(Shape::Rectangle);
    let tip = PenButtons::default();
    for (i, end) in [None, Some((9., 9.)), Some((48., 66.))].into_iter().enumerate() {
        let t = 10 * i as u32 + 1;
        send(&mut life, Kind::Down, t, 8., 8., tip);
        if let Some((x, y)) = end { send(&mut life, Kind::Move, t + 1, x, y, tip); }
        if i == 2 {
            assert!(life.preview().is_some());
            life.acknowledge_cancel();
        }
        send(&mut life, Kind::Up, t + 2, 0., 0., tip);
        assert!(life.preview().is_none() && saved(&mut life).is_empty());
    }
    let side = PenButtons { barrel: true, eraser: false };
    send(&mut life, Kind::Down, 41, 5., 8., tip);
    send(&mut life, Kind::Move, 42, 72., 51., tip);
    send(&mut life, Kind::Move, 43, 62., 82., side);
    assert_eq!(life.preview().unwrap().samples.len(), 3); // raw late-button lasso
    send(&mut life, Kind::Up, 44, 0., 0., side);
    life.finish_lasso(1.);
    assert!(saved(&mut life).is_empty());
    assert_eq!(life.edit_cut(), 0);
    let back = PenButtons { eraser: true, barrel: false };
    send(&mut life, Kind::Down, 51, 8., 12., back);
    assert!(life.eraser_path().is_some() && life.preview().is_none());
    send(&mut life, Kind::Up, 52, 0., 0., back);
    life.finish_eraser();
    assert!(saved(&mut life).is_empty());
    assert_eq!(life.shape, Some(Shape::Rectangle));
    assert_eq!(life.edit_cut(), 1); // The explicit eraser edit, even on empty paper.
    quit(life, owner);
}

#[test]
fn locked_preview_releases_reverses_and_saves_as_one_undoable_stroke() {
    for shape in [Shape::Line, Shape::Arrow] {
        let temp = Temp::new();
        let (mut life, owner, _) = open(&temp.path());
        assert!(saved(&mut life).is_empty());
        life.select_shape(shape);
        let tip = PenButtons::default();
        send(&mut life, Kind::Down, 1, 120., 40., tip);
        // 5.2/100 lies just inside the cone; 5.3/100 lies outside it.
        for (tick, y) in [(2, 45.2), (3, 45.3), (4, 45.4), (5, 45.2)] {
            send(&mut life, Kind::Move, tick, 220., y, tip);
            let shaft = life.preview().unwrap().samples[1];
            assert!(shaft.x > 120.);
            assert_eq!(shaft.y == 40., y == 45.2);
        }
        send(&mut life, Kind::Move, 6, 120., 40., tip);
        assert!(life.preview().is_none());
        send(&mut life, Kind::Move, 7, 20., 36., tip);
        let preview = life.preview().unwrap().clone();
        assert!(preview.samples[1].x < 120. && preview.samples[1].y == 40.);
        send(&mut life, Kind::Up, 8, 0., 0., tip);
        assert_eq!(saved(&mut life), [preview.clone()]);
        assert!(life.history(History::Undo));
        assert!(saved(&mut life).is_empty());
        assert!(life.history(History::Redo));
        assert_eq!(saved(&mut life), [preview.clone()]);
        quit(life, owner);
        let (mut reopened, owner, _) = open(&temp.path());
        assert_eq!(saved(&mut reopened), [preview]);
        quit(reopened, owner);
    }
}
