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
