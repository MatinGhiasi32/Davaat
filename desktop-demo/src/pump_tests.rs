//! Pure traces through the shell's pump_before / routed packet / pump_after policy.
use crate::demo_adapter::{Snapshot, Visible};
use crate::demo_bitmap::Renderer;
include!("pen_evidence_tests.rs");
include!("occurrence_tests.rs");
include!("boundary_tests.rs");
include!("boundary_route.rs");
use crate::demo_lifecycle::*;
use crate::demo_view::{ViewSample, Viewport};
use crate::tool::PenButtons;
use std::collections::VecDeque;

const SCOPE: Scope = Scope { session: 11, library: 22, page: 33, activation: 1 };
const PEN: Device = Device::Pen { id: 8, native_device: 90 };
const TIP: PenButtons = PenButtons { barrel: false, eraser: false };

struct Fake { replies: VecDeque<Ack>, submitted: Vec<Ticket>, calls: usize, drains: usize, submit: Submit, basis: Option<InkBasis> }
impl Default for Fake {
    fn default() -> Self {
        Self { replies: VecDeque::new(), submitted: Vec::new(), calls: 0, drains: 0, submit: Submit::Queued, basis: None }
    }
}
impl Port for Fake {
    fn ink_basis(&self) -> Option<InkBasis> { self.basis }
    fn try_submit(&mut self, ticket: Ticket, edit: &Edit) -> Submit {
        assert_eq!(ticket.token.scope, SCOPE);
        assert!(self.submitted.len() < 12);
        if self.submit == Submit::Queued {
            assert!(matches!(edit, Edit::Ink(s) if !s.samples.is_empty()));
            self.submitted.push(ticket);
        }
        self.calls += 1;
        self.submit
    }
    fn try_drain(&mut self) { self.drains += 1; }
    fn try_ack(&mut self) -> Option<Ack> { self.replies.pop_front() }
}

impl crate::demo_adapter::DesktopPort for Fake {
    fn scope(&self) -> Option<Scope> { Some(SCOPE) }
    fn paper(&self) -> nightink::model::Look { Default::default() }
    fn try_snapshot<R>(&mut self, _: Visible, _: impl FnOnce(Visible, &[&crate::ink::Stroke]) -> R) -> Snapshot<R> {
        Snapshot::Rejected
    }
}

struct Trace { life: Life<Fake>, renderer: Renderer }
impl Trace {
    fn new() -> Self {
        Self { life: Life::new(SCOPE, Viewport::new(1.0, 0.0).unwrap(), Fake::default()), renderer: Renderer::default() }
    }
    /// A synthetic presentation receipt for a frame produced by the actual portable bitmap.
    /// This does not bypass the coordinator or assert anything about actual Windows painting.
    fn render(&mut self) -> u64 {
        self.renderer.render(16, 16, self.life.viewport(), &[], self.life.preview()).unwrap();
        assert_eq!(self.renderer.front().unwrap().width(), 16);
        self.life.desired().unwrap()
    }
    fn turn(&mut self, before: Before, packet: Option<Packet>, after: After) {
        self.life.pump_before(before);
        if let Some(packet) = packet { self.life.packet(packet); }
        self.life.pump_after(after);
    }
    fn event(&mut self, p: Packet) { self.turn(Before::default(), Some(p), After::default()); }
    fn paint(&mut self) {
        let generation = self.render();
        self.turn(Before { presented: Some(generation), ..Before::default() }, None, After::default());
    }
    fn ack(&mut self, ack: Ack) {
        assert!(self.life.transport().replies.len() < 12);
        self.life.transport().replies.push_back(ack);
    }
    fn completed_a(&mut self) -> Ticket {
        self.paint();
        self.event(pen(Kind::Down, 1, 21, 100));
        self.event(pen(Kind::Up, 2, 22, 101));
        assert_eq!(self.life.transport().calls, 1); // No maintenance tick anywhere.
        let a = self.life.pending().unwrap();
        assert_eq!(a.hold, Hold::InFlight);
        a.ticket
    }
}
fn pen(kind: Kind, queue: u32, clock: u32, counter: u64) -> Packet {
    Packet {
        device: PEN, kind, queued_ms: queue, input_ms: clock, counter, frame: queue,
        point: (kind != Kind::Up).then_some(ViewSample { x: 8.0, y: 7.0, pressure: 0.4 }),
        buttons: TIP, verified_start: true, captured_mouse: false,
    }
}
fn mouse(kind: Kind, millis: u32, x: f64, captured: bool) -> Packet {
    Packet {
        device: Device::Mouse, kind, queued_ms: millis, input_ms: millis, counter: 0, frame: 0,
        point: Some(ViewSample { x, y: 5.0, pressure: 0.5 }), buttons: TIP, verified_start: true,
        captured_mouse: captured,
    }
}
fn samples(life: &Life<Fake>) -> &[crate::ink::Sample] {
    let Edit::Ink(stroke) = &life.pending().unwrap().edit else { panic!("expected whole ink") };
    &stroke.samples
}

