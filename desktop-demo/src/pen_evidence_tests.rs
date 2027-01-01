// Included in the prior pump trace module; uses the same bounded Fake and Trace fixtures.

#[test]
fn gp16_missing_counter_does_not_drop_the_watermark() {
    let mut t = Trace::new();
    t.paint();
    t.event(pen(Kind::Down, 10, 10, 100));
    t.event(pen(Kind::Move, 11, 11, 0));
    t.event(pen(Kind::Up, 12, 12, 90));
    assert!(t.life.pending().is_none() && t.life.preview().is_none());
    assert_eq!(t.life.loss_reason(), Some(Loss::PenEvidence));
    assert!(t.life.transport().submitted.is_empty());
    t.event(pen(Kind::Down, 13, 13, 95));
    assert!(t.life.bound().is_none());
    // Failed UP did not advance either the native timestamp or its retained count.
    t.event(pen(Kind::Down, 14, 11, 101));
    t.event(pen(Kind::Up, 15, 12, 102));
    assert_eq!(samples(&t.life).len(), 1);
    assert_eq!(t.life.loss_reason(), Some(Loss::PenEvidence));
    assert_eq!(t.life.transport().submitted.len(), 1);
}

#[test]
fn gp16_pen_queue_progress_alone_is_not_terminal_evidence() {
    let mut t = Trace::new();
    t.paint();
    t.event(pen(Kind::Down, 10, 10, 100));
    t.event(pen(Kind::Move, 11, 11, 101));
    t.event(pen(Kind::Up, 12, 11, 101));
    assert!(t.life.pending().is_none() && t.life.preview().is_none());
    assert!(t.life.transport().submitted.is_empty());
    assert_eq!(t.life.loss_reason(), Some(Loss::PenEvidence));
    t.turn(Before { close: true, ..Before::default() }, None, After::default());
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
}

#[test]
fn pen_terminal_needs_two_comparable_counts_or_new_native_ms() {
    for (down, movement, up, native_up, accepted) in [
        (100, 0, 101, 11, true), // retained 100, newer comparable 101 with tied native ms
        (0, 0, 101, 11, false), // first reported count alone is not progression
        (0, 0, 101, 12, true), // new native ms supplies evidence
        (100, 101, 0, 12, true), // absent terminal count in non-reset domain; new native ms
        (100, 0, 100, 11, false), // prior nonzero still tied
    ] {
        let mut t = Trace::new();
        t.paint();
        t.event(pen(Kind::Down, 10, 10, down));
        t.event(pen(Kind::Move, 11, 11, movement));
        t.event(pen(Kind::Up, 12, native_up, up));
        assert_eq!(t.life.pending().is_some(), accepted, "counts {down}:{movement}:{up}; terminal time {native_up}");
        assert_eq!(t.life.transport().submitted.len(), usize::from(accepted));
    }
}

#[test]
fn stale_and_foreign_pen_tails_do_not_poison_bound_or_orphan_evidence() {
    let mut t = Trace::new();
    t.paint();
    t.event(pen(Kind::Down, 10, 10, 100));
    // Same ID but queue-proven old, then same physical handle but another pointer ID.
    t.event(pen(Kind::Up, 9, 900, 9000));
    let old_id = Device::Pen { id: 51, native_device: 90 };
    t.event(Packet { device: old_id, ..pen(Kind::Up, 999, 999, 9001) });
    t.event(pen(Kind::Move, 11, 11, 0));
    t.event(pen(Kind::Up, 12, 11, 101));
    let a = t.life.pending().unwrap().ticket;
    t.ack(Ack::Offer(a, Disposition::Adopted));
    t.turn(Before::default(), None, After::default());
    t.paint();
    // Even in the gap between contacts, unrelated pointer IDs cannot advance the old device mark.
    t.event(Packet { device: old_id, ..pen(Kind::Up, 999, 999, 9002) });
    t.event(pen(Kind::Down, 13, 12, 102));
    t.event(pen(Kind::Up, 14, 13, 103));
    assert_eq!(t.life.transport().submitted.len(), 2);
    assert!(!t.life.loss_needs_ack());
}

