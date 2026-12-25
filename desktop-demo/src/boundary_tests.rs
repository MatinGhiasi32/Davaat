// No HWND or device I/O; the source-order check separately verifies shell wiring.
#[derive(Clone, Copy, Debug)]
enum OrphanKind { Decoded, Unseen, Unreadable, WrongId, Move }
const OTHER_PEN: Device = Device::Pen { id: 9, native_device: 91 };

fn held_other_pen(t: &mut Trace) -> Ticket {
    let a = occurrence_ready_after_a(t);
    tagged(t, envelope(Kind::Down, 3), PenRead::Failed(PenFailure::TypeUnverified), false);
    t.event(Packet { device: OTHER_PEN, ..pen(Kind::Down, 4, 30, 200) });
    assert_eq!(t.life.bound(), Some(OTHER_PEN));
    a
}

fn orphan(t: &mut Trace, queue: u32, kind: OrphanKind) {
    let (device, id, k) = match kind {
        OrphanKind::WrongId => (Device::Pen { id: 33, native_device: 90 }, 33, Kind::Up),
        OrphanKind::Unseen => (Device::Pen { id: 10, native_device: 92 }, 10, Kind::Up),
        OrphanKind::Move => (PEN, 8, Kind::Move),
        _ => (PEN, 8, Kind::Up),
    };
    let outcome = match kind {
        OrphanKind::Unreadable => PenRead::Failed(PenFailure::DetailsUnavailable),
        _ => PenRead::Decoded(Packet { device, ..pen(k, queue, 990, 9999) }),
    };
    tagged(t, PenMessage { id, kind: k, queued_ms: queue }, outcome, false);
}

fn orphan_restart(kind: OrphanKind, cancel_first: bool, queue: u32, restart: u32, blocked: bool) {
    let mut t = Trace::new();
    let a = held_other_pen(&mut t);
    if cancel_first { t.life.acknowledge_cancel(); }
    orphan(&mut t, queue, kind);
    assert_eq!(t.life.bound(), if cancel_first { None } else { Some(OTHER_PEN) });
    assert!(!t.life.loss_needs_ack());
    if !cancel_first { t.life.acknowledge_cancel(); }
    t.event(pen(Kind::Down, restart, 25, 103));
    let admitted = t.life.bound();
    t.event(pen(Kind::Up, 7, 26, 104));
    // Observe the actual offer, not just a transient draft after the restart.
    assert_eq!(t.life.transport().submitted.len(), if blocked { 1 } else { 2 }, "{kind:?}, cancel_first={cancel_first}, orphan={queue}, restart={restart}, admitted={admitted:?}");
    assert_eq!(admitted, if blocked { None } else { Some(PEN) });
    assert_eq!(t.life.accepted().next(), Some(a));
}

#[test]
fn boundary_decoded_orphan_fences_tied_and_older_restart_in_both_orders() {
    // Put the control first; prior code blocked only when cancel preceded the orphan.
    for cancel_first in [true, false] {
        orphan_restart(OrphanKind::Decoded, cancel_first, 5, 5, true);
        orphan_restart(OrphanKind::Decoded, cancel_first, 6, 5, true);
        orphan_restart(OrphanKind::Decoded, cancel_first, 5, 6, false);
    }
}

#[test]
fn boundary_unseen_orphan_fences_independently_of_cancel() {
    for cancel_first in [true, false] {
        orphan_restart(OrphanKind::Unseen, cancel_first, 5, 5, true);
        orphan_restart(OrphanKind::Unseen, cancel_first, 5, 6, false);
    }
}

#[test]
fn boundary_unreadable_orphan_fences_with_envelope_only() {
    for cancel_first in [true, false] {
        orphan_restart(OrphanKind::Unreadable, cancel_first, 6, 5, true);
        orphan_restart(OrphanKind::Unreadable, cancel_first, 5, 6, false);
    }
}

