//! Portable UI state and Store-bridge protocol. No I/O, wall clock, spawned work, or Win32.
#[path = "laser.rs"]
pub(crate) mod laser;
#[path = "precise_pen.rs"]
pub(crate) mod precise_pen;
use crate::demo_view::{DemoView, Lift, Progress, ViewSample, Viewport, MAX_DRAFT_SAMPLES};
use crate::ink::{Sample, Stroke};
use crate::input_epoch::{older, strictly_after, Epochs, HALF};
pub use crate::paint_receipt::{PaintProbe, PaintTag, ReceiptAction};
use crate::paint_receipt::Provisional;
use crate::tool::PenButtons;
use crate::demo_view::Selection;
use crate::shape_tool::{Drawing, Shape};
use nightink::model::ShapeForm;
use crate::ruler::{Drag, Edge, Ruler};
use nightink::model::{Rect, Xform};
use nightink::page_edit::{PageEdit, Room};
use nightink::demo_bridge::{Frame, FrameTag, SelectedInk, VisibleInk};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(crate) enum SelectionAction {
    MenuColor([u8; 3]),
    MenuCut(u32),
    Duplicate,
    Remember(u32), Cut(u32), Delete, Recolor([u8; 3]), Transform(Xform) }

// Only geometry and the Windows sequence live here. The Editor owns the originals.
#[derive(Clone, Copy)]
struct Clipboard { sequence: u32, bounds: Rect, has_picture: bool, ink: SelectedInk }

// A deliberate move cancels this; layout reflow alone keeps the landing eligible.
struct PasteFollow {
    scope: Scope,
    size: Option<(u32, u32)>,
    point: Option<(f32, f32)>,
}

#[derive(Clone, Copy)]
pub(crate) struct RoomPreview {
    pub band: Room,
    pub live: bool,
}

enum AfterEdit {
    Transform(Xform),
    Text,
    Select,
    Clear,
    Room,
    Recolor,
    Remember(Clipboard),
    Cut(Clipboard, bool),
    MenuColor([u8; 3]),
    SelectCopies(Clipboard, Xform),
}

pub(crate) const ROOM_FULL: &str = "Too much writing below. Nothing moved.";
pub(crate) const ROOM_UNSAFE: &str = "Cannot move this writing safely. Nothing moved.";
pub(crate) const PAGE_FULL: &str = "Page cannot get longer. Nothing moved.";
pub(crate) const NOTHING_TO_PASTE: &str = "Nothing to paste";
pub(crate) const SAVE_UNCONFIRMED: &str = "Save not confirmed. Keep Davaat open. Do not retry.";
pub const DEMO_COORD_PT: f32 = 1_000_000.0;
use nightink::demo_bridge::MAX_DEMO_STROKE_WIDTH_PT;
pub(crate) const MAX_ACCEPTED: usize = 4;
const ACKS_PER_TURN: usize = 8;

/// Supplied by the live bridge, unique to this opening, not a path hash. The bridge validates the
/// same library and page on every command and maps Token once to any eventual editor reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope { pub session: u64, pub library: u64, pub page: u64, pub activation: u64 }
/// Same page activation, canvas geometry, transform and pen settings across ink-only repaints.
/// The bridge accepts a changed palette only with a new library revision.
#[derive(Clone, Copy, PartialEq)]
pub struct InkBasis { pub scope: Scope, pub view: nightink::demo_bridge::ViewSpec, pub revision: u64 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token { pub scope: Scope, pub serial: u64 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket { pub token: Token, pub attempt: u32 }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum History {
    SetPageDate { before: Option<nightink::model::PageMinute>, after: Option<nightink::model::PageMinute> },
    Undo, Redo, CyclePaper, CycleSpacing, SwitchStart(u32), SetPaper(nightink::page::PaperChoice),
    Background([u8; 3]),
    Distance(u16),
    UseForNewPages,
    SetSetup(nightink::demo_bridge::PageSetup, u32),
}

#[derive(Debug, PartialEq)]
pub enum Edit { Ink(Stroke), History(History), Paste(std::sync::Arc<nightink::image_asset::Picture>) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Submit { Queued, Full, Rejected, InkNotDrawable(crate::demo_bitmap::Error) }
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
/// `InkNotDrawable` is a local refusal before ink publication; the port retires the empty lease.
/// Backpressure/Rejected prove no adoption and no live editor reservation (none or discard ack).
/// Adopted means the editor owns the entire edit, not that it is proved or in a committed frame.
/// Durable follows adoption for the same ticket and cannot mean queued, failed, or ambiguous.
/// Drain is an idempotent wake for accepted work regardless of unresolved offers; only durable
/// token acks retire accepted work. The bridge uses a single ordered, bounded acknowledgement lane.
pub trait Port {
    /// Real input reserves one exact previously presented frame. While the owner replies, Life
    /// may collect this same occurrence, bounded and volatile; it cannot start from a later tail.
    fn try_begin_contact(&mut self, _token: Token, _generation: u64) -> bool { true }
    /// Only a live, same-view ink frame can anchor a volatile follow-up. No lease implied.
    fn ink_basis(&self) -> Option<InkBasis> { None }
    fn opening_typography(&self) -> Option<&str> { None }
    fn remember_typography_on_close(&mut self, _style: String) {}
    fn laser_style(&self) -> nightink::demo_presets::LaserStyle { Default::default() }
    fn remember_laser_on_close(&mut self, _style: nightink::demo_presets::LaserStyle) {}
    fn whole_eraser(&self) -> bool { true }
    fn remember_eraser_on_close(&mut self, _whole: bool) {}
    fn scroll_frame(&self) -> Option<&Frame> { None }
    fn visible_frame(&self, _view: crate::demo_adapter::Visible) -> Option<&Frame> { None }
    fn reservation_ready(&self, _token: Token) -> bool { false }
    fn retire_contact(&mut self, _token: Token) {}
    fn stage_history(&mut self, _token: Token, _generation: u64) -> bool { true }
    fn cancel_history(&mut self, _token: Token) {}
    /// Called only on the exact successful *final* paint recheck, never for a provisional probe.
    fn commit_presentation(&mut self, _tag: PaintTag) -> bool { true }
    fn revoke_presentation(&mut self) {}
    /// Volatile bridge discard may still be in flight after Life has no active contact.
    fn owner_needs_settlement(&self) -> bool { false }
    // Unlike settlement, a read-only list query must not start a slow-save clock.
    fn save_in_flight(&self) -> Option<SaveId> { self.library_action_in_flight().then_some(SaveId::Unkeyed) }
    /// Terminal owner failure, not a recoverable save warning or a drawing limit.
    fn failed(&self) -> bool { false }
    fn library_action_in_flight(&self) -> bool { false }
    fn try_submit(&mut self, ticket: Ticket, edit: &Edit) -> Submit;
    fn try_submit_drawing(&mut self, ticket: Ticket, edit: &Edit, _form: Option<ShapeForm>) -> Submit {
        self.try_submit(ticket, edit)
    }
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
#[derive(Clone, Copy, Debug, PartialEq)]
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

// A bounded, newest-first Windows read. Never use a truncated buffer or a prefix
// of a failed decode. The head is corroboration, not another point to append.
pub(crate) const MAX_PEN_HISTORY: usize = 64;
const _: () = assert!(MAX_PEN_HISTORY <= u64::BITS as usize); // CheckedHistory::retained
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) fn read_pen_history<T: Copy + Default>(
    count: u32, read: impl FnOnce(&mut [T]) -> Option<u32>, mut decode: impl FnMut(T) -> Option<Packet>,
) -> Vec<Packet> {
    if !(2..=MAX_PEN_HISTORY).contains(&(count as usize)) { return Vec::new(); }
    // One spare entry distinguishes a longer, truncated result from an exact fit.
    let mut buffer = [T::default(); MAX_PEN_HISTORY + 1];
    let mut packets = Vec::new();
    if read(&mut buffer) != Some(count) || packets.try_reserve_exact(count as usize).is_err() { return packets; }
    for &entry in &buffer[..count as usize] {
        let Some(p) = decode(entry) else { return Vec::new() };
        packets.push(p);
    }
    packets
}

// Physical canvas pixels, before zoom/scroll and storage quantization. Compare to
// the segment (not the infinite line), so a sharp reversal survives thinning.
fn redundant(a: ViewSample, p: ViewSample, b: ViewSample) -> bool {
    if p == a || p == b { return true; }
    if (p.pressure - a.pressure).abs() > 1.0 / 64.0 || (p.pressure - b.pressure).abs() > 1.0 / 64.0 { return false; }
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let (x, y) = (p.x - a.x, p.y - a.y);
    let length2 = dx * dx + dy * dy;
    let t = if length2 == 0.0 { 0.0 } else { ((x * dx + y * dy) / length2).clamp(0.0, 1.0) };
    (x - t * dx).powi(2) + (y - t * dy).powi(2) <= 0.25
}

/// Selection or run identity must survive the entire Down / Up sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RestoreHit { Bring(u64), Cancel(u64) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OkTarget {
    pub id: LossId,
    pub paused: Option<u64>,
    pub revision: u64,
}

/// Identity of a target in the exact successfully painted native scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PaintHit {
    pub tag: PaintTag, pub index: usize,
    pub restore: Option<RestoreHit>,
    /// A proved PDF intent can wait for settlement. It never authorizes an edit.
    pub export: bool,
    // A proposed OK has serial zero. Down and Up require the same accepted publication.
    pub ok: Option<(OkTarget, u64)>,
    /// Number shown by the acknowledgement button; zero for all other controls.
    pub lost: usize,
}

/// The controls region consumes input even when its pixels, target, or owner are not ready.
#[derive(Clone, Copy)]
pub(crate) enum Surface { Canvas, Controls(Option<PaintHit>) }

pub(crate) struct PenEdges<'a> {
    pub ink_tail: bool, // A bound ink tail never performs a control hit test.
    pub outside: bool,
    exit: Option<usize>, // First chronological exit in newest-first, still untrusted history.
    outside_history: [bool; MAX_PEN_HISTORY],
    crossed_controls: bool,
    pub(crate) precise_start: Option<precise_pen::Start>,
    pub(crate) precise_tail: Option<precise_pen::Offset>,
    pub(crate) precise_history: Option<&'a precise_pen::HistoryOffsets>,
}
impl PenEdges<'_> {
    pub(crate) fn surface(&self, hit_test: impl FnOnce() -> Surface) -> Surface {
        if self.ink_tail { Surface::Canvas } else { hit_test() }
    }

    pub(crate) fn may_exit(&self) -> bool { self.outside || self.exit.is_some() }
}
impl Default for PenEdges<'_> {
    fn default() -> Self {
        Self { ink_tail: false, outside: false, exit: None, outside_history: [false; MAX_PEN_HISTORY], crossed_controls: false,
            precise_start: None, precise_tail: None, precise_history: None }
    }
}

struct CheckedHistory {
    samples: Vec<Sample>,
    retained: u64, // Newest-first packet indices, at most MAX_PEN_HISTORY.
}

#[derive(Clone, Copy)]
enum Binding {
    Canvas { token: Option<Token>, waiting: bool, edge: Option<Edge> },
    Ruler(Drag),
    Laser,
    Eraser, Control(PaintHit),
}
#[derive(Clone, Copy)]
struct Bound {
    binding: Binding, start: Packet, last: Packet, last_turn: u64,
    occurrence_counter: u64, // Admitted Down / accepted Move only; zero means absent proof.
    precision: precise_pen::Mode,
}

/// Sent callback notifications carry an ID, not native sample/occurrence proof.
pub fn pen_callback_loss(published: Option<u32>, sent_id: u32) -> bool { published == Some(sent_id) }

#[derive(Clone, Copy, Debug)]
pub enum SentPenKind { CaptureChanged, Update, Up }

/// One exact queue head per class. A matching Down, even a palm or promoted
/// mouse message, keeps the post-dispatch peek armed for that class only.
/// Unlike a sent PenDownVeto these are queue identities, not capture notifications.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CopyDowns {
    pub pointer: Option<PenMessage>,
    pub mouse: Option<u32>,
    advance_pointer: bool,
    advance_mouse: bool,
}
impl CopyDowns {
    pub fn queued(pointer: Option<PenMessage>, mouse: Option<u32>) -> Self {
        Self { pointer, mouse, ..Self::default() }
    }
    pub fn take_pointer(&mut self, down: PenMessage) -> bool {
        let matched = self.pointer.take() == Some(down);
        self.advance_pointer |= matched;
        matched
    }
    pub fn take_mouse(&mut self, queued_ms: u32) -> bool {
        let matched = self.mouse.take() == Some(queued_ms);
        self.advance_mouse |= matched;
        matched
    }

