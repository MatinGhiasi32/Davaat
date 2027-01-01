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

const TITLE_ESC_AVAILABLE: TitleAdvice = TitleAdvice { escape: true, library_uncertain: false };

const SCOPE: Scope = Scope { session: 11, library: 22, page: 33, activation: 1 };
const PEN: Device = Device::Pen { id: 8, native_device: 90 };
const TIP: PenButtons = PenButtons { barrel: false, eraser: false };

pub(crate) struct Fake {
    replies: VecDeque<Ack>, submitted: Vec<Ticket>, calls: usize, drains: usize, submit: Submit, basis: Option<InkBasis>,
    retired: Vec<Token>, delay_discard: bool, terminal: bool,
}
impl Default for Fake {
    fn default() -> Self {
        Self { replies: VecDeque::new(), submitted: Vec::new(), calls: 0, drains: 0, submit: Submit::Queued, basis: None,
            retired: Vec::new(), delay_discard: false, terminal: false }
    }
}
impl Port for Fake {
    fn ink_basis(&self) -> Option<InkBasis> { self.basis }
    fn retire_contact(&mut self, token: Token) { self.retired.push(token); }
    fn failed(&self) -> bool { self.terminal }
    fn owner_needs_settlement(&self) -> bool {
        self.terminal || (self.delay_discard && !self.retired.is_empty())
    }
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
fn heading395_full_date_offer_holds_repaint_until_maintenance() {
    let mut t = Trace::new();
    let mut browser = crate::demo_ui::browser::Browser::default();
    t.paint();
    t.turn(Before::default(), None, After::default());
    t.life.transport().submit = Submit::Full;
    let date = nightink::model::PageMinute { year: 2026, month: 12, day: 31, hour: 15, minute: 48 };
    assert!(browser.submit_date(&mut t.life, None, Some(date)));
    assert_eq!(t.life.transport().calls, 1);
    let token = t.life.pending().unwrap().ticket.token;
    for maintenance in [false, true, false] {
        t.turn(Before::default(), None, After { maintenance, ..Default::default() });
        assert!(!browser.finish_pen_redraw(&t.life) && browser.pen_redraw);
        assert_eq!(t.life.pending().unwrap().ticket.token, token);
        assert_eq!(t.life.pending().unwrap().hold, Hold::Retryable);
    }
    assert_eq!(t.life.transport().calls, 2);
    t.life.transport().submit = Submit::Rejected;
    t.turn(Before::default(), None, After { maintenance:true, ..Default::default() });
    assert!(browser.finish_pen_redraw(&t.life) && !browser.pen_redraw);
    assert!(t.life.pending().is_none() && t.life.is_current());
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
    let hit = (!probe.damaged && probe.front == Some(tag)).then_some(PaintHit { ok: None, restore: None, export: false, tag, index: 4, lost: 0 });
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
    let hit = PaintHit { ok: None, restore: None, export: false, tag, index: 4, lost: 0 };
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
    let hit = PaintHit { ok: None, restore: None, export: false, tag, index: 4, lost: 0 };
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
    // Historical name. The old title-only warning now goes to the same
    // passive message line as other notices, never to the taskbar.
    let mut t = Trace::new();
    t.paint();
    t.life.navigation_limited = true;
    let mut b = crate::demo_ui::browser::Browser::default();
    b.update_messages(1, false, t.life.messages(), None, "");
    assert_eq!(b.message_line().0, "Too much ink to show at this zoom.");
    assert_eq!(t.life.window_title("", "", ""), "Davaat");
    assert!(t.life.set_viewport(Viewport::new(1.0, 10.).unwrap()));
    t.paint();
    b.update_messages(2, false, t.life.messages(), None, "");
    assert_eq!(b.message_line().0, "");
}

#[test]
fn navigation_limit_is_a_notice_and_yields_to_ink_and_new_views() {
    let mut t = Trace::new();
    t.paint();
    t.life.navigation_limited = true;
    assert_eq!(t.life.window_title("", "", ""), "Davaat");
    assert_eq!(t.life.messages().notice, Some("Too much ink to show at this zoom."));
    assert_eq!(t.life.window_title("", SAVE_UNCONFIRMED, ""), format!("{SAVE_UNCONFIRMED} — Davaat"));
    assert_eq!(t.life.window_title("", "Nothing changed. Try again.", "Saved to example.pdf"), "Davaat");
    assert!(t.life.is_current());
    assert!(t.life.set_viewport(Viewport::new(1.0, 10.).unwrap()));
    t.paint();
    assert_eq!(t.life.window_title("", "", ""), "Davaat");
    t.life.navigation_limited = true;
    t.event(pen(Kind::Down, 1, 21, 100));
    assert!(t.life.message_hold(None));
    assert_eq!(t.life.window_title("", "", ""), "Davaat");
    t.event(pen(Kind::Up, 2, 22, 101));
    assert!(!t.life.message_hold(None) && t.life.message_hold(Some(8)));
    assert_eq!(t.life.window_title("", "", ""), "Davaat");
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
fn refused_primary_counts_each_lift_and_active_follower_once_until_acknowledged() {
    for (queued, active) in [(0, false), (1, false), (2, false), (1, true)] {
        let mut t = Trace::new();
        let view = nightink::demo_bridge::ViewSpec { viewport: t.life.viewport(), width: 96, height: 96 };
        t.life.transport().basis = Some(InkBasis { scope: SCOPE, view, revision: 1 });
        t.life.show(1);
        t.life.transport().submit = Submit::Full; // Hold the first lift through all followers.
        for tick in [1, 3, 5].into_iter().take(1 + queued) {
            t.event(pen(Kind::Down, tick, tick + 20, u64::from(tick) + 99));
            t.event(pen(Kind::Up, tick + 1, tick + 21, u64::from(tick) + 100));
        }
        t.life.snapshot(|_, first, rest| assert!(first.is_some() && rest.len() == queued));
        if active {
            t.event(pen(Kind::Down, 7, 27, 106));
            assert!(t.life.preview().is_some());
        }
        t.life.transport().submit = Submit::InkNotDrawable(crate::demo_bitmap::Error::WorkLimit);
        t.life.drive();
        let calls = t.life.transport().calls;
        let lost = 1 + queued + usize::from(active);
        assert_eq!(t.life.lost_strokes(), lost);
        assert_eq!(t.life.loss_reason(), Some(Loss::Contact));
        assert!(t.life.bound().is_none() && !t.life.has_local_overlay() && t.life.pending().is_none());
        t.life.transport().submit = Submit::Queued;
        if active { t.event(pen(Kind::Up, 8, 28, 107)); }
        t.life.drive();
        assert!(!t.life.idle_for_capture(Surface::Canvas) && !t.life.idle_for_library());
        assert!(!t.life.can_scroll_page() && !t.life.history(History::Undo));
        assert!(!t.life.request_handoff());
        let title = t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE).0;
        let count = if lost == 1 { "Stroke not saved.".into() } else { format!("{lost} strokes were not saved.") };
        assert!(title.starts_with(&count) && title.contains("Too much ink in this view."));
        assert!(title.contains("Press Esc.") && !title.contains("OK") && !title.contains("Saved"));
        assert!(title.contains("Then write in an emptier place."));
        t.event(pen(Kind::Down, 9, 29, 108));
        assert!(t.life.bound().is_none() && t.life.pending().is_none());
        assert_eq!(t.life.missed(), Some(Missed::EditorBusy));
        assert!(!t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE).0.contains("Wait, then write it again"));
        t.event(pen(Kind::Up, 10, 30, 109));
        assert_eq!(t.life.lost_strokes(), lost);
        t.turn(Before { close: true, ..Before::default() }, None, After { maintenance: true, ..After::default() });
        assert_eq!(t.life.close(), Close::ConfirmCancellation);
        let mut life = t.life.take_clean().err().expect("refused ink must block clean close");
        life.begin_dispatch(false, false);
        let tag = PaintTag { generation: life.shown().unwrap(), raster: 17 };
        let (_, _, _, exact) = crate::demo_ui::paint::ok_fixture(&life, tag);
        life.stage_touch_control(PaintHit { lost: lost + 1, ..exact });
        assert!(life.finish_control(Some(tag)).is_none());
        assert_eq!(life.lost_strokes(), lost);
        assert_eq!(life.notice(), Notice::RasterLimit);
        let title = life.title_notice("", "", "", TITLE_ESC_AVAILABLE).0;
        assert!(title.contains("Too much ink in this view. Press Esc to continue closing.") && !title.contains("OK"));
        assert!(!title.contains("Saved"));
        if active {
            life.end_dispatch(false, false);
            confirmed_loss_escape(&mut life);
        } else {
            crate::demo_ui::paint::tap_ok(&mut life, tag);
            life.end_dispatch(false, false);
        }
        assert!(!life.title_notice("", "", "", TITLE_ESC_AVAILABLE).0.contains("Wait, then write it again"));
        life.drive();
        assert_eq!(life.close(), Close::Clean);
        assert_eq!(life.lost_strokes(), 0);
        assert!(!life.window_title("", "", "").contains("Too much ink"));
        assert_eq!(life.transport().calls, calls);
        assert!(life.transport().submitted.is_empty());
    }
}

fn mixed_refusal_before_durable() -> (Trace, Ticket) {
    let mut t = Trace::new();
    t.life.show(1);
    t.event(pen(Kind::Down, 1, 21, 100));
    t.event(pen(Kind::Up, 2, 22, 101));
    let a = t.life.pending().unwrap().ticket;
    t.ack(Ack::Offer(a, Disposition::Adopted));
    t.life.drive();
    t.life.show(t.life.desired().unwrap());
    let view = nightink::demo_bridge::ViewSpec { viewport: t.life.viewport(), width: 96, height: 96 };
    t.life.transport().basis = Some(InkBasis { scope: SCOPE, view, revision: 1 });
    t.life.transport().submit = Submit::Full;
    t.event(pen(Kind::Down, 3, 23, 102));
    t.event(pen(Kind::Up, 4, 24, 103));
    t.event(pen(Kind::Down, 5, 25, 104));
    t.event(pen(Kind::Up, 6, 26, 90)); // The follower's counter went backwards.
    assert_eq!(t.life.loss_reason(), Some(Loss::PenEvidence));
    t.ack(Ack::DrainFailed(a));
    t.life.transport().submit = Submit::InkNotDrawable(crate::demo_bitmap::Error::Allocation);
    t.life.drive();
    assert_eq!(t.life.loss_reason(), Some(Loss::PenEvidence));
    assert_eq!(t.life.lost_strokes(), 2);
    assert_eq!(t.life.notice(), Notice::RasterUnverified);
    (t, a)
}

#[test]
fn refusal_preserves_pen_evidence_loss_and_an_earlier_failed_save() {
    let (mut t, a) = mixed_refusal_before_durable();
    let title = t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE).0;
    assert!(title.starts_with(SAVE_UNCONFIRMED) && title.contains("Could not check if it fits."));
    t.turn(Before { close: true, ..Before::default() }, None, After::default());
    let closing = t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE).0;
    assert!(closing.starts_with(SAVE_UNCONFIRMED) && closing.contains("2 strokes were not saved."));
    assert!(!closing.contains("Esc") && !closing.contains("OK") && !closing.contains("write"));
    assert_eq!(t.life.loss_reason(), Some(Loss::PenEvidence));
    assert!(t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE).1.is_none());
    let failed = t.life.loss_id().unwrap();
    t.life.begin_dispatch(false, false);
    assert!(!t.life.consume_loss(failed));
    t.life.end_dispatch(false, false);
    assert_eq!(t.life.loss_id(), Some(failed));
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
    assert!(t.life.save_failed());
    assert_eq!(t.life.accepted().collect::<Vec<_>>(), [a]);
    assert!(!t.life.request_handoff());
    t.ack(Ack::Durable(Ticket { attempt: a.attempt + 1, ..a }));
    t.life.drive();
    assert!(t.life.save_failed());
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
    assert_eq!(t.life.loss_id(), Some(failed));
    assert_eq!(t.life.loss_reason(), Some(Loss::PenEvidence));
    assert_eq!(t.life.lost_strokes(), 2);
    assert!(t.life.window_title("", "", "").starts_with(SAVE_UNCONFIRMED));
    assert_eq!(t.life.accepted().collect::<Vec<_>>(), [a]);
    assert_eq!(t.life.transport().submitted, [a]);
    t.ack(Ack::Durable(a));
    t.life.drive();
    assert!(!t.life.save_failed() && t.life.accepted().next().is_none());
    assert_eq!(t.life.loss_id(), Some(failed));
    assert_eq!(t.life.loss_reason(), Some(Loss::PenEvidence));
    assert_eq!(t.life.notice(), Notice::RasterUnverified);
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
    let (text, action) = t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE);
    assert_eq!(action, Some(failed));
    assert!(text.starts_with("2 strokes were not saved. Could not check if it fits."));
    assert!(t.life.loss_key_before(LossTitle::default(), 99, 100, false, true, false).is_none());
    confirmed_loss_escape(&mut t.life);
    assert_eq!(t.life.transport().submitted, [a]);
    assert_eq!(t.life.close(), Close::Clean);
}

