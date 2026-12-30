use crate::demo_lifecycle::*;
include!("lifecycle_edges.rs");
use crate::demo_view::{ViewSample, Viewport};
use crate::tool::PenButtons;
use std::collections::VecDeque;

const SCOPE: Scope = Scope { session: 11, library: 22, page: 33, activation: 1 };
const PEN: Device = Device::Pen { id: 8, native_device: 90 };
const TIP: PenButtons = PenButtons { barrel: false, eraser: false };

struct Fake {
    out: Vec<(Ticket, usize)>,
    acks: VecDeque<Ack>,
    drain_ack: Option<Ack>,
    drains: usize,
    response: Submit,
    owner_anchor: u32,
}
impl Default for Fake {
    fn default() -> Self {
        Self { out: vec![], acks: VecDeque::new(), drain_ack: None, drains: 0, response: Submit::Queued, owner_anchor: 531 }
    }
}
impl Fake {
    fn ack(&mut self, ack: Ack) { assert!(self.acks.len() < 32); self.acks.push_back(ack); }
}
impl Port for Fake {
    fn try_submit(&mut self, ticket: Ticket, edit: &Edit) -> Submit {
        assert!(self.out.len() < 12);
        if self.response == Submit::Queued {
            self.out.push((ticket, match edit { Edit::Ink(s) => s.samples.len(), Edit::History(_) | Edit::Paste(_) => 0 }));
        }
        self.response
    }
    fn try_drain(&mut self) {
        self.drains += 1;
        if let Some(ack) = self.drain_ack.take() { self.ack(ack); }
    }
    fn try_ack(&mut self) -> Option<Ack> { self.acks.pop_front() }
}
fn ready() -> Life<Fake> {
    let mut life = Life::new(SCOPE, Viewport::new(1.0, 0.0).unwrap(), Fake::default());
    life.show(1);
    life
}
fn packet(kind: Kind, queue: u32) -> Packet {
    Packet {
        device: PEN, kind, queued_ms: queue, input_ms: queue, counter: u64::from(queue), frame: queue,
        point: (kind != Kind::Up).then_some(ViewSample { x: 8.0, y: 7.0, pressure: 0.4 }),
        buttons: TIP, verified_start: true, captured_mouse: false,
    }
}
fn route(life: &mut Life<Fake>, packet: Packet) {
    life.begin_dispatch(false, false);
    life.packet(packet);
    life.end_dispatch(false, false);
}
fn lift(life: &mut Life<Fake>, base: u32) {
    route(life, packet(Kind::Down, base));
    route(life, packet(Kind::Up, base + 2));
}
fn offer(life: &mut Life<Fake>) -> Ticket {
    life.drive();
    let p = life.pending().unwrap();
    assert_eq!(p.hold, Hold::InFlight);
    assert_eq!(p.ticket.token.scope, SCOPE);
    p.ticket
}
fn accept_a(life: &mut Life<Fake>) -> Ticket {
    lift(life, 1);
    let a = offer(life);
    life.transport().ack(Ack::Offer(a, Disposition::Adopted));
    life.drive();
    assert_eq!(life.accepted().collect::<Vec<_>>(), [a]);
    assert!(life.pending().is_none());
    life.show(life.desired().unwrap());
    a
}
fn inks(p: &Pending) -> &crate::ink::Stroke {
    let Edit::Ink(s) = &p.edit else { panic!("expected whole ink") };
    s
}

#[test]
fn accepted_a_drains_with_uncertain_b_and_matching_evidence_only() {
    let mut life = ready();
    let a = accept_a(&mut life);
    lift(&mut life, 10); // same coordinates and pressure as A; different contact token.
    let b = offer(&mut life);
    assert_ne!(a.token, b.token);
    life.transport().ack(Ack::Offer(b, Disposition::Uncertain));
    life.transport().drain_ack = Some(Ack::Durable(a));
    life.drive();
    assert!(life.accepted().next().is_none());
    assert_eq!(life.pending().unwrap().hold, Hold::Uncertain);
    let wrong = Ticket { token: Token { scope: Scope { library: 123, ..SCOPE }, ..b.token }, ..b };
    life.transport().ack(Ack::Reconciled(wrong, Evidence::Adopted));
    life.transport().ack(Ack::Offer(b, Disposition::Backpressure));
    life.drive();
    assert_eq!(life.pending().unwrap().ticket, b);
    assert_eq!(life.transport().out.len(), 2);
    life.transport().ack(Ack::Reconciled(b, Evidence::Adopted));
    life.drive();
    assert_eq!(life.accepted().collect::<Vec<_>>(), [b]);
    life.transport().ack(Ack::Durable(b));
    life.drive();
    assert!(life.pending().is_none() && life.accepted().next().is_none());
    assert_eq!(life.transport().out, [(a, 1), (b, 1)]);
}