#[test]
fn post_reset_requires_retained_comparable_counter_and_normal_wrap_can_finish() {
    let mut t = Trace::new();
    t.paint();
    t.event(pen(Kind::Down, 1, 900, 100));
    t.turn(Before { lost: true, ..Before::default() }, None, After::default());
    t.event(pen(Kind::Down, 2, 5, 101));
    t.event(pen(Kind::Move, 3, 6, 102));
    t.event(pen(Kind::Up, 4, 7, 0));
    assert!(t.life.pending().is_none());
    t.event(pen(Kind::Down, 5, 8, 103));
    t.event(pen(Kind::Up, 6, 8, 104));
    assert_eq!(samples(&t.life).len(), 1);
    let mut wrap = Trace::new();
    wrap.paint();
    wrap.event(pen(Kind::Down, u32::MAX - 2, u32::MAX - 2, 0));
    wrap.event(pen(Kind::Move, u32::MAX, u32::MAX, 0));
    wrap.event(pen(Kind::Up, 1, 1, 0));
    assert_eq!(samples(&wrap.life).len(), 2);
}

fn tagged(t: &mut Trace, msg: PenMessage, outcome: PenRead, nested_loss: bool) {
    t.life.pump_before(Before::default());
    if nested_loss { t.life.during_dispatch(false, true); }
    t.life.pen_retrieved(msg, outcome);
    t.life.pump_after(After::default());
}
fn envelope(kind: Kind, queued_ms: u32) -> PenMessage { PenMessage { id: 8, kind, queued_ms } }

#[test]
fn failed_retrieved_down_is_visible_and_fenced_with_earlier_accepted_custody() {
    for (earlier, failure) in [(false, PenFailure::TypeUnverified), (true, PenFailure::DetailsUnavailable), (true, PenFailure::ClientMapping)] {
        let mut t = Trace::new();
        let a = earlier.then(|| t.completed_a());
        if let Some(ticket) = a { t.ack(Ack::Offer(ticket, Disposition::Adopted)); }
        // Preflight can deliver A immediately before the exact failed B outcome.
        tagged(&mut t, envelope(Kind::Down, 40), PenRead::Failed(failure), false);
        assert_eq!(t.life.accepted().next(), a);
        assert_eq!(t.life.missed(), Some(Missed::PenUnreadable(failure)));
        assert!(t.life.pending().is_none() && t.life.bound().is_none() && !t.life.loss_needs_ack());
        t.paint();
        for queue in [39, 40] {
            tagged(&mut t, envelope(Kind::Down, queue), PenRead::Failed(failure), false);
            tagged(&mut t, envelope(Kind::Down, queue), PenRead::Decoded(pen(Kind::Down, queue, queue, 201)), false);
            assert!(t.life.bound().is_none());
            assert_eq!(t.life.missed(), Some(Missed::PenUnreadable(failure)));
        }
        // Reused ID after failed Down: old tails can retire only queue metadata, not huge native stamps.
        tagged(&mut t, envelope(Kind::Up, 41), PenRead::Decoded(pen(Kind::Up, 41, 990, 9999)), false);
        assert_eq!(t.life.missed(), Some(Missed::PenUnreadable(failure)));
        assert!(t.life.pending().is_none());
        tagged(&mut t, envelope(Kind::Down, 42), PenRead::Decoded(pen(Kind::Down, 42, 42, 202)), false);
        assert!(t.life.bound().is_some());
        assert_eq!(t.life.missed(), None);
        assert_eq!(t.life.accepted().next(), a);
    }
}

#[test]
fn decoded_unverified_focus_does_not_authorize_reused_id_tail_clocks() {
    let mut t = Trace::new();
    let a = t.completed_a();
    t.ack(Ack::Offer(a, Disposition::Adopted));
    t.turn(Before::default(), None, After::default());
    t.paint();
    let unverified = Packet { verified_start: false, ..pen(Kind::Down, 40, 40, 200) };
    tagged(&mut t, envelope(Kind::Down, 40), PenRead::Decoded(unverified), false);
    assert_eq!(t.life.missed(), Some(Missed::CaptureUnverified));
    tagged(&mut t, envelope(Kind::Up, 41), PenRead::Decoded(pen(Kind::Up, 41, 990, 9999)), false);
    assert!(t.life.pending().is_none());
    tagged(&mut t, envelope(Kind::Down, 42), PenRead::Decoded(pen(Kind::Down, 42, 42, 202)), false);
    assert!(t.life.bound().is_some());
    assert_eq!(t.life.accepted().next(), Some(a));
}

