//! Synthetic packet data only, through the actual canvas, bridge, CPU bitmap and SQLite owner.
use super::*;
use crate::demo_lifecycle::{PenMessage, PenRead, Surface};
use nightink::model::{Pen, PenKind};

fn pen(kind: Kind, age: u32, x: f64, y: f64, pressure: f32) -> Packet {
    let tick = (u32::MAX - 300).wrapping_add(age);
    Packet {
        device: Device::Pen { id: 7, native_device: 9 }, kind, queued_ms: tick, input_ms: tick,
        counter: u64::from(age) + 1, frame: tick, buttons: PenButtons::default(),
        point: (kind != Kind::Up).then_some(ViewSample { x, y, pressure }),
        verified_start: kind == Kind::Down, captured_mouse: false,
    }
}

fn send(life: &mut Life<BridgePort>, p: Packet, history: &[Packet]) {
    send_native(life, p, history.len().max(1) as u32, history);
}

fn send_native(life: &mut Life<BridgePort>, p: Packet, count: u32, history: &[Packet]) {
    life.begin_dispatch(false, false);
    let message = PenMessage { id: 7, kind: p.kind, queued_ms: p.queued_ms };
    life.pen_batch_on(message, PenRead::Decoded(p), Default::default(), Surface::Canvas, count, history, Default::default());
    life.pump_after(After::default());
}

fn approach(life: &mut Life<BridgePort>) {
    send(life, pen(Kind::Down, 0, 8., 50., 0.25), &[]);
    let end = pen(Kind::Move, 100, 88., 50., 0.25);
    let extra = |age, x, y, p| Packet { queued_ms: end.queued_ms, ..pen(Kind::Move, age, x, y, p) };
    let history = [end, extra(75, 68., 49., 0.75), extra(50, 48., 50., 0.5), extra(25, 28., 51., 0.75)];
    send(life, end, &history);
    assert_eq!(life.preview().unwrap().samples.len(), 5);
    for t in [240, 720, 799] { send(life, pen(Kind::Move, t, 88., 50., 0.95), &[]); }
    let draft = &life.preview().unwrap().samples;
    assert_eq!(draft.len(), 8);
    assert_eq!(draft[1].y, 51.); // still the original freehand stroke
}

#[test]
fn a_held_lift_at_tick_wrap_is_one_ordinary_edit_and_does_not_block_the_next_down() {
    for kind in [PenKind::Pen, PenKind::Highlighter] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        assert!(life.set_pen(Pen { kind, color: [113, 207, 240], width_mm: 0.75 }));
        let (tag, _, blank) = frame(&mut life);
        paint(&mut life, tag, false);
        approach(&mut life);
        send(&mut life, pen(Kind::Up, 800, 0., 0., 0.), &[]);
        let mut bitmap = Renderer::default();
        bitmap.paper = life.transport().paper();
        let view = life.viewport();
        let line = life.snapshot(|_, held, next| {
            let s = held.unwrap();
            assert!(next.is_empty());
            assert_eq!(s.highlighter, kind == PenKind::Highlighter);
            assert!(s.samples.iter().all(|p| p.y == 50. && p.p == 0.5625));
            assert_eq!((s.samples[0].x, s.samples.last().unwrap().x), (8., 88.));
            bitmap.render(96, 96, view, &[], Some(s)).unwrap();
            s.clone()
        });
        let held = bitmap.front().unwrap().bytes();
        assert!(held != blank);
        quick_lift(&mut life, 1000, 24., true); // no owner poll between lifts
        quick_durable(&mut life);
        let (tag, saved, pixels) = frame(&mut life);
        assert_eq!(saved, [line]);
        assert!(pixels == held); // no blank or differently quantized adoption frame
        paint(&mut life, tag, false);
        quick_durable(&mut life);
        let (tag, pair, _) = frame(&mut life);
        assert_eq!(pair.len(), 2);
        assert_eq!(pair[1].samples.len(), 1);
        paint(&mut life, tag, false);
        for (action, n) in [(History::Undo, 1), (History::Undo, 0), (History::Redo, 1), (History::Redo, 2)] {
            assert!(life.history(action));
            settle(&mut life);
            let (tag, ink, _) = frame(&mut life);
            assert_eq!(ink, pair[..n]);
            paint(&mut life, tag, false);
        }
        quit(life, owner);
        let (mut reopened, owner, _) = open(&t.path());
        assert_eq!(frame(&mut reopened).1, pair);
        quit(reopened, owner);
    }
}