#[test]
fn fatal_owner_bundle_keeps_whole_b_and_drains_a_without_replay() {
    for (response, expected) in [(Disposition::Backpressure, Hold::Retryable), (Disposition::Rejected, Hold::Rejected), (Disposition::Uncertain, Hold::Uncertain)] {
        let mut life = ready();
        let a = accept_a(&mut life);
        lift(&mut life, 10);
        let b = offer(&mut life);
        life.transport().ack(Ack::Offer(b, response));
        life.transport().response = Submit::Full; // no retry queued in this event.
        life.drive();
        life.transport().response = Submit::Queued; // must still not retry in owner mode.
        life.transport().drain_ack = Some(Ack::Durable(a));
        let mut owner = life.into_owner(ExitReason::LoopFailed);
        assert_eq!(owner.accepted().collect::<Vec<_>>(), [a]);
        owner.drive_without_resubmitting();
        owner.drive_without_resubmitting();
        assert!(owner.accepted().next().is_none());
        let (port, pending, accepted, _) = owner.hand_to_owner();
        let pending = pending.unwrap();
        assert_eq!((pending.ticket, pending.hold), (b, expected));
        assert_eq!(inks(&pending).samples.len(), 1);
        assert_eq!(port.out, [(a, 1), (b, 1)]);
        assert_eq!(port.owner_anchor, 531);
        assert!(accepted.iter().all(Option::is_none));
    }
}

#[test]
fn explicit_nonadoption_retries_same_contact_once_with_new_attempt() {
    let mut life = ready();
    lift(&mut life, 10);
    let b = offer(&mut life);
    life.transport().ack(Ack::Offer(b, Disposition::Uncertain));
    life.drive();
    life.transport().ack(Ack::Reconciled(b, Evidence::ProvenUnadopted));
    let retry = offer(&mut life);
    assert_eq!(retry, Ticket { attempt: 2, ..b });
    life.transport().ack(Ack::Reconciled(b, Evidence::Adopted));
    life.transport().ack(Ack::Durable(b));
    life.drive();
    assert_eq!(life.pending().unwrap().ticket, retry);
    life.transport().ack(Ack::Offer(retry, Disposition::Adopted));
    life.drive();
    assert_eq!(life.transport().out, [(b, 1), (retry, 1)]);
}

#[test]
fn normal_lift_adds_distinct_final_sample_once() {
    let mut life = ready();
    route(&mut life, packet(Kind::Down, 10));
    route(&mut life, packet(Kind::Move, 11));
    let mut up = packet(Kind::Up, 12);
    up.point = Some(ViewSample { x: 11.0, y: 6.0, pressure: 0.9 });
    route(&mut life, up);
    route(&mut life, up);
    let stroke = inks(life.pending().unwrap());
    assert_eq!(stroke.samples.len(), 3);
    assert_eq!(stroke.samples.last().unwrap().x, 11.0);
    assert_eq!(stroke.samples.last().unwrap().p, 0.9);
}

#[test]
fn ambiguous_bound_up_and_conflicting_down_cannot_join_contacts() {
    for conflict in [true, false] {
        let mut life = ready();
        route(&mut life, packet(Kind::Down, 10));
        route(&mut life, packet(Kind::Move, 12));
        if conflict {
            route(&mut life, packet(Kind::Down, 12)); // timestamp tie is not a new verifiable start.
        } else {
            let stale = Packet { input_ms: 10, ..packet(Kind::Up, 13) };
            route(&mut life, stale); // new queued UP with regressed native sequence is ambiguous.
        }
        assert!(life.bound().is_none() && life.preview().is_none());
        route(&mut life, Packet { verified_start: false, ..packet(Kind::Down, 14) });
        route(&mut life, packet(Kind::Move, 15));
        route(&mut life, packet(Kind::Up, 16));
        assert!(life.pending().is_none());
        lift(&mut life, 20);
        assert_eq!(inks(life.pending().unwrap()).samples.len(), 1);
    }
}

#[test]
fn swallowed_up_beats_retrieved_tail_and_old_or_foreign_tails_do_not_finish_new_contact() {
    let mut life = ready();
    route(&mut life, packet(Kind::Down, 10));
    life.begin_dispatch(false, true); // sent/nested bound UP was swallowed.
    life.packet(packet(Kind::Up, 11));
    life.end_dispatch(false, false);
    assert!(life.pending().is_none() && life.bound().is_none());
    route(&mut life, packet(Kind::Down, 20));
    route(&mut life, Packet { device: Device::Pen { id: 9, native_device: 90 }, ..packet(Kind::Up, 21) });
    route(&mut life, packet(Kind::Up, 19)); // established earlier queue generation.
    assert!(life.pending().is_none() && life.bound().is_some());
    route(&mut life, packet(Kind::Up, 22));
    assert_eq!(inks(life.pending().unwrap()).samples.len(), 1);
}

