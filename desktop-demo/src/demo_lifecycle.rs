//! Portable UI state and Store-bridge protocol. No I/O, wall clock, spawned work, or Win32.
use crate::demo_view::{DemoView, Lift, Progress, ViewSample, Viewport, MAX_DRAFT_SAMPLES};
use crate::ink::Stroke;
use crate::input_epoch::{older, strictly_after, Epochs, HALF};
pub use crate::paint_receipt::{PaintProbe, PaintTag, ReceiptAction};
use crate::paint_receipt::Provisional;
use crate::tool::PenButtons;

pub const DEMO_COORD_PT: f32 = 1_000_000.0;
const MAX_DEMO_WIDTH_PT: f32 = 256.0;
pub(crate) const MAX_ACCEPTED: usize = 4;
const ACKS_PER_TURN: usize = 8;

/// Supplied by the live bridge, unique to this opening, not a path hash. The bridge validates the
/// same library and page on every command and maps Token once to any eventual editor reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope { pub session: u64, pub library: u64, pub page: u64 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token { pub scope: Scope, pub serial: u64 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket { pub token: Token, pub attempt: u32 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum History { Undo, Redo }

#[derive(Debug, PartialEq)]
pub enum Edit { Ink(Stroke), History(History) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Submit { Queued, Full, Rejected }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition { Adopted, Backpressure, Rejected, Uncertain }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence { Adopted, ProvenUnadopted, PermanentlyUnadopted }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ack {
    Offer(Ticket, Disposition),
    /// Bridge reconciliation of this exact unresolved offer, not an ordinary retry response.
    Reconciled(Ticket, Evidence),
    NoChange(Ticket),
    FrameRetired,
    Durable(Ticket),
    DrainFailed(Ticket),
}

/// UI side only. All methods are bounded, nonblocking try-operations: no DB, locks that wait,
/// synchronous barriers, channel waits, calls back into UI, or nested window dispatch. A queued
/// offer holds a bounded copy independently of the UI original. Full/Rejected mean NO enqueue.
/// Backpressure/Rejected prove no adoption and no live editor reservation (none or discard ack).
/// Adopted means the editor owns the entire edit, not that it is proved or in a committed frame.
/// Durable follows adoption for the same ticket and cannot mean queued, failed, or ambiguous.
/// Drain is an idempotent wake for accepted work regardless of unresolved offers; only durable
/// token acks retire accepted work. The bridge uses a single ordered, bounded acknowledgement lane.
pub trait Port {
    /// Real input reserves one exact previously presented frame. While the owner replies, Life
    /// may collect this same occurrence, bounded and volatile; it cannot start from a later tail.
    fn try_begin_contact(&mut self, _token: Token, _generation: u64) -> bool { true }
    fn retire_contact(&mut self, _token: Token) {}
    fn stage_history(&mut self, _token: Token, _generation: u64) -> bool { true }
    fn cancel_history(&mut self, _token: Token) {}
    /// Called only on the exact successful *final* paint recheck, never for a provisional probe.
    fn commit_presentation(&mut self, _generation: u64) -> bool { true }
    fn revoke_presentation(&mut self) {}
    /// Volatile bridge discard may still be in flight after Life has no active contact.
    fn owner_needs_settlement(&self) -> bool { false }
    fn try_submit(&mut self, ticket: Ticket, edit: &Edit) -> Submit;
    fn try_drain(&mut self);
    fn try_ack(&mut self) -> Option<Ack>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold { Retryable, InFlight, Rejected, Uncertain }
#[derive(Debug, PartialEq)]
pub struct Pending { pub ticket: Ticket, pub edit: Edit, pub hold: Hold }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device { Mouse, Pen { id: u32, native_device: usize } }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Down, Move, Up }
/// Trusted retrieval envelope, not proof of pointer identity, native time, or capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PenMessage { pub id: u32, pub kind: Kind, pub queued_ms: u32 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PenFailure { TypeUnverified, DetailsUnavailable, Identity, ClientMapping, Pressure, Cancelled }
#[derive(Clone, Copy, Debug)]
pub enum PenRead { KnownNonPen, Failed(PenFailure), Decoded(Packet) }
#[derive(Clone, Copy, Debug)]
pub struct Packet {
    pub device: Device,
    pub kind: Kind,
    pub queued_ms: u32,
    pub input_ms: u32,
    pub counter: u64,
    pub frame: u32,
    pub point: Option<ViewSample>,
    pub buttons: PenButtons,
    /// Only a focused, positively identified down with applicable capture may start.
    pub verified_start: bool,
    pub captured_mouse: bool, // Checked against the window during this retrieved event.
}

#[derive(Clone, Copy)]
struct Bound {
    token: Token, start: Packet, last: Packet, last_turn: u64,
    occurrence_counter: u64, // Admitted Down / accepted Move only; zero means absent proof.
}

/// Sent callback notifications carry an ID, not native sample/occurrence proof.
pub fn pen_callback_loss(published: Option<u32>, sent_id: u32) -> bool { published == Some(sent_id) }

#[derive(Clone, Copy, Debug)]
pub enum SentPenKind { CaptureChanged, Update, Up }

/// One retrieved Down, before native decode. An exact callback can only veto that retrieval;
/// it never supplies a binding, native sample, or loss of another contact.
#[derive(Clone, Copy, Default)]
pub struct PenDownVeto { candidate: Option<PenMessage>, matched: bool }
impl PenDownVeto {
    pub fn for_retrieval(message: PenMessage, exact_window: bool) -> Self {
        let eligible = exact_window && message.kind == Kind::Down && message.id != 0;
        Self { candidate: eligible.then_some(message), matched: false }
    }