#[test]
fn older_unreadable_down_does_not_rewind_or_lend_native_tail_evidence() {
    let mut t = Trace::new();
    let a = t.completed_a();
    t.ack(Ack::Offer(a, Disposition::Adopted));
    t.turn(Before::default(), None, After::default());
    t.paint();
    // Queue fence is 2. A failed older Down must not allow same-fence starts or its reused-ID tail.
    tagged(&mut t, envelope(Kind::Down, 1), PenRead::Failed(PenFailure::TypeUnverified), false);
    tagged(&mut t, envelope(Kind::Down, 2), PenRead::Decoded(pen(Kind::Down, 2, 24, 200)), false);
    assert!(t.life.bound().is_none());
    tagged(&mut t, envelope(Kind::Up, 3), PenRead::Decoded(pen(Kind::Up, 3, 990, 9999)), false);
    tagged(&mut t, envelope(Kind::Down, 4), PenRead::Decoded(pen(Kind::Down, 4, 25, 201)), false);
    assert!(t.life.bound().is_some());
    assert_eq!(t.life.accepted().next(), Some(a));
}

#[test]
fn known_nonpen_and_hover_do_not_invent_or_retire_a_failed_down() {
    let mut t = Trace::new();
    t.paint();
    tagged(&mut t, envelope(Kind::Down, 50), PenRead::KnownNonPen, false);
    let hover = Packet { point: None, ..pen(Kind::Move, 50, 50, 200) };
    tagged(&mut t, envelope(Kind::Move, 50), PenRead::Decoded(hover), false);
    assert!(t.life.bound().is_none() && t.life.missed().is_none());
    tagged(&mut t, envelope(Kind::Down, 50), PenRead::Decoded(pen(Kind::Down, 50, 50, 201)), false);
    assert!(t.life.bound().is_some());
}

#[test]
fn nested_loss_precedes_typed_read_and_does_not_erase_failed_down_notice() {
    let mut t = Trace::new();
    t.paint();
    tagged(&mut t, envelope(Kind::Down, 10), PenRead::Decoded(pen(Kind::Down, 10, 10, 100)), false);
    tagged(&mut t, envelope(Kind::Up, 11), PenRead::Decoded(pen(Kind::Up, 11, 11, 101)), true);
    assert!(t.life.pending().is_none() && t.life.loss_needs_ack());
    tagged(&mut t, envelope(Kind::Down, 12), PenRead::Failed(PenFailure::TypeUnverified), true);
    assert_eq!(t.life.missed(), Some(Missed::PenUnreadable(PenFailure::TypeUnverified)));
    assert!(t.life.loss_needs_ack());
}

fn probe(t: &mut Trace, raster: u64) -> (PaintTag, PaintProbe) {
    let tag = PaintTag { generation: t.render(), raster };
    (tag, PaintProbe { receipt: Some(tag), front: Some(tag), damaged: false })
}

#[test]
fn matching_receipt_survives_loss_dispatch_and_restarts_safely() {
    let mut t = Trace::new();
    t.paint();
    t.event(pen(Kind::Down, 1, 1, 100));
    // Simulate a new desired frame becoming available while a contact had been live.
    t.life.invalidate();
    let (tag, observed) = probe(&mut t, 3);
    t.life.pump_before(Before { lost: true, ..Before::default() });
    assert_eq!(t.life.presentation_before(observed), ReceiptAction::Keep);
    assert!(!t.life.is_current());
    t.life.packet(pen(Kind::Up, 2, 2, 101));
    t.life.pump_after(After::default());
    assert!(t.life.pending().is_none() && t.life.loss_needs_ack());
    tagged(&mut t, envelope(Kind::Down, 3), PenRead::Failed(PenFailure::DetailsUnavailable), false);
    t.life.pump_before(Before::default());
    t.life.presentation_before(observed);
    assert!(t.life.is_current());
    assert_eq!(t.life.presentation_after(observed), ReceiptAction::Retire(tag));
    t.life.pump_after(After::default());
    assert!(t.life.is_current() && t.life.loss_needs_ack());
    assert_eq!(t.life.missed(), Some(Missed::PenUnreadable(PenFailure::DetailsUnavailable)));
    t.event(pen(Kind::Down, 4, 4, 102));
    assert!(t.life.bound().is_some());
}