    // Cancel/lost capture or a nested loop can remove an event without routing it.
    // Never mark its replacement, nor forget a still-queued start on a page switch.
    pub fn retain(&mut self, queued: Self) {
        // Only a consumed match advances. An empty peek ends the chain.
        if std::mem::take(&mut self.advance_pointer) { self.pointer = queued.pointer; }
        else if self.pointer != queued.pointer { self.pointer = None; }
        if std::mem::take(&mut self.advance_mouse) { self.mouse = queued.mouse; }
        else if self.mouse != queued.mouse { self.mouse = None; }
    }
}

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

    pub(crate) fn blocks(self, message: PenMessage) -> bool { self.matched && self.candidate == Some(message) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice { Idle, Drawing, NotReady, Busy, Closing, Cancelled, Unsupported, Invalid, Cut, PasteTooWide, OutsidePage, RasterLimit, RasterUnverified, LiftHeld, HandoffBlocked }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missed { FrameNotReady, EditorBusy, Closing, CaptureUnverified, ClockUnverified, PenUnreadable(PenFailure) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loss { Contact, PenEvidence }

/// What was lost, not proof it was communicated to the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LossId {
    generation: u64,
    count: usize,
    reason: Loss,
    refusal: Option<Notice>,
    scope: Scope,
    closing: bool,
}

// Shell context for wording only. This is not a receipt for a key or a painted button.
#[derive(Clone, Copy, Default)]
pub(crate) struct TitleAdvice {
    pub(crate) escape: bool,
    pub(crate) library_uncertain: bool,
}

// A token serial survives retries, waiting, adoption and slot changes. The
// library and page command queues have independent serial number spaces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaveId { Edit(u64), Library(u64), Page(u64), Unkeyed }
// Four accepted, one offered, two completed lifts waiting, one owner command.
const MAX_WAITING: usize = 2;
pub(crate) const SAVE_SLOTS: usize = MAX_ACCEPTED + 1 + MAX_WAITING + 1;

/// The tab row and caption share the save decision, never the acknowledgement receipt.
#[derive(Default, Debug)]
pub(crate) struct Messages {
    pub(crate) saving: bool,
    pub(crate) saves: [Option<SaveId>; SAVE_SLOTS],
    pub(crate) warning: Option<&'static str>,
    pub(crate) hint: Option<&'static str>,
    pub(crate) notice: Option<&'static str>,
}

impl Messages {
    pub(crate) fn text_warning(unsaved: bool, failed: bool, controls_only: bool, retry: bool) -> Option<&'static str> {
        if !unsaved { None }
        else if failed { Some("Text save unconfirmed. Ctrl+Shift+Q for options.") }
        else if controls_only { Some("Text not saved. Resize or scroll to restore the page.") }
        else if retry { Some("Text not saved. Retry or Discard.") }
        else { None }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LossTitle(Option<(LossId, u64)>);

// One retrieved Esc, never persisted or reused on another dispatch.
pub(crate) struct LossKey {
    title: LossTitle,
    id: LossId,
    queued: u32,
    retrieved: u64,
    turn: u64,
}

impl LossTitle {
    pub(crate) fn invalidate(&mut self) { self.0 = None; }

    fn elapsed(self, current: Option<LossId>, now: u64) -> Option<(LossId, u64)> {
        let (id, shown) = self.0?;
        let elapsed = now.checked_sub(shown)?;
        (current == Some(id) && elapsed < u64::from(HALF)).then_some((id, elapsed))
    }

    // Equal text cannot prove a new loss, refocus or close. A stable title keeps its floor.
    pub(crate) fn prepare(&mut self, changed: bool, target: Option<LossId>, now: u64) -> bool {
        if !changed && self.elapsed(target, now).is_some() { return false; }
        self.invalidate();
        changed || target.is_some()
    }

    pub(crate) fn published(&mut self, target: LossId, success: bool, after: Option<LossId>, now: u64) {
        self.0 = (success && after == Some(target)).then_some((target, now));
    }

    pub(crate) fn escape(self, current: Option<LossId>, queued: u32, now: u64,
                        repeat: bool, focused: bool, interrupted: bool) -> Option<LossId> {
        if repeat || !focused || interrupted { return None; }
        let (id, elapsed) = self.elapsed(current, now)?;
        // shown < queued <= now. A future stamp projects to a large age.
        let age = (now as u32).wrapping_sub(queued);
        (u64::from(age) < elapsed).then_some(id)
    }
}

// Require exactly one synchronous caption notification on the expected window.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum CaptionWrite {
    #[default] Unknown, Expect(usize), Seen, Current,
}
impl CaptionWrite {
    pub(crate) fn begin(hwnd: usize, old: &mut LossTitle) -> Self {
        old.invalidate();
        Self::Expect(hwnd)
    }
    pub(crate) fn observed(self, hwnd: usize) -> Self {
        if self == Self::Expect(hwnd) { Self::Seen } else { Self::Unknown }
    }
    pub(crate) fn ended(self, ok: bool) -> Self {
        if ok && self == Self::Seen { Self::Current } else { Self::Unknown }
    }
    pub(crate) fn current(self) -> bool { self == Self::Current }
}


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

#[derive(Clone, Copy, Default)]
pub(crate) struct Eraser { pub selected: bool, pub whole: bool }
impl Eraser {
    fn edit(self, path: Vec<(f32, f32)>) -> PageEdit {
        PageEdit::Erase { path, radius_pt: 6.0, whole: self.whole }
    }
    pub(crate) fn select(&mut self) {
        if self.selected { self.whole = !self.whole; }
        self.selected = true;
    }
}

#[derive(Default)]
struct EraserTrail {
    path: Vec<(f32, f32)>,
    // Display only. The lift always sends the original full path.
    preview: Option<(FrameTag, usize, Arc<[VisibleInk]>)>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Lasso { pub selected: bool, pub rectangle: bool, pub room: bool }
impl Lasso {
    pub(crate) fn in_room(self) -> bool { self.selected && self.room }
    pub(crate) fn select(&mut self) {
        self.rectangle = false;
        self.room = false;
        self.selected = true;
    }
}

pub struct Life<P: Port> {
    port: P,
    scope: Option<Scope>,
    recovery_opening: Option<(u64,u64)>,
    seq: u64,
    edit_cut: u64, // new local edits only, not owner adoption or paint generations
    view: DemoView,
    draft_reset: u64,
    // One reusable, bounded backup of the ordinary positions for this contact.
    pen_pixels: Vec<(f64, f64)>,
    contact: Option<Bound>,
    pub(crate) shape: Option<Shape>,
    shape_preview: Vec<Stroke>,
    shape_lift: Option<(ShapeForm, Vec<Stroke>)>,
    shape_form: Option<ShapeForm>,
    // Like pending/waiting, at most three single-stroke reservations. Retrying
    // must use the shape at lift, not the currently selected tool.
    forms: Vec<(Token, ShapeForm)>,
    pub(crate) ruler: Option<Ruler>,
    ruler_staged: Option<(PaintTag, Ruler)>,
    ruler_shown: Option<Ruler>,
    pub(crate) pixels_per_dip: f64,
    pub(crate) laser: laser::Laser,
    pub(crate) eraser: Eraser,
    eraser_trail: Option<EraserTrail>,
    pub(crate) lasso: Lasso,
    pub(crate) selection: Option<Selection>,
    pub(crate) selected_ink: SelectedInk,
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) selection_menu: crate::demo_ui::selection_menu::State,
    lasso_lift: Option<Vec<(f32, f32)>>,
    room_pull: bool,
    room_reply: bool,
    clipboard: Option<Clipboard>,
    clipboard_succeeded: bool,
    after_edit: AfterEdit,
    pub(crate) text_reply: Option<Result<Option<Arc<nightink::model::Item>>, nightink::demo_bridge::Reject>>,
    paste_follow: Option<PasteFollow>,
    /// Queue-clock high water for future starts, not validation of a currently bound packet.
    /// A tie cannot start another contact, including after a queue-only orphan observation.
    fence: Option<u32>,
    epochs: Epochs,
    turn: u64,
    packet_used: bool,
    dispatching: bool,
    discard_retrieved: bool,
    lift_in_dispatch: Option<Device>,
    edge_in_dispatch: bool, // A verified exit has completed the in-canvas prefix.
    history_in_dispatch: bool,
    control_in_dispatch: Option<(Option<Device>, PaintHit)>,
    ok_interrupted: bool,
    closing: bool,
    loss: Option<Loss>,
    lost_strokes: usize,
    loss_generation: Option<u64>, // exhaustion is permanent
    // Keep the refusal detail separate from transient notices and any earlier pen evidence loss.
    refused_ink: Option<Notice>,
    incomplete_cancelled: bool,
    handoff: bool,
    pending: Option<Pending>,
    // Up to two following lifts. Only pending has a reservation or can receive an ack.
    waiting: Vec<Pending>,
    ink_run: Option<(usize, InkBasis)>,
    accepted: [Option<Ticket>; MAX_ACCEPTED],
    wanted: Option<u64>,
    shown: Option<u64>,
    provisional: Option<Provisional>,
    save_failed: bool,
    pub(crate) navigation_limited: bool,
    notice: Notice,
    missed: Option<Missed>,
}

impl<P: Port> Life<P> {
    pub fn new(scope: Scope, viewport: Viewport, port: P) -> Self {
        Self::new_inner(Some(scope), None, viewport, port)
    }
    pub(crate) fn new_unadmitted(viewport: Viewport, port: P) -> Self {
        Self::new_inner(None, None, viewport, port)
    }
    pub(crate) fn new_recovery(opening: u64, activation: u64, viewport: Viewport, port: P) -> Self {
        Self::new_inner(None, Some((opening, activation)), viewport, port)
    }
    fn new_inner(scope: Option<Scope>, recovery_opening: Option<(u64,u64)>, viewport: Viewport, port: P) -> Self {
        let eraser = Eraser { selected: false, whole: port.whole_eraser() };
        Self {
            laser: laser::Laser::new(port.laser_style()),
            port, scope, recovery_opening, seq: 0, edit_cut: 0, draft_reset: 0, pen_pixels: Vec::new(), view: DemoView::new(viewport), contact: None, fence: None,
            ruler: None, ruler_staged: None, ruler_shown: None,
            shape: None, shape_preview: Vec::new(), shape_lift: None, shape_form: None, forms: vec![], pixels_per_dip: 1., eraser, eraser_trail: None,
            selected_ink: SelectedInk::default(),
            #[cfg(any(test, all(windows, feature = "nightink_demo")))]
            selection_menu: Default::default(),
            lasso: Lasso::default(), selection: None, lasso_lift: None, room_pull: false, room_reply: false, clipboard: None, clipboard_succeeded: false, text_reply: None, after_edit: AfterEdit::Clear,
            paste_follow: None,
            epochs: Epochs::default(), turn: 0, packet_used: false, dispatching: false,
            discard_retrieved: false, lift_in_dispatch: None, edge_in_dispatch: false, history_in_dispatch: false, control_in_dispatch: None,
            ok_interrupted: false, loss_generation: Some(0),
            closing: false, loss: None, lost_strokes: 0, refused_ink: None, incomplete_cancelled: false,
            handoff: false, pending: None, waiting: Vec::new(), ink_run: None, accepted: [None; MAX_ACCEPTED], wanted: Some(1),
            shown: None, provisional: None, save_failed: false, navigation_limited: false, notice: Notice::NotReady, missed: None,
        }
    }

    pub fn scope(&self) -> Option<Scope> { self.scope }
    pub fn viewport(&self) -> Viewport { self.view.viewport() }
    pub fn bound(&self) -> Option<Device> { self.contact.map(|b| b.start.device) }
    pub(crate) fn control_needs_recheck(&self) -> bool { self.control_in_dispatch.is_some() }
    pub(crate) fn erases_at_down(&self, buttons: PenButtons) -> bool {
        buttons.eraser || (self.eraser.selected && self.selection.is_none() && !buttons.barrel)
    }
    pub(crate) fn set_pen(&mut self, pen: nightink::model::Pen) -> bool {
        if self.scope.is_none() || self.dispatching || self.contact.is_some() || !self.waiting.is_empty() { return false; }
        self.ink_run = None;
        self.view.set_pen(pen).is_ok()
    }
    pub(crate) fn pointing(&self) -> bool {
        self.contact.is_some_and(|b| matches!(b.binding, Binding::Laser))
    }
    pub(crate) fn bound_to_control(&self) -> bool { self.contact.is_some_and(|b| matches!(b.binding, Binding::Control(_))) }
    // Study binds a control in client pixels, not a writing tool. The shell
    // supplies the verified control Up position even for a pressureless lift.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn study_tap(&self, point: ViewSample) -> bool {
        self.contact.is_none_or(|bound| matches!(bound.binding, Binding::Control(_))
            && bound.start.point.is_some_and(|p| (p.x - point.x).hypot(p.y - point.y) < 8. * self.pixels_per_dip))
    }
    /// Keep a just-staged lift visible to callback loss until its dispatch settles. Clearing at
    /// packet completion would prevent a matching sent loss from vetoing this unoffered edit.
    pub fn callback_pen_id(&self) -> Option<u32> {
        match self.bound().or(self.lift_in_dispatch).or(self.control_in_dispatch.and_then(|(device, _)| device)) {
            Some(Device::Pen { id, .. }) => Some(id),
            _ => None,
        }
    }
    pub(crate) fn placement_notice(&mut self, refused: bool) {
        if refused { self.notice = Notice::OutsidePage; }
        else if self.notice == Notice::OutsidePage { self.notice = Notice::Idle; }
    }
    pub fn notice(&self) -> Notice {
        if let Some(reason) = self.refused_ink { return reason; }
        if self.notice == Notice::NotReady && self.is_current() { Notice::Idle } else { self.notice }
    }
    pub fn missed(&self) -> Option<Missed> { self.missed }
    pub fn loss_needs_ack(&self) -> bool { self.loss.is_some() }
    pub(crate) fn lost_strokes(&self) -> usize { self.lost_strokes }
    pub fn loss_reason(&self) -> Option<Loss> { self.loss }
    pub(crate) fn refusal(&self) -> Option<Notice> { self.refused_ink }
    pub(crate) fn loss_id(&self) -> Option<LossId> {
        if self.lost_strokes == 0 { return None; }
        Some(LossId {
            generation: self.loss_generation?, count: self.lost_strokes,
            reason: self.loss?, refusal: self.refused_ink, scope: self.scope?, closing: self.closing,
        })
    }
    fn advance_loss(&mut self, n: usize) {
        self.loss_generation = self.loss_generation.and_then(|g| g.checked_add(u64::try_from(n).ok()?));
    }
    fn charge_loss(&mut self, n: usize) {
        self.advance_loss(n);
        self.lost_strokes = self.lost_strokes.saturating_add(n);
    }
    pub fn desired(&self) -> Option<u64> { self.wanted }
    pub fn shown(&self) -> Option<u64> { self.shown }
    pub fn is_current(&self) -> bool { self.wanted.is_some() && self.wanted == self.shown }
    pub(crate) fn edit_cut(&self) -> u64 { self.edit_cut }
    pub fn save_failed(&self) -> bool { self.save_failed }
    pub(crate) fn loss_save_failed(&self) -> bool {
        self.save_failed || self.port.failed() || self.pending().is_some_and(|p| matches!(p.hold, Hold::Rejected | Hold::Uncertain))
    }
    pub fn pending(&self) -> Option<&Pending> { self.pending.as_ref().or(self.waiting.first()) }
    pub fn accepted(&self) -> impl Iterator<Item = Ticket> + '_ { self.accepted.iter().flatten().copied() }
    pub fn idle_for_edit(&self) -> bool {
        self.scope.is_some() && self.refused_ink.is_none() && self.idle_for_gesture()
            && self.accepted.iter().any(Option::is_none)
    }
    fn idle_for_gesture(&self) -> bool {
        !self.closing && self.contact.is_none() && self.pending().is_none() && self.is_current()
    }
    pub(crate) fn idle_for_capture(&self, surface: Surface) -> bool {
        match surface {
            Surface::Canvas => self.idle_for_edit(),
            Surface::Controls(Some(hit)) => self.admit_hit(hit),
            Surface::Controls(None) => false,
        }
    }

    /// Bridge transport is accessible to the frame/transport driver, outside WndProc only.
    pub fn transport(&mut self) -> &mut P { &mut self.port }
    pub fn snapshot<R>(&mut self, work: impl FnOnce(&mut P, Option<&Stroke>, &[&Stroke]) -> R) -> R {
        // A selection is a screen overlay, never a stroke in the queued ink layers.
        let draft = live_preview(&self.view, self.shape, self.shape_preview.first())
            .filter(|_| self.view.lasso_trail().is_none());
        // Compound shapes have no concurrent ink reservation. Borrow all parts
        // of the same draft, never the path actually traced by the hand.
        if self.compound_drag() && draft.is_some() {
            let rest: Vec<_> = self.shape_preview[1..].iter().collect();
            return work(&mut self.port, draft, &rest);
        }
        let lift = completed_overlay(self.pending.as_ref());
        let saving = lift.is_some() || self.accepted().next().is_some();
        if self.waiting.is_empty() && (draft.is_none() || !saving) {
            return work(&mut self.port, draft.or(lift), &[]);
        }
        // Keep queued ink separate: the next reservation needs a fresh committed base.
        // Until then the bridge may still supply a held stroke in front of this queue.
        let following: Vec<_> = self.waiting.iter().filter_map(|p| completed_overlay(Some(p))).chain(draft).collect();
        work(&mut self.port, lift, &following)
    }
    pub fn has_local_overlay(&self) -> bool {
        self.eraser_path().is_some() || self.compound_drag() || self.preview().is_some() || completed_overlay(self.pending()).is_some()
    }
    pub(crate) fn eraser_path(&self) -> Option<&[(f32, f32)]> {
        self.eraser_trail.as_ref().map(|trail| trail.path.as_slice())
    }
    pub(crate) fn erase_preview(&mut self, view: crate::demo_adapter::Visible) -> Option<Arc<[VisibleInk]>> {
        let trail = self.eraser_trail.as_mut()?;
        let frame = self.port.visible_frame(view)?;
        let len = trail.path.len();
        let (base, start) = match &trail.preview {
            Some((tag, n, ink)) if *tag == frame.tag && *n == len => return Some(ink.clone()),
            // A tap is a zero-length segment, *not* part of the first real move.
            Some((tag, n, ink)) if *tag == frame.tag && *n > 1 => (&ink[..], n - 1),
            _ => (&frame.ink[..], 0),
        };
        let edit = self.eraser.edit(trail.path[start..].to_vec());
        let ink = VisibleInk::preview_erase(base, edit)?;
        trail.preview = Some((frame.tag, len, ink.clone()));
        Some(ink)
    }
    /// Only freehand pen drafts grow by appending to an immutable prefix. Shapes,
    /// selection paths and completed lifts must use the ordinary complete raster.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn live_pen(&self) -> Option<(Token, u64)> {
        let bound = self.contact?;
        let Binding::Canvas { token: Some(token), .. } = bound.binding else { return None };
        (matches!(bound.start.device, Device::Pen { .. }) && self.shape.is_none()
            && self.view.draft()?.error.is_none()).then_some((token, self.draft_reset))
    }

    pub fn preview(&self) -> Option<&Stroke> {
        live_preview(&self.view, self.shape, self.shape_preview.first())
    }
    // Keep the underlying paint receipt just like a lasso, even if the drag
    // returns briefly to its starting point and the outline disappears.
    pub(crate) fn compound_drag(&self) -> bool {
        self.shape.is_some_and(Shape::compound) && self.view.draft().is_some()
    }
    pub(crate) fn cancel_shape_drag(&mut self) -> bool {
        if self.shape.is_none() || self.view.draft().is_none() { return false; }
        let Some(Binding::Canvas { token, waiting, .. }) = self.contact.map(|b| b.binding) else { return false };
        self.contact = None;
        let _ = self.view.cancel();
        self.shape_preview.clear();
        if let Some(token) = token.filter(|_| !waiting) { self.port.retire_contact(token); }
        self.notice = Notice::Idle;
        true
    }
    pub(crate) fn select_laser(&mut self) {
        self.selection = None;
        self.lasso.selected = false;
        self.eraser.selected = false;
        self.shape = None;
        self.laser.selected = true;
    }
    pub(crate) fn select_shape(&mut self, shape: Shape) {
        self.laser.leave();
        self.selection = None;
        self.lasso.selected = false;
        self.eraser.selected = false;
        self.shape = Some(shape);
    }
    pub(crate) fn select_lasso(&mut self) {
        self.laser.leave();
        self.shape = None;
        if !self.lasso.selected { self.selection = None; }
        self.eraser.selected = false;
        self.lasso.select();
    }
    pub(crate) fn cancel_room_pull(&mut self) -> bool {
        if !self.room_pull { return false; }
        self.lose_contact();
        true
    }
    pub(crate) fn room_preview(&self, view: crate::demo_adapter::Visible, paper: nightink::model::Look,
        pt_per_dip: f32,
    ) -> Option<RoomPreview> {
        if !self.room_pull { return None; }
        let path = &self.view.lasso_trail()?.samples;
        let pull = Room::pull(paper, path.first()?.y, path.last()?.y, pt_per_dip);
        // The frame's guide ticket holds this exact revision, including hidden
        // columns and the full tail even when the A4 plan was truncated.
        let resolved = self.port.visible_frame(view).and_then(|frame| {
            let (_, document) = frame.pdf_document().ok()?;
            let bounds = || document.item_bounds_for(frame.tag.scope.page);
            // The save checks every moved stroke against the demo width cap,
            // not just those in the visible frame. A stationary wide mark is OK.
            if document.item_bounds()?.any(|(b, ink)| ink.is_some_and(|s|
                s.width_pt > nightink::demo_bridge::MAX_DEMO_STROKE_WIDTH_PT && pull.moves(b))) { return None; }
            let band = pull.preview(bounds()?, frame.paper.start.item_bounds(frame.edit_min()).y0)?;
            let mut live = true;
            if band.distance() < 0. {
                let (w, h) = (f64::from(view.width), f64::from(view.height));
                let canvas = Rect::new(view.viewport.to_page(0., 0.).ok()?, view.viewport.to_page(w, h).ok()?);
                // The bridge already fetches two extra pixels plus one point below the canvas.
                let fetched = view.viewport.to_page(0., h + 2.).ok()?.1 + 1.;
                let shift = Xform::shift(0., band.distance());
                live = !bounds()?.any(|b| b.y0 > fetched && band.moves(b) && shift.rect(b).intersects(&canvas));
            }
            Some(RoomPreview { band, live })
        });
        Some(resolved.unwrap_or(RoomPreview { band: pull, live: false }))
    }
    pub(crate) fn take_room_reply(&mut self) -> bool { std::mem::take(&mut self.room_reply) }
    pub(crate) fn editing_overlay(&self) -> bool {
        self.eraser_trail.is_some() || self.view.lasso_trail().is_some() || self.compound_drag()
    }

    fn item_start(&self) -> nightink::model::WritingStart {
        self.port.scroll_frame().map_or_else(Default::default, |f| f.paper.start)
    }
    pub(crate) fn edit_min(&self) -> (f64, f64) {
        self.port.scroll_frame().map_or_else(|| self.scroll_min(), |f| f.edit_min())
    }
    pub(crate) fn heading_top(&self) -> Option<f64> {
        self.port.scroll_frame()?.heading()?.top_pt.map(f64::from)
    }
    fn item_limits(&self) -> Rect { self.item_start().item_bounds(self.edit_min()) }
    fn item_min(&self) -> (f64, f64) {
        let limits = self.item_limits();
        (limits.x0.into(), limits.y0.into())
    }
    fn shape_max_x(&self) -> f64 { self.item_start().item_x_limit() }

    pub(crate) fn selected_drawing(&self) -> Option<Drawing> {
        self.drawing_on(self.port.scroll_frame()?)
    }

    fn drawing_on(&self, frame: &nightink::demo_bridge::Frame) -> Option<Drawing> {
        let selection = self.selection.as_ref()?;
        // A far shape on a page switched back to a side remains selectable,
        // but fitting its grips to ordinary paper would teleport it to the edge.
        if selection.bounds.x1 > frame.paper.start.item_x_limit() as f32 { return None; }
        let (form, ink) = frame.selected_shape(&selection.ids)?;
        Drawing::from_ink(form, ink)
    }

    // Shape grips replace the generic resize handle, including during preview.
    fn shape_drag(&self, a: (f32,f32), b: (f32,f32), dip: f32) -> Option<(Drawing, Option<Xform>)> {
        let mut d = self.selected_drawing()?;
        let min = self.item_min();
        if let Some(resized) = d.drag(a,b,dip,min,self.shape_max_x()) { return Some((resized, None)); }
        let selection = self.selection.as_ref()?;
        if !selection.outline(dip).has(a.0,a.1) { return None; }
        let bounds = selection.bounds;
        if (b.0-a.0).hypot(b.1-a.1) >= 2.*dip {
            let dx = (b.0-a.0).clamp((min.0 as f32 - bounds.x0).min(0.),
                (self.shape_max_x() as f32 - bounds.x1).max(0.));
            let dy = (b.1-a.1).clamp((min.1 as f32 - bounds.y0).min(0.), (DEMO_COORD_PT-bounds.y1).max(0.));
            for p in [&mut d.form.start, &mut d.form.end] { p.0 += dx; p.1 += dy; }
            return Some((d, Some(Xform::shift(dx, dy))));
        }
        Some((d, Some(Xform::ID)))
    }

    fn dragging_shape(&self, dip: f32) -> Option<Drawing> {
        let trail = self.view.lasso_trail()?;
        let a = trail.samples.first()?;
        let b = trail.samples.last()?;
        self.shape_drag((a.x,a.y), (b.x,b.y), dip).map(|(drawing,_)| drawing)
    }

    /// Only the moving outline is painted while moving/resizing, never speculative ink.
    pub(crate) fn selection_box(&self, pt_per_dip: f32) -> Option<(Rect, bool)> {
        if self.room_pull { return None; }
        if let Some(trail) = self.view.lasso_trail() {
            let a = trail.samples.first()?;
            let b = trail.samples.last()?;
            let ends = [(a.x, a.y), (b.x, b.y)];
            if let Some(selected) = &self.selection {
                if let Some(d) = self.dragging_shape(pt_per_dip) {
                    return Some((Rect::new(d.form.start,d.form.end).grow(12.*pt_per_dip), true));
                }
                if self.selected_drawing().is_none() {
                    if let Some(by) = selected.drag_with_limits(&ends, pt_per_dip, self.item_limits()) {
                        return Some((by.rect(selected.bounds).grow(12.0 * pt_per_dip), true));
                    }
                }
            }
            return None; // A fresh loop or rectangle has no resize handle.
        }
        Some((self.selection.as_ref()?.outline(pt_per_dip), false))
    }
    /// Both normal and adopted navigation frames use the exact same visible IDs.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn paint_selection(&self, bitmap: &mut crate::demo_bitmap::Renderer,
        query: crate::demo_adapter::Visible, outline: Option<(Rect, bool)>, px: f64) {
        let Some((r, moving)) = outline else {
            if let Some(trail) = self.view.lasso_trail().filter(|_| !self.room_pull) {
                bitmap.lasso_line(query.viewport, &trail.samples, self.lasso.rectangle, px);
            }
            return;
        };
        let dip = (px / query.viewport.scale()) as f32;
        if let Some(d) = moving.then(|| self.dragging_shape(dip)).flatten() {
            bitmap.shape_selection(query.viewport, px, &d.handles(dip), None, &d.render(self.item_min(), self.shape_max_x()));
            return;
        }
        if !moving {
            if let (Some(s), Some(frame)) = (&self.selection, self.port.visible_frame(query)) {
                if let Some(d) = self.drawing_on(frame) {
                    bitmap.shape_selection(query.viewport, px, &d.handles(dip), Some((&s.ids, frame)), &[]);
                    return;
                }
                bitmap.settled_selection(query.viewport, r, px, &s.ids, frame);
                return;
            }
        }
        bitmap.selection_box(query.viewport, r, px);
    }

    /// Only a settled owner transition may replace the page scope; native clocks and fences live on.
    pub(crate) fn change_scope(&mut self, next: Scope, viewport: Viewport) -> bool {
        if Some(next) == self.scope { return true; }
        let same_opening = if let Some(old) = self.scope {
            next.session == old.session && next.library == old.library && Some(next.activation) == old.activation.checked_add(1)
        } else {
            self.recovery_opening.is_some_and(|(opening, activation)| next.session == opening && next.library == opening
                && Some(next.activation) == activation.checked_add(1))
        };
        if !same_opening || self.dispatching || self.contact.is_some() || self.pending().is_some() || self.accepted().next().is_some() {
            return false;
        }
        self.selection = None;
        self.laser.clear();
        self.scope = Some(next);
        self.recovery_opening = None;
        self.view = DemoView::new(viewport);
        self.invalidate();
        true
    }

    // Before deciding tap vs drag, prove the original Down but do not reserve
    // ink or erase anything. Recheck the same fence before starting a drag.
    pub(crate) fn editor_down(&self, p: Packet) -> bool {
        self.dispatching && !self.packet_used && self.idle_for_library() && self.provisional.is_none()
            && p.kind == Kind::Down && p.verified_start && p.point.is_some()
            && (p.device != Device::Mouse || p.captured_mouse)
            && self.fence.is_none_or(|t| strictly_after(p.queued_ms, t))
            && self.epochs.prepare_start(p).is_some()
    }
    pub(crate) fn start_editor_drag(&mut self, down: Packet) -> bool {
        if !self.editor_down(down) { return false; }
        self.observe_queue(down.queued_ms);
        self.start(down, Surface::Canvas, None);
        self.bound() == Some(down.device)
    }

    pub(crate) fn begin_cut(&mut self, packet: Packet) -> bool {
        if !self.idle_for_library() || self.provisional.is_some() || !packet.verified_start
            || self.fence.is_some_and(|floor| !strictly_after(packet.queued_ms, floor))
            || packet.kind != Kind::Down || packet.device == Device::Mouse && !packet.captured_mouse
        { return false; }
        let Some(admission) = self.epochs.prepare_start(packet) else { return false; };
        self.epochs.admit(admission);
        self.laser.clear();
        self.retire_unrouted(packet.queued_ms);
        true
    }

    pub(crate) fn continue_cut(&mut self, packet: Packet, counter: u64) -> bool {
        let chronological = self.fence.is_none_or(|floor| !older(packet.queued_ms, floor));
        self.retire_unrouted(packet.queued_ms);
        chronological && !self.discard_retrieved && !self.closing && packet.kind != Kind::Down
            && match packet.device {
                Device::Mouse => packet.captured_mouse,
                Device::Pen { .. } => self.epochs.permits_pen(packet, counter),
            } && self.epochs.record_tail(packet)
    }

    pub(crate) fn idle_for_library(&self) -> bool { self.idle_for_control(0) }

    // Only the painted acknowledgement for this loss may pass a loss/close barrier.
    // It still needs idle ink, an idle owner and the same paint proof as any other button.
    fn idle_for_control(&self, lost: usize) -> bool {
        lost == self.lost_strokes && (!self.closing || lost != 0) && !self.handoff
            && self.contact.is_none() && self.pending().is_none() && self.is_current()
            && self.accepted().next().is_none() && !self.port.owner_needs_settlement()
            && !self.discard_retrieved && !self.save_failed
    }

    fn admit_hit(&self, hit: PaintHit) -> bool {
        if hit.lost != 0 || hit.ok.is_some() {
            let Some((ok, serial)) = hit.ok else { return false };
            return serial != 0 && !self.ok_interrupted && !hit.export && hit.restore.is_none()
                && hit.lost == ok.id.count && self.loss_id() == Some(ok.id)
                && !self.port.failed() && !self.port.library_action_in_flight()
                && self.idle_for_control(hit.lost);
        }
        // The only non-editing request allowed across a pending page write is
        // to stop *after* that page. It still needs idle ink and a live paint.
        if matches!(hit.restore, Some(RestoreHit::Cancel(_))) && self.port.library_action_in_flight() {
            return !hit.export && hit.lost == 0 && self.lost_strokes == 0 && !self.closing && !self.handoff
                && !self.discard_retrieved && self.contact.is_none() && self.is_current() && !self.save_failed
                && self.pending().is_none() && self.accepted().next().is_none() && self.scope.is_some()
                && self.shown == Some(hit.tag.generation);
        }
        if !hit.export { return self.idle_for_control(hit.lost); }
        hit.lost == 0 && self.lost_strokes == 0 && !self.closing && !self.handoff
            && !self.discard_retrieved && self.contact.is_none() && self.is_current()
            && self.shown == Some(hit.tag.generation) && self.scope.is_some()
    }

    /// Called only following the final native paint/loss recheck. The staged Up is single use.
    pub(crate) fn finish_control(&mut self, exact: Option<PaintTag>) -> Option<PaintHit> {
        let (_, hit) = self.control_in_dispatch.take()?;
        (self.dispatching && self.admit_hit(hit) && exact == Some(hit.tag)).then_some(hit)
    }

    /// A touch tap is already matched to the same painted hit at Down and Up. It does not
    /// participate in native ink epochs, and still has to pass the final paint/loss recheck.
    pub(crate) fn stage_touch_control(&mut self, hit: PaintHit) {
        if self.dispatching && self.provisional.is_none() && self.admit_hit(hit)
            && self.shown == Some(hit.tag.generation)
        { self.control_in_dispatch = Some((None, hit)); }
    }

    pub(crate) fn cancel_touch_control(&mut self) {
        if self.control_in_dispatch.is_some_and(|(device, _)| device.is_none()) { self.control_in_dispatch = None; }
    }

    pub(crate) fn navigation_generation(&self) -> Option<u64> {
        if self.dispatching || !self.can_scroll_page() || !self.is_current() { return None; }
        self.wanted?.checked_add(1)
    }

    /// A navigation WM_PAINT is performed before retrieving more input. Only an exact full
    /// paint matched to both native front and desired generation may settle it here.
    pub(crate) fn settle_navigation_paint(&mut self, tag: PaintTag, probe: PaintProbe) -> bool {
        if self.scope.is_none() || self.closing || self.discard_retrieved || self.contact.is_some()
            || !probe.matches(tag, self.wanted)
            || !self.port.commit_presentation(tag) { return false; }
        // This sharp navigation copy is synchronous; no gesture can intervene.
        self.ruler_shown = self.ruler;
        self.show(tag.generation);
        true
    }

    pub fn invalidate(&mut self) {
        if self.port.failed() {
            // Retire authority, not completed unoffered payloads. Still cancel unfinished ink.
            self.lose_contact();
            self.ink_run = None;
        } else {
            self.cancel_following();
        }
        self.retire_frame();
    }
    /// Adoption and withdrawal of its preview change only the ink, not the input mapping.
    pub(crate) fn retire_frame(&mut self) {
        // A staged shape belongs only to this painted page, never its replacement.
        if self.shape_lift.take().is_some() { self.lift_in_dispatch = None; }
        self.navigation_limited = false;
        self.port.revoke_presentation();
        self.wanted = self.wanted.and_then(|n| n.checked_add(1));
        self.shown = None;
    }
    pub fn show(&mut self, generation: u64) {
        if self.wanted == Some(generation) { self.shown = Some(generation); }
    }
    pub fn resize_or_presentation_lost(&mut self) {
        self.laser.clear();
        // A resize signal can precede both the Paste reply and the new layout.
        if let Some(follow) = &mut self.paste_follow { follow.size = None; }
        self.lose_contact();
        self.invalidate();
    }
    pub fn set_viewport(&mut self, viewport: Viewport) -> bool {
        if !self.install_viewport(viewport) { return false; }
        self.paste_follow = None;
        true
    }

    pub(crate) fn apply_layout(&mut self, viewport: Viewport, width: u32, height: u32) -> bool {
        if viewport != self.viewport() && !self.install_viewport(viewport) { return false; }
        if let Some(follow) = &mut self.paste_follow { follow.size = Some((width, height)); }
        true
    }

    fn install_viewport(&mut self, viewport: Viewport) -> bool {
        if self.scope.is_none() || self.closing || !self.waiting.is_empty() || self.view.set_viewport(viewport).is_err() { return false; }
        self.invalidate();
        true
    }

    /// Wheel escape needs a settled page, but deliberately does not require paint authority.
    /// A controls-only scene, or no scene yet, must not trap a dense page at this scroll origin.
    pub(crate) fn can_scroll_page(&self) -> bool {
        self.scope.is_some() && !self.closing && self.contact.is_none() && self.pending().is_none()
            && self.accepted().next().is_none() && !self.port.owner_needs_settlement()
            && self.loss.is_none() && !self.discard_retrieved && !self.save_failed
    }

    // geometry_signal latches focus, touch, modal and presentation interruptions
    // in ok_interrupted even when draining them also released the last contact.
    // Like scrolling, leaving Study must not need a front after a frame failure.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn study_escape_ready(&self, focused: bool, touch_busy: bool) -> bool {
        focused && !touch_busy && self.dispatching && !self.ok_interrupted && self.can_scroll_page()
            && !self.handoff && !self.control_needs_recheck() && self.lost_strokes == 0
            && !self.port.library_action_in_flight()
    }

    pub(crate) fn has_writing(&self) -> bool {
        self.port.scroll_frame().is_none_or(|frame| frame.has_content())
    }

    pub(crate) fn scroll_min(&self) -> (f64, f64) {
        // A layout retry can temporarily have no frame. Hold the current pan,
        // never borrow another page's limits. Edits take effect on the next pan.
        self.port.scroll_frame().map_or_else(|| {
            let v = self.viewport();
            (v.scroll_x_pt().min(0.), v.scroll_y_pt().min(0.))
        }, |f| f.scroll_min)
    }

    pub(crate) fn scroll_page(&mut self, delta_pt: f64) -> bool {
        if self.dispatching || !self.can_scroll_page() || !delta_pt.is_finite() { return false; }
        let old = self.viewport();
        // An idle pump is not a request to snap back after removing the last overhang.
        let infinite = self.item_start().infinite();
        if delta_pt == 0. && (infinite || old.scroll_x_pt() < 0. || old.scroll_y_pt() < 0.) { return false; }
        // Fallback content scrolling (e.g. cut autoscroll) must not acquire
        // artificial overhang. Normal wheel/touch navigation uses Limits::with_heading.
        let bounds = self.item_start().item_bounds(self.scroll_min());
        let (left, top) = (f64::from(bounds.x0), f64::from(bounds.y0));
        let x = old.scroll_x_pt().max(left);
        let max_y = f64::from(DEMO_COORD_PT) - f64::from(crate::demo_bitmap::MAX_DIMENSION) / old.scale();
        let y = (old.scroll_y_pt() + delta_pt).clamp(top, max_y);
        (x != old.scroll_x_pt() || y != old.scroll_y_pt())
            && Viewport::with_offset(old.scale(), x, y).is_ok_and(|view| self.set_viewport(view))
    }

    // A sent capture change may precede the very retrieval that proves an
    // exit. Defer only that veto, only for this bound ink tail. All other
    // interruptions (notably focus and geometry loss) still win immediately.
    pub(crate) fn pump_before_tail(&mut self, mut event: Before, capture_lost: bool, matching_tail: bool) -> bool {
        let defer = capture_lost && !event.lost && matching_tail && self.view.draft().is_some();
        event.lost |= capture_lost && !defer;
        self.pump_before(event);
        defer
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

    /// A requested move may be newer than the raster, and the raster may be
    /// newer than the visible pixels. Only a matching paint receipt promotes it.
    pub(crate) fn stage_ruler(&mut self, tag: PaintTag) {
        self.ruler_staged = self.ruler.map(|r| (tag, r));
    }

    /// Run after preflight applied replies and callback geometry signals. A pure focus/capture
    /// loss leaves an otherwise matching receipt in the platform mailbox, not yet consumed.
    pub fn presentation_before(&mut self, probe: PaintProbe) -> ReceiptAction {
        let Some(tag) = probe.receipt else { return ReceiptAction::Keep };
        if !probe.matches(tag, self.wanted) { return ReceiptAction::Retire(tag); }
        if !self.dispatching || self.discard_retrieved || self.provisional.is_some() {
            return ReceiptAction::Keep;
        }
        if let Some((_, pose)) = self.ruler_staged.filter(|(raster, _)| *raster == tag) {
            self.ruler_shown = Some(pose);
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
        if !matches || self.discard_retrieved || !self.port.commit_presentation(stage.tag) {
            self.rollback_presentation(stage);
            if !matches && stage.previously_shown != Some(stage.tag.generation) {
                self.during_dispatch(false, true);
            }
            if matches { ReceiptAction::Keep } else { ReceiptAction::Retire(stage.tag) }
        } else {
            if self.pending().is_none() && self.accepted().next().is_none() && self.contact.is_none() { self.ink_run = None; }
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
        let prompt = self.edge_in_dispatch || self.lift_in_dispatch.is_some() || self.history_in_dispatch;
        self.end_dispatch(false, false);
        let reserved = self.pending.as_ref().is_some_and(|p| p.hold == Hold::Retryable && self.port.reservation_ready(p.ticket.token));
        let painted = !self.waiting.is_empty() && self.pending.is_none() && self.is_current();
        if prompt || event.maintenance || reserved || painted {
            self.port.try_drain();
            if !self.handoff { self.offer(); }
        }
    }

    /// Older isolated lifecycle tests also use the inner dispatch primitives directly.
    pub fn begin_dispatch(&mut self, close: bool, lost: bool) {
        let next = self.turn.checked_add(1);
        if let Some(turn) = next { self.turn = turn; }
        self.dispatching = true;
        self.ok_interrupted = false;
        self.packet_used = false;
        self.lift_in_dispatch = None;
        self.edge_in_dispatch = false;
        self.history_in_dispatch = false;
        self.control_in_dispatch = None;
        self.discard_retrieved = lost || next.is_none();
        self.signals(close, self.discard_retrieved);
    }
    // A verified exit completes a compound shape before capture is released.
    // Keep the ordinary veto for an inside lift or any simultaneous real loss.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn during_dispatch_with_capture(&mut self, close: bool, lost: bool, capture_lost: bool) {
        let clipped_shape = self.edge_in_dispatch && self.shape_lift.is_some();
        self.during_dispatch(close, lost || (capture_lost && !clipped_shape));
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
        self.edge_in_dispatch = false;
        self.history_in_dispatch = false;
        self.control_in_dispatch = None;
    }
    fn signals(&mut self, close: bool, lost: bool) {
        if close && self.pointing() { self.lose_contact(); }
        if close || lost { self.interrupt_ok(); }
        self.closing |= close;
        if lost || close { self.control_in_dispatch = None; }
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
        if self.pending().is_some() || self.accepted().next().is_some() || self.port.owner_needs_settlement() { return Close::RetainingEdits; }
        Close::Clean
    }

    pub(crate) fn cancel_without_ack(&mut self) {
        self.lose_contact();
        if !self.loss_needs_ack() { self.clear_cancellation(); }
    }

    // Older isolated lifecycle fixture teardown only, never an input route.
    #[cfg(test)]
    pub(crate) fn acknowledge_cancel(&mut self) {
        self.lose_contact();
        self.clear_cancellation();
    }
    pub(crate) fn interrupt_ok(&mut self) {
        self.ok_interrupted = true;
        if self.contact.is_some_and(|b| matches!(b.binding, Binding::Control(h) if h.ok.is_some())) {
            self.contact = None;
        }
        if self.control_in_dispatch.is_some_and(|(_, h)| h.ok.is_some()) {
            self.control_in_dispatch = None;
        }
    }
    fn clear_cancellation(&mut self) {
        if self.loss.is_some() { self.advance_loss(1); }
        if self.refused_ink.is_some() && matches!(self.missed, Some(Missed::FrameNotReady | Missed::EditorBusy)) {
            self.missed = None;
            if self.notice == Notice::Busy { self.notice = Notice::Idle; }
        }
        self.lost_strokes = 0;
        self.refused_ink = None;
        self.selection = None;
        self.lasso.selected = false;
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
        self.pen_retrieved_surface(message, outcome, candidate, Surface::Canvas);
    }

    /// Only a matching ink tail owns the canvas past its edges. Inspect
    /// raw client pixels before translation, zoom, scrolling or history thinning.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn map_canvas<'a>(&self, g: crate::demo_ui::Geometry, p: &mut Packet, history: &mut [Packet]) -> PenEdges<'a> {
        let mut edges = PenEdges::default();
        edges.ink_tail = p.kind != Kind::Down && self.bound() == Some(p.device) && (self.pointing() || self.view.draft().is_some());
        if let Some(q) = &mut p.point {
            if edges.ink_tail {
                let outside = |s: ViewSample| {
                    if !s.x.is_finite() || !s.y.is_finite() { return false; }
                    if !g.canvas.contains(s.x, s.y) { return true; }
                    let mut local = s;
                    g.to_canvas(&mut local);
                    !self.viewport().to_page(local.x, local.y).is_ok_and(|(x, y)|
                        x.abs() <= DEMO_COORD_PT && y.abs() <= DEMO_COORD_PT)
                };
                edges.outside = outside(*q);
                for (i, h) in history.iter().take(MAX_PEN_HISTORY).enumerate() {
                    if h.point.is_some_and(outside) {
                        edges.outside_history[i] = true;
                        edges.exit = Some(i);
                    }
                }
            }
            g.to_canvas(q);
            edges.crossed_controls = g.map_history(history) && !edges.ink_tail;
        }
        edges
    }

    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn pen_precision(&self, id: u32) -> Option<precise_pen::Basis> {
        let bound = self.contact?;
        if !matches!(bound.start.device, Device::Pen { id: current, .. } if current == id) { return None; }
        match bound.precision {
            precise_pen::Mode::Precise { basis, .. } => Some(basis),
            _ => None,
        }
    }

    #[cfg(all(windows, feature = "nightink_demo"))]
    pub(crate) fn wants_pen_precision(&self, p: Packet) -> bool {
        self.contact.is_none() && p.kind == Kind::Down && p.verified_start && p.buttons == PenButtons::default()
            && !self.laser.selected && !self.eraser.selected && !self.lasso.selected
            && self.selection.is_none() && self.shape.is_none()
    }

    fn valid_precise_point(&self, point: ViewSample) -> bool {
        self.viewport().to_page(point.x, point.y).is_ok_and(|(x, y)|
            x.abs() <= DEMO_COORD_PT && y.abs() <= DEMO_COORD_PT)
    }

    pub(crate) fn wants_pen_history(&self, p: Packet) -> bool {
        matches!(p.device, Device::Pen { .. }) && p.kind == Kind::Move && p.point.is_some()
            && p.buttons == PenButtons::default()
            && self.contact.is_some_and(|b| b.last.device == p.device && b.last.buttons == p.buttons)
            && (self.pointing() || self.view.draft().is_some_and(|d| d.error.is_none() && d.stroke.samples.len() < MAX_DRAFT_SAMPLES / 2))
    }

    /// Only the authoritative packet advances the epoch, contact and tool. The
    /// entire optional sequence must fit strictly between the last point and it.
    fn checked_history(&self, bound: Bound, current: Packet, history: &[Packet], edges: &PenEdges<'_>,
        offsets: Option<&precise_pen::HistoryOffsets>) -> Option<CheckedHistory> {
        if !(2..=MAX_PEN_HISTORY).contains(&history.len()) || history[0] != current
            || !self.wants_pen_history(current) { return None; }
        let mut previous = bound.last;
        let mut anchor = previous.point?;
        if let (Some(_), precise_pen::Mode::Precise { last_offset, .. }) = (offsets, bound.precision) {
            anchor = last_offset.apply(anchor);
        }
        let refine = |i, raw| offsets.map_or(raw, |o| o.refine(i, raw));
        let mut earlier = CheckedHistory { samples: Vec::new(), retained: 0 };
        earlier.samples.try_reserve_exact(history.len() - 1).ok()?;
        let endpoint = edges.exit.map_or(0, |j| j + 1);
        for (i, &p) in history.iter().enumerate().rev() {
            let raw = p.point?;
            // Missing counts are not zero ticks. Don't bridge a change of clock
            // evidence or guess order from a frame ID or the common queue time.
            let ordered = match (previous.counter, p.counter) {
                (0, 0) => strictly_after(p.input_ms, previous.input_ms),
                (0, _) | (_, 0) => false,
                (a, b) => b > a && !older(p.input_ms, previous.input_ms),
            };
            if !ordered || p.input_ms.wrapping_sub(bound.start.input_ms) >= HALF
                || !self.epochs.permits_pen(p, bound.occurrence_counter)
                || p.device != current.device || p.kind != Kind::Move || p.buttons != current.buttons
                || p.queued_ms != current.queued_ms || !(0.0..=1.0).contains(&raw.pressure)
            { return None; }
            // A discarded off-canvas position is evidence of exit, never a page sample.
            if edges.outside_history[i] {
                if !raw.x.is_finite() || !raw.y.is_finite() { return None; }
                previous = p;
                continue;
            }
            let q = refine(i, raw);
            let (x, y) = self.viewport().to_page(q.x, q.y).ok()?;
            if x.abs() > DEMO_COORD_PT || y.abs() > DEMO_COORD_PT { return None; }
            // Validate even the discarded suffix. Never thin the last inside point.
            if i > endpoint && !redundant(anchor, q, refine(i - 1, history[i - 1].point?)) {
                let (x, y) = if let Binding::Canvas { edge: Some(edge), .. } = bound.binding {
                    let projected = self.ruler.as_ref()?.project(q, edge);
                    self.viewport().to_page(projected.x, projected.y).ok()?
                } else { (x, y) };
                earlier.samples.push(Sample { x, y, p: q.pressure });
                earlier.retained |= 1 << i;
                anchor = q;
            }
            previous = p;
        }
        Some(earlier)
    }

    pub(crate) fn pen_retrieved_surface(&mut self, message: PenMessage, outcome: PenRead, candidate: PenDownVeto, surface: Surface) {
        self.pen_batch(message, outcome, candidate, surface, &[]);
    }

    // A Down crossing a viewport change cannot identify the page point it meant.
    // Panel positions did not move. Leave the settled receipt and other bindings alone.
    pub(crate) fn veto_copy_start(&mut self, queued_ms: u32, surface: Surface) -> bool {
        if !matches!(surface, Surface::Canvas) { return false; }
        if self.dispatching && !self.packet_used { self.veto_start(queued_ms, Missed::FrameNotReady); }
        true
    }

    fn veto_start(&mut self, queued_ms: u32, reason: Missed) {
        self.packet_used = true;
        self.observe_queue(queued_ms);
        self.missed = Some(reason);
        // No contact loss or receipt rollback from a veto alone. Keep any unrelated
        // drawing/lift/loss status; the missed-entry warning is separate.
        if self.contact.is_none() && self.pending().is_none() && !self.discard_retrieved {
            self.notice = Notice::NotReady;
        }
    }

    pub(crate) fn pen_batch(&mut self, message: PenMessage, outcome: PenRead, candidate: PenDownVeto, surface: Surface, history: &[Packet]) {
        self.pen_batch_on(message, outcome, candidate, surface, history.len().max(1) as u32, history, PenEdges::default());
    }

    pub(crate) fn pen_batch_on(&mut self, message: PenMessage, outcome: PenRead, candidate: PenDownVeto,
        surface: Surface, count: u32, history: &[Packet], edges: PenEdges<'_>) {
        if !self.dispatching || self.packet_used { return; }
        let bound = self.contact.filter(|b| matches!(b.start.device, Device::Pen { id, .. } if id == message.id));
        let outcome = match outcome {
            PenRead::Decoded(p) if p.kind != message.kind || p.queued_ms != message.queued_ms
                || !matches!(p.device, Device::Pen { id, .. } if id == message.id) => PenRead::Failed(PenFailure::Identity),
            other => other,
        };
        if candidate.blocks(message) && !matches!(outcome, PenRead::KnownNonPen) {
            self.veto_start(message.queued_ms, match outcome {
                PenRead::Failed(why) => Missed::PenUnreadable(why),
                _ => Missed::CaptureUnverified,
            });
            return;
        }
        match outcome {
            PenRead::Decoded(p) => {
                // Proven unbound hover is not an edit or native evidence for a held contact.
                if bound.is_some() || p.kind != Kind::Move || p.point.is_some() {
                    // A missing batch is not evidence that the tip stayed still. Keep
                    // all ordinary routing, ink and cancellation semantics unchanged.
                    let skipped = count > 1 && (p.kind != Kind::Move || history.len() != count as usize);
                    self.consume_packet(p, surface, history, edges, skipped);
                }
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

    pub fn packet(&mut self, p: Packet) { self.packet_on(p, Surface::Canvas); }

    pub(crate) fn packet_on(&mut self, p: Packet, surface: Surface) {
        self.packet_at(p, surface, PenEdges::default());
    }

    pub(crate) fn packet_at(&mut self, p: Packet, surface: Surface, edges: PenEdges<'_>) {
        if !self.dispatching || self.packet_used { return; }
        self.consume_packet(p, surface, &[], edges, false);
    }

    // Both entry points have checked the one-packet-per-dispatch guard.
    fn consume_packet(&mut self, p: Packet, surface: Surface, history: &[Packet], edges: PenEdges<'_>, skipped: bool) {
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
            self.start(p, surface, edges.precise_start);
            if skipped { self.view.keep_freehand(); }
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
            // Capture can disappear on the exit itself. The rejected tail never
            // supplies geometry or native time, only a stop for the existing ink.
            if edges.outside && !older(p.queued_ms, bound.last.queued_ms) {
                self.finish_prefix(bound);
                return;
            }
            self.lose_with(if mouse { Loss::Contact } else { Loss::PenEvidence });
            return;
        }
        // Geometry is never source, capture, or clock evidence. Refine only after
        // the ordinary packet has passed those gates and the raw edges are known.
        let mut ink_point = p.point;
        let mut precision = bound.precision;
        let is_precise = matches!(precision, precise_pen::Mode::Precise { .. });
        let mut replay_pixels = false;
        if is_precise {
            ink_point = p.point.zip(edges.precise_tail).map(|(q, d)| d.apply(q));
            let lasso = p.buttons.barrel && crate::tool::Contact::down(bound.start.buttons, 0.).0
                .update(p.buttons, f64::from(age)) == crate::tool::Step::TurnIntoLasso;
            replay_pixels = lasso || (!edges.outside && p.point.is_some() && !ink_point.is_some_and(|q| self.valid_precise_point(q)));
        }
        let offsets = edges.precise_history.filter(|o|
            is_precise && !replay_pixels && edges.precise_tail.is_some() && o.complete(history.len()));
        let earlier = if !skipped && history.len() >= 2 && matches!(surface, Surface::Canvas) {
            offsets.and_then(|o| self.checked_history(bound, p, history, &edges, Some(o))).or_else(|| {
                // If corrections are missing or unusable, verify the very same
                // raw batch. Bad optional evidence still cannot affect the live packet.
                let raw = self.checked_history(bound, p, history, &edges, None);
                replay_pixels |= is_precise && raw.is_some();
                raw
            })
        } else { None };
        // Invalid optional history cannot cancel authoritative ink. The shell checked
        // all raw points against the actual control edges, not the thinned path.
        if earlier.is_some() && edges.crossed_controls {
            self.during_dispatch(false, true);
            return;
        }
        if replay_pixels {
            // Replay every accepted sample before using pixels for the rest of
            // this contact. A real lasso conversion still drops optional samples.
            if self.view.restore_pixel_draft(&self.pen_pixels).is_err() {
                self.lose_with(Loss::PenEvidence);
                return;
            }
            self.draft_reset = self.turn;
            precision = precise_pen::Mode::Pixel;
            ink_point = p.point;
        }
        self.observe_queue(p.queued_ms);
        if let Binding::Control(control) = bound.binding {
            if !matches!(surface, Surface::Controls(Some(hit)) if hit == control)
                || p.buttons.barrel || p.buttons.eraser || (self.closing && control.lost == 0)
            {
                self.lose_contact();
                return;
            }
            self.epochs.record_tail(p);
            if p.kind == Kind::Up {
                self.contact = None;
                self.control_in_dispatch = Some((Some(p.device), control));
                self.notice = Notice::Idle;
            } else {
                let occurrence_counter = if p.counter == 0 { bound.occurrence_counter } else { p.counter };
                self.contact = Some(Bound { last: p, last_turn: self.turn, occurrence_counter, ..bound });
            }
            return;
        }
        if let Binding::Laser = bound.binding {
            let exit = earlier.as_ref().and(edges.exit);
            let view = self.viewport();
            // A late button never converts an optical mark to an edit. On the
            // next Down, barrel and tail use the normal lasso and eraser paths.
            if p.buttons != PenButtons::default() {
                self.laser.clear();
                self.contact = None;
                self.epochs.record_tail(p);
                return;
            }
            if let Some(history) = &earlier {
                for q in &history.samples { self.laser.push(view, (q.x, q.y), self.pixels_per_dip); }
            }
            let point = if let Some(i) = exit { history.get(i + 1).and_then(|q| q.point) }
                else if edges.outside { None } else { p.point };
            if let Some(q) = point { self.laser.trace(view, q, self.pixels_per_dip); }
            self.epochs.record_tail(p);
            if p.kind == Kind::Up || edges.outside || exit.is_some() {
                self.contact = None;
                self.laser.end();
            } else {
                let occurrence_counter = if p.counter == 0 { bound.occurrence_counter } else { p.counter };
                self.contact = Some(Bound { last: p, last_turn: self.turn, occurrence_counter, ..bound });
            }
            return;
        }
        if let Binding::Ruler(mut drag) = bound.binding {
            // All ordinary capture, clock and source checks precede this branch.
            // A ruler gesture never reserves an ink token or enters DemoView.
            if let (Some(r), Some(start), Some(last)) = (&mut self.ruler, bound.start.point, bound.last.point) {
                r.contact(&mut drag, start, last, p.point, p.kind == Kind::Up);
            }
            self.epochs.record_tail(p);
            let occurrence_counter = if p.counter == 0 { bound.occurrence_counter } else { p.counter };
            self.contact = (p.kind != Kind::Up).then_some(Bound {
                binding: Binding::Ruler(drag), last: p, last_turn: self.turn, occurrence_counter, ..bound
            });
            return;
        }
        if let Binding::Eraser = bound.binding {
            if let Some(point) = p.point {
                if !self.trace_eraser(point) { self.lose_contact(); return; }
            }
            self.epochs.record_tail(p);
            if p.kind == Kind::Up {
                self.contact = None;
                self.lift_in_dispatch = Some(p.device); // A later loss in this dispatch still cancels it.
            } else {
                let occurrence_counter = if p.counter == 0 { bound.occurrence_counter } else { p.counter };
                self.contact = Some(Bound { last: p, last_turn: self.turn, occurrence_counter, ..bound });
            }
            return;
        }
        let Binding::Canvas { token, waiting, mut edge } = bound.binding else { return };
        // A late barrel press can leave ink active. Only an actual conversion
        // to a lasso may release the ruler lock.
        if p.buttons.barrel || p.buttons.eraser { self.room_pull = false; }
        // The first verified exit completes ink, even if capture or the final packet
        // never arrives. Subsequent tails are orphans, not a new stroke or a click.
        let exit = earlier.as_ref().and(edges.exit);
        let clipped = edges.outside || exit.is_some();
        if waiting && !clipped && p.buttons != PenButtons::default() { self.lose_contact(); return; }
        if clipped && p.point.is_some_and(|q| !(0.0..=1.0).contains(&q.pressure)) {
            self.finish_prefix(bound);
            return;
        }
        if clipped || mouse || skipped || (!history.is_empty() && earlier.is_none()) { self.view.keep_freehand(); }
        let raw_point = if let Some(i) = exit { history.get(i + 1).and_then(|q| q.point) }
            else if edges.outside { None } else { p.point };
        let point = if let Some(i) = exit {
            raw_point.map(|q| offsets.filter(|_| !replay_pixels).map_or(q, |o| o.refine(i + 1, q)))
        } else if edges.outside { None } else { ink_point };
        if let Some(point) = point {
            if !same_sample(p, bound.last) {
                let point = match edge {
                    // While an edge is locked the tool is still Draw. Use its
                    // own timing rule for the first lasso point, not a second timeout.
                    Some(_) if p.buttons.barrel && crate::tool::Contact::down(bound.start.buttons, 0.).0
                        .update(p.buttons, f64::from(age)) == crate::tool::Step::TurnIntoLasso => point,
                    Some(edge) => self.ruler.as_ref().unwrap().project(point, edge),
                    None => point,
                };
                // At the existing limit DemoView can reclaim optional history slots.
                // The next preview then needs a new prefix, even at the same length.
                if self.view.draft().is_some_and(|d| d.stroke.samples.len() == MAX_DRAFT_SAMPLES) {
                    self.draft_reset = self.turn;
                }
                let samples = earlier.as_ref().map_or(&[][..], |h| h.samples.as_slice());
                let progress = if let (precise_pen::Mode::Precise { basis, .. }, Some(last_offset), Some(raw)) =
                    (precision, edges.precise_tail, raw_point)
                {
                    precision = precise_pen::Mode::Precise { basis, last_offset };
                    let retained = earlier.as_ref().map_or(0, |h| h.retained);
                    let earlier_pixels = history.iter().take(MAX_PEN_HISTORY).enumerate().rev()
                        .filter(|(i, _)| retained & (1u64 << *i) != 0)
                        .filter_map(|(_, p)| p.point.map(|q| (q.x, q.y)));
                    self.view.update_with_pixel_history(point, p.buttons, f64::from(age), samples,
                        Some((&mut self.pen_pixels, raw)), earlier_pixels)
                } else {
                    self.view.update_with_history(point, p.buttons, f64::from(age), samples)
                };
                match progress {
                    Ok(progress) => {
                        if progress == Progress::Lasso { edge = None; }
                        self.progress(progress);
                    }
                    Err(_) => { self.lose_contact(); self.notice = Notice::Invalid; return; }
                }
            }
        }
        if !clipped && p.kind != Kind::Up {
            self.epochs.record_tail(p);
            let occurrence_counter = if p.counter == 0 { bound.occurrence_counter } else { p.counter };
            self.contact = Some(Bound { binding: Binding::Canvas { token, waiting, edge },
                last: p, last_turn: self.turn, occurrence_counter, precision, ..bound });
            return;
        }
        self.finish_canvas(p, age, token, waiting, clipped);
    }

    // Range loss over the page need not have an outside coordinate or an Up.
    // Never use a leave from another pen (or an older contact) to finish ink.
    pub(crate) fn laser_departed(&mut self, id: u32, queued_ms: u32) {
        if !self.dispatching || self.packet_used || !self.pointing() { return; }
        let Some(last) = self.contact.map(|b| b.last) else { return };
        if matches!(last.device, Device::Pen { id: current, .. } if current == id)
            && !older(queued_ms, last.queued_ms) {
            self.packet_used = true;
            self.observe_queue(queued_ms);
            self.lose_contact();
        }
    }

    // An out-of-window leave, or a terminal whose native details are unavailable,
    // can still establish an exit. Never append its coordinates or advance the
    // native clock from an envelope alone. Only finish an already admitted draft.
    #[cfg(any(test, all(windows, feature = "nightink_demo")))]
    pub(crate) fn pen_exit(&mut self, id: u32, queued_ms: u32, device: Option<Device>,
        g: crate::demo_ui::Geometry, (x, y): (f64, f64)) -> bool {
        if !self.dispatching || self.packet_used || self.discard_retrieved
            || !x.is_finite() || !y.is_finite() || g.canvas.contains(x, y)
            || device.is_some_and(|d| self.bound() != Some(d)) { return false; }
        let Some(bound) = self.contact else { return false };
        let p = bound.last;
        if !matches!(p.device, Device::Pen { id: current, .. } if current == id)
            || older(queued_ms, p.queued_ms) || !self.pointing() && self.view.draft().is_none() { return false; }
        self.packet_used = true;
        self.observe_queue(queued_ms);
        self.finish_prefix(bound);
        true
    }

    fn finish_prefix(&mut self, bound: Bound) {
        if matches!(bound.binding, Binding::Laser) {
            self.contact = None;
            self.laser.end();
            return;
        }
        let Binding::Canvas { token, waiting, .. } = bound.binding else { return };
        self.view.keep_freehand();
        let age = bound.last.input_ms.wrapping_sub(bound.start.input_ms);
        self.finish_canvas(bound.last, age, token, waiting, true);
    }

    fn finish_canvas(&mut self, p: Packet, age: u32, token: Option<Token>, waiting: bool, clipped: bool) {
        // Straightening must not remove evidence of an out-of-range draft.
        if self.view.draft().is_some_and(|d| !valid_stroke(d.stroke)) { self.view.keep_freehand(); }
        let buttons = if clipped { PenButtons::default() } else { p.buttons };
        match self.view.finish(buttons, f64::from(age)) {
            Ok(Lift::Lasso(path)) => {
                self.epochs.record_tail(p);
                self.contact = None;
                if let Some(token) = token { self.port.retire_contact(token); }
                self.lift_in_dispatch = Some(p.device);
                self.lasso_lift = Some(path);
                self.notice = Notice::Idle;
            }
            Ok(Lift::Finished(_)) if self.shape.is_some_and(Shape::compound) => {
                // Like a lasso, a compound drag never reserves a single-stroke ID.
                // Defer the whole edit until dispatch loss has had a chance to veto it.
                self.epochs.record_tail(p);
                self.contact = None;
                if self.notice != Notice::OutsidePage { self.notice = Notice::Idle; }
                if !self.shape_preview.is_empty() {
                    self.shape_lift = self.shape_form.take().map(|form| (form, std::mem::take(&mut self.shape_preview)));
                    self.edge_in_dispatch = clipped;
                    self.lift_in_dispatch = Some(p.device);
                }
            }
            Ok(Lift::Finished(stroke)) => {
                let Some(token) = token else { self.lose_contact(); return };
                self.epochs.record_tail(p);
                self.contact = None;
                let stroke = if self.shape.is_some() {
                    // The raw path is only for contact validation and late barrel
                    // conversion. A tap or a drag back to the start places nothing.
                    let Some(outline) = self.shape_preview.pop() else {
                        if !waiting { self.port.retire_contact(token); }
                        if self.notice != Notice::OutsidePage { self.notice = Notice::Idle; }
                        return;
                    };
                    if let Some(form) = self.shape_form.take() {
                        self.forms.retain(|(t,_)| self.pending.iter().chain(&self.waiting).any(|p| p.ticket.token == *t));
                        self.forms.push((token,form));
                    }
                    outline
                } else { stroke };
                if clipped { self.edge_in_dispatch = true; }
                else { self.lift_in_dispatch = Some(p.device); }
                let valid = valid_stroke(&stroke);
                self.edit_cut = self.edit_cut.wrapping_add(1);
                let lift = Pending {
                    ticket: Ticket { token, attempt: 0 }, edit: Edit::Ink(stroke),
                    hold: if valid { Hold::Retryable } else { Hold::Rejected },
                };
                if waiting {
                    self.waiting.push(lift);
                } else {
                    self.ink_run = match p.device {
                        Device::Pen { native_device, .. } if valid && native_device != 0 =>
                            self.port.ink_basis().map(|basis| (native_device, basis)),
                        _ => None,
                    };
                    self.pending = Some(lift);
                    if !valid { self.port.retire_contact(token); }
                }
                self.notice = if valid { Notice::LiftHeld } else { Notice::Invalid };
            }
            Ok(Lift::Unsupported(_)) => { self.epochs.record_tail(p); self.contact = None; if let Some(token) = token { self.port.retire_contact(token); } self.notice = Notice::Unsupported; }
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
    fn same_ink_run(&self) -> bool {
        self.ink_run.is_some_and(|(_, basis)| self.scope == Some(basis.scope)
            && self.viewport() == basis.view.viewport && self.port.ink_basis() == Some(basis))
    }
    fn start(&mut self, p: Packet, surface: Surface, precise: Option<precise_pen::Start>) {
        let Some(point) = p.point.filter(|_| p.verified_start) else {
            self.miss(Missed::CaptureUnverified, Notice::NotReady); return;
        };
        let Some(admission) = self.epochs.prepare_start(p) else {
            self.miss(Missed::ClockUnverified, Notice::NotReady); return;
        };
        // Preserve the retrieved mouse queue/native stamp policy. For pens, only a successful
        // begin installs the mark; a decoded-but-gated Down proves no admitted occurrence.
        let pen_admission = if p.device == Device::Mouse { self.epochs.admit(admission); None } else { Some(admission) };
        if self.closing && !matches!(surface, Surface::Controls(Some(hit)) if hit.lost != 0) {
            self.miss(Missed::Closing, Notice::Closing); return;
        }
        // An ink-only repaint may still be provisional. Capture samples, not edit permission.
        let idle = self.idle_for_capture(surface);
        let waiting = (!idle || self.provisional.is_some()) && matches!(surface, Surface::Canvas)
            && matches!(p.device, Device::Pen { native_device, .. } if self.ink_run.is_some_and(|(pen, _)| pen == native_device))
            && p.buttons == PenButtons::default() && !self.laser.selected && !self.eraser.selected && !self.lasso.selected && self.selection.is_none()
            && self.waiting.len() < MAX_WAITING && !self.save_failed && self.loss.is_none()
            && self.pending.as_ref().is_none_or(|p| matches!(p.edit, Edit::Ink(_)) && matches!(p.hold, Hold::Retryable | Hold::InFlight))
            && self.same_ink_run();
        if !waiting && !self.is_current() { self.miss(Missed::FrameNotReady, Notice::NotReady); return; }
        if !waiting && !idle {
            if matches!(surface, Surface::Canvas) && self.scope.is_some() { self.miss(Missed::EditorBusy, Notice::Busy); }
            return;
        }
        if p.device == Device::Mouse && !p.captured_mouse {
            self.miss(Missed::CaptureUnverified, Notice::NotReady); return;
        }
        if let Surface::Controls(hit) = surface {
            let Some(control) = hit.filter(|hit| Some(hit.tag.generation) == self.shown) else { return };
            if self.provisional.is_some() || p.buttons.barrel || p.buttons.eraser { return; }
            if let Some(admission) = pen_admission { self.epochs.admit(admission); }
            self.contact = Some(Bound { binding: Binding::Control(control), start: p, last: p, last_turn: self.turn, occurrence_counter: p.counter, precision: precise_pen::Mode::Pixel });
            self.missed = None;
            return;
        }
        // Bind before ruler, ink, selection moves and editor reservation. The
        // input epoch rules above apply equally to a mouse and a pen.
        if self.laser.selected && p.buttons == PenButtons::default() {
            // Barrel lasso, Select all and Paste may leave grips over the page.
            // They never change the meaning of the next plain laser contact.
            self.selection = None;
            if let Some(admission) = pen_admission { self.epochs.admit(admission); }
            self.laser.begin(self.viewport(), point, self.pixels_per_dip);
            self.contact = Some(Bound { binding: Binding::Laser, start: p, last: p,
                last_turn: self.turn, occurrence_counter: p.counter, precision: precise_pen::Mode::Pixel });
            return;
        }
        self.laser.clear();
        // A new canvas contact interrupts the unpainted tail of a gesture.
        // Rebase once: Down, all history and the live preview use the same pose.
        if self.ruler.is_some() && self.ruler_shown.is_some() { self.ruler = self.ruler_shown; }
        let mut edge = None;
        if let Some(ruler) = self.ruler.as_ref().filter(|_| p.buttons == PenButtons::default()) {
            if !self.eraser.selected && !self.lasso.selected && self.selection.is_none() && self.shape.is_none() {
                edge = ruler.edge(point);
            }
            if let Some(drag) = ruler.drag_at((point.x, point.y)).filter(|_| edge.is_none()) {
                if let Some(admission) = pen_admission { self.epochs.admit(admission); }
                self.contact = Some(Bound { binding: Binding::Ruler(drag), start: p, last: p,
                    last_turn: self.turn, occurrence_counter: p.counter, precision: precise_pen::Mode::Pixel });
                self.missed = None;
                return;
            }
        }
        // A destructive tool is fixed at Down. Do not reserve an ink ID or send its preview as ink.
        if self.erases_at_down(p.buttons) {
            if !self.idle_for_library() { self.miss(Missed::EditorBusy, Notice::Busy); return; }
            self.eraser_trail = Some(EraserTrail::default());
            if !self.trace_eraser(point) { self.eraser_trail = None; self.notice = Notice::Invalid; return; }
            if let Some(admission) = pen_admission { self.epochs.admit(admission); }
            self.contact = Some(Bound { binding: Binding::Eraser, start: p, last: p, last_turn: self.turn, occurrence_counter: p.counter, precision: precise_pen::Mode::Pixel });
            self.missed = None;
            self.notice = Notice::Drawing;
            return;
        }
        let Some(token) = self.next_token() else { self.miss(Missed::EditorBusy, Notice::Busy); return };
        let select = self.lasso.selected || self.selection.is_some();
        // Lock only at Down. Preserve raw packets for native evidence, clipping
        // and thinning; project only the geometry consumed by the live stroke.
        let point = match edge {
            Some(edge) => self.ruler.as_ref().unwrap().project(point, edge),
            None => point,
        };
        // The ordinary Down has already resolved controls, existing items and
        // the ruler. Keep other tools on the old pixel route; choose a geometry
        // source once, only for this (not yet admitted) freehand contact.
        let mut mode = precise_pen::Mode::Pixel;
        self.pen_pixels.clear();
        let point = if !select && edge.is_none() && self.shape.is_none() && p.buttons == PenButtons::default() {
            if let Some((q, d)) = precise.map(|d| (d.offset.apply(point), d))
                .filter(|(q, _)| self.valid_precise_point(*q))
                .filter(|_| self.pen_pixels.try_reserve_exact(MAX_DRAFT_SAMPLES).is_ok())
            {
                self.pen_pixels.push((point.x, point.y));
                mode = precise_pen::Mode::Precise { basis: d.basis, last_offset: d.offset };
                q
            } else { point }
        } else { point };
        match self.view.begin_with_lasso(point, p.buttons, 0.0, select) {
            Ok(progress) => {
                // Lasso and compound shapes use the painted-page edit path.
                let token = (progress != Progress::Lasso && !self.shape.is_some_and(Shape::compound)).then_some(token);
                let admitted = match token {
                    None => !waiting && self.idle_for_library(),
                    Some(t) => waiting || self.wanted.is_some_and(|generation| self.port.try_begin_contact(t, generation)),
                };
                if !admitted {
                    let _ = self.view.cancel();
                    self.miss(Missed::EditorBusy, Notice::Busy);
                    return;
                }
                if let Some(admission) = pen_admission { self.epochs.admit(admission); }
                self.room_pull = self.lasso.in_room() && self.selection.is_none() && !p.buttons.barrel;
                if edge.is_some() { self.view.keep_freehand(); }
                self.contact = Some(Bound { binding: Binding::Canvas { token, waiting, edge }, start: p, last: p, last_turn: self.turn, occurrence_counter: p.counter, precision: mode });
                self.missed = None;
                self.progress(progress);
            }
            Err(_) => self.notice = Notice::Invalid,
        }
    }
    fn trace_eraser(&mut self, point: ViewSample) -> bool {
        let Ok((x, y)) = self.viewport().to_page(point.x, point.y) else { return false };
        let Some(EraserTrail { path: trail, .. }) = &mut self.eraser_trail else { return false };
        if trail.last() == Some(&(x, y)) { return true; }
        if trail.len() >= MAX_DRAFT_SAMPLES || x.abs() > DEMO_COORD_PT || y.abs() > DEMO_COORD_PT { return false; }
        trail.push((x, y));
        true
    }
    fn miss(&mut self, missed: Missed, notice: Notice) {
        // An unavailable pointer gesture is not a missed writing attempt.
        if self.laser.selected && self.selection.is_none() && self.view.draft().is_none() { return; }
        self.missed = Some(missed);
        self.notice = notice;
    }
    fn next_token(&mut self) -> Option<Token> {
        let scope = self.scope?;
        self.seq = self.seq.checked_add(1)?;
        Some(Token { scope, serial: self.seq })
    }
    fn progress(&mut self, p: Progress) {
        if let Some(shape) = self.shape {
            self.view.keep_freehand(); // Never apply hold-to-straighten to shape input.
            let view = self.viewport();
            let limits = self.item_limits();
            let min = (limits.x0.into(), limits.y0.into());
            let draft = self.view.draft();
            // Test the raw endpoints before fitting. A drag back onto the
            // page is valid; a line wholly in the overhang must not jump.
            if draft.as_ref().and_then(|d| d.stroke.samples.first().zip(d.stroke.samples.last()))
                .is_some_and(|(a,b)| !limits.intersects(&Rect::new((a.x,a.y),(b.x,b.y))))
            {
                self.shape_form = None;
                self.shape_preview.clear();
                self.placement_notice(true);
                return;
            }
            let drawing = draft.and_then(|d|
                shape.prepare(d.stroke, view.scale() / self.pixels_per_dip, min, limits.x1.into()));
            self.shape_form = drawing.map(|d| d.form);
            self.shape_preview = drawing.map(|d| d.render(min, limits.x1.into())).unwrap_or_default();
        }
        self.notice = match p { Progress::Draft | Progress::Lasso => Notice::Drawing, Progress::Unsupported(_) => Notice::Unsupported };
    }
    fn cancel_following(&mut self) {
        self.ink_run = None;
        if matches!(self.contact.map(|b| b.binding), Some(Binding::Canvas { waiting: true, .. })) { self.lose_contact(); }
        if !self.waiting.is_empty() {
            self.charge_loss(self.waiting.len());
            self.waiting.clear();
            self.loss.get_or_insert(Loss::Contact);
            self.notice = Notice::Cancelled;
        }
    }
    fn lose_contact(&mut self) { self.lose_with(Loss::Contact); }
    fn lose_with(&mut self, reason: Loss) {
        self.room_pull = false;
        let preview = self.contact.take();
        if preview.is_some_and(|b| matches!(b.binding, Binding::Laser)) {
            self.laser.clear();
            return;
        }
        if self.eraser_trail.take().is_some() || self.lasso_lift.take().is_some() || self.shape_lift.take().is_some() {
            self.lift_in_dispatch = None;
            self.notice = Notice::Idle;
            return;
        }
        let lost_preview = if let Some(Binding::Canvas { token, waiting, .. }) = preview.map(|contact| contact.binding) {
            let _ = self.view.cancel();
            self.shape_preview.clear();
            let Some(token) = token else { self.notice = Notice::Idle; return };
            self.incomplete_cancelled = true;
            if !waiting { self.port.retire_contact(token); }
            true
        } else { false };
        // A lift is not eligible until its retrieved event is disposed. Loss inside that event
        // still vetoes it, but never touches an older completed or in-flight stroke.
        let lost_lift = self.dispatching && self.lift_in_dispatch.take().is_some();
        let lost_history = self.dispatching && std::mem::take(&mut self.history_in_dispatch);
        if lost_lift && self.port.failed() {
            // Still charge this vetoed Up once, but retain it as rejected evidence.
            self.quarantine_lift();
        } else if lost_history || (lost_lift && self.waiting.pop().is_none()) {
            if let Some(pending) = self.pending.take() {
                if lost_lift { self.ink_run = None; self.port.retire_contact(pending.ticket.token); }
                if lost_history { self.port.cancel_history(pending.ticket.token); }
            }
        }
        if lost_preview || lost_lift {
            self.charge_loss(1);
            // Keep a specific explanation until explicit acknowledgement, across later dispatches.
            if self.loss != Some(Loss::PenEvidence) { self.loss = Some(reason); }
            self.notice = Notice::Cancelled;
        }
    }

    pub fn history(&mut self, action: History) -> bool { self.stage_edit(Edit::History(action)) }

    pub fn paste(&mut self, picture: nightink::image_asset::Picture) -> bool { self.stage_edit(Edit::Paste(picture.into())) }

    fn stage_edit(&mut self, edit: Edit) -> bool {
        if !self.idle_for_edit() || self.discard_retrieved {
            self.notice = if self.closing { Notice::Closing } else { Notice::NotReady };
            return false;
        }
        let Some(token) = self.next_token() else { self.notice = Notice::Busy; return false };
        if !self.wanted.is_some_and(|generation| self.port.stage_history(token, generation)) {
            self.notice = Notice::NotReady; return false;
        }
        self.ink_run = None;
        self.edit_cut = self.edit_cut.wrapping_add(1);
        self.pending = Some(Pending { ticket: Ticket { token, attempt: 0 }, edit, hold: Hold::Retryable });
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
        if self.port.failed() && self.pending().is_some_and(|p| matches!(p.edit, Edit::Ink(_))) { return; }
        if self.accepted.iter().all(Option::is_some) { return; }
        if self.pending.is_none() {
            let Some(first) = self.waiting.first() else { return };
            let token = first.ticket.token;
            // The queue never reserves against the old base, nor ahead of a durable receipt.
            if first.hold != Hold::Retryable || self.save_failed || self.accepted().next().is_some() || self.port.owner_needs_settlement()
                || self.scope != Some(token.scope) || !self.is_current() || !self.same_ink_run()
                || !self.shown.is_some_and(|g| self.port.try_begin_contact(token, g)) { return; }
            self.pending = Some(self.waiting.remove(0));
        }
        let Some(p) = self.pending.as_mut().filter(|p| p.hold == Hold::Retryable) else { return };
        let Some(attempt) = p.ticket.attempt.checked_add(1) else { p.hold = Hold::Rejected; return };
        let next = Ticket { attempt, ..p.ticket };
        // Failed enqueue never consumed this attempt. Its absence cannot later produce an ack.
        let form = self.forms.iter().find(|(t,_)| *t == next.token).map(|(_,f)| *f);
        match self.port.try_submit_drawing(next, &p.edit, form) {
            Submit::Queued => { p.ticket = next; p.hold = Hold::InFlight; }
            Submit::Full => {}
            Submit::Rejected => self.reject(),
            Submit::InkNotDrawable(why) if matches!(p.edit, Edit::Ink(_)) => {
                // The exact reservation is being discarded empty; there is no offered edit
                // to retain or replay. Leave the prior committed page and history intact.
                use crate::demo_bitmap::Error;
                self.pending = None;
                self.cancel_following();
                // The refused primary is not in the queue counted by cancel_following.
                self.charge_loss(1);
                self.loss.get_or_insert(Loss::Contact);
                self.notice = Notice::Cancelled;
                self.refused_ink = Some(match why {
                    Error::SampleLimit | Error::WorkLimit => Notice::RasterLimit,
                    _ => Notice::RasterUnverified,
                });
            }
            Submit::InkNotDrawable(_) => self.reject(),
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
                && self.pending.as_ref().is_some_and(|p| matches!(p.edit, Edit::History(_) | Edit::Paste(_))) => {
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
        if self.pending.as_ref().is_some_and(|p| matches!(p.edit, Edit::History(_) | Edit::Paste(_))) { self.pending = None; }
        else { self.set_hold(Hold::Rejected); }
        self.notice = Notice::Invalid;
    }
    fn adopt(&mut self, ticket: Ticket) {
        // A slot was reserved by serialization: only one offer exists and a submit needs capacity.
        if let Some(slot) = self.accepted.iter_mut().find(|s| s.is_none()) {
            *slot = Some(ticket);
            self.clipboard_succeeded |= self.pending.as_ref().is_some_and(|p| matches!(p.edit, Edit::Paste(_)));
            self.selection = None;
            self.pending = None;
            self.retire_frame(); // only ink adoption may carry a pen run across repaint
            self.notice = Notice::Idle;
        }
    }

    fn quarantine_lift(&mut self) {
        if let Some(last) = self.waiting.last_mut() {
            last.hold = Hold::Rejected;
        } else if let Some(p) = &mut self.pending {
            self.port.retire_contact(p.ticket.token);
            p.hold = Hold::Rejected;
        }
    }

    pub fn into_owner(mut self, reason: ExitReason) -> Owner<P> {
        // The native lane may fail between complete Up and its final recheck. Keep that whole
        // local candidate as explicitly not offered; it cannot be redeemed or retried as ink.
        if self.dispatching && self.lift_in_dispatch.take().is_some() {
            self.quarantine_lift();
        }
        self.lose_contact();
        self.closing = true;
        self.handoff = true;
        Owner { reason, life: self }
    }
    /// The caller can recover the whole Life on a premature close attempt, never just the port.
    pub fn take_clean(mut self) -> Result<P, Self> {
        if self.close() != Close::Clean { return Err(self); }
        self.port.remember_laser_on_close(self.laser.style);
        self.port.remember_eraser_on_close(self.eraser.whole);
        Ok(self.port)
    }
}

#[must_use = "in-memory custody is not durability; the owner must retain or reconcile this bundle"]
pub struct Owner<P: Port> { pub reason: ExitReason, life: Life<P> }
impl<P: Port> Owner<P> {
    /// Evidence of a cancelled incomplete occurrence, not an already completed lift or an ack.
    pub(crate) fn incomplete_cancelled(&self) -> bool { self.life.incomplete_cancelled }
    pub(crate) fn unacknowledged(&self) -> Option<(usize, Loss, Option<Notice>)> {
        Some((self.life.lost_strokes, self.life.loss?, self.life.refused_ink))
    }
    pub fn pending(&self) -> Option<&Pending> { self.life.pending() }
    pub fn accepted(&self) -> impl Iterator<Item = Ticket> + '_ { self.life.accepted() }
    pub fn drive_without_resubmitting(&mut self) { self.life.progress_port(false); }
    /// One ownership transfer. Caller must retain the port and pending edit together, even if the
    /// latter was not acknowledged. These are not instructions to insert a second stroke.
    pub fn hand_to_owner(self) -> (P, Option<Pending>, [Option<Ticket>; MAX_ACCEPTED], Vec<Pending>) {
        (self.life.port, self.life.pending, self.life.accepted, self.life.waiting)
    }
}

impl<P: crate::demo_adapter::DesktopPort> Life<P> {
    /// Custody only. A title acknowledgment never needs paint authority.
    pub(crate) fn settled_loss(&self) -> Option<LossId> {
        let id = self.loss_id()?;
        if self.handoff || self.discard_retrieved || self.contact.is_some()
            || self.lift_in_dispatch.is_some() || self.history_in_dispatch
            || self.control_in_dispatch.is_some() || self.provisional.is_some()
            || self.pending().is_some() || self.accepted().next().is_some()
            || self.has_local_overlay() || self.editing_overlay() || self.lasso_lift.is_some() || self.shape_lift.is_some()
            || self.save_failed || self.port.failed() || self.port.owner_needs_settlement()
            || self.port.library_action_in_flight() || self.port.has_unverified_ink() || self.port.scope() != Some(id.scope)
        { return None; }
        Some(id)
    }

    pub(crate) fn loss_key_before(&self, title: LossTitle, queued: u32, now: u64,
                                 repeat: bool, focused: bool, blocked: bool) -> Option<LossKey> {
        if self.dispatching { return None; }
        let id = title.escape(self.settled_loss(), queued, now, repeat, focused, blocked)?;
        Some(LossKey { title, id, queued, retrieved: now, turn: self.turn.checked_add(1)? })
    }

    pub(crate) fn finish_loss_key(&mut self, live: &mut LossTitle, key: LossKey,
                                  now: u64, focused: bool, blocked: bool) -> bool {
        let exact = self.dispatching && self.turn == key.turn && !self.packet_used
            && *live == key.title && now >= key.retrieved
            && live.escape(self.settled_loss(), key.queued, now, false, focused, blocked) == Some(key.id);
        live.invalidate();
        exact && self.consume_loss(key.id)
    }

    pub(crate) fn ok_current(&self, hit: PaintHit) -> bool {
        hit.ok.is_some_and(|(ok, _)| self.settled_loss() == Some(ok.id))
            && self.shown == Some(hit.tag.generation) && self.admit_hit(hit)
    }

    /// Only after validating the independently retained notification or press.
    pub(crate) fn consume_loss(&mut self, expected: LossId) -> bool {
        if !self.dispatching || self.settled_loss() != Some(expected) { return false; }
        self.clear_cancellation();
        true
    }

    pub(crate) fn message_hold(&self, text_pen: Option<u32>) -> bool {
        matches!(self.bound(), Some(Device::Pen { .. })) || text_pen.is_some()
    }

    pub(crate) fn messages(&self) -> Messages {
        let pending = self.pending(); // includes completed strokes waiting behind the first one
        let accepted = self.accepted().next().is_some();
        let owner = self.port.save_in_flight();
        let saving = pending.is_some() || accepted || self.port.has_unverified_ink() || owner.is_some();
        let mut saves = [None; SAVE_SLOTS];
        if saving {
            let edits = self.accepted().chain(self.pending.iter().chain(&self.waiting).map(|p| p.ticket));
            for (slot, ticket) in saves.iter_mut().zip(edits) {
                *slot = Some(SaveId::Edit(ticket.token.serial));
            }
            saves[SAVE_SLOTS - 1] = owner;
        }
        let warning = match pending.map(|p| p.hold) {
            Some(Hold::Rejected) => Some("Change not saved. Keep Davaat open."),
            Some(Hold::Uncertain) => Some(SAVE_UNCONFIRMED),
            _ if self.save_failed || self.port.failed() => Some(self.port.save_warning().unwrap_or(SAVE_UNCONFIRMED)),
            // A blocked writer can still retry. Until adoption ignore the previous edit's hint.
            _ if accepted => self.port.save_warning(),
            _ => None,
        };
        let hint = if !saving && warning.is_none() { self.port.save_warning() } else { None };
        let notice = match self.notice() {
            Notice::Busy if self.missed.is_none() => Some(if !self.closing && !self.loss_needs_ack() && !self.loss_save_failed() {
                "Busy. Try again shortly."
            } else { "Busy." }),
            Notice::Cut => Some("Cut. Paste to move."),
            Notice::PasteTooWide => Some("Selection does not fit the page."),
            Notice::OutsidePage => Some("Outside page. Try Infinite."),
            Notice::Invalid if self.loss.is_none() && warning.is_none() => Some("Change not saved."),
            Notice::Unsupported => Some("Tool not supported. No ink added."),
            _ if self.is_current() && self.navigation_limited && !saving => Some("Too much ink to show at this zoom."),
            _ => None,
        };
        Messages { saving, saves, warning, hint, notice }
    }

    #[cfg(test)]
    pub(crate) fn window_title(&self, readiness: &str, library: &str, pdf: &str) -> String {
        self.title_notice(readiness, library, pdf, TitleAdvice::default()).0
    }

    // Exercise the old caption inputs in regression tests. Export status now
    // goes exclusively to the message line, never into a native caption.
    #[cfg(test)]
    pub(crate) fn title_notice(&self, readiness: &str, library: &str, _pdf: &str,
                               advice: TitleAdvice) -> (String, Option<LossId>) {
        self.warning_caption(readiness, library, None, advice)
    }

    pub(crate) fn warning_caption(&self, readiness: &str, library: &str, text_warning: Option<&str>,
                                  advice: TitleAdvice) -> (String, Option<LossId>) {
        let mut action = None;
        let warning = self.messages().warning;
        let mut parts = Vec::new();
        if let Some(message) = warning { parts.push(message); }
        let can_retry = !self.closing && !advice.library_uncertain && !self.loss_save_failed();
        let loss;
        if self.lost_strokes != 0 {
            loss = match self.lost_strokes {
                1 if self.refused_ink.is_some() => "Stroke not saved.".into(),
                1 => "1 stroke was not saved.".into(),
                n => format!("{n} strokes were not saved."),
            };
            parts.push(&loss);
            match self.refused_ink {
                Some(Notice::RasterLimit) => parts.push("Too much ink in this view."),
                Some(Notice::RasterUnverified) => parts.push("Could not check if it fits."),
                _ => {}
            }
            if let Some(id) = self.settled_loss().filter(|_| advice.escape && self.turn != u64::MAX && warning.is_none()) {
                action = Some(id);
                parts.push(if advice.library_uncertain { "Press Esc to acknowledge." }
                    else if self.closing { "Press Esc to continue closing." }
                    else if self.refused_ink == Some(Notice::RasterLimit) {
                        "Press Esc. Then write in an emptier place."
                    }
                    else { "Press Esc. Rewrite the missing ink." });
            }
        }
        // A missed input is separate from the loss. Don't append a conflicting retry.
        let retry_input = can_retry && !self.loss_needs_ack();
        if let Some(missed) = self.missed.filter(|m| self.refused_ink.is_none()
            || !matches!(m, Missed::FrameNotReady | Missed::EditorBusy)) {
            parts.push(match missed {
                Missed::Closing => "Stroke missed while closing.",
                Missed::FrameNotReady | Missed::EditorBusy => if retry_input { "Stroke missed. Wait, then write it again." } else { "Stroke missed." },
                Missed::CaptureUnverified | Missed::ClockUnverified | Missed::PenUnreadable(_) =>
                    if retry_input { "Input missed. Try again." } else { "Input missed." },
            });
        }
        if !matches!(readiness, "" | "Loading page…" | "Loading list…") { parts.push(readiness); }
        match self.close() {
            Close::AwaitingContact if !self.bound_to_control() => parts.push("Finish the stroke to close."),
            Close::RetainingEdits if warning.is_none() => parts.push("Waiting to close. Save not confirmed."),
            _ => {}
        }
        match self.notice() {
            Notice::Unsupported => parts.push("Tool not supported. No ink added."),
            Notice::Invalid if warning.is_none() && self.loss.is_none() => parts.push("Change not saved."),
            Notice::HandoffBlocked if self.loss.is_none() => parts.push("Finish the stroke first."),
            _ => {}
        }
        if (advice.library_uncertain || library == SAVE_UNCONFIRMED) && !parts.contains(&SAVE_UNCONFIRMED) {
            parts.push(SAVE_UNCONFIRMED);
        }
        // The independent, receipt-bound Esc instruction must stay first.
        if let Some(text) = text_warning.filter(|_| action.is_none()) { parts.insert(0, text); }
        if parts.is_empty() { return ("Davaat".into(), None); }
        parts.push("— Davaat");
        (parts.join(" "), action)
    }

    /// On terminal snapshot rejection, withdraw authority without treating completed
    /// waiting lifts as lost geometry. They stay unoffered for owner handoff.
    pub(crate) fn withdraw_failed_snapshot(&mut self) -> bool {
        if !self.port.failed() { return false; }
        self.invalidate();
        true
    }

    pub(crate) fn can_toggle_panel(&self, tag: PaintTag) -> bool {
        self.shown == Some(tag.generation) && self.idle_for_library()
            && !self.has_local_overlay() && !self.port.has_unverified_ink()
    }

    /// Release only after the final loss check, against the same painted page.
    pub(crate) fn finish_shape(&mut self) {
        if self.dispatching { return; }
        if let Some((form, strokes)) = self.shape_lift.take() {
            self.submit_page_edit(PageEdit::DrawShape { replace: vec![], form, strokes }, AfterEdit::Clear);
        }
    }

    /// Call after pump_after: only a complete, uncancelled lift can still own the trail.
    pub(crate) fn finish_eraser(&mut self) {
        if self.dispatching || self.contact.is_some() { return; }
        let Some(trail) = self.eraser_trail.take() else { return };
        self.submit_page_edit(self.eraser.edit(trail.path), AfterEdit::Clear);
    }

    /// Called after dispatch. Only a complete, uncancelled lift can act on its painted page.
    pub(crate) fn finish_lasso(&mut self, pt_per_dip: f32) {
        if self.dispatching { return; }
        if let Some(result) = self.port.take_page_edit_reply() {
            let effect = std::mem::replace(&mut self.after_edit, AfterEdit::Clear);
            let follow = self.paste_follow.take();
            self.room_reply = matches!(effect, AfterEdit::Room);
            if matches!(effect, AfterEdit::Text) {
                self.text_reply = Some(result.map(|reply| reply.text));
                return;
            }
            // No clipboard or selection change on a refused save.
            if let Ok(nightink::demo_bridge::PageEditResult { ids, reveal, selection, selected_ink, .. }) = result {
                self.clipboard_succeeded |= matches!(effect, AfterEdit::Remember(_) | AfterEdit::Cut(..) | AfterEdit::SelectCopies(..));
                // Paste and Duplicate share the checked landing, not the clipboard effect.
                if let (Some(mut follow), Some(landing)) = (follow, reveal) {
                    if self.scope != Some(follow.scope) { return; }
                    let spec = landing.submitted;
                    if follow.size == Some((spec.width, spec.height)) && self.viewport() == spec.viewport {
                        self.set_viewport(landing.checked);
                    } else {
                        // The write is complete. Wait for the resized base, then navigate once.
                        follow.point = Some(landing.point);
                        self.paste_follow = Some(follow);
                    }
                }
                match effect {
                    AfterEdit::Transform(by) => if let Some(selected) = &mut self.selection {
                        selected.bounds = by.rect(selected.bounds);
                    },
                    AfterEdit::Select => if let Some(selected) = selection {
                        self.shape = None;
                        self.eraser.selected = false;
                        self.lasso.room = false;
                        self.selected_ink = selected_ink;
                        self.selection = Some(selected);
                        self.reset_selection_menu();
                    },
                    AfterEdit::Remember(clip) => self.clipboard = Some(clip),
                    AfterEdit::Cut(clip, close) => {
                        if close { self.selection = None; }
                        self.clipboard = Some(clip);
                        self.notice = Notice::Cut;
                    }
                    AfterEdit::SelectCopies(clip, by) => {
                        self.clipboard = Some(clip);
                        self.selected_ink = clip.ink;
                        self.selection = Some(Selection { ids, bounds: by.rect(clip.bounds), has_picture: clip.has_picture });
                        self.reset_selection_menu();
                    }
                    AfterEdit::MenuColor(color) => {
                        self.selected_ink = SelectedInk::Solid(color);
                        self.reset_selection_menu();
                    }
                    AfterEdit::Recolor => {
                        self.lasso.selected = false;
                        self.eraser.selected = false;
                        self.selection = None;
                    }
                    AfterEdit::Text => unreachable!(),
                    AfterEdit::Room => {},
                    AfterEdit::Clear => self.selection = None,
                }
            }
        }
        let Some(path) = self.lasso_lift.take() else { return };
        let room = std::mem::take(&mut self.room_pull);
        if self.closing || !self.is_current() { return; }
        if room {
            if let (Some(a), Some(b)) = (path.first(), path.last()) {
                let pull = Room::pull(self.port.paper(), a.1, b.1, pt_per_dip);
                if pull.distance() != 0. {
                    self.submit_page_edit(PageEdit::Room(pull), AfterEdit::Room);
                }
            }
            return;
        }
        if let (Some(&a),Some(&b)) = (path.first(),path.last()) {
            if let Some((drawing, shift)) = self.shape_drag(a,b,pt_per_dip) {
                if let Some(by) = shift {
                    // Moving must preserve the exact samples, dash count and item IDs,
                    // even after a group resize. Only a grip edit rebuilds the outline.
                    if by != Xform::ID {
                        let ids = self.selection.as_ref().unwrap().ids.clone();
                        self.submit_page_edit(PageEdit::Transform { ids, by }, AfterEdit::Transform(by));
                    }
                } else { self.adjust_shape(drawing); }
                return;
            }
        }
        if let Some(by) = self.selection.as_ref().filter(|_| self.selected_drawing().is_none())
            .and_then(|s| s.drag_with_limits(&path, pt_per_dip, self.item_limits())) {
            if by != Xform::ID { self.selection_action(SelectionAction::Transform(by)); }
        } else if let Some(g) = self.shown {
            let corners;
            // Collapse tap jitter before making a rectangle. A loop ending back
            // on its start is still a loop; check every point, not just the lift.
            let tap = path.first().is_some_and(|&(x, y)| path.iter().all(|&(u, v)|
                (x - u).hypot(y - v) <= 3.0 * pt_per_dip));
            let polygon = if tap { &path[..1] } else if self.lasso.rectangle && path.len() >= 2 {
                let (x, y) = path[0];
                let (u, v) = path[path.len() - 1];
                corners = [(x, y), (u, y), (u, v), (x, v)];
                &corners[..]
            } else { &path };
            match self.port.lasso(g, polygon) {
                Ok(selection) => {
                    if selection.is_some() { self.lasso.room = false; }
                    if let (Some(s), Some(frame)) = (&selection, self.port.scroll_frame()) {
                        // Lasso selects only from this exact frame; do not clone samples.
                        let ids: std::collections::HashSet<_> = s.ids.iter().copied().collect();
                        self.selected_ink = SelectedInk::from_colors(frame.ink.iter()
                            .filter(|item| ids.contains(&item.id())).map(|item| item.stroke().color));
                    }
                    self.selection = selection;
                    self.reset_selection_menu();
                    self.invalidate();
                }
                Err(_) => self.notice = Notice::Busy,
            }
        }
    }

    pub(crate) fn adjust_shape(&mut self, mut drawing: Drawing) {
        let Some(old) = self.selected_drawing() else { return };
        if old == drawing { return; }
        let min = self.item_min();
        drawing.fit(min, self.shape_max_x());
        let strokes = drawing.render(min, self.shape_max_x());
        if strokes.is_empty() { return; }
        let replace = self.selection.as_ref().unwrap().ids.clone();
        self.submit_page_edit(PageEdit::DrawShape { replace, form: drawing.form, strokes }, AfterEdit::Select);
    }

    pub(crate) fn select_all(&mut self) {
        self.submit_page_edit(PageEdit::SelectAll, AfterEdit::Select);
    }

    fn reset_selection_menu(&mut self) {
        #[cfg(any(test, all(windows, feature = "nightink_demo")))]
        { self.selection_menu = Default::default(); }
    }

    pub(crate) fn selection_action(&mut self, action: SelectionAction) {
        let Some(selected) = &self.selection else { return };
        let ids = selected.ids.clone();
        let clip = |sequence| Clipboard { sequence, bounds: selected.bounds, has_picture: selected.has_picture, ink: self.selected_ink };
        let (edit, effect) = match action {
            SelectionAction::Duplicate => {
                // Leave the originals in place and the new group ready to drag.
                let b = selected.bounds;
                let limits = self.item_limits();
                let dx = if b.x1 + 12. <= limits.x1 { 12. }
                    else if b.x0 - 12. >= limits.x0 { -12. } else { 0. };
                let dy = if b.y1 + 12. <= limits.y1 { 12. }
                    else if b.y0 - 12. >= limits.y0 { -12. } else { 0. };
                if dx == 0. && dy == 0. { self.notice = Notice::PasteTooWide; return; }
                (PageEdit::Duplicate { ids, dx, dy }, AfterEdit::Select)
            }
            SelectionAction::Remember(seq) => (PageEdit::Remember { ids }, AfterEdit::Remember(clip(seq))),
            SelectionAction::Cut(seq) | SelectionAction::MenuCut(seq) =>
                (PageEdit::Cut { ids }, AfterEdit::Cut(clip(seq), matches!(action, SelectionAction::MenuCut(_)))),
            SelectionAction::MenuColor(color) => (PageEdit::Recolor { ids, color }, AfterEdit::MenuColor(color)),
            SelectionAction::Delete => (PageEdit::Delete { ids }, AfterEdit::Clear),
            SelectionAction::Recolor(color) => (PageEdit::Recolor { ids, color }, AfterEdit::Recolor),
            SelectionAction::Transform(by) => {
                // Keep a single picture's handles available after moving or resizing.
                let effect = if selected.has_picture && ids.len() == 1 { AfterEdit::Transform(by) } else { AfterEdit::Clear };
                (PageEdit::Transform { ids, by }, effect)
            }
        };
        self.submit_page_edit(edit, effect);
    }

    /// Clear a stale clipboard hint on this action's repaint, never on a later pen stroke.
    pub(crate) fn take_clipboard_success(&mut self) -> bool { std::mem::take(&mut self.clipboard_succeeded) }

    /// Only read Windows when the app copy is absent or older. A picture still
    /// needs a focus and generation recheck after delayed clipboard rendering.
    pub(crate) fn paste_or_read_picture(&mut self, sequence: u32,
        read: impl FnOnce() -> Result<Option<nightink::image_asset::Picture>, &'static str>,
    ) -> Option<Result<nightink::image_asset::Picture, &'static str>> {
        if self.paste_internal(sequence) {
            self.paste_selection();
            return None;
        }
        Some(read().and_then(|picture| picture.ok_or(NOTHING_TO_PASTE)))
    }
    pub(crate) fn paste_internal(&self, sequence: u32) -> bool {
        self.clipboard.is_some_and(|clip| clip.sequence == sequence)
    }
    pub(crate) fn paste_selection(&mut self) {
        let Some(clip) = self.clipboard else { return };
        let Some(view) = self.wanted.and_then(|g| self.port.paste_view(g)) else { self.notice = Notice::Busy; return };
        let Some(by) = Selection::paste_on(clip.bounds, view, self.item_start()) else { self.notice = Notice::PasteTooWide; return };
        self.submit_page_edit(PageEdit::Paste { dx: by.dx as f32, dy: by.dy as f32 }, AfterEdit::SelectCopies(clip, by));
    }

    pub(crate) fn take_paste_point(&mut self) -> Option<(f32, f32)> {
        let point = self.paste_follow.as_ref()?.point?;
        // The shelf may still be reading against this very paint. Leave the point
        // pending until the owner is free, but let a new contact supersede it.
        if !self.is_current() || (self.contact.is_none() && self.port.owner_needs_settlement()) { return None; }
        let follow = self.paste_follow.take()?;
        (self.scope == Some(follow.scope) && self.navigation_generation().is_some()).then_some(point)
    }

    pub(crate) fn submit_cut(&mut self, edit: PageEdit) {
        if matches!(edit, PageEdit::PageCuts(_)) { self.submit_page_edit(edit, AfterEdit::Clear); }
    }

    pub(crate) fn submit_title(&mut self, change: nightink::page_edit::TitleChange) -> bool {
        let cut = self.edit_cut;
        self.submit_page_edit(PageEdit::Title(change), AfterEdit::Clear);
        self.edit_cut != cut
    }

    pub(crate) fn submit_text(&mut self, change: nightink::page_edit::text::ChangeBox) -> bool {
        let cut = self.edit_cut;
        self.submit_page_edit(PageEdit::Text(change), AfterEdit::Text);
        self.edit_cut != cut
    }

    fn submit_page_edit(&mut self, edit: PageEdit, effect: AfterEdit) {
        // The presented basis is still available here; try_page_edit retires it.
        let follow = if matches!(edit, PageEdit::Paste { .. } | PageEdit::Duplicate { .. }) {
            self.port.ink_basis().map(|basis| PasteFollow {
                scope: basis.scope, size: Some((basis.view.width, basis.view.height)), point: None,
            })
        } else { None };
        self.notice = if self.idle_for_library() && self.wanted.is_some_and(|g| self.port.try_page_edit(g, edit).is_ok()) {
            self.edit_cut = self.edit_cut.wrapping_add(1);
            self.paste_follow = follow;
            self.after_edit = effect;
            self.invalidate();
            Notice::Idle
        } else { Notice::Busy };
    }
}

fn same_sample(a: Packet, b: Packet) -> bool {
    a.point == b.point && a.buttons == b.buttons && (a.device == Device::Mouse
        || (a.input_ms == b.input_ms && a.frame == b.frame && a.counter == b.counter))
}
/// Only for drawing over an exact base. After durability the held stroke is in the
/// base, so the first waiting lift takes its place in the renderer, not in the save queue.
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) fn exact_overlays<'a>(preview: Option<&'a Stroke>, following: &'a [&'a Stroke]) -> (Option<&'a Stroke>, &'a [&'a Stroke]) {
    match (preview, following.split_first()) {
        (None, Some((first, rest))) => (Some(*first), rest),
        _ => (preview, following),
    }
}

fn live_preview<'a>(view: &'a DemoView, shape: Option<Shape>, outline: Option<&'a Stroke>) -> Option<&'a Stroke> {
    if let Some(trail) = view.lasso_trail() { return Some(trail); }
    let draft = view.draft().filter(|d| d.error.is_none())?;
    if shape.is_some() { outline } else { Some(draft.stroke) }
}
fn completed_overlay(pending: Option<&Pending>) -> Option<&Stroke> {
    match &pending?.edit { Edit::Ink(stroke) if valid_stroke(stroke) => Some(stroke), _ => None }
}
pub(crate) fn valid_stroke(s: &Stroke) -> bool {
    s.width_pt > 0.0 && s.width_pt <= MAX_DEMO_STROKE_WIDTH_PT
        && !s.samples.is_empty() && s.samples.len() <= MAX_DRAFT_SAMPLES
        && s.samples.iter().all(|p| p.x.abs() <= DEMO_COORD_PT && p.y.abs() <= DEMO_COORD_PT
            && (0.0..=1.0).contains(&p.p))
}


// Platform-independent state of the owner-proved list shown by the Windows browser.
pub(crate) mod control_list {
    use super::{Close, Life};
    use crate::demo_adapter::DesktopPort;
    use nightink::demo_bridge::{LibraryResult, LibraryUpdate, RecoveryProof};
    use nightink::library::{LibraryError, LibraryKind, LibraryQuery, LibrarySnapshot};
    use nightink::model::Id;

    #[derive(Default)]
    enum QueryState {
        #[default]
        Idle,
        Current(LibraryQuery),
        Retired, // Still drain the exact reply before asking again, even for the same query.
    }

    #[derive(Default)]
    pub(crate) struct ControlList {
        proved: Option<(LibraryQuery, LibrarySnapshot, RecoveryProof)>,
        querying: QueryState,
        failed: bool,
    }

    pub(crate) enum ListReply {
        Action(LibraryResult),
        Refreshed,
        Retired,
        Failed(LibraryError),
        Stale,
    }

    pub(crate) fn library_error(error: &LibraryError) -> &'static str {
        match error {
            LibraryError::Copy(message) => message,
            LibraryError::LastPage => "Keep at least one usable page",
            LibraryError::InvalidName => "Name is empty, too long, or invalid",
            LibraryError::InvalidParent | LibraryError::InvalidPosition => "Choose a valid destination or position",
            LibraryError::NoPreviousPeer => "Needs a page above at the same level",
            LibraryError::InvalidLevel => "Pages allow only two levels of indentation",
            LibraryError::ParentDeleted => "Recover the page above it first",
            LibraryError::InvalidPens => "Nothing changed. Check pen settings.",
            LibraryError::StaleNode | LibraryError::UnsupportedNode => "That item is gone or unsupported",
            LibraryError::GroupFull => "Page group full (64). Move a page out first.",
            LibraryError::Budget => "Change too large for this library.",
            LibraryError::Busy(_) => "Library busy. Nothing changed.",
            LibraryError::Uncertain(_) => super::SAVE_UNCONFIRMED,
            _ => "Nothing changed. Check the list.",
        }
    }

    pub(crate) fn action_status(result: &LibraryResult, new_page: bool) -> &'static str {
        match result {
            LibraryResult::Action(Ok(receipt)) if new_page && receipt.created != receipt.page => "Page created but not opened",
            LibraryResult::Action(Ok(receipt)) => if receipt.changed { "Library updated" } else { "Already up to date" },
            LibraryResult::Action(Err(error)) => library_error(error),
            LibraryResult::Uncertain => super::SAVE_UNCONFIRMED,
            LibraryResult::Rejected(_) => "Nothing changed. Try again.",
            _ => "Library changed. Check the list.",
        }
    }

    impl ControlList {
        // Refreshing a list confirms its rows, not the action that prompted the refresh.
        pub(crate) fn title_status(&self, action: &'static str, query: &'static str, strip: bool) -> &'static str {
            if !action.is_empty() && (strip || !matches!(action, "Library updated" | "Already up to date")) { action }
            else if self.awaiting_reply() { "Loading list…" } else { query }
        }

        pub(crate) fn snapshot(&self) -> Option<&LibrarySnapshot> { self.proved.as_ref().map(|(_, rows, _)| rows) }
        pub(crate) fn proof(&self) -> Option<RecoveryProof> { self.proved.as_ref().map(|(_, _, proof)| *proof) }
        pub(crate) fn awaiting_reply(&self) -> bool { !matches!(self.querying, QueryState::Idle) }
        pub(crate) fn needs_query(&self) -> bool { self.proved.is_none() && !self.awaiting_reply() && !self.failed }
        pub(crate) fn requested(&mut self, query: LibraryQuery) { self.querying = QueryState::Current(query); }

        pub(crate) fn retire(&mut self) {
            self.proved = None;
            if self.awaiting_reply() { self.querying = QueryState::Retired; }
            self.failed = false;
        }

        /// After processing scope changes and outstanding replies, consume this dispatch's
        /// wheel before competing for the idle owner lane. A real scroll retires the list;
        /// leave its replacement to the next idle turn so consecutive wheel steps can advance.
        pub(crate) fn finish_dispatch<P: DesktopPort>(
            &mut self, life: &mut Life<P>, wheel: &mut f64, query: LibraryQuery, revision: u64,
            form_open: bool, action_pending: bool,
        ) -> bool {
            let delta = std::mem::take(wheel);
            if !form_open && !action_pending && life.scroll_page(delta) {
                self.retire();
                return true;
            }
            // No movement (including a clamped wheel) must not delay an idle list refresh.
            if self.needs_query() && !action_pending && life.close() == Close::Open && life.bound().is_none() && life.pending().is_none()
                && life.transport().try_library_query(revision, query).is_ok()
            {
                self.requested(query);
            }
            false
        }

        pub(crate) fn receive(&mut self, wanted: LibraryQuery, revision: u64, reply: LibraryUpdate) -> ListReply {
            let query = std::mem::take(&mut self.querying);
            let uncertain = matches!(&reply.result, LibraryResult::Uncertain);
            if matches!(query, QueryState::Idle) || uncertain {
                // A library action consumes the last query proof, even for a no-op with the
                // same revision. An uncertain owner must not be queried again automatically.
                self.retire();
                self.failed = uncertain;
                return ListReply::Action(reply.result);
            }
            if matches!(query, QueryState::Retired) { return ListReply::Retired; }
            match (query, reply.result, reply.recovery) {
                (QueryState::Current(query), LibraryResult::Snapshot(Ok(rows)), Some(proof))
                    if query == wanted && reply.key.revision == revision => {
                    self.proved = Some((query, rows, proof));
                    ListReply::Refreshed
                }
                (_, LibraryResult::Snapshot(Err(error)), _) => { self.failed = true; ListReply::Failed(error) }
                _ => { self.failed = true; ListReply::Stale }
            }
        }

        /// Typed New target for controls-only paint. Active-page creation requires the
        /// owner's global-refusal hint for this exact list and page, not just a local draw error.
        pub(crate) fn controls_create(&self, wanted: LibraryQuery, kind: LibraryKind, current: Option<Id>) -> Option<(LibraryKind, Id)> {
            let Some(current) = current else { return self.empty_create(wanted, kind) };
            if kind != LibraryKind::Page || self.snapshot()?.page != Some(current) { return None; }
            self.proof()?.unavailable_sibling_parent(wanted, current).map(|parent| (kind, parent))
        }

        /// The shell calls this only for page-less controls. Its open chain selects the typed
        /// destination; the owner independently checks parent kind and the exact list grant.
        pub(crate) fn empty_create(&self, wanted: LibraryQuery, kind: LibraryKind) -> Option<(LibraryKind, Id)> {
            let (query, rows, _) = self.proved.as_ref()?;
            let LibraryQuery::Children { parent: Some(parent), offset: 0, .. } = wanted else { return None };
            (*query == wanted && matches!(kind, LibraryKind::Section | LibraryKind::Page) && rows.page.is_none()
                && rows.rows.is_empty() && rows.next_offset.is_none() && !rows.truncated).then_some((kind, parent))
        }
    }
}