#[test]
fn terminal_offers_now_and_ready_a_reply_preflights_b_without_stale_frame_admission() {
    let mut t = Trace::new();
    let a = t.completed_a();
    t.ack(Ack::Offer(a, Disposition::Adopted));
    t.turn(Before { presented: Some(1), ..Before::default() }, Some(pen(Kind::Down, 3, 23, 102)), After::default());
    assert_eq!(t.life.accepted().collect::<Vec<_>>(), [a]);
    assert!(t.life.pending().is_none() && t.life.bound().is_none());
    assert_eq!(t.life.missed(), Some(Missed::FrameNotReady)); // not busy, ack was processed first
    assert!(!t.life.is_current());
    t.paint();
    assert!(t.life.is_current());
    assert_ne!(t.life.notice(), Notice::NotReady);
    t.event(pen(Kind::Move, 4, 24, 103));
    t.event(pen(Kind::Up, 5, 25, 104));
    assert_eq!(t.life.missed(), Some(Missed::FrameNotReady));
    assert_eq!(t.life.transport().submitted, [a]);
    t.event(pen(Kind::Down, 6, 26, 105));
    assert_eq!(t.life.bound(), Some(PEN));
    assert_eq!(t.life.missed(), None);
}

#[test]
fn ready_a_reply_and_presented_successor_allow_fresh_b_before_maintenance() {
    let mut t = Trace::new();
    let a = t.completed_a();
    t.ack(Ack::Offer(a, Disposition::Adopted));
    // Same order as an unrelated retrieved event that drives a new frame ahead of B.
    t.turn(Before::default(), None, After::default());
    assert_eq!(t.life.accepted().collect::<Vec<_>>(), [a]);
    let generation = t.render();
    t.turn(Before { presented: Some(generation), ..Before::default() }, Some(pen(Kind::Down, 3, 23, 102)), After::default());
    assert!(t.life.is_current());
    assert_eq!(t.life.bound(), Some(PEN));
    t.event(pen(Kind::Up, 4, 24, 103));
    let b = t.life.pending().unwrap().ticket;
    assert_ne!(a.token, b.token);
    assert_eq!(t.life.transport().submitted, [a, b]);
}

#[test]
fn busy_miss_survives_adoption_tail_and_independent_drain() {
    let mut t = Trace::new();
    let a = t.completed_a();
    t.event(pen(Kind::Down, 3, 23, 102));
    assert_eq!(t.life.missed(), Some(Missed::EditorBusy));
    let drains = t.life.transport().drains;
    t.ack(Ack::Offer(a, Disposition::Adopted));
    t.event(pen(Kind::Move, 4, 24, 103));
    assert!(t.life.transport().drains > drains);
    t.paint();
    t.ack(Ack::Durable(a));
    t.event(pen(Kind::Up, 5, 25, 104));
    assert!(t.life.is_current() && t.life.pending().is_none() && t.life.bound().is_none());
    assert!(t.life.accepted().next().is_none());
    assert_eq!(t.life.missed(), Some(Missed::EditorBusy));
    assert_eq!(t.life.transport().submitted, [a]);
}

#[test]
fn full_or_retryable_offer_does_not_spin_on_input_messages() {
    let mut t = Trace::new();
    t.paint();
    t.life.transport().submit = Submit::Full;
    t.event(pen(Kind::Down, 1, 21, 100));
    t.event(pen(Kind::Up, 2, 22, 101));
    assert_eq!(t.life.transport().calls, 1);
    t.event(pen(Kind::Move, 3, 23, 102));
    t.event(pen(Kind::Up, 4, 24, 103));
    assert_eq!(t.life.transport().calls, 1);
    t.life.transport().submit = Submit::Queued;
    t.turn(Before::default(), None, After { maintenance: true, ..After::default() });
    let ticket = t.life.pending().unwrap().ticket;
    assert_eq!(ticket.attempt, 1);
    t.ack(Ack::Offer(ticket, Disposition::Backpressure));
    t.turn(Before::default(), None, After::default());
    assert_eq!(t.life.pending().unwrap().hold, Hold::Retryable);
    assert_eq!(t.life.transport().calls, 2);
    t.turn(Before::default(), None, After { maintenance: true, ..After::default() });
    assert_eq!(t.life.pending().unwrap().ticket, Ticket { attempt: 2, ..ticket });
    assert_eq!(t.life.transport().calls, 3);
}