#[test]
fn close_with_retrieved_up_waits_for_dispatch_and_durability() {
    let mut life = ready();
    route(&mut life, packet(Kind::Down, 10));
    life.begin_dispatch(true, false);
    assert_eq!(life.close(), Close::AwaitingDispatch);
    life.packet(packet(Kind::Up, 11));
    assert_eq!(life.close(), Close::AwaitingDispatch);
    life.end_dispatch(false, false);
    assert_eq!(life.close(), Close::RetainingEdits);
    let t = offer(&mut life);
    life.transport().ack(Ack::Offer(t, Disposition::Adopted));
    life.drive();
    assert_eq!(life.close(), Close::RetainingEdits);
    life.transport().ack(Ack::Durable(t));
    life.drive();
    assert_eq!(life.close(), Close::Clean);
    assert!(life.take_clean().is_ok());
}

#[test]
fn close_with_loss_requires_acknowledgement_and_disallows_new_starts() {
    for loss_initially in [true, false] {
        let mut life = ready();
        route(&mut life, packet(Kind::Down, 10));
        life.begin_dispatch(true, loss_initially);
        if !loss_initially { life.during_dispatch(false, true); }
        life.packet(packet(Kind::Up, 11));
        life.end_dispatch(false, false);
        assert_eq!(life.close(), Close::ConfirmCancellation);
        route(&mut life, packet(Kind::Down, 14));
        assert!(life.bound().is_none() && life.pending().is_none());
        life.acknowledge_cancel();
        assert_eq!(life.close(), Close::Clean);
    }
}

#[test]
fn close_with_refusal_or_uncertainty_is_not_clean() {
    for response in [Disposition::Rejected, Disposition::Uncertain] {
        let mut life = ready();
        lift(&mut life, 10);
        let t = offer(&mut life);
        life.transport().ack(Ack::Offer(t, response));
        life.begin_dispatch(true, false);
        life.end_dispatch(false, false);
        life.drive();
        assert_eq!(life.close(), Close::RetainingEdits);
        let mut life = match life.take_clean() { Err(life) => life, Ok(_) => panic!("unsafe close") };
        life.request_handoff();
        assert_eq!(life.close(), Close::OwnerHandoff);
        assert_eq!(life.into_owner(ExitReason::RequestedHandoff).pending().unwrap().ticket, t);
    }
}

#[test]
fn frame_generation_guards_input_and_history_and_resize_cancels() {
    let mut life = ready();
    assert!(life.set_viewport(Viewport::new(1.0, 10.0).unwrap()));
    life.show(1); // old presented frame, not new mapping.
    assert!(!life.history(History::Undo));
    route(&mut life, packet(Kind::Down, 10));
    assert_eq!(life.notice(), Notice::NotReady);
    assert!(life.bound().is_none());
    life.show(2);
    route(&mut life, packet(Kind::Down, 11));
    assert!(life.bound().is_some());
    assert!(!life.set_viewport(Viewport::new(1.0, 20.0).unwrap()));
    life.resize_or_presentation_lost();
    route(&mut life, packet(Kind::Up, 12));
    assert!(life.bound().is_none() && life.pending().is_none());
    life.show(2);
    assert!(!life.history(History::Redo));
    life.show(3);
    assert!(life.history(History::Redo));
}

#[test]
fn geometry_over_editor_range_keeps_whole_rejected_lift_and_never_reserves() {
    let mut life = ready();
    let mut down = packet(Kind::Down, 10);
    down.point = Some(ViewSample { x: 2.0, y: 1_000_001.0, pressure: 0.5 });
    route(&mut life, down);
    route(&mut life, packet(Kind::Up, 11));
    let p = life.pending().unwrap();
    assert_eq!(p.hold, Hold::Rejected);
    assert_eq!(inks(p).samples[0].y, 1_000_001.0);
    life.drive();
    assert!(life.transport().out.is_empty());
}

#[test]
fn changing_lasso_shape_preserves_the_selection_only_while_active() {
    let mut life = ready();
    life.select_lasso();
    life.selection = Some(crate::demo_view::Selection {
        ids: vec![27], bounds: nightink::model::Rect::new((10., 10.), (20., 20.)), has_picture: false,
    });
    crate::demo_ui::Act::SelectRectangle.select_tool(&mut life);
    assert!(life.lasso.rectangle);
    assert_eq!(life.selection.as_ref().unwrap().ids, [27]);
    life.select_lasso();
    assert!(!life.lasso.in_room() && !life.lasso.rectangle);
    assert_eq!(life.selection.as_ref().unwrap().ids, [27]);
    crate::demo_ui::Act::InsertSpace.select_tool(&mut life);
    assert!(life.lasso.in_room() && life.selection.is_none());
    life.select_lasso();
    assert!(!life.lasso.in_room() && !life.lasso.rectangle);
    life.lasso.selected = false;
    life.eraser.selected = true;
    life.select_lasso();
    assert!(life.lasso.selected && !life.eraser.selected && life.selection.is_none());
}

