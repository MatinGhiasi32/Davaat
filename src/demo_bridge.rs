//! Portable event/owner seam for the single-page demo. No window, devices, or renderer.
//!
//! Keep [`Supervisor`] outside the event loop until shutdown is accounted for. The event side
//! uses one request and one reply slot, plus a coalesced clock/drain signal independent of them.
//! Nothing here joins on the event side. A valid lift is published exactly once into the owner's
//! reservation before an adoption request is needed; even dropping the event side cannot drop a
//! completed lift. A quit is clean only after both an explicit close and a clean owner outcome.
//! Drive the clock and poll status separately from input. Until an adopted lift or history change
//! is proved, do not present a fresh frame or reserve the next contact; the owner may report Busy
//! or Pending while the old frame remains valid for display. This is deliberately not the older
//! desktop shell's promise to show adopted-but-unverified ink in a committed snapshot.

use crate::demo_view::{
    DemoView, Draft, Error as ViewError, Lift, Progress, ViewSample, Viewport, MAX_DRAFT_SAMPLES,
};
use crate::editor::{
    BackupOutcome, CloseOutcome, ContactPhase, ContactToken, EditError, Editor, Recovery, SaveStatus, MAX_COORD,
};
use crate::ink::Stroke;
use crate::model::{ink_bounds, Id, Item, Look, Rect};
use crate::sqlite;
use crate::tool::PenButtons;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const MAX_VISIBLE_STROKES: usize = 4096;
pub const MAX_VISIBLE_SAMPLES: usize = 131_072;
pub const MAX_VISIBLE_STROKE_SAMPLES: usize = MAX_DRAFT_SAMPLES;
pub const MAX_VIEW_SIDE: u32 = 8192;
const MAX_INDEX_VISITS: usize = 32_768;
const PAD_VIEW_UNITS: f64 = 2.0;
const MAILBOX: usize = 1;
const OWNER_IDLE: Duration = Duration::from_millis(10);