#[test]
fn same_or_adjacent_close_after_loss_waits_for_explicit_ack_and_stored_custody() {
    for same_turn in [false, true] {
        let mut t = Trace::new();
        let a = t.completed_a();
        t.ack(Ack::Offer(a, Disposition::Adopted));
        t.turn(Before::default(), None, After::default());
        t.paint();
        t.event(pen(Kind::Down, 3, 23, 102));
        t.turn(Before { close: same_turn, lost: true, presented: None }, Some(pen(Kind::Up, 4, 24, 103)), After::default());
        assert!(t.life.loss_needs_ack());
        assert_eq!(t.life.accepted().collect::<Vec<_>>(), [a]);
        assert!(t.life.pending().is_none());
        if !same_turn {
            assert_eq!(t.life.close(), Close::Open);
            t.turn(Before { close: true, ..Before::default() }, None, After::default());
        }
        assert_eq!(t.life.close(), Close::ConfirmCancellation);
        t.life.acknowledge_cancel();
        assert_eq!(t.life.close(), Close::RetainingEdits);
        t.ack(Ack::Durable(a));
        t.turn(Before::default(), None, After::default());
        assert_eq!(t.life.close(), Close::Clean);
    }
}

#[test]
fn frame_loss_latch_coexists_with_later_uncertain_whole_edit_and_owner_transfer() {
    let mut t = Trace::new();
    t.paint();
    t.event(pen(Kind::Down, 1, 21, 100));
    t.life.resize_or_presentation_lost();
    t.paint();
    t.event(pen(Kind::Down, 2, 22, 101));
    t.event(pen(Kind::Up, 3, 23, 102));
    let b = t.life.pending().unwrap().ticket;
    t.ack(Ack::Offer(b, Disposition::Uncertain));
    t.turn(Before { close: true, ..Before::default() }, None, After::default());
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
    assert_eq!(t.life.pending().unwrap().hold, Hold::Uncertain);
    t.life.acknowledge_cancel();
    assert_eq!(t.life.close(), Close::RetainingEdits);
    let owner = t.life.into_owner(ExitReason::WindowDestroyed);
    assert_eq!(owner.pending().unwrap().ticket, b);
    let (port, held, _, _) = owner.hand_to_owner();
    assert_eq!(port.submitted, [b]);
    assert_eq!(held.unwrap().hold, Hold::Uncertain);
}

#[test]
fn tied_captured_mouse_up_needs_later_retrieval_and_live_capture() {
    for captured in [true, false] {
        let mut t = Trace::new();
        t.paint();
        t.event(mouse(Kind::Down, 10, 4.0, true));
        t.event(mouse(Kind::Move, 11, 5.0, true));
        t.event(mouse(Kind::Up, 11, 5.0, captured));
        if captured {
            assert_eq!(samples(&t.life).len(), 2);
            assert_eq!(t.life.transport().calls, 1);
            assert!(!t.life.loss_needs_ack());
        } else {
            assert!(t.life.pending().is_none() && t.life.loss_needs_ack());
        }
    }
}

#[test]
fn stale_mouse_up_and_tied_pen_up_remain_ambiguous_across_close() {
    for mouse_case in [true, false] {
        let mut t = Trace::new();
        t.paint();
        if mouse_case {
            t.event(mouse(Kind::Down, 10, 4.0, true));
            t.event(mouse(Kind::Move, 12, 5.0, true));
            t.event(mouse(Kind::Up, 11, 5.0, true));
        } else {
            t.event(pen(Kind::Down, 10, 10, 0));
            t.event(pen(Kind::Move, 11, 11, 0));
            t.event(pen(Kind::Up, 11, 11, 0));
        }
        assert!(t.life.pending().is_none() && t.life.bound().is_none());
        t.turn(Before { close: true, ..Before::default() }, None, After::default());
        assert_eq!(t.life.close(), Close::ConfirmCancellation);
    }
}

#[test]
fn loss_keeps_native_watermark_across_pointer_id_and_rejects_retarded_down_tails() {
    let mut t = Trace::new();
    t.paint();
    t.event(pen(Kind::Down, 11, 90, 900));
    t.event(pen(Kind::Move, 12, 99, 909));
    t.turn(Before { lost: true, ..Before::default() }, Some(pen(Kind::Up, 13, 105, 915)), After::default());
    let newer_id = Device::Pen { id: 15, native_device: 90 };
    // Lost before routing: the discarded Up retires queue time, not native evidence.
    t.event(Packet { device: newer_id, ..pen(Kind::Down, 13, 101, 911) });
    assert_eq!(t.life.missed(), Some(Missed::ClockUnverified)); // Queue tie disallows entry.
    t.event(Packet { device: newer_id, ..pen(Kind::Down, 14, 98, 908) });
    assert!(t.life.bound().is_none()); // Regresses from the last admitted Move across ID reuse.
    t.event(Packet { device: newer_id, ..pen(Kind::Up, 15, 990, 9999) });
    assert!(t.life.bound().is_none() && t.life.pending().is_none());
    // Newer than the admitted Move, though older than either unbound terminal.
    t.event(Packet { device: newer_id, ..pen(Kind::Down, 16, 101, 911) });
    assert_eq!(t.life.bound(), Some(newer_id));
    t.event(pen(Kind::Up, 17, 108, 918)); // Other id on same handle, not the bound token.
    assert!(t.life.pending().is_none() && t.life.bound().is_some());
    t.event(Packet { device: newer_id, ..pen(Kind::Up, 18, 109, 919) });
    assert_eq!(samples(&t.life).len(), 1);
}