#[test]
fn nested_loss_rolls_back_provisional_readiness_and_keeps_good_receipt() {
    let mut t = Trace::new();
    let (tag, observed) = probe(&mut t, 1);
    t.life.pump_before(Before::default());
    t.life.presentation_before(observed);
    t.life.packet(pen(Kind::Down, 10, 10, 100));
    assert!(t.life.is_current() && t.life.bound().is_some());
    t.life.during_dispatch(false, true);
    assert!(!t.life.is_current() && t.life.bound().is_none());
    assert_eq!(t.life.presentation_after(observed), ReceiptAction::Keep);
    t.life.pump_after(After::default());
    assert!(!t.life.is_current() && t.life.loss_needs_ack());
    t.life.pump_before(Before::default());
    t.life.presentation_before(observed);
    assert_eq!(t.life.presentation_after(observed), ReceiptAction::Retire(tag));
    t.life.pump_after(After::default());
    assert!(t.life.is_current() && t.life.loss_needs_ack());
}

#[test]
fn damaged_replaced_or_invalidated_frame_cannot_reuse_old_receipt() {
    let mut t = Trace::new();
    let (tag, observed) = probe(&mut t, 1);
    t.life.pump_before(Before::default());
    t.life.presentation_before(observed);
    assert_eq!(t.life.presentation_after(PaintProbe { damaged: true, ..observed }), ReceiptAction::Retire(tag));
    t.life.pump_after(After::default());
    assert!(!t.life.is_current());
    let replacement = PaintTag { raster: 2, ..tag };
    t.life.pump_before(Before::default());
    let old = PaintProbe { front: Some(replacement), ..observed };
    assert_eq!(t.life.presentation_before(old), ReceiptAction::Retire(tag));
    assert!(!t.life.is_current());
    let new = PaintProbe { front: Some(replacement), receipt: Some(replacement), damaged: false };
    t.life.presentation_before(new);
    t.life.during_dispatch(false, true); // Same shared signal as resize or presentation failure.
    t.life.resize_or_presentation_lost();
    assert_eq!(t.life.presentation_after(new), ReceiptAction::Retire(replacement));
    t.life.pump_after(After::default());
    t.life.pump_before(Before::default());
    assert_eq!(t.life.presentation_before(new), ReceiptAction::Retire(replacement));
    assert!(!t.life.is_current());
    let (fresh_tag, fresh) = probe(&mut t, 3);
    t.life.presentation_before(fresh);
    assert_eq!(t.life.presentation_after(fresh), ReceiptAction::Retire(fresh_tag));
    t.life.pump_after(After::default());
    assert!(t.life.is_current());
}

// Synthetic packet records, not injected input. Use the same portable mapping,
// optional-batch head guard, canvas translation and lifecycle as the shell.
mod precision397 {
    use super::*;
    use crate::demo_lifecycle::precise_pen::{Basis, HistoryOffsets, Offset, RawPosition, Rect, Start};
    use crate::demo_ui::{Geometry, Metrics};
    use crate::ink::Stroke;
    use nightink::model::{decode_ink, encode_ink, Item};

    const EPOCH: u64 = 10;
    const DEVICE: Rect = Rect { left: 100, top: -50, right: 100_100, bottom: 59_950 };
    const DISPLAY: Rect = Rect { left: -1000, top: -200, right: 0, bottom: 400 };
    fn basis() -> Basis { Basis::new(PEN, EPOCH, DEVICE, DISPLAY).unwrap() }
    fn geom() -> Geometry { Geometry::new(Metrics::new(96), 1200, 900).unwrap() }
    fn life() -> Life<Fake> {
        let mut life = Life::new(SCOPE, Viewport::new(1., 0.).unwrap(), Fake::default());
        life.show(1);
        life
    }

    fn record(g: Geometry, x: f64, y: f64, kind: Kind, time: u32) -> (Packet, RawPosition) {
        let client = [x + f64::from(g.canvas.x), y + f64::from(g.canvas.y)];
        // Client origin located at (-900, -150) on the negative-origin display.
        let relative = [client[0] + 100., client[1] + 50.];
        let screen = [client[0] - 900., client[1] - 150.].map(|v| v.round() as i32);
        let raw = RawPosition {
            himetric: [(relative[0] * 100.).round() as i32 + DEVICE.left, (relative[1] * 100.).round() as i32 + DEVICE.top],
            raw_pixel: screen, pixel: screen,
        };
        let p = Packet { point: Some(ViewSample { x: f64::from(screen[0] + 900), y: f64::from(screen[1] + 150), pressure: 0.4 }),
            verified_start: kind == Kind::Down, ..pen(kind, time, time, u64::from(time) + 10) };
        (p, raw)
    }