#[test]
fn loss_button_needs_a_fresh_idle_hit_and_matches_escape_even_during_close() {
    for input in ["Esc", "touch", "pen", "mouse"] {
        let mut t = Trace::new();
        t.paint();
        t.event(pen(Kind::Down, 1, 21, 100));
        t.turn(Before { lost: true, ..Before::default() }, None, After::default());
        let tag = PaintTag { generation: t.life.shown().unwrap(), raster: 17 };
        let (_, _, _, hit) = crate::demo_ui::paint::ok_fixture(&t.life, tag);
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
        let (mut browser, scene, proof, closing_hit) = crate::demo_ui::paint::ok_fixture(&t.life, tag);
        assert_ne!(closing_hit.ok, hit.ok);
        t.life.pump_before(Before::default());
        for lost in [0, count + 1] {
            t.life.stage_touch_control(PaintHit { lost, ..hit });
            assert_eq!(t.life.finish_control(Some(tag)), None);
        }
        t.life.stage_touch_control(hit);
        assert!(t.life.finish_control(Some(tag)).is_none());
        let hit = closing_hit;
        if input == "Esc" {
            t.life.pump_after(After::default());
            confirmed_loss_escape(&mut t.life);
        } else {
            if input == "pen" || input == "mouse" {
                let packet = |kind, tick: u32| if input == "pen" {
                    pen(kind, tick, tick + 20, u64::from(tick) + 99)
                } else { mouse(kind, tick, 8., true) };
                t.life.packet_on(packet(Kind::Down, 300), Surface::Controls(Some(hit)));
                t.life.pump_after(After::default());
                assert!(t.life.bound_to_control());
                t.life.pump_before(Before::default());
                t.life.packet_on(packet(Kind::Up, 301), Surface::Controls(Some(hit)));
            } else {
                t.life.stage_touch_control(hit);
                assert_eq!(t.life.finish_control(None), None);
                assert_eq!(t.life.lost_strokes(), count);
                let mut nav = crate::view_navigation::Navigation::default();
                let mut tap = |phase, time| nav.touch(crate::view_navigation::Touch {
                    id: 8, phase, point: crate::view_navigation::Point { x: 8., y: 80. }, finger: true, time,
                }, t.life.viewport(), crate::view_navigation::Limits::new(640, 400, 1.), false, Some(hit), false);
                assert!(tap(crate::view_navigation::TouchPhase::Down, 300).is_none());
                let accepted = tap(crate::view_navigation::TouchPhase::Up, 301).unwrap();
                t.life.stage_touch_control(accepted);
            }
            t.life.during_dispatch(false, false);
            let proved = t.life.finish_control(Some(tag)).unwrap();
            let probe = PaintProbe { front: Some(tag), ..Default::default() };
            assert!(browser.finish_ok(&mut t.life, &scene, &proof, probe, proved, 301, 305));
            t.life.pump_after(After::default());
        }
        assert_eq!(t.life.lost_strokes(), 0);
        assert_eq!(t.life.close(), Close::Clean);
        assert_eq!(t.life.transport().calls, 0);
    }
}

mod pen_history {
    use super::*;

    fn at(mut p: Packet, x: f64, y: f64) -> Packet {
        p.point = Some(ViewSample { x, y, pressure: 0.5 });
        p
    }

    // Windows returns newest first. Only the envelope queue time is shared.
    fn arc() -> (Packet, [Packet; 4]) {
        let down = at(pen(Kind::Down, 10, 10, 100), 0., 20.);
        let history = [(14, 40., 20.), (13, 35., 7.), (12, 20., 0.), (11, 5., 7.)].map(|(tick, x, y)| {
            let mut p = at(pen(Kind::Move, 14, tick, 90 + u64::from(tick)), x, y);
            p.frame = tick;
            p
        });
        (down, history)
    }

    fn begin(down: Packet) -> Trace {
        let mut t = Trace::new();
        t.paint();
        t.event(down);
        assert_eq!(t.life.bound(), Some(PEN));
        t
    }

    fn batch(t: &mut Trace, current: Packet, history: &[Packet]) {
        t.life.pen_batch(envelope(Kind::Move, current.queued_ms), PenRead::Decoded(current),
            PenDownVeto::default(), Surface::Canvas, history);
    }

    fn result(down: Packet, current: Packet, history: &[Packet]) -> Vec<crate::ink::Sample> {
        let mut t = begin(down);
        t.life.pump_before(Before::default());
        batch(&mut t, current, history);
        // A second packet, even a failed read, cannot be consumed by this dispatch.
        t.life.pen_retrieved(envelope(Kind::Move, current.queued_ms), PenRead::Failed(PenFailure::Cancelled));
        t.life.pump_after(After::default());
        t.event(pen(Kind::Up, current.queued_ms.wrapping_add(1), current.input_ms.wrapping_add(1),
            if current.counter == 0 { 0 } else { current.counter + 1 }));
        assert_eq!(t.life.loss_reason(), None);
        assert_eq!(t.life.transport().submitted.len(), 1);
        samples(&t.life).to_vec()
    }

    #[test]
    fn fast_arc_is_one_ordered_batch_with_one_authoritative_endpoint() {
        let (down, h) = arc();
        let read = read_pen_history(4, |buf: &mut [usize]| {
            buf[..4].copy_from_slice(&[0, 1, 2, 3]); Some(4)
        }, |i| Some(h[i]));
        let points = result(down, h[0], &read);
        assert_eq!(points.iter().map(|q| (q.x, q.y)).collect::<Vec<_>>(),
            [(0., 20.), (5., 7.), (20., 0.), (35., 7.), (40., 20.)]);
        assert_eq!(result(down, h[0], &[]).len(), 2);
    }

    // A long merged move with two straight runs and one bend in the middle.
    fn long_bend(count: u32) -> (Packet, Vec<Packet>) {
        let middle = count / 2;
        let down = at(pen(Kind::Down, 10, 10, 100), 0., f64::from(middle));
        let h = read_pen_history(count, |buf: &mut [u32]| {
            assert_eq!(buf.len(), 65); // Includes the spare slot for detecting truncation.
            for (slot, x) in buf.iter_mut().zip((1..=count).rev()) { *slot = x; }
            Some(count)
        }, |x| {
            let mut p = pen(Kind::Move, 10 + count, 10 + x, 100 + u64::from(x));
            p.frame = 10 + x;
            Some(at(p, f64::from(x), f64::from(x.abs_diff(middle))))
        });
        (down, h)
    }

    #[test]
    fn extended_history_accepts_exact_reads_but_not_truncation_at_the_limit() {
        for count in [17, 64] {
            let (down, h) = long_bend(count);
            assert_eq!(h.len(), count as usize);
            let points = result(down, h[0], &h);
            assert_eq!(points.iter().map(|q| q.x).collect::<Vec<_>>(), [0., (count / 2) as f32, count as f32]);
        }
        let (down, h) = long_bend(64);
        let too_many = read_pen_history(64, |_: &mut [u32]| Some(65), |_| panic!("must not decode a prefix"));
        assert_eq!(result(down, h[0], &too_many), result(down, h[0], &[]));
    }

    #[test]
    fn invalid_or_failed_reads_never_replay_a_prefix() {
        let (down, h) = arc();
        let single = result(down, h[0], &[]);
        for count in [0, 1, 65, u32::MAX] {
            assert!(read_pen_history(count, |_: &mut [u8]| panic!("must not read"), |_| None).is_empty());
        }
        for count in [None, Some(0), Some(3), Some(5)] {
            let read = read_pen_history(4, |_: &mut [u8]| count, |_| Some(h[0]));
            assert!(read.is_empty());
            assert_eq!(result(down, h[0], &read), single);
        }
        // A failed native decode (e.g. cancelled flag, wrong HWND, missing pressure
        // mask or failed mapping) invalidates all the other entries too.
        for bad in 0..4 {
            let read = read_pen_history(4, |buf: &mut [usize]| {
                buf[..4].copy_from_slice(&[0, 1, 2, 3]); Some(4)
            }, |i| (i != bad).then_some(h[i]));
            assert!(read.is_empty());
            assert_eq!(result(down, h[0], &read), single);
        }
    }

    #[test]
    fn mismatches_or_overlap_keep_only_the_ordinary_result() {
        let (down, h) = arc();
        let single = result(down, h[0], &[]);
        let faults: &[fn(&mut [Packet; 4])] = &[
            |h| h.swap(1, 2), |h| h[1] = h[2], |h| h[0].frame += 1,
            |h| h[0].point.as_mut().unwrap().y += 1., |h| h[3].kind = Kind::Down,
            |h| h[1].kind = Kind::Up, |h| h[1].queued_ms -= 1,
            |h| h[1].point = None, |h| h[1].buttons.barrel = true, |h| h[1].buttons.eraser = true,
            |h| h[2].device = Device::Pen { id: 8, native_device: 91 },
            |h| h[2].device = Device::Pen { id: 9, native_device: 90 },
            |h| h[2].point.as_mut().unwrap().pressure = f32::NAN,
            |h| h[2].point.as_mut().unwrap().pressure = 1.01,
            |h| h[2].point.as_mut().unwrap().y = 1_000_001.,
            |h| h[3].counter = 100, |h| h[3].input_ms = 9, |h| h[1].counter = 0,
            |h| h[1].counter = u64::MAX, |h| h[1].input_ms = 15,
        ];
        for (i, fault) in faults.iter().enumerate() {
            let mut bad = h;
            fault(&mut bad);
            assert_eq!(result(down, h[0], &bad), single, "fault {i}");
        }
        let mut t = begin(down);
        t.event(h[3]); // The oldest history entry has already been accepted.
        t.life.pump_before(Before::default());
        batch(&mut t, h[0], &h);
        t.life.pump_after(After::default());
        assert_eq!(t.life.preview().unwrap().samples.iter().map(|q| q.x).collect::<Vec<_>>(), [0., 5., 40.]);
    }

    #[test]
    fn wrapping_time_and_tied_ticks_need_unambiguous_native_order() {
        let (mut down, mut h) = arc();
        for p in h.iter_mut().chain([&mut down]) {
            p.queued_ms = p.queued_ms.wrapping_sub(12);
            p.input_ms = p.input_ms.wrapping_sub(12);
            p.frame = p.frame.wrapping_sub(12);
        }
        assert_eq!(result(down, h[0], &h).len(), 5);
        let mut tied = h;
        for p in &mut tied { p.input_ms = down.input_ms; }
        assert_eq!(result(down, tied[0], &tied).len(), 5);
        down.counter = 0;
        for p in &mut h { p.counter = 0; }
        assert_eq!(result(down, h[0], &h).len(), 5);
        h[1].input_ms = h[2].input_ms;
        assert_eq!(result(down, h[0], &h).len(), 2);
    }

    #[test]
    fn edge_history_freezes_only_at_a_validated_crossing_before_thinning() {
        use crate::demo_ui::{Geometry, Metrics};
        for (listed, top, adjoining) in [(true, true, true), (true, false, true), (false, false, false)] {
            let g = Geometry::with_list(Metrics::new(192), 2400, 1700, false, listed).unwrap();
            for invalid in [false, true] {
                let (mut down, mut h) = arc();
                // A quarter pixel across the boundary between two nearby points:
                // the history thinner would otherwise omit the offending sample.
                let x = f64::from(g.canvas.w) - 0.1;
                let y = f64::from(g.canvas.y);
                down = at(down, if top { 0. } else { x }, if top { 0.1 } else { 20. });
                for p in &mut h {
                    let q = p.point.as_mut().unwrap();
                    let delta = if p.frame == 12 { 0.25 } else { 0. };
                    if top { q.y = y + 0.1 - delta; }
                    else { q.x = x + delta; q.y += y; }
                }
                if invalid { h[1].buttons.barrel = true; }
                let mut raw = h;
                assert_eq!(g.map_history(&mut raw), adjoining);
                let mut life = edge_life(Viewport::new(1., 0.).unwrap());
                down.point.as_mut().unwrap().y += y;
                edge_packet(&mut life, g, down, &mut []);
                assert!(!edge_packet(&mut life, g, h[0], &mut h));
                // A bad sibling invalidates the entire optional batch, not the ordinary head.
                let endpoint = h[if invalid { 0 } else { 3 }].point.unwrap();
                let preview = life.snapshot(|_, held, _| held.unwrap().clone());
                assert_eq!(preview.samples.len(), 2);
                assert_eq!((preview.samples[1].x, preview.samples[1].y), (endpoint.x as f32, endpoint.y as f32));
                edge_packet(&mut life, g, pen(Kind::Up, 15, 15, 105), &mut []);
                assert_eq!(life.loss_reason(), None);
                assert_eq!(life.transport().submitted.len(), 1);
                assert_eq!(samples(&life), preview.samples);
            }
        }
    }

    fn edge_life(view: Viewport) -> Life<Fake> {
        let mut life = Life::new(SCOPE, view, Fake::default());
        life.show(1);
        life
    }

    fn edge_packet(life: &mut Life<Fake>, g: crate::demo_ui::Geometry, mut p: Packet, h: &mut [Packet]) -> bool {
        life.begin_dispatch(false, false);
        let edges = life.map_canvas(g, &mut p, h);
        let outside = edges.outside;
        if outside { assert!(edges.ink_tail); }
        life.pen_batch_on(envelope(p.kind, p.queued_ms), PenRead::Decoded(p), Default::default(),
            Surface::Canvas, h.len().max(1) as u32, h, edges);
        assert!(!life.control_needs_recheck());
        life.end_dispatch(false, false);
        life.drive();
        outside
    }