#[test]
fn unbound_retrieved_mouse_up_after_loss_fences_an_older_down() {
    let mut t = Trace::new();
    t.paint();
    t.event(mouse(Kind::Down, 10, 4.0, true));
    t.event(mouse(Kind::Move, 11, 5.0, true));
    t.life.pump_before(Before { lost: true, ..Before::default() });
    // Same disposal as the shell after preflight cleared its mouse binding.
    t.life.retire_unrouted(15);
    t.life.pump_after(After::default());
    t.event(mouse(Kind::Down, 14, 6.0, true));
    assert!(t.life.bound().is_none() && t.life.pending().is_none());
    assert_eq!(t.life.missed(), Some(Missed::ClockUnverified));
    t.event(mouse(Kind::Down, 16, 7.0, true));
    t.event(mouse(Kind::Up, 17, 7.0, true));
    assert_eq!(samples(&t.life)[0].x, 7.0);
}

#[test]
fn native_reset_requires_independent_counter_and_wrap_stays_forward() {
    let mut t = Trace::new();
    t.paint();
    t.event(pen(Kind::Down, 1, 900, 20));
    t.turn(Before { lost: true, ..Before::default() }, None, After::default());
    t.event(pen(Kind::Down, 2, 5, 0)); // No evidence beyond a regressed tick.
    assert!(t.life.bound().is_none());
    t.event(pen(Kind::Down, 3, 6, 21)); // New queue timestamp AND independently newer QPC.
    assert!(t.life.bound().is_some());
    t.event(pen(Kind::Up, 4, 901, 0)); // Cannot bridge the reset without the new domain's counter.
    assert!(t.life.pending().is_none());
    t.event(pen(Kind::Down, 5, 8, 24));
    t.event(pen(Kind::Up, 6, 9, 25));
    assert_eq!(samples(&t.life).len(), 1);
    let mut wrap = Trace::new();
    wrap.paint();
    wrap.event(pen(Kind::Down, u32::MAX - 2, u32::MAX - 2, 0));
    wrap.turn(Before { lost: true, ..Before::default() }, None, After::default());
    wrap.event(pen(Kind::Down, 2, 2, 0));
    wrap.event(pen(Kind::Up, 3, 3, 0));
    assert_eq!(samples(&wrap.life).len(), 1);
}


#[test]
fn guide_ready_without_normal_refresh_keeps_the_proved_control_down_and_up() {
    use crate::guide_paint::{GuideKey, GuidePaint};
    use crate::demo_adapter::Visible;
    use crate::demo_view::PageGuides;
    use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
    use nightink::model::PageStyle;
    let mut t = Trace::new();
    t.paint();
    let tag = PaintTag { generation: t.life.shown().unwrap(), raster: 17 };
    let view = Visible { scope: SCOPE, generation: tag.generation, viewport: t.life.viewport(), width: 16, height: 16 };
    let key = GuideKey { tag, view };
    let state = GuidePaint::default();
    let output = plan(&ExportDocument::try_new(&[ExportPageInput {
        page_id: SCOPE.page as i64, style: &PageStyle::default(), items: &[],
    }]).unwrap(), ExportMode::A4).unwrap();
    let _ready = PageGuides::from_plan(&output, SCOPE.page as i64).unwrap();
    // No normal refresh: readiness is only data. There was no stage, raster swap, invalidate,
    // or change to the already-proved panel hit map. A real existing damage gate is unchanged.
    let probe = PaintProbe { receipt: None, front: Some(tag), damaged: false };
    let hit = (!probe.damaged && probe.front == Some(tag)).then_some(PaintHit { tag, index: 4, lost: 0 });
    assert!(state.shown_rows(view).is_empty());
    assert!(!state.begin_late(key, true)); // no plan stage or ordinary receipt
    state.defer(); // retrieved Down; only optional guide state is affected
    t.life.pump_before(Before::default());
    t.life.packet_on(mouse(Kind::Down, 1, 8.0, true), Surface::Controls(hit));
    assert!(t.life.bound_to_control());
    t.life.pump_after(After::default());
    t.life.pump_before(Before::default());
    t.life.packet_on(mouse(Kind::Up, 2, 8.0, true), Surface::Controls(hit));
    assert_eq!(t.life.finish_control((!probe.damaged).then_some(tag)), hit);
    t.life.pump_after(After::default());
    assert!(t.life.pending().is_none());
    assert_eq!(t.life.transport().calls, 0);
}

