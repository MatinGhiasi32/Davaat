//! Portable event/owner seam for the single-page demo. No window, devices, or renderer.
//!
//! Keep [`Supervisor`] outside the event loop until shutdown is accounted for. The event side
//! uses one request and one reply slot, plus a coalesced clock/drain signal independent of them.
//! A PDF snapshot request has its own reply channel and one extra command slot.
//! Nothing here joins on the event side. A valid lift is published exactly once into the owner's
//! reservation before an adoption request is needed; even dropping the event side cannot drop a
//! completed lift. A quit is clean only after both an explicit close and a clean owner outcome.
//! Drive the clock and poll status separately from input. Until an adopted lift or history change
//! is proved, do not present a fresh frame or reserve the next contact; the owner may report Busy
//! or Pending while the old frame remains valid for display. This is deliberately not the older
//! desktop shell's promise to show adopted-but-unverified ink in a committed snapshot.

use crate::demo_view::{GuidePlanner, GuideTicket, PageGuides};
use crate::demo_view::{
    DemoView, Draft, Error as ViewError, Lift, Progress, ViewSample, Viewport, MAX_DRAFT_SAMPLES,
};
use crate::editor::{
    BackupOutcome, CloseOutcome, ContactPhase, ContactToken, EditError, Editor, Recovery, SaveStatus, MAX_COORD,
};
use crate::demo_presets::PenPalette;
use crate::ink::{radius, Stroke};
use crate::image_asset::{Picture, PlacedImage};
use crate::library::{LibraryAction, LibraryError, LibraryKind, LibraryQuery, LibraryReceipt, LibrarySnapshot, Placement};
use crate::model::{ink_bounds, quantize, Change, Id, Item, Kind as NodeKind, Lines, Look, Rect, WritingStart};
use crate::page_edit::PageEdit;
use crate::page::{band_of, bands_for, Page, PaperChoice, TALL_BAND};
use crate::sqlite;
use crate::tool::PenButtons;
use std::collections::BTreeMap;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

mod paste_view;

/// The IDs and optional reveal are one result, owned by a single matching history reply.
#[derive(Debug, Default, PartialEq)]
pub struct PageEditResult {
    pub text: Option<Arc<Item>>,
    pub changed: bool,
    pub ids: Vec<Id>,
    pub reveal: Option<PasteLanding>,
    pub selection: Option<crate::demo_view::Selection>,
    pub selected_ink: SelectedInk,
}

/// The menu must describe the entire group, even after scrolling part of it away.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SelectedInk {
    #[default]
    Pictures,
    Solid([u8; 3]),
    Mixed,
}
impl SelectedInk {
    pub fn from_colors(mut colors: impl Iterator<Item = [u8; 3]>) -> Self {
        let Some(first) = colors.next() else { return Self::Pictures };
        if colors.all(|c| c == first) { Self::Solid(first) } else { Self::Mixed }
    }
}

/// Only this exact submitted canvas was preflighted for the checked view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PasteLanding {
    pub submitted: ViewSpec,
    pub point: (f32, f32),
    pub checked: Viewport,
}

pub const MAX_VISIBLE_STROKES: usize = 8192;
pub const MAX_VISIBLE_SAMPLES: usize = 524_288; // 64 samples per stroke at the stroke ceiling
pub const MAX_VISIBLE_STROKE_SAMPLES: usize = MAX_DRAFT_SAMPLES;
pub const MAX_VIEW_SIDE: u32 = 8192;
const MAX_INDEX_VISITS: usize = 32_768;
const PAD_VIEW_UNITS: f64 = 2.0;
pub const MAX_DEMO_STROKE_WIDTH_PT: f32 = 256.0;
const MAILBOX: usize = 1;
const OWNER_IDLE: Duration = Duration::from_millis(10);

/// Unique for this editor opening, even for the same path or the same page ID after reopen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub opening: u64,
    pub page: Id,
    /// A page revisited during the same opening has a new activation.
    pub activation: u64,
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
pub enum PageSetup {
    Left,
    Right,
    Infinite,
}
impl PageSetup {
    pub fn current(start: WritingStart) -> Self {
        if start.infinite() { Self::Infinite } else if start.right() { Self::Right } else { Self::Left }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    SetPageDate { before: Option<crate::model::PageMinute>, after: Option<crate::model::PageMinute> },
    Undo,
    Redo,
    CyclePaper,
    CycleSpacing,
    /// Effective DPI of the painted canvas (not the current zoom).
    SwitchStart(u32),
    SetSetup(PageSetup, u32),
    SetPaper(PaperChoice),
    Background([u8; 3]),
    Distance(u16),
    UseForNewPages,
    Paste,
    PageEdit,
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

    /// Display only. Run the actual erase planner on a scratch index of visible ink
    /// within reach of this gesture. Never send these temporary IDs to the editor.
    pub fn preview_erase(base: &[Self], edit: PageEdit) -> Option<Arc<[Self]>> {
        let PageEdit::Erase { path, radius_pt, .. } = &edit else { return None };
        let area = path.iter().fold(Rect::EMPTY, |r, &p| r.union(&Rect::new(p, p))).grow(*radius_pt);
        let mut scratch = Page::default();
        let mut ink = Vec::with_capacity(base.len());
        let mut next = 0;
        let mut candidates = Vec::new();
        for item in base {
            next = next.max(item.id());
            if item.0.bounds.intersects(&area) {
                candidates.push(scratch.change(item.id(), Some(item.0.clone())));
            } else {
                ink.push(VisibleInk(item.0.clone()));
            }
        }
        scratch.apply(&candidates);
        edit.plan(&mut scratch, &[], || { next = next.saturating_add(1); next }).ok()?;
        if ink.len() + scratch.items.len() > MAX_VISIBLE_STROKES { return None; }
        ink.extend(scratch.items.into_values().map(VisibleInk));
        ink.sort_unstable_by_key(|i| (i.z(), i.id()));
        Some(ink.into())
    }
}
#[derive(Default, Debug, Clone, Copy)]
pub struct PaperHints {
    pub has_manual_cuts: bool,
    pub used_for_new_pages: bool,
    pub faint_ink: bool,
}

#[derive(Debug)]
pub struct Frame {
    pub paper_hints: PaperHints,
    pub tag: FrameTag,
    pub paper: Look,
    pub ink: Vec<VisibleInk>,
    pub images: Vec<PlacedImage>,
    pub text_boxes: Vec<Arc<Item>>,
    /// A shared-budget retry uses the same saved layout when opening a box.
    pub legacy_text: bool,
    pub samples: usize,
    index_visits: usize,
    guides: Option<GuideTicket>,
    page_name: String,
    heading: Option<crate::model::PageHeading>,
    lowest: Option<Arc<Item>>,
    pub scroll_min: (f64, f64),
    outside: Option<Arc<Item>>,
    /// Horizontal bounds of writing and pictures in the unpadded vertical viewport.
    pub width_span: Option<(f32, f32)>,
}
impl Frame {
    pub fn heading(&self) -> Option<&crate::model::PageHeading> { self.heading.as_ref() }
    pub fn edit_min(&self) -> (f64, f64) {
        self.paper.start.edit_min(self.scroll_min, self.heading().and_then(|h| h.top_pt))
    }

    /// Top should find an actual mark, not a potentially empty corner formed by
    /// two different items. Inspect one bounded stroke only on that command.
    pub fn first_outside(&self) -> Option<(f32, f32)> {
        let item = self.outside.as_ref()?;
        let (x, y) = match &item.body {
            _ if crate::page_edit::text::Document::read(item).is_some() => (item.bounds.x0, item.bounds.y0),
            crate::model::Body::Image { rect, .. } => (rect.x0, rect.y0),
            crate::model::Body::Ink(s) if s.samples.len() <= MAX_VISIBLE_STROKE_SAMPLES => {
                let top = self.scroll_min.1 < 0.;
                let edge = |p: &crate::ink::Sample| (if top { p.y } else { p.x }) - radius(s, p.p);
                let p = s.samples.iter().min_by(|a, b| edge(a).total_cmp(&edge(b)))?;
                (p.x, p.y)
            }
            _ => return None,
        };
        (x.is_finite() && y.is_finite()).then_some((x, y))
    }

    /// Constant-time hint for the picture button, not permission to export.
    pub fn has_content(&self) -> bool { self.lowest.is_some() }

    /// Include off-screen content. Aim at the actual low point even on a wide diagonal.
    pub fn last_writing(&self) -> Option<(f32, f32)> {
        let item = self.lowest.as_ref()?;
        let (x, y) = match &item.body {
            _ if crate::page_edit::text::Document::read(item).is_some() => (item.bounds.center().0, item.bounds.y1),
            crate::model::Body::Image { rect, .. } => (rect.center().0, rect.y1),
            crate::model::Body::Ink(s) if s.samples.len() <= MAX_VISIBLE_STROKE_SAMPLES => {
                s.samples.iter().map(|p| (p.x, p.y + radius(s, p.p)))
                    .max_by(|a, b| a.1.total_cmp(&b.1))?
            }
            _ => return None,
        };
        (x.is_finite() && y.is_finite()).then_some((x, y))
    }

    /// Only offer shape controls for an exact, intact group in the painted frame.
    pub fn selected_shape(&self, ids: &[Id]) -> Option<(crate::model::ShapeForm, &Stroke)> {
        if ids.is_empty() || ids.len() > crate::editor::MAX_ATOMIC_ITEMS { return None; }
        let set: std::collections::HashSet<_> = ids.iter().copied().collect();
        let items = self.ink.iter().filter(|i| set.contains(&i.id())).map(|i| i.0.as_ref());
        let (part, stroke) = crate::model::ShapePart::complete(items)?;
        (usize::from(part.count) == ids.len()).then_some((part.form, stroke))
    }

    /// Lasso only items in this exact, bounded frame. Index shared items without copying samples.
    pub fn lasso(&self, path: &[(f32, f32)]) -> Option<crate::demo_view::Selection> {
        // Selection tools send one point for a tap. Walk front to back in
        // paint order, skipping derived text bitmaps. Ink input never comes here.
        if let &[(x, y)] = path {
            let image = self.images.iter().rev().find(|i| i.asset >= 0 && i.rect.has(x, y))?;
            return Some(crate::demo_view::Selection {
                ids: vec![image.id], bounds: image.rect, has_picture: true,
            });
        }
        let mut page = Page::new(self.tag.scope.page);
        for ink in &self.ink {
            page.apply(&[page.change(ink.id(), Some(ink.0.clone()))]);
        }
        for image in &self.images {
            if image.asset < 0 { continue; } // Text boxes use their own rich selection.
            let item = Item::image(image.id, image.z, image.asset, image.rect);
            page.pictures.insert(image.asset, image.picture.clone());
            page.apply(&[page.change(image.id, Some(Arc::new(item)))]);
        }
        crate::demo_view::Selection::lasso(&page, path)
    }

    /// Optional exact-page A4 display data. Pending/refused guides are not a frame error.
    pub fn page_guides(&self) -> Option<&PageGuides> {
        self.guides.as_ref()?.ready()
    }

    pub fn overview(&self) -> Option<Result<crate::demo_view::SheetMap, &'static str>> {
        self.guides.as_ref()?.overview()
    }

    /// Display name on this exact frame; independent of PDF plan readiness.
    pub fn page_name(&self) -> &str { &self.page_name }

    /// The full committed page, not just the visible rows in this frame.
    pub fn pdf_page(&self) -> Result<(String, Arc<crate::export_layout::ExportPlan>), &'static str> {
        let plan = self.guides.as_ref().ok_or("Page not ready for PDF")?.pdf_plan()?;
        Ok((self.page_name.clone(), plan))
    }

    /// The complete validated input for long PDF, independent of the number of A4 cuts.
    #[doc(hidden)]
    pub fn pdf_document(&self) -> Result<(String, crate::export_layout::ExportDocument), &'static str> {
        let document = self.guides.as_ref().ok_or("Page not ready for PDF")?.pdf_document()?;
        Ok((self.page_name.clone(), document))
    }

    /// A valid whole lift must also fit the next snapshot's pre-intersection index budget.
    #[doc(hidden)]
    pub fn lift_fits_index(&self, lift: &Stroke) -> bool {
        if self.index_visits < MAX_INDEX_VISITS { return true; }
        if lift.samples.is_empty() || lift.samples.len() > MAX_VISIBLE_STROKE_SAMPLES { return false; }
        // Match Item::ink's stored bounds without copying or modifying the custody payload.
        let bounds = lift.samples.iter().copied().fold(Rect::EMPTY, |bounds, mut p| {
            quantize(&mut p);
            let r = radius(lift, p.p);
            bounds.union(&Rect { x0: p.x - r, y0: p.y - r, x1: p.x + r, y1: p.y + r })
        });
        visible_rect(self.tag.spec).is_ok_and(|rect| !indexed_in(rect, bounds))
    }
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
    /// No history write was attempted: the exact painted view could not admit the result.
    HistoryNotDrawable,
    /// No history write was attempted: adding ink needs the original page's painted proof.
    HistoryNeedsTargetPage,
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
/// Session/activation identity for the library browser, including an opening with no canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LibraryScope { pub opening: u64, pub activation: u64, pub page: Option<Id> }
impl LibraryScope {
    fn page_scope(self) -> Option<Scope> {
        Some(Scope { opening: self.opening, activation: self.activation, page: self.page? })
    }
}
impl From<Scope> for LibraryScope {
    fn from(s: Scope) -> Self { Self { opening: s.opening, activation: s.activation, page: Some(s.page) } }
}

/// One returned owner snapshot. This is not a FrameTag and cannot reserve ink or history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecoveryProof {
    scope: LibraryScope,
    revision: u64,
    serial: u64,
    query: LibraryQuery,
    unavailable_sibling_parent: Option<Id>,
}

impl RecoveryProof {
    /// A controls-only hint from the owner, not a canvas or a write authorization on its own.
    pub fn unavailable_sibling_parent(self, query: LibraryQuery, current: Id) -> Option<Id> {
        if self.query != query || self.scope.page != Some(current) { return None; }
        self.unavailable_sibling_parent
    }
}

fn sole_page_parent(scope: LibraryScope, query: LibraryQuery, snapshot: &LibrarySnapshot) -> Option<Id> {
    let current = scope.page?;
    let LibraryQuery::Children { parent: Some(parent), offset: 0, .. } = query else { return None };
    let [row] = snapshot.rows.as_slice() else { return None };
    (snapshot.page == Some(current) && snapshot.next_offset.is_none() && !snapshot.truncated
        && row.id == current && row.kind == LibraryKind::Page && row.parent == Some(parent)
        && row.deleted.is_none()).then_some(parent)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum LibraryIntent { FindNames, Query(LibraryQuery), Page(FrameTag), Recovery(RecoveryProof) }

#[derive(Clone, Debug)]
pub struct LibraryVersion {
    pub scope: LibraryScope,
    pub revision: u64,
    pub palette: PenPalette,
    pub position: Option<crate::library::PagePosition>,
    /// Stored item colour of the open page's section, even without a tab query.
    pub section_color: Option<[u8; 3]>,
    /// Opening page only; scale here is a zoom ratio, independent of the screen DPI.
    pub resume: Option<Viewport>,
    /// Available before the first frame; refreshed on an accepted paper edit or replay.
    pub start: WritingStart,
    pub whole_eraser: bool,
}

fn decode_view(text: &str, page: Id, signed: bool) -> Option<Viewport> {
    if text.len() > 128 { return None; }
    let mut fields = text.split(':');
    if fields.next()?.parse::<Id>().ok()? != page { return None; }
    let zoom = fields.next()?.parse().ok()?;
    let x = fields.next()?.parse().ok()?;
    let y = fields.next()?.parse().ok()?;
    let max = f64::from(MAX_COORD);
    let range = (if signed { -max } else { 0. })..=max;
    if fields.next().is_some() || !(0.25..=4.0).contains(&zoom)
        || !range.contains(&x) || !range.contains(&y) { return None; }
    Viewport::with_offset(zoom, x, y).ok()
}

/// There is still one mailbox. A library intent is never retried once this key was issued.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LibraryKey {
    pub id: u64,
    pub scope: LibraryScope,
    pub revision: u64,
    intent: LibraryIntent,
}