    #[test]
    fn edge_batch_with_head_over_controls_exposes_exact_prefix_immediately() {
        let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1200, 900).unwrap();
        let mut life = edge_life(Viewport::new(1., 0.).unwrap());
        let (mut down, mut h) = arc();
        for p in h.iter_mut().chain([&mut down]) { p.point.as_mut().unwrap().y += f64::from(g.canvas.y); }
        h[0].point.as_mut().unwrap().y = 0.;
        edge_packet(&mut life, g, down, &mut []);
        assert!(edge_packet(&mut life, g, h[0], &mut h));
        let preview = life.snapshot(|_, held, _| held.unwrap().clone());
        assert_eq!(preview.samples.iter().map(|q| (q.x, q.y)).collect::<Vec<_>>(),
            [(0., 20.), (5., 7.), (20., 0.), (35., 7.)]);
        assert_eq!(life.transport().submitted.len(), 1);
        edge_packet(&mut life, g, pen(Kind::Up, 15, 15, 105), &mut []);
        assert_eq!(samples(&life), preview.samples);
        assert_eq!(life.lost_strokes(), 0);
    }

    #[test]
    fn edge_release_or_reentry_keeps_one_unstraightened_edit_and_real_save_failure() {
        let mut g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(192), 2400, 1700).unwrap();
        g.canvas.x = 280; g.canvas.w -= 280;
        let (x, y) = (f64::from(g.canvas.x), f64::from(g.canvas.y));
        for (u, v) in [(-1., 1.), (1., -1.), (f64::from(g.canvas.w), 1.), (1., f64::from(g.canvas.h))] {
            for reenter in [false, true] {
                let mut life = edge_life(Viewport::with_offset(2., -20., 200.).unwrap());
                for (kind, t, dx, dy) in [(Kind::Down, 1, 16., 100.), (Kind::Move, 51, 96., 102.), (Kind::Move, 101, 176., 100.)] {
                    let p = at(pen(kind, t, t, t.into()), x + dx, y + dy);
                    assert!(!edge_packet(&mut life, g, p, &mut []));
                }
                let prefix = life.preview().unwrap().clone();
                assert_eq!(prefix.samples.iter().map(|q| (q.x, q.y)).collect::<Vec<_>>(),
                    [(-12., 250.), (28., 251.), (68., 250.)]);
                let mut up = pen(Kind::Up, 810, 810, 810);
                if reenter {
                    assert!(edge_packet(&mut life, g, at(pen(Kind::Move, 102, 102, 102), x + u, y + v), &mut []));
                    assert_eq!(life.bound(), None);
                    assert!(!life.wants_pen_history(pen(Kind::Move, 103, 103, 103)));
                    assert!(!edge_packet(&mut life, g, at(pen(Kind::Move, 103, 103, 103), x + 8., y + 90.), &mut []));
                    assert_eq!(life.transport().submitted.len(), 1);
                } else { up = at(up, x + u, y + v); }
                assert_eq!(edge_packet(&mut life, g, up, &mut []), !reenter);
                edge_packet(&mut life, g, up, &mut []);
                assert_eq!(samples(&life), prefix.samples);
                assert_eq!(life.lost_strokes(), 0);
                assert_eq!(life.transport().submitted.len(), 1);
                let ticket = life.pending().unwrap().ticket;
                life.transport().replies.extend([Ack::Offer(ticket, Disposition::Adopted), Ack::DrainFailed(ticket)]);
                life.drive();
                assert!(life.save_failed());
                assert_eq!(life.accepted().collect::<Vec<_>>(), [ticket]);
            }
        }
    }

    #[test]
    fn edge_barrel_on_exit_preserves_ink_and_inside_still_draws() {
        let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1200, 900).unwrap();
        let y = f64::from(g.canvas.y);
        for (u, v, outside) in [(-1., 2., true), (1., f64::from(g.canvas.h), true), (4., 2., false)] {
            for kind in [Kind::Move, Kind::Up] {
                let mut life = edge_life(Viewport::new(1., 0.).unwrap());
                edge_packet(&mut life, g, at(pen(Kind::Down, 1, 1, 1), 8., y), &mut []);
                let mut p = at(pen(kind, 150, 150, 150), u, y + v);
                p.buttons.barrel = true; // Too late to turn into a lasso.
                assert_eq!(edge_packet(&mut life, g, p, &mut []), outside);
                if kind == Kind::Move { edge_packet(&mut life, g, pen(Kind::Up, 151, 151, 151), &mut []); }
                assert_eq!(life.lost_strokes(), 0);
                assert_eq!(life.transport().submitted.len(), 1);
                assert_eq!(samples(&life).len(), if outside { 1 } else { 2 });
            }
        }
    }

    #[test]
    fn edge_bottom_history_past_page_limit_still_needs_full_contact_evidence() {
        let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1200, 900).unwrap();
        let (top, height) = (f64::from(g.canvas.y), f64::from(g.canvas.h));
        let scroll = f64::from(DEMO_COORD_PT) - height;
        for fault in ["none", "nonfinite", "pressure", "order", "identity"] {
            let mut life = edge_life(Viewport::new(1., scroll).unwrap());
            let (mut down, mut h) = arc();
            for p in h.iter_mut().chain([&mut down]) { p.point.as_mut().unwrap().y += top; }
            h[2].point.as_mut().unwrap().y = top + height + 1.;
            match fault {
                "nonfinite" => h[2].point.as_mut().unwrap().y = f64::INFINITY,
                "pressure" => h[2].point.as_mut().unwrap().pressure = f32::NAN,
                "order" => h[1].counter = h[2].counter,
                "identity" => h[2].device = Device::Pen { id: 9, native_device: 90 },
                _ => {}
            }
            edge_packet(&mut life, g, down, &mut []);
            assert!(!edge_packet(&mut life, g, h[0], &mut h));
            edge_packet(&mut life, g, pen(Kind::Up, 15, 15, 105), &mut []);
            let last = samples(&life).last().unwrap();
            let expected = if fault == "none" { (5., scroll + 7.) } else { (40., scroll + 20.) };
            assert_eq!((last.x, last.y), (expected.0, expected.1 as f32), "{fault}");
            assert_eq!(life.lost_strokes(), 0);
        }
    }

    #[test]
    fn edge_exit_then_capture_loss_keeps_prefix_without_up() {
        let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1200, 900).unwrap();
        let y = f64::from(g.canvas.y);
        for (x, v) in [(12., y - 1.), (-1., y + 4.), (f64::from(g.canvas.w), y + 4.), (12., y + f64::from(g.canvas.h))] {
            let mut life = edge_life(Viewport::new(1., 0.).unwrap());
            for (kind, t, u, v) in [(Kind::Down, 1, 8., y + 1.), (Kind::Move, 2, 10., y + 2.), (Kind::Move, 3, x, v)] {
                let mut p = at(pen(kind, t, t, t.into()), u, v);
                p.verified_start = kind == Kind::Down;
                life.pump_before(Before::default());
                let edges = life.map_canvas(g, &mut p, &mut []);
                let surface = edges.surface(|| { assert_eq!(kind, Kind::Down); Surface::Canvas });
                assert_eq!(edges.may_exit(), t == 3);
                life.pen_batch_on(envelope(kind, t), PenRead::Decoded(p), Default::default(), surface, 1, &[], edges);
                // The callback can be folded at the final probe of the exit itself.
                life.pump_after(After { lost: t == 3, ..Default::default() });
            }
            assert_eq!(life.lost_strokes(), 0);
            assert_eq!(life.transport().submitted.len(), 1);
            assert_eq!(samples(&life).iter().map(|q| (q.x, q.y)).collect::<Vec<_>>(), [(8., 1.), (10., 2.)]);
        }
    }

    #[test]
    fn edge_exit_does_not_depend_on_an_eventual_lift() {
        let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1200, 900).unwrap();
        for why in ["cancel", "capture", "barrel", "late loss"] {
            let mut life = edge_life(Viewport::new(1., 0.).unwrap());
            let y = f64::from(g.canvas.y);
            edge_packet(&mut life, g, at(pen(Kind::Down, 1, 1, 1), 8., y), &mut []);
            assert!(edge_packet(&mut life, g, at(pen(Kind::Move, 2, 2, 2), 8., y - 1.), &mut []));
            life.begin_dispatch(false, false);
            match why {
                "cancel" => life.pen_retrieved(envelope(Kind::Up, 3), PenRead::Failed(PenFailure::Cancelled)),
                "capture" => life.during_dispatch(false, true),
                "barrel" => life.packet(Packet { buttons: PenButtons { barrel: true, ..TIP }, ..pen(Kind::Move, 3, 3, 3) }),
                _ => { life.packet(pen(Kind::Up, 3, 3, 3)); life.during_dispatch(false, true); }
            }
            life.end_dispatch(false, false);
            life.drive();
            assert_eq!(life.lost_strokes(), 0);
            assert_eq!(life.transport().submitted.len(), 1);
            assert!(life.pending().is_some() && life.bound().is_none());
        }
    }

    #[test]
    fn edge_fast_following_stroke_stops_at_page_limit_without_a_button_switch() {
        let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1200, 900).unwrap();
        let top = f64::from(g.canvas.y);
        let mut life = edge_life(Viewport::new(1., f64::from(DEMO_COORD_PT) - 30.).unwrap());
        let view = nightink::demo_bridge::ViewSpec { viewport: life.viewport(), width: 96, height: 96 };
        life.transport().basis = Some(InkBasis { scope: SCOPE, view, revision: 1 });
        for (t, kind) in [(1, Kind::Down), (2, Kind::Up), (3, Kind::Down), (4, Kind::Move)] {
            edge_packet(&mut life, g, at(pen(kind, t, t, t.into()), 30., top + f64::from(t)), &mut []);
        }
        let mut outside = at(pen(Kind::Move, 5, 5, 5), 30., top + 32.);
        outside.buttons.barrel = true;
        assert!(edge_packet(&mut life, g, outside, &mut []));
        assert_eq!(life.lost_strokes(), 0);
        assert_eq!(life.transport().submitted.len(), 1);
        life.snapshot(|_, _, following| {
            assert_eq!(following.len(), 1);
            assert_eq!(following[0].samples.len(), 2);
            assert_eq!(following[0].samples[1].y, DEMO_COORD_PT - 26.);
        });
    }

    #[test]
    fn edge_preflight_capture_loss_waits_only_for_a_matching_outside_ink_tail() {
        let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1200, 900).unwrap();
        let y = f64::from(g.canvas.y);
        for device in [PEN, Device::Mouse] {
            for kind in [Kind::Move, Kind::Up] {
                for case in ["outside", "inside", "different", "focus"] {
                    let mut life = edge_life(Viewport::new(1., 0.).unwrap());
                    let packet = |kind, t: u32, v, captured| at(if device == PEN {
                        pen(kind, t, t, t.into())
                    } else { mouse(kind, t, 8., captured) }, 8., v);
                    for (t, k) in [(1, Kind::Down), (2, Kind::Move)] {
                        life.pump_before(Before::default());
                        life.packet(packet(k, t, t.into(), true));
                        life.pump_after(After::default());
                    }
                    let before = Before { lost: case == "focus", ..Default::default() };
                    let deferred = life.pump_before_tail(before, true, case != "different");
                    assert_eq!(deferred, matches!(case, "outside" | "inside"));
                    let mut p = packet(kind, 3, if case == "inside" { y+4. } else { y-1. }, false);
                    let edges = life.map_canvas(g, &mut p, &mut []);
                    let exit = edges.may_exit();
                    if !exit { life.during_dispatch(false, deferred); }
                    let surface = edges.surface(|| Surface::Controls(None));
                    if device == PEN {
                        life.pen_batch_on(envelope(kind, 3), PenRead::Decoded(p), Default::default(), surface, 1, &[], edges);
                    } else { life.packet_at(p, surface, edges); }
                    life.during_dispatch(false, deferred && exit);
                    life.pump_after(After::default());
                    assert_eq!(life.lost_strokes(), usize::from(case != "outside"));
                    assert_eq!(life.transport().submitted.len(), usize::from(case == "outside"));
                    if case == "outside" { assert_eq!(samples(&life).len(), 2); }
                }
            }
        }
    }

    #[test]
    fn edge_leave_or_outside_terminal_only_finishes_the_matching_admitted_ink() {
        let mut life = edge_life(Viewport::new(1., 0.).unwrap());
        for kind in [Kind::Down, Kind::Move] {
            let t = if kind == Kind::Down { 10 } else { 20 };
            life.pump_before(Before::default());
            life.packet(pen(kind, t, t, t.into()));
            life.pump_after(After::default());
        }
        let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1200, 900).unwrap();
        let outside = (8., f64::from(g.canvas.y) - 1.);
        life.pump_before(Before::default());
        assert!(!life.pen_exit(7, 21, None, g, outside));
        assert!(!life.pen_exit(8, 19, None, g, outside));
        assert!(!life.pen_exit(8, 21, None, g, (8., f64::from(g.canvas.y) + 1.)));
        assert!(!life.pen_exit(8, 21, Some(Device::Pen { id: 8, native_device: 91 }), g, outside));
        life.pump_after(After::default());
        assert_eq!(life.bound(), Some(PEN));
        assert!(life.pending().is_none());
        let deferred = life.pump_before_tail(Before::default(), true, true);
        assert!(life.pen_exit(8, 21, None, g, outside));
        life.during_dispatch(false, deferred);
        life.pump_after(After::default());
        life.pump_before(Before::default());
        assert!(!life.pen_exit(8, 22, Some(PEN), g, outside));
        life.pen_retrieved(envelope(Kind::Up, 22), PenRead::Failed(PenFailure::DetailsUnavailable));
        life.pump_after(After::default());
        assert_eq!(life.lost_strokes(), 0);
        assert_eq!(life.transport().submitted.len(), 1);
        assert_eq!(samples(&life).len(), 2);
    }

    #[test]
    fn edge_mouse_and_shape_stop_before_controls_without_inventing_a_shape_tap() {
        use crate::shape_tool::Shape;
        let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1200, 900).unwrap();
        let y = f64::from(g.canvas.y);
        for shape in [None, Some(Shape::Line), Some(Shape::Rectangle)] {
            for drag in [true, false] {
                let mut life = edge_life(Viewport::new(1., 0.).unwrap());
                if let Some(shape) = shape { life.select_shape(shape); }
                for (kind, t, x, v) in [(Kind::Down, 1, 8., y+5.), (Kind::Move, 2, 45., y+20.),
                    (Kind::Move, 3, 80., y-1.), (Kind::Move, 4, 8., y+70.), (Kind::Up, 5, 8., y+80.)] {
                    if !drag && t == 2 { continue; }
                    life.pump_before(Before::default());
                    // Capture may already be gone when the first outside move arrives.
                    let mut p = at(mouse(kind, t, x, t != 3 || !drag), x, v);
                    let edges = life.map_canvas(g, &mut p, &mut []);
                    if t == 3 { assert!(edges.ink_tail && edges.outside); }
                    let surface = edges.surface(|| { assert_ne!(t, 3); Surface::Canvas });
                    life.packet_at(p, surface, edges);
                    assert!(!life.control_needs_recheck());
                    life.pump_after(After::default());
                }
                assert_eq!(life.lost_strokes(), 0);
                assert_eq!(life.transport().submitted.len(), usize::from(drag || shape.is_none()));
                if life.pending().is_some() { assert!(samples(&life).iter().all(|q| q.y <= 20.)); }
            }
        }
    }

    #[test]
    fn loss_or_cancel_wins_and_tools_do_not_request_history() {
        let (down, h) = arc();
        for lost in [true, false] {
            let mut t = begin(down);
            assert!(t.life.wants_pen_history(h[0]));
            assert!(!t.life.wants_pen_history(down));
            assert!(!t.life.wants_pen_history(pen(Kind::Up, 15, 15, 105)));
            t.life.pump_before(Before::default());
            if lost { t.life.during_dispatch(false, true); }
            let outcome = if lost { PenRead::Decoded(h[0]) } else { PenRead::Failed(PenFailure::Cancelled) };
            t.life.pen_batch(envelope(Kind::Move, 14), outcome, PenDownVeto::default(), Surface::Canvas, &h);
            t.life.pump_after(After::default());
            assert_eq!(t.life.loss_reason(), Some(if lost { Loss::Contact } else { Loss::PenEvidence }));
            assert!(t.life.preview().is_none() && t.life.transport().submitted.is_empty());
        }
        for barrel in [true, false] {
            let mut tool = down;
            tool.buttons = PenButtons { barrel, eraser: !barrel };
            let t = begin(tool);
            assert!(!t.life.wants_pen_history(h[0]));
        }
    }

    #[test]
    fn half_draft_stops_reads_and_all_ordinary_points_still_fit() {
        use crate::demo_view::MAX_DRAFT_SAMPLES;
        let (down, h) = long_bend(40);
        assert_eq!(h.len(), 40);
        let mut t = begin(down);
        t.life.pump_before(Before::default());
        batch(&mut t, h[0], &h);
        t.life.pump_after(After::default());
        let preview = &t.life.preview().unwrap().samples;
        assert_eq!(preview.iter().map(|q| (q.x, q.y)).collect::<Vec<_>>(), [(0., 20.), (20., 0.), (40., 20.)]);
        for i in 2..MAX_DRAFT_SAMPLES {
            let tick = i as u32 + 49;
            let p = at(pen(Kind::Move, tick, tick, u64::from(tick) + 90), i as f64 + 40., 20.);
            let n = t.life.preview().unwrap().samples.len();
            assert_eq!(t.life.wants_pen_history(p), n < MAX_DRAFT_SAMPLES / 2);
            t.event(p);
        }
        t.event(pen(Kind::Up, 5000, 5000, 5100));
        let points = samples(&t.life);
        assert_eq!(points.len(), MAX_DRAFT_SAMPLES);
        assert_eq!((points[0].x, points[1].x), (0., 40.));
        assert!(points.iter().enumerate().skip(2).all(|(i, q)| q.x == i as f32 + 40.));
    }

    #[test]
    fn thinning_preserves_bends_pressure_and_reversals_not_repeats() {
        let (down, mut h) = arc();
        for q in &mut h { q.point.as_mut().unwrap().y = 20.; }
        assert_eq!(result(down, h[0], &h).len(), 2);
        h[2].point.as_mut().unwrap().y = 20.5;
        assert_eq!(result(down, h[0], &h).len(), 2);
        h[2].point.as_mut().unwrap().y = 20.51;
        assert_eq!(result(down, h[0], &h).len(), 3);
        h[2].point.as_mut().unwrap().y = 20.;
        h[2].point.as_mut().unwrap().pressure = 0.8;
        assert!(result(down, h[0], &h).iter().any(|q| q.p == 0.8));
        h[2].point = h[0].point;
        h[1].point = h[0].point;
        h[3].point = down.point;
        assert_eq!(result(down, h[0], &h).len(), 2);
        h[2].point.as_mut().unwrap().x = 50.;
        assert_eq!(result(down, h[0], &h)[1].x, 50.);
    }
}