fn guide_fixture(t: &mut Trace, initially_ready: bool) -> (crate::guide_paint::GuidePaint,
    crate::guide_paint::GuideKey, crate::demo_bitmap::GuideRows)
{
    use crate::demo_adapter::Visible;
    use crate::demo_bitmap::GuideRows;
    use crate::demo_view::PageGuides;
    use crate::guide_paint::{GuideKey, GuidePaint};
    use nightink::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
    use nightink::model::PageStyle;
    let viewport = Viewport::new(1.0, 800.0).unwrap();
    assert!(t.life.set_viewport(viewport));
    let generation = t.life.desired().unwrap();
    let tag = PaintTag { generation, raster: 17 };
    let view = Visible { scope: SCOPE, generation, viewport, width: 40, height: 90 };
    let planned = plan(&ExportDocument::try_new(&[ExportPageInput {
        page_id: SCOPE.page as i64, style: &PageStyle::default(), items: &[],
    }]).unwrap(), ExportMode::A4).unwrap();
    let guides = PageGuides::from_plan(&planned, SCOPE.page as i64).unwrap();
    let rows = GuideRows::from_plan(&guides, viewport, view.height);
    let chosen = if initially_ready { rows.clone() } else { GuideRows::default() };
    let key = GuideKey { tag, view };
    let display = GuidePaint::default();
    t.renderer.render_with_preview(view.width, view.height, viewport, &[], None, &[], &chosen).unwrap();
    display.stage(key, chosen.clone(), !initially_ready);
    display.painted(key); // headless model: the ordinary CPU raster was fully copied once
    assert_eq!(display.shown_rows(view), chosen);
    let probe = PaintProbe { receipt: Some(tag), front: Some(tag), damaged: false };
    t.life.pump_before(Before::default());
    t.life.presentation_before(probe);
    assert_eq!(t.life.presentation_after(probe), ReceiptAction::Retire(tag));
    t.life.pump_after(After::default());
    (display, key, rows)
}

#[test]
fn first_down_after_ordinary_proof_is_independent_of_guide_readiness() {
    for (initially_ready, answers_during_contact) in [(true, false), (false, false), (false, true)] {
        let mut t = Trace::new();
        let (display, key, rows) = guide_fixture(&mut t, initially_ready);
        let originally_shown = display.shown_rows(key.view);
        assert_eq!(!originally_shown.is_empty(), initially_ready);
        // First actual data packet after the ordinary clear-damage receipt, not another raster.
        display.defer();
        t.event(pen(Kind::Down, 1, 21, 100));
        assert_eq!(t.life.bound(), Some(PEN));
        assert_eq!(t.life.preview().unwrap().samples.len(), 1);
        assert!(t.life.missed().is_none());
        if answers_during_contact {
            assert!(!rows.is_empty());
            assert!(display.awaiting(key));
            assert!(!display.begin_late(key, t.life.idle_for_edit()));
            assert_eq!(display.shown_rows(key.view), originally_shown);
        }
        t.event(pen(Kind::Up, 2, 22, 101));
        assert_eq!(t.life.transport().calls, 1);
        assert!(t.life.pending().is_some());
        assert!(!display.begin_late(key, t.life.idle_for_edit()));
    }
}

#[test]
fn delayed_plan_draws_once_in_place_and_neither_mints_nor_revokes_proof() {
    use crate::guide_paint::copy_late_rows;
    let mut t = Trace::new();
    let (display, key, rows) = guide_fixture(&mut t, false);
    let tag = key.tag;
    let front = t.renderer.front().unwrap();
    let mut screen = front.bytes().to_vec();
    let stride = front.stride();
    let mut redraws = 0;
    for ready in [false, true, true, true] {
        // Same route as the shell after a normal proof: no damage, paint receipt, or Life call.
        if ready && display.begin_late(key, t.life.idle_for_edit()) {
            redraws += 1;
            let patch = t.renderer.front().unwrap().late_guide_patch(&rows).unwrap();
            let copied = copy_late_rows(patch.rows(), || display.continuing(key), |y, bytes| {
                screen[y*stride..(y+1)*stride].copy_from_slice(bytes);
                1
            });
            assert!(display.finish_late(key, copied.clone()));
            t.renderer.commit_late_guides(&copied);
        }
        assert_eq!(t.life.shown(), Some(tag.generation));
        assert_eq!(t.life.desired(), Some(tag.generation));
        assert!(!t.life.presentation_needs_recheck());
    }
    assert_eq!(redraws, 1);
    assert_eq!(display.shown_rows(key.view), rows);
    assert_eq!(t.renderer.front().unwrap().bytes(), screen);
    assert_eq!(&screen[41*stride..41*stride+4], &[92, 75, 67, 0]);
    t.event(pen(Kind::Down, 1, 21, 100));
    assert_eq!(t.life.bound(), Some(PEN));
    assert!(t.life.missed().is_none());
}