#[test]
fn saturated_count_still_changes_identity_and_generation_never_wraps() {
    let mut life = crate::pump_tests::closing_loss();
    life.lost_strokes = usize::MAX;
    let before = life.loss_id().unwrap();
    life.charge_loss(2);
    let after = life.loss_id().unwrap();
    assert_eq!(after.count, usize::MAX);
    assert_eq!(after.generation, before.generation + 2);
    life.loss_generation = Some(u64::MAX);
    let last = life.loss_id().unwrap();
    life.charge_loss(1);
    life.charge_loss(1);
    assert!(life.loss_id().is_none());
    life.begin_dispatch(false, false);
    assert!(!life.consume_loss(last));
    life.end_dispatch(true, false);
    assert_eq!(life.close(), Close::ConfirmCancellation);
}

#[test]
fn changed_or_nested_caption_revokes_the_previous_success() {
    let id = crate::pump_tests::closing_loss().settled_loss().unwrap();
    let mut old = LossTitle(Some((id, 100)));
    let attempt = CaptionWrite::begin(7, &mut old);
    assert!(old.0.is_none());
    let seen = attempt.observed(7);
    assert!(!seen.ended(false).current());
    assert!(!attempt.ended(true).current());
    assert!(!attempt.observed(8).ended(true).current());
    assert!(!seen.observed(7).ended(true).current());
    assert!(!seen.ended(true).observed(7).current());
    assert!(seen.ended(true).current());
}