#[test]
fn preview_down_over_band_tabs_or_column_never_starts_ink_or_pan() {
    use crate::demo_ui::{Geometry,Metrics};
    use crate::view_navigation::{Navigation,Limits,Touch,TouchPhase,Point};
    let g=Geometry::new(Metrics::new(96),1440,880).unwrap();
    for (x,y) in [(34.,26.),(202.,90.),(1330.,198.)] {
        let mut t=Trace::new();
        t.paint();
        let tag=PaintTag { generation:t.life.shown().unwrap(),raster:2 };
        let hit=PaintHit { ok: None, restore: None, export: false, tag, index: 2, lost: 0 };
        let surface=if g.canvas_input(x,y,false) {Surface::Canvas} else {Surface::Controls(Some(hit))};
        let raw=envelope(Kind::Down,10);
        let mut queued=CopyDowns::queued(Some(raw),Some(12));
        for device in [PEN,Device::Mouse] {
            let ms=if device==PEN {10} else {12};
            assert!(if device==PEN { queued.take_pointer(raw) } else { queued.take_mouse(ms) });
            t.life.pump_before(Before::default());
            assert!(!t.life.veto_copy_start(ms,surface));
            if device==PEN {
                let mut packet=pen(Kind::Down,ms,ms,ms.into());
                packet.point=Some(ViewSample{x,y,pressure:0.5});
                t.life.pen_retrieved_surface(raw,PenRead::Decoded(packet),PenDownVeto::default(),surface);
            } else {
                let mut packet=mouse(Kind::Down,ms,x,true);
                packet.point=Some(ViewSample{x,y,pressure:0.5});
                t.life.packet_on(packet,surface);
            }
            assert!(t.life.bound_to_control());
            t.life.pump_after(After::default());
            t.life.pump_before(Before::default());
            if device==PEN {
                t.life.pen_retrieved_surface(envelope(Kind::Up,ms+1),PenRead::Decoded(pen(Kind::Up,ms+1,ms+1,(ms+1).into())),PenDownVeto::default(),surface);
            } else { t.life.packet_on(mouse(Kind::Up,ms+1,x,true),surface); }
            assert_eq!(t.life.finish_control(Some(tag)),Some(hit));
            t.life.pump_after(After::default());
            assert!(t.life.preview().is_none() && t.life.pending().is_none());
        }
        let mut nav=Navigation::default();
        let mut send=|phase|nav.touch(Touch{id:14,phase,point:Point{x,y:y-f64::from(g.canvas.y)},time:40,finger:true},
            t.life.viewport(),Limits::new(g.canvas.w,g.canvas.h,1.),g.canvas.contains(x,y),Some(hit),false);
        assert_eq!(send(TouchPhase::Down),None);
        assert_eq!(send(TouchPhase::Up),Some(hit));
        assert!(!nav.active() && nav.target.is_none());
        assert!(t.life.transport().submitted.is_empty());
    }
}

#[test]
fn navigation_copy_vetoes_only_the_queued_start_and_not_the_next_stroke() {
    // Same exact paint receipt in both cases. The only difference is whether the
    // raw Down was visible in the queue at the end of the synchronous copy.
    for device in [PEN, Device::Mouse] {
        for erase in [false, true] {
            for during_copy in [false, true] {
                let mut t = Trace::new();
                t.paint();
                let viewport = Viewport::with_offset(2., 20., 31.).unwrap();
                assert!(t.life.set_viewport(viewport));
                let (tag, receipt) = probe(&mut t, 3);
                let mut queued = CopyDowns::default();
                if during_copy {
                    if device == PEN { queued.pointer = Some(envelope(Kind::Down, 10)); }
                    else { queued.mouse = Some(10); }
                }
                assert!(t.life.settle_navigation_paint(tag, receipt));
                t.life.eraser.selected = erase && device == Device::Mouse;
                let start = |t: &mut Trace, queued: &mut CopyDowns, ms| {
                    t.life.pump_before(Before::default());
                    if device == PEN {
                        let raw = envelope(Kind::Down, ms);
                        let candidate = PenDownVeto::for_retrieval(raw, true);
                        let mut p = pen(Kind::Down, ms, ms, ms.into());
                        p.buttons.eraser = erase;
                        if !queued.take_pointer(raw) || !t.life.veto_copy_start(ms, Surface::Canvas) {
                            t.life.pen_retrieved_candidate(raw, PenRead::Decoded(p), candidate);
                        }
                    } else if !queued.take_mouse(ms) || !t.life.veto_copy_start(ms, Surface::Canvas) {
                        t.life.packet(mouse(Kind::Down, ms, 8., true));
                    }
                    t.life.pump_after(After::default());
                };
                start(&mut t, &mut queued, 10);
                if during_copy {
                    assert!(t.life.is_current() && t.life.bound().is_none() && t.life.preview().is_none());
                    assert_eq!(t.life.missed(), Some(Missed::FrameNotReady));
                    assert_eq!(t.life.window_title("", "", "").matches("Stroke missed.").count(), 1);
                    if device == PEN { t.event(pen(Kind::Up, 11, 11, 11)); }
                    else { t.event(mouse(Kind::Up, 11, 8., false)); }
                    assert!(t.life.pending().is_none() && t.life.transport().submitted.is_empty());
                    assert_eq!(t.life.lost_strokes(), 0);
                    queued.retain(CopyDowns::default()); // post-dispatch peek found no further Down
                    assert!(queued == CopyDowns::default());
                    start(&mut t, &mut queued, 12);
                }
                assert_eq!(t.life.bound(), Some(device));
                assert_eq!(t.life.missed(), None);
                assert_eq!(t.life.editing_overlay(), erase);
                let start = if erase {
                    assert!(t.life.preview().is_none());
                    t.life.eraser_path().unwrap()[0]
                } else {
                    let sample = t.life.preview().unwrap().samples[0];
                    (sample.x, sample.y)
                };
                let y = if device == PEN { 7. } else { 5. };
                assert_eq!(start, viewport.to_page(8., y).unwrap());
            }
        }
    }
}

#[test]
fn navigation_copy_marks_are_exact_single_use_and_expire_with_the_event() {
    let raw = envelope(Kind::Down, u32::MAX);
    let marks = CopyDowns::queued(Some(raw), Some(0));
    let mut q = marks;
    assert!(!q.take_pointer(PenMessage { id: 9, ..raw }));
    assert!(!q.take_pointer(raw)); // first Down consumed the pointer slot even on mismatch
    assert!(q.take_mouse(0) && !q.take_mouse(0));
    q.retain(CopyDowns::queued(Some(raw), Some(1)));
    assert!(q.take_mouse(1) && !q.take_pointer(raw)); // only the matching class advances
    q = marks;
    assert!(!q.take_pointer(envelope(Kind::Down, 0))); // same ID, later queue time
    assert!(!q.take_mouse(1));
    q = marks;
    q.retain(marks); // unrelated pump turn with both events still queued
    assert!(q.take_pointer(raw) && !q.take_pointer(raw));
    q = marks;
    q.retain(CopyDowns::default()); // event disappeared on cancellation, capture loss or switch
    assert!(!q.take_pointer(raw) && !q.take_mouse(0));
    q = marks;
    q.retain(CopyDowns::queued(Some(PenMessage { id: 9, ..raw }), Some(1)));
    assert!(q == CopyDowns::default()); // no replacement inherits either mark
    let mut t = Trace::new();
    t.paint();
    t.life.pump_before(Before::default());
    assert!(!t.life.veto_copy_start(12, Surface::Controls(None)));
    assert_eq!(t.life.missed(), None);
    t.life.pump_after(After::default());
}