#[test]
fn boundary_known_wrong_id_and_orphan_move_do_not_fence_or_cancel() {
    for kind in [OrphanKind::WrongId, OrphanKind::Move] {
        for cancel_first in [true, false] { orphan_restart(kind, cancel_first, 5, 5, false); }
    }
}

#[test]
fn boundary_foreign_orphan_fence_is_not_the_active_packets_local_clock() {
    let mut t = Trace::new();
    let a = held_other_pen(&mut t);
    let before = t.life.preview().unwrap().samples.clone();
    orphan(&mut t, 8, OrphanKind::Decoded);
    assert_eq!(t.life.preview().unwrap().samples, before); // No foreign geometry.
    for (kind, queue, count) in [(Kind::Move, 5, 201), (Kind::Up, 6, 202)] {
        t.event(Packet { device: OTHER_PEN, ..pen(kind, queue, 31 + (queue - 5), count) });
    }
    assert_eq!(t.life.accepted().next(), Some(a));
    let b = t.life.pending().unwrap().ticket;
    assert_eq!(t.life.transport().submitted, [a, b]);
    assert!(!t.life.loss_needs_ack());
    t.ack(Ack::Offer(b, Disposition::Adopted));
    t.turn(Before::default(), None, After::default());
    t.paint();
    t.event(pen(Kind::Down, 8, 25, 103));
    assert!(t.life.bound().is_none());
    t.event(pen(Kind::Down, 9, 25, 103));
    assert_eq!(t.life.bound(), Some(PEN));
}

#[test]
fn boundary_wrapped_queue_fence_survives_earlier_active_terminal() {
    for cancel_first in [true, false] {
        let mut t = Trace::new();
        t.paint();
        t.event(Packet { device: OTHER_PEN, ..pen(Kind::Down, u32::MAX - 2, 20, 200) });
        if cancel_first { t.life.acknowledge_cancel(); }
        orphan(&mut t, 1, OrphanKind::Unseen);
        if !cancel_first {
            t.event(Packet { device: OTHER_PEN, ..pen(Kind::Up, u32::MAX, 21, 201) });
            let b = t.life.pending().unwrap().ticket;
            t.ack(Ack::Offer(b, Disposition::Adopted));
            t.turn(Before::default(), None, After::default());
            t.paint();
        }
        for queue in [0, 1] {
            t.event(pen(Kind::Down, queue, 25, 103));
            assert!(t.life.bound().is_none());
        }
        t.event(pen(Kind::Down, 2, 25, 103));
        assert_eq!(t.life.bound(), Some(PEN));
    }
}

fn sent_boundary(id: u32, kind: SentPenKind) -> SentBoundary { SentBoundary { id, kind, same_window: true } }

#[test]
fn boundary_initial_matched_candidate_up_and_capture_change_veto_down() {
    for kind in [SentPenKind::Up, SentPenKind::CaptureChanged] {
        let mut t = Trace::new();
        let outcome = PenRead::Decoded(pen(Kind::Down, 10, 23, 102));
        routed_probe(&mut t, envelope(Kind::Down, 10), outcome, true, &[sent_boundary(8, kind)], &[], &[]);
        let missed = t.life.missed();
        t.event(pen(Kind::Up, 11, 24, 103));
        assert!(t.life.transport().submitted.is_empty(), "candidate {kind:?} must veto the later offer");
        assert!(t.life.pending().is_none() && t.life.preview().is_none() && !t.life.loss_needs_ack());
        assert_eq!(missed, Some(Missed::CaptureUnverified));
        assert!(t.life.is_current()); // Candidate veto alone does not lose a good raster.
        t.event(pen(Kind::Down, 12, 25, 104));
        t.event(pen(Kind::Up, 13, 26, 105));
        assert_eq!(t.life.transport().submitted.len(), 1); // No veto leak into a later Down.
    }
}