#[test]
fn stale_history_or_delayed_queue_does_not_invent_a_hold() {
    for stale in [false, true] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        approach(&mut life);
        if stale {
            let end = pen(Kind::Move, 800, 88., 50., 0.95);
            let old = Packet { queued_ms: end.queued_ms, ..pen(Kind::Move, 24, 28., 10., 0.25) };
            send(&mut life, end, &[end, old]);
        }
        let mut expected = life.preview().unwrap().clone();
        let mut up = pen(Kind::Up, if stale { 1510 } else { 799 }, 0., 0., 0.);
        up.queued_ms = up.queued_ms.wrapping_add(1000);
        up.counter += 1; // terminal tied on the 799 ms tick must still prove a newer occurrence
        send(&mut life, up, &[]);
        settle(&mut life);
        for q in &mut expected.samples { nightink::model::quantize(q); }
        assert_eq!(frame(&mut life).1, [expected]);
        quit(life, owner);
    }
}

#[test]
fn mouse_and_non_pen_data_cannot_request_a_line() {
    let t = Temp::new();
    let (mut life, owner, _) = open(&t.path());
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    for (kind, queued_ms) in [(Kind::Down, 1), (Kind::Move, 20), (Kind::Up, 800)] {
        life.begin_dispatch(false, false);
        life.pen_retrieved(PenMessage { id: 7, kind, queued_ms }, PenRead::KnownNonPen);
        life.pump_after(After::default());
    }
    assert!(life.preview().is_none() && life.pending().is_none());
    packet(&mut life, Kind::Down, 1000, 8.);
    packet(&mut life, Kind::Move, 1010, 11.);
    packet(&mut life, Kind::Move, 1020, 88.);
    packet(&mut life, Kind::Up, 1900, 88.);
    settle(&mut life);
    let ink = frame(&mut life).1;
    assert_eq!(ink.len(), 1);
    assert_eq!(ink[0].samples[1].x, 11.);
    quit(life, owner);
}

#[test]
fn missing_native_history_never_proves_a_stationary_tip() {
    use crate::demo_lifecycle::read_pen_history;
    use crate::demo_view::MAX_DRAFT_SAMPLES;
    let mut wrong = vec![];
    for case in ["decode", "unavailable", "limit", "truncated", "budget", "down", "up", "single"] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        send_native(&mut life, pen(Kind::Down, 0, 8., 50., 0.25), if case == "down" { 2 } else { 1 }, &[]);
        send(&mut life, pen(Kind::Move, 50, 48., 51., 0.75), &[]);
        send(&mut life, pen(Kind::Move, 100, 88., 50., 0.25), &[]);
        let mut age = 810;
        if case == "budget" {
            for i in 3..MAX_DRAFT_SAMPLES / 2 {
                send(&mut life, pen(Kind::Move, 100 + i as u32, 88., 50., 0.25), &[]);
            }
            age = 2200;
        }
        let end = pen(Kind::Move, age, 88., 50., 0.25);
        let count = match case { "single" | "down" | "up" => 1, "limit" => 65, _ => 3 };
        let packets = if life.wants_pen_history(end) {
            read_pen_history(count, |buf: &mut [usize]| {
                buf[..3].copy_from_slice(&[0, 1, 2]);
                match case { "unavailable" => None, "truncated" => Some(2), _ => Some(count) }
            }, |i| match i {
                0 => Some(end),
                1 => Some(Packet { queued_ms: end.queued_ms, ..pen(Kind::Move, 795, 85., 44., 0.5) }),
                _ => None, // undecodable sibling: do not keep the partial path
            })
        } else {
            assert_eq!(case, "budget");
            vec![]
        };
        assert!(packets.is_empty());
        send_native(&mut life, end, count, &packets);
        let mut raw = life.preview().unwrap().clone();
        send_native(&mut life, pen(Kind::Up, age + 15, 0., 0., 0.), if case == "up" { 2 } else { 1 }, &[]);
        settle(&mut life);
        let saved = frame(&mut life).1;
        assert_eq!(saved.len(), 1);
        for q in &mut raw.samples { nightink::model::quantize(q); }
        if case == "single" {
            assert!(saved[0].samples.iter().all(|q| q.y == 50. && q.p == 0.5));
        } else if saved[0] != raw { wrong.push(case); }
        quit(life, owner);
    }
    assert!(wrong.is_empty(), "changed freehand despite missing history: {wrong:?}");
}