#[test]
fn navigation_touch_before_queued_pen_and_eraser_keeps_the_copy_veto_until_drained() {
    let mut t = Trace::new();
    t.paint();
    let viewport = Viewport::with_offset(2., 20., 31.).unwrap();
    assert!(t.life.set_viewport(viewport));
    let (tag, receipt) = probe(&mut t, 3);
    assert!(t.life.settle_navigation_paint(tag, receipt));
    let palm = PenMessage { id: 17, ..envelope(Kind::Down, 9) };
    let head = |pointer| CopyDowns::queued(Some(pointer), None);
    let mut q = head(palm);
    assert!(q.take_pointer(palm)); // raw touch, even when later rejected as a palm
    assert!(q != CopyDowns::default()); // the pump must still run its safe post-dispatch peek
    q.retain(head(envelope(Kind::Down, 10)));
    for (ms, erase) in [(10, false), (12, true), (15, false)] {
        let raw = envelope(Kind::Down, ms);
        if ms == 15 {
            // After a drain, even a new palm immediately before the pen cannot
            // start another chain. Ordinary fast writing has no copy mark.
            assert!(q == CopyDowns::default());
            assert!(!q.take_pointer(PenMessage { queued_ms: 14, ..palm }));
            q.retain(head(raw));
        }
        t.life.pump_before(Before::default());
        let mut packet = pen(Kind::Down, ms, ms, ms.into());
        packet.buttons.eraser = erase;
        if !q.take_pointer(raw) || !t.life.veto_copy_start(ms, Surface::Canvas) {
            t.life.pen_retrieved_candidate(raw, PenRead::Decoded(packet), PenDownVeto::for_retrieval(raw, true));
        }
        let next = if ms == 10 { head(envelope(Kind::Down, 12)) } else { CopyDowns::default() };
        q.retain(next);
        t.life.pump_after(After::default());
        if ms < 15 {
            assert!(t.life.bound().is_none() && t.life.eraser_path().is_none());
            assert_eq!(t.life.missed(), Some(Missed::FrameNotReady));
            t.event(pen(Kind::Up, ms + 1, ms + 1, u64::from(ms + 1)));
            q.retain(next); // unrelated Up must not clear a still-queued start
            assert!(t.life.pending().is_none() && t.life.transport().submitted.is_empty());
        }
    }
    assert_eq!(t.life.bound(), Some(PEN));
    assert_eq!(t.life.missed(), None);
    let sample = t.life.preview().unwrap().samples[0];
    assert_eq!((sample.x, sample.y), viewport.to_page(8., 7.).unwrap());
}

#[test]
fn escape_shape_preserves_saving_and_waiting_lifts_across_repaint_and_failure() {
    use crate::{demo_ui::browser::Browser, shape_tool::Shape};
    use nightink::demo_bridge::ViewSpec;
    fn ready() -> Life<Fake> {
        let view = ViewSpec { viewport: Viewport::new(1., 0.).unwrap(), width: 128, height: 64 };
        let mut life = Life::new(SCOPE, view.viewport, Fake::default());
        life.transport().basis = Some(InkBasis { scope: SCOPE, view, revision: 1 });
        life.select_shape(Shape::Line);
        life.show(life.desired().unwrap());
        life
    }
    // Pure state transitions: no renderer or native event source.
    fn step(life: &mut Life<Fake>, kind: Kind, tick: u32, x: f64) {
        let mut p = pen(kind, tick, 20 + tick, 100 + u64::from(tick));
        if let Some(point) = p.point.as_mut() { point.x = x; }
        life.pump_before(Before::default());
        life.packet(p);
        life.pump_after(After::default());
    }
    let mut browser = Browser::default();
    for fail in [false, true] {
        let mut life = ready();
        for (tick, x) in [(1, 10.), (4, 30.)] {
            step(&mut life, Kind::Down, tick, x);
            step(&mut life, Kind::Move, tick + 1, x + 12.);
            step(&mut life, Kind::Up, tick + 2, x + 12.);
        }
        let a = life.pending().unwrap().ticket;
        assert_eq!(samples(&life)[0].x, 10.);
        life.transport().replies.push_back(Ack::Offer(a, Disposition::Adopted));
        life.drive();
        let b = life.pending().unwrap().ticket;
        assert_ne!(a.token, b.token);
        assert_eq!(b.attempt, 0);
        assert_eq!(samples(&life)[0].x, 30.);
        step(&mut life, Kind::Down, 7, 50.);
        step(&mut life, Kind::Move, 8, 62.);
        assert_eq!(life.preview().unwrap().samples[0].x, 50.);
        life.snapshot(|_, _, following| assert_eq!(following.len(), 2));
        assert!(browser.escape(&mut life));
        let stale = life.desired().unwrap();
        life.retire_frame();
        step(&mut life, Kind::Up, 9, 62.);
        assert!(life.preview().is_none() && life.bound().is_none() && !life.loss_needs_ack());
        assert!(life.transport().retired.is_empty()); // C held no reservation to discard.
        assert_eq!(life.accepted().collect::<Vec<_>>(), [a]);
        assert_eq!(life.transport().submitted, [a]);
        let held = life.snapshot(|_, _, following| {
            assert_eq!(following.len(), 1);
            (*following[0]).clone()
        });
        assert_eq!(held.samples[0].x, 30.);
        if fail {
            life.transport().replies.push_back(Ack::DrainFailed(a));
            life.show(life.desired().unwrap());
            life.drive();
            life.pump_before(Before { close: true, ..Before::default() });
            life.pump_after(After { maintenance: true, ..After::default() });
            assert!(life.save_failed() && life.window_title("", "", "").contains(SAVE_UNCONFIRMED));
            assert_eq!(life.close(), Close::RetainingEdits);
            assert_eq!(life.transport().calls, 1);
            let (port, pending, accepted, waiting) = life.into_owner(ExitReason::LoopFailed).hand_to_owner();
            assert_eq!(port.submitted, [a]);
            assert_eq!(accepted.into_iter().flatten().collect::<Vec<_>>(), [a]);
            assert!(pending.is_none());
            assert_eq!(waiting, [Pending { ticket: b, edit: Edit::Ink(held), hold: Hold::Retryable }]);
            continue;
        }
        life.transport().replies.push_back(Ack::Durable(a));
        life.show(stale);
        life.drive();
        assert!(!life.is_current());
        assert_eq!(life.transport().calls, 1);
        life.transport().submit = Submit::Full;
        life.show(life.desired().unwrap());
        life.drive();
        assert_eq!(life.transport().calls, 2);
        assert_eq!(life.pending().unwrap().ticket, b); // Full consumes no attempt.
        assert_eq!(life.pending().unwrap().edit, Edit::Ink(held));
        life.transport().submit = Submit::Queued;
        life.drive();
        let offered = Ticket { attempt: 1, ..b };
        assert_eq!(life.transport().submitted, [a, offered]);
        life.transport().replies.extend([Ack::Offer(offered, Disposition::Adopted), Ack::Durable(offered)]);
        life.drive();
        life.begin_dispatch(true, false);
        life.end_dispatch(false, false);
        assert_eq!(life.close(), Close::Clean);
        assert_eq!(life.transport().submitted, [a, offered]);
    }
    // Unlike waiting C, a standalone shape holds a reservation. Close must
    // wait for its delayed empty discard, and the late Up cannot submit it.
    let mut life = ready();
    life.transport().delay_discard = true;
    step(&mut life, Kind::Down, 1, 10.);
    step(&mut life, Kind::Move, 2, 22.);
    assert!(browser.escape(&mut life));
    step(&mut life, Kind::Up, 3, 22.);
    life.begin_dispatch(true, false);
    life.end_dispatch(false, false);
    assert_eq!(life.transport().retired.len(), 1);
    assert_eq!(life.close(), Close::RetainingEdits);
    life.transport().delay_discard = false;
    life.drive();
    assert_eq!(life.close(), Close::Clean);
    assert_eq!(life.transport().calls, 0);
}

#[test]
fn hidden_shape_loss_keeps_one_ack_and_fresh_shape_before_ok() {
    use crate::{demo_ui::{browser::Browser, Act, Metrics}, shape_tool::Shape};
    use nightink::demo_presets::PenPalette;
    let mut life = Life::new(SCOPE, Viewport::new(1., 0.).unwrap(), Fake::default());
    let mut browser = Browser::default();
    browser.take_tool(&mut life, Act::PickShape(Shape::Rectangle));
    browser.toggle_strip();
    let pens = PenPalette::default();
    let m = Metrics::new(120);
    let g = browser.geometry(m, m.px(320), m.px(232), false).unwrap();
    let scene = |life: &Life<Fake>| browser.scene_with_shape(g, Default::default(), Some(&pens),
        Default::default(), life.eraser, life.lasso, life.shape, None, life.lost_strokes(), None);
    let event = |life: &mut Life<Fake>, kind, tick| {
        let mut p = pen(kind, tick, 20 + tick, 100 + u64::from(tick));
        if kind == Kind::Move { p.point = Some(ViewSample { x: 25., y: 30., pressure: 0.6 }); }
        life.pump_before(Before::default());
        life.packet(p);
        life.pump_after(After::default());
    };
    life.show(life.desired().unwrap());
    event(&mut life, Kind::Down, 1);
    event(&mut life, Kind::Move, 2);
    assert!(life.preview().is_some());
    life.pump_before(Before { lost: true, ..Before::default() });
    life.pump_after(After::default());
    life.retire_frame();
    event(&mut life, Kind::Up, 3);
    life.show(life.desired().unwrap());
    assert!(life.preview().is_none() && life.pending().is_none());
    assert_eq!(life.loss_reason(), Some(Loss::Contact));
    let warning = scene(&life);
    assert!(warning.geometry.strip && warning.cells.len() == 1);
    assert!(warning.cells[0].action == Some(Act::Acknowledge(1)));
    assert_eq!(warning.cells[0].text, "1 stroke not saved");
    assert_eq!(warning.cells[0].rect, g.band);
    event(&mut life, Kind::Down, 4);
    assert_eq!(life.bound(), Some(PEN));
    event(&mut life, Kind::Move, 5);
    assert_eq!(life.shape, Some(Shape::Rectangle));
    let rect = life.preview().unwrap();
    assert_eq!(rect.samples.first(), rect.samples.last());
    assert!(scene(&life) == warning);
    event(&mut life, Kind::Up, 6);
    assert_eq!(life.transport().submitted.len(), 1);
    let ticket = life.pending().unwrap().ticket;
    life.transport().replies.extend([Ack::Offer(ticket, Disposition::Adopted), Ack::Durable(ticket)]);
    life.drive();
    life.show(life.desired().unwrap());
    assert_eq!(life.lost_strokes(), 1);
    life.begin_dispatch(false, false);
    let tag = PaintTag { generation: life.shown().unwrap(), raster: 19 };
    crate::demo_ui::paint::tap_ok(&mut life, tag);
    life.end_dispatch(false, false);
    assert!(!life.loss_needs_ack());
    assert_eq!(life.shape, Some(Shape::Rectangle));
    assert!(scene(&life).cells.iter().any(|c| c.text == "Write" && c.selected));
}

#[test]
fn deferred_find_enter_is_single_use_and_rejects_provisional_lost_or_changed_paint() {
    for case in ["same", "provisional", "damaged", "changed", "loss", "close", "cancel"] {
        let mut life = Life::new(SCOPE, Viewport::new(1.0, 0.0).unwrap(), Fake::default());
        let tag = PaintTag { generation: life.desired().unwrap(), raster: 7 };
        let hit = PaintHit { ok: None, restore: None, tag, index: 4, lost: 0, export: false };
        life.show(tag.generation);
        life.pump_before(Before::default());
        let probe = PaintProbe { receipt: Some(tag), front: Some(tag), damaged: false };
        if case == "provisional" {
            life.presentation_before(probe);
            assert!(life.presentation_needs_recheck());
        }
        life.stage_touch_control(hit);
        assert_eq!(life.control_needs_recheck(), case != "provisional");
        life.during_dispatch(case == "close", case == "loss");
        if case == "cancel" {
            life.cancel_touch_control();
        }
        life.presentation_after(probe);
        let exact = match case {
            "damaged" => None,
            "changed" => Some(PaintTag { raster: 8, ..tag }),
            _ => Some(tag),
        };
        assert_eq!(life.finish_control(exact), (case == "same").then_some(hit), "{case}");
        assert_eq!(life.finish_control(Some(tag)), None);
        life.pump_after(After::default());
        assert!(life.transport().submitted.is_empty());
    }
}

// Synthetic, portable receipts. These never imply that the native caption or pixels were shown.
pub(crate) fn closing_loss() -> Life<Fake> {
    let mut life = Life::new(SCOPE, Viewport::new(1., 0.).unwrap(), Fake::default());
    life.show(life.desired().unwrap());
    life.pump_before(Before::default());
    life.packet(pen(Kind::Down, 1, 21, 100));
    life.pump_after(After::default());
    assert_eq!(life.bound(), Some(PEN));
    life.resize_or_presentation_lost();
    life.pump_before(Before { close: true, ..Default::default() });
    life.pump_after(After::default());
    assert!(life.shown().is_none());
    assert_eq!(life.close(), Close::ConfirmCancellation);
    life
}

pub(crate) fn publish_closing<P: crate::demo_adapter::DesktopPort>(life: &Life<P>, proof: &mut LossTitle, at: u32) {
    let (text, action) = life.title_notice("", "", "", TITLE_ESC_AVAILABLE);
    let id = action.expect("settled loss with the closing instruction");
    assert!(text.contains("Press Esc to continue closing.") && !text.contains("OK"));
    assert!(proof.prepare(false, action, u64::from(at)));
    proof.published(id, true, life.settled_loss(), u64::from(at));
    assert!(life.loss_key_before(*proof, at, u64::from(at)+2, false, true, false).is_none());
}