    fn offer(life: &mut Life<Fake>, g: Geometry, mut p: Packet, surface: Surface,
        start: Option<Start>, tail: Option<Offset>, history: &mut [Packet], offsets: Option<HistoryOffsets>) {
        life.begin_dispatch(false, false);
        let mut edges = life.map_canvas(g, &mut p, history);
        edges.precise_start = start;
        edges.precise_tail = tail;
        edges.precise_history = offsets.as_ref();
        life.pen_batch_on(envelope(p.kind, p.queued_ms), PenRead::Decoded(p), Default::default(),
            surface, history.len().max(1) as u32, history, edges);
        life.end_dispatch(false, false);
        life.drive();
    }

    fn start(raw: RawPosition) -> Start {
        Start { basis: basis(), offset: basis().offset(PEN, EPOCH, raw).unwrap() }
    }
    fn lift(life: &mut Life<Fake>, g: Geometry, time: u32) {
        offer(life, g, pen(Kind::Up, time, time, u64::from(time) + 10), Surface::Canvas, None, None, &mut [], None);
    }
    fn pending(life: &Life<Fake>) -> Stroke {
        let Edit::Ink(s) = &life.pending().unwrap().edit else { panic!("expected whole ink") };
        s.clone()
    }

    #[test]
    fn pen_precision_mapping_rejects_stale_device_and_bad_rectangles() {
        let g = geom();
        let (p, raw) = record(g, 14.27, 21.63, Kind::Down, 1);
        let q = basis().offset(PEN, EPOCH, raw).unwrap().apply(p.point.unwrap());
        assert!((q.x - f64::from(g.canvas.x) - 14.27).abs() < 1e-10);
        assert!((q.y - f64::from(g.canvas.y) - 21.63).abs() < 1e-10);
        assert!(basis().offset(PEN, EPOCH + 1, raw).is_none());
        for device in [Device::Pen { id: 9, native_device: 90 }, Device::Pen { id: 8, native_device: 91 }, Device::Mouse] {
            assert!(basis().offset(device, EPOCH, raw).is_none());
        }
        assert!(Basis::new(PEN, EPOCH, Rect { right: DEVICE.left, ..DEVICE }, DISPLAY).is_none());
        assert!(Basis::new(PEN, EPOCH, DEVICE, Rect { bottom: DISPLAY.top - 1, ..DISPLAY }).is_none());
        let remapped = Rect { left: -200, top: -1000, right: 400, bottom: 0 };
        assert!(Basis::new(PEN, EPOCH, DEVICE, remapped).unwrap().offset(PEN, EPOCH, raw).is_none());
        assert!(basis().offset(PEN, EPOCH, RawPosition { pixel: [raw.pixel[0] + 5, raw.pixel[1]], ..raw }).is_none());
    }

    fn ideal_y(x: f64) -> f64 {
        let t = x - 12.;
        12.19 + 0.16 * t + 0.003 * t * t
    }

    fn curve(precise: bool) -> (Stroke, Stroke) {
        let g = geom();
        let mut life = life();
        for i in 0..=60 {
            let x = 12. + f64::from(i) * 0.8;
            let kind = if i == 0 { Kind::Down } else { Kind::Move };
            let (p, raw) = record(g, x, ideal_y(x), kind, i + 1);
            let initial = (precise && i == 0).then(|| start(raw));
            let tail = life.pen_precision(8).and_then(|b| b.offset(p.device, EPOCH, raw));
            offer(&mut life, g, p, Surface::Canvas, initial, tail, &mut [], None);
        }
        let live = life.preview().unwrap().clone();
        lift(&mut life, g, 62);
        assert_eq!(life.transport().submitted.len(), 1);
        (live, pending(&life))
    }

    fn reopened(stroke: &Stroke) -> Stroke {
        let item = Item::ink(1, 1, stroke.clone());
        decode_ink(&encode_ink(item.stroke().unwrap())).unwrap()
    }

    // Also called by an optional private proof test to export the renderer's BGRX
    // bitmap. No picture files or paint changes during the regular test suite.
    pub(super) fn zoomed_curve_picture(stroke: &Stroke, live: bool) -> Renderer {
        let mut r = Renderer::default();
        let view = Viewport::with_offset(12., 9., 9.).unwrap();
        if live { r.render(650, 310, view, &[], Some(stroke)).unwrap(); }
        else { r.render(650, 310, view, &[stroke], None).unwrap(); }
        r
    }

    pub(super) fn zoomed_curve_comparison() -> (Renderer, Renderer) {
        let (_, pixel) = curve(false);
        let (_, precise) = curve(true);
        (zoomed_curve_picture(&reopened(&pixel), false), zoomed_curve_picture(&reopened(&precise), false))
    }