#[test]
fn boundary_decode_candidate_veto_is_sticky_across_signal_folds() {
    let mut t = Trace::new();
    let a = occurrence_ready_after_a(&mut t);
    let outcome = PenRead::Decoded(pen(Kind::Down, 3, 23, 102));
    let initial = [sent_boundary(77, SentPenKind::Up)];
    let decode = [sent_boundary(8, SentPenKind::CaptureChanged), sent_boundary(8, SentPenKind::Up), sent_boundary(77, SentPenKind::Up)];
    routed_probe(&mut t, envelope(Kind::Down, 3), outcome, true, &initial, &decode, &[]);
    t.event(pen(Kind::Up, 4, 24, 103));
    assert_eq!(t.life.transport().submitted, [a]);
    assert_eq!(t.life.accepted().next(), Some(a));
    assert_eq!(t.life.missed(), Some(Missed::CaptureUnverified));
}

#[test]
fn boundary_candidate_only_signal_preserves_unrelated_active_contact() {
    let mut t = Trace::new();
    let a = held_other_pen(&mut t);
    let outcome = PenRead::Decoded(pen(Kind::Down, 5, 23, 102));
    routed_probe(&mut t, envelope(Kind::Down, 5), outcome, true, &[sent_boundary(8, SentPenKind::Up)], &[], &[]);
    assert_eq!(t.life.bound(), Some(OTHER_PEN));
    assert!(!t.life.loss_needs_ack());
    assert_eq!(t.life.missed(), Some(Missed::CaptureUnverified));
    t.event(Packet { device: OTHER_PEN, ..pen(Kind::Up, 5, 31, 201) });
    assert_eq!(t.life.transport().submitted.len(), 2);
    assert_eq!(t.life.accepted().next(), Some(a));
}

#[test]
fn boundary_foreign_id_window_update_and_non_down_do_not_arm_candidate_veto() {
    for sent in [sent_boundary(77, SentPenKind::Up), SentBoundary { same_window: false, ..sent_boundary(8, SentPenKind::CaptureChanged) }, sent_boundary(8, SentPenKind::Update)] {
        let mut t = Trace::new();
        let outcome = PenRead::Decoded(pen(Kind::Down, 10, 23, 102));
        routed_probe(&mut t, envelope(Kind::Down, 10), outcome, true, &[sent], &[], &[]);
        assert_eq!(t.life.bound(), Some(PEN));
        t.event(pen(Kind::Up, 11, 24, 103));
        assert_eq!(t.life.transport().submitted.len(), 1);
    }
    for (kind, window) in [(Kind::Move, true), (Kind::Down, false)] {
        let mut t = Trace::new();
        let outcome = PenRead::Decoded(pen(kind, 10, 23, 102));
        routed_probe(&mut t, envelope(kind, 10), outcome, window, &[sent_boundary(8, SentPenKind::Up)], &[], &[]);
        assert!(t.life.missed().is_none() && t.life.bound().is_none());
        t.event(pen(Kind::Down, 10, 23, 102));
        assert_eq!(t.life.bound(), Some(PEN));
    }
}

#[test]
fn boundary_candidate_veto_does_not_invent_proof_for_other_decode_outcomes() {
    for (outcome, miss) in [
        (PenRead::Failed(PenFailure::TypeUnverified), Some(Missed::PenUnreadable(PenFailure::TypeUnverified))),
        (PenRead::KnownNonPen, None),
        (PenRead::Decoded(Packet { verified_start: false, ..pen(Kind::Down, 10, 990, 9999) }), Some(Missed::CaptureUnverified)),
    ] {
        let mut t = Trace::new();
        routed_probe(&mut t, envelope(Kind::Down, 10), outcome, true, &[], &[sent_boundary(8, SentPenKind::Up)], &[]);
        assert_eq!(t.life.missed(), miss);
        assert!(t.life.bound().is_none() && t.life.pending().is_none() && !t.life.loss_needs_ack());
        let fresh = if miss.is_none() { 10 } else { 11 };
        t.event(pen(Kind::Down, fresh, 25, 103));
        assert_eq!(t.life.bound(), Some(PEN));
        t.event(pen(Kind::Up, fresh + 1, 26, 104));
        assert_eq!(t.life.transport().submitted.len(), 1);
    }
}