#[test]
fn held_line_on_a_long_page_saves_undoes_and_exports_in_colour() {
    use crate::ink::Sample;
    let t = Temp::new();
    let (life, owner, opened) = open(&t.path());
    quit(life, owner);
    {
        let db = Db::open_existing(&t.path()).unwrap();
        db.exec("BEGIN").unwrap();
        for i in 0..2_000 {
            seeded_ink(&db, opened.scope.page, 100 + i, Stroke {
                color: [20, 30, 40], width_pt: 1., highlighter: false,
                samples: vec![Sample { x: 30., y: 10. + i as f32 * 40., p: 0.5 }],
            });
        }
        db.exec("COMMIT").unwrap();
    }
    let (mut life, owner, _) = open(&t.path());
    assert!(life.scroll_page(80_000.));
    assert!(life.set_pen(Pen { kind: PenKind::Pen, color: [0, 0, 255], width_mm: 0.75 }));
    let tag = frame(&mut life).0;
    paint(&mut life, tag, false);
    send(&mut life, pen(Kind::Down, 0, 8., 50., 0.5), &[]);
    send(&mut life, pen(Kind::Move, 50, 48., 51., 0.5), &[]);
    send(&mut life, pen(Kind::Move, 100, 88., 50., 0.5), &[]);
    assert_eq!(life.preview().unwrap().samples[1].y, 80_051.);
    send(&mut life, pen(Kind::Up, 800, 0., 0., 0.), &[]);
    settle(&mut life);
    let (tag, saved, _) = frame(&mut life);
    assert_eq!(saved.len(), 1);
    let line = &saved[0].samples;
    assert_eq!((line[0].x, line.last().unwrap().x), (8., 88.));
    assert!(line.iter().all(|p| p.y == 80_050.));
    paint(&mut life, tag, false);
    assert!(life.history(History::Undo));
    settle(&mut life);
    let (tag, empty, _) = frame(&mut life);
    assert!(empty.is_empty());
    paint(&mut life, tag, false);
    assert!(life.history(History::Redo));
    settle(&mut life);
    quit(life, owner);

    let (mut life, owner, _) = open(&t.path());
    assert!(life.scroll_page(80_000.));
    let (tag, reloaded, _) = frame(&mut life);
    assert_eq!(reloaded, saved);
    paint(&mut life, tag, false);
    let (_, plan) = await_result(|| life.transport().pdf_page(tag.generation).ok());
    assert!(plan.sheets().len() > 90);
    let bytes = nightink::export_pdf::encode_pdf(&plan).unwrap();
    let pdf = std::str::from_utf8(&bytes[15..]).unwrap();
    assert!(pdf.contains("0.188235294 0.235294118 0.250980392 rg")); // screen rule
    assert_eq!(pdf.matches("0.000000000 0.000000000 1.000000000 rg").count(), 1);
    quit(life, owner);
    let db = Db::open_unchanged(&t.path()).unwrap();
    assert_eq!(db.int("SELECT count(*) FROM item", &[]).unwrap(), Some(2_001));
    assert_eq!(db.int("SELECT max(z) FROM item", &[]).unwrap(), Some(2_100));
}

#[test]
fn edge_highlighter_and_pen_persist_as_one_edit_without_lift() {
    let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1200, 900).unwrap();
    for kind in [PenKind::Pen, PenKind::Highlighter] {
        let t = Temp::new();
        let (mut life, owner, _) = open(&t.path());
        assert!(life.set_pen(Pen { kind, color: [113, 207, 240], width_mm: 0.75 }));
        let tag = frame(&mut life).0;
        paint(&mut life, tag, false);
        approach(&mut life);
        let mut expected = life.preview().unwrap().clone();
        for q in &mut expected.samples { nightink::model::quantize(q); }
        let mut p = pen(Kind::Move, 820, 90., 2., 0.5);
        life.pump_before(Default::default());
        let edges = life.map_canvas(g, &mut p, &mut []);
        assert!(edges.ink_tail && edges.outside);
        let message = PenMessage { id: 7, kind: p.kind, queued_ms: p.queued_ms };
        life.pen_batch_on(message, PenRead::Decoded(p), Default::default(), Surface::Canvas, 3, &[], edges);
        life.pump_after(After { lost: true, ..Default::default() });
        assert_eq!(life.lost_strokes(), 0);
        settle(&mut life);
        let (tag, saved, _) = frame(&mut life);
        assert_eq!(saved, [expected]);
        paint(&mut life, tag, false);
        for (action, n) in [(History::Undo, 0), (History::Redo, 1)] {
            assert!(life.history(action));
            settle(&mut life);
            let (tag, ink, _) = frame(&mut life);
            assert_eq!(ink, saved[..n]);
            paint(&mut life, tag, false);
        }
        quit(life, owner);
        let (mut reopened, owner, _) = open(&t.path());
        assert_eq!(frame(&mut reopened).1, saved);
        quit(reopened, owner);
    }
}