    #[test]
    fn pen_precision_curve_reduces_capture_error_and_survives_ink_v1() {
        let (live, actual) = curve(true);
        let (_, old) = curve(false);
        assert_eq!(live.samples, actual.samples);
        assert_eq!(live.samples.len(), old.samples.len());
        let saved = reopened(&actual);
        assert_eq!(saved.samples.len(), live.samples.len());
        let error = |stroke: &Stroke| stroke.samples.iter().map(|p|
            (f64::from(p.y) - ideal_y(f64::from(p.x))).abs()).fold(0., f64::max);
        assert!(error(&old) > 0.4);
        assert!(error(&actual) < 0.006);
        assert!(error(&saved) < 0.009);
        assert!(actual.samples.iter().zip(&saved.samples).all(|(a, b)|
            (a.x - b.x).abs() <= 1. / 512. && (a.y - b.y).abs() <= 1. / 512. && (a.p - b.p).abs() <= 1. / 2048.));
        let live_pixels = zoomed_curve_picture(&live, true);
        let held = zoomed_curve_picture(&actual, true);
        assert!(live_pixels.front().unwrap().bytes() == held.front().unwrap().bytes());
        // As in the bridge, Item::ink canonicalizes the lift before the
        // committed raster sees it. render() itself never rewrites pen input.
        let item = Item::ink(1, 1, actual.clone());
        assert_eq!(item.stroke(), Some(&saved));
        let committing = zoomed_curve_picture(item.stroke().unwrap(), false);
        let reopened = zoomed_curve_picture(&saved, false);
        assert!(committing.front().unwrap().bytes() == reopened.front().unwrap().bytes());
        let (legacy, improved) = zoomed_curve_comparison();
        assert!(legacy.front().unwrap().bytes() != improved.front().unwrap().bytes());
    }

    #[test]
    fn pen_precision_translates_canvas_once_before_signed_page_conversion() {
        let g = geom();
        let view = Viewport::with_offset(2., -30., -40.).unwrap();
        let mut life = Life::new(SCOPE, view, Fake::default());
        life.show(1);
        let (p, a) = record(g, 14.26, 21.62, Kind::Down, 1);
        offer(&mut life, g, p, Surface::Canvas, Some(start(a)), None, &mut [], None);
        lift(&mut life, g, 2);
        let q = samples(&life)[0];
        assert!((q.x + 22.87).abs() < 0.00001 && (q.y + 29.19).abs() < 0.00001);
        assert_eq!(q.p, p.point.unwrap().pressure);
    }

    #[test]
    fn pen_precision_history_uses_the_same_curve_and_exact_head() {
        let g = geom();
        let (down, a) = record(g, 13.2, 14.4, Kind::Down, 1);
        let (mut middle, b) = record(g, 16.3, 17.67, Kind::Move, 2);
        middle.point.as_mut().unwrap().pressure = 0.6; // A real pressure change is not thinned.
        let (latest, c) = record(g, 18.88, 16.16, Kind::Move, 3);
        let live = basis().offset(PEN, EPOCH, c).unwrap();
        let q = basis().offset(PEN, EPOCH, b).unwrap();
        let mut direct = life();
        offer(&mut direct, g, down, Surface::Canvas, Some(start(a)), None, &mut [], None);
        offer(&mut direct, g, middle, Surface::Canvas, None, Some(q), &mut [], None);
        offer(&mut direct, g, latest, Surface::Canvas, None, Some(live), &mut [], None);
        let mut batch = life();
        offer(&mut batch, g, down, Surface::Canvas, Some(start(a)), None, &mut [], None);
        let bound = batch.pen_precision(8).unwrap();
        for (head, raw) in [(latest, b), (Packet { counter: 1, ..latest }, c)] {
            let mut offsets = HistoryOffsets::new();
            assert_eq!(offsets.record(bound, EPOCH, head, raw, latest, live), head);
            assert!(!offsets.complete(1));
        }
        let mut offsets = HistoryOffsets::new();
        let mut packets = [latest, Packet { queued_ms: latest.queued_ms, ..middle }];
        offsets.record(bound, EPOCH, packets[0], c, latest, live);
        offsets.record(bound, EPOCH, packets[1], b, latest, live);
        offer(&mut batch, g, latest, Surface::Canvas, None, Some(live), &mut packets, Some(offsets));
        assert_eq!(batch.preview().unwrap().samples.len(), 3); // No duplicate live head.
        assert_eq!(batch.preview().unwrap().samples, direct.preview().unwrap().samples);
        lift(&mut batch, g, 4);
        lift(&mut direct, g, 4);
        assert_eq!(samples(&batch), samples(&direct));
    }