pub(crate) fn confirmed_loss_escape<P: crate::demo_adapter::DesktopPort>(life: &mut Life<P>) {
    let mut b = crate::demo_ui::browser::Browser::default();
    confirmed_loss_escape_in(life, &mut b, &mut LossTitle::default());
}

pub(crate) fn confirmed_loss_escape_in<P: crate::demo_adapter::DesktopPort>(
    life: &mut Life<P>, b: &mut crate::demo_ui::browser::Browser, proof: &mut LossTitle,
) {
    publish_closing(life, proof, 100);
    let captured = b.loss_route(life);
    assert!(captured.is_some());
    let key = life.loss_key_before(*proof, 101, 102, false, true, false).unwrap();
    life.pump_before(Before::default());
    let mut terminal = false;
    assert!(!b.route_escape(life, &mut terminal));
    assert!(terminal && b.loss_route(life) == captured);
    life.during_dispatch(false, false);
    let blocked = !b.prepare_loss_key(life, captured);
    assert!(!blocked);
    assert!(life.finish_loss_key(proof, key, 103, true, blocked));
    assert_eq!(*proof, LossTitle::default());
    life.pump_after(After::default());
    assert!(!life.loss_needs_ack());
    assert_eq!(life.lost_strokes(), 0);
    assert_eq!(life.close(), Close::Clean);
    assert!(life.loss_key_before(*proof, 104, 105, false, true, false).is_none());
}

pub(crate) fn refused_lifts(count: u32, error: crate::demo_bitmap::Error) -> Life<Fake> {
    let mut t = Trace::new();
    t.life.show(1);
    let view = nightink::demo_bridge::ViewSpec { viewport: t.life.viewport(), width: 96, height: 96 };
    t.life.transport().basis = Some(InkBasis { scope: SCOPE, view, revision: 1 });
    t.life.transport().submit = Submit::Full;
    for i in 0..count {
        let n = 1 + 2*i;
        t.event(pen(Kind::Down, n, n+20, 99+u64::from(n)));
        t.event(pen(Kind::Up, n+1, n+21, 100+u64::from(n)));
    }
    t.life.transport().submit = Submit::InkNotDrawable(error);
    t.life.drive();
    assert_eq!(t.life.lost_strokes(), count as usize);
    t.life
}

#[test]
fn same_count_is_not_the_same_loss_and_closing_needs_its_own_identity() {
    let mut t = Trace::new();
    t.life.show(1);
    let lose = |t: &mut Trace, tick: u32| {
        t.event(pen(Kind::Down, tick, tick + 20, 100 + u64::from(tick)));
        assert_eq!(t.life.bound(), Some(PEN));
        t.turn(Before { lost: true, ..Before::default() }, None, After::default());
        assert_eq!(t.life.lost_strokes(), 1);
        assert_eq!(t.life.loss_reason(), Some(Loss::Contact));
    };
    lose(&mut t, 1);
    let first = t.life.loss_id().unwrap();
    assert!(!t.life.consume_loss(first));
    t.life.transport().delay_discard = true;
    t.life.begin_dispatch(false, false);
    assert!(!t.life.consume_loss(first));
    t.life.end_dispatch(false, false);
    t.life.transport().delay_discard = false;
    t.life.begin_dispatch(false, false);
    assert!(t.life.consume_loss(first));
    assert!(!t.life.consume_loss(first));
    t.life.end_dispatch(false, false);
    lose(&mut t, 3);
    let second = t.life.loss_id().unwrap();
    assert_ne!(first, second);
    t.life.begin_dispatch(false, false);
    assert!(!t.life.consume_loss(first));
    t.life.during_dispatch(true, false);
    assert!(!t.life.consume_loss(second));
    t.life.end_dispatch(false, false);
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
    let closing = t.life.loss_id().unwrap();
    assert_ne!(closing, second);
    t.life.begin_dispatch(false, false);
    t.life.during_dispatch(false, true);
    assert!(!t.life.consume_loss(closing));
    t.life.end_dispatch(false, false);
    t.life.retire_frame();
    assert!(!t.life.is_current());
    confirmed_loss_escape(&mut t.life);
    assert!(!t.life.is_current());
    assert_eq!(t.life.transport().calls, 0);
}

#[test]
fn ordinary_loss_cannot_clear_during_a_later_lift_or_after_its_refusal() {
    let mut t = Trace::new();
    t.life.show(1);
    t.event(pen(Kind::Down, 1, 21, 100));
    t.turn(Before { lost: true, ..Before::default() }, None, After::default());
    let old = t.life.loss_id().unwrap();
    t.life.transport().submit = Submit::Full;
    t.event(pen(Kind::Down, 3, 23, 102));
    assert_eq!(t.life.bound(), Some(PEN));
    t.event(pen(Kind::Up, 4, 24, 103));
    let pending = t.life.pending().unwrap().ticket;
    t.life.begin_dispatch(false, false);
    assert!(!t.life.consume_loss(old));
    assert_eq!(t.life.pending().unwrap().ticket, pending);
    t.life.end_dispatch(false, false);
    t.life.transport().submit = Submit::InkNotDrawable(crate::demo_bitmap::Error::WorkLimit);
    t.life.drive();
    assert!(t.life.pending().is_none());
    let current = t.life.settled_loss().unwrap();
    assert_ne!(current, old);
    t.life.begin_dispatch(false, false);
    assert!(!t.life.consume_loss(old));
    assert_eq!(t.life.lost_strokes(), 2);
    assert_eq!(t.life.notice(), Notice::RasterLimit);
    t.life.end_dispatch(false, false);
    assert!(t.life.transport().submitted.is_empty());
}

#[test]
fn loss_title_requires_a_successful_current_write_and_strictly_later_key() {
    let mut t = Trace::new();
    t.life.show(1);
    t.event(pen(Kind::Down, 1, 21, 100));
    t.turn(Before { lost: true, ..Before::default() }, None, After::default());
    t.life.retire_frame();
    let (_, action) = t.life.title_notice("Cannot refresh the page.", "", "", TITLE_ESC_AVAILABLE);
    let id = action.unwrap();
    let mut p = LossTitle::default();
    let shown = u64::from(u32::MAX) - 1;
    let now = shown + 4;
    for (ok, after) in [(false, action), (true, None)] {
        assert!(p.prepare(false, action, shown));
        p.published(id, ok, after, shown);
        assert_eq!(p.escape(action, 0, now, false, true, false), None);
    }
    assert!(p.prepare(false, action, shown));
    p.published(id, true, action, shown);
    assert!(!p.prepare(false, action, now));
    for time in [u32::MAX - 2, u32::MAX - 1, 3, 2 + (1 << 31)] {
        assert_eq!(p.escape(action, time, now, false, true, false), None);
    }
    for (repeat, focus, interrupted) in [(true, true, false), (false, false, false), (false, true, true)] {
        assert_eq!(p.escape(action, 0, now, repeat, focus, interrupted), None);
    }
    assert_eq!(p.escape(action, 0, now, false, true, false), action);
    assert_eq!(p.escape(action, 2, now, false, true, false), action);
    assert_eq!(p.escape(action, 0, shown - 1, false, true, false), None);
    let expiry = shown + (1u64 << 31);
    assert_eq!(p.escape(action, expiry as u32, expiry, false, true, false), None);
    assert!(p.prepare(false, action, expiry));
    p.published(id, true, action, expiry);
    assert!(!p.prepare(false, None, expiry));
    assert!(p.prepare(false, action, expiry));
    p.published(id, true, action, expiry);
    t.turn(Before { close: true, ..Before::default() }, None, After::default());
    let (title, closing) = t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE);
    assert!(title.contains("Press Esc to continue closing.") && !title.contains("OK"));
    assert_ne!(closing, action);
    assert!(p.prepare(false, closing, expiry));
    p.published(id, true, closing, expiry);
    assert_eq!(p.escape(closing, expiry as u32 + 1, expiry + 1, false, true, false), None);
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
}

#[test]
fn one_escape_cannot_create_and_ack_loss_or_cross_a_close_or_focus_boundary() {
    let mut t = Trace::new();
    let mut browser = crate::demo_ui::browser::Browser::default();
    let mut title = LossTitle::default();
    t.life.show(1);
    t.event(pen(Kind::Down, 1, 21, 100));
    assert!(t.life.loss_key_before(title, 9, 10, false, true, false).is_none());
    t.life.pump_before(Before { lost: true, ..Before::default() });
    let mut terminal = false;
    assert!(!browser.route_escape(&mut t.life, &mut terminal));
    assert!(terminal);
    t.life.pump_after(After::default());
    assert_eq!(t.life.lost_strokes(), 1);
    let id = t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE).1.unwrap();
    title.published(id, true, Some(id), 20);
    let key = t.life.loss_key_before(title, 21, 22, false, true, false).unwrap();
    t.life.pump_before(Before::default());
    assert!(!browser.route_escape(&mut t.life, &mut terminal) && terminal);
    t.life.during_dispatch(true, false);
    assert!(!t.life.finish_loss_key(&mut title, key, 23, true, false));
    t.life.pump_after(After::default());
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
    t.life.retire_frame();
    for (tick, focused, invalidate, expected) in [(30, false, false, false),
        (40, true, true, false), (50, true, false, true)] {
        let closing = t.life.title_notice("Cannot refresh the page.", "", "", TITLE_ESC_AVAILABLE).1.unwrap();
        title.published(closing, true, Some(closing), tick);
        let key = t.life.loss_key_before(title, tick as u32 + 1, tick + 2, false, true, false).unwrap();
        t.life.pump_before(Before::default());
        assert!(!browser.route_escape(&mut t.life, &mut terminal) && terminal);
        if invalidate { title.invalidate(); }
        assert_eq!(t.life.finish_loss_key(&mut title, key, tick + 3, focused, false), expected);
        t.life.pump_after(After::default());
        assert_eq!(t.life.close(), if expected { Close::Clean } else { Close::ConfirmCancellation });
        assert!(!t.life.is_current());
    }
}

#[test]
fn cancelling_another_active_contact_keeps_the_older_loss_and_the_new_one() {
    let mut t = Trace::new();
    let mut browser = crate::demo_ui::browser::Browser::default();
    t.life.show(1);
    t.event(pen(Kind::Down, 1, 21, 100));
    t.turn(Before { lost: true, ..Before::default() }, None, After::default());
    let first = t.life.loss_id().unwrap();
    t.event(pen(Kind::Down, 3, 23, 102));
    assert_eq!(t.life.bound(), Some(PEN));
    assert!(t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE).1.is_none());
    t.life.pump_before(Before::default());
    let mut terminal = false;
    assert!(!browser.route_escape(&mut t.life, &mut terminal));
    assert!(!terminal && t.life.bound() == Some(PEN));
    t.life.pump_after(After::default());
    assert_eq!(t.life.loss_id(), Some(first));
    t.life.cancel_without_ack();
    assert!(t.life.bound().is_none() && t.life.pending().is_none());
    assert_eq!(t.life.lost_strokes(), 2);
    assert_ne!(t.life.loss_id(), Some(first));
    t.event(pen(Kind::Up, 4, 24, 103));
    assert_eq!(t.life.lost_strokes(), 2);
    assert!(t.life.transport().submitted.is_empty());
    t.turn(Before { close: true, ..Before::default() }, None, After::default());
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
    confirmed_loss_escape(&mut t.life);
}

#[test]
fn discard_delays_action_then_renews_without_front() {
    let mut t = Trace::new();
    t.life.show(1);
    t.life.transport().delay_discard = true;
    t.event(pen(Kind::Down, 1, 21, 100));
    t.life.resize_or_presentation_lost();
    t.turn(Before { close: true, ..Default::default() }, None, After::default());
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
    assert_eq!(t.life.transport().retired.len(), 1);
    assert!(t.life.settled_loss().is_none());
    assert!(!t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE).0.contains("Esc"));
    t.life.transport().delay_discard = false;
    t.life.drive();
    assert!(t.life.settled_loss().is_some());
    assert!(t.life.shown().is_none());
    assert!(t.life.title_notice("", "", "", TITLE_ESC_AVAILABLE).0.contains("Press Esc to continue closing."));
    assert_eq!(t.life.close(), Close::ConfirmCancellation);
    confirmed_loss_escape(&mut t.life);
}

#[test]
fn library_caption_keeps_ordinary_restore_pending_and_list_precedence() {
    use crate::demo_ui::{browser::Browser, Status};
    let mut b = Browser::default();
    b.query_status = Status::Warning("List unavailable");
    b.status = Status::Info("Saved");
    assert_eq!(b.library_caption(false).0, "Saved");
    b.status = Status::Info("Library updated");
    assert_eq!(b.library_caption(false).0, "List unavailable");
    b.strip = true;
    assert_eq!(b.library_caption(false).0, "Library updated");
    b.action_pending = true;
    assert_eq!(b.library_caption(false).0, "");
    b.restore_message = "Restore paused".into();
    let (text, advice) = b.library_caption(false);
    assert_eq!(text, "Restore paused");
    assert!(!advice.escape && !advice.library_uncertain);
}

