// Synthetic lifecycle traces; these are neither WndProc calls nor input injection.
fn occurrence_ready_after_a(t: &mut Trace) -> Ticket {
    let a = t.completed_a();
    t.ack(Ack::Offer(a, Disposition::Adopted));
    t.turn(Before::default(), None, After::default());
    t.paint();
    a
}

#[test]
fn occurrence_tied_terminal_cannot_borrow_prior_physical_floor() {
    for (prior, id) in [(false, 8), (true, 8), (true, 19)] {
        let mut t = Trace::new();
        let a = if prior { Some(occurrence_ready_after_a(&mut t)) } else { t.paint(); None };
        let device = Device::Pen { id, native_device: 90 };
        t.event(Packet { device, ..pen(Kind::Down, 3, 23, 0) });
        assert_eq!(t.life.bound(), Some(device));
        t.event(Packet { device, ..pen(Kind::Up, 4, 23, 102) });
        assert!(t.life.pending().is_none() && t.life.preview().is_none(), "prior={prior}, id={id}");
        assert_eq!(t.life.loss_reason(), Some(Loss::PenEvidence));
        assert_eq!(t.life.transport().submitted, a.into_iter().collect::<Vec<_>>());
        assert_eq!(t.life.accepted().next(), a);
    }
}

#[test]
fn occurrence_accepted_move_establishes_its_first_counter_but_floor_still_guards() {
    for (movement, up, expected) in [(102, 103, true), (102, 102, false), (100, 103, false)] {
        let mut t = Trace::new();
        let a = occurrence_ready_after_a(&mut t);
        t.event(pen(Kind::Down, 3, 23, 0));
        t.event(pen(Kind::Move, 4, 24, movement));
        assert_eq!(t.life.bound().is_some(), movement >= 101);
        t.event(pen(Kind::Up, 5, 24, up));
        assert_eq!(t.life.pending().is_some(), expected);
        assert_eq!(t.life.transport().submitted.len(), if expected { 2 } else { 1 });
        assert_eq!(t.life.accepted().next(), Some(a));
    }
}

#[test]
fn occurrence_older_equal_newer_unverified_down_warns() {
    for queue in [1, 2, 3] {
        let mut t = Trace::new();
        let a = occurrence_ready_after_a(&mut t);
        let decoded = Packet { verified_start: false, ..pen(Kind::Down, queue, 23, 102) };
        tagged(&mut t, envelope(Kind::Down, queue), PenRead::Decoded(decoded), false);
        assert_eq!(t.life.missed(), Some(Missed::CaptureUnverified), "queue={queue}");
        assert!(t.life.bound().is_none());
        tagged(&mut t, envelope(Kind::Up, 4), PenRead::Decoded(pen(Kind::Up, 4, 990, 9999)), false);
        assert_eq!(t.life.missed(), Some(Missed::CaptureUnverified));
        assert!(t.life.pending().is_none());
        tagged(&mut t, envelope(Kind::Down, 5), PenRead::Decoded(pen(Kind::Down, 5, 25, 103)), false);
        assert_eq!(t.life.bound(), Some(PEN));
        assert_eq!(t.life.missed(), None);
        assert_eq!(t.life.accepted().next(), Some(a));
        assert_eq!(t.life.transport().submitted, [a]);
    }
}

#[test]
fn occurrence_focused_queue_rejection_and_orphan_preserve_queue_but_not_native_clocks() {
    for queue in [1, 2] {
        let mut t = Trace::new();
        let a = t.completed_a();
        // A's acceptance preflight precedes the rejected focused B in this same dispatch.
        t.ack(Ack::Offer(a, Disposition::Adopted));
        tagged(&mut t, envelope(Kind::Down, queue), PenRead::Decoded(pen(Kind::Down, queue, 23, 102)), false);
        assert_eq!(t.life.missed(), Some(Missed::ClockUnverified));
        assert_eq!(t.life.accepted().next(), Some(a));
        t.paint();
        assert_eq!(t.life.missed(), Some(Missed::ClockUnverified));
        tagged(&mut t, envelope(Kind::Up, 4), PenRead::Decoded(pen(Kind::Up, 4, 990, 9999)), false);
        t.event(pen(Kind::Down, 4, 25, 103)); // Queue tie must still block.
        assert!(t.life.bound().is_none());
        t.event(pen(Kind::Down, 5, 25, 103));
        assert_eq!(t.life.bound(), Some(PEN));
        assert_eq!(t.life.transport().submitted, [a]);
    }
}