#[test]
fn title_advice_requires_an_available_escape_route_but_not_a_front() {
    let mut life = crate::pump_tests::closing_loss();
    let mut browser = crate::demo_ui::browser::Browser::default();
    let advice = TitleAdvice { escape: true, library_uncertain: false };
    assert!(life.shown().is_none());
    assert!(browser.loss_route(&mut life).is_some());
    let (closing, id) = life.title_notice("", "", "", advice);
    assert!(closing.contains("Press Esc to continue closing.") && !closing.contains("OK"));
    let id = id.unwrap();
    let mut receipt = LossTitle::default();
    receipt.published(id, true, life.settled_loss(), 100);
    for (pending, menu, focused) in [(true, false, true), (false, true, true), (false, false, false)] {
        browser.action_pending = pending;
        browser.overview.open = menu;
        let escape = focused && browser.loss_route(&mut life).is_some();
        let (blocked, target) = life.title_notice("", "", "", TitleAdvice { escape, ..advice });
        assert!(blocked.contains("1 stroke was not saved."));
        assert!(!blocked.contains("Esc") && !blocked.contains("OK") && target.is_none());
        receipt.prepare(blocked != closing, target, 101);
        assert_eq!(receipt, LossTitle::default());
        assert_eq!(life.settled_loss(), Some(id));
    }
    assert!(receipt.prepare(true, Some(id), 105));
    receipt.published(id, true, life.settled_loss(), 105);
    assert!(life.loss_key_before(receipt, 104, 110, false, true, false).is_none());
    assert!(life.loss_key_before(receipt, 106, 110, false, true, false).is_some());
    life.turn = u64::MAX;
    assert!(life.title_notice("", "", "", advice).1.is_none());
}