#[test]
fn uncertain_library_caption_overrides_stale_hints_without_authorizing_a_loss() {
    use crate::demo_ui::{browser::Browser, Status};
    let mut plain = Trace::new();
    plain.life.show(1);
    for (status, query) in [(Status::Info("Saved"), Status::Uncertain),
                            (Status::Uncertain, Status::Warning("List unavailable"))] {
        let mut b = Browser::default();
        b.status = status;
        b.query_status = query;
        let mut life = closing_loss();
        let id = life.settled_loss().unwrap();
        for pending in [false, true] {
            b.action_pending = pending;
            for restore in ["", "Restore paused"] {
                b.restore_message = restore.into();
                let (library, advice) = b.library_caption(false);
                assert_eq!(library, SAVE_UNCONFIRMED);
                assert!(advice.library_uncertain && !advice.escape);
                let (title, action) = plain.life.title_notice("", library, "", advice);
                assert_eq!(title, format!("{SAVE_UNCONFIRMED} — Davaat"));
                assert!(action.is_none());

                let escape = b.loss_route(&mut life).is_some();
                assert_eq!(escape, !pending);
                let (library, advice) = b.library_caption(escape);
                let (title, action) = life.title_notice("", library, "", advice);
                assert_eq!(action, escape.then_some(id));
                assert_eq!(title.contains("Press Esc to acknowledge."), escape);
                assert_eq!(title.contains("Esc"), escape);
                assert!(title.contains("1 stroke was not saved.") && title.contains(SAVE_UNCONFIRMED));
                for stale in ["Saved", "List unavailable", "Restore paused", "continue closing", "write", "again", "OK"] {
                    assert!(!title.contains(stale));
                }
            }
        }
        // Even positive wording input cannot overcome unsettled discard or failed custody.
        b.action_pending = false;
        life.transport().delay_discard = true;
        let (mut failed, _) = mixed_refusal_before_durable();
        failed.turn(Before { close: true, ..Default::default() }, None, After::default());
        assert!(failed.life.save_failed());
        let (library, advice) = b.library_caption(true);
        for blocked in [&mut life, &mut failed.life] {
            assert!(b.loss_route(blocked).is_none() && blocked.settled_loss().is_none());
            let (title, action) = blocked.title_notice("", library, "", advice);
            assert!(action.is_none() && title.contains(SAVE_UNCONFIRMED));
            assert!(!title.contains("Esc") && !title.contains("OK") && !title.contains("write"));
        }
    }
}

#[test]
fn wide_refusal_prompts_only_after_discard_settles_and_the_scene_rebinds() {
    let b = crate::demo_ui::browser::Browser::default();
    let m = crate::demo_ui::Metrics::new(192);
    let g = crate::demo_ui::Geometry::layout(m, m.px(520), m.px(400), true).unwrap();
    for (error, why) in [(crate::demo_bitmap::Error::WorkLimit, "Too much ink here."),
                         (crate::demo_bitmap::Error::Allocation, "Could not check it.")] {
        let mut t = Trace::new();
        t.life.show(1);
        t.life.transport().submit = Submit::Full;
        t.event(pen(Kind::Down, 1, 21, 100));
        t.event(pen(Kind::Up, 2, 22, 101));
        let token = t.life.pending().unwrap().ticket.token;
        t.life.transport().submit = Submit::InkNotDrawable(error);
        t.life.drive();
        // Model the bridge's still-unsettled empty discard for this exact reservation.
        t.life.transport().delay_discard = true;
        t.life.transport().retire_contact(token);
        let id = t.life.loss_id().unwrap();
        let tag = PaintTag { generation: t.life.shown().unwrap(), raster: 12 };
        let mut scene = b.scene(g, Default::default(), Some(&nightink::demo_presets::PenPalette::default()),
            Default::default(), t.life.eraser, t.life.lasso, None, t.life.lost_strokes(), None);
        b.bind_loss(&mut scene, &t.life);
        assert!(t.life.settled_loss().is_none());
        assert_eq!(scene.cells[0].text, format!("1 stroke not saved. {why}"));
        let room = crate::demo_ui::paint::assert_loss_drawing(&scene, false, None);
        assert!(b.control_hit(&scene, 0, tag).is_none());
        t.life.transport().delay_discard = false;
        t.life.drive();
        assert_eq!(t.life.settled_loss(), Some(id));
        assert!(b.control_hit(&scene, 0, tag).is_none());
        assert_eq!(crate::demo_ui::paint::assert_loss_drawing(&scene, false, None), room);
        b.bind_loss(&mut scene, &t.life);
        assert_eq!(scene.cells[0].text, format!("1 stroke not saved. {why} Tap OK."));
        assert_eq!(crate::demo_ui::paint::assert_loss_drawing(&scene, true, None), room);
        assert!(b.control_hit(&scene, 0, tag).is_some());
        assert!(t.life.transport().submitted.is_empty());
    }
}

fn loss_strip(life: &Life<Fake>, dip: i32) -> crate::demo_ui::Chrome {
    let b = crate::demo_ui::browser::Browser::default();
    let m = crate::demo_ui::Metrics::new(192);
    let g = crate::demo_ui::Geometry::layout(m, m.px(dip), m.px(400), true).unwrap();
    let mut scene = b.scene_with_shape(g, Default::default(), Some(&nightink::demo_presets::PenPalette::default()),
        Default::default(), life.eraser, life.lasso, Some(crate::shape_tool::Shape::Line),
        None, life.lost_strokes(), None);
    b.bind_loss(&mut scene, life);
    scene
}

#[test]
fn ordinary_loss_strip_stays_identical_through_a_fresh_stroke_until_save_failure() {
    for w in [320, 519, 520] {
        let mut t = Trace::new();
        t.life.show(1);
        t.event(pen(Kind::Down, 1, 21, 100));
        t.turn(Before { lost: true, ..Default::default() }, None, After::default());
        let before = loss_strip(&t.life, w);
        assert_eq!(before.cells[0].text, if w < 520 { "1 stroke not saved" }
            else { "1 stroke was not saved. Please write it again." });
        let stable = |life: &Life<Fake>| {
            let now = loss_strip(life, w);
            assert!(now.cells[0] == before.cells[0]);
            crate::demo_ui::paint::assert_loss_drawing(&now, true, Some("Line active"));
        };
        let id = t.life.settled_loss().unwrap();
        stable(&t.life);
        t.event(pen(Kind::Down, 3, 23, 102));
        assert_eq!(t.life.bound(), Some(PEN));
        assert!(t.life.settled_loss().is_none());
        stable(&t.life);
        t.event(pen(Kind::Up, 4, 24, 103));
        let ticket = t.life.pending().unwrap().ticket;
        stable(&t.life);
        t.ack(Ack::Offer(ticket, Disposition::Adopted));
        t.life.drive();
        assert_eq!(t.life.accepted().next(), Some(ticket));
        stable(&t.life);
        t.ack(Ack::DrainFailed(ticket));
        t.life.drive();
        assert!(t.life.save_failed());
        let failed = loss_strip(&t.life, w);
        assert_eq!(failed.cells[0].text, if w < 520 { "1 stroke not saved" } else { "1 stroke not saved." });
        crate::demo_ui::paint::assert_loss_drawing(&failed, false, None);
        t.ack(Ack::Durable(ticket));
        t.life.drive();
        assert_eq!(t.life.settled_loss(), Some(id));
        stable(&t.life);
    }
}

#[test]
fn closing_loss_strip_never_prompts_rewrite_and_save_failure_has_priority() {
    for w in [320, 519, 520] {
        let mut life = closing_loss();
        let ready = loss_strip(&life, w);
        assert_eq!(ready.cells[0].text, if w < 520 { "1 stroke not saved" } else { "1 stroke not saved. Tap OK to close." });
        let slot = crate::demo_ui::paint::assert_loss_drawing(&ready, true, None);
        life.transport().delay_discard = true;
        assert!(life.settled_loss().is_none());
        let blocked = loss_strip(&life, w);
        assert_eq!(blocked.cells[0].text, if w < 520 { "1 stroke not saved" } else { "1 stroke not saved." });
        assert_eq!(crate::demo_ui::paint::assert_loss_drawing(&blocked, false, None), slot);

        let (mut t, ticket) = mixed_refusal_before_durable();
        for close in [false, true] {
            if close { t.turn(Before { close, ..Default::default() }, None, After::default()); }
            assert!(t.life.save_failed() && t.life.refusal().is_some());
            let failed = loss_strip(&t.life, w);
            assert_eq!(failed.cells[0].text, if w < 520 { "2 strokes not saved" } else { "2 strokes not saved." });
            crate::demo_ui::paint::assert_loss_drawing(&failed, false, None);
        }
        t.ack(Ack::Durable(ticket));
        t.life.drive();
        let closing = loss_strip(&t.life, w);
        assert_eq!(closing.cells[0].text, if w < 520 { "2 strokes not saved" } else { "2 strokes not saved. Tap OK to close." });
        crate::demo_ui::paint::assert_loss_drawing(&closing, true, None);
    }
}

#[test]
fn equal_loss_pixels_do_not_reuse_the_old_target_or_deadline() {
    let mut t = Trace::new();
    t.life.show(1);
    let tag = PaintTag { generation: 1, raster: 9 };
    let lose = |t: &mut Trace, tick: u32| {
        t.event(pen(Kind::Down, tick, tick + 20, 100 + u64::from(tick)));
        t.turn(Before { lost: true, ..Default::default() }, None, Default::default());
    };
    lose(&mut t, 1);
    let (mut b, old, proof, first) = crate::demo_ui::paint::ok_fixture(&t.life, tag);
    let probe = PaintProbe { front: Some(tag), ..Default::default() };
    t.life.begin_dispatch(false, false);
    t.life.stage_touch_control(first);
    let hit = t.life.finish_control(Some(tag)).unwrap();
    assert!(b.finish_ok(&mut t.life, &old, &proof, probe, hit, 301, 305));
    t.life.end_dispatch(false, false);
    lose(&mut t, 3);
    let (_, new, fresh, second) = crate::demo_ui::paint::ok_fixture(&t.life, tag);
    assert_eq!(first.lost, second.lost);
    assert_ne!(first, second);
    assert_eq!(old.cells[0].text, new.cells[0].text);
    assert!(!proof.ok_ready(&new, second, 301, 305));
    assert!(proof.set(Some((&old, &new))).is_none());
    assert!(proof.get().is_none());
    t.life.begin_dispatch(false, false);
    t.life.stage_touch_control(first);
    assert!(t.life.finish_control(Some(tag)).is_none());
    assert!(b.stage_command(&new, first, &mut t.life).is_none());
    assert!(!fresh.ok_ready(&new, second, 299, 305));
    assert!(!fresh.ok_ready(&new, second, 306, 305));
    assert!(!fresh.ok_ready(&new, second, 301, 100 + (1u64 << 31)));
    t.life.stage_touch_control(second);
    let hit = t.life.finish_control(Some(tag)).unwrap();
    assert!(!b.finish_ok(&mut t.life, &new, &fresh, PaintProbe { damaged: true, ..probe }, hit, 301, 305));
    t.life.end_dispatch(false, false);
    assert_eq!(t.life.lost_strokes(), 1);
}

#[test]
fn final_ok_recheck_fails_after_an_interruption_or_owner_change() {
    for why in ["close", "loss", "discard", "failed", "action", "retire"] {
        let mut life = closing_loss();
        life.show(life.desired().unwrap());
        let tag = PaintTag { generation: life.shown().unwrap(), raster: 11 };
        let (mut b, scene, pp, hit) = crate::demo_ui::paint::ok_fixture(&life, tag);
        let before = life.loss_id();
        life.begin_dispatch(false, false);
        life.stage_touch_control(hit);
        let hit = life.finish_control(Some(tag)).unwrap();
        match why {
            "close" => life.during_dispatch(true, false),
            "loss" => life.during_dispatch(false, true),
            "discard" => {
                assert_eq!(life.transport().retired.len(), 1);
                life.transport().delay_discard = true;
            }
            "failed" => life.transport().terminal = true,
            "action" => b.action_pending = true,
            _ => pp.withdraw(),
        }
        let probe = PaintProbe { front: Some(tag), ..Default::default() };
        assert!(!b.finish_ok(&mut life, &scene, &pp, probe, hit, 301, 305));
        life.end_dispatch(false, false);
        assert_eq!(life.loss_id(), before);
        assert_eq!(life.close(), Close::ConfirmCancellation);
    }
}

#[test]
fn forced_owner_keeps_lone_refusal_without_inventing_a_payload() {
    for (error, why) in [(crate::demo_bitmap::Error::WorkLimit, "too much ink here"),
                         (crate::demo_bitmap::Error::Allocation, "could not check it")] {
        let mut t = Trace::new();
        t.life.show(1);
        t.life.transport().submit = Submit::InkNotDrawable(error);
        t.event(pen(Kind::Down, 1, 21, 100));
        t.event(pen(Kind::Up, 2, 22, 101));
        assert!(!t.life.request_handoff());
        let (port, front) = crate::bridge_port::FrontCustody::from_owner(
            t.life.into_owner(ExitReason::WindowDestroyed));
        assert!(port.submitted.is_empty() && front.waiting_lifts().is_empty());
        let mut text = String::new();
        front.report(None, |s| text.push_str(s));
        assert!(text.contains("Unacknowledged ink loss: 1.") && text.contains(why));
        assert!(!text.contains("whole completed stroke") && !text.contains("incomplete contact"));
    }
}