    pub fn observe(&mut self, exact_window: bool, kind: SentPenKind, id: u32) {
        self.matched |= exact_window && matches!(kind, SentPenKind::CaptureChanged | SentPenKind::Up)
            && self.candidate.is_some_and(|candidate| candidate.id == id);
    }

    fn blocks(self, message: PenMessage) -> bool { self.matched && self.candidate == Some(message) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice { Idle, Drawing, NotReady, Busy, Closing, Cancelled, Unsupported, Invalid, LiftHeld, HandoffBlocked }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missed { FrameNotReady, EditorBusy, Closing, CaptureUnverified, ClockUnverified, PenUnreadable(PenFailure) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loss { Contact, PenEvidence }

/// The platform supplies presentation proof only after its current successful paint and clear
/// damage. The model tests drive this same boundary, not a bypass of the pump.
#[derive(Clone, Copy, Debug, Default)]
pub struct Before { pub close: bool, pub lost: bool, pub presented: Option<u64> }
#[derive(Clone, Copy, Debug, Default)]
pub struct After { pub close: bool, pub lost: bool, pub maintenance: bool }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Close { Open, AwaitingDispatch, AwaitingContact, ConfirmCancellation, RetainingEdits, Clean, OwnerHandoff }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitReason { RequestedHandoff, LoopFailed, WindowDestroyed }

pub struct Life<P: Port> {
    port: P,
    scope: Scope,
    seq: u64,
    view: DemoView,
    contact: Option<Bound>,
    /// Queue-clock high water for future starts, not validation of a currently bound packet.
    /// A tie cannot start another contact, including after a queue-only orphan observation.
    fence: Option<u32>,
    epochs: Epochs,
    turn: u64,
    packet_used: bool,
    dispatching: bool,
    discard_retrieved: bool,
    lift_in_dispatch: Option<Device>,
    history_in_dispatch: bool,
    closing: bool,
    loss: Option<Loss>,
    incomplete_cancelled: bool,
    handoff: bool,
    pending: Option<Pending>,
    accepted: [Option<Ticket>; MAX_ACCEPTED],
    wanted: Option<u64>,
    shown: Option<u64>,
    provisional: Option<Provisional>,
    save_failed: bool,
    notice: Notice,
    missed: Option<Missed>,
}

impl<P: Port> Life<P> {
    pub fn new(scope: Scope, viewport: Viewport, port: P) -> Self {
        Self {
            port, scope, seq: 0, view: DemoView::new(viewport), contact: None, fence: None,
            epochs: Epochs::default(), turn: 0, packet_used: false, dispatching: false,
            discard_retrieved: false, lift_in_dispatch: None, history_in_dispatch: false,
            closing: false, loss: None, incomplete_cancelled: false,
            handoff: false, pending: None, accepted: [None; MAX_ACCEPTED], wanted: Some(1),
            shown: None, provisional: None, save_failed: false, notice: Notice::NotReady, missed: None,
        }
    }

    pub fn scope(&self) -> Scope { self.scope }
    pub fn viewport(&self) -> Viewport { self.view.viewport() }
    pub fn bound(&self) -> Option<Device> { self.contact.map(|b| b.start.device) }
    /// Keep a just-staged lift visible to callback loss until its dispatch settles. Clearing at
    /// packet completion would prevent a matching sent loss from vetoing this unoffered edit.
    pub fn callback_pen_id(&self) -> Option<u32> {
        match self.bound().or(self.lift_in_dispatch) {
            Some(Device::Pen { id, .. }) => Some(id),
            _ => None,
        }
    }
    pub fn notice(&self) -> Notice {
        if self.notice == Notice::NotReady && self.is_current() { Notice::Idle } else { self.notice }
    }
    pub fn missed(&self) -> Option<Missed> { self.missed }
    pub fn loss_needs_ack(&self) -> bool { self.loss.is_some() }
    pub fn loss_reason(&self) -> Option<Loss> { self.loss }
    pub fn desired(&self) -> Option<u64> { self.wanted }
    pub fn shown(&self) -> Option<u64> { self.shown }
    pub fn is_current(&self) -> bool { self.wanted.is_some() && self.wanted == self.shown }
    pub fn save_failed(&self) -> bool { self.save_failed }
    pub fn pending(&self) -> Option<&Pending> { self.pending.as_ref() }
    pub fn accepted(&self) -> impl Iterator<Item = Ticket> + '_ { self.accepted.iter().flatten().copied() }
    pub fn idle_for_edit(&self) -> bool {
        !self.closing && self.contact.is_none() && self.pending.is_none()
            && self.accepted.iter().any(Option::is_none) && self.is_current()
    }

    /// Bridge transport is accessible to the frame/transport driver, outside WndProc only.
    pub fn transport(&mut self) -> &mut P { &mut self.port }
    pub fn snapshot<R>(&mut self, work: impl FnOnce(&mut P, Option<&Stroke>) -> R) -> R {
        let preview = self.view.draft().filter(|d| d.error.is_none()).map(|d| d.stroke)
            .or_else(|| completed_overlay(self.pending.as_ref()));
        work(&mut self.port, preview)
    }
    pub fn has_local_overlay(&self) -> bool { self.preview().is_some() || completed_overlay(self.pending.as_ref()).is_some() }
    pub fn preview(&self) -> Option<&Stroke> { self.view.draft().filter(|d| d.error.is_none()).map(|d| d.stroke) }
    pub fn invalidate(&mut self) {
        self.port.revoke_presentation();
        self.wanted = self.wanted.and_then(|n| n.checked_add(1));
        self.shown = None;
    }
    pub fn show(&mut self, generation: u64) {
        if self.wanted == Some(generation) { self.shown = Some(generation); }
    }
    pub fn resize_or_presentation_lost(&mut self) {
        self.lose_contact();
        self.invalidate();
    }
    pub fn set_viewport(&mut self, viewport: Viewport) -> bool {
        if self.closing || self.view.set_viewport(viewport).is_err() { return false; }
        self.invalidate();
        true
    }

    /// One bounded preflight per actually retrieved event, including queued input. A ready A ack
    /// is handled before routing B, and invalidation from its adoption outranks an old paint.
    pub fn pump_before(&mut self, event: Before) {
        self.begin_dispatch(event.close, event.lost);
        if self.poll_acks() { self.port.try_drain(); }
        if !event.lost {
            if let Some(generation) = event.presented { self.show(generation); }
        }
    }

    /// Run after preflight applied replies and callback geometry signals. A pure focus/capture
    /// loss leaves an otherwise matching receipt in the platform mailbox, not yet consumed.
    pub fn presentation_before(&mut self, probe: PaintProbe) -> ReceiptAction {
        let Some(tag) = probe.receipt else { return ReceiptAction::Keep };
        if !probe.matches(tag, self.wanted) { return ReceiptAction::Retire(tag); }
        if !self.dispatching || self.discard_retrieved || self.provisional.is_some() {
            return ReceiptAction::Keep;
        }
        self.provisional = Some(Provisional { tag, previously_shown: self.shown });
        self.show(tag.generation);
        ReceiptAction::Keep
    }

    pub fn presentation_needs_recheck(&self) -> bool { self.provisional.is_some() }

    /// Recheck the same raster and current damage after routing/sent signals. Lost-only dispatches
    /// never acknowledge a suitable receipt; the next dispatch can validate it again. A mismatched
    /// receipt cannot acknowledge a new raster, and it cannot authorize an edit based on it.
    pub fn presentation_after(&mut self, probe: PaintProbe) -> ReceiptAction {
        let Some(stage) = self.provisional.take() else { return ReceiptAction::Keep };
        let matches = probe.matches(stage.tag, self.wanted);
        if !matches || self.discard_retrieved || !self.port.commit_presentation(stage.tag.generation) {
            self.rollback_presentation(stage);
            if !matches && stage.previously_shown != Some(stage.tag.generation) {
                self.during_dispatch(false, true);
            }
            if matches { ReceiptAction::Keep } else { ReceiptAction::Retire(stage.tag) }
        } else {
            ReceiptAction::Retire(stage.tag)
        }
    }

    fn rollback_presentation(&mut self, stage: Provisional) {
        if self.wanted == Some(stage.tag.generation) && self.shown == Some(stage.tag.generation) {
            self.shown = stage.previously_shown;
        }
    }

    /// Dispose the retrieved event first. An unambiguous fresh lift is offered promptly once;
    /// queue Full and keyed Backpressure can only retry on maintenance, not on all input traffic.
    pub fn pump_after(&mut self, event: After) {
        self.during_dispatch(event.close, event.lost);
        if self.provisional.is_some() { self.presentation_after(PaintProbe::default()); }
        let prompt = self.lift_in_dispatch.is_some() || self.history_in_dispatch;
        self.end_dispatch(false, false);
        if prompt || event.maintenance {
            self.port.try_drain();
            if !self.handoff { self.offer(); }
        }
    }

    /// Older isolated lifecycle tests also use the inner dispatch primitives directly.
    pub fn begin_dispatch(&mut self, close: bool, lost: bool) {
        let next = self.turn.checked_add(1);
        if let Some(turn) = next { self.turn = turn; }
        self.dispatching = true;
        self.packet_used = false;
        self.lift_in_dispatch = None;
        self.history_in_dispatch = false;
        self.discard_retrieved = lost || next.is_none();
        self.signals(close, self.discard_retrieved);
    }
    /// Additional signals raised by capture/query/DispatchMessage before this event is disposed.
    pub fn during_dispatch(&mut self, close: bool, lost: bool) {
        self.discard_retrieved |= lost;
        self.signals(close, lost);
    }
    pub fn end_dispatch(&mut self, close: bool, lost: bool) {
        self.signals(close, lost);
        if self.provisional.is_some() { self.presentation_after(PaintProbe::default()); }
        self.dispatching = false;
        self.discard_retrieved = false;
        self.lift_in_dispatch = None;
        self.history_in_dispatch = false;
    }
    fn signals(&mut self, close: bool, lost: bool) {
        self.closing |= close;
        if lost {
            if let Some(stage) = self.provisional { self.rollback_presentation(stage); }
            self.lose_contact();
        }
    }

    pub fn close(&self) -> Close {
        if !self.closing { return Close::Open; }
        if self.dispatching { return Close::AwaitingDispatch; }
        if self.handoff { return Close::OwnerHandoff; }
        if self.contact.is_some() { return Close::AwaitingContact; }
        if self.loss.is_some() { return Close::ConfirmCancellation; }
        if self.pending.is_some() || self.accepted().next().is_some() || self.port.owner_needs_settlement() { return Close::RetainingEdits; }
        Close::Clean
    }

    /// Explicit operator acknowledgement (Escape), not implicit close/capture loss.
    pub fn acknowledge_cancel(&mut self) {
        self.lose_contact();
        self.loss = None;
        if matches!(self.notice, Notice::Cancelled | Notice::HandoffBlocked) { self.notice = Notice::Idle; }
    }
    /// A handoff request never implies consent to erase an unfinished contact or acknowledge a
    /// prior loss. A just-staged edit also cannot leave before the current dispatch settles.
    pub fn request_handoff(&mut self) -> bool {
        if self.contact.is_some() || self.loss.is_some() || self.lift_in_dispatch.is_some() || self.history_in_dispatch {
            self.notice = Notice::HandoffBlocked;
            return false;
        }
        self.closing = true;
        self.handoff = true;
        true
    }

    /// The HWND shell invokes this after folding sent/nested signals. Type failures on retrieved
    /// Down are never treated as hover/non-pen, even when no contact is currently bound.
    pub fn pen_retrieved(&mut self, message: PenMessage, outcome: PenRead) {
        self.pen_retrieved_candidate(message, outcome, PenDownVeto::default());
    }

    /// Veto-only candidate state from exact-window sent notifications, after native decode and
    /// ordinary loss signals were folded. Still preserve typed non-pen and unreadable outcomes.
    pub fn pen_retrieved_candidate(&mut self, message: PenMessage, outcome: PenRead, candidate: PenDownVeto) {
        if !self.dispatching || self.packet_used { return; }
        let bound = self.contact.filter(|b| matches!(b.start.device, Device::Pen { id, .. } if id == message.id));
        let outcome = match outcome {
            PenRead::Decoded(p) if p.kind != message.kind || p.queued_ms != message.queued_ms
                || !matches!(p.device, Device::Pen { id, .. } if id == message.id) => PenRead::Failed(PenFailure::Identity),
            other => other,
        };
        if candidate.blocks(message) && !matches!(outcome, PenRead::KnownNonPen) {
            self.packet_used = true;
            self.observe_queue(message.queued_ms);
            self.missed = Some(match outcome {
                PenRead::Failed(why) => Missed::PenUnreadable(why),
                _ => Missed::CaptureUnverified,
            });
            // No contact loss or receipt rollback from a veto alone. Keep any unrelated
            // drawing/lift/loss status; the missed-entry warning is separate.
            if self.contact.is_none() && self.pending.is_none() && !self.discard_retrieved {
                self.notice = Notice::NotReady;
            }
            return;
        }
        match outcome {
            PenRead::Decoded(p) => {
                // Proven unbound hover is not an edit or native evidence for a held contact.
                if bound.is_some() || p.kind != Kind::Move || p.point.is_some() { self.packet(p); }
            }
            PenRead::KnownNonPen => {
                if bound.is_some_and(|b| !older(message.queued_ms, b.start.queued_ms)) {
                    self.packet_used = true;
                    self.observe_queue(message.queued_ms);
                    self.lose_with(Loss::PenEvidence);
                }
            }
            PenRead::Failed(why) => {
                self.packet_used = true;
                if message.kind == Kind::Down {
                    // Warn even when the queue timestamp cannot advance the fence. No failed
                    // Down or unbound tail supplies native evidence.
                    self.observe_queue(message.queued_ms);
                    if self.contact.is_some_and(|b| !older(message.queued_ms, b.start.queued_ms)) {
                        self.lose_with(Loss::PenEvidence);
                    }
                    self.miss(Missed::PenUnreadable(why), Notice::NotReady);
                } else if bound.is_some_and(|b| !older(message.queued_ms, b.start.queued_ms)) {
                    self.observe_queue(message.queued_ms);
                    self.lose_with(Loss::PenEvidence);
                } else if message.kind == Kind::Up && bound.is_none() {
                    // The unreadable terminal has only an envelope. Fence future starts even
                    // while another contact is held; do not attach native evidence or lose it.
                    self.observe_queue(message.queued_ms);
                }
            }
        }
    }

    pub fn packet(&mut self, p: Packet) {
        if !self.dispatching || self.packet_used { return; }
        self.packet_used = true;
        let prior_floor = self.fence;
        if self.discard_retrieved {
            if p.kind == Kind::Down {
                self.observe_queue(p.queued_ms);
                self.miss(Missed::CaptureUnverified, Notice::Cancelled);
            } else { self.retire_tail(p, prior_floor); }
            return;
        }
        if p.kind == Kind::Down {
            if let Some(active) = self.contact {
                // Competing fresh start cancels, but cannot rewrite an admitted native epoch.
                if !older(p.queued_ms, active.start.queued_ms) {
                    self.observe_queue(p.queued_ms);
                    self.lose_contact();
                    self.miss(Missed::CaptureUnverified, Notice::Cancelled);
                } else if matches!(p.device, Device::Pen { .. }) {
                    // An older competing Down missed entry but cannot cancel this known binding.
                    self.missed = Some(if p.verified_start { Missed::ClockUnverified } else { Missed::CaptureUnverified });
                }
                return;
            }
            self.observe_queue(p.queued_ms);
            if prior_floor.is_some_and(|floor| !strictly_after(p.queued_ms, floor)) {
                let pen = matches!(p.device, Device::Pen { .. });
                let more_specific = matches!(self.missed, Some(Missed::PenUnreadable(_)));
                if pen && !p.verified_start {
                    self.miss(Missed::CaptureUnverified, Notice::NotReady);
                } else if p.verified_start && (self.missed.is_none() || (pen && !more_specific)) {
                    self.miss(Missed::ClockUnverified, Notice::NotReady);
                }
                return;
            }
            self.start(p);
            return;
        }
        let Some(bound) = self.contact else {
            self.retire_tail(p, prior_floor);
            return;
        };
        if bound.start.device != p.device {
            if matches!(p.device, Device::Pen { .. }) { self.retire_tail(p, prior_floor); }
            return;
        }
        if older(p.queued_ms, bound.start.queued_ms) { return; }
        let mouse = p.device == Device::Mouse;
        let captured_tie = mouse && p.captured_mouse && bound.start.captured_mouse && bound.last.captured_mouse
            && self.turn > bound.last_turn && p.queued_ms == bound.last.queued_ms
            && p.input_ms == bound.last.input_ms && p.counter == bound.last.counter;
        let native_ok = if mouse {
            p.captured_mouse && !older(p.input_ms, bound.last.input_ms)
                && (p.kind != Kind::Up || strictly_after(p.queued_ms, bound.last.queued_ms) || captured_tie)
        } else { self.epochs.permits_pen(p, bound.occurrence_counter) };
        let age = p.input_ms.wrapping_sub(bound.start.input_ms);
        if !native_ok || older(p.queued_ms, bound.last.queued_ms) || age >= HALF
            || (p.kind == Kind::Move && p.point.is_none())
        {
            self.observe_queue(p.queued_ms); // Quarantine observed queue time, not rejected native evidence.
            self.lose_with(if mouse { Loss::Contact } else { Loss::PenEvidence });
            return;
        }
        self.observe_queue(p.queued_ms);
        if let Some(point) = p.point {
            if !same_sample(p, bound.last) {
                match self.view.update(point, p.buttons, f64::from(age)) {
                    Ok(progress) => self.progress(progress),
                    Err(_) => { self.lose_contact(); self.notice = Notice::Invalid; return; }
                }
            }
        }
        if p.kind != Kind::Up {
            self.epochs.record_tail(p);
            let occurrence_counter = if p.counter == 0 { bound.occurrence_counter } else { p.counter };
            self.contact = Some(Bound { last: p, last_turn: self.turn, occurrence_counter, ..bound });
            return;
        }
        match self.view.finish(p.buttons, f64::from(age)) {
            Ok(Lift::Finished(stroke)) => {
                self.epochs.record_tail(p);
                self.contact = None;
                self.lift_in_dispatch = Some(p.device);
                let valid = valid_stroke(&stroke);
                self.pending = Some(Pending {
                    ticket: Ticket { token: bound.token, attempt: 0 }, edit: Edit::Ink(stroke),
                    hold: if valid { Hold::Retryable } else { Hold::Rejected },
                });
                if !valid { self.port.retire_contact(bound.token); }
                self.notice = if valid { Notice::LiftHeld } else { Notice::Invalid };
            }
            Ok(Lift::Unsupported(_)) => { self.epochs.record_tail(p); self.contact = None; self.port.retire_contact(bound.token); self.notice = Notice::Unsupported; }
            Err(_) => { self.lose_contact(); self.notice = Notice::Invalid; }
        }
    }

    fn retire_tail(&mut self, p: Packet, prior_floor: Option<u32>) {
        if prior_floor.is_some_and(|floor| older(p.queued_ms, floor)) { return; }
        match p.device {
            // No matching routed binding: never update the physical floor from a pen tail.
            // An eligible orphan terminal fences starts, not any other contact's bound packets.
            Device::Pen { .. } if p.kind == Kind::Up && self.epochs.permits_orphan_queue(p) => {
                self.observe_queue(p.queued_ms);
            }
            // The retrieved queue stamp is also the ordinary mouse native time.
            Device::Mouse if self.epochs.record_tail(p) => { self.observe_queue(p.queued_ms); }
            _ => {}
        }
    }

    pub fn retire_unrouted(&mut self, queued_ms: u32) {
        if self.dispatching { self.observe_queue(queued_ms); }
    }
    fn observe_queue(&mut self, time: u32) {
        if self.fence.is_none_or(|last| strictly_after(time, last)) { self.fence = Some(time); }
    }
    fn start(&mut self, p: Packet) {
        let Some(point) = p.point.filter(|_| p.verified_start) else {
            self.miss(Missed::CaptureUnverified, Notice::NotReady); return;
        };
        let Some(admission) = self.epochs.prepare_start(p) else {
            self.miss(Missed::ClockUnverified, Notice::NotReady); return;
        };
        // Preserve the retrieved mouse queue/native stamp policy. For pens, only a successful
        // begin installs the mark; a decoded-but-gated Down proves no admitted occurrence.
        let pen_admission = if p.device == Device::Mouse { self.epochs.admit(admission); None } else { Some(admission) };
        if self.closing { self.miss(Missed::Closing, Notice::Closing); return; }
        if !self.is_current() { self.miss(Missed::FrameNotReady, Notice::NotReady); return; }
        if !self.idle_for_edit() { self.miss(Missed::EditorBusy, Notice::Busy); return; }
        if p.device == Device::Mouse && !p.captured_mouse {
            self.miss(Missed::CaptureUnverified, Notice::NotReady); return;
        }
        let Some(token) = self.next_token() else { self.miss(Missed::EditorBusy, Notice::Busy); return };
        match self.view.begin(point, p.buttons, 0.0) {
            Ok(progress) => {
                if !self.wanted.is_some_and(|generation| self.port.try_begin_contact(token, generation)) {
                    let _ = self.view.cancel();
                    self.miss(Missed::EditorBusy, Notice::Busy);
                    return;
                }
                if let Some(admission) = pen_admission { self.epochs.admit(admission); }
                self.contact = Some(Bound { token, start: p, last: p, last_turn: self.turn, occurrence_counter: p.counter });
                self.missed = None;
                self.progress(progress);
            }
            Err(_) => self.notice = Notice::Invalid,
        }
    }
    fn miss(&mut self, missed: Missed, notice: Notice) {
        self.missed = Some(missed);
        self.notice = notice;
    }
    fn next_token(&mut self) -> Option<Token> {
        self.seq = self.seq.checked_add(1)?;
        Some(Token { scope: self.scope, serial: self.seq })
    }
    fn progress(&mut self, p: Progress) {
        self.notice = match p { Progress::Draft => Notice::Drawing, Progress::Unsupported(_) => Notice::Unsupported };
    }
    fn lose_contact(&mut self) { self.lose_with(Loss::Contact); }
    fn lose_with(&mut self, reason: Loss) {
        let preview = self.contact.take();
        if let Some(contact) = preview {
            self.incomplete_cancelled = true;
            let _ = self.view.cancel();
            self.port.retire_contact(contact.token);
        }
        let lost_preview = preview.is_some();
        // A lift is not eligible until its retrieved event is disposed. Loss inside that event
        // still vetoes it, but never touches an older completed or in-flight stroke.
        let lost_lift = self.dispatching && self.lift_in_dispatch.take().is_some();
        let lost_history = self.dispatching && std::mem::take(&mut self.history_in_dispatch);
        if lost_lift || lost_history {
            if let Some(pending) = self.pending.take() {
                if lost_lift { self.port.retire_contact(pending.ticket.token); }
                if lost_history { self.port.cancel_history(pending.ticket.token); }
            }
        }
        if lost_preview || lost_lift {
            // Keep a specific explanation until explicit acknowledgement, across later dispatches.
            if self.loss != Some(Loss::PenEvidence) { self.loss = Some(reason); }
            self.notice = Notice::Cancelled;
        }
    }

    pub fn history(&mut self, action: History) -> bool {
        if !self.idle_for_edit() || self.discard_retrieved {
            self.notice = if self.closing { Notice::Closing } else { Notice::NotReady };
            return false;
        }
        let Some(token) = self.next_token() else { self.notice = Notice::Busy; return false };
        if !self.wanted.is_some_and(|generation| self.port.stage_history(token, generation)) {
            self.notice = Notice::NotReady; return false;
        }
        self.pending = Some(Pending { ticket: Ticket { token, attempt: 0 }, edit: Edit::History(action), hold: Hold::Retryable });
        self.history_in_dispatch |= self.dispatching;
        true
    }

    /// Bounded and nonblocking. Signal drain before any offer/retry even when a later stroke is
    /// refused, in flight, or uncertain. Only this routine consumes acknowledgements.
    pub fn drive(&mut self) {
        if !self.dispatching { self.progress_port(!self.handoff); }
    }
    fn progress_port(&mut self, allow_offer: bool) {
        self.port.try_drain();
        self.poll_acks();
        if allow_offer { self.offer(); }
    }
    fn poll_acks(&mut self) -> bool {
        let mut adopted = false;
        for _ in 0..ACKS_PER_TURN {
            let Some(ack) = self.port.try_ack() else { break };
            let before = self.accepted().count();
            self.ack(ack);
            adopted |= self.accepted().count() > before;
        }
        adopted
    }
    fn offer(&mut self) {
        if self.accepted.iter().all(Option::is_some) { return; }
        let Some(p) = self.pending.as_mut().filter(|p| p.hold == Hold::Retryable) else { return };
        let Some(attempt) = p.ticket.attempt.checked_add(1) else { p.hold = Hold::Rejected; return };
        let next = Ticket { attempt, ..p.ticket };
        // Failed enqueue never consumed this attempt. Its absence cannot later produce an ack.
        match self.port.try_submit(next, &p.edit) {
            Submit::Queued => { p.ticket = next; p.hold = Hold::InFlight; }
            Submit::Full => {}
            Submit::Rejected => self.reject(),
        }
    }
    fn ack(&mut self, ack: Ack) {
        match ack {
            Ack::FrameRetired => self.invalidate(),
            Ack::DrainFailed(ticket) if self.accepted().any(|t| t == ticket) => self.save_failed = true,
            Ack::Durable(ticket) => {
                if let Some(slot) = self.accepted.iter_mut().find(|item| **item == Some(ticket)) {
                    *slot = None;
                    if self.accepted.iter().all(Option::is_none) { self.save_failed = false; }
                }
            }
            Ack::NoChange(ticket) if self.matches(ticket, Hold::InFlight)
                && self.pending.as_ref().is_some_and(|p| matches!(p.edit, Edit::History(_))) => {
                self.pending = None;
                self.invalidate(); // The real bridge retires its frame even for a no-op history request.
                self.notice = Notice::Idle;
            }
            Ack::Offer(ticket, disposition) if self.matches(ticket, Hold::InFlight) => match disposition {
                Disposition::Adopted => self.adopt(ticket),
                Disposition::Backpressure => self.set_hold(Hold::Retryable),
                Disposition::Rejected => self.reject(),
                Disposition::Uncertain => self.set_hold(Hold::Uncertain),
            },
            Ack::Reconciled(ticket, proof) if self.matches(ticket, Hold::Uncertain) => match proof {
                Evidence::Adopted => self.adopt(ticket),
                Evidence::ProvenUnadopted => self.set_hold(Hold::Retryable),
                Evidence::PermanentlyUnadopted => self.reject(),
            },
            _ => {} // Stale attempt, foreign scope, out-of-order durable, or wrong ack class.
        }
    }
    fn matches(&self, ticket: Ticket, hold: Hold) -> bool {
        self.pending.as_ref().is_some_and(|p| p.ticket == ticket && p.hold == hold)
    }
    fn set_hold(&mut self, hold: Hold) { if let Some(p) = &mut self.pending { p.hold = hold; } }
    fn reject(&mut self) {
        if self.pending.as_ref().is_some_and(|p| matches!(p.edit, Edit::History(_))) { self.pending = None; }
        else { self.set_hold(Hold::Rejected); }
        self.notice = Notice::Invalid;
    }
    fn adopt(&mut self, ticket: Ticket) {
        // A slot was reserved by serialization: only one offer exists and a submit needs capacity.
        if let Some(slot) = self.accepted.iter_mut().find(|s| s.is_none()) {
            *slot = Some(ticket);
            self.pending = None;
            self.invalidate();
            self.notice = Notice::Idle;
        }
    }

    pub fn into_owner(mut self, reason: ExitReason) -> Owner<P> {
        // The native lane may fail between complete Up and its final recheck. Keep that whole
        // local candidate as explicitly not offered; it cannot be redeemed or retried as ink.
        let staged = if self.dispatching && self.lift_in_dispatch.take().is_some() {
            self.pending.take().map(|mut p| {
                self.port.retire_contact(p.ticket.token);
                p.hold = Hold::Rejected;
                p
            })
        } else { None };
        self.lose_contact();
        if staged.is_some() { self.pending = staged; }
        self.closing = true;
        self.handoff = true;
        Owner { reason, life: self }
    }
    /// The caller can recover the whole Life on a premature close attempt, never just the port.
    pub fn take_clean(self) -> Result<P, Self> {
        if self.close() == Close::Clean { Ok(self.port) } else { Err(self) }
    }
}

#[must_use = "in-memory custody is not durability; the owner must retain or reconcile this bundle"]
pub struct Owner<P: Port> { pub reason: ExitReason, life: Life<P> }
impl<P: Port> Owner<P> {
    /// Evidence of a cancelled incomplete occurrence, not an already completed lift or an ack.
    pub(crate) fn incomplete_cancelled(&self) -> bool { self.life.incomplete_cancelled }
    pub fn pending(&self) -> Option<&Pending> { self.life.pending() }
    pub fn accepted(&self) -> impl Iterator<Item = Ticket> + '_ { self.life.accepted() }
    pub fn drive_without_resubmitting(&mut self) { self.life.progress_port(false); }
    /// One ownership transfer. Caller must retain the port and pending edit together, even if the
    /// latter was not acknowledged. These are not instructions to insert a second stroke.
    pub fn hand_to_owner(self) -> (P, Option<Pending>, [Option<Ticket>; MAX_ACCEPTED]) {
        (self.life.port, self.life.pending, self.life.accepted)
    }
}

fn same_sample(a: Packet, b: Packet) -> bool {
    a.point == b.point && a.buttons == b.buttons && (a.device == Device::Mouse
        || (a.input_ms == b.input_ms && a.frame == b.frame && a.counter == b.counter))
}
fn completed_overlay(pending: Option<&Pending>) -> Option<&Stroke> {
    match &pending?.edit { Edit::Ink(stroke) if valid_stroke(stroke) => Some(stroke), _ => None }
}
pub(crate) fn valid_stroke(s: &Stroke) -> bool {
    !s.highlighter && s.width_pt > 0.0 && s.width_pt <= MAX_DEMO_WIDTH_PT
        && !s.samples.is_empty() && s.samples.len() <= MAX_DRAFT_SAMPLES
        && s.samples.iter().all(|p| p.x.abs() <= DEMO_COORD_PT && p.y.abs() <= DEMO_COORD_PT
            && (0.0..=1.0).contains(&p.p))
}