#[test]
fn loss_failure_changes_while_ok_stays_unavailable() {
    let mut life = crate::pump_tests::closing_loss();
    life.closing = false;
    let id = life.loss_id().unwrap();
    let ticket = Ticket { token: Token { scope: id.scope, serial: 2 }, attempt: 1 };
    life.waiting.push(Pending { ticket, edit: Edit::History(History::Undo), hold: Hold::Retryable });
    let advice = TitleAdvice { escape: true, library_uncertain: false };
    for (hold, failed) in [(Hold::Retryable, false), (Hold::InFlight, false), (Hold::Uncertain, true), (Hold::Rejected, true)] {
        life.waiting[0].hold = hold;
        assert_eq!(life.loss_save_failed(), failed);
        assert_eq!(life.loss_id(), Some(id));
        assert!(life.settled_loss().is_none());
        let (title, target) = life.title_notice("", "", "", advice);
        assert!(target.is_none() && !title.contains("Esc") && !title.contains("OK"));
        assert!(title.contains("1 stroke was not saved."));
        if failed { assert!(title.contains("Keep Davaat open.")); }
    }
    life.signals(true, false);
    assert_ne!(life.loss_id(), Some(id));
    assert!(life.loss_save_failed() && life.settled_loss().is_none());
}

#[test]
fn missed_and_refused_ink_keep_their_reasons_without_unsafe_retry_advice() {
    let mut life = crate::pump_tests::closing_loss();
    let advice = TitleAdvice { escape: true, library_uncertain: false };
    for missed in [Missed::FrameNotReady, Missed::EditorBusy, Missed::CaptureUnverified] {
        life.missed = Some(missed);
        for closing in [true, false] {
            life.closing = closing;
            life.save_failed = !closing;
            let (title, target) = life.title_notice("", "", "", advice);
            assert_eq!(target.is_some(), closing);
            assert!(title.contains("missed.") && !title.contains("again") && !title.contains("write"));
            if !closing { assert!(title.starts_with(SAVE_UNCONFIRMED) && !title.contains("Esc")); }
        }
    }
    life.save_failed = false;
    life.refused_ink = Some(Notice::RasterLimit);
    let (title, target) = life.title_notice("", "", "", advice);
    assert!(target.is_some() && title.contains("Too much ink in this view. Press Esc. Then write in an emptier place."));
    let uncertain = TitleAdvice { library_uncertain: true, ..advice };
    let (title, target) = life.title_notice("", SAVE_UNCONFIRMED, "", uncertain);
    assert!(target.is_some() && title.contains("Press Esc to acknowledge.") && title.contains(SAVE_UNCONFIRMED));
    assert!(!title.contains("write") && !title.contains("again"));
}