#[test]
fn controls_require_the_same_proved_target_and_never_reserve_or_leave_ink() {
    let mut t = Trace::new();
    t.paint();
    let tag = PaintTag { generation: t.life.shown().unwrap(), raster: 17 };
    let hit = PaintHit { tag, index: 4, lost: 0 };
    t.life.pump_before(Before::default());
    t.life.packet_on(mouse(Kind::Down, 1, 8.0, true), Surface::Controls(Some(hit)));
    assert!(t.life.bound_to_control());
    assert!(t.life.preview().is_none());
    t.life.pump_after(After::default());
    t.life.pump_before(Before::default());
    t.life.packet_on(mouse(Kind::Up, 2, 8.0, true), Surface::Controls(Some(hit)));
    assert_eq!(t.life.finish_control(Some(tag)), Some(hit));
    assert_eq!(t.life.finish_control(Some(tag)), None);
    t.life.pump_after(After::default());
    assert_eq!(t.life.transport().calls, 0);

    t.life.pump_before(Before::default());
    t.life.pen_retrieved_surface(PenMessage { id: 8, kind: Kind::Down, queued_ms: 3 },
        PenRead::Decoded(pen(Kind::Down, 3, 21, 100)), PenDownVeto::default(), Surface::Controls(Some(hit)));
    t.life.pump_after(After::default());
    assert!(t.life.bound_to_control());
    t.life.pump_before(Before::default());
    t.life.pen_retrieved_surface(PenMessage { id: 8, kind: Kind::Up, queued_ms: 4 },
        PenRead::Decoded(pen(Kind::Up, 4, 22, 101)), PenDownVeto::default(), Surface::Controls(Some(hit)));
    // A sent loss between the completed Up and final native paint proof vetoes the control.
    assert_eq!(t.life.callback_pen_id(), Some(8));
    t.life.during_dispatch(false, true);
    assert_eq!(t.life.finish_control(Some(tag)), None);
    t.life.pump_after(After::default());
    assert_eq!(t.life.transport().calls, 0);
    assert!(t.life.pending().is_none());

    t.life.pump_before(Before::default());
    t.life.packet_on(mouse(Kind::Down, 5, 8.0, true), Surface::Controls(None));
    t.life.pump_after(After::default());
    t.event(mouse(Kind::Up, 6, 8.0, true));
    assert!(t.life.pending().is_none() && t.life.bound().is_none());
    assert_eq!(t.life.transport().calls, 0);
}

#[test]
fn changed_scope_requires_fresh_paint_and_does_not_reset_native_clock() {
    let mut t = Trace::new();
    t.paint();
    let old = t.life.shown().unwrap();
    t.life.pump_before(Before::default());
    t.life.packet_on(mouse(Kind::Down, 200, 8.0, true), Surface::Controls(None));
    t.life.pump_after(After::default());
    let view = t.life.viewport();
    assert!(t.life.change_scope(Scope { page: 44, activation: 2, ..SCOPE }, view));
    assert!(t.life.change_scope(Scope { activation: 3, ..SCOPE }, view));
    assert!(!t.life.change_scope(SCOPE, view));
    t.life.show(old);
    assert!(!t.life.is_current());
    t.paint();
    t.event(mouse(Kind::Down, 199, 8.0, true));
    assert!(t.life.bound().is_none());
    t.event(mouse(Kind::Down, 201, 8.0, true));
    assert_eq!(t.life.bound(), Some(Device::Mouse));
    assert_eq!(t.life.scope().unwrap().activation, 3);
}


#[test]
fn lifecycle_offers_one_complete_marker_with_style_frozen_at_down() {
    use nightink::model::{Pen, PenKind};
    let mut t = Trace::new();
    let marker = Pen { kind: PenKind::Highlighter, color: [90, 233, 68], width_mm: 6.25 };
    assert!(t.life.set_pen(marker.clone()));
    t.paint();
    t.event(pen(Kind::Down, 1, 21, 100));
    let other = Pen { kind: PenKind::Pen, color: [225, 28, 12], width_mm: 2.0 };
    assert!(!t.life.set_pen(other));
    assert_eq!(t.life.preview().unwrap().color, marker.color);
    t.event(pen(Kind::Up, 2, 22, 101));
    let Edit::Ink(stroke) = &t.life.pending().unwrap().edit else { panic!("expected whole marker") };
    assert!(stroke.highlighter);
    assert_eq!((stroke.color, stroke.width_pt), (marker.color, crate::ink::mm_to_pt(marker.width_mm)));
    assert_eq!(t.life.transport().calls, 1);
}