#[test]
fn occurrence_interleaved_other_pen_and_cancel_cannot_enable_late_orphan() {
    let mut t = Trace::new();
    let a = occurrence_ready_after_a(&mut t);
    tagged(&mut t, envelope(Kind::Down, 3), PenRead::Failed(PenFailure::TypeUnverified), false);
    assert_eq!(t.life.missed(), Some(Missed::PenUnreadable(PenFailure::TypeUnverified)));
    let other = Device::Pen { id: 9, native_device: 91 };
    tagged(&mut t, PenMessage { id: 9, kind: Kind::Down, queued_ms: 4 }, PenRead::Decoded(Packet {
        device: other, ..pen(Kind::Down, 4, 700, 5000)
    }), false);
    assert_eq!(t.life.bound(), Some(other));
    t.life.acknowledge_cancel();
    assert!(t.life.bound().is_none() && !t.life.loss_needs_ack());
    tagged(&mut t, envelope(Kind::Up, 5), PenRead::Decoded(pen(Kind::Up, 5, 990, 9999)), false);
    t.event(Packet { device: other, ..pen(Kind::Down, 6, 701, 4999) });
    assert_eq!(t.life.missed(), Some(Missed::ClockUnverified)); // Other device floor preserved.
    t.event(pen(Kind::Down, 7, 25, 103));
    assert_eq!(t.life.bound(), Some(PEN));
    assert_eq!(t.life.transport().submitted, [a]);
}

#[test]
fn occurrence_frame_blocked_down_does_not_install_native_evidence() {
    let mut t = Trace::new();
    t.event(pen(Kind::Down, 1, 990, 9999));
    assert_eq!(t.life.missed(), Some(Missed::FrameNotReady));
    t.paint();
    t.event(pen(Kind::Down, 2, 23, 101));
    assert_eq!(t.life.bound(), Some(PEN));
    t.event(pen(Kind::Up, 3, 23, 102));
    assert_eq!(samples(&t.life).len(), 1);
}

#[test]
fn occurrence_full_device_table_does_not_evict_on_ambiguity() {
    let mut t = Trace::new();
    t.paint();
    for n in 0..8 {
        let device = Device::Pen { id: 20 + n, native_device: 110 + n as usize };
        t.event(Packet { device, ..pen(Kind::Down, 10 + n, 100 + n, 1000 + u64::from(n)) });
        assert_eq!(t.life.bound(), Some(device));
        t.life.acknowledge_cancel();
    }
    t.event(pen(Kind::Down, 18, 110, 1100)); // Ninth physical pen never displaces a mark.
    assert_eq!(t.life.missed(), Some(Missed::ClockUnverified));
    let reused = Device::Pen { id: 30, native_device: 110 };
    t.event(Packet { device: reused, ..pen(Kind::Down, 19, 110, 999) });
    assert!(t.life.bound().is_none());
    t.event(Packet { device: reused, ..pen(Kind::Down, 20, 110, 1101) });
    assert_eq!(t.life.bound(), Some(reused));
    t.event(Packet { device: reused, ..pen(Kind::Up, 21, 110, 1102) });
    assert_eq!(samples(&t.life).len(), 1);
}