#[test]
fn title39_loss_only_caption_and_transient_routes() {
    use crate::demo_ui::browser::Browser;
    let mut life = crate::pump_tests::closing_loss();
    let advice = TitleAdvice { escape: true, library_uncertain: false };
    let (title, id) = life.warning_caption("", "Library updated", Some("Text not saved. Retry or Discard."), advice);
    assert!(title.contains("Press Esc to continue closing.") && id == life.settled_loss());
    assert!(!title.contains("Build") && !title.contains("Text") && !title.contains("Library"));
    life.clear_cancellation();
    life.closing = false;
    let mut browser = Browser::default();
    for (notice, text) in [
        (Notice::Cut, "Cut. Paste to move."),
        (Notice::PasteTooWide, "Selection does not fit the page."),
        (Notice::OutsidePage, "Outside page. Try Infinite."),
        (Notice::Busy, "Busy. Try again shortly."),
    ] {
        life.notice = notice;
        assert_eq!(life.window_title("", "", ""), "Davaat");
        browser.update_messages(1, false, life.messages(), None, "");
        assert_eq!(browser.message_line().0, text);
        assert!(!browser.update_messages(6_000, false, life.messages(), None, ""));
        assert!(browser.update_messages(6_001, false, life.messages(), None, ""));
        assert_eq!(browser.message_line().0, "");
    }
    for notice in [Notice::Idle, Notice::Drawing, Notice::NotReady, Notice::LiftHeld, Notice::Closing] {
        life.notice = notice;
        assert_eq!(life.window_title("Loading page…", "Loading list…", "Exporting PDF…"), "Davaat");
    }
    for (notice, text) in [(Notice::Invalid, "Change not saved."), (Notice::Unsupported, "Tool not supported. No ink added."),
                           (Notice::HandoffBlocked, "Finish the stroke first.")] {
        life.notice = notice;
        assert_eq!(life.window_title("", "", ""), format!("{text} — Davaat"));
    }
    life.notice = Notice::Idle;
    for text in [Messages::text_warning(true, true, false, false), Messages::text_warning(true, false, true, false),
                 Messages::text_warning(true, false, false, true)] {
        let text = text.unwrap();
        assert_eq!(life.warning_caption("", "", Some(text), advice).0, format!("{text} — Davaat"));
    }
    for why in ["Mouse input blocked.", "Editor unavailable", "Too much ink to show this page.", "Cannot refresh the page."] {
        assert_eq!(life.window_title(why, "", ""), format!("{why} — Davaat"));
    }
}