#[test]
fn terminal_accepted_waiting_and_last_contact_stay_distinct() {
    for mode in ["forced", "resize", "evidence", "veto"] {
        let mut t = Trace::new();
        let view = nightink::demo_bridge::ViewSpec { viewport: t.life.viewport(), width: 96, height: 96 };
        t.life.transport().basis = Some(InkBasis { scope: SCOPE, view, revision: 1 });
        t.life.show(1);
        for tick in [1u32, 3] {
            t.event(pen(Kind::Down, tick, tick + 20, 99 + u64::from(tick)));
            t.event(pen(Kind::Up, tick + 1, tick + 21, 100 + u64::from(tick)));
        }
        let a = t.life.pending().unwrap().ticket;
        t.ack(Ack::Offer(a, Disposition::Adopted));
        t.life.drive();
        let b = t.life.pending().unwrap().ticket;
        let held = t.life.snapshot(|_, _, rest| (*rest[0]).clone());
        t.event(pen(Kind::Down, 5, 25, 104));
        assert_eq!(t.life.bound(), Some(PEN));
        t.life.transport().terminal = true;
        t.ack(Ack::DrainFailed(a));
        t.life.drive();
        if mode == "evidence" { t.event(pen(Kind::Up, 6, 26, 90)); }
        if mode == "veto" {
            t.life.begin_dispatch(false, false);
            t.life.packet(pen(Kind::Up, 6, 26, 105));
            t.life.end_dispatch(false, true);
        }
        if mode != "forced" {
            for _ in 0..2 {
                t.life.resize_or_presentation_lost();
                assert!(t.life.withdraw_failed_snapshot());
                t.life.drive();
            }
            assert_eq!(t.life.lost_strokes(), 1);
        }
        assert!(!t.life.request_handoff());
        let owner = t.life.into_owner(ExitReason::LoopFailed);
        assert_eq!(owner.accepted().collect::<Vec<_>>(), [a]);
        let (port, front) = crate::bridge_port::FrontCustody::from_owner(owner);
        assert_eq!(port.submitted, [a]);
        assert_eq!(port.calls, 1);
        let waiting = front.waiting_lifts();
        assert_eq!(waiting.len(), 1 + usize::from(mode == "veto"));
        assert_eq!(waiting[0], Pending { ticket: b, edit: Edit::Ink(held), hold: Hold::Retryable });
        if mode == "veto" { assert_eq!(waiting[1].hold, Hold::Rejected); }
        let mut text = String::new();
        front.report(None, |s| text.push_str(s));
        assert!(text.contains("Unacknowledged ink loss: 1."));
        assert!(text.contains("waiting in window memory") && text.contains("acceptance tickets"));
        assert_eq!(text.contains("incomplete contact was cancelled"), mode != "veto");
        assert_eq!(text.contains("Pen input could not be verified"), mode == "evidence");
    }
}

#[test]
fn forced_before_durable_keeps_both_reasons_and_one_ticket() {
    let (t, a) = mixed_refusal_before_durable();
    assert!(t.life.save_failed());
    let owner = t.life.into_owner(ExitReason::WindowDestroyed);
    assert_eq!(owner.accepted().collect::<Vec<_>>(), [a]);
    assert_eq!(owner.unacknowledged(), Some((2, Loss::PenEvidence, Some(Notice::RasterUnverified))));
    let (port, front) = crate::bridge_port::FrontCustody::from_owner(owner);
    assert_eq!(port.submitted, [a]);
    let mut text = String::new();
    front.report(None, |s| text.push_str(s));
    for line in ["Unacknowledged ink loss: 2.", "Pen input could not be verified.",
                 "A stroke was refused: could not check it.", "acceptance tickets"] {
        assert!(text.contains(line));
    }
}

#[test]
fn interrupted_primary_up_and_veto_keep_one_rejected_candidate() {
    for veto in [false, true] {
        let mut t = Trace::new();
        t.life.show(1);
        t.event(pen(Kind::Down, 1, 21, 100));
        t.life.begin_dispatch(false, false);
        t.life.packet(pen(Kind::Up, 2, 22, 101));
        let whole = samples(&t.life).to_vec();
        t.life.transport().terminal = true;
        if veto {
            t.life.end_dispatch(false, true);
            t.life.resize_or_presentation_lost();
            assert!(t.life.withdraw_failed_snapshot());
        }
        let owner = t.life.into_owner(ExitReason::LoopFailed);
        assert!(!owner.incomplete_cancelled());
        assert_eq!(owner.unacknowledged(), veto.then_some((1, Loss::Contact, None)));
        let held = owner.pending().unwrap();
        assert_eq!(held.hold, Hold::Rejected);
        assert!(matches!(&held.edit, Edit::Ink(s) if s.samples == whole));
        let (port, front) = crate::bridge_port::FrontCustody::from_owner(owner);
        assert_eq!(port.calls, 0);
        let mut text = String::new();
        front.report(None, |s| text.push_str(s));
        assert_eq!(text.matches("Rejected ink data remains in memory; do not replay it.").count(), 1);
        assert_eq!(text.contains("Unacknowledged ink loss: 1."), veto);
        assert!(!text.contains("not offered") && !text.contains("whole completed stroke"));
    }
}

#[test]
fn full_primary_never_retries_after_terminal_failure() {
    let mut t = Trace::new();
    t.life.show(1);
    t.life.transport().submit = Submit::Full;
    t.event(pen(Kind::Down, 1, 21, 100));
    t.event(pen(Kind::Up, 2, 22, 101));
    let first = t.life.pending().unwrap().ticket;
    let whole = samples(&t.life).to_vec();
    assert_eq!(t.life.transport().calls, 1);
    t.life.transport().terminal = true;
    t.life.transport().submit = Submit::Queued;
    for _ in 0..3 {
        t.life.drive();
        t.turn(Before { close: true, ..Default::default() }, None,
               After { maintenance: true, ..Default::default() });
        assert_eq!(t.life.close(), Close::RetainingEdits);
        assert_eq!(t.life.pending().unwrap().ticket, first);
        assert_eq!(samples(&t.life), whole.as_slice());
        assert_eq!(t.life.transport().calls, 1);
        assert!(t.life.transport().submitted.is_empty());
    }
}

// Adoption is not durability. Keep sending real pump events while controlling
// when the fake owner proves each exact ticket, including during a contact.
fn writing_clock(overlap: bool, stuck: bool) {
    let mut t = Trace::new();
    let mut b = crate::demo_ui::browser::Browser::default();
    let first = t.completed_a();
    let mut last = first;
    b.update_messages(0, false, t.life.messages(), None, "");
    let mut previous = ("", false);
    for (i, now) in [2_000, 2_999, 3_000, 5_000, 7_000, 9_000, 11_000, 13_000, 14_999, 15_000, 17_000].into_iter().enumerate() {
        t.ack(Ack::Offer(last, Disposition::Adopted));
        t.turn(Before::default(), None, After::default());
        t.paint();
        let tick = 10 + 3*i as u32;
        t.event(pen(Kind::Down, tick, tick+20, u64::from(tick)+100));
        assert_eq!(t.life.bound(), Some(PEN));
        if !overlap && !(stuck && last == first) { t.ack(Ack::Durable(last)); }
        t.event(pen(Kind::Move, tick+1, tick+21, u64::from(tick)+101));
        assert!(!b.update_messages(now, true, t.life.messages(), None, ""));
        assert_eq!(b.message_line(), previous);
        t.event(pen(Kind::Up, tick+2, tick+22, u64::from(tick)+102));
        let next = t.life.pending().unwrap().ticket;
        assert!(t.life.messages().saving);
        b.update_messages(now, false, t.life.messages(), None, "");
        previous = match (stuck,now) {
            (true,15_000..) => ("Saving is taking long. Keep Davaat open.", true),
            (true,3_000..) => ("Still saving…", false),
            _ => ("", false),
        };
        assert_eq!(b.message_line(), previous, "at {now}");
        if overlap && !(stuck && last == first) {
            t.ack(Ack::Durable(last));
            t.turn(Before::default(), None, After::default());
            assert!(t.life.messages().saving);
            b.update_messages(now, false, t.life.messages(), None, "");
            assert_eq!(b.message_line(), previous);
        }
        last = next;
    }
    if stuck {
        t.ack(Ack::Durable(first));
        t.turn(Before::default(), None, After::default());
        b.update_messages(17_001, false, t.life.messages(), None, "");
        assert_eq!(b.message_line(), ("", false));
        b.update_messages(20_000, false, t.life.messages(), None, "");
        assert_eq!(b.message_line(), ("Still saving…", false));
    }
}

#[test]
fn save_clock_short_writes_complete_under_the_next_pen() { writing_clock(false, false); }
#[test]
fn save_clock_short_writes_overlap_without_a_gap() { writing_clock(true, false); }
#[test]
fn save_clock_stuck_first_edit_warns_on_lift_until_its_proof() { writing_clock(true, true); }

#[test]
fn text395_down_after_wake_retires_mailbox() {
    use crate::demo_ui::{Geometry, Metrics, paint::{PanelPaint, Damage}, text::retained_down};
    use crate::guide_paint::PaintRect;
    let mut t = Trace::new();
    let (_, key, _) = guide_fixture(&mut t, false); // includes wake and exact retirement
    let g = Geometry::new(Metrics::new(96), 336, 180).unwrap();
    let panel = PanelPaint::default();
    let all = PaintRect { left: 0, top: 0, right: 336, bottom: 180 };
    assert_eq!(panel.painted(Damage::new(all, g, true), Some(key.tag)), Some(key.tag));
    let probe = PaintProbe { receipt: None, front: Some(key.tag), damaged: false };
    let shown = t.life.shown();
    assert!(!probe.matches(key.tag, shown));
    assert!(retained_down(&panel, probe, key, shown), "Text must accept the fully presented page after receipt retirement");
    assert!(!retained_down(&panel, PaintProbe { damaged: true, ..probe }, key, shown));
    assert!(!retained_down(&panel, probe, key, None));
    let mut older = key;
    older.tag.raster -= 1;
    assert!(!retained_down(&panel, probe, older, shown));
    panel.clear();
    assert!(!retained_down(&panel, probe, key, shown));
}

#[path = "demo_desktop/keyboard.rs"]
mod pane_policy;

#[test]
fn text395_verified_down_loss_and_deferred_tool_drag() {
    for down in [pen(Kind::Down,10,10,1000), mouse(Kind::Down,10,8.,true)] {
        let mut t = Trace::new();
        let _ = guide_fixture(&mut t,false);
        t.life.pump_before(Before::default());
        assert!(t.life.editor_down(down));
        assert!(!t.life.editor_down(Packet { verified_start:false, ..down }));
        if down.device == Device::Mouse {
            assert!(!t.life.editor_down(Packet { captured_mouse:false, ..down }));
        }
        t.life.during_dispatch(false,true);
        assert!(!t.life.editor_down(down));
        t.life.pump_after(After::default());
        assert!(t.life.pending().is_none());

        let mut t = Trace::new();
        let _ = guide_fixture(&mut t,false);
        t.life.eraser.selected = true;
        t.life.pump_before(Before::default());
        assert!(t.life.editor_down(down));
        assert!(t.life.eraser_path().is_none());
        t.life.pump_after(After::default());
        t.life.pump_before(Before::default());
        assert!(t.life.start_editor_drag(down));
        assert_eq!(t.life.bound(),Some(down.device));
        let a = down.point.unwrap();
        assert_eq!(t.life.eraser_path().unwrap()[0], t.life.viewport().to_page(a.x,a.y).unwrap());
        t.life.during_dispatch(false,true);
        t.life.pump_after(After::default());
        assert!(t.life.eraser_path().is_none() && t.life.pending().is_none());
    }
}

#[test]
fn glide399_pen_down_keeps_first_sample_on_last_verified_view() {
    use crate::view_navigation::{Limits, Navigation, Point, Touch, TouchPhase::*};
    use std::time::{Duration, Instant};
    let mut t = Trace::new();
    t.paint();
    let mut n = Navigation::default();
    let limits = Limits::new(96, 96, 2.);
    for (phase, y, time) in [(Down, 90., 10), (Move, 10., 50), (Up, 10., 55)] {
        n.touch(Touch { id: 1, phase, point: Point { x: 8., y }, finger: true, time },
            t.life.viewport(), limits, true, None, false);
    }
    let now = Instant::now();
    n.tick_glide(now + Duration::from_millis(32), t.life.viewport(), limits);
    let shown = n.target.unwrap();
    assert!(t.life.set_viewport(shown));
    t.paint();
    n.settled(shown);
    n.tick_glide(now + Duration::from_millis(70), shown, limits);
    assert!(n.gliding() && n.next_frame(now + Duration::from_millis(70)).unwrap() != shown);
    // An Enter or in-range Update precedes Down while a newer view is
    // already requested. A later wake must not resurrect that request.
    n.pen_near(8, 120);
    assert!(!n.gliding() && n.request.is_none() && n.target.is_none());
    n.tick_glide(now + Duration::from_millis(115), shown, limits);
    assert!(n.next_frame(now + Duration::from_millis(115)).is_none());
    assert_eq!(t.life.viewport(), shown);
    t.event(pen(Kind::Down, 130, 130, 100));
    assert_eq!(t.life.bound(), Some(PEN));
    t.event(pen(Kind::Up, 131, 131, 101));
    let points = samples(&t.life);
    assert_eq!(points.len(), 1);
    assert_eq!((points[0].x, points[0].y), shown.to_page(8., 7.).unwrap());
}