#[derive(Debug)]
pub enum LibraryResult {
    Names(Result<crate::library::NameResults, LibraryError>),
    Snapshot(Result<LibrarySnapshot, LibraryError>),
    Action(Result<LibraryReceipt, LibraryError>),
    Rejected(Reject),
    /// A mutation may have happened. The original owner must be retained, never replayed.
    Uncertain,
}

#[derive(Debug)]
pub struct LibraryUpdate {
    pub key: LibraryKey,
    pub result: LibraryResult,
    pub recovery: Option<RecoveryProof>,
    version: LibraryVersion,
}

#[derive(Debug)]
pub struct Status {
    pub save: SaveStatus,
    pub ink: Option<InkReceipt>,
    pub history: Option<HistoryReceipt>,
    pub can_undo: bool,
    pub can_redo: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    pub scope: Scope,
    pub created: bool,
    pub recovered_stroke: bool,
    pub kept_draft: bool,
    pub checkpoint_copy: Option<PathBuf>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryOpened {
    pub scope: LibraryScope,
    pub recovered_stroke: bool,
    pub kept_draft: bool,
    pub checkpoint_copy: Option<PathBuf>,
}
#[derive(Debug)]
pub enum OpenIssue {
    File(sqlite::Error),
    NoPage,
    Library(LibraryError),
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
    RecoveryOpen(RecoveryOpened),
    FrameReady(FrameTag),
    FrameRejected(FrameTag, FrameIssue),
    PreparedView(FrameTag, Result<(), FrameIssue>),
    StaleFrame(FrameTag),
    Reserved(ContactKey, Result<(), Reject>),
    Discarded(ContactKey, Result<(), Reject>),
    Ink(InkReceipt),
    History(HistoryKey, Result<bool, Reject>),
    Status(Status),
    Library(LibraryUpdate),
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
    form: OnceLock<crate::model::ShapeForm>,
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
    PrepareView { tag: FrameTag, keep: FrameTag },
    Reserve(ContactKey),
    Discard(ContactKey),
    Adopt(ContactKey),
    History(HistoryKey),
    Library(LibraryKey),
    Pdf(FrameTag, PdfTarget),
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
enum LibraryPayload { FindNames(crate::library::FindQuery, crate::library::NameWindow), Query(LibraryQuery), Action(LibraryAction) }
pub use crate::store::pdf::{CollectionPlan, PdfTarget};
type PdfReply = Result<crate::store::pdf::Snapshot, &'static str>;

/// The PDF worker, never the event loop, waits for the pinned read transaction.
pub struct PdfCollection(Receiver<PdfReply>);
impl PdfCollection {
    pub fn plan(self) -> Result<(String, CollectionPlan), String> {
        self.plan_for(crate::export_layout::ExportMode::A4)
    }

    pub fn plan_for(self, mode: crate::export_layout::ExportMode) -> Result<(String, CollectionPlan), String> {
        let snapshot = self.0.recv().map_err(|_| "Could not read the library for PDF")??;
        snapshot.plan(mode)
    }
}

#[derive(Clone, Default)]
struct Preferences { typography: Option<String>, laser: Option<crate::demo_presets::LaserStyle>, view: Option<(Scope, Viewport)>, whole_eraser: Option<bool> }
enum Payload { Preferences(Preferences), Pdf(mpsc::Sender<PdfReply>), Library(LibraryPayload), HistoryAdmission(fn(&Frame) -> bool), Paste(Arc<Picture>), PageEdit(PageEdit, fn(&Frame) -> bool) }
struct Envelope { request: Request, payload: Option<Payload> }
enum ResultBody {
    Frame(Result<Frame, FrameIssue>),
    Reserve(Result<Reservation, Reject>),
    Discard(Result<(), Reject>),
    Adopt(SavePhase),
    History(Result<bool, Reject>, PageEditResult, WritingStart, u64),
    Status(Status),
    Library(LibraryUpdate),
    Backup(BackupOutcome),
    Quit(Quit),
}
enum Reply {
    Open(Result<Opened, OpenIssue>, Option<LibraryVersion>),
    RecoveryOpen(RecoveryOpened, LibraryVersion),
    Answer(Request, ResultBody),
}

#[derive(Default)]
struct Signals {
    opening_typography: OnceLock<String>,
    opening_laser: OnceLock<crate::demo_presets::LaserStyle>,
    navigation_wake: OnceLock<Box<dyn Fn() + Send + Sync>>,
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
    tx: SyncSender<Envelope>,
    rx: Receiver<Reply>,
    signals: Arc<Signals>,
    opening: bool,
    failed: bool,
    quitting: bool,
    preferences: Preferences,
    scope: Option<Scope>,
    library: Option<LibraryVersion>,
    library_uncertain: bool,
    recovery: Option<RecoveryProof>,
    recovery_presented: Option<RecoveryProof>,
    next: u64,
    generation: u64,
    pending: Option<Request>,
    wanted: Option<FrameTag>,
    ready_frame: Option<FrameTag>,
    prepared_view: Option<Frame>,
    presented: Option<FrameTag>,
    frame: Option<Frame>,
    view: Option<DemoView>,
    contact: Option<FrontContact>,
    history: Option<HistoryKey>,
    page_edit_result: PageEditResult,
}

/// Start off the event thread. Only the spawned owner opens or calls the editor. The path is not a
/// volume-safety decision: a future launcher must select an app-owned local library independently.
pub fn launch(path: PathBuf, now: i64) -> io::Result<(Bridge, Supervisor)> {
    launch_with(path, now, None, || {})
}

/// The launcher already admitted and pinned the private library and backup directory.
pub fn launch_pinned(path: PathBuf, now: i64, desktop: crate::backup::DesktopBackup) -> io::Result<(Bridge, Supervisor)> {
    launch_with(path, now, Some(desktop), || {})
}

fn launch_with(
    path: PathBuf,
    now: i64,
    desktop: Option<crate::backup::DesktopBackup>,
    before_work: impl FnMut() + Send + 'static,
) -> io::Result<(Bridge, Supervisor)> {
    // Leave the normal slot free for the next contact even before the owner has
    // received a snapshot request. Normal commands still require pending == None.
    let (tx, owner_rx) = mpsc::sync_channel(MAILBOX + 1);
    let (owner_tx, rx) = mpsc::sync_channel(MAILBOX);
    let signals = Arc::new(Signals::default());
    signals.now.store(now, Ordering::Relaxed);
    let shared = signals.clone();
    let owner = thread::Builder::new()
        .name("nightink-demo-owner".into())
        .spawn(move || run_owner(path, now, desktop, owner_rx, owner_tx, &shared, before_work))?;
    Ok((
        Bridge {
            tx,
            rx,
            signals,
            opening: true,
            failed: false,
            quitting: false,
            preferences: Preferences::default(),
            scope: None,
            library: None,
            library_uncertain: false,
            recovery: None,
            recovery_presented: None,
            next: 1,
            generation: 0,
            pending: None,
            wanted: None,
            ready_frame: None,
            prepared_view: None,
            presented: None,
            frame: None,
            view: None,
            contact: None,
            history: None,
            page_edit_result: PageEditResult::default(),
        },
        Supervisor(owner),
    ))
}

impl Bridge {
    pub fn scope(&self) -> Option<Scope> {
        self.scope
    }
    pub fn library_version(&self) -> Option<&LibraryVersion> { self.library.as_ref() }

    pub fn try_pdf_collection(&mut self, frame: FrameTag, root: Id, now: i64) -> Result<PdfCollection, TryError> {
        self.try_pdf_target(frame, PdfTarget::Collection(root), now)
    }

    pub fn try_pdf_target(&mut self, frame: FrameTag, root: PdfTarget, now: i64) -> Result<PdfCollection, TryError> {
        if !self.is_presented(frame) { return Err(TryError::Stale); }
        if self.library_uncertain || self.contact.is_some() || self.history.is_some() { return Err(TryError::Busy); }
        let (tx, rx) = mpsc::channel();
        self.send_with(Kind::Pdf(frame, root), Some(Payload::Pdf(tx)), now)?;
        Ok(PdfCollection(rx))
    }

    /// One serial per keystroke batch. Never mint a recovery proof from a name search;
    /// the text belongs to this payload, not the keys carried by every input request.
    pub fn try_find_names(&mut self, revision: u64, text: &str, window: crate::library::NameWindow, now: i64) -> Result<LibraryKey, TryError> {
        if text.len() > crate::library::MAX_LIBRARY_NAME_BYTES { return Err(TryError::NotReady); }
        self.try_find(revision, crate::library::FindQuery::Names(text.to_owned()), window, now)
    }

    pub fn try_find(&mut self, revision: u64, query: crate::library::FindQuery, window: crate::library::NameWindow, now: i64) -> Result<LibraryKey, TryError> {
        if matches!(&query, crate::library::FindQuery::Names(text) if text.len() > crate::library::MAX_LIBRARY_NAME_BYTES) {
            return Err(TryError::NotReady);
        }
        let sent = self.send_library(revision, LibraryIntent::FindNames, LibraryPayload::FindNames(query, window), now)?;
        self.retire_recovery();
        Ok(sent)
    }

    pub fn try_library_query(&mut self, revision: u64, query: LibraryQuery, now: i64) -> Result<LibraryKey, TryError> {
        let sent = self.send_library(revision, LibraryIntent::Query(query), LibraryPayload::Query(query), now)?;
        self.retire_recovery();
        Ok(sent)
    }

    pub fn try_library_action(&mut self, revision: u64, frame: FrameTag, action: LibraryAction, now: i64) -> Result<LibraryKey, TryError> {
        if !self.is_presented(frame) { return Err(TryError::Stale); }
        let key = self.send_library(revision, LibraryIntent::Page(frame), LibraryPayload::Action(action), now)?;
        self.invalidate_view();
        Ok(key)
    }

    /// Called only after the current control-only scene was completely painted and rechecked.
    /// A successful control paint cannot provide or retain any canvas editing authority.
    pub fn mark_recovery_presented(&mut self, proof: RecoveryProof) -> Result<(), TryError> {
        let scope = self.ready_session()?;
        if proof.scope != scope || self.recovery != Some(proof) || self.pending.is_some() || self.library_uncertain
            || self.contact.is_some() || self.history.is_some()
        {
            return Err(TryError::Stale);
        }
        self.invalidate_view();
        self.recovery_presented = Some(proof);
        Ok(())
    }

    pub fn try_recovery_action(&mut self, proof: RecoveryProof, action: LibraryAction, now: i64) -> Result<LibraryKey, TryError> {
        if self.recovery_presented != Some(proof) || self.recovery != Some(proof) {
            return Err(TryError::Stale);
        }
        let result = self.send_library(proof.revision, LibraryIntent::Recovery(proof), LibraryPayload::Action(action), now);
        self.retire_recovery(); // No retry against the old paint or returned row list, even on refusal.
        result
    }

    fn retire_recovery(&mut self) {
        self.recovery = None;
        self.recovery_presented = None;
    }