/// Unique for this editor opening, even for the same path or the same page ID after reopen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub opening: u64,
    pub page: Id,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewSpec {
    pub viewport: Viewport,
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameTag {
    pub scope: Scope,
    pub generation: u64,
    pub spec: ViewSpec,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactKey {
    pub frame: FrameTag,
    pub occurrence: u64,
    serial: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Undo,
    Redo,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HistoryKey {
    pub frame: FrameTag,
    pub serial: u64,
    pub direction: Direction,
}

#[derive(Debug)]
pub struct VisibleInk(Arc<Item>);
impl VisibleInk {
    pub fn id(&self) -> Id {
        self.0.id
    }
    pub fn z(&self) -> i64 {
        self.0.z
    }
    pub fn stroke(&self) -> &Stroke {
        self.0.stroke().expect("only validated ink in a frame")
    }
}
#[derive(Debug)]
pub struct Frame {
    pub tag: FrameTag,
    pub paper: Look,
    pub ink: Vec<VisibleInk>,
    pub samples: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameIssue {
    Size,
    Geometry,
    Scope,
    Pending,
    SaveBlocked,
    Density,
    Unsupported(Id),
    Unlocatable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TryError {
    NotReady,
    Full,
    Busy,
    ContactActive,
    NoContact,
    WrongPhase,
    Stale,
    Disconnected,
    Exhausted,
    Frame(FrameIssue),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputError {
    State(TryError),
    View(ViewError),
    EditorRange,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiftResult {
    Held,
    DiscardRequired,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    Stale,
    Busy,
    Editor(EditError),
    Protocol,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SavePhase {
    Adopted,
    Pending,
    Durable,
    Refused,
    Uncertain,
    Rejected(Reject),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InkReceipt {
    pub key: ContactKey,
    pub phase: SavePhase,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HistoryReceipt {
    pub key: HistoryKey,
    pub phase: SavePhase,
}
#[derive(Debug)]
pub struct Status {
    pub save: SaveStatus,
    pub ink: Option<InkReceipt>,
    pub history: Option<HistoryReceipt>,
    pub can_undo: bool,
    pub can_redo: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Opened {
    pub scope: Scope,
    pub created: bool,
    pub recovered_stroke: bool,
    pub kept_draft: bool,
}
#[derive(Debug)]
pub enum OpenIssue {
    File(sqlite::Error),
    NoPage,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quit {
    Clean,
    NeedsOwner,
}
#[derive(Debug)]
pub enum Update {
    Idle,
    Open(Result<Opened, OpenIssue>),
    FrameReady(FrameTag),
    FrameRejected(FrameTag, FrameIssue),
    StaleFrame(FrameTag),
    Reserved(ContactKey, Result<(), Reject>),
    Discarded(ContactKey, Result<(), Reject>),
    Ink(InkReceipt),
    History(HistoryKey, Result<bool, Reject>),
    Status(Status),
    Backup(BackupOutcome),
    Quit(Quit),
    Disconnected,
    Protocol,
}

type Escrow = Arc<LiftSlot>;
const OPEN: u8 = 0;
const SEALED_EMPTY: u8 = 1;
const PUBLISHED: u8 = 2;

// Only the event side writes the tentative payload. The atomic state—not OnceLock initialization—
// is the publication decision. The owner never waits on or reads tentative data; acquire on the
// Published state is the only route to a recovery payload. Both terminal states are immutable.
#[derive(Default)]
struct LiftSlot {
    state: AtomicU8,
    tentative: OnceLock<Arc<Stroke>>,
}
impl LiftSlot {
    fn publish(&self, stroke: Arc<Stroke>) -> bool {
        if self.sealed_empty() {
            return false;
        }
        self.tentative
            .set(stroke)
            .expect("one whole lift per drawing phase");
        self.commit_publication()
    }
    fn commit_publication(&self) -> bool {
        self.state
            .compare_exchange(OPEN, PUBLISHED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    /// Seal if no whole lift won publication. False means the owner must retain the whole lift.
    fn seal_empty(&self) -> bool {
        match self
            .state
            .compare_exchange(OPEN, SEALED_EMPTY, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) | Err(SEALED_EMPTY) => true,
            Err(_) => false,
        }
    }
    fn sealed_empty(&self) -> bool {
        self.state.load(Ordering::Acquire) == SEALED_EMPTY
    }
    fn whole(&self) -> Option<&Stroke> {
        if self.state.load(Ordering::Acquire) == PUBLISHED {
            self.tentative.get().map(Arc::as_ref)
        } else {
            None
        }
    }
}
struct Reservation {
    token: ContactToken,
    escrow: Escrow,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Frame(FrameTag),
    Reserve(ContactKey),
    Discard(ContactKey),
    Adopt(ContactKey),
    History(HistoryKey),
    Status,
    Backup,
    Close,
    Handoff,
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Request {
    serial: u64,
    kind: Kind,
    now: i64,
}
enum ResultBody {
    Frame(Result<Frame, FrameIssue>),
    Reserve(Result<Reservation, Reject>),
    Discard(Result<(), Reject>),
    Adopt(SavePhase),
    History(Result<bool, Reject>),
    Status(Status),
    Backup(BackupOutcome),
    Quit(Quit),
}
enum Reply {
    Open(Result<Opened, OpenIssue>),
    Answer(Request, ResultBody),
}

#[derive(Default)]
struct Signals {
    now: AtomicI64,
    flush: AtomicBool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrontPhase {
    Ready,
    Drawing,
    Invalid,
    Discard,
    Held,
    Adopted,
    Failed,
}
struct FrontContact {
    key: ContactKey,
    loan: Reservation,
    phase: FrontPhase,
    unpublished: Option<Arc<Stroke>>,
}

/// Event-side handle. Preserve the last frame on a pending, rejected, or stale response.
#[must_use = "keep the event handle or hand it off to the supervisor"]
pub struct Bridge {
    tx: SyncSender<Request>,
    rx: Receiver<Reply>,
    signals: Arc<Signals>,
    opening: bool,
    failed: bool,
    quitting: bool,
    scope: Option<Scope>,
    next: u64,
    generation: u64,
    pending: Option<Request>,
    wanted: Option<FrameTag>,
    ready_frame: Option<FrameTag>,
    presented: Option<FrameTag>,
    frame: Option<Frame>,
    view: Option<DemoView>,
    contact: Option<FrontContact>,
    history: Option<HistoryKey>,
}

/// Start off the event thread. Only the spawned owner opens or calls the editor. The path is not a
/// volume-safety decision: a future launcher must select an app-owned local library independently.
pub fn launch(path: PathBuf, now: i64) -> io::Result<(Bridge, Supervisor)> {
    launch_with(path, now, || {})
}

fn launch_with(
    path: PathBuf,
    now: i64,
    before_work: impl FnMut() + Send + 'static,
) -> io::Result<(Bridge, Supervisor)> {
    let (tx, owner_rx) = mpsc::sync_channel(MAILBOX);
    let (owner_tx, rx) = mpsc::sync_channel(MAILBOX);
    let signals = Arc::new(Signals::default());
    signals.now.store(now, Ordering::Relaxed);
    let shared = signals.clone();
    let owner = thread::Builder::new()
        .name("nightink-demo-owner".into())
        .spawn(move || run_owner(path, now, owner_rx, owner_tx, &shared, before_work))?;
    Ok((
        Bridge {
            tx,
            rx,
            signals,
            opening: true,
            failed: false,
            quitting: false,
            scope: None,
            next: 1,
            generation: 0,
            pending: None,
            wanted: None,
            ready_frame: None,
            presented: None,
            frame: None,
            view: None,
            contact: None,
            history: None,
        },
        Supervisor(owner),
    ))
}

impl Bridge {
    pub fn scope(&self) -> Option<Scope> {
        self.scope
    }
    pub fn frame(&self) -> Option<&Frame> {
        self.frame.as_ref()
    }
    pub fn draft(&self) -> Option<Draft<'_>> {
        self.view.as_ref()?.draft()
    }
    /// Original whole lift, separate from the durable frame. Its presence does not imply adoption.
    pub fn held_ink(&self) -> Option<(ContactKey, &Stroke)> {
        let c = self.contact.as_ref()?;
        Some((c.key, c.loan.escrow.whole()?))
    }

    /// Volatile caller-side custody if the owner sealed while finish was producing a whole lift.
    /// Unlike `held_ink`, this cannot be adopted and never changes the owner's final report.
    pub fn unpublished_ink(&self) -> Option<(ContactKey, &Stroke)> {
        let c = self.contact.as_ref()?;
        Some((c.key, c.unpublished.as_deref()?))
    }

    /// Coalesced fake/monotonic clock and optional barrier request. Accepted work drains even
    /// with a full command/reply lane or a newer offer that has not been adopted.
    pub fn drive(&self, now: i64, flush: bool) {
        self.signals.now.fetch_max(now, Ordering::Release);
        if flush {
            self.signals.flush.store(true, Ordering::Release);
        }
    }

    /// Select a viewport without queuing a request or dropping prior pixels. `ContactActive`
    /// means no selection took place: defer the viewport change and keep the existing gesture.
    /// `Busy` similarly leaves an already-queued history request ordered against its old frame.
    /// Otherwise the old edit permission is revoked, even for an invalid/exhausted selection.
    pub fn want_view(&mut self, spec: ViewSpec) -> Result<FrameTag, TryError> {
        let scope = self.ready()?;
        if self.contact.is_some() || self.pending.is_some_and(|r| matches!(r.kind, Kind::Reserve(_))) {
            return Err(TryError::ContactActive);
        }
        if self.pending.is_some_and(|r| matches!(r.kind, Kind::History(_))) {
            return Err(TryError::Busy);
        }
        self.invalidate_view();
        self.view = None;
        visible_rect(spec).map_err(TryError::Frame)?;
        self.generation = self.generation.checked_add(1).ok_or(TryError::Exhausted)?;
        let tag = FrameTag {
            scope,
            generation: self.generation,
            spec,
        };
        self.view = Some(DemoView::new(spec.viewport));
        self.wanted = Some(tag);
        Ok(tag)
    }

    /// An active or in-flight reservation owns its presented frame; this rejection does not
    /// invalidate it. If the caller changes what is displayed anyway, it must cancel the gesture.
    pub fn try_snapshot(&mut self, now: i64) -> Result<(), TryError> {
        self.ready()?;
        if self.contact.is_some() || self.pending.is_some_and(|r| matches!(r.kind, Kind::Reserve(_))) {
            return Err(TryError::ContactActive);
        }
        let wanted = self.wanted.ok_or(TryError::NotReady)?;
        self.send(Kind::Frame(wanted), now)?;
        self.ready_frame = None;
        self.presented = None;
        Ok(())
    }

    /// The future renderer calls this only after displaying this exact frame successfully.
    pub fn mark_presented(&mut self, tag: FrameTag) -> Result<(), TryError> {
        self.ready()?;
        if !self.is_ready_frame(tag) {
            return Err(TryError::Stale);
        }
        self.presented = Some(tag);
        Ok(())
    }

    pub fn try_reserve(&mut self, frame: FrameTag, occurrence: u64, now: i64) -> Result<ContactKey, TryError> {
        self.ready()?;
        if self.contact.is_some() || self.history.is_some() {
            return Err(TryError::Busy);
        }
        if !self.is_presented(frame) {
            return Err(TryError::Stale);
        }
        let key = ContactKey {
            frame,
            occurrence,
            serial: self.next,
        };
        self.send(Kind::Reserve(key), now)?;
        Ok(key)
    }

    pub fn begin(&mut self, point: ViewSample, buttons: PenButtons, now_ms: f64) -> Result<Progress, InputError> {
        self.ready().map_err(InputError::State)?;
        let c = self
            .contact
            .as_ref()
            .ok_or(InputError::State(TryError::NoContact))?;
        if c.phase != FrontPhase::Ready {
            return Err(InputError::State(TryError::WrongPhase));
        }
        if c.loan.escrow.sealed_empty() {
            return Err(InputError::State(TryError::Disconnected));
        }
        let frame = c.key.frame;
        let proven = self.is_presented(frame)
            && self
                .view
                .as_ref()
                .is_some_and(|v| v.viewport() == frame.spec.viewport);
        let c = self.contact.as_mut().expect("checked contact");
        if !proven {
            c.phase = FrontPhase::Discard;
            return Err(InputError::State(TryError::Stale));
        }
        let view = self.view.as_mut().expect("checked viewport");
        match view.begin(point, buttons, now_ms) {
            Ok(result) => {
                c.phase = FrontPhase::Drawing;
                guard_sample(view, c, result)
            }
            Err(error) => {
                // The first sample is part of the only occurrence. Even a begin error with
                // no active DemoView must retire this reservation, never accept a suffix.
                c.phase = FrontPhase::Discard;
                Err(InputError::View(error))
            }
        }
    }

    pub fn update(
        &mut self,
        point: ViewSample,
        buttons: PenButtons,
        now_ms: f64,
    ) -> Result<Progress, InputError> {
        self.ready().map_err(InputError::State)?;
        let c = self
            .contact
            .as_mut()
            .ok_or(InputError::State(TryError::NoContact))?;
        if c.phase == FrontPhase::Invalid {
            return Err(InputError::EditorRange);
        }
        if c.phase != FrontPhase::Drawing {
            return Err(InputError::State(TryError::WrongPhase));
        }
        let view = self.view.as_mut().ok_or(InputError::State(TryError::NotReady))?;
        let result = view.update(point, buttons, now_ms).map_err(InputError::View)?;
        guard_sample(view, c, result)
    }

    /// Only the reviewed viewport's successful whole lift can initialize the escrow. A blocked or
    /// unsupported contact requires explicit cancellation; no prefix is ever offered.
    pub fn finish(&mut self, buttons: PenButtons, now_ms: f64) -> Result<LiftResult, InputError> {
        self.ready().map_err(InputError::State)?;
        let c = self
            .contact
            .as_mut()
            .ok_or(InputError::State(TryError::NoContact))?;
        if c.phase == FrontPhase::Invalid {
            return Err(InputError::EditorRange);
        }
        if c.phase != FrontPhase::Drawing {
            return Err(InputError::State(TryError::WrongPhase));
        }
        if c.loan.escrow.sealed_empty() {
            return Err(InputError::State(TryError::Disconnected));
        }
        let view = self.view.as_mut().ok_or(InputError::State(TryError::NotReady))?;
        match view.finish(buttons, now_ms).map_err(InputError::View)? {
            Lift::Finished(stroke) => {
                let stroke = Arc::new(stroke);
                if c.loan.escrow.publish(stroke.clone()) {
                    c.phase = FrontPhase::Held;
                    Ok(LiftResult::Held)
                } else {
                    // Sealing won after the viewport finished. This remains the caller's full
                    // volatile payload, not a held offer or a mutation of final recovery.
                    c.unpublished = Some(stroke);
                    c.phase = FrontPhase::Failed;
                    Err(InputError::State(TryError::Disconnected))
                }
            }
            Lift::Unsupported(_) => {
                c.phase = FrontPhase::Discard;
                Ok(LiftResult::DiscardRequired)
            }
        }
    }

    pub fn try_cancel(&mut self, now: i64) -> Result<(), TryError> {
        self.ready()?;
        let c = self.contact.as_mut().ok_or(TryError::NoContact)?;
        match c.phase {
            FrontPhase::Drawing | FrontPhase::Invalid => {
                self.view
                    .as_mut()
                    .ok_or(TryError::NotReady)?
                    .cancel()
                    .map_err(|_| TryError::WrongPhase)?;
            }
            FrontPhase::Ready | FrontPhase::Discard => {}
            _ => return Err(TryError::WrongPhase),
        }
        c.phase = FrontPhase::Discard;
        let key = c.key;
        self.send(Kind::Discard(key), now)
    }

    /// Revoke permission for a later reservation/history action without cancelling or changing
    /// custody of an existing contact. A desktop paint dispatcher uses this on geometry loss.
    pub fn revoke_presentation(&mut self) {
        self.presented = None;
    }

    /// Transfer the whole output of a trusted external DemoView that routed this exact live
    /// reservation. The dispatcher must settle native contact and paint vetoes first. This is
    /// not a replay API: only one Ready token can publish, and only before the owner seals it.
    /// A caller retaining its Arc keeps the exact input on any pre-publication rejection.
    pub fn publish_captured_lift(&mut self, key: ContactKey, stroke: Arc<Stroke>) -> Result<(), InputError> {
        self.ready().map_err(InputError::State)?;
        let c = self
            .contact
            .as_mut()
            .filter(|c| c.key == key)
            .ok_or(InputError::State(TryError::Stale))?;
        if c.phase != FrontPhase::Ready {
            return Err(InputError::State(TryError::WrongPhase));
        }
        if stroke.highlighter
            || stroke.samples.is_empty()
            || stroke.samples.len() > MAX_DRAFT_SAMPLES
            || !(stroke.width_pt > 0.0 && stroke.width_pt <= crate::editor::MAX_WIDTH)
            || !stroke.samples.iter().all(|p| {
                p.x.abs() <= MAX_COORD && p.y.abs() <= MAX_COORD && (0.0..=1.0).contains(&p.p)
            })
        {
            c.phase = FrontPhase::Discard;
            return Err(InputError::EditorRange);
        }
        if c.loan.escrow.publish(stroke.clone()) {
            c.phase = FrontPhase::Held;
            Ok(())
        } else {
            // Exactly the same atomic publication vs. sealing as the built-in viewport. A
            // losing complete candidate can belong only to the frontend, never to recovery.
            c.unpublished = Some(stroke);
            c.phase = FrontPhase::Failed;
            Err(InputError::State(TryError::Disconnected))
        }
    }

    pub fn try_adopt(&mut self, now: i64) -> Result<(), TryError> {
        let c = self.contact.as_ref().ok_or(TryError::NoContact)?;
        if c.phase != FrontPhase::Held {
            return Err(TryError::WrongPhase);
        }
        let key = c.key;
        self.send(Kind::Adopt(key), now)?;
        self.invalidate_view();
        Ok(())
    }

    pub fn try_history(&mut self, direction: Direction, now: i64) -> Result<HistoryKey, TryError> {
        self.ready()?;
        if self.contact.is_some() || self.history.is_some() {
            return Err(TryError::Busy);
        }
        let frame = self
            .presented
            .filter(|&tag| self.is_presented(tag))
            .ok_or(TryError::Stale)?;
        let key = HistoryKey {
            frame,
            serial: self.next,
            direction,
        };
        self.send(Kind::History(key), now)?;
        self.history = Some(key);
        self.invalidate_view();
        Ok(key)
    }

    /// Poll the original editor's state. This is separate from adoption and from drive(); only
    /// a matching Durable receipt settles a saved operation before the next gesture.
    pub fn try_status(&mut self, now: i64) -> Result<(), TryError> {
        self.send(Kind::Status, now)
    }
    pub fn try_backup(&mut self, now: i64) -> Result<(), TryError> {
        self.send(Kind::Backup, now)
    }
    pub fn try_close(&mut self, now: i64) -> Result<(), TryError> {
        if self
            .contact
            .as_ref()
            .is_some_and(|c| !matches!(c.phase, FrontPhase::Adopted | FrontPhase::Failed))
        {
            return Err(TryError::ContactActive);
        }
        self.send(Kind::Close, now)?;
        self.quitting = true;
        Ok(())
    }
    /// Transfer the real owner (and its escrow) to the supervisor without claiming a clean quit.
    /// Dropping the event handle also leaves the editor and escrow with the supervisor.
    pub fn try_handoff(&mut self, now: i64) -> Result<(), TryError> {
        self.send(Kind::Handoff, now)?;
        self.quitting = true;
        Ok(())
    }

    /// Receive at most one result. Match both the request and its per-operation ticket before
    /// advancing state. Unexpected replies cannot retire a completed stroke or replace a frame.
    pub fn poll(&mut self) -> Update {
        if self.failed {
            return Update::Disconnected;
        }
        match self.rx.try_recv() {
            Err(TryRecvError::Empty) => Update::Idle,
            Err(TryRecvError::Disconnected) => {
                self.failed = true;
                Update::Disconnected
            }
            Ok(Reply::Open(result)) if self.opening => {
                self.opening = false;
                self.scope = result.as_ref().ok().map(|o| o.scope);
                Update::Open(result)
            }
            Ok(Reply::Answer(request, body)) if self.pending == Some(request) => {
                self.pending = None;
                self.apply_reply(request.kind, body)
            }
            Ok(_) => self.protocol(),
        }
    }

    fn apply_reply(&mut self, kind: Kind, body: ResultBody) -> Update {
        match (kind, body) {
            (Kind::Frame(tag), ResultBody::Frame(result)) => {
                if result.as_ref().is_ok_and(|f| f.tag != tag) {
                    return self.protocol();
                }
                if self.wanted != Some(tag) {
                    return Update::StaleFrame(tag);
                }
                match result {
                    Ok(frame) => {
                        self.frame = Some(frame);
                        self.ready_frame = Some(tag);
                        Update::FrameReady(tag)
                    }
                    Err(issue) => Update::FrameRejected(tag, issue),
                }
            }
            (Kind::Reserve(key), ResultBody::Reserve(result)) => {
                if result
                    .as_ref()
                    .is_ok_and(|r| r.token.page() != key.frame.scope.page || r.token.contact() != key.serial)
                {
                    return self.protocol();
                }
                Update::Reserved(
                    key,
                    result.map(|loan| {
                        self.contact = Some(FrontContact {
                            key,
                            loan,
                            phase: FrontPhase::Ready,
                            unpublished: None,
                        })
                    }),
                )
            }
            (Kind::Discard(key), ResultBody::Discard(result)) => {
                if self
                    .contact
                    .as_ref()
                    .is_none_or(|c| c.key != key || c.phase != FrontPhase::Discard)
                {
                    return self.protocol();
                }
                if result.is_ok() {
                    self.contact = None;
                    self.invalidate_view();
                }
                Update::Discarded(key, result)
            }
            (
                Kind::Adopt(key),
                ResultBody::Adopt(phase @ (SavePhase::Adopted | SavePhase::Rejected(_) | SavePhase::Uncertain)),
            ) => {
                let Some(c) = self
                    .contact
                    .as_mut()
                    .filter(|c| c.key == key && c.phase == FrontPhase::Held)
                else {
                    return self.protocol();
                };
                c.phase = if phase == SavePhase::Adopted {
                    FrontPhase::Adopted
                } else {
                    FrontPhase::Failed
                };
                Update::Ink(InkReceipt { key, phase })
            }
            (Kind::History(key), ResultBody::History(result)) if self.history == Some(key) => {
                if result != Ok(true) {
                    self.history = None;
                }
                Update::History(key, result)
            }
            (Kind::Status, ResultBody::Status(mut status)) => {
                // An old terminal receipt can stay in the owner until the next reservation. It
                // never becomes a receipt for a new contact or history command.
                status.ink = status.ink.filter(|a| {
                    self.contact
                        .as_ref()
                        .is_some_and(|c| c.key == a.key && c.phase == FrontPhase::Adopted)
                });
                if let Some(ack) = status.ink {
                    match ack.phase {
                        SavePhase::Durable => {
                            let token = self.contact.as_ref().map(|c| c.loan.token);
                            if !verified_save(&status.save)
                                || !status
                                    .save
                                    .contact
                                    .is_some_and(|c| Some(c.token) == token && c.phase == ContactPhase::Durable)
                            {
                                return self.protocol();
                            }
                            self.contact = None;
                        }
                        SavePhase::Refused | SavePhase::Uncertain | SavePhase::Rejected(_) => {
                            if let Some(c) = self.contact.as_mut() {
                                c.phase = FrontPhase::Failed;
                            }
                        }
                        _ => {}
                    }
                }
                status.history = status.history.filter(|a| self.history == Some(a.key));
                if status.history.is_some_and(|a| a.phase == SavePhase::Durable) {
                    if !verified_save(&status.save) {
                        return self.protocol();
                    }
                    self.history = None;
                }
                let shown = self.presented.is_some_and(|tag| self.is_presented(tag));
                status.can_undo &= shown;
                status.can_redo &= shown;
                Update::Status(status)
            }
            (Kind::Backup, ResultBody::Backup(outcome)) => Update::Backup(outcome),
            (Kind::Close | Kind::Handoff, ResultBody::Quit(quit)) => Update::Quit(quit),
            _ => self.protocol(),
        }
    }

    fn protocol(&mut self) -> Update {
        self.failed = true;
        Update::Protocol
    }
    fn is_ready_frame(&self, tag: FrameTag) -> bool {
        self.wanted == Some(tag)
            && self.ready_frame == Some(tag)
            && self.frame.as_ref().map(|f| f.tag) == Some(tag)
    }
    fn is_presented(&self, tag: FrameTag) -> bool {
        self.presented == Some(tag) && self.is_ready_frame(tag)
    }

    fn invalidate_view(&mut self) {
        self.wanted = None;
        self.ready_frame = None;
        self.presented = None;
    }
    fn ready(&self) -> Result<Scope, TryError> {
        if self.failed || self.quitting {
            return Err(TryError::Disconnected);
        }
        self.scope.ok_or(TryError::NotReady)
    }
    fn send(&mut self, kind: Kind, now: i64) -> Result<(), TryError> {
        self.ready()?;
        if self.pending.is_some() {
            return Err(TryError::Full);
        }
        let next = self.next.checked_add(1).ok_or(TryError::Exhausted)?;
        let request = Request {
            serial: self.next,
            kind,
            now,
        };
        match self.tx.try_send(request) {
            Ok(()) => {
                self.pending = Some(request);
                self.next = next;
                Ok(())
            }
            Err(TrySendError::Full(_)) => Err(TryError::Full),
            Err(TrySendError::Disconnected(_)) => {
                self.failed = true;
                Err(TryError::Disconnected)
            }
        }
    }
}

fn guard_sample(view: &DemoView, c: &mut FrontContact, result: Progress) -> Result<Progress, InputError> {
    if matches!(result, Progress::Draft)
        && view
            .draft()
            .and_then(|d| d.stroke.samples.last())
            .is_some_and(|p| p.x.abs() > MAX_COORD || p.y.abs() > MAX_COORD)
    {
        c.phase = FrontPhase::Invalid;
        return Err(InputError::EditorRange);
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitCause {
    RequestedClose,
    Handoff,
    EndpointLost,
    Protocol,
    OwnerPanicked,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Custody {
    Unadopted,
    Editor,
    Uncertain,
}

/// Still points to the exact original lift, if one was completed. A reservation without a lift
/// is volatile; its original editor token is available for explicit discard by the custodian.
pub struct RecoveryContact {
    pub key: ContactKey,
    pub token: ContactToken,
    pub custody: Custody,
    escrow: Escrow,
}
impl RecoveryContact {
    pub fn whole(&self) -> Option<&Stroke> {
        self.escrow.whole()
    }
}

#[must_use = "retain any live editor or exact recovery until it has been resolved"]
pub enum OwnerExit {
    OpenFailed(OpenIssue),
    Closed {
        cause: ExitCause,
        recovery: Recovery,
        contact: Option<RecoveryContact>,
    },
    Live {
        cause: ExitCause,
        editor: Box<Editor>,
        contact: Option<RecoveryContact>,
    },
}

/// Keep in a non-event-thread custodian. Drop never joins; to retain custody, explicitly collect
/// the result. A process kill/OOM, or deliberately abandoning this handle, is not a recovery spool.
#[must_use = "collect the owner result off the event thread; dropping detaches the owner"]
pub struct Supervisor(JoinHandle<OwnerExit>);
impl Supervisor {
    pub fn is_finished(&self) -> bool {
        self.0.is_finished()
    }
    /// May block. Never call on the event thread. Do not treat a join error as a clean quit.
    pub fn join(self) -> thread::Result<OwnerExit> {
        self.0.join()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LeaseState {
    Reserved,
    Adopted,
    Rejected(Reject),
    Uncertain,
}
struct Lease {
    key: ContactKey,
    token: ContactToken,
    escrow: Escrow,
    state: LeaseState,
}
impl Lease {
    fn recover(self, panicked: bool) -> RecoveryContact {
        // Seal before the live editor or the final report can be observed by the supervisor.
        self.escrow.seal_empty();
        let custody = if panicked {
            Custody::Uncertain
        } else {
            match self.state {
                LeaseState::Reserved | LeaseState::Rejected(_) => Custody::Unadopted,
                LeaseState::Adopted => Custody::Editor,
                LeaseState::Uncertain => Custody::Uncertain,
            }
        };
        RecoveryContact {
            key: self.key,
            token: self.token,
            custody,
            escrow: self.escrow,
        }
    }
}
struct Live {
    editor: Editor,
    scope: Scope,
    current_frame: Option<FrameTag>,
    lease: Option<Lease>,
    history: Option<HistoryReceipt>,
}
struct Stop {
    cause: ExitCause,
    request: Option<Request>,
    now: i64,
}

fn run_owner(
    path: PathBuf,
    now: i64,
    rx: Receiver<Request>,
    tx: SyncSender<Reply>,
    signals: &Signals,
    mut before_work: impl FnMut(),
) -> OwnerExit {
    let mut editor = match Editor::open(&path, now) {
        Ok(editor) => editor,
        Err(error) => {
            let _ = tx.try_send(Reply::Open(Err(OpenIssue::File(error.clone()))));
            return OwnerExit::OpenFailed(OpenIssue::File(error));
        }
    };
    let Some(page) = editor.page_id() else {
        let _ = tx.try_send(Reply::Open(Err(OpenIssue::NoPage)));
        return OwnerExit::Live {
            cause: ExitCause::Protocol,
            editor: Box::new(editor),
            contact: None,
        };
    };
    editor.flush(now); // make the starter a real page before the first frame; never on the event side
    let scope = Scope {
        opening: editor.opening_session(),
        page,
    };
    let opened = editor.opened();
    let info = Opened {
        scope,
        created: opened.created,
        recovered_stroke: opened.recovered_stroke,
        kept_draft: opened.kept_draft.is_some(),
    };
    let mut live = Live {
        editor,
        scope,
        current_frame: None,
        lease: None,
        history: None,
    };
    let stop = match tx.try_send(Reply::Open(Ok(info))) {
        Ok(()) => catch_unwind(AssertUnwindSafe(|| {
            owner_loop(&mut live, now, &rx, &tx, signals, &mut before_work)
        }))
        .unwrap_or(Stop {
            cause: ExitCause::OwnerPanicked,
            request: None,
            now,
        }),
        Err(_) => Stop {
            cause: ExitCause::EndpointLost,
            request: None,
            now,
        },
    };
    let Live { editor, lease, .. } = live;
    let contact = lease.map(|l| l.recover(stop.cause == ExitCause::OwnerPanicked));
    if stop.cause != ExitCause::RequestedClose {
        if let Some(request) = stop.request {
            let _ = tx.try_send(Reply::Answer(request, ResultBody::Quit(Quit::NeedsOwner)));
        }
        return OwnerExit::Live {
            cause: stop.cause,
            editor: Box::new(editor),
            contact,
        };
    }
    let (exit, quit) = finish_owner(editor, contact, stop.now, Editor::close);
    if let Some(request) = stop.request {
        let _ = tx.try_send(Reply::Answer(request, ResultBody::Quit(quit)));
    }
    exit
}

fn finish_owner(
    editor: Editor,
    contact: Option<RecoveryContact>,
    now: i64,
    close: impl FnOnce(Editor, i64) -> CloseOutcome,
) -> (OwnerExit, Quit) {
    // Consuming Editor::close cannot return a live owner after an unexpected unwind. Keep a
    // bounded copy of its last exact, unverified ink intents solely for that fatal case.
    let fallback = editor.ink_close_fallback();
    let cause = ExitCause::RequestedClose;
    match catch_unwind(AssertUnwindSafe(|| close(editor, now))) {
        Ok(CloseOutcome::StillOpen { editor, .. }) => (
            OwnerExit::Live {
                cause,
                editor,
                contact,
            },
            Quit::NeedsOwner,
        ),
        Ok(CloseOutcome::Closed(recovery)) => {
            // Return one custody record: omit the escrow witness only if the original editor
            // settled this exact token or returned its whole canonical operation.
            let contact = contact.filter(|c| {
                !recovery_accounts_for(&recovery, c) && (c.whole().is_some() || c.custody != Custody::Unadopted)
            });
            let quit = if recovery.clean() && contact.is_none() {
                Quit::Clean
            } else {
                Quit::NeedsOwner
            };
            (
                OwnerExit::Closed {
                    cause,
                    recovery,
                    contact,
                },
                quit,
            )
        }
        Err(_) => {
            let contact = contact.filter(|c| !recovery_accounts_for(&fallback, c));
            (
                OwnerExit::Closed {
                    cause: ExitCause::OwnerPanicked,
                    recovery: fallback,
                    contact,
                },
                Quit::NeedsOwner,
            )
        }
    }
}

fn recovery_accounts_for(recovery: &Recovery, contact: &RecoveryContact) -> bool {
    if contact.custody != Custody::Editor {
        return false;
    }
    let Some(status) = recovery.contact.filter(|r| r.token == contact.token) else {
        return false;
    };
    if status.phase == ContactPhase::Durable {
        return true;
    }
    let Some(whole) = contact.whole() else {
        return false;
    };
    let canonical = Item::ink(contact.token.id(), contact.token.z(), whole.clone());
    recovery
        .waiting
        .iter()
        .chain(&recovery.uncertain)
        .chain(&recovery.held)
        .chain(recovery.refused.iter().map(|r| &r.op))
        .any(|op| {
            matches!(op, crate::store::Op::PutItem { page, item }
                if *page == contact.token.page() && item.as_ref() == &canonical)
        })
}

fn owner_loop(
    live: &mut Live,
    mut now: i64,
    rx: &Receiver<Request>,
    tx: &SyncSender<Reply>,
    signals: &Signals,
    before_work: &mut impl FnMut(),
) -> Stop {
    let mut serial = 0;
    loop {
        let clock = signals.now.load(Ordering::Acquire).max(now);
        if signals.flush.swap(false, Ordering::AcqRel) {
            live.editor.flush(clock);
        } else if clock > now {
            live.editor.tick(clock);
        }
        now = clock;
        let request = match rx.recv_timeout(OWNER_IDLE) {
            Ok(request) => request,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Stop {
                    cause: ExitCause::EndpointLost,
                    request: None,
                    now,
                }
            }
        };
        if request.serial <= serial {
            return Stop {
                cause: ExitCause::Protocol,
                request: None,
                now,
            };
        }
        serial = request.serial;
        now = now.max(request.now);
        before_work();
        let result = match request.kind {
            Kind::Close => {
                return Stop {
                    cause: ExitCause::RequestedClose,
                    request: Some(request),
                    now,
                }
            }
            Kind::Handoff => {
                return Stop {
                    cause: ExitCause::Handoff,
                    request: Some(request),
                    now,
                }
            }
            Kind::Frame(tag) => ResultBody::Frame(live.frame(tag, now)),
            Kind::Reserve(key) => ResultBody::Reserve(live.reserve(key, now)),
            Kind::Discard(key) => ResultBody::Discard(live.discard(key)),
            Kind::Adopt(key) => ResultBody::Adopt(live.adopt(key, now)),
            Kind::History(key) => ResultBody::History(live.history(key, now)),
            Kind::Status => ResultBody::Status(live.status(now)),
            Kind::Backup => ResultBody::Backup(live.editor.backup_if_due(now)),
        };
        match tx.try_send(Reply::Answer(request, result)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                return Stop {
                    cause: ExitCause::Protocol,
                    request: None,
                    now,
                }
            }
            Err(TrySendError::Disconnected(_)) => {
                return Stop {
                    cause: ExitCause::EndpointLost,
                    request: None,
                    now,
                }
            }
        }
    }
}

impl Live {
    fn same_scope(&self, scope: Scope) -> bool {
        scope == self.scope && self.editor.page_id() == Some(scope.page)
    }
    fn frame(&mut self, tag: FrameTag, now: i64) -> Result<Frame, FrameIssue> {
        if self
            .lease
            .as_ref()
            .is_some_and(|l| l.state == LeaseState::Reserved)
        {
            return Err(FrameIssue::Pending);
        }
        self.current_frame = None;
        let status = self.editor.tick(now);
        if !self.same_scope(tag.scope) {
            return Err(FrameIssue::Scope);
        }
        if status.repair_required || status.blocked.is_some() || status.read_error.is_some() {
            return Err(FrameIssue::SaveBlocked);
        }
        if status.waiting_ops != 0
            || status.unverified_ink != 0
            || status
                .contact
                .is_some_and(|c| matches!(c.phase, ContactPhase::Held | ContactPhase::Pending))
        {
            return Err(FrameIssue::Pending);
        }
        let frame = query_frame(&self.editor, tag)?;
        self.current_frame = Some(tag);
        Ok(frame)
    }
    fn reserve(&mut self, key: ContactKey, now: i64) -> Result<Reservation, Reject> {
        if !self.same_scope(key.frame.scope) || self.current_frame != Some(key.frame) {
            return Err(Reject::Stale);
        }
        let status = self.status(now);
        if !self.same_scope(key.frame.scope) {
            return Err(Reject::Stale);
        }
        if status.history.is_some_and(|h| h.phase != SavePhase::Durable) {
            return Err(Reject::Busy);
        }
        if self.lease.is_some() && !status.ink.is_some_and(|r| r.phase == SavePhase::Durable) {
            return Err(Reject::Busy);
        }
        let token = self
            .editor
            .reserve_contact(key.serial, now)
            .map_err(Reject::Editor)?;
        let escrow = Arc::new(LiftSlot::default());
        self.lease = Some(Lease {
            key,
            token,
            escrow: escrow.clone(),
            state: LeaseState::Reserved,
        });
        self.history = None;
        Ok(Reservation { token, escrow })
    }
    fn discard(&mut self, key: ContactKey) -> Result<(), Reject> {
        let lease = self
            .lease
            .as_ref()
            .filter(|l| l.key == key)
            .ok_or(Reject::Stale)?;
        if lease.state != LeaseState::Reserved || !lease.escrow.seal_empty() {
            return Err(Reject::Busy);
        }
        // Explicit volatile cancellation belongs to its original token even after a page reload.
        self.editor.discard_contact(lease.token).map_err(Reject::Editor)?;
        self.lease = None;
        self.current_frame = None;
        Ok(())
    }
    fn adopt(&mut self, key: ContactKey, now: i64) -> SavePhase {
        let scope_ok = self.same_scope(key.frame.scope) && self.current_frame == Some(key.frame);
        let Some(lease) = self.lease.as_mut().filter(|l| l.key == key) else {
            return SavePhase::Rejected(Reject::Stale);
        };
        if lease.state != LeaseState::Reserved {
            return SavePhase::Rejected(Reject::Busy);
        }
        let Some(whole) = lease.escrow.whole() else {
            return SavePhase::Rejected(Reject::Protocol);
        };
        let rejected = if !scope_ok {
            Reject::Stale
        } else {
            // Exactly one attempt for this reservation. Editor owns and quantizes the whole lift;
            // the escrow remains a witness, not a second write queue or a replay authority.
            match self.editor.accept_stroke(lease.token, whole.clone(), now) {
                Ok(receipt) if receipt.token == lease.token => {
                    lease.state = LeaseState::Adopted;
                    self.current_frame = None;
                    return SavePhase::Adopted;
                }
                Ok(_) => {
                    lease.state = LeaseState::Uncertain;
                    return SavePhase::Uncertain;
                }
                Err(error) => Reject::Editor(error.error),
            }
        };
        self.current_frame = None;
        if self.editor.discard_contact(lease.token).is_err() {
            lease.state = LeaseState::Uncertain;
            SavePhase::Uncertain
        } else {
            lease.state = LeaseState::Rejected(rejected);
            SavePhase::Rejected(rejected)
        }
    }
    fn history(&mut self, key: HistoryKey, now: i64) -> Result<bool, Reject> {
        if !self.same_scope(key.frame.scope) || self.current_frame != Some(key.frame) {
            return Err(Reject::Stale);
        }
        let status = self.status(now);
        if !self.same_scope(key.frame.scope) || self.current_frame != Some(key.frame) {
            return Err(Reject::Stale);
        }
        if status.ink.is_some_and(|r| r.phase != SavePhase::Durable)
            || self
                .lease
                .as_ref()
                .is_some_and(|l| l.state == LeaseState::Reserved)
            || status.history.is_some_and(|h| h.phase != SavePhase::Durable)
        {
            return Err(Reject::Busy);
        }
        self.current_frame = None;
        let applied = match key.direction {
            Direction::Undo => self.editor.undo(now),
            Direction::Redo => self.editor.redo(now),
        }
        .map_err(Reject::Editor)?;
        self.lease = None;
        self.history = applied.then_some(HistoryReceipt {
            key,
            phase: SavePhase::Pending,
        });
        Ok(applied)
    }
    fn status(&mut self, now: i64) -> Status {
        let save = self.editor.tick(now);
        let ink = self.lease.as_ref().and_then(|lease| {
            let phase = match lease.state {
                LeaseState::Reserved => return None,
                LeaseState::Rejected(rejected) => SavePhase::Rejected(rejected),
                LeaseState::Uncertain => SavePhase::Uncertain,
                LeaseState::Adopted => match save.contact.filter(|r| r.token == lease.token).map(|r| r.phase) {
                    Some(ContactPhase::Durable) => SavePhase::Durable,
                    Some(ContactPhase::Held | ContactPhase::Pending) => SavePhase::Pending,
                    Some(ContactPhase::Refused) => SavePhase::Refused,
                    _ => SavePhase::Uncertain,
                },
            };
            Some(InkReceipt {
                key: lease.key,
                phase,
            })
        });
        if let Some(history) = self.history.as_mut().filter(|h| h.phase == SavePhase::Pending) {
            if save.repair_required {
                history.phase = SavePhase::Refused;
            } else if save.read_error.is_some() || !self.editor.writer_available() {
                history.phase = SavePhase::Uncertain;
            } else if verified_save(&save) {
                history.phase = SavePhase::Durable;
            }
        }
        let settled = verified_save(&save)
            && ink.is_none_or(|a| a.phase == SavePhase::Durable)
            && self.history.is_none_or(|a| a.phase == SavePhase::Durable);
        Status {
            save,
            ink,
            history: self.history,
            can_undo: settled && self.editor.can_undo(),
            can_redo: settled && self.editor.can_redo(),
        }
    }
}

fn verified_save(save: &SaveStatus) -> bool {
    save.waiting_ops == 0
        && save.unverified_ink == 0
        && !save.repair_required
        && save.blocked.is_none()
        && save.read_error.is_none()
}

fn visible_rect(spec: ViewSpec) -> Result<Rect, FrameIssue> {
    if !(1..=MAX_VIEW_SIDE).contains(&spec.width) || !(1..=MAX_VIEW_SIDE).contains(&spec.height) {
        return Err(FrameIssue::Size);
    }
    let a = spec
        .viewport
        .to_page(-PAD_VIEW_UNITS, -PAD_VIEW_UNITS)
        .map_err(|_| FrameIssue::Geometry)?;
    let b = spec
        .viewport
        .to_page(
            f64::from(spec.width) + PAD_VIEW_UNITS,
            f64::from(spec.height) + PAD_VIEW_UNITS,
        )
        .map_err(|_| FrameIssue::Geometry)?;
    // One point of extra index padding covers f32 rounding at large offsets as well as a
    // subpixel edge. Stored bounds already include the pressure-dependent pen radius.
    Ok(Rect::new(a, b).grow(1.0))
}

fn query_frame(editor: &Editor, tag: FrameTag) -> Result<Frame, FrameIssue> {
    let rect = visible_rect(tag.spec)?;
    let page = editor.loaded_current_page().ok_or(FrameIssue::Pending)?;
    let paper = *editor.paper().ok_or(FrameIssue::Scope)?.look();
    let mut out = Frame {
        tag,
        paper,
        ink: Vec::new(),
        samples: 0,
    };
    for (index, item) in page
        .view_candidates(rect)
        .ok_or(FrameIssue::Unlocatable)?
        .enumerate()
    {
        if index == MAX_INDEX_VISITS {
            return Err(FrameIssue::Density);
        }
        if !item.bounds.intersects(&rect) {
            continue;
        }
        let stroke = item.stroke().ok_or(FrameIssue::Unsupported(item.id))?;
        if stroke.samples.len() > MAX_VISIBLE_STROKE_SAMPLES
            || out.ink.len() == MAX_VISIBLE_STROKES
            || out.samples + stroke.samples.len() > MAX_VISIBLE_SAMPLES
        {
            return Err(FrameIssue::Density);
        }
        if !(stroke.width_pt > 0.0 && stroke.width_pt <= crate::editor::MAX_WIDTH)
            || stroke.samples.is_empty()
            || !stroke
                .samples
                .iter()
                .all(|p| p.x.abs() <= MAX_COORD && p.y.abs() <= MAX_COORD && (0.0..=1.0).contains(&p.p))
            || !item.bounds.contains(&ink_bounds(stroke))
        {
            return Err(FrameIssue::Unsupported(item.id));
        }
        out.samples += stroke.samples.len();
        out.ink.push(VisibleInk(item.clone()));
    }
    out.ink.sort_unstable_by_key(|i| (i.z(), i.id()));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "nightink-owner-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&p).unwrap();
            Self(p)
        }
        fn file(&self) -> PathBuf {
            self.0.join("demo.db")
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    type Gate = (Bridge, Supervisor, Receiver<()>, mpsc::Sender<()>);
    fn delay(path: &Path, command: u32, panic_after: bool) -> Gate {
        let (entered_tx, entered) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        let mut count = 0;
        let (mut bridge, owner) = launch_with(path.to_owned(), 0, move || {
            count += 1;
            if count == command {
                entered_tx.send(()).unwrap();
                resume_rx.recv_timeout(Duration::from_secs(8)).unwrap();
                if panic_after {
                    panic!("synthetic owner failure before executing a queued command");
                }
            }
        })
        .unwrap();
        assert!(matches!(event(&mut bridge), Update::Open(Ok(_))));
        (bridge, owner, entered, resume)
    }
    fn event(b: &mut Bridge) -> Update {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match b.poll() {
                Update::Idle => {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(1));
                }
                r => return r,
            }
        }
    }
    fn spec(y: f64) -> ViewSpec {
        ViewSpec {
            viewport: Viewport::new(1.0, y).unwrap(),
            width: 120,
            height: 100,
        }
    }
    fn present(b: &mut Bridge) -> FrameTag {
        let tag = b.want_view(spec(0.0)).unwrap();
        b.try_snapshot(0).unwrap();
        assert!(matches!(event(b), Update::FrameReady(t) if t == tag));
        b.mark_presented(tag).unwrap();
        tag
    }
    fn offer(b: &mut Bridge) -> (ContactKey, Stroke) {
        let tag = present(b);
        let key = b.try_reserve(tag, 23, 1).unwrap();
        assert_eq!(
            b.want_view(spec(500.0)),
            Err(TryError::ContactActive),
            "reservation is on the old viewport"
        );
        assert!(matches!(event(b), Update::Reserved(k, Ok(())) if k == key));
        b.begin(
            ViewSample {
                x: 25.3,
                y: 29.5,
                pressure: 0.62,
            },
            PenButtons::default(),
            1.0,
        )
        .unwrap();
        assert_eq!(b.finish(PenButtons::default(), 2.0).unwrap(), LiftResult::Held);
        (key, b.held_ink().unwrap().1.clone())
    }

    fn externally_captured(tag: FrameTag) -> Arc<Stroke> {
        let mut view = DemoView::new(tag.spec.viewport);
        let point = |x, y| ViewSample { x, y, pressure: 0.51 };
        view.begin(point(12.5, 23.0), PenButtons::default(), 1.0).unwrap();
        view.update(point(20.0, 27.1), PenButtons::default(), 2.0).unwrap();
        let Lift::Finished(whole) = view.finish(PenButtons::default(), 3.0).unwrap() else { panic!("expected whole lift") };
        Arc::new(whole)
    }

    #[test]
    fn captured_lift_rejects_wrong_key_and_never_admits_a_suffix_after_bad_whole_input() {
        let t = Temp::new();
        let (mut bridge, owner) = launch(t.file(), 0).unwrap();
        assert!(matches!(event(&mut bridge), Update::Open(Ok(_))));
        let tag = present(&mut bridge);
        bridge.revoke_presentation();
        assert_eq!(bridge.try_reserve(tag, 23, 1), Err(TryError::Stale));
        assert_eq!(bridge.try_history(Direction::Undo, 1), Err(TryError::Stale));
        bridge.mark_presented(tag).unwrap();
        let mut stale = bridge.try_reserve(tag, 23, 1).unwrap();
        assert!(matches!(event(&mut bridge), Update::Reserved(k, Ok(())) if k == stale));
        let actual = stale;
        stale.occurrence += 1;
        let exact = externally_captured(tag);
        assert_eq!(bridge.publish_captured_lift(stale, exact.clone()), Err(InputError::State(TryError::Stale)));
        let mut bad = (*exact).clone();
        bad.samples[1].x = f32::INFINITY;
        assert_eq!(bridge.publish_captured_lift(actual, Arc::new(bad)), Err(InputError::EditorRange));
        assert_eq!(bridge.publish_captured_lift(actual, exact), Err(InputError::State(TryError::WrongPhase)));
        assert!(bridge.held_ink().is_none() && bridge.unpublished_ink().is_none());
        bridge.try_cancel(3).unwrap();
        assert!(matches!(event(&mut bridge), Update::Discarded(k, Ok(())) if k == actual));
        assert_eq!(bridge.try_reserve(tag, 24, 4), Err(TryError::Stale));
        bridge.try_close(5).unwrap();
        assert!(matches!(event(&mut bridge), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, .. } if recovery.clean()));
    }

    #[test]
    fn captured_lift_atomic_owner_loss_keeps_exact_payload_on_the_winning_side_only() {
        for publish_first in [false, true] {
            let t = Temp::new();
            let (mut bridge, owner, entered, resume) = delay(&t.file(), 3, true);
            let tag = present(&mut bridge);
            let key = bridge.try_reserve(tag, 23, 1).unwrap();
            assert!(matches!(event(&mut bridge), Update::Reserved(k, Ok(())) if k == key));
            let exact = externally_captured(tag);
            bridge.revoke_presentation(); // Does not cancel custody of a previously reserved occurrence.
            bridge.try_status(2).unwrap();
            entered.recv_timeout(Duration::from_secs(3)).unwrap();
            if publish_first {
                bridge.publish_captured_lift(key, exact.clone()).unwrap();
                assert_eq!(bridge.try_adopt(5), Err(TryError::Full));
                assert_eq!(bridge.publish_captured_lift(key, exact.clone()), Err(InputError::State(TryError::WrongPhase)));
            }
            resume.send(()).unwrap();
            let OwnerExit::Live { cause: ExitCause::OwnerPanicked, mut editor, contact: Some(contact) } = owner.join().unwrap()
                else { panic!("original owner was lost") };
            assert_eq!(contact.key, key);
            if publish_first {
                assert_eq!(contact.whole(), Some(exact.as_ref()));
                assert!(bridge.unpublished_ink().is_none());
            } else {
                // The event side deliberately has not polled the disconnected mailbox.
                assert_eq!(bridge.publish_captured_lift(key, exact.clone()), Err(InputError::State(TryError::Disconnected)));
                assert_eq!(bridge.unpublished_ink(), Some((key, exact.as_ref())));
                assert!(bridge.held_ink().is_none() && contact.whole().is_none());
            }
            assert!(editor.ink().is_empty());
            editor.discard_contact(contact.token).unwrap();
            assert!(matches!(editor.close(7), CloseOutcome::Closed(r) if r.clean()));
        }
    }

    #[test]
    fn delayed_snapshot_never_blocks_or_replaces_a_newer_generation() {
        let t = Temp::new();
        let (mut b, owner, entered, resume) = delay(&t.file(), 2, false);
        let old = present(&mut b);
        let stale = b.want_view(spec(400.0)).unwrap();
        b.try_snapshot(1).unwrap();
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        let wanted = b.want_view(spec(900.0)).unwrap();
        assert_eq!(b.try_snapshot(2), Err(TryError::Full));
        assert!(matches!(b.poll(), Update::Idle));
        assert_eq!(b.frame().unwrap().tag, old);
        assert_eq!(b.try_reserve(old, 24, 2), Err(TryError::Stale));
        resume.send(()).unwrap();
        assert!(matches!(event(&mut b), Update::StaleFrame(t) if t == stale));
        assert_eq!(b.frame().unwrap().tag, old);
        b.try_snapshot(2).unwrap();
        assert!(matches!(event(&mut b), Update::FrameReady(t) if t == wanted));
        assert_eq!(
            b.try_reserve(wanted, 24, 2),
            Err(TryError::Stale),
            "ready is not presented"
        );
        b.mark_presented(wanted).unwrap();
        b.try_close(3).unwrap();
        assert!(matches!(event(&mut b), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, .. } if recovery.clean()));
    }

    #[test]
    fn independent_drain_proves_adopted_ink_even_with_an_unread_full_reply_lane() {
        let t = Temp::new();
        let (mut b, owner, entered, resume) = delay(&t.file(), 3, false);
        let (key, whole) = offer(&mut b);
        b.try_adopt(2).unwrap();
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(b.try_status(3), Err(TryError::Full));
        assert_eq!(b.held_ink(), Some((key, &whole)));
        b.drive(603, true);
        // Keep the real result lane alive but never read its single Adopted reply. Neither a
        // status command nor an explicit close can be the source of the following live proof.
        let (_, dummy_rx) = mpsc::sync_channel(1);
        let unread = std::mem::replace(&mut b.rx, dummy_rx);
        drop(b);
        resume.send(()).unwrap();
        let OwnerExit::Live {
            cause: ExitCause::EndpointLost,
            editor,
            contact: Some(contact),
        } = owner.join().unwrap()
        else {
            panic!("live owner expected")
        };
        assert_eq!(contact.key, key);
        assert_eq!(contact.custody, Custody::Editor);
        assert_eq!(editor.status().contact.unwrap().phase, ContactPhase::Durable);
        assert!(matches!(
            unread.try_recv(),
            Ok(Reply::Answer(_, ResultBody::Adopt(SavePhase::Adopted)))
        ));
        assert!(matches!(editor.close(604), CloseOutcome::Closed(r) if r.clean()));
    }

    #[test]
    fn close_unwind_retains_exact_unverified_history_intent() {
        let t = Temp::new();
        let path = t.file();
        let mut editor = Editor::open(&path, 0).unwrap();
        let token = editor.reserve_contact(2, 0).unwrap();
        let stroke = Stroke {
            color: [123, 241, 130],
            width_pt: 2.0,
            highlighter: false,
            samples: vec![crate::ink::Sample {
                x: 25.3,
                y: 29.5,
                p: 0.62,
            }],
        };
        let item = Item::ink(token.id(), token.z(), stroke.clone());
        editor.accept_stroke(token, stroke, 1).unwrap();
        assert_eq!(editor.flush(1).unverified_ink, 0);
        assert!(editor.undo(2).unwrap());
        assert_eq!(editor.flush(2).unverified_ink, 0);
        sqlite::Db::open_existing(&path)
            .unwrap()
            .exec(
                "CREATE TRIGGER stop_redo BEFORE INSERT ON item \
            BEGIN SELECT RAISE(ABORT,'still waiting'); END;",
            )
            .unwrap();
        assert!(editor.redo(3).unwrap());
        assert_eq!(editor.flush(3).waiting_ops, 1);
        let (exit, quit) = finish_owner(editor, None, 4, |_, _| {
            panic!("synthetic failure during consuming close")
        });
        assert_eq!(quit, Quit::NeedsOwner);
        let OwnerExit::Closed {
            cause: ExitCause::OwnerPanicked,
            recovery,
            ..
        } = exit
        else {
            panic!("fallback custody expected")
        };
        assert!(
            matches!(recovery.uncertain.as_slice(), [crate::store::Op::PutItem { page, item: got }] if *page == token.page() && got.as_ref() == &item)
        );
        assert!(!recovery.clean());
    }

    #[test]
    fn durable_claim_with_the_right_key_but_without_store_proof_is_rejected() {
        let t = Temp::new();
        let (mut b, owner, entered, resume) = delay(&t.file(), 4, false);
        let (key, whole) = offer(&mut b);
        b.try_adopt(2).unwrap();
        assert!(
            matches!(event(&mut b), Update::Ink(InkReceipt { key: k, phase: SavePhase::Adopted }) if k == key)
        );
        b.try_status(3).unwrap();
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        let (inject, fake) = mpsc::sync_channel(1);
        let unread = std::mem::replace(&mut b.rx, fake);
        let invalid = Status {
            save: SaveStatus {
                waiting_ops: 0,
                waiting_bytes: 0,
                unverified_ink: 0,
                repair_required: false,
                retained_refusals: 0,
                last_refusal: None,
                history_reset: false,
                blocked: None,
                contact: None,
                read_error: None,
            },
            ink: Some(InkReceipt {
                key,
                phase: SavePhase::Durable,
            }),
            history: None,
            can_undo: false,
            can_redo: false,
        };
        inject
            .try_send(Reply::Answer(b.pending.unwrap(), ResultBody::Status(invalid)))
            .unwrap();
        assert!(matches!(b.poll(), Update::Protocol));
        assert_eq!(b.held_ink(), Some((key, &whole)));
        drop(b);
        resume.send(()).unwrap();
        let OwnerExit::Live {
            cause: ExitCause::EndpointLost,
            editor,
            contact: Some(contact),
        } = owner.join().unwrap()
        else {
            panic!("real owner required after bad reply")
        };
        assert_eq!(contact.whole(), Some(&whole));
        assert!(matches!(editor.close(4), CloseOutcome::Closed(r) if r.clean()));
        drop(unread);
    }

    #[test]
    fn wrong_ack_cannot_retire_escrow_and_owner_failure_returns_it() {
        let t = Temp::new();
        let (mut b, owner, entered, resume) = delay(&t.file(), 3, true);
        let (key, whole) = offer(&mut b);
        b.try_adopt(2).unwrap();
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        let (inject, fake) = mpsc::sync_channel(1);
        let live_reply = std::mem::replace(&mut b.rx, fake);
        let mut wrong = b.pending.unwrap();
        wrong.kind = Kind::Adopt(ContactKey {
            occurrence: key.occurrence + 1,
            ..key
        });
        inject
            .try_send(Reply::Answer(wrong, ResultBody::Adopt(SavePhase::Durable)))
            .unwrap();
        assert!(matches!(b.poll(), Update::Protocol));
        assert_eq!(b.held_ink(), Some((key, &whole)));
        resume.send(()).unwrap();
        let OwnerExit::Live {
            cause: ExitCause::OwnerPanicked,
            mut editor,
            contact: Some(contact),
        } = owner.join().unwrap()
        else {
            panic!("failed owner must leave editor and escrow reachable")
        };
        assert_eq!(
            (contact.key, contact.custody, contact.whole()),
            (key, Custody::Uncertain, Some(&whole))
        );
        assert_eq!(editor.status().contact.unwrap().phase, ContactPhase::Preview);
        editor.discard_contact(contact.token).unwrap();
        assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));
        drop(live_reply);
    }

    #[test]
    fn review_invalid_selection_retires_an_older_inflight_frame() {
        let t = Temp::new();
        let (mut b, owner, entered, resume) = delay(&t.file(), 2, false);
        let old = present(&mut b);
        let old_request = b.want_view(spec(230.0)).unwrap();
        b.try_snapshot(1).unwrap();
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        let invalid = ViewSpec {
            width: MAX_VIEW_SIDE + 1,
            ..spec(500.0)
        };
        assert_eq!(b.want_view(invalid), Err(TryError::Frame(FrameIssue::Size)));
        assert_eq!(b.frame().unwrap().tag, old);
        resume.send(()).unwrap();
        let reply = event(&mut b);
        assert!(
            matches!(reply, Update::StaleFrame(t) if t == old_request),
            "older in-flight reply must be stale: {reply:?}"
        );
        assert_eq!(b.frame().unwrap().tag, old);
        assert_eq!(b.mark_presented(old), Err(TryError::Stale));
        assert_eq!(b.try_reserve(old_request, 41, 2), Err(TryError::Stale));
        let fresh = present(&mut b);
        assert!(fresh.generation > old_request.generation);
        b.try_close(3).unwrap();
        assert!(matches!(event(&mut b), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, .. } if recovery.clean()));
    }

    #[test]
    fn review_generation_exhaustion_revokes_the_last_presentation() {
        let t = Temp::new();
        let (mut b, owner) = launch(t.file(), 0).unwrap();
        assert!(matches!(event(&mut b), Update::Open(Ok(_))));
        b.generation = u64::MAX - 1;
        let last = present(&mut b);
        assert_eq!(last.generation, u64::MAX);
        assert_eq!(b.want_view(spec(20.0)), Err(TryError::Exhausted));
        assert_eq!(b.frame().unwrap().tag, last);
        assert_eq!(b.try_reserve(last, 24, 1), Err(TryError::Stale));
        b.try_close(2).unwrap();
        assert!(matches!(event(&mut b), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, .. } if recovery.clean()));
    }

    #[test]
    fn review_owner_resolution_seals_a_drawing_endpoint_even_before_it_polls() {
        let t = Temp::new();
        let path = t.file();
        let (mut b, owner, entered, resume) = delay(&path, 3, true);
        let tag = present(&mut b);
        let key = b.try_reserve(tag, 23, 1).unwrap();
        assert!(matches!(event(&mut b), Update::Reserved(k, Ok(())) if k == key));
        b.begin(
            ViewSample {
                x: 25.3,
                y: 29.5,
                pressure: 0.62,
            },
            PenButtons::default(),
            1.0,
        )
        .unwrap();
        b.update(
            ViewSample {
                x: 28.0,
                y: 35.0,
                pressure: 0.41,
            },
            PenButtons::default(),
            2.0,
        )
        .unwrap();
        b.try_status(2).unwrap();
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        resume.send(()).unwrap();
        let OwnerExit::Live {
            cause: ExitCause::OwnerPanicked,
            mut editor,
            contact: Some(contact),
        } = owner.join().unwrap()
        else {
            panic!("expected live recovery custodian")
        };
        assert_eq!(contact.key, key);
        assert!(contact.whole().is_none());
        editor.discard_contact(contact.token).unwrap();
        assert!(matches!(editor.close(4), CloseOutcome::Closed(r) if r.clean()));
        // No b.poll() here: finality must already be established on the owner side.
        let finished = b.finish(PenButtons::default(), 3.0);
        let db = sqlite::Db::open_existing(&path).unwrap();
        let rows = db.int("SELECT count(*) FROM item", &[]).unwrap();
        assert_eq!(rows, Some(0));
        assert_eq!(
            finished,
            Err(InputError::State(TryError::Disconnected)),
            "late finish mutated recovery={:?}, disk rows={rows:?}",
            contact.whole()
        );
        assert!(contact.whole().is_none() && b.held_ink().is_none());
    }

    #[test]
    fn review_a_whole_lift_published_first_survives_owner_failure_exactly() {
        let t = Temp::new();
        let (mut b, owner, entered, resume) = delay(&t.file(), 3, true);
        let tag = present(&mut b);
        let key = b.try_reserve(tag, 23, 1).unwrap();
        assert!(matches!(event(&mut b), Update::Reserved(k, Ok(())) if k == key));
        b.begin(
            ViewSample {
                x: 25.3,
                y: 29.5,
                pressure: 0.62,
            },
            PenButtons::default(),
            1.0,
        )
        .unwrap();
        b.update(
            ViewSample {
                x: 28.0,
                y: 35.0,
                pressure: 0.41,
            },
            PenButtons::default(),
            2.0,
        )
        .unwrap();
        b.try_status(2).unwrap();
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(b.finish(PenButtons::default(), 3.0), Ok(LiftResult::Held));
        let whole = b.held_ink().unwrap().1.clone();
        assert_eq!(whole.samples.len(), 2);
        assert_eq!(b.try_adopt(3), Err(TryError::Full));
        resume.send(()).unwrap();
        let OwnerExit::Live {
            cause: ExitCause::OwnerPanicked,
            mut editor,
            contact: Some(contact),
        } = owner.join().unwrap()
        else {
            panic!("expected live recovery custodian")
        };
        assert_eq!((contact.key, contact.whole()), (key, Some(&whole)));
        editor.discard_contact(contact.token).unwrap();
        assert!(matches!(editor.close(4), CloseOutcome::Closed(r) if r.clean()));
        assert_eq!(contact.whole(), Some(&whole));
    }

    #[test]
    fn review_seal_can_win_while_whole_data_is_tentatively_staged() {
        let slot = Arc::new(LiftSlot::default());
        let (staged, hear_staged) = mpsc::channel();
        let (resume, wait_resume) = mpsc::channel();
        let event_slot = slot.clone();
        let whole = Arc::new(Stroke {
            color: [29, 71, 133],
            width_pt: 2.0,
            highlighter: false,
            samples: vec![
                crate::ink::Sample {
                    x: 1.0,
                    y: 2.0,
                    p: 0.6,
                },
                crate::ink::Sample {
                    x: 4.0,
                    y: 7.0,
                    p: 0.4,
                },
            ],
        });
        let event_whole = whole.clone();
        let publisher = thread::spawn(move || {
            event_slot.tentative.set(event_whole.clone()).unwrap();
            staged.send(()).unwrap();
            wait_resume.recv_timeout(Duration::from_secs(3)).unwrap();
            (event_slot.commit_publication(), event_whole)
        });
        hear_staged.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(slot.whole().is_none(), "tentative data is never recovery data");
        assert!(slot.seal_empty());
        assert!(slot.whole().is_none());
        resume.send(()).unwrap();
        let (published, still_owned_by_caller) = publisher.join().unwrap();
        assert!(!published && slot.whole().is_none());
        assert_eq!(
            still_owned_by_caller, whole,
            "the losing publisher still has the full stroke"
        );
        let next = LiftSlot::default();
        assert!(next.publish(whole.clone()));
        assert!(!next.seal_empty());
        assert_eq!(next.whole(), Some(whole.as_ref()));
    }

    #[test]
    fn review_endpoint_drop_seals_an_unfinished_reservation() {
        let t = Temp::new();
        let (mut b, owner) = launch(t.file(), 0).unwrap();
        assert!(matches!(event(&mut b), Update::Open(Ok(_))));
        let tag = present(&mut b);
        let key = b.try_reserve(tag, 23, 1).unwrap();
        assert_eq!(
            b.try_snapshot(1),
            Err(TryError::ContactActive),
            "pending reservation owns the presentation"
        );
        assert!(matches!(event(&mut b), Update::Reserved(k, Ok(())) if k == key));
        b.begin(
            ViewSample {
                x: 25.3,
                y: 29.5,
                pressure: 0.62,
            },
            PenButtons::default(),
            1.0,
        )
        .unwrap();
        let slot = b.contact.as_ref().unwrap().loan.escrow.clone();
        drop(b);
        let OwnerExit::Live {
            cause: ExitCause::EndpointLost,
            mut editor,
            contact: Some(contact),
        } = owner.join().unwrap()
        else {
            panic!("expected a live recovery owner")
        };
        assert_eq!(contact.key, key);
        assert!(slot.sealed_empty() && contact.whole().is_none());
        editor.discard_contact(contact.token).unwrap();
        assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));
    }

    #[test]
    fn review_begin_rechecks_the_exact_presented_lease() {
        let t = Temp::new();
        let (mut b, owner) = launch(t.file(), 0).unwrap();
        assert!(matches!(event(&mut b), Update::Open(Ok(_))));
        let tag = present(&mut b);
        let key = b.try_reserve(tag, 23, 1).unwrap();
        assert!(matches!(event(&mut b), Update::Reserved(k, Ok(())) if k == key));
        b.presented = None; // inject missing proof while keeping the wanted frame and token
        let point = ViewSample {
            x: 25.3,
            y: 29.5,
            pressure: 0.62,
        };
        assert_eq!(
            b.begin(point, PenButtons::default(), 1.0),
            Err(InputError::State(TryError::Stale))
        );
        b.mark_presented(tag).unwrap();
        assert_eq!(
            b.begin(point, PenButtons::default(), 2.0),
            Err(InputError::State(TryError::WrongPhase))
        );
        b.try_cancel(3).unwrap();
        assert!(matches!(event(&mut b), Update::Discarded(k, Ok(())) if k == key));
        b.try_close(4).unwrap();
        assert!(matches!(event(&mut b), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, .. } if recovery.clean()));
    }

    #[test]
    fn review_owner_rejects_stale_or_rejected_frame_history_even_without_frontend() {
        let t = Temp::new();
        let path = t.file();
        let mut editor = Editor::open(&path, 0).unwrap();
        let token = editor.reserve_contact(2, 0).unwrap();
        let ink = Stroke {
            color: [123, 241, 130],
            width_pt: 2.0,
            highlighter: false,
            samples: vec![crate::ink::Sample {
                x: 25.3,
                y: 29.5,
                p: 0.62,
            }],
        };
        editor.accept_stroke(token, ink, 1).unwrap();
        assert_eq!(editor.flush(1).unverified_ink, 0);
        let scope = Scope {
            opening: editor.opening_session(),
            page: token.page(),
        };
        let valid = FrameTag {
            scope,
            generation: 1,
            spec: spec(0.0),
        };
        let mut live = Live {
            editor,
            scope,
            current_frame: None,
            lease: None,
            history: None,
        };
        assert!(live.frame(valid, 2).is_ok());
        let mut key = HistoryKey {
            frame: FrameTag {
                generation: 0,
                ..valid
            },
            serial: 3,
            direction: Direction::Undo,
        };
        assert_eq!(live.history(key, 3), Err(Reject::Stale));
        key.frame = FrameTag {
            scope: Scope {
                opening: scope.opening + 1,
                ..scope
            },
            ..valid
        };
        assert_eq!(live.history(key, 4), Err(Reject::Stale));
        let bad = FrameTag {
            generation: 2,
            spec: ViewSpec {
                width: MAX_VIEW_SIDE + 1,
                ..valid.spec
            },
            ..valid
        };
        assert!(matches!(live.frame(bad, 5), Err(FrameIssue::Size)));
        key.frame = valid;
        assert_eq!(live.history(key, 5), Err(Reject::Stale));
        let db = sqlite::Db::open_existing(&path).unwrap();
        assert_eq!(db.int("SELECT count(*) FROM item", &[]).unwrap(), Some(1));
        let fresh = FrameTag {
            generation: 3,
            ..valid
        };
        assert!(live.frame(fresh, 6).is_ok());
        key.frame = fresh;
        assert_eq!(live.history(key, 7), Ok(true));
        assert_eq!(live.editor.flush(8).unverified_ink, 0);
        assert_eq!(db.int("SELECT count(*) FROM item", &[]).unwrap(), Some(0));
        assert!(matches!(live.editor.close(9), CloseOutcome::Closed(r) if r.clean()));
    }
}