#[test]
fn boundary_existing_and_late_normal_loss_still_veto_and_keep_receipt() {
    for already_bound in [true, false] {
        let mut t = Trace::new();
        let a = occurrence_ready_after_a(&mut t);
        if already_bound { t.event(pen(Kind::Down, 3, 23, 102)); }
        let sent = [sent_boundary(8, SentPenKind::Up)];
        let q = if already_bound { 4 } else { 3 };
        let action = routed_probe(&mut t, envelope(Kind::Down, q), PenRead::Decoded(pen(Kind::Down, q, 23 + (q - 3), 102 + u64::from(q - 3))), true,
            if already_bound { &sent } else { &[] }, &[], if already_bound { &[] } else { &sent });
        assert_eq!(action, ReceiptAction::Keep);
        assert!(t.life.bound().is_none() && t.life.loss_needs_ack());
        assert_eq!(t.life.transport().submitted, [a]);
        assert_eq!(t.life.accepted().next(), Some(a));
        t.turn(Before { close: true, ..Before::default() }, None, After::default());
        assert_eq!(t.life.close(), Close::ConfirmCancellation);
    }
}

#[test]
fn boundary_candidate_veto_does_not_discard_or_reoffer_older_uncertain_custody() {
    let mut t = Trace::new();
    let a = t.completed_a();
    t.ack(Ack::Offer(a, Disposition::Uncertain));
    routed_probe(&mut t, envelope(Kind::Down, 3), PenRead::Decoded(pen(Kind::Down, 3, 23, 102)), true,
        &[sent_boundary(8, SentPenKind::CaptureChanged)], &[], &[]);
    assert_eq!(t.life.pending().map(|p| (p.ticket, p.hold)), Some((a, Hold::Uncertain)));
    assert!(t.life.bound().is_none() && !t.life.loss_needs_ack());
    t.turn(Before::default(), None, After { maintenance: true, ..After::default() });
    assert_eq!(t.life.transport().submitted, [a]);
}

#[test]
fn boundary_failed_bound_up_remains_local_loss_but_stale_bound_up_is_ignored() {
    let mut t = Trace::new();
    let a = held_other_pen(&mut t);
    orphan(&mut t, 8, OrphanKind::Unreadable);
    for (queue, lost) in [(3, false), (5, true)] {
        tagged(&mut t, PenMessage { id: 9, kind: Kind::Up, queued_ms: queue }, PenRead::Failed(PenFailure::DetailsUnavailable), false);
        assert_eq!(t.life.bound(), if lost { None } else { Some(OTHER_PEN) });
        assert_eq!(t.life.loss_reason(), lost.then_some(Loss::PenEvidence));
    }
    assert_eq!(t.life.transport().submitted, [a]);
    assert_eq!(t.life.accepted().next(), Some(a));
    assert!(t.life.pending().is_none());
}

#[test]
fn boundary_foreign_orphan_does_not_break_exact_captured_mouse_tie() {
    let mut t = Trace::new();
    t.paint();
    t.event(mouse(Kind::Down, 10, 4.0, true));
    t.event(mouse(Kind::Move, 11, 5.0, true));
    orphan(&mut t, 15, OrphanKind::Unreadable);
    assert_eq!(t.life.bound(), Some(Device::Mouse));
    t.event(mouse(Kind::Up, 11, 5.0, true));
    assert_eq!(samples(&t.life).len(), 2);
    assert_eq!(t.life.transport().submitted.len(), 1);
    assert!(!t.life.loss_needs_ack());
}