    fn send_library(&mut self, revision: u64, intent: LibraryIntent, payload: LibraryPayload, now: i64) -> Result<LibraryKey, TryError> {
        let scope = self.ready_session()?;
        if self.library_uncertain || self.contact.is_some() || self.history.is_some() { return Err(TryError::Busy); }
        if self.library.as_ref().map(|version| version.revision) != Some(revision) { return Err(TryError::Stale); }
        let key = LibraryKey { id: self.next, scope, revision, intent };
        self.send_with(Kind::Library(key), Some(Payload::Library(payload)), now)?;
        Ok(key)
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
        if self.library_uncertain || self.pending.is_some_and(|r| matches!(r.kind, Kind::History(_) | Kind::Library(_))) {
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
        let pen = self.library.as_ref().ok_or(TryError::NotReady)?.palette.active_pen().clone();
        let mut view = DemoView::new(spec.viewport);
        view.set_pen(pen).map_err(|_| TryError::NotReady)?;
        self.view = Some(view);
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

    /// Ask for one candidate without revoking the last exact view. Preparation alone cannot
    /// authorize ink; the renderer must adopt a successfully rasterized candidate and present it.
    pub fn try_prepare_view(&mut self, keep: FrameTag, spec: ViewSpec, now: i64) -> Result<FrameTag, TryError> {
        let scope = self.ready()?;
        if self.contact.is_some() || self.history.is_some() { return Err(TryError::Busy); }
        if !self.is_presented(keep) { return Err(TryError::Stale); }
        visible_rect(spec).map_err(TryError::Frame)?;
        let generation = self.generation.checked_add(1).ok_or(TryError::Exhausted)?;
        let tag = FrameTag { scope, generation, spec };
        self.send(Kind::PrepareView { tag, keep }, now)?;
        self.generation = generation;
        self.prepared_view = None;
        Ok(tag)
    }

    /// One event-loop wake per queued speculative reply, never per ordinary frame or edit.
    /// A hint only: consumers must poll and validate as usual. Register once before navigation.
    pub fn set_navigation_wake(&self, wake: impl Fn() + Send + Sync + 'static) {
        let _ = self.signals.navigation_wake.set(Box::new(wake));
    }

    pub fn preparing_view(&self) -> bool {
        self.pending.is_some_and(|request| matches!(request.kind, Kind::PrepareView { .. }))
    }

    pub fn prepared_view(&self) -> Option<&Frame> { self.prepared_view.as_ref() }

    pub fn adopt_prepared_view(&mut self, keep: FrameTag, tag: FrameTag) -> Result<(), TryError> {
        if self.ready()? != tag.scope || self.pending.is_some() || self.contact.is_some()
            || self.history.is_some() || !self.is_presented(keep)
            || !self.prepared_view.as_ref().is_some_and(|frame| frame.tag == tag)
        { return Err(TryError::Stale); }
        let pen = self.library.as_ref().ok_or(TryError::NotReady)?.palette.active_pen().clone();
        let mut view = DemoView::new(tag.spec.viewport);
        view.set_pen(pen).map_err(|_| TryError::NotReady)?;
        self.invalidate_view_except_prepared();
        self.view = Some(view);
        self.wanted = Some(tag);
        self.ready_frame = Some(tag);
        self.frame = self.prepared_view.take();
        Ok(())
    }

    /// The future renderer calls this only after displaying this exact frame successfully.
    pub fn mark_presented(&mut self, tag: FrameTag) -> Result<(), TryError> {
        self.ready()?;
        if !self.is_ready_frame(tag) {
            return Err(TryError::Stale);
        }
        self.recovery_presented = None;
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
            Lift::Lasso(_) | Lift::Unsupported(_) => {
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
        self.recovery_presented = None;
    }

    /// Transfer the whole output of a trusted external DemoView that routed this exact live
    /// reservation. The dispatcher must settle native contact and paint vetoes first. This is
    /// not a replay API: only one Ready token can publish, and only before the owner seals it.
    /// A caller retaining its Arc keeps the exact input on any pre-publication rejection.
    pub fn publish_captured_lift(&mut self, key: ContactKey, stroke: Arc<Stroke>) -> Result<(), InputError> {
        self.publish_drawing(key, stroke, None)
    }

    pub fn publish_drawing(&mut self, key: ContactKey, stroke: Arc<Stroke>,
        form: Option<crate::model::ShapeForm>) -> Result<(), InputError> {
        self.ready().map_err(InputError::State)?;
        let c = self
            .contact
            .as_mut()
            .filter(|c| c.key == key)
            .ok_or(InputError::State(TryError::Stale))?;
        if c.phase != FrontPhase::Ready {
            return Err(InputError::State(TryError::WrongPhase));
        }
        if stroke.samples.is_empty()
            || stroke.samples.len() > MAX_DRAFT_SAMPLES
            || !(stroke.width_pt > 0.0 && stroke.width_pt <= MAX_DEMO_STROKE_WIDTH_PT)
            || !stroke.samples.iter().all(|p| {
                p.x.abs() <= MAX_COORD && p.y.abs() <= MAX_COORD && (0.0..=1.0).contains(&p.p)
            })
        {
            c.phase = FrontPhase::Discard;
            return Err(InputError::EditorRange);
        }
        // A shape shares its stroke's publication decision, never a second edit.
        if let Some(form) = form { let _ = c.loan.escrow.form.set(form); }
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
        self.send_history(direction, now, None)
    }

    /// Checked desktop history requires the original page's painted proof before adding ink.
    /// The owner runs the pure, bounded renderer check on its prospective frame, before any
    /// history or Store mutation. Only a two-page move may touch another page.
    #[doc(hidden)]
    pub fn try_history_checked(
        &mut self, direction: Direction, now: i64, admit: fn(&Frame) -> bool,
    ) -> Result<HistoryKey, TryError> {
        self.send_history(direction, now, Some(Payload::HistoryAdmission(admit)))
    }

    pub fn try_paste(&mut self, picture: Arc<Picture>, now: i64) -> Result<HistoryKey, TryError> {
        self.send_history(Direction::Paste, now, Some(Payload::Paste(picture)))
    }

    pub fn try_page_edit(&mut self, edit: PageEdit, now: i64, admit: fn(&Frame) -> bool) -> Result<HistoryKey, TryError> {
        self.send_history(Direction::PageEdit, now, Some(Payload::PageEdit(edit, admit)))
    }

    /// Read the result after the matching reply and before another edit.
    pub fn take_page_edit_result(&mut self) -> PageEditResult { std::mem::take(&mut self.page_edit_result) }

    fn send_history(&mut self, direction: Direction, now: i64, payload: Option<Payload>) -> Result<HistoryKey, TryError> {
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
        if direction == Direction::Paste && !matches!(payload, Some(Payload::Paste(_))) { return Err(TryError::WrongPhase); }
        if direction == Direction::PageEdit && !matches!(payload, Some(Payload::PageEdit(..))) { return Err(TryError::WrongPhase); }
        self.send_with(Kind::History(key), payload, now)?;
        self.page_edit_result = PageEditResult::default();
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
        self.ready()?;
        self.send(Kind::Backup, now)
    }
    /// Hold only a DPI-independent position; do no I/O until the normal close request.
    pub fn remember_on_close(&mut self, view: Viewport) {
        self.preferences.view = self.scope.map(|scope| (scope, view));
    }
    pub fn opening_typography(&self) -> Option<&str> {
        self.signals.opening_typography.get().map(String::as_str)
    }
    pub fn remember_typography_on_close(&mut self, value: String) {
        if value.len() <= 1024 { self.preferences.typography = Some(value); }
    }
    pub fn opening_laser(&self) -> crate::demo_presets::LaserStyle {
        self.signals.opening_laser.get().copied().unwrap_or_default()
    }
    pub fn remember_laser_on_close(&mut self, style: crate::demo_presets::LaserStyle) {
        self.preferences.laser = Some(style);
    }
    pub fn remember_eraser_on_close(&mut self, whole: bool) {
        self.preferences.whole_eraser = Some(whole);
    }
    pub fn try_close(&mut self, now: i64) -> Result<(), TryError> {
        if self
            .contact
            .as_ref()
            .is_some_and(|c| !matches!(c.phase, FrontPhase::Adopted | FrontPhase::Failed))
        {
            return Err(TryError::ContactActive);
        }
        self.send_with(Kind::Close, Some(Payload::Preferences(self.preferences.clone())), now)?;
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
            Ok(Reply::Open(result, version)) if self.opening => {
                if result.as_ref().ok().map(|o| LibraryScope::from(o.scope)) != version.as_ref().map(|v| v.scope) { return self.protocol(); }
                self.library = version;
                self.opening = false;
                self.scope = result.as_ref().ok().map(|o| o.scope);
                Update::Open(result)
            }
            Ok(Reply::RecoveryOpen(opened, version)) if self.opening => {
                if opened.scope != version.scope || version.scope.page.is_some() || version.scope.activation != 1 || version.revision != 1 {
                    return self.protocol();
                }
                self.opening = false;
                self.library = Some(version);
                Update::RecoveryOpen(opened)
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
            (Kind::PrepareView { tag, keep }, ResultBody::Frame(result)) => {
                if result.as_ref().is_ok_and(|f| f.tag != tag) { return self.protocol(); }
                if !self.is_ready_frame(keep) { return Update::StaleFrame(tag); }
                let result = result.map(|frame| { self.prepared_view = Some(frame); });
                Update::PreparedView(tag, result)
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
            (Kind::History(key), ResultBody::History(result, edit, start, revision)) if self.history == Some(key) => {
                let Some(version) = &mut self.library else { return self.protocol(); };
                if revision != version.revision {
                    if result != Ok(true) || version.revision.checked_add(1) != Some(revision)
                        || !matches!(key.direction, Direction::PageEdit | Direction::Undo | Direction::Redo)
                    { return self.protocol(); }
                    version.revision = revision;
                    self.recovery = None;
                    self.recovery_presented = None;
                }
                if result == Ok(true) && version.start != start {
                    version.start = start;
                    version.resume = None;
                }
                self.page_edit_result = edit;
                if result != Ok(true) {
                    self.history = None;
                }
                Update::History(key, result)
            }
            (Kind::Library(key), ResultBody::Library(reply)) if key == reply.key => {
                let page = reply.version.scope.page;
                let (coherent, expected_proof) = match (&reply.result, key.intent) {
                    (LibraryResult::Names(Ok(_)), LibraryIntent::FindNames) => (page == key.scope.page, None),
                    (LibraryResult::Names(Err(error)), LibraryIntent::FindNames) => (!error.is_uncertain(), None),
                    (LibraryResult::Snapshot(Ok(snapshot)), LibraryIntent::Query(query)) => {
                        let unavailable_sibling_parent = reply.recovery.and_then(|proof| proof.unavailable_sibling_parent);
                        let valid_hint = unavailable_sibling_parent.is_none()
                            || unavailable_sibling_parent == sole_page_parent(key.scope, query, snapshot);
                        let proof = RecoveryProof { scope: key.scope, revision: key.revision, serial: key.id, query, unavailable_sibling_parent };
                        (snapshot.page == page && snapshot.pens == reply.version.palette && valid_hint, Some(proof))
                    }
                    (LibraryResult::Action(Ok(receipt)), LibraryIntent::Page(_) | LibraryIntent::Recovery(_)) => (receipt.page == page, None),
                    (LibraryResult::Snapshot(Err(error)), LibraryIntent::Query(_))
                    | (LibraryResult::Action(Err(error)), LibraryIntent::Page(_) | LibraryIntent::Recovery(_)) => (!error.is_uncertain(), None),
                    (LibraryResult::Rejected(_) | LibraryResult::Uncertain, _) => (true, None),
                    _ => (false, None),
                };
                let changed = matches!(&reply.result, LibraryResult::Action(Ok(receipt)) if receipt.changed);
                let expected = if changed { key.revision.checked_add(1) } else { Some(key.revision) };
                if !coherent || reply.recovery != expected_proof || expected != Some(reply.version.revision)
                    || !self.accept_version(&reply.version) { return self.protocol(); }
                self.recovery = reply.recovery;
                self.recovery_presented = None;
                if matches!(&reply.result, LibraryResult::Uncertain) {
                    self.library_uncertain = true;
                    self.invalidate_view();
                    self.frame = None;
                    self.view = None;
                }
                Update::Library(reply)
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

    fn accept_version(&mut self, version: &LibraryVersion) -> bool {
        let Some(old) = &self.library else { return false };
        let same_scope = old.scope == version.scope;
        let next_scope = old.scope.opening == version.scope.opening && version.scope.page.is_some() && old.scope.page != version.scope.page
            && Some(version.scope.activation) == old.scope.activation.checked_add(1);
        let same_version = old.revision == version.revision && same_scope && old.palette == version.palette && old.position == version.position;
        if !(same_scope || next_scope) || !(same_version || Some(version.revision) == old.revision.checked_add(1))
            || (old.scope.page.is_none() && version.palette != old.palette) { return false; }
        if old.revision != version.revision {
            self.invalidate_view();
            self.frame = None;
            self.view = None;
        }
        self.scope = version.scope.page_scope();
        self.library = Some(version.clone());
        true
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
        self.prepared_view = None;
        self.invalidate_view_except_prepared();
    }

    fn invalidate_view_except_prepared(&mut self) {
        self.wanted = None;
        self.ready_frame = None;
        self.presented = None;
    }
    fn ready_session(&self) -> Result<LibraryScope, TryError> {
        if self.failed || self.quitting { return Err(TryError::Disconnected); }
        self.library.as_ref().map(|v| v.scope).ok_or(TryError::NotReady)
    }
    fn ready(&self) -> Result<Scope, TryError> {
        self.ready_session()?.page_scope().ok_or(TryError::NotReady)
    }
    fn send(&mut self, kind: Kind, now: i64) -> Result<(), TryError> { self.send_with(kind, None, now) }

    fn send_with(&mut self, kind: Kind, payload: Option<Payload>, now: i64) -> Result<(), TryError> {
        self.ready_session()?;
        if self.pending.is_some() {
            return Err(TryError::Full);
        }
        let next = self.next.checked_add(1).ok_or(TryError::Exhausted)?;
        let request = Request {
            serial: self.next,
            kind,
            now,
        };
        match self.tx.try_send(Envelope { request, payload }) {
            Ok(()) => {
                if !matches!(kind, Kind::Pdf(..)) { self.pending = Some(request); }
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
struct RecoveryGrant {
    proof: RecoveryProof,
    restore_ids: Vec<Id>,
    select_ids: Vec<Id>,
    empty_child_list: Option<(Id, LibraryKind)>,
}

impl RecoveryGrant {
    fn from_snapshot(proof: RecoveryProof, snapshot: &LibrarySnapshot, editor: &Editor) -> Self {
        let mut grant = Self { proof: RecoveryProof { unavailable_sibling_parent: None, ..proof },
            restore_ids: Vec::new(), select_ids: Vec::new(), empty_child_list: None };
        match (proof.scope.page, proof.query) {
            (None, LibraryQuery::Trash { .. }) => {
                grant.restore_ids = snapshot.rows.iter().filter(|r| r.deleted.is_some()).map(|r| r.id).collect();
            }
            (None, LibraryQuery::Children { parent: Some(parent), offset: 0, .. })
                if snapshot.page.is_none() && snapshot.rows.is_empty() && snapshot.next_offset.is_none() && !snapshot.truncated => {
                // A Children query is typed by its checked living parent. Keep that type in
                // the grant: an empty Pages list cannot authorize a Section, or vice versa.
                grant.empty_child_list = editor.node_by_id(parent).filter(|node| node.deleted.is_none()).and_then(|node| match node.kind {
                    NodeKind::Notebook if node.parent.is_none() => Some((parent, LibraryKind::Section)),
                    NodeKind::Section => Some((parent, LibraryKind::Page)),
                    _ => None,
                });
            }
            (Some(current), LibraryQuery::Children { .. }) => {
                grant.select_ids = snapshot.rows.iter().filter(|r| r.kind == LibraryKind::Page
                    && r.deleted.is_none() && r.id != current).map(|r| r.id).collect();
                // The tall band is visited before intersection filtering in every view. A
                // local density, size, or raster refusal alone never grants sibling creation.
                grant.proof.unavailable_sibling_parent = sole_page_parent(proof.scope, proof.query, snapshot)
                    .filter(|&parent| editor.node_by_id(parent).is_some_and(|node|
                        node.kind == NodeKind::Section && node.deleted.is_none()))
                    .filter(|_| editor.loaded_current_page().is_some_and(|page|
                        page.id == current && page.band(TALL_BAND).nth(MAX_INDEX_VISITS).is_some()));
            }
            _ => {}
        }
        grant
    }

    fn allows(&self, action: &LibraryAction) -> bool {
        match action {
            LibraryAction::Restore { id } => self.restore_ids.contains(id),
            LibraryAction::SelectPage { id } => self.select_ids.contains(id),
            LibraryAction::Create { kind, parent: Some(parent), placement: Placement::End, .. } =>
                self.empty_child_list == Some((*parent, *kind))
                    || (*kind == LibraryKind::Page && self.proof.unavailable_sibling_parent == Some(*parent)),
            _ => false,
        }
    }
}

struct Live {
    editor: Editor,
    scope: LibraryScope,
    recovery_grant: Option<RecoveryGrant>,
    current_frame: Option<FrameTag>,
    prepared_frame: Option<FrameTag>,
    lease: Option<Lease>,
    history: Option<HistoryReceipt>,
    revision: u64,
    palette: PenPalette,
    library_uncertain: bool,
}
struct Stop {
    cause: ExitCause,
    request: Option<Request>,
    now: i64,
}

fn run_owner(
    path: PathBuf,
    now: i64,
    desktop: Option<crate::backup::DesktopBackup>,
    rx: Receiver<Envelope>,
    tx: SyncSender<Reply>,
    signals: &Signals,
    mut before_work: impl FnMut(),
) -> OwnerExit {
    let mut editor = match Editor::open_with_backup(&path, now, || {}, desktop) {
        Ok(editor) => editor,
        Err(error) => {
            let _ = tx.try_send(Reply::Open(Err(OpenIssue::File(error.clone())), None));
            return OwnerExit::OpenFailed(OpenIssue::File(error));
        }
    };
    let status = editor.flush(now); // Starter and an absent page both require a settled original owner.
    if verified_save(&status) && editor.loaded_current_page().is_some() {
        editor.prepare_imported_library(now);
    }
    let scope = LibraryScope { opening: editor.opening_session(), page: editor.page_id(), activation: 1 };
    let snapshot = match editor.library_snapshot(root_library_query()) {
        Ok(s) if s.page == scope.page && (scope.page.is_some() || verified_save(&status)) => s,
        Ok(_) => {
            let _ = tx.try_send(Reply::Open(Err(OpenIssue::NoPage), None));
            return OwnerExit::Live { cause: ExitCause::Protocol, editor: Box::new(editor), contact: None };
        }
        Err(error) => {
            let _ = tx.try_send(Reply::Open(Err(OpenIssue::Library(error)), None));
            return OwnerExit::Live { cause: ExitCause::Protocol, editor: Box::new(editor), contact: None };
        }
    };
    if let Some(value) = editor.typography() { let _ = signals.opening_typography.set(value.to_owned()); }
    let _ = signals.opening_laser.set(editor.laser_style());
    let opened = editor.opened();
    let created = opened.created;
    let recovered_stroke = opened.recovered_stroke;
    let kept_draft = opened.kept_draft.is_some();
    let checkpoint_copy = opened.checkpoint_copy.clone();
    let mut live = Live {
        editor, scope, recovery_grant: None, current_frame: None, prepared_frame: None, lease: None, history: None,
        revision: 1, palette: snapshot.pens, library_uncertain: false,
    };
    let version = live.library_version();
    let response = match scope.page_scope() {
        Some(scope) => Reply::Open(Ok(Opened { scope, created, recovered_stroke, kept_draft, checkpoint_copy }), Some(version)),
        None => Reply::RecoveryOpen(RecoveryOpened { scope, recovered_stroke, kept_draft, checkpoint_copy }, version),
    };
    let stop = match tx.try_send(response) {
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
    finish_live(live, stop, &tx)
}

fn finish_live(live: Live, stop: Stop, tx: &SyncSender<Reply>) -> OwnerExit {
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
    let canonical = Item::ink(contact.token.id(), contact.token.z(), whole.clone()).with_form(contact.escrow.form.get().copied());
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
    rx: &Receiver<Envelope>,
    tx: &SyncSender<Reply>,
    signals: &Signals,
    before_work: &mut impl FnMut(),
) -> Stop {
    let mut serial = 0;
    let mut guides = GuidePlanner::default();
    loop {
        let clock = signals.now.load(Ordering::Acquire).max(now);
        if signals.flush.swap(false, Ordering::AcqRel) {
            live.editor.flush(clock);
        } else if clock > now {
            live.editor.tick(clock);
        }
        now = clock;
        let Envelope { request, payload } = match rx.recv_timeout(OWNER_IDLE) {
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
        let mut guide_request = None;
        let result = match request.kind {
            Kind::Close => {
                if !live.library_uncertain && live.lease.as_ref().is_none_or(|l| l.state == LeaseState::Adopted) {
                    if let Some(Payload::Preferences(prefs)) = payload {
                        if let Some((scope, view)) = prefs.view.filter(|(scope, _)| live.same_scope(*scope)) {
                            // A right-side bookmark must not be read as a left origin by older builds.
                            let start = live.writing_start();
                            let marker = if start.right() { ":r" } else { "" };
                            // Older readers ignore the new suffix, never a signed v1 bookmark.
                            let signed = if start.infinite() { ":i" } else { "" };
                            let pos = |p: f64| if start.infinite() { p } else { p.max(0.) };
                            live.editor.remember_view(format!("{}:{}:{}:{}{marker}{signed}", scope.page,
                                view.scale(), pos(view.scroll_x_pt()), pos(view.scroll_y_pt())));
                        }
                        if let Some(value) = prefs.typography { live.editor.remember_typography(value); }
                        if let Some(style) = prefs.laser { live.editor.remember_laser(style); }
                        if let Some(whole) = prefs.whole_eraser { live.editor.remember_eraser(whole); }
                    }
                }
                return Stop {
                    cause: if live.library_uncertain { ExitCause::Handoff } else { ExitCause::RequestedClose },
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
            Kind::Frame(tag) | Kind::PrepareView { tag, .. } => {
                let result = match request.kind {
                    Kind::PrepareView { keep, .. } => live.prepare_view(tag, keep, now),
                    _ => live.frame(tag, now),
                };
                ResultBody::Frame(result.map(|mut frame| {
                    frame.heading = live.editor.page_heading();
                    if let (Some(page), Some(node)) = (live.editor.loaded_current_page(), live.editor.node_by_id(tag.scope.page)) {
                        frame.page_name = node.name.chars().take(56).collect();
                        let (ticket, request) = guides.prepare_heading(page, &node.style, frame.heading());
                        frame.guides = Some(ticket);
                        guide_request = request;
                    }
                    frame
                }))
            }
            Kind::Reserve(key) => ResultBody::Reserve(live.reserve(key, now)),
            Kind::Discard(key) => ResultBody::Discard(live.discard(key)),
            Kind::Adopt(key) => ResultBody::Adopt(live.adopt(key, now)),
            Kind::History(key) => {
                let mut edit_result = PageEditResult::default();
                let result = match payload {
                    None => live.history(key, now, None),
                    Some(Payload::HistoryAdmission(admit)) => live.history(key, now, Some(admit)),
                    Some(Payload::Paste(picture)) => live.paste(key, now, picture),
                    Some(Payload::PageEdit(edit, admit)) => live.page_edit(key, now, edit, admit).map(|(applied, reply)| {
                        edit_result = reply;
                        applied
                    }),
                    _ => return Stop { cause: ExitCause::Protocol, request: None, now },
                };
                ResultBody::History(result, edit_result, live.writing_start(), live.revision)
            }
            Kind::Library(key) => {
                if key.id != request.serial { return Stop { cause: ExitCause::Protocol, request: None, now }; }
                let Some(Payload::Library(payload)) = payload else { return Stop { cause: ExitCause::Protocol, request: None, now } };
                ResultBody::Library(live.library(key, payload, now))
            }
            Kind::Pdf(tag, root) => {
                let Some(Payload::Pdf(reply)) = payload else { return Stop { cause: ExitCause::Protocol, request: None, now } };
                let save = live.editor.status();
                let result = if live.library_uncertain || !live.same_scope(tag.scope)
                    || !(live.current_frame == Some(tag) || live.prepared_frame == Some(tag))
                    || !live.editor.writer_available() || !verified_save(&save)
                    || save.contact.is_some_and(|c| !matches!(c.phase, ContactPhase::Durable | ContactPhase::Discarded))
                {
                    Err("Wait for the page to save, then retry")
                } else {
                    match root {
                        PdfTarget::Row { revision, .. } if revision != live.revision => Err("Select the item again"),
                        _ => crate::store::pdf::Snapshot::open(live.editor.path(), root),
                    }
                };
                let _ = reply.send(result);
                continue;
            }
            Kind::Status => ResultBody::Status(live.status(now)),
            Kind::Backup if live.scope.page.is_some() => ResultBody::Backup(live.editor.backup_if_due(now)),
            Kind::Backup => return Stop { cause: ExitCause::Protocol, request: None, now },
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
        if matches!(request.kind, Kind::PrepareView { .. }) {
            if let Some(wake) = signals.navigation_wake.get() { wake(); }
        }
        // The ordinary exact reply is already in its lane. Capturing a guide snapshot can
        // never delay sending it, and there is no intervening editor work on this owner turn.
        if let (Some(request), Some(page)) = (guide_request, live.editor.loaded_current_page()) {
            guides.start(page, request);
        }
    }
}

fn root_library_query() -> LibraryQuery { LibraryQuery::Children { parent: None, offset: 0, limit: 1 } }

impl Live {
    fn writing_start(&self) -> WritingStart {
        self.editor.paper().map(|p| p.look().start).unwrap_or_default()
    }

    fn library_version(&self) -> LibraryVersion {
        let start = self.writing_start();
        let resume = self.scope.page.filter(|_| self.scope.activation == 1).and_then(|id| {
            let saved = self.editor.saved_view()?;
            let saved = if start.infinite() { saved.strip_suffix(":i")? } else { saved };
            decode_view(if start.right() { saved.strip_suffix(":r")? } else { saved }, id, start.infinite())
        });
        let position = self.editor.page_position();
        let section_color = position.as_ref().and_then(|p| self.editor.node_color(p.section.0));
        LibraryVersion { start, scope: self.scope, revision: self.revision, palette: self.palette.clone(),
            position, section_color, resume, whole_eraser: self.editor.whole_eraser() }
    }

    // Called only after an exact settled mutation. No mute demotion from a live page.
    fn advance_library(&mut self) -> bool {
        let Some(revision) = self.revision.checked_add(1) else { return false };
        let page = self.editor.page_id();
        if self.scope.page.is_some() && page.is_none() { return false; }
        let Ok(snapshot) = self.editor.library_snapshot(root_library_query()) else { return false };
        if snapshot.page != page || (self.scope.page.is_none() && snapshot.pens != self.palette) { return false; }
        if page != self.scope.page {
            let Some(activation) = self.scope.activation.checked_add(1) else { return false };
            self.scope = LibraryScope { page, activation, ..self.scope };
        }
        self.palette = snapshot.pens;
        self.revision = revision;
        true
    }

    fn library(&mut self, key: LibraryKey, payload: LibraryPayload, now: i64) -> LibraryUpdate {
        // Clear any retained authorization before interpreting the next request. Only an exact
        // current query may mint one, and any recovery request consumes the previous one.
        let grant = self.recovery_grant.take();
        let mut recovery = None;
        let result = if self.library_uncertain {
            LibraryResult::Uncertain
        } else if key.revision != self.revision || key.scope != self.scope || self.editor.page_id() != self.scope.page {
            LibraryResult::Rejected(Reject::Stale)
        } else {
            match (key.intent, payload) {
                (LibraryIntent::FindNames, LibraryPayload::FindNames(query, window)) => {
                    let result = self.editor.find(&query, window);
                    if result.as_ref().is_err_and(LibraryError::is_uncertain) {
                        self.library_uncertain = true;
                        LibraryResult::Uncertain
                    } else { LibraryResult::Names(result) }
                }
                (LibraryIntent::Query(expected), LibraryPayload::Query(query)) if expected == query => {
                    let snapshot = self.editor.library_snapshot(query);
                    if snapshot.as_ref().is_err_and(LibraryError::is_uncertain) {
                        self.library_uncertain = true;
                        LibraryResult::Uncertain
                    } else {
                        if let Ok(ref rows) = snapshot {
                            if rows.page == self.scope.page {
                                let proof = RecoveryProof { scope: self.scope, revision: self.revision, serial: key.id, query, unavailable_sibling_parent: None };
                                let grant = RecoveryGrant::from_snapshot(proof, rows, &self.editor);
                                recovery = Some(grant.proof);
                                self.recovery_grant = Some(grant);
                            }
                        }
                        LibraryResult::Snapshot(snapshot)
                    }
                }
                (LibraryIntent::Page(frame), LibraryPayload::Action(action))
                    if self.activate_frame(frame) => self.apply_library(action, now, None),
                (LibraryIntent::Recovery(proof), LibraryPayload::Action(action))
                    if (self.scope.page.is_some() || (self.current_frame.is_none() && self.lease.is_none() && self.history.is_none()))
                        && grant.is_some_and(|g| g.proof == proof && g.allows(&action)) => self.apply_library(action, now, Some(proof)),
                _ => LibraryResult::Rejected(Reject::Stale),
            }
        };
        LibraryUpdate { key, result, recovery, version: self.library_version() }
    }

    fn apply_library(&mut self, action: LibraryAction, now: i64, recovery: Option<RecoveryProof>) -> LibraryResult {
        let status = self.status(now);
        if self.editor.page_id() != self.scope.page { return LibraryResult::Rejected(Reject::Stale); }
        if status.ink.is_some_and(|r| r.phase != SavePhase::Durable)
            || self.lease.as_ref().is_some_and(|l| l.state == LeaseState::Reserved)
            || status.history.is_some_and(|r| r.phase != SavePhase::Durable) || !verified_save(&status.save)
        { return LibraryResult::Rejected(Reject::Busy); }
        if self.revision == u64::MAX || self.scope.activation == u64::MAX {
            return LibraryResult::Rejected(Reject::Protocol);
        }
        if let Some(proof) = recovery.filter(|_| matches!(&action, LibraryAction::Create { .. })) {
            // Recheck after draining, including the sole active row and the global visit
            // refusal for a sibling escape. The refreshed check must still describe the proof.
            match self.editor.library_snapshot(proof.query) {
                Ok(rows) => {
                    let grant = RecoveryGrant::from_snapshot(proof, &rows, &self.editor);
                    if grant.proof != proof || !grant.allows(&action) { return LibraryResult::Rejected(Reject::Stale); }
                }
                Err(error) if error.is_uncertain() => {
                    self.library_uncertain = true;
                    return LibraryResult::Uncertain;
                }
                _ => return LibraryResult::Rejected(Reject::Stale),
            }
        }
        self.retire_frames();
        let applied = self.editor.apply_library_action(action, now);
        self.finish_library_action(applied)
    }

    fn finish_library_action(&mut self, applied: Result<LibraryReceipt, LibraryError>) -> LibraryResult {
        let coherent = match &applied {
            Ok(r) => r.page == self.editor.page_id() && if r.changed { self.advance_library() } else { r.page == self.scope.page },
            Err(e) => !e.is_uncertain() && self.editor.page_id() == self.scope.page,
        };
        if coherent { LibraryResult::Action(applied) }
        else { self.library_uncertain = true; LibraryResult::Uncertain }
    }

    fn same_scope(&self, scope: Scope) -> bool {
        self.scope.page_scope() == Some(scope) && self.editor.page_id() == Some(scope.page)
    }
    fn retire_frames(&mut self) {
        self.current_frame = None;
        self.prepared_frame = None;
    }

    fn activate_frame(&mut self, tag: FrameTag) -> bool {
        if !self.same_scope(tag.scope) { return false; }
        if self.current_frame == Some(tag) { return true; }
        if self.prepared_frame != Some(tag) { return false; }
        self.current_frame = self.prepared_frame.take();
        true
    }

    fn frame(&mut self, tag: FrameTag, now: i64) -> Result<Frame, FrameIssue> {
        // Preserve the reserved frame if a regular view request arrives out of phase.
        if self.lease.as_ref().is_some_and(|l| l.state == LeaseState::Reserved) { return Err(FrameIssue::Pending); }
        self.retire_frames();
        let frame = self.frame_data(tag, now)?;
        self.current_frame = Some(tag);
        Ok(frame)
    }

    fn prepare_view(&mut self, tag: FrameTag, keep: FrameTag, now: i64) -> Result<Frame, FrameIssue> {
        if self.lease.as_ref().is_some_and(|l| l.state == LeaseState::Reserved) { return Err(FrameIssue::Pending); }
        if keep.scope != tag.scope || !self.activate_frame(keep) { return Err(FrameIssue::Scope); }
        self.prepared_frame = None;
        let frame = self.frame_data(tag, now)?;
        self.prepared_frame = Some(tag);
        Ok(frame)
    }

    fn frame_data(&mut self, tag: FrameTag, now: i64) -> Result<Frame, FrameIssue> {
        let status = self.editor.tick(now);
        if self.library_uncertain || !self.same_scope(tag.scope) {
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
        query_frame(&self.editor, tag)
    }
    fn reserve(&mut self, key: ContactKey, now: i64) -> Result<Reservation, Reject> {
        if !self.activate_frame(key.frame) {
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
        self.prepared_frame = None;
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
        self.retire_frames();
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
            match self.editor.accept_with_form(lease.token, whole.clone(), now, lease.escrow.form.get().copied()) {
                Ok(receipt) if receipt.token == lease.token => {
                    lease.state = LeaseState::Adopted;
                    self.retire_frames();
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
        self.prepared_frame = None;
        if self.editor.discard_contact(lease.token).is_err() {
            lease.state = LeaseState::Uncertain;
            SavePhase::Uncertain
        } else {
            lease.state = LeaseState::Rejected(rejected);
            SavePhase::Rejected(rejected)
        }
    }
    fn begin_history(&mut self, key: HistoryKey, now: i64) -> Result<(), Reject> {
        if !self.activate_frame(key.frame) {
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
        self.retire_frames(); // Even a refused operation requires a fresh painted proof.
        if !verified_save(&status.save) { return Err(Reject::Busy); }
        Ok(())
    }
    fn paste(&mut self, key: HistoryKey, now: i64, picture: Arc<Picture>) -> Result<bool, Reject> {
        self.begin_history(key, now)?;
        let frame = query_frame(&self.editor, key.frame).map_err(|_| Reject::HistoryNotDrawable)?;
        if frame.index_visits >= MAX_INDEX_VISITS { return Err(Reject::HistoryNotDrawable); }
        let spec = key.frame.spec;
        let a = spec.viewport.to_page(0.0, 0.0).map_err(|_| Reject::HistoryNotDrawable)?;
        let b = spec.viewport.to_page(spec.width.into(), spec.height.into()).map_err(|_| Reject::HistoryNotDrawable)?;
        let applied = self.editor.paste(picture, Rect::new(a, b), spec.viewport.scale(), now).map_err(Reject::Editor)?;
        self.lease = None;
        self.history = applied.then_some(HistoryReceipt { key, phase: SavePhase::Pending });
        Ok(applied)
    }
    fn page_edit(&mut self, key: HistoryKey, now: i64, edit: PageEdit, admit: fn(&Frame) -> bool)
        -> Result<(bool, PageEditResult), Reject>
    {
        self.begin_history(key, now)?;
        let paper = *self.editor.paper().ok_or(Reject::Stale)?.look();
        let renamed = if let PageEdit::Title(change) = &edit {
            let node = self.editor.node_by_id(key.frame.scope.page).ok_or(Reject::Stale)?;
            if node.name != change.before_name || node.style.title_look() != change.before_look {
                return Err(Reject::Stale);
            }
            change.before_name != change.after_name
        } else { false };
        if renamed && self.revision == u64::MAX { return Err(Reject::Protocol); }
        let text = matches!(edit, PageEdit::Text(_));
        let duplicate = matches!(edit, PageEdit::Duplicate { .. });
        let select = duplicate || matches!(edit, PageEdit::SelectAll | PageEdit::DrawShape { .. });
        let inserting = duplicate || matches!(edit, PageEdit::Paste { .. });
        let mut reveal = None;
        let (applied, ids) = self.editor.page_edit_with_ids(edit, now, |preview, copies| {
            let fits = |tag| query_indexed_frame(preview, paper, tag, &ItemDelta::new()).is_ok_and(|f| admit(&f));
            if !fits(key.frame) { return false; }
            if duplicate && !duplicate_ink_fits(preview, copies, key.frame.spec) { return false; }
            if inserting {
                reveal = paste_view::reveal(preview, copies, key.frame.spec, paper.start);
                if let Some(PasteLanding { checked: viewport, .. }) = reveal {
                    // Price the full target, including unrelated ink there, before either write.
                    let spec = ViewSpec { viewport, ..key.frame.spec };
                    return fits(FrameTag { spec, ..key.frame });
                }
            }
            true
        }).map_err(|e| if e == EditError::InvalidInk { Reject::HistoryNotDrawable } else { Reject::Editor(e) })?;
        self.lease = None;
        self.history = applied.then_some(HistoryReceipt { key, phase: SavePhase::Pending });
        if applied && renamed { self.title_name_changed(); }
        let mut reply = PageEditResult { changed: applied, reveal, ..Default::default() };
        if text {
            let page = self.editor.loaded_current_page().ok_or(Reject::Stale)?;
            reply.text = ids.first().and_then(|id| page.items.get(id).cloned());
        } else if select {
            let page = self.editor.loaded_current_page().ok_or(Reject::Stale)?;
            reply.selected_ink = SelectedInk::from_colors(ids.iter().filter_map(|id| page.items[id].stroke().map(|s| s.color)));
            reply.selection = crate::demo_view::Selection::from_ids(page, ids);
        } else {
            reply.ids = ids;
        }
        Ok((applied, reply))
    }
    fn history(&mut self, key: HistoryKey, now: i64, admit: Option<fn(&Frame) -> bool>) -> Result<bool, Reject> {
        self.begin_history(key, now)?;
        let mut renamed = false;
        let applied = match key.direction {
            Direction::SetPageDate { before, after } => {
                let check = admit.ok_or(Reject::Protocol)?;
                if after.is_some_and(|t| !t.editable()) { return Err(Reject::Protocol); }
                if self.editor.paper().ok_or(Reject::Stale)?.page_date() != before { return Err(Reject::Stale); }
                let frame = query_frame(&self.editor, key.frame).map_err(|_| Reject::HistoryNotDrawable)?;
                if !check(&frame) { return Err(Reject::HistoryNotDrawable); }
                self.editor.change_paper(now, |style| {
                    if after != before { style.set_page_date(after); }
                })
            }
            Direction::Background(rgb) => {
                let check = admit.ok_or(Reject::Protocol)?;
                let mut frame = query_frame(&self.editor, key.frame).map_err(|_| Reject::HistoryNotDrawable)?;
                frame.paper.paper = rgb;
                if !check(&frame) { return Err(Reject::HistoryNotDrawable); }
                self.editor.change_paper(now, |style| {
                    if style.look().paper != rgb { style.set_paper(rgb); }
                })
            }
            Direction::Distance(mm10) => {
                let check = admit.ok_or(Reject::Protocol)?;
                let mut frame = query_frame(&self.editor, key.frame).map_err(|_| Reject::HistoryNotDrawable)?;
                if frame.paper.lines == Lines::Blank || !crate::model::DISTANCES_MM10.contains(&mm10) {
                    return Err(Reject::Protocol);
                }
                frame.paper.spacing = crate::model::distance_pt(mm10);
                if !check(&frame) { return Err(Reject::HistoryNotDrawable); }
                self.editor.set_spacing(frame.paper.spacing, now)
            }
            Direction::UseForNewPages => {
                let check = admit.ok_or(Reject::Protocol)?;
                let frame = query_frame(&self.editor, key.frame).map_err(|_| Reject::HistoryNotDrawable)?;
                if !check(&frame) { return Err(Reject::HistoryNotDrawable); }
                self.editor.use_paper_for_new_pages(now)
            }
            Direction::SetPaper(choice) => {
                let check = admit.ok_or(Reject::Protocol)?;
                let mut frame = query_frame(&self.editor, key.frame).map_err(|_| Reject::HistoryNotDrawable)?;
                frame.paper = choice.preview(frame.paper);
                if !check(&frame) { return Err(Reject::HistoryNotDrawable); }
                self.editor.set_paper(choice, now)
            }
            Direction::SwitchStart(dpi) | Direction::SetSetup(_, dpi) => {
                let check = admit.ok_or(Reject::Protocol)?;
                if dpi == 0 { return Err(Reject::Protocol); }
                let mut frame = query_frame(&self.editor, key.frame).map_err(|_| Reject::HistoryNotDrawable)?;
                // The visible frame misses offscreen marks; Page::extent also remembers erasures.
                let page = self.editor.loaded_current_page().ok_or(Reject::Stale)?;
                let ink = page.items.values().filter_map(|item| match &item.body {
                    crate::model::Body::Image { rect, .. } => Some(*rect),
                    crate::model::Body::Ink(s) if !s.samples.is_empty() => Some(item.bounds),
                    _ if crate::page_edit::text::Document::read(item).is_some() => Some(item.bounds),
                    _ => None,
                }).reduce(|a, b| a.union(&b)).map(|r| (f64::from(r.x0), f64::from(r.x1)));
                let width = f64::from(key.frame.spec.width) / (f64::from(dpi) / 72.0);
                let right = match key.direction {
                    Direction::SetSetup(PageSetup::Infinite, _) => None,
                    Direction::SetSetup(choice, _) => Some(choice == PageSetup::Right),
                    _ => Some(!frame.paper.start.right()),
                };
                let mut next = self.editor.paper().ok_or(Reject::Stale)?.clone();
                next.setup(right, width, ink);
                frame.paper = *next.look();
                if !check(&frame) { return Err(Reject::HistoryNotDrawable); }
                self.editor.change_paper(now, |style| *style = next)
            }
            Direction::CyclePaper => {
                // A new edit, not a replay of whatever is on the redo stack.
                let check = admit.ok_or(Reject::Protocol)?;
                let mut frame = query_frame(&self.editor, key.frame).map_err(|_| Reject::HistoryNotDrawable)?;
                frame.paper.lines = match frame.paper.lines {
                    Lines::Ruled | Lines::Horizontal | Lines::Vertical => Lines::Grid,
                    Lines::Grid | Lines::Dotted | Lines::Keywords | Lines::Columns | Lines::Checklist => Lines::Blank,
                    Lines::Blank => Lines::Ruled,
                };
                if !check(&frame) { return Err(Reject::HistoryNotDrawable); }
                self.editor.set_lines(frame.paper.lines, now)
            }
            Direction::CycleSpacing => {
                use crate::defaults::{NARROW_SPACING_PT, RULE_SPACING_PT, WIDE_SPACING_PT};
                let check = admit.ok_or(Reject::Protocol)?;
                let mut frame = query_frame(&self.editor, key.frame).map_err(|_| Reject::HistoryNotDrawable)?;
                if frame.paper.lines == Lines::Blank { return Err(Reject::Protocol); }
                frame.paper.spacing = match frame.paper.rule_spacing_pt() {
                    RULE_SPACING_PT => WIDE_SPACING_PT,
                    WIDE_SPACING_PT => NARROW_SPACING_PT,
                    _ => RULE_SPACING_PT,
                };
                if !check(&frame) { return Err(Reject::HistoryNotDrawable); }
                self.editor.set_spacing(frame.paper.spacing, now)
            }
            Direction::Undo | Direction::Redo => {
                let head = self.editor.history_head(key.direction == Direction::Undo).map_err(|error| match error {
                    EditError::HistoryNeedsTargetPage => Reject::HistoryNeedsTargetPage,
                    other => Reject::Editor(other),
                })?;
                if let Some((_, edit, _)) = head {
                    renamed = edit.iter().any(|change| matches!(change, Change::Node { before: Some(a), after: Some(b), .. }
                        if a.name != b.name));
                    if renamed && self.revision == u64::MAX { return Err(Reject::Protocol); }
                    if let Some(frame) = history_frame(&self.editor, key, edit).map_err(|_| Reject::HistoryNotDrawable)? {
                        if admit.is_some_and(|check| !check(&frame)) { return Err(Reject::HistoryNotDrawable); }
                    }
                }
                if key.direction == Direction::Undo { self.editor.undo(now) } else { self.editor.redo(now) }
            }
            Direction::PageEdit | Direction::Paste => return Err(Reject::Protocol),
        }
        .map_err(Reject::Editor)?;
        self.lease = None;
        self.history = applied.then_some(HistoryReceipt {
            key,
            phase: SavePhase::Pending,
        });
        if applied && renamed { self.title_name_changed(); }
        Ok(applied)
    }

    fn title_name_changed(&mut self) {
        // Title name writes (including undo/redo) were synchronously verified
        // before publication. Retire list/search authority but keep activation.
        self.revision += 1;
        self.recovery_grant = None;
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

// A visible copy suppresses the landing jump, but other copies can be far off-screen.
// A pan can newly exceed the stroke or sample budget only in a frame touching copied ink.
// Count a conservative envelope of those frames, not unrelated ink on a long page.
fn duplicate_ink_fits(page: &Page, copies: &[Id], spec: ViewSpec) -> bool {
    let ink = copies.iter().map(|id| &page.items[id]).filter(|i| i.stroke().is_some())
        .fold(Rect::EMPTY, |r, i| r.union(&i.bounds));
    if ink.is_empty() { return true; }
    let Ok(frame) = visible_rect(spec) else { return false };
    // One extra point covers f32 rounding at a different scroll offset.
    let (w, h) = (frame.w() + 1., frame.h() + 1.);
    let area = Rect::new((ink.x0 - w, ink.y0 - h), (ink.x1 + w, ink.y1 + h));
    let mut samples = 0;
    for (index, stroke) in page.near(area).filter_map(|item| item.stroke()).enumerate() {
        if index == MAX_VISIBLE_STROKES { return false; }
        samples += stroke.samples.len();
        if samples > MAX_VISIBLE_SAMPLES { return false; }
    }
    true
}

fn indexed_in(rect: Rect, bounds: Rect) -> bool {
    let band = band_of(&bounds);
    bands_for(rect.y0, rect.y1).any(|b| b == band)
}

type ItemDelta<'a> = BTreeMap<Id, Option<&'a Arc<Item>>>;

fn history_frame(editor: &Editor, key: HistoryKey, head: &[Change]) -> Result<Option<Frame>, FrameIssue> {
    let undo = key.direction == Direction::Undo;
    let current = key.frame.scope.page;
    let target = |change: &Change| matches!(change, Change::Item { page, before, after, .. }
        if *page == current && (if undo { before } else { after }).is_some());
    if !head.iter().any(target) { return Ok(None); } // Removals, paper and other pages are unaffected.
    if head.len() > MAX_INDEX_VISITS { return Err(FrameIssue::Density); }
    let mut delta = ItemDelta::new();
    for i in 0..head.len() {
        let change = &head[if undo { head.len() - 1 - i } else { i }];
        if let Change::Item { page, id, before, after } = change {
            if *page == current { delta.insert(*id, (if undo { before } else { after }).as_ref()); }
        }
    }
    let page = editor.loaded_current_page().ok_or(FrameIssue::Pending)?;
    let paper = *editor.paper().ok_or(FrameIssue::Scope)?.look();
    query_indexed_frame(page, paper, key.frame, &delta).map(Some)
}

fn query_frame(editor: &Editor, tag: FrameTag) -> Result<Frame, FrameIssue> {
    let page = editor.loaded_current_page().ok_or(FrameIssue::Pending)?;
    let style = editor.paper().ok_or(FrameIssue::Scope)?;
    let paper = *style.look();
    let mut frame = query_indexed_frame(page, paper, tag, &ItemDelta::new())?;
    // Stored cuts remain a useful hint even for Long PDF, hidden guides
    // and cuts that cannot currently be used by the A4 planner.
    frame.paper_hints.has_manual_cuts = !style.breaks().is_empty();
    frame.paper_hints.used_for_new_pages = editor.uses_paper_default(&paper);
    frame.lowest = page.lowest_item().cloned();
    frame.outside = page.first_outside().cloned();
    Ok(frame)
}

fn query_indexed_frame(page: &Page, paper: Look, tag: FrameTag, delta: &ItemDelta<'_>) -> Result<Frame, FrameIssue> {
    crate::page_edit::text::with_text_budget(|text| frame_pass(page, paper, tag, delta, text))
}

fn frame_pass(page: &Page, paper: Look, tag: FrameTag, delta: &ItemDelta<'_>,
    mut text: crate::page_edit::text::TextBudget<'_>) -> Result<Frame, FrameIssue> {
    let rect = visible_rect(tag.spec)?;
    let mut out = Frame { paper_hints: PaperHints::default(), tag, paper, legacy_text: text.legacy, text_boxes: Vec::new(), ink: Vec::new(), images: Vec::new(), samples: 0, index_visits: 0, guides: None, page_name: String::new(), heading: None,
        lowest: None, scroll_min: page.scroll_min(), outside: None, width_span: None };
    let top = tag.spec.viewport.scroll_y_pt();
    let bottom = top + f64::from(tag.spec.height) / tag.spec.viewport.scale();
    // Overlay only the history entry's touched IDs, not the page. Unchanged items use the
    // original index; additions join its candidate stream according to their stored bounds.
    let base = page.view_candidates(rect).ok_or(FrameIssue::Unlocatable)?
        .filter(|item| !delta.contains_key(&item.id));
    let added = delta.values().filter_map(|&item| item);
    if added.clone().any(|item| item.bounds.is_empty()
        || ![item.bounds.x0, item.bounds.x1, item.bounds.y0, item.bounds.y1].into_iter().all(f32::is_finite))
    { return Err(FrameIssue::Unlocatable); }
    let expanded = |item: &Item| {
        let b = item.bounds;
        b.y0 < rect.y1 && b.y0 + crate::page_edit::text::MAX_HEIGHT > rect.y0
            && !indexed_in(rect, b)
    };
    let overhang = page.text_candidates().filter(|item| !delta.contains_key(&item.id) && expanded(item));
    let added = added.filter(|item| indexed_in(rect, item.bounds)
        || crate::page_edit::text::is_box(item) && expanded(item));
    for item in base.chain(overhang).chain(added) {
        if out.index_visits == MAX_INDEX_VISITS { return Err(FrameIssue::Density); }
        out.index_visits += 1;
        // The existing bounded band walk sees both sides before the horizontal cull.
        let b = item.bounds;
        if crate::page_edit::text::is_box(item) {
            if b.x0 < rect.x1 && b.x1 > rect.x0 {
                if !b.intersects(&rect) && !text.projection_crosses(item, rect).unwrap_or(false) { continue; }
                let projected = text.projected_picture_at(item, Some(rect), tag.spec.viewport.scale());
                let projected = match projected {
                    Some(Some(p)) => p,
                    Some(None) => continue,
                    None => return Err(FrameIssue::Unsupported(item.id)),
                };
                if out.text_boxes.len() >= 256 || item.id <= 0 { return Err(FrameIssue::Density); }
                let (bounds, picture) = projected;
                if f64::from(bounds.y1) >= top && f64::from(bounds.y0) <= bottom {
                    let (left, right) = out.width_span.get_or_insert((bounds.x0, bounds.x1));
                    *left = left.min(bounds.x0);
                    *right = right.max(bounds.x1);
                }
                out.images.push(PlacedImage { id: item.id, asset: -item.id, z: item.z, rect: bounds, picture });
                out.text_boxes.push(item.clone()); // exact committed preimage; don't mutate bounds
            } else if f64::from(b.y1) >= top && f64::from(b.y0) <= bottom {
                let (left, right) = out.width_span.get_or_insert((b.x0, b.x1));
                *left = left.min(b.x0);
                *right = right.max(b.x1);
            }
            continue;
        }
        if f64::from(b.y1) >= top && f64::from(b.y0) <= bottom && !matches!(item.body, crate::model::Body::Unknown { .. }) {
            let (left, right) = out.width_span.get_or_insert((b.x0, b.x1));
            *left = left.min(b.x0);
            *right = right.max(b.x1);
        }
        if !item.bounds.intersects(&rect) {
            continue;
        }
        if let crate::model::Body::Image { asset, rect, .. } = item.body {
            if rect.w() <= 0.0 || rect.h() <= 0.0 || !item.bounds.contains(&rect) {
                return Err(FrameIssue::Unsupported(item.id));
            }
            if let Some(picture) = page.pictures.get(&asset) {
                out.images.push(PlacedImage { id: item.id, asset, z: item.z, rect, picture: picture.clone() });
            } else if !delta.contains_key(&item.id) {
                // A redo after switching pages reloads its asset before committing.
                return Err(FrameIssue::Unsupported(item.id));
            }
            continue;
        }
        let stroke = item.stroke().ok_or(FrameIssue::Unsupported(item.id))?;
        if stroke.samples.len() > MAX_VISIBLE_STROKE_SAMPLES
            || out.ink.len() == MAX_VISIBLE_STROKES
            || out.samples + stroke.samples.len() > MAX_VISIBLE_SAMPLES
        {
            return Err(FrameIssue::Density);
        }
        if !(stroke.width_pt > 0.0 && stroke.width_pt <= MAX_DEMO_STROKE_WIDTH_PT)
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
        // Same threshold as the pen editor, folded into the bounded frame walk.
        out.paper_hints.faint_ink |= stroke.color.iter().zip(paper.paper).all(|(&c, p)| c.abs_diff(p) <= 32);
        out.ink.push(VisibleInk(item.clone()));
    }
    out.images.sort_unstable_by_key(|i| (i.z, i.id));
    out.ink.sort_unstable_by_key(|i| (i.z(), i.id()));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    #[test]
    fn invalid_or_old_view_settings_do_not_change_the_opening_page() {
        for value in ["", "42:2:100", "41:1:0:100", "42:2:3:100:4", "42:1:-1:0", "42:1:0:NaN",
                      "42:1:0:1000001", "42:2:inf:0", "42:0:0:0", "42:5:0:0"] {
            assert_eq!(decode_view(value, 42, false), None, "{value}");
        }
    }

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

    #[cfg(not(windows))]
    mod text397_budget {
        use super::*;
        use crate::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
        use crate::page_edit::text;

        // 19 short lines, 14 pt, 960 x 822 pixels when saved. The synthetic
        // native metric makes each line one row taller in the new projection.
        fn saved() -> Item {
            let mut editor = text::Editor::default();
            assert!(editor.paste_plain("x\u{e397}\n".repeat(19).trim_end()));
            let mut page = Page::new(1);
            let bounds = Rect::new((10., 10.), (490., 421.));
            PageEdit::Text(text::ChangeBox { before: None, doc: editor.doc, bounds })
                .plan(&mut page, &[], || 1).unwrap();
            let item = page.items[&1].as_ref().clone();
            assert_eq!(text::measure_saved(&item).unwrap().0.h(), 420.5);
            item
        }
        fn frame(page: &Page) -> Result<Frame, FrameIssue> {
            let tag = FrameTag { scope: Scope { opening: 1, page: 1, activation: 1 }, generation: 1,
                spec: ViewSpec { viewport: Viewport::new(1., 0.).unwrap(), width: 800, height: 600 } };
            query_indexed_frame(page, Look::default(), tag, &ItemDelta::new())
        }
        fn items(n: Id) -> Vec<Item> {
            let item = saved();
            (1..=n).map(|id| Item { id, z: id, ..item.clone() }).collect()
        }

        #[test]
        fn collection_retries_every_page_on_the_same_snapshot() {
            use crate::store::pdf::Snapshot;
            let t = Temp::new();
            let path = t.file();
            let editor = Editor::open(&path, 0).unwrap();
            assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
            let db = sqlite::Db::open_existing(&path).unwrap();
            let section = db.int("SELECT id FROM node WHERE kind=2", &[]).unwrap().unwrap();
            let (kind, data) = crate::model::encode_body(&saved().body);
            db.exec("WITH RECURSIVE seq(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM seq WHERE i<39)
                INSERT INTO node SELECT 100+i,parent,kind,'Box',i,0,'',0,0,NULL,style FROM node,seq WHERE kind=3").unwrap();
            db.run("INSERT INTO item SELECT 1000+id,id,?,1,10,10,490,421,0,NULL,0,? FROM node WHERE kind=3",
                &[kind.into(), data.as_slice().into()]).unwrap();
            let snapshot = Snapshot::open(&path, PdfTarget::Collection(section)).unwrap();
            // A new connection or a fresh transaction would now see no pages.
            db.exec("UPDATE node SET deleted=1 WHERE kind=3").unwrap();
            let (_, collection) = snapshot.plan(ExportMode::Continuous).unwrap();
            assert_eq!(collection.pages().len(), 40);
            assert_eq!(collection.sheets().len(), 40);
            assert_eq!(db.int("SELECT COUNT(*) FROM item WHERE data=? AND y1=421", &[data.as_slice().into()]).unwrap(), Some(40));
        }

        #[test]
        fn dense_frame_retries_even_cached_boxes_and_keeps_saved_preimages() {
            let all = items(40);
            let mut page = Page::new(1);
            page.load(all[..1].to_vec());
            assert_eq!(frame(&page).unwrap().images[0].picture.height(), 841);
            page.load(all[1..].to_vec());
            let full = frame(&page).unwrap();
            assert!(full.legacy_text);
            assert_eq!((full.images.len(), full.text_boxes.len()), (40, 40));
            for i in &full.images {
                assert_eq!(i.rect, all[0].bounds);
                assert_eq!((i.picture.width(), i.picture.height()), (960, 822));
                assert_eq!(i.picture.alpha().unwrap()[(12 + 18 * 42) * 960 + 12], 255);
            }
            for item in &all { assert_eq!(page.items[&item.id].as_ref(), item); }
            let mut small = Page::new(1);
            small.load(all[..1].to_vec());
            assert_eq!(frame(&small).unwrap().images[0].picture.height(), 841);
        }

        #[test]
        fn heading_can_exhaust_the_shared_budget_but_damage_never_requests_a_retry() {
            use crate::export_layout::{DocumentBuilder, ExportError};
            let mut all = items(40);
            // 31,991,640 modern pixels fit alone, but not with the heading.
            for i in &mut all { i.bounds.x1 = 485.5; }
            let style = crate::model::PageStyle::default();
            let heading = crate::model::PageHeading { name: "Title".into(), title_look: Default::default(), clipped: false,
                created_ms: 0, created: None, created_utc: false, date: None, top_pt: None, export: true };
            for preview in [true, false] {
                let mut passes = 0;
                let doc = DocumentBuilder::build(|doc| {
                    passes += 1;
                    doc.push_page(1, &style, &all, None)?.with_heading(Some(heading.clone()), preview)?.finish()
                }).unwrap();
                assert_eq!(passes, 2);
                let output = plan(&doc, ExportMode::Continuous).unwrap();
                assert!(output.sheet_heading(0).is_some());
                assert_eq!(output.sheet_images(0).len(), 40);
                assert!(output.sheet_images(0).all(|p| p.picture.as_ref().unwrap().height() == 822));
            }
            let crate::model::Body::Unknown { data, .. } = &mut all[0].body else { panic!() };
            data.clear();
            let mut passes = 0;
            let bad = DocumentBuilder::build(|doc| {
                passes += 1;
                doc.push_page(1, &style, &all, None)?.finish()
            });
            assert!(matches!(bad, Err(ExportError::InvalidItem { page_id: 1, item_id: 1 })));
            assert_eq!(passes, 1);
        }

        #[test]
        fn complete_plan_remeasures_every_box_and_refuses_overflow_in_both_modes() {
            let all = items(41);
            let style = crate::model::PageStyle::default();
            let inputs: Vec<_> = all.iter().map(|item| ExportPageInput {
                page_id: item.id, style: &style, items: std::slice::from_ref(item),
            }).collect();
            let document = ExportDocument::try_new(&inputs[..40]).unwrap();
            let output = plan(&document, ExportMode::Continuous).unwrap();
            assert_eq!(output.sheets().len(), 40);
            for sheet in 0..40 {
                let mut images = output.sheet_images(sheet);
                let image = images.next().unwrap();
                assert!(images.next().is_none());
                assert_eq!(image.rect, all[0].bounds);
                assert_eq!(image.picture.as_ref().unwrap().height(), 822);
            }
            assert!(matches!(ExportDocument::try_new(&inputs),
                Err(crate::export_layout::ExportError::InvalidItem { page_id: 41, item_id: 41 })));
            let mut page = Page::new(1);
            page.load(all);
            assert!(matches!(frame(&page), Err(FrameIssue::Unsupported(_))));
        }
    }

    #[test]
    fn dense_pdf_keeps_every_stroke_across_streams_or_refuses_the_whole_notebook() {
        use crate::export_layout::ExportMode;
        use crate::export_pdf::tests::streams;
        use crate::ink::Sample;
        use crate::store::pdf::Snapshot;
        let t = Temp::new();
        let path = t.file();
        let editor = Editor::open(&path, 0).unwrap();
        let page = editor.page_id().unwrap();
        assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
        let db = sqlite::Db::open_existing(&path).unwrap();
        let book = db.int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
        let snapshot = || Snapshot::open(&path, PdfTarget::Collection(book)).unwrap();
        db.exec("UPDATE node SET pos=0,style='lines=blank' WHERE kind=3").unwrap();
        let body = |highlighter| crate::model::encode_ink(&Stroke {
            samples: (20..52).map(|x| Sample { x: x as f32, y: 50., p: 0.5 }).collect(),
            width_pt: 2., color: [0,79,139], highlighter,
        });
        // Both old ceilings exactly; then 50k strokes visibly overlapping on
        // one sheet (too dense for a frame), and a last mark on a second page.
        for (start, n, mode) in [(1, 32_768, ExportMode::A4), (32_769, 50_000, ExportMode::Continuous)] {
            db.run("WITH RECURSIVE seq(i) AS (SELECT ? UNION ALL SELECT i+1 FROM seq WHERE i<?)
                INSERT INTO item SELECT 100+i,?,1,i,19,49,52,51,0,NULL,0,? FROM seq",
                &[(start as i64).into(), (n as i64).into(), page.into(), body(false).as_slice().into()]).unwrap();
            let extra = mode == ExportMode::Continuous;
            if extra {
                db.exec("INSERT INTO node SELECT 99,parent,kind,'Last',1,0,'',0,0,NULL,style FROM node WHERE kind=3").unwrap();
                db.run("INSERT INTO item VALUES(100,99,1,1,19,49,52,51,0,NULL,0,?)", &[body(true).as_slice().into()]).unwrap();
            }
            let plan = snapshot().plan(mode).unwrap().1;
            assert_eq!(plan.sheets().len(), 1 + usize::from(extra));
            let pdf = plan.encode_pdf().unwrap();
            let parts = streams(&pdf); // verifies xref, lengths and compressed bytes
            let batches = (n as usize).div_ceil(512); // 16,384 points per stream
            let ids: String = (0..batches).map(|i| format!(" {} 0 R", 5 + i * 2)).collect();
            assert!(String::from_utf8_lossy(&pdf).contains(&format!("/Contents [{ids} ]")));
            assert_eq!(parts.len(), batches + usize::from(extra));
            for (i, bytes) in parts[..batches].iter().enumerate() {
                let count = (n as usize - i * 512).min(512);
                let text = std::str::from_utf8(bytes).unwrap();
                assert!(bytes.len() < 512 * 1024);
                assert_eq!(text.matches("0.000000000 0.309803922 0.545098039 rg\n").count(), count);
                assert_eq!(text.matches("\nf\n").count(), count);
                assert_eq!(text.matches(" c\n").count(), count * 8); // both endpoints
            }
            if extra {
                let last = std::str::from_utf8(&parts[batches]).unwrap();
                assert!(last.contains("/HL gs\n0.000000000 0.309803922 0.545098039 rg\n"));
                assert_eq!(last.matches("\nf\n").count(), 1);
            }
        }
        db.exec("UPDATE item SET data=x'00' WHERE page=99").unwrap();
        assert_eq!(snapshot().plan(ExportMode::A4).err().unwrap(), "Page 2 could not be read or drawn");
    }

    #[test]
    fn grid_spacing_positions_both_axes_in_single_section_and_notebook_pdfs() {
        use crate::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
        use crate::export_pdf::{encode_pdf, tests::streams};
        use crate::model::PageStyle;
        let t = Temp::new();
        let path = t.file();
        let editor = Editor::open(&path, 0).unwrap();
        assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
        let db = sqlite::Db::open_existing(&path).unwrap();
        let book = db.int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
        let section = db.int("SELECT id FROM node WHERE kind=2", &[]).unwrap().unwrap();
        db.exec(&format!("UPDATE node SET pos=0,style='lines=grid;spacing=24' WHERE kind=3;
            INSERT INTO node VALUES
            (101,{section},3,'Normal',1,0,'',0,0,NULL,'lines=grid;spacing=33.12'),
            (102,{section},3,'Wide',2,0,'',0,0,NULL,'lines=grid;spacing=42'),
            (103,{section},3,'Custom',3,0,'',0,0,NULL,'lines=grid;spacing=14.17'),
            (104,{section},3,'Compressed',4,0,'',0,0,NULL,'lines=grid;spacing=8')")).unwrap();
        drop(db);
        let export = |id| crate::store::pdf::Snapshot::open(&path, PdfTarget::Collection(id)).unwrap().plan(ExportMode::A4).unwrap().1.encode_pdf().unwrap();
        let pdf = export(section);
        assert_eq!(pdf, export(book));
        assert!(String::from_utf8_lossy(&pdf).contains("/FlateDecode"));
        let sheets = streams(&pdf);
        let sizes = [24.0_f32, 33.12, 42., 14.17, 8.];
        assert_eq!(sheets.len(), sizes.len());
        for (page, spacing) in sheets.iter().zip(sizes) {
            let style = PageStyle::decode(&format!("lines=grid;spacing={spacing}"));
            let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items: &[] }]).unwrap();
            let single = encode_pdf(&plan(&doc, ExportMode::A4).unwrap()).unwrap();
            assert_eq!(page, &streams(&single)[0]);
            let commands = std::str::from_utf8(page).unwrap();
            for n in [1., 2.] {
                let center = n * f64::from(spacing);
                let (x, y) = (center - 0.375, 841.89 - center - 0.375);
                assert!(commands.contains(&format!("0.000000000 {y:.9} 595.280000000 0.750000000 re f")));
                assert!(commands.contains(&format!("{x:.9} 0.000000000 0.750000000 841.890000000 re f")));
            }
        }
    }

    #[test]
    fn fit_width_uses_the_vertical_slice_before_horizontal_culling_and_without_frame_padding() {
        let mut page = Page::new(1);
        let tag = FrameTag { scope: Scope { opening: 1, page: 1, activation: 1 }, generation: 1,
            spec: ViewSpec { viewport: Viewport::with_offset(2., 300., 200.).unwrap(), width: 100, height: 100 } };
        let frame = |page: &Page| query_indexed_frame(page, Look::default(), tag, &ItemDelta::new()).unwrap();
        assert_eq!(frame(&page).width_span, None);
        let mark = Item::ink(1, 1, Stroke { samples: vec![crate::ink::Sample { x: -40., y: 200., p: 0.5 }],
            color: [0; 3], width_pt: 2., highlighter: false });
        let left = mark.bounds.x0;
        let picture = |id, x, y| Item::image(id, id, id, Rect::new((x, y), (x + 80., y + 100.)));
        page.load(vec![mark, picture(2, 900., 244.), picture(3, 1700., 251.), picture(4, -500., 99.)]);
        let f = frame(&page);
        assert!(f.ink.is_empty() && f.images.is_empty());
        assert_eq!(f.width_span, Some((left, 980.)));
    }

    #[test]
    fn lift_index_admission_counts_off_right_candidates_before_intersection() {
        use crate::ink::Sample;
        let mut page = Page::new(1);
        let stroke = |x, y| Stroke { samples: vec![Sample { x, y, p: 0.5 }],
            color: [250, 230, 15], width_pt: 2.0, highlighter: true };
        let tag = FrameTag { scope: Scope { opening: 1, page: 1, activation: 1 }, generation: 1,
            spec: ViewSpec { viewport: Viewport::new(1.0, 0.0).unwrap(), width: 100, height: 100 } };
        let out = stroke(500.0, 20.0);
        assert!(page.load((0..MAX_INDEX_VISITS - 1).map(|id|
            Item::ink(id as Id + 1, id as i64, out.clone())).collect()));
        let tap = stroke(20.0, 20.0);
        let with_spare = query_indexed_frame(&page, Look::default(), tag, &ItemDelta::new()).unwrap();
        assert_eq!(with_spare.index_visits, MAX_INDEX_VISITS - 1);
        assert!(with_spare.ink.is_empty() && with_spare.lift_fits_index(&tap));
        assert!(page.load(vec![Item::ink(MAX_INDEX_VISITS as Id, MAX_INDEX_VISITS as i64, out)]));
        let full = query_indexed_frame(&page, Look::default(), tag, &ItemDelta::new()).unwrap();
        assert_eq!(full.index_visits, MAX_INDEX_VISITS);
        assert!(full.ink.is_empty() && !full.lift_fits_index(&tap));
        assert!(full.lift_fits_index(&stroke(20.0, 1_000.0))); // Another band adds no visit.
        let added = Arc::new(Item::ink(MAX_INDEX_VISITS as Id + 1, MAX_INDEX_VISITS as i64 + 1, tap));
        let prospective = ItemDelta::from([(added.id, Some(&added))]);
        assert!(matches!(query_indexed_frame(&page, Look::default(), tag, &prospective), Err(FrameIssue::Density)));
        assert!(page.load(vec![(*added).clone()]));
        assert!(matches!(query_indexed_frame(&page, Look::default(), tag, &ItemDelta::new()), Err(FrameIssue::Density)));
    }

    type Gate = (Bridge, Supervisor, Receiver<()>, mpsc::Sender<()>);
    fn delay(path: &Path, command: u32, panic_after: bool) -> Gate {
        let (entered_tx, entered) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        let mut count = 0;
        let (mut bridge, owner) = launch_with(path.to_owned(), 0, None, move || {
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
    #[test]
    fn tray39_stored_cut_hint_tracks_the_open_page_without_waiting_for_guides() {
        let t = Temp::new();
        let mut editor = Editor::open(&t.file(), 0).unwrap();
        let page = editor.page_id().unwrap();
        let hint = |e: &Editor| {
            let scope = Scope { opening: 1, page: e.page_id().unwrap(), activation: 1 };
            let tag = FrameTag { scope, generation: 1, spec: spec(0.) };
            let frame = query_frame(e, tag).unwrap();
            assert!(frame.page_guides().is_none());
            frame.paper_hints.has_manual_cuts
        };
        assert!(!hint(&editor));
        editor.change_paper(1, |style| { assert!(style.set_breaks(&[250.])); }).unwrap();
        assert!(hint(&editor));
        let blank = editor.apply_library_action(LibraryAction::NewPage, 2).unwrap().page.unwrap();
        assert_ne!(blank, page);
        assert!(!hint(&editor));
        editor.select_page(page, 3).unwrap();
        assert!(hint(&editor));
        editor.change_paper(4, |style| { assert!(style.set_breaks(&[])); }).unwrap();
        assert!(!hint(&editor));
        assert!(matches!(editor.close(5), CloseOutcome::Closed(r) if r.clean()));
    }

    #[test]
    fn setup_mixed_library_keeps_old_pages_and_unknown_style_parts_after_reopen() {
        let t = Temp::new();
        let mut editor = Editor::open(&t.file(), 0).unwrap();
        let plain = editor.page_id().unwrap();
        let left = editor.paper().unwrap().clone();
        let rtl = editor.apply_library_action(LibraryAction::NewPage, 1).unwrap().page.unwrap();
        let right = crate::model::PageStyle::decode("dir=rtl;edge=187.25;size=360x900;keep=3+4;other=v");
        editor.change_paper(2, |p| *p = right.clone()).unwrap();
        let canvas = editor.apply_library_action(LibraryAction::NewPage, 3).unwrap().page.unwrap();
        editor.change_paper(4, |p| p.setup(None, 800., None)).unwrap();
        let expanded = editor.paper().unwrap().clone();
        assert!(expanded.look().start.infinite());
        assert!(matches!(editor.close(5), CloseOutcome::Closed(r) if r.clean()));
        let mut editor = Editor::open(&t.file(), 6).unwrap();
        for (page, expected) in [(plain, &left), (rtl, &right), (canvas, &expanded), (rtl, &right)] {
            editor.select_page(page, 7).unwrap();
            assert_eq!(editor.paper(), Some(expected));
        }
        editor.change_paper(8, |p| p.setup(Some(false), 340., Some((10., 240.)))).unwrap();
        editor.change_paper(9, |p| p.setup(Some(true), 500., Some((200., 230.)))).unwrap();
        assert_eq!(editor.paper().unwrap().look(), right.look());
        assert!(editor.paper().unwrap().encode().contains("size=360x900;keep=3+4;other=v"));
        editor.select_page(canvas, 10).unwrap();
        assert_eq!(editor.paper(), Some(&expanded));
        assert!(matches!(editor.close(11), CloseOutcome::Closed(r) if r.clean()));
    }

    #[test]
    fn setup_history_freezes_item_bytes_in_every_quadrant_and_exports_the_same_cuts() {
        use crate::export_layout::ExportMode;
        use crate::ink::Sample;
        use PageSetup::*;
        let t = Temp::new();
        let mut editor = Editor::open(&t.file(), 0).unwrap();
        editor.change_paper(1, |style| {
            *style = crate::model::PageStyle::decode("dir=rtl;edge=247.5;lines=grid;future=v;breaks=250");
            style.setup(None, 400., None);
        }).unwrap();
        editor.flush(1);
        let points = [(-4100., -1600.), (6100., -800.), (-215.25, 200.), (550., 980.)];
        for (i, (x, y)) in points.into_iter().enumerate() {
            let token = editor.reserve_contact(i as u64 + 1, 2).unwrap();
            editor.accept_stroke(token, Stroke {
                color: [222,210,210], width_pt: 2., highlighter: false,
                samples: vec![Sample { x, y, p: 0.75 }, Sample { x: x + 24., y: y + 24., p: 0.9 }],
            }, 2).unwrap();
            assert_eq!(editor.flush(2).contact.unwrap().phase, ContactPhase::Durable);
        }
        assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));
        let bytes = || {
            let db = sqlite::Db::open_existing(&t.file()).unwrap();
            let mut rows = db.prepare("SELECT printf('%d:%d:%d:%!.26g:%!.26g:%!.26g:%!.26g:%s',id,page,z,x0,y0,x1,y1,hex(data)) FROM item ORDER BY id").unwrap();
            let mut values = Vec::new();
            while rows.next().unwrap() { values.push(rows.text(0)); }
            values
        };
        let before = bytes();
        assert_eq!(before.len(), points.len());
        let (mut bridge, owner) = launch(t.file(), 4).unwrap();
        assert!(matches!(event(&mut bridge), Update::Open(Ok(_))));
        present(&mut bridge);
        let initial = bridge.frame().unwrap().paper;
        assert!(initial.start.infinite() && initial.start.right());
        let set = |mode| Direction::SetSetup(mode, 96);
        for (i, (action, mode)) in [
            (set(Left), Left), (Direction::Undo, Infinite), (Direction::Redo, Left),
            (set(Right), Right), (set(Infinite), Infinite), (set(Right), Right),
            (set(Left), Left), (set(Right), Right), (set(Infinite), Infinite),
        ].into_iter().enumerate() {
            let now = 5 + i as i64 * 700;
            let key = bridge.try_history_checked(action, now, |_| true).unwrap();
            assert!(matches!(event(&mut bridge), Update::History(k, Ok(true)) if k == key));
            bridge.drive(now + 600, true);
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                bridge.try_status(now + 600).unwrap();
                let Update::Status(s) = event(&mut bridge) else { panic!("expected save proof") };
                if s.history == Some(HistoryReceipt { key, phase: SavePhase::Durable }) { break; }
                assert!(Instant::now() < deadline);
            }
            present(&mut bridge);
            let look = bridge.frame().unwrap().paper;
            assert_eq!(PageSetup::current(look.start), mode);
            if mode != Left { assert_eq!(look.start.edge(), initial.start.edge()); }
            assert_eq!(bytes(), before);
        }
        let frame = bridge.frame().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while frame.page_guides().is_none() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        let cuts = frame.page_guides().unwrap();
        let (_, plan) = frame.pdf_page().unwrap();
        assert!(plan.sheets().eq(cuts.sheets()));
        assert!(cuts.sheets()[0].start_y_pt < -1600.);
        assert!(cuts.sheets()[0].end_y_pt < 0.);
        let view = Viewport::with_offset(1., -4200., -1700.).unwrap();
        assert_eq!(cuts.visible(view, 5000), plan.end_guides());
        for pdf in [plan.replan(ExportMode::Continuous).unwrap(), plan.replan(ExportMode::A4).unwrap()] {
            for (x, y) in points {
                assert!(pdf.sheets().any(|sheet| sheet.source_left_pt < x as f64 && sheet.source_right_pt > x as f64 + 24.
                    && sheet.source_top_pt < y as f64 && sheet.end_y_pt > y as f64 + 24.));
            }
            assert!(crate::export_pdf::encode_pdf(&pdf).unwrap().starts_with(b"%PDF-"));
        }
        bridge.try_close(10000).unwrap();
        assert!(matches!(event(&mut bridge), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, .. } if recovery.clean()));
        let editor = Editor::open(&t.file(), 11000).unwrap();
        assert!(editor.paper().unwrap().encode().contains("future=v;breaks=250"));
        assert!(editor.paper().unwrap().look().start.infinite());
        assert_eq!(editor.ink().len(), points.len());
        assert_eq!(bytes(), before);
        assert!(matches!(editor.close(12000), CloseOutcome::Closed(r) if r.clean()));
    }

    #[test]
    fn heading398_title_owner_refusal_history_list_revision_and_reopen() {
        use crate::model::{PageStyle, TitleLook};
        use crate::page_edit::TitleChange;
        let t = Temp::new();
        let path = t.file();
        let mut editor = Editor::open(&path, 0).unwrap();
        let id = editor.page_id().unwrap();
        editor.apply_library_action(LibraryAction::Rename { id, name: "Before".into() }, 1).unwrap();
        editor.change_paper(2, |p| *p = PageStyle::decode("future=unchanged;date=2026-12-31T15:48;breaks=12")).unwrap();
        assert!(matches!(editor.close(1000), CloseOutcome::Closed(r) if r.clean()));
        let (mut bridge, owner) = launch(path.clone(), 1200).unwrap();
        assert!(matches!(event(&mut bridge), Update::Open(Ok(_))));
        assert_eq!(present(&mut bridge).scope.page, id);
        let revision = bridge.library_version().unwrap().revision;
        let old = bridge.frame().unwrap().heading().unwrap().clone();
        let look = TitleLook { font: "فونت;=% ,".into(), size: 28, color: Some([220, 10, 77]) };
        let change = TitleChange { before_name: old.name.clone(), after_name: "After".into(),
            before_look: old.title_look.clone(), after_look: look.clone() };
        let stale = TitleChange { before_look: look.clone(), ..change.clone() };
        let key = bridge.try_page_edit(PageEdit::Title(stale), 1201, |_| true).unwrap();
        assert!(matches!(event(&mut bridge), Update::History(k, Err(Reject::Stale)) if k == key));
        assert_eq!(bridge.library_version().unwrap().revision, revision);
        present(&mut bridge);
        let key = bridge.try_page_edit(PageEdit::Title(change), 1202, |_| true).unwrap();
        let settle = |b: &mut Bridge, key, now, step, name: &str, title_look: &TitleLook| {
            assert!(matches!(event(b), Update::History(k, Ok(true)) if k == key));
            b.try_status(now).unwrap();
            assert!(matches!(event(b), Update::Status(s) if s.history == Some(HistoryReceipt { key, phase: SavePhase::Durable })));
            let tag = present(b);
            assert_eq!(tag.scope.page, id);
            assert_eq!(b.library_version().unwrap().revision, revision + step);
            let h = b.frame().unwrap().heading().unwrap();
            assert_eq!(h.name, name);
            assert_eq!(&h.title_look, title_look);
            assert_eq!(h.date, old.date);
        };
        settle(&mut bridge, key, 1203, 1, "After", &look);
        let key = bridge.try_history_checked(Direction::Undo, 1204, |_| true).unwrap();
        settle(&mut bridge, key, 1205, 2, "Before", &old.title_look);
        let key = bridge.try_history_checked(Direction::Redo, 1206, |_| true).unwrap();
        settle(&mut bridge, key, 1207, 3, "After", &look);
        bridge.try_close(1208).unwrap();
        assert!(matches!(event(&mut bridge), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, contact: None, .. } if recovery.clean()));
        let mut editor = Editor::open(&path, 1300).unwrap();
        let saved = editor.page_heading().unwrap();
        assert_eq!(saved.name, "After");
        assert_eq!(saved.title_look, look);
        assert_eq!(saved.date, old.date);
        assert!(editor.paper().unwrap().encode().contains("future=unchanged"));
        assert_eq!(editor.paper().unwrap().breaks(), [12.]);
        assert!(matches!(editor.close(1400), CloseOutcome::Closed(r) if r.clean()));
    }

    #[test]
    fn heading395_owner_checked_write_rename_toggle_undo_reset_and_reopen() {
        use crate::model::{PageMinute, PageStyle};
        let t = Temp::new();
        let (mut bridge, owner) = launch(t.file(), 0).unwrap();
        assert!(matches!(event(&mut bridge), Update::Open(Ok(_))));
        let id = present(&mut bridge).scope.page;
        let frame = bridge.frame().unwrap();
        assert_eq!(frame.last_writing(), None);
        assert_eq!(frame.scroll_min, (0., 0.));
        assert_eq!(frame.edit_min(), (0., -75.));
        let h = frame.heading().unwrap().clone();
        assert!(!h.export && h.date.is_none() && h.created.is_some() && !h.clipped);
        let date = PageStyle::decode("date=2026-12-31T15:48").page_date().unwrap();
        let set = |before, after| Direction::SetPageDate { before, after };
        for (dir, result) in [
            (set(None, Some(PageMinute { minute: 60, ..date })), Err(Reject::Protocol)),
            (set(Some(date), None), Err(Reject::Stale)),
            (set(None, Some(date)), Err(Reject::HistoryNotDrawable)),
        ] {
            let key = bridge.try_history_checked(dir, 1, |_| false).unwrap();
            let expected = result;
            assert!(matches!(event(&mut bridge), Update::History(k, r) if k == key && r == expected));
            present(&mut bridge);
        }
        let key = bridge.try_history_checked(set(None, None), 2, |_| true).unwrap();
        assert!(matches!(event(&mut bridge), Update::History(k, Ok(false)) if k == key));
        bridge.try_status(3).unwrap();
        assert!(matches!(event(&mut bridge), Update::Status(s) if !s.can_undo && s.history.is_none()));
        present(&mut bridge);
        let edit = |bridge: &mut Bridge, dir, now, expected| {
            let key = bridge.try_history_checked(dir, now, |_| true).unwrap();
            assert!(matches!(event(bridge), Update::History(k, Ok(true)) if k == key));
            bridge.drive(now + 600, true);
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                bridge.try_status(now + 600).unwrap();
                let Update::Status(s) = event(bridge) else { panic!("expected save proof") };
                if s.history == Some(HistoryReceipt { key, phase: SavePhase::Durable }) { break; }
                assert!(Instant::now() < deadline);
            }
            present(bridge);
            let heading = bridge.frame().unwrap().heading().unwrap();
            assert_eq!(heading.date, expected);
            assert_eq!(heading.created_ms, h.created_ms);
        };
        edit(&mut bridge, set(None, Some(date)), 4, Some(date));
        let name = "ف".repeat(128);
        for action in [LibraryAction::Rename { id, name: name.clone() }, LibraryAction::SetTitleDateExport(true)] {
            let revision = bridge.library_version().unwrap().revision;
            let frame = bridge.frame().unwrap().tag;
            let key = bridge.try_library_action(revision, frame, action, 700).unwrap();
            assert!(matches!(event(&mut bridge), Update::Library(LibraryUpdate { key: k, result: LibraryResult::Action(Ok(_)), .. }) if key == k));
            assert_eq!(bridge.library_version().unwrap().revision, revision + 1);
            present(&mut bridge);
        }
        let f = bridge.frame().unwrap();
        assert_eq!(f.page_name().chars().count(), 56);
        assert_eq!(f.heading().unwrap().name, name);
        assert!(f.heading().unwrap().export && !f.heading().unwrap().clipped);
        edit(&mut bridge, Direction::Undo, 800, None);
        bridge.try_status(1401).unwrap();
        assert!(matches!(event(&mut bridge), Update::Status(s) if !s.can_undo && s.can_redo));
        edit(&mut bridge, Direction::Redo, 1500, Some(date));
        edit(&mut bridge, set(Some(date), None), 2200, None);
        assert_eq!(bridge.frame().unwrap().heading().unwrap().effective(), h.created);
        edit(&mut bridge, Direction::Undo, 2900, Some(date));
        bridge.try_close(3600).unwrap();
        assert!(matches!(event(&mut bridge), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, contact: None, .. } if recovery.clean()));
        let mut editor = Editor::open(&t.file(), 3700).unwrap();
        let saved = editor.page_heading().unwrap();
        assert_eq!(saved.name, name);
        assert_eq!(saved.date, Some(date));
        assert!(saved.export);
        assert!(matches!(editor.close(3800), CloseOutcome::Closed(r) if r.clean()));
    }

    #[test]
    fn heading397_date_override_keeps_unusable_creation_through_undo_redo() {
        use crate::model::PageStyle;
        let t = Temp::new();
        let path = t.file();
        let editor = Editor::open(&path, 0).unwrap();
        let page = editor.page_id().unwrap();
        assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
        let db = sqlite::Db::open_existing(&path).unwrap();
        db.run("UPDATE node SET created=? WHERE id=?", &[i64::MAX.into(), page.into()]).unwrap();
        drop(db);
        let (mut bridge, owner) = launch(path.clone(), 0).unwrap();
        assert!(matches!(event(&mut bridge), Update::Open(Ok(_))));
        present(&mut bridge);
        assert_eq!(bridge.frame().unwrap().heading().unwrap().effective(), None);
        let date = PageStyle::decode("date=2027-01-01T10:20").page_date().unwrap();
        for (now, direction, expected) in [(1, Direction::SetPageDate { before: None, after: Some(date) }, Some(date)),
            (701, Direction::Undo, None), (1401, Direction::Redo, Some(date))]
        {
            let key = bridge.try_history_checked(direction, now, |_| true).unwrap();
            assert!(matches!(event(&mut bridge), Update::History(k, Ok(true)) if k == key));
            bridge.drive(now + 600, true);
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                bridge.try_status(now + 600).unwrap();
                let Update::Status(s) = event(&mut bridge) else { panic!("expected save proof") };
                if s.history == Some(HistoryReceipt { key, phase: SavePhase::Durable }) { break; }
                assert!(Instant::now() < deadline);
            }
            present(&mut bridge);
            let heading = bridge.frame().unwrap().heading().unwrap();
            assert_eq!(heading.effective(), expected);
            assert_eq!(heading.created, None);
            assert_eq!(heading.created_ms, i64::MAX);
        }
        bridge.try_close(2101).unwrap();
        assert!(matches!(event(&mut bridge), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, contact: None, .. } if recovery.clean()));
        let db = sqlite::Db::open_reader(&path).unwrap();
        assert_eq!(db.int("PRAGMA user_version", &[]).unwrap(), Some(3));
        let mut row = db.prepare("SELECT created,style FROM node WHERE id=?").unwrap();
        row.bind(&[page.into()]).unwrap();
        assert!(row.next().unwrap());
        assert_eq!(row.int(0), i64::MAX);
        assert_eq!(PageStyle::decode(&row.text(1)).page_date(), Some(date));
    }

    #[test]
    fn direct_paper_refusal_and_no_change_do_not_enter_history() {
        use crate::page::Spacing;
        let t = Temp::new();
        let (mut bridge, owner) = launch(t.file(), 0).unwrap();
        assert!(matches!(event(&mut bridge), Update::Open(Ok(_))));
        present(&mut bridge);
        let original = bridge.frame().unwrap().paper;
        let grid = Direction::SetPaper(PaperChoice { lines: Lines::Grid, spacing: Some(Spacing::Narrow) });
        let key = bridge.try_history_checked(grid, 1, |preview| {
            assert_eq!(preview.paper.lines, Lines::Grid);
            assert_eq!(preview.paper.spacing, Spacing::Narrow.points());
            false
        }).unwrap();
        assert!(matches!(event(&mut bridge), Update::History(k, Err(Reject::HistoryNotDrawable)) if k == key));
        present(&mut bridge);
        assert_eq!(bridge.frame().unwrap().paper, original);
        let same = Direction::SetPaper(PaperChoice { lines: original.lines, spacing: None });
        let key = bridge.try_history_checked(same, 2, |_| true).unwrap();
        assert!(matches!(event(&mut bridge), Update::History(k, Ok(false)) if k == key));
        bridge.try_status(3).unwrap();
        assert!(matches!(event(&mut bridge), Update::Status(s) if !s.can_undo && s.history.is_none()));
        bridge.try_close(4).unwrap();
        assert!(matches!(event(&mut bridge), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed { recovery, contact: None, .. } if recovery.clean()));
    }

    #[test]
    fn a4_guides_use_offscreen_committed_ink_without_changing_proof_or_store() {
        use crate::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
        use crate::ink::Sample;
        let t = Temp::new();
        let mut editor = Editor::open(&t.file(), 0).unwrap();
        let token = editor.reserve_contact(1, 0).unwrap();
        editor.accept_stroke(token, Stroke {
            color: [240, 240, 240], width_pt: 2.0, highlighter: false,
            samples: vec![Sample { x: 25.0, y: 824.0, p: 0.75 }, Sample { x: 43.0, y: 856.0, p: 0.75 }],
        }, 1).unwrap();
        assert_eq!(editor.flush(2).contact.unwrap().phase, ContactPhase::Durable);
        let page = editor.loaded_current_page().unwrap();
        let id = page.id;
        let stored = page.items.values().map(|item| item.as_ref().clone()).collect::<Vec<_>>();
        let style = editor.paper().unwrap().clone();
        let expected = plan(&ExportDocument::try_new(&[ExportPageInput {
            page_id: id, style: &style, items: &stored,
        }]).unwrap(), ExportMode::A4).unwrap();
        assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));

        let (mut bridge, owner) = launch(t.file(), 4).unwrap();
        assert!(matches!(event(&mut bridge), Update::Open(Ok(_))));
        let tag = present(&mut bridge);
        let frame = bridge.frame().unwrap();
        assert!(frame.ink.is_empty(), "the cut-moving stroke must be offscreen");
        let deadline = Instant::now() + Duration::from_secs(3);
        let guides = loop {
            if let Some(guides) = frame.page_guides() { break guides; }
            assert!(Instant::now() < deadline, "guide worker did not publish");
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(guides.visible(tag.spec.viewport, 3_000), expected.end_guides());
        let (_, exported) = frame.pdf_page().unwrap();
        assert_eq!(exported.end_guides(), guides.visible(tag.spec.viewport, 3_000));
        assert_eq!(crate::export_pdf::encode_pdf(&exported), crate::export_pdf::encode_pdf(&expected));
        assert!(expected.end_guides()[0].y_pt < 824.0);
        assert!(bridge.is_presented(tag), "guide completion must not retire paint proof");
        // A 2x zoom plus both pan offsets now puts the formerly offscreen ink in view.
        let zoomed = ViewSpec { viewport: Viewport::with_offset(2.0, 10.0, 816.0).unwrap(), ..tag.spec };
        let next = bridge.try_prepare_view(tag, zoomed, 5).unwrap();
        assert!(matches!(event(&mut bridge), Update::PreparedView(t, Ok(())) if t == next));
        bridge.adopt_prepared_view(tag, next).unwrap();
        bridge.mark_presented(next).unwrap();
        let moved = bridge.frame().unwrap();
        assert_eq!(moved.ink.len(), 1);
        let (_, after) = moved.pdf_page().unwrap();
        assert_eq!(crate::export_pdf::encode_pdf(&after).unwrap(), crate::export_pdf::encode_pdf(&exported).unwrap());
        bridge.try_close(5).unwrap();
        assert!(matches!(event(&mut bridge), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), OwnerExit::Closed {
            cause: ExitCause::RequestedClose, recovery, contact: None,
        } if recovery.clean()));

        let editor = Editor::open(&t.file(), 6).unwrap();
        assert_eq!(editor.paper(), Some(&style));
        let page = editor.loaded_current_page().unwrap();
        assert_eq!(page.id, id);
        let reopened = page.items.values().map(|item| item.as_ref().clone()).collect::<Vec<_>>();
        assert_eq!(reopened, stored);
        let without_display = plan(&ExportDocument::try_new(&[ExportPageInput {
            page_id: id, style: editor.paper().unwrap(), items: &reopened,
        }]).unwrap(), ExportMode::A4).unwrap();
        assert_eq!(without_display.end_guides(), expected.end_guides());
        assert!(without_display.sheets().eq(expected.sheets()));
        assert!(matches!(editor.close(7), CloseOutcome::Closed(r) if r.clean()));
    }

    #[test]
    fn library_rejects_crossed_reply_class_or_wrong_proved_page() {
        for query_as_action in [true, false] {
            let t = Temp::new();
            let (mut bridge, owner) = launch(t.file(), 0).unwrap();
            assert!(matches!(event(&mut bridge), Update::Open(Ok(_))));
            let version = bridge.library_version().unwrap().clone();
            let frame = if query_as_action { None } else { Some(present(&mut bridge)) };
            let intent = frame.map_or(LibraryIntent::Query(root_library_query()), LibraryIntent::Page);
            let key = LibraryKey { id: bridge.next, scope: version.scope, revision: version.revision, intent };
            let result = LibraryResult::Action(Ok(LibraryReceipt {
                changed: false,
                affected: vec![],
                created: None,
                page: if query_as_action { version.scope.page } else { None },
            }));
            assert!(matches!(bridge.apply_reply(Kind::Library(key), ResultBody::Library(LibraryUpdate {
                key, result, recovery: None, version,
            })), Update::Protocol));
            assert_eq!(bridge.try_close(1), Err(TryError::Disconnected));
            drop(bridge);
            let OwnerExit::Live { cause: ExitCause::EndpointLost, editor, contact: None } = owner.join().unwrap()
                else { panic!("the original owner must be retained") };
            assert!(matches!(editor.close(1), CloseOutcome::Closed(r) if r.clean()));
        }
    }

    #[test]
    fn recovery_uncertain_boundary_retains_original_editor_and_refuses_replay() {
        use crate::sqlite::Db;
        let t = Temp::new();
        let path = t.file();
        let initial = Editor::open(&path, 0).unwrap();
        let page = initial.page_id().unwrap();
        assert!(matches!(initial.close(0), CloseOutcome::Closed(r) if r.clean()));
        Db::open_existing(&path).unwrap().run("UPDATE node SET deleted=10 WHERE id=?", &[page.into()]).unwrap();
        let mut editor = Editor::open(&path, 1).unwrap();
        assert!(editor.page_id().is_none() && verified_save(&editor.flush(1)));
        let scope = LibraryScope { opening: editor.opening_session(), activation: 1, page: None };
        let palette = editor.library_snapshot(root_library_query()).unwrap().pens;
        let mut live = Live { editor, scope, recovery_grant: None, current_frame: None, prepared_frame: None, lease: None, history: None,
            revision: 1, palette, library_uncertain: false };
        let query = LibraryQuery::Trash { offset: 0, limit: 1 };
        let lookup = LibraryKey { id: 1, scope, revision: 1, intent: LibraryIntent::Query(query) };
        let proof = live.library(lookup, LibraryPayload::Query(query), 1).recovery.unwrap();
        let action = LibraryKey { id: 2, scope, revision: 1, intent: LibraryIntent::Recovery(proof) };
        // Inject only at I's typed result boundary. This tests I's no-replay/owner custody
        // response, not whether B can reach a committed-but-unreadable Restore.
        assert!(matches!(live.finish_library_action(Err(LibraryError::Uncertain("synthetic result".into()))), LibraryResult::Uncertain));
        let (requests, rx) = mpsc::sync_channel(MAILBOX);
        let (tx, replies) = mpsc::sync_channel(MAILBOX);
        let close = Request { serial: 3, kind: Kind::Close, now: 3 };
        requests.try_send(Envelope { request: close, payload: None }).ok().unwrap();
        assert!(matches!(live.library(action, LibraryPayload::Action(LibraryAction::Restore { id: page }), 2).result, LibraryResult::Uncertain));
        assert!(live.recovery_grant.is_none());
        let stop = owner_loop(&mut live, 2, &rx, &tx, &Signals::default(), &mut || {});
        let OwnerExit::Live { cause: ExitCause::Handoff, editor, contact: None } = finish_live(live, stop, &tx)
            else { panic!("the same page-less owner must survive an uncertain close") };
        assert!(matches!(replies.try_recv(), Ok(Reply::Answer(request, ResultBody::Quit(Quit::NeedsOwner))) if request == close));
        assert_eq!(editor.opening_session(), scope.opening);
        assert!(editor.page_id().is_none());
        assert_eq!(Db::open_existing(&path).unwrap().int("SELECT deleted FROM node WHERE id=?", &[page.into()]).unwrap(), Some(10));
        assert!(matches!(editor.close(4), CloseOutcome::Closed(r) if r.clean())); // no actual B fault was injected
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
            activation: 1,
        };
        let valid = FrameTag {
            scope,
            generation: 1,
            spec: spec(0.0),
        };
        let mut live = Live {
            editor,
            scope: scope.into(),
            recovery_grant: None,
            current_frame: None,
            prepared_frame: None,
            lease: None,
            history: None,
            revision: 1,
            palette: PenPalette::default(),
            library_uncertain: false,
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
        assert_eq!(live.history(key, 3, None), Err(Reject::Stale));
        key.frame = FrameTag {
            scope: Scope {
                opening: scope.opening + 1,
                ..scope
            },
            ..valid
        };
        assert_eq!(live.history(key, 4, None), Err(Reject::Stale));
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
        assert_eq!(live.history(key, 5, None), Err(Reject::Stale));
        let db = sqlite::Db::open_existing(&path).unwrap();
        assert_eq!(db.int("SELECT count(*) FROM item", &[]).unwrap(), Some(1));
        let fresh = FrameTag {
            generation: 3,
            ..valid
        };
        assert!(live.frame(fresh, 6).is_ok());
        key.frame = fresh;
        assert_eq!(live.history(key, 7, None), Ok(true));
        assert_eq!(live.editor.flush(8).unverified_ink, 0);
        assert_eq!(db.int("SELECT count(*) FROM item", &[]).unwrap(), Some(0));
        assert!(matches!(live.editor.close(9), CloseOutcome::Closed(r) if r.clean()));
    }
}