#[cfg(test)]
#[test]
fn page_cuts_capture_never_starts_ink_or_an_eraser_and_refuses_stale_lift() {
    struct NoInk;
    impl Port for NoInk {
        fn try_begin_contact(&mut self, _: Token, _: u64) -> bool { panic!("cut reserved a stroke") }
        fn try_submit(&mut self, _: Ticket, _: &Edit) -> Submit { panic!("unexpected tool edit") }
        fn try_drain(&mut self) {}
        fn try_ack(&mut self) -> Option<Ack> { None }
    }
    let scope = Scope { session: 11, library: 22, page: 33, activation: 1 };
    for device in [Device::Pen { id: 8, native_device: 90 }, Device::Mouse] {
        for erase in [true,false] {
            let mut life = Life::new(scope,Viewport::new(1.,0.).unwrap(),NoInk);
            let packet = |kind, tick: u32| Packet { device, kind, queued_ms: tick, input_ms: tick,
                counter: u64::from(tick), frame: tick, buttons: PenButtons { barrel: false, eraser: erase },
                point: Some(ViewSample { x: 620., y: 430., pressure: 0.6 }), verified_start: kind == Kind::Down,
                captured_mouse: device == Device::Mouse };
            life.eraser.selected = erase;
            if !erase {
                life.select_laser();
                life.laser.hover(Some((120., 200.)));
                assert!(life.laser.visible());
            }
            life.show(1);
            life.begin_dispatch(false,false);
            assert!(life.begin_cut(packet(Kind::Down,10)));
            assert_eq!(life.laser.selected, !erase);
            assert!(!life.laser.visible() && !life.pointing());
            life.end_dispatch(false,false);
            life.begin_dispatch(false,false);
            assert!(life.continue_cut(packet(Kind::Move,12),10));
            assert!(!life.continue_cut(packet(Kind::Up,11),12));
            life.end_dispatch(false,false);
            assert!(life.preview().is_none() && life.eraser_path().is_none() && life.bound().is_none());
            assert!(life.pending().is_none() && life.accepted().next().is_none());
            assert_eq!(life.edit_cut(),0);
        }
    }
}