#[test]
fn paste_clears_the_previous_selection_on_adoption() {
    let mut life = ready();
    life.selection = Some(crate::demo_view::Selection {
        ids: vec![27], bounds: nightink::model::Rect::new((10., 10.), (20., 20.)), has_picture: false,
    });
    let mut dib = vec![0u8; 44];
    dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
    assert!(life.paste(nightink::image_asset::parse_dib(&dib).unwrap()));
    let t = offer(&mut life);
    life.transport().ack(Ack::Offer(t, Disposition::Adopted));
    life.drive();
    assert!(life.selection.is_none());
    assert!(!life.is_current());
}

#[test]
fn shape_tool_is_explicit_sticky_and_cancellable_without_affecting_ink() {
    use crate::demo_ui::{browser::Browser, Act};
    use crate::shape_tool::Shape;
    let mut life = ready();
    let mut browser = Browser::default();
    assert_eq!(life.shape, None);
    browser.take_tool(&mut life, Act::Shapes);
    assert_eq!(life.shape, Some(Shape::Line));
    assert!(browser.dismissal() == Some(Act::CloseShapes));
    browser.take_tool(&mut life, Act::PickShape(Shape::Triangle));
    assert!(browser.dismissal().is_none());
    browser.take_tool(&mut life, Act::Lasso);
    assert_eq!(life.shape, None);
    browser.take_tool(&mut life, Act::Shapes);
    assert!(browser.dismissal().is_none());
    assert_eq!(life.shape, Some(Shape::Triangle));
    browser.take_tool(&mut life, Act::Shapes);
    assert!(browser.dismissal() == Some(Act::CloseShapes));
    browser.take_tool(&mut life, Act::Shapes);
    assert!(browser.dismissal().is_none());
    life.pixels_per_dip = 2.;
    route(&mut life, packet(Kind::Down, 1));
    let at = |t, x| Packet { point: Some(ViewSample { x, y: 17., pressure: 0.9 }), ..packet(Kind::Move, t) };
    route(&mut life, at(2, 18.)); // 5 DIP at this density
    assert!(life.preview().is_none());
    route(&mut life, at(3, 20.));
    assert!(life.preview().is_some());
    assert!(life.cancel_shape_drag());
    route(&mut life, packet(Kind::Up, 4));
    assert!(life.pending().is_none() && !life.loss_needs_ack());
    assert_eq!(life.shape, Some(Shape::Triangle));
    browser.leave_shapes(&mut life);
    lift(&mut life, 6);
    assert_eq!(inks(life.pending().unwrap()).samples.len(), 1);
}

#[test]
fn browsing_shapes_never_replaces_unselected_handwriting_with_a_line() {
    use crate::demo_ui::{browser::Browser, Act, Status};
    use crate::shape_tool::Shape;
    for remembered in [false, true] {
        let mut life = ready();
        let mut browser = Browser::default();
        if remembered {
            browser.take_tool(&mut life, Act::PickShape(Shape::Ellipse));
            browser.leave_shapes(&mut life);
        }
        browser.take_tool(&mut life, Act::OpenShapes);
        assert_eq!(life.shape, None);
        assert!(browser.dismissal() == Some(Act::CloseShapes));
        assert!(browser.route(Act::CloseShapes, false, None).is_none());
        assert_eq!(life.shape, None);
        // A short mark would be intentionally discarded by an armed shape.
        lift(&mut life, 10);
        assert_eq!(inks(life.pending().unwrap()).samples.len(), 1);
    }
    let mut life = ready();
    let mut browser = Browser::default();
    browser.take_tool(&mut life, Act::OpenShapes);
    browser.take_tool(&mut life, Act::PickShape(Shape::Arrow));
    browser.take_tool(&mut life, Act::OpenShapes);
    browser.route(Act::CloseShapes, false, None);
    assert_eq!(life.shape, Some(Shape::Arrow));
    browser.leave_shapes(&mut life);
    assert_eq!(life.shape, None);
    for action in [Act::Shapes, Act::OpenShapes, Act::PickShape(Shape::Arrow), Act::CloseShapes,
        Act::OpenExport, Act::CloseExport] {
        assert_eq!(action.panel_status(Status::Uncertain).panel(), Status::Uncertain.panel());
    }
}