    #[test]
    fn pen_precision_live_remap_replays_ordinary_positions_and_keeps_writing() {
        let g = geom();
        let (down, a) = record(g, 15.28, 16.58, Kind::Down, 1);
        let (first, b) = record(g, 18.37, 17.13, Kind::Move, 2);
        let (bad, c) = record(g, 22.48, 21.1, Kind::Move, 3);
        let (later, d) = record(g, 25.21, 22.81, Kind::Move, 4);
        let mut pixel = life();
        offer(&mut pixel, g, down, Surface::Canvas, None, None, &mut [], None);
        assert!(pixel.pen_precision(8).is_none());
        offer(&mut pixel, g, first, Surface::Canvas, None, basis().offset(PEN, EPOCH, b), &mut [], None);
        lift(&mut pixel, g, 3);
        assert_eq!(samples(&pixel).iter().map(|p| (p.x, p.y)).collect::<Vec<_>>(), [(15., 17.), (18., 17.)]);

        let mut precise = life();
        offer(&mut precise, g, down, Surface::Canvas, Some(start(a)), None, &mut [], None);
        let bound = precise.pen_precision(8).unwrap();
        offer(&mut precise, g, first, Surface::Canvas, None, bound.offset(PEN, EPOCH, b), &mut [], None);
        let prefix = precise.preview().unwrap().samples.clone();
        let duplicate = RawPosition { himetric: [b.himetric[0] + 10, b.himetric[1]], ..b };
        let other_delta = bound.offset(PEN, EPOCH, duplicate).unwrap();
        assert!(Some(other_delta) != bound.offset(PEN, EPOCH, b));
        offer(&mut precise, g, first, Surface::Canvas, None, Some(other_delta), &mut [], None);
        assert_eq!(precise.preview().unwrap().samples, prefix); // No new native occurrence.
        let foreign = Packet { device: Device::Pen { id: 8, native_device: 91 }, ..bad };
        assert!(bound.offset(foreign.device, EPOCH, c).is_none());
        offer(&mut precise, g, foreign, Surface::Canvas, None, None, &mut [], None);
        assert!(precise.pen_precision(8).is_some());
        offer(&mut precise, g, bad, Surface::Canvas, None, bound.offset(PEN, EPOCH + 1, c), &mut [], None);
        assert!(precise.pen_precision(8).is_none());
        offer(&mut precise, g, later, Surface::Canvas, None, bound.offset(PEN, EPOCH, d), &mut [], None);
        let fallback = precise.preview().unwrap().samples.clone();
        assert_eq!(fallback.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>(),
            [(15., 17.), (18., 17.), (22., 21.), (25., 23.)]);
        assert!(precise.transport().submitted.is_empty());
        lift(&mut precise, g, 5);
        assert_eq!(samples(&precise), fallback);
        assert_eq!(precise.transport().submitted.len(), 1);
    }

    #[test]
    fn pen_precision_optional_geometry_cannot_truncate_a_remapped_contact() {
        let g = geom();
        let mut precise = life();
        let mut pixel = life();
        let (down, a) = record(g, 14.19, 16.81, Kind::Down, 1);
        let (mut middle, b) = record(g, 16.9, 20.25, Kind::Move, 2);
        middle.point.as_mut().unwrap().pressure = 0.65;
        let (latest, c) = record(g, 20.7, 16.1, Kind::Move, 3);
        offer(&mut precise, g, down, Surface::Canvas, Some(start(a)), None, &mut [], None);
        offer(&mut pixel, g, down, Surface::Canvas, None, None, &mut [], None);
        let bound = precise.pen_precision(8).unwrap();
        let tail = bound.offset(PEN, EPOCH, c).unwrap();
        let mut offsets = HistoryOffsets::new();
        let mut packets = [latest, Packet { queued_ms: latest.queued_ms, ..middle }];
        let mut pixel_packets = packets;
        offsets.record(bound, EPOCH, packets[0], c, latest, tail);
        offsets.record(bound, EPOCH, packets[1], b, latest, tail);
        offer(&mut precise, g, latest, Surface::Canvas, None, Some(tail), &mut packets, Some(offsets));
        offer(&mut pixel, g, latest, Surface::Canvas, None, None, &mut pixel_packets, None);
        assert_eq!(precise.preview().unwrap().samples.len(), 3);
        let (next, _) = record(g, 23.17, 16.7, Kind::Move, 4);
        offer(&mut precise, g, next, Surface::Canvas, None, None, &mut [], None);
        offer(&mut pixel, g, next, Surface::Canvas, None, None, &mut [], None);
        let expected = &pixel.preview().unwrap().samples;
        assert_eq!(expected.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>(),
            [(14., 17.), (17., 20.), (21., 16.), (23., 17.)]);
        assert_eq!(&precise.preview().unwrap().samples, expected);
        lift(&mut precise, g, 5);
        assert_eq!(&pending(&precise).samples, expected);
        assert_eq!(precise.transport().submitted.len(), 1);
    }