#[test]
fn occurrence_final_probe_matching_vs_foreign_signal_revalidates_exact_receipt() {
    for (sent_id, matching) in [(8, true), (9, false)] {
        let mut t = Trace::new();
        let (tag, observed) = probe(&mut t, 52);
        assert_eq!(t.life.callback_pen_id(), None);
        t.life.pump_before(Before::default());
        t.life.presentation_before(observed);
        t.life.pen_retrieved(envelope(Kind::Down, 1), PenRead::Decoded(pen(Kind::Down, 1, 21, 100)));
        assert!(t.life.presentation_needs_recheck());
        let published = t.life.callback_pen_id(); // TLS publication in the shell, before query.
        assert_eq!(published, Some(8));
        let loss = pen_callback_loss(published, sent_id);
        assert_eq!(loss, matching);
        t.life.during_dispatch(false, loss);
        let action = t.life.presentation_after(observed);
        assert_eq!(action, if matching { ReceiptAction::Keep } else { ReceiptAction::Retire(tag) });
        t.life.pump_after(After::default());
        assert!(t.life.transport().submitted.is_empty());
        if matching {
            assert_eq!(t.life.callback_pen_id(), None);
            assert!(!t.life.is_current() && t.life.loss_needs_ack());
            // Loss alone leaves the original good raster receipt available for next dispatch.
            t.life.pump_before(Before::default());
            t.life.presentation_before(observed);
            assert_eq!(t.life.presentation_after(observed), ReceiptAction::Retire(tag));
            t.life.pump_after(After::default());
            assert!(t.life.is_current() && t.life.loss_needs_ack());
        } else {
            assert_eq!(t.life.callback_pen_id(), Some(8));
            assert!(t.life.is_current() && !t.life.loss_needs_ack());
            t.event(pen(Kind::Up, 2, 22, 101));
            assert_eq!(t.life.callback_pen_id(), None);
            assert_eq!(t.life.transport().submitted.len(), 1);
        }
    }
}

#[test]
fn occurrence_staged_terminal_retains_callback_custody_until_dispatch_settles() {
    for (sent_id, matching) in [(8, true), (9, false)] {
        let mut t = Trace::new();
        let a = occurrence_ready_after_a(&mut t);
        t.event(pen(Kind::Down, 3, 23, 102));
        let (tag, observed) = probe(&mut t, 53);
        t.life.pump_before(Before::default());
        t.life.presentation_before(observed);
        t.life.pen_retrieved(envelope(Kind::Up, 4), PenRead::Decoded(pen(Kind::Up, 4, 24, 103)));
        assert!(t.life.bound().is_none() && t.life.pending().is_some());
        assert_eq!(t.life.callback_pen_id(), Some(8));
        let loss = pen_callback_loss(t.life.callback_pen_id(), sent_id);
        t.life.during_dispatch(false, loss);
        assert_eq!(t.life.presentation_after(observed), if matching { ReceiptAction::Keep } else { ReceiptAction::Retire(tag) });
        if matching { assert_eq!(t.life.callback_pen_id(), None); }
        t.life.pump_after(After::default());
        assert_eq!(t.life.callback_pen_id(), None);
        assert_eq!(t.life.loss_needs_ack(), matching);
        assert_eq!(t.life.pending().is_some(), !matching);
        assert_eq!(t.life.transport().submitted.len(), if matching { 1 } else { 2 });
        assert_eq!(t.life.accepted().next(), Some(a));
    }
}

#[test]
fn occurrence_damaged_provisional_frame_clears_callback_binding_without_offer() {
    let mut t = Trace::new();
    let (tag, observed) = probe(&mut t, 54);
    t.life.pump_before(Before::default());
    t.life.presentation_before(observed);
    t.life.packet(pen(Kind::Down, 1, 21, 100));
    assert_eq!(t.life.callback_pen_id(), Some(8));
    assert_eq!(t.life.presentation_after(PaintProbe { damaged: true, ..observed }), ReceiptAction::Retire(tag));
    assert_eq!(t.life.callback_pen_id(), None);
    assert!(!t.life.is_current() && t.life.loss_needs_ack());
    t.life.pump_after(After::default());
    assert!(t.life.transport().submitted.is_empty());
}