#[test]
fn recovery_requires_whole_paint_and_occurrence_fence_survives_page_activation() {
    let view = Viewport::new(1.0, 0.0).unwrap();
    let mut life = Life::new_recovery(11, 1, view, Fake::default());
    assert!(life.scope().is_none());
    assert!(!life.set_viewport(Viewport::new(1.0, 9.0).unwrap()));
    assert!(!life.set_pen(nightink::demo_presets::PenPalette::default().active_pen().clone()));
    let tag = PaintTag { generation: life.desired().unwrap(), raster: 91 };
    let full = PaintProbe { receipt: Some(tag), front: Some(tag), damaged: false };
    let hit = PaintHit { tag, index: 4, lost: 0 };
    life.pump_before(Before::default());
    life.presentation_before(full);
    life.packet_on(mouse(Kind::Down, 1, 8.0, true), Surface::Controls(Some(hit)));
    assert!(life.bound().is_none()); // Not until the final probe validates.
    life.presentation_after(PaintProbe { damaged: true, ..full });
    life.pump_after(After::default());
    assert!(!life.is_current());
    life.pump_before(Before::default());
    life.presentation_before(full);
    life.presentation_after(full);
    life.pump_after(After::default());
    assert!(life.is_current());
    assert!(!life.idle_for_capture(Surface::Canvas) && !life.history(History::Undo));
    for (kind, time) in [(Kind::Down, 5), (Kind::Up, 6)] {
        life.pump_before(Before::default());
        life.packet(mouse(kind, time, 8.0, true));
        assert!(life.bound().is_none());
        life.pump_after(After::default());
    }
    for (kind, time) in [(Kind::Down, 100), (Kind::Up, 101)] {
        life.pump_before(Before::default());
        life.packet_on(mouse(kind, time, 8.0, true), Surface::Controls(Some(hit)));
        if kind == Kind::Down { assert!(life.bound_to_control()); }
        else { assert_eq!(life.finish_control(Some(tag)), Some(hit)); }
        life.pump_after(After::default());
    }
    assert!(life.pending().is_none() && life.preview().is_none());
    assert_eq!(life.transport().calls, 0);
    let next = Scope { session: 11, library: 11, page: 33, activation: 2 };
    assert!(!life.change_scope(Scope { activation: 3, ..next }, view));
    assert!(life.change_scope(next, view));
    life.show(tag.generation);
    assert!(!life.is_current());
    life.show(life.desired().unwrap());
    for (kind, time) in [(Kind::Up, 102), (Kind::Down, 99), (Kind::Down, 103)] {
        life.pump_before(Before::default());
        life.packet(mouse(kind, time, 8.0, true));
        assert_eq!(life.bound(), (time == 103).then_some(Device::Mouse));
        life.pump_after(After::default());
    }
    assert!(life.preview().is_some() && life.pending().is_none());
}

#[test]
fn geometry_only_scroll_waits_for_contact_and_durability_and_rejects_close() {
    let mut t = Trace::new();
    let initial = t.life.viewport();
    t.paint();
    let generation = t.life.shown().unwrap();
    t.event(pen(Kind::Down, 1, 21, 100));
    assert_eq!(t.life.bound(), Some(PEN));
    assert!(!t.life.can_scroll_page() && !t.life.scroll_page(72.0));
    assert_eq!(t.life.viewport(), initial);
    t.event(pen(Kind::Up, 2, 22, 101));
    let ticket = t.life.pending().unwrap().ticket;
    assert!(!t.life.scroll_page(72.0));
    t.ack(Ack::Offer(ticket, Disposition::Adopted));
    t.turn(Before::default(), None, After::default());
    assert_eq!(t.life.accepted().next(), Some(ticket));
    assert!(!t.life.scroll_page(72.0));
    t.ack(Ack::Durable(ticket));
    t.turn(Before::default(), None, After::default());
    assert!(!t.life.is_current() && t.life.can_scroll_page());
    assert!(t.life.scroll_page(72.0));
    t.life.show(generation);
    assert!(!t.life.is_current());
    let after_scroll = t.life.desired();
    t.turn(Before { close: true, ..Before::default() }, None, After::default());
    assert!(!t.life.can_scroll_page() && !t.life.scroll_page(72.0));
    assert_eq!(t.life.viewport().scroll_y_pt(), 72.0);
    assert_eq!(t.life.desired(), after_scroll);
}

#[test]
fn navigation_limit_is_title_only_and_yields_to_ink_and_new_views() {
    let mut t = Trace::new();
    t.paint();
    t.life.navigation_limited = true;
    assert!(t.life.window_title("", "", "").starts_with("Too much ink to show at this zoom."));
    assert_eq!(t.life.window_title("", SAVE_UNCONFIRMED, ""), format!("{SAVE_UNCONFIRMED} — NightInk"));
    assert_eq!(t.life.window_title("", "Nothing changed. Try again.", "Saved to example.pdf"),
        "Nothing changed. Try again. — Saved to example.pdf — NightInk");
    assert!(t.life.is_current());
    assert!(t.life.set_viewport(Viewport::new(1.0, 10.).unwrap()));
    t.paint();
    assert_eq!(t.life.window_title("", "", ""), "Saved — NightInk");
    t.life.navigation_limited = true;
    t.event(pen(Kind::Down, 1, 21, 100));
    assert_eq!(t.life.window_title("", "", ""), "Writing… — NightInk");
    t.event(pen(Kind::Up, 2, 22, 101));
    assert_eq!(t.life.window_title("", "", ""), "Saving… — NightInk");
    let first = t.life.pending().unwrap().ticket;
    t.ack(Ack::Offer(first, Disposition::Adopted));
    t.turn(Before::default(), None, After::default());
    assert!(!t.life.navigation_limited);
}