    #[test]
    fn pen_precision_single_himetric_mismatch_keeps_exit_before_reentry() {
        let g = geom();
        let right = f64::from(g.canvas.w);
        let (down, a) = record(g, right - 12.3, 19.7, Kind::Down, 1);
        let (mut inside, b) = record(g, right - 2.2, 25.2, Kind::Move, 2);
        inside.point.as_mut().unwrap().pressure = 0.67;
        let (outside, c) = record(g, right + 4.3, 28.1, Kind::Move, 3);
        let (reentry, d) = record(g, right - 10.4, 33.2, Kind::Move, 4);
        let packets = [reentry, outside, inside].map(|p| Packet { queued_ms: reentry.queued_ms, ..p });
        // Exactly one mismatch in each trace: the chronological last inside
        // sample or the authoritative head. Neither can hide the raw exit.
        for mismatch in [2, 0] {
            let mut life = life();
            offer(&mut life, g, down, Surface::Canvas, Some(start(a)), None, &mut [], None);
            let bound = life.pen_precision(8).unwrap();
            let mut raw = [d, c, b];
            raw[mismatch].himetric[0] += 300;
            assert_eq!(raw.iter().filter(|&&q| bound.offset(PEN, EPOCH, q).is_none()).count(), 1);
            let tail = bound.offset(PEN, EPOCH, raw[0]);
            let mut offsets = tail.map(|_| HistoryOffsets::new());
            let mut history = crate::demo_lifecycle::read_pen_history(3, |buf: &mut [usize]| {
                buf[..3].copy_from_slice(&[0, 1, 2]);
                Some(3)
            }, |i| {
                let p = packets[i];
                Some(if let (Some(offsets), Some(live)) = (&mut offsets, tail) {
                    offsets.record(bound, EPOCH, p, raw[i], reentry, live)
                } else { p })
            });
            assert_eq!(history.as_slice(), packets.as_slice());
            assert!(offsets.as_ref().is_none_or(|o| !o.complete(history.len())));
            offer(&mut life, g, reentry, Surface::Canvas, None, tail, &mut history, offsets);
            assert!(life.bound().is_none());
            assert_eq!(samples(&life).iter().map(|p| (p.x, p.y, p.p)).collect::<Vec<_>>(),
                [(right as f32 - 12., 20., 0.4), (right as f32 - 2., 25., 0.67)]);
            lift(&mut life, g, 5);
            assert_eq!(life.transport().submitted.len(), 1);
        }
    }

    #[test]
    fn pen_precision_does_not_change_control_or_raw_edge_decisions() {
        let g = geom();
        let mut life = life();
        let (p, a) = record(g, 16.14, 17.51, Kind::Down, 1);
        offer(&mut life, g, p, Surface::Controls(None), Some(start(a)), None, &mut [], None);
        assert!(life.pen_precision(8).is_none() && life.preview().is_none());
        let edge = f64::from(g.canvas.w);
        let (p, a) = record(g, edge - 5.3, 19.66, Kind::Down, 2);
        offer(&mut life, g, p, Surface::Canvas, Some(start(a)), None, &mut [], None);
        let prefix = life.preview().unwrap().samples.clone();
        let (p, b) = record(g, edge - 0.42, 23.8, Kind::Move, 3);
        assert_eq!(p.point.unwrap().x, f64::from(g.canvas.x + g.canvas.w));
        let tail = life.pen_precision(8).unwrap().offset(PEN, EPOCH, b).unwrap();
        assert!(tail.apply(p.point.unwrap()).x < p.point.unwrap().x);
        offer(&mut life, g, p, Surface::Canvas, None, Some(tail), &mut [], None);
        assert_eq!(samples(&life), prefix);
        assert!(life.bound().is_none());
    }
}