#[test]
fn resize_into_strip_warns_for_live_or_waiting_ink_and_keeps_the_first_offer() {
    use crate::demo_ui::{Geometry, Metrics};
    use nightink::demo_bridge::ViewSpec;
    let dpi = Metrics::new(192);
    let full = Geometry::layout(dpi, 1200, 480, dpi.strip_for(1200, false)).unwrap();
    let narrow = Geometry::layout(dpi, 960, 480, dpi.strip_for(960, false)).unwrap();
    assert!(!full.strip && narrow.strip);
    for waiting in [false, true] {
        let mut t = Trace::new();
        let view = ViewSpec { viewport: t.life.viewport(), width: full.canvas.w as u32, height: full.canvas.h as u32 };
        t.life.transport().basis = Some(InkBasis { scope: SCOPE, view, revision: 1 });
        t.renderer.render(view.width, view.height, view.viewport, &[], None).unwrap();
        t.turn(Before { presented: t.life.desired(), ..Before::default() }, None, After::default());
        t.event(pen(Kind::Down, 1, 21, 100));
        t.event(pen(Kind::Up, 2, 22, 101));
        let first = t.life.pending().unwrap().ticket;
        let original = samples(&t.life).to_vec();
        t.event(pen(Kind::Down, 3, 23, 102));
        assert!(t.life.preview().is_some());
        if waiting {
            t.event(pen(Kind::Up, 4, 24, 103));
            assert!(t.life.preview().is_none());
            t.life.snapshot(|_, _, following| assert_eq!(following.len(), 1));
        }
        // The size signal and then the new geometry both withdraw the old presentation.
        t.life.resize_or_presentation_lost();
        t.life.resize_or_presentation_lost();
        assert!(!t.life.is_current() && t.life.preview().is_none());
        assert!(t.life.loss_needs_ack());
        assert_eq!(t.life.lost_strokes(), 1);
        assert!(t.life.window_title("", "", "").contains("1 stroke was not saved."));
        assert_eq!(t.life.transport().submitted, [first]);
        assert_eq!(t.life.pending().unwrap().ticket, first);
        assert_eq!(samples(&t.life), original);
        t.life.snapshot(|_, _, following| assert!(following.is_empty()));
    }
}

#[test]
fn loss_button_needs_a_fresh_idle_hit_and_matches_escape_even_during_close() {
    for input in ["Esc", "touch", "pen"] {
        let mut t = Trace::new();
        t.paint();
        t.event(pen(Kind::Down, 1, 21, 100));
        t.turn(Before { lost: true, ..Before::default() }, None, After::default());
        let tag = PaintTag { generation: t.life.shown().unwrap(), raster: 17 };
        let hit = PaintHit { tag, index: 0, lost: 1 };
        assert_eq!(t.life.lost_strokes(), 1);
        if input == "touch" {
            // A late tap cannot cancel a later live stroke or acknowledge the next loss.
            t.event(pen(Kind::Down, 2, 22, 101));
            t.life.pump_before(Before::default());
            t.life.stage_touch_control(hit);
            assert_eq!(t.life.finish_control(Some(tag)), None);
            assert_eq!(t.life.bound(), Some(PEN));
            t.life.pump_after(After { lost: true, ..After::default() });
        }
        let count = t.life.lost_strokes();
        t.life.pump_before(Before { close: true, ..Before::default() });
        t.life.pump_after(After::default());
        assert_eq!(t.life.close(), Close::ConfirmCancellation);
        t.life.pump_before(Before::default());
        for lost in [0, count + 1] {
            t.life.stage_touch_control(PaintHit { lost, ..hit });
            assert_eq!(t.life.finish_control(Some(tag)), None);
        }
        let hit = PaintHit { lost: count, ..hit };
        if input == "Esc" { t.life.acknowledge_cancel(); }
        else {
            if input == "pen" {
                t.life.packet_on(pen(Kind::Down, 3, 23, 102), Surface::Controls(Some(hit)));
                t.life.pump_after(After::default());
                assert!(t.life.bound_to_control());
                t.life.pump_before(Before::default());
                t.life.packet_on(pen(Kind::Up, 4, 24, 103), Surface::Controls(Some(hit)));
            } else {
                t.life.stage_touch_control(hit);
                assert_eq!(t.life.finish_control(None), None);
                assert_eq!(t.life.lost_strokes(), count);
                t.life.stage_touch_control(hit);
            }
            t.life.during_dispatch(false, false);
            let proved = t.life.finish_control(Some(tag)).unwrap();
            t.life.acknowledge_loss(proved.lost);
        }
        t.life.pump_after(After::default());
        assert_eq!(t.life.lost_strokes(), 0);
        assert_eq!(t.life.close(), Close::Clean);
        assert_eq!(t.life.transport().calls, 0);
    }
}
