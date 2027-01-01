//! Portable, single-owner writing session. No device input, viewport, or timers are created here.
//!
//! Keep the library in an app-owned local folder. While open, this session owns the Store and its
//! editor lock. Retry means draining that Store's original ordered queue, not issuing the operations
//! again. A close report is detached evidence: a new Store cannot establish history continuity from
//! a path, identity, or ID allocator value, so there is deliberately no API to submit a close report.
//!
//! The viewport owns the volatile preview. Its absence is never a disposition. Bind an editor token
//! at contact start and submit only the entire Stroke returned by a successful ink lift. Retracted,
//! invalid and blocked contacts must be explicitly discarded; no contact path writes Op::Draft.

use crate::backup::daily_backup_with;
use crate::ink::{Sample, Stroke};
use crate::library::{Library, LibraryAction, LibraryError, LibraryPlan, LibraryQuery, LibraryReceipt, LibrarySnapshot};
use crate::model::{Body, Change, Edit, Id, Item, Kind, Lines, Node, PageStyle};
use crate::page::Page;
use crate::sqlite::{Db, Error};
use crate::store::{estimated_op_bytes, ops_of, unix_ms, Event, IndexedRefusal, LibraryProof, LibraryWriteResult, Op, Refused, Store};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::TryRecvError;
use std::sync::Arc;

mod history;
mod restore;
mod images;
use history::PageHistory;

const VIEW_KEY: &str = "nightink.view.v1";
use crate::demo_presets::LaserStyle;
const LASER_KEY: &str = "davaat.laser.v1";
const TYPOGRAPHY_KEY: &str = "nightink.typography.v1";
const ERASER_KEY: &str = "nightink.eraser.v1";
pub const RETRY_MS: i64 = 500;
pub const VOLATILE_INK_NOTICE: &str = "An in-progress stroke is not saved. A hard exit can lose it. Completed strokes save automatically; keep Davaat open until they are saved.";
pub const BACKUP_MS: i64 = 20 * 60 * 60 * 1_000;
const BACKUP_ERROR_MS: i64 = 60 * 1_000;
pub const MAX_STROKE_SAMPLES: usize = 16_384;
const MAX_OUTSTANDING_OPS: usize = 256;
// One verified transaction, not 4,096 outstanding queue entries.
pub(crate) const MAX_ATOMIC_ITEMS: usize = 4096;
// Only a room pull can originate a larger edit. No new rows, fragments or
// assets; still 8 MiB each way, including before any geometry is copied.
pub(crate) const MAX_ROOM_ITEMS: usize = 8192;
const MAX_OUTSTANDING_BYTES: usize = 8 * 1024 * 1024;
// One complete Held lift always fits once the earlier shadow has drained.
const _: () = assert!(std::mem::size_of::<Op>() + std::mem::size_of::<Item>()
    + MAX_STROKE_SAMPLES * std::mem::size_of::<Sample>() <= MAX_OUTSTANDING_BYTES);
pub(crate) const MAX_COORD: f32 = 1_000_000.0;
pub(crate) const MAX_WIDTH: f32 = 512.0;

/// Session generation binds the library/Store, not just its path or persisted identity. The item
/// reservation also binds page, stacking position, and this occurrence of the caller's contact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContactToken {
    session: u64,
    contact: u64,
    page: Id,
    id: Id,
    z: i64,
}

impl ContactToken {
    pub fn contact(self) -> u64 { self.contact }
    pub fn page(self) -> Id { self.page }
    pub fn id(self) -> Id { self.id }
    pub fn z(self) -> i64 { self.z }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContactPhase {
    Preview,
    /// A rejected whole lift is sticky; no shorter prefix can now be accepted for this contact.
    BlockedPreview,
    /// A valid whole lift is in editor custody, but has not entered Store's write queue.
    Held,
    Pending,
    Durable,
    Discarded,
    Refused,
    Uncertain,
}

impl ContactPhase {
    fn settled(self) -> bool { matches!(self, Self::Durable | Self::Discarded) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContactStatus {
    pub token: ContactToken,
    pub phase: ContactPhase,
}

/// The editor did not accept this exact payload. It is returned to the adapter, not truncated.
#[derive(Debug)]
pub struct UnacceptedStroke {
    pub error: EditError,
    pub stroke: Stroke,
}

#[derive(Clone, Copy, Debug)]
pub struct Ink<'a> {
    pub id: Id,
    pub z: i64,
    pub stroke: &'a Stroke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditError {
    NoPage,
    UnsupportedPage,
    HistoryBlocked,
    HistoryNeedsTargetPage,
    ActiveContact,
    ContactUnresolved,
    StaleContact,
    AlreadyFinalized,
    InvalidInk,
    PageTooLong,
    StrokeFull,
    SaveBlocked,
    QueueFull,
    IdsExhausted,
    ZOrderExhausted,
    StoreUnavailable,
    PictureLimit,
    PictureNotSaved,
}

#[derive(Debug)]
pub enum SelectError {
    Edit(EditError),
    Read(Error),
    Library(LibraryError),
}

#[derive(Clone, Debug)]
pub struct OpenInfo {
    pub created: bool,
    pub starter_created: bool,
    pub recovered_stroke: bool,
    pub kept_draft: Option<String>,
    pub old_copy: Option<PathBuf>,
    pub checkpoint_copy: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftNotice {
    pub id: Id,
    pub page: Id,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveStatus {
    pub waiting_ops: usize,
    /// Store's waiting-byte estimate. Admission instead includes the entire unacknowledged
    /// editor shadow, so a save barrier may be needed even when this counter reaches zero.
    pub waiting_bytes: usize,
    /// Final submitted ink intents not yet confirmed on the original Store. An empty saver queue
    /// and a Durable contact from a past lift do not prove a later undo/redo.
    pub unverified_ink: usize,
    /// A refusal needs attention even if its payload has already been handed to the caller.
    pub repair_required: bool,
    pub retained_refusals: usize,
    pub last_refusal: Option<String>,
    /// A retry succeeded, but previous undo/redo history was not proven against the reloaded state.
    pub history_reset: bool,
    pub blocked: Option<String>,
    pub contact: Option<ContactStatus>,
    pub read_error: Option<String>,
}

/// Bytes and MIME as stored/submitted, not a decoded image. Multiple copies of the same ID can
/// have different bytes if a write was refused; the caller must not guess which one to replay.
#[derive(Clone, Debug)]
pub struct SavedAsset {
    pub id: Id,
    pub mime: Vec<u8>,
    pub bytes: Arc<Vec<u8>>,
}

/// In-memory custody of writes requiring attention, not a journal or a replay authorization.
/// Keep this value until it can be repaired or exported. Dropping it does not save it to disk.
#[derive(Debug, Default)]
#[must_use = "keep the recovery report until its contents have been addressed"]
pub struct Recovery {
    pub source: PathBuf,
    pub waiting: Vec<Op>,
    /// A finalized whole stroke that never entered Store's queue.
    pub held: Option<Op>,
    pub contact: Option<ContactStatus>,
    pub refused: Vec<Refused>,
    /// Writes whose exact outcome could not be verified on their original Store.
    pub uncertain: Vec<Op>,
    pub assets: Vec<SavedAsset>,
    pub why: Option<String>,
}

impl Recovery {
    pub fn clean(&self) -> bool {
        self.waiting.is_empty() && self.held.is_none() && self.refused.is_empty() && self.uncertain.is_empty() && self.why.is_none()
            && self.contact.is_none_or(|s| s.phase.settled())
    }
}

#[must_use = "a blocked close returns the live editor; a closed session may return unsaved writes"]
pub enum CloseOutcome {
    Closed(Recovery),
    StillOpen { editor: Box<Editor>, why: String },
}

#[derive(Debug, PartialEq, Eq)]
pub enum BackupOutcome {
    NotDue,
    Deferred,
    Checked(Option<PathBuf>),
    Failed(String),
}

struct ContactSlot {
    status: ContactStatus,
    whole: Option<Arc<Item>>,
}

impl ContactSlot {
    fn op(&self) -> Option<Op> {
        self.whole.as_ref().map(|item| Op::PutItem { page: self.status.token.page, item: item.clone() })
    }
}

// Kept by the editor before the Store sees the request. This is custody, not a second write
// queue: even a failed proof or a disconnected writer can never cause the plan to be resubmitted.
struct LibraryHold {
    plan: Arc<LibraryPlan>,
    proof: Option<Arc<LibraryProof>>,
    why: String,
}

#[derive(Clone, Copy)]
struct HeadingPin {
    page: Id,
    start: crate::model::WritingStart,
    top: Option<f32>,
    created: Option<crate::model::PageMinute>,
    retry_created_at: Option<i64>,
}
impl HeadingPin {
    fn matches(self, page: Id, start: crate::model::WritingStart) -> bool {
        self.page == page && self.start.right() == start.right() && self.start.edge() == start.edge()
    }

    fn creation(&mut self, ms: i64, now: i64,
        local: impl FnOnce(i64) -> Option<crate::model::PageMinute>) -> (Option<crate::model::PageMinute>, bool)
    {
        if self.retry_created_at.is_some_and(|at| now >= at) {
            self.retry_created_at = if let Some(value) = local(ms) {
                self.created = Some(value);
                None
            } else {
                // The exact UTC minute is already available. Retry only on an
                // ordinary frame request, at most once per second, never on a timer.
                Some(now.saturating_add(1000))
            };
        }
        // A pending local retry means the cached minute is still the UTC fallback.
        (self.created, self.retry_created_at.is_some())
    }
}

/// One editor owns the Store, optimistic model, and undo history. Only one caller drives it.
/// `open`, selection, explicit flush/retry, backup and close may block on SQLite. An adapter
/// should keep those calls away from the UI thread. Feed `tick` logical milliseconds regularly.
/// Always use `close` explicitly; dropping the value cannot return refused or pending operations.
#[must_use = "use Editor::close to receive any unsaved writes"]
pub struct Editor {
    store: Store,
    library: Library,
    page: Option<Page>,
    heading_pin: Option<HeadingPin>,
    visit_started: i64,
    wrote: bool,
    history: PageHistory,
    // Shared immutable originals, never flattened display geometry. Image items
    // reference the same stored asset as history, retained until clean close.
    clipboard: Vec<Arc<Item>>,
    cut_source: Option<Id>,
    opened: OpenInfo,
    remaining_ids: u32,
    session: u64,
    contact: Option<ContactSlot>,
    now: i64,
    next_flush: Option<i64>,
    next_backup: i64,
    // Keep an exact copy of submitted operations until a barrier proves they are durable. This
    // is never a second write queue. It preserves asset payloads and covers an uncertain close.
    submitted: Vec<Op>,
    // The admission budget covers this entire unacknowledged shadow, even after the worker
    // drains some of it. Every waiting Store operation is already counted in this shadow.
    submitted_bytes: usize,
    submitted_start: u64,
    // These absolute positions distinguish identical payloads from recurring undo/redo.
    // All three collections are bounded by the current shadow; refusal stops new edits.
    refused: Vec<IndexedRefusal>,
    refused_positions: BTreeSet<u64>,
    verified_ink: BTreeSet<u64>,
    proof_failure: Option<String>,
    repair_required: bool,
    last_refusal: Option<String>,
    blocked: Option<String>,
    reload: bool,
    history_reset: bool,
    read_error: Option<String>,
    worker_lost: bool,
    pending_library: Option<LibraryHold>,
}

impl Editor {
    pub fn open_now(path: &Path) -> Result<Self, Error> {
        Self::open(path, unix_ms())
    }

    pub fn open(path: &Path, now: i64) -> Result<Self, Error> {
        Self::open_with_wake(path, now, || {})
    }

    fn open_with_wake(path: &Path, now: i64, wake: impl Fn() + Send + 'static) -> Result<Self, Error> {
        Self::open_with_backup(path, now, wake, None)
    }

    pub(crate) fn open_with_backup(path: &Path, now: i64, wake: impl Fn() + Send + 'static, desktop: Option<crate::backup::DesktopBackup>) -> Result<Self, Error> {
        let session = reserve_session_generation()?;
        let now = logical_time(now);
        let (store, contents) = Store::open_with_backup(path, wake, desktop)?;
        let mut opened = OpenInfo {
            created: contents.created,
            starter_created: false,
            recovered_stroke: contents.recovered_stroke,
            kept_draft: contents.kept_draft.clone(),
            old_copy: contents.old_copy.clone(),
            checkpoint_copy: contents.checkpoint_copy.clone(),
        };
        let mut library = Library::new(contents);
        let mut starter = vec![];
        let mut starter_bytes = 0;
        let mut read_error = None;
        // If a starter was interrupted before any content was committed, a later fresh opening
        // can still start writing. Never do this over orphaned items, assets or preserved drafts.
        let blank = if !library.nodes.is_empty() { false } else if opened.created { true } else {
            match empty_library(&store) {
                Ok(empty) => empty,
                Err(e) => { read_error = Some(e.to_string()); false }
            }
        };
        let page = if blank {
            let (id, edit) = library.starter();
            starter = ops_of(&edit);
            starter_bytes = queue_bytes(0, 0, &starter).map_err(|_| Error {
                code: -8, message: "the default paper makes the starter exceed the editor save budget".into(),
            })?;
            library.apply(&edit);
            opened.starter_created = true;
            Some(loaded_page(&store, id, vec![]))
        } else {
            library.opening_page().map(|id| match store.read_page(id) {
                Ok(items) => loaded_page(&store, id, items),
                Err(e) => { read_error = Some(e.to_string()); Page::new(id) }
            })
        };
        let reload = read_error.is_some() && page.is_some();
        let mut editor = Self {
            store, library, page, heading_pin: None, visit_started: now, wrote: false, history: PageHistory::default(), clipboard: Vec::new(), cut_source: None, opened,
            // Store reserved 2^32 IDs before returning Contents. Never step into another block.
            remaining_ids: u32::MAX,
            session, contact: None, now, next_flush: None, next_backup: now,
            submitted: vec![], submitted_bytes: 0, submitted_start: 0, refused: vec![],
            refused_positions: BTreeSet::new(), verified_ink: BTreeSet::new(), proof_failure: None,
            repair_required: false, last_refusal: None, blocked: None,
            reload, history_reset: false, read_error, worker_lost: false, pending_library: None,
        };
        editor.submit(starter, starter_bytes);
        Ok(editor)
    }

    // Only the app owner calls this after its opening flush, before publishing
    // revision 1. Never edit when merely inspecting a library or backup.
    pub(crate) fn prepare_imported_library(&mut self, now: i64) {
        for action in self.library.import_renames() {
            // No retries or speculative model updates. Uncertain actions stay in
            // custody and prevent the opening snapshot, just as on a manual edit.
            if self.apply_library_action(action, now).is_err() { break; }
        }
        if self.allow_write().is_ok() && self.submitted.is_empty() && !self.unsettled() {
            if let Some(plan) = self.page_id().and_then(|page| self.library.import_color_plan(page)) {
                // A proven refusal leaves the marker absent for the next opening.
                // An uncertain outcome blocks publication via pending_library.
                let _ = self.commit_library_plan(plan);
            }
        }
    }

    pub fn opened(&self) -> &OpenInfo { &self.opened }
    pub fn path(&self) -> &Path { &self.store.path }
    pub(crate) fn saved_view(&self) -> Option<&str> {
        self.library.settings.get(VIEW_KEY).map(String::as_str)
    }

    pub(crate) fn laser_style(&self) -> LaserStyle {
        self.library.settings.get(LASER_KEY).and_then(|s| LaserStyle::decode(s)).unwrap_or_default()
    }

    pub(crate) fn remember_laser(&mut self, style: LaserStyle) {
        // Using the pointer alone must not create or rewrite a preference.
        if style != self.laser_style() && LaserStyle::WIDTHS.contains(&style.width) {
            self.remember_setting(LASER_KEY, style.encode());
        }
    }

    pub(crate) fn typography(&self) -> Option<&str> {
        self.library.settings.get(TYPOGRAPHY_KEY).map(String::as_str).filter(|s| s.len() <= 1024)
    }

    pub(crate) fn remember_typography(&mut self, value: String) {
        if value.len() <= 1024 { self.remember_setting(TYPOGRAPHY_KEY, value); }
    }

    pub(crate) fn whole_eraser(&self) -> bool {
        self.library.settings.get(ERASER_KEY).map(String::as_str) != Some("part")
    }

    pub(crate) fn remember_eraser(&mut self, whole: bool) {
        if whole != self.whole_eraser() {
            self.remember_setting(ERASER_KEY, if whole { "whole" } else { "part" }.into());
        }
    }

    pub(crate) fn remember_view(&mut self, value: String) {
        self.remember_setting(VIEW_KEY, value);
    }

    /// Independent best-effort transactions on normal close. Never enqueue preferences
    /// with ink, retry them, or let a missing setting change any user edit's disposition.
    fn remember_setting(&mut self, key: &'static str, value: String) {
        if !self.can_edit() || !self.submitted.is_empty() || !self.refused.is_empty() { return; }
        let Some(id) = self.page_id() else { return };
        let before = self.library.settings.get(key).map(String::as_str);
        if before.is_some_and(|s| s == value || s.len() > crate::library::MAX_LIBRARY_ROW_BYTES) { return; }
        let plan = Arc::new(LibraryPlan {
            settings: vec![crate::library::SettingWrite { key: key.into(), before: before.map(str::to_owned), after: value }],
            receipt: LibraryReceipt { page: Some(id), changed: true, affected: vec![], created: None },
            before_page: Some(id), preload: false, fallback: false, growth: None,
            edit: vec![], guards: vec![], page_orders: vec![], reveal: None, copies: None,
        });
        let _ = self.call_store(|store| store.apply_library(plan));
    }

    pub(crate) fn opening_session(&self) -> u64 { self.session }
    pub(crate) fn writer_available(&self) -> bool { !self.worker_lost }
    // Owner-only. Reopening or changing writing direction can move the strip;
    // internal page reloads, editing, scroll and new guide jobs cannot.
    pub(crate) fn page_heading(&mut self) -> Option<crate::model::PageHeading> {
        let page = self.loaded_current_page()?;
        let node = self.library.nodes.get(&page.id)?;
        let start = node.style.look().start;
        let name = crate::library::display_name(node);
        let mut h = crate::model::PageHeading {
            name: name.into(), clipped: name.len() != node.name.len(), created_ms: node.created,
            created: None, created_utc: false, date: node.style.page_date(), top_pt: None,
            title_look: node.style.title_look(),
            export: self.library.settings.get(crate::library::EXPORT_TITLE_DATE).is_some_and(|v| v == "1"),
        };
        let mut pin = match self.heading_pin.filter(|p| p.matches(page.id, start)) {
            Some(pin) => pin,
            None => {
                h.pin(start, page);
                let utc = crate::model::PageMinute::utc(node.created);
                HeadingPin { page: page.id, start, top: h.top_pt, created: utc,
                    retry_created_at: utc.map(|_| self.now) }
            }
        };
        h.top_pt = pin.top;
        (h.created, h.created_utc) = pin.creation(node.created, self.now, crate::model::PageMinute::local_timestamp);
        self.heading_pin = Some(pin);
        Some(h)
    }

    pub(crate) fn loaded_current_page(&self) -> Option<&Page> { self.page.as_ref().filter(|p| p.loaded) }
    pub fn nodes(&self) -> impl Iterator<Item = &Node> { self.library.nodes.values() }
    pub(crate) fn node_color(&self, id: Id) -> Option<[u8; 3]> { self.library.nodes.get(&id).map(|n| n.color) }
    pub(crate) fn node_by_id(&self, id: Id) -> Option<&Node> { self.library.nodes.get(&id) }

    pub fn page_id(&self) -> Option<Id> { self.page.as_ref().map(|p| p.id) }
    pub(crate) fn page_position(&self) -> Option<crate::library::PagePosition> { self.library.page_position(self.page_id()?) }
    pub fn paper(&self) -> Option<&PageStyle> { self.library.nodes.get(&self.page_id()?).map(|n| &n.style) }
    pub fn contact_status(&self) -> Option<ContactStatus> { self.contact.as_ref().map(|c| c.status) }

    /// Separate, whole, unsaved ink for inspection or a visibly pending display, never committed ink.
    pub fn pending_ink(&self) -> Option<Ink<'_>> {
        let c = self.contact.as_ref()?;
        let i = c.whole.as_ref()?;
        Some(Ink { id: i.id, z: i.z, stroke: i.stroke()? })
    }
    pub fn can_undo(&self) -> bool {
        self.can_edit() && matches!(self.history_head(true), Ok(Some((_, e, _))) if self.history_targets_available(e, true))
    }
    pub fn can_redo(&self) -> bool {
        self.can_edit() && matches!(self.history_head(false), Ok(Some((_, e, _))) if self.history_targets_available(e, false))
    }

    /// Displayable current-page ink in storage stacking order. The viewport can decide how to paint it.
    pub fn ink(&self) -> Vec<Ink<'_>> {
        let mut out: Vec<_> = self.page.iter().flat_map(|p| p.items.values()).filter_map(|item| {
            display_ink(item).map(|stroke| Ink { id: item.id, z: item.z, stroke })
        }).collect();
        out.sort_unstable_by_key(|i| (i.z, i.id));
        out
    }

    /// The demo cannot display these items (including unreadable pictures and invalid ink).
    /// Nothing on this list is deleted or re-encoded by the editor.
    pub fn undisplayable_items(&self) -> Vec<Id> {
        let Some(page) = &self.page else { return vec![] };
        let mut ids: Vec<_> = page.items.values().filter(|item| match item.body {
            Body::Image { asset, .. } => !page.pictures.contains_key(&asset),
            _ => display_ink(item).is_none() && crate::page_edit::text::Document::read(item).is_none(),
        }).map(|item| item.id).collect();
        ids.sort_unstable();
        ids
    }

    pub fn undisplayable_nodes(&self) -> Vec<Id> {
        let mut ids: Vec<_> = self.library.nodes.values().filter(|n| {
            match n.kind {
                Kind::Notebook => n.parent.is_some(),
                Kind::Section => !n.parent.and_then(|id| self.library.nodes.get(&id)).is_some_and(|p| p.kind == Kind::Notebook && p.parent.is_none()),
                Kind::Page => n.deleted.is_none() && !self.library.supports_page(n.id),
                Kind::Other(_) => true,
            }
        }).map(|n| n.id).collect();
        ids.sort_unstable();
        ids
    }

    /// `opened().kept_draft` is only for this opening. Older kept drafts remain on disk and can
    /// be listed without reading/re-encoding their ink. No automatic replay is attempted.
    pub fn kept_drafts(&self) -> Result<Vec<DraftNotice>, Error> {
        let db = Db::open_existing(&self.store.path)?;
        let mut st = db.prepare("SELECT id,page,why FROM kept_draft ORDER BY kept,id")?;
        let mut notices = vec![];
        while st.next()? {
            notices.push(DraftNotice { id: st.int(0), page: st.int(1), why: st.text(2) });
        }
        Ok(notices)
    }

    /// One bounded, authoritative list. An unresolved transaction deliberately publishes neither
    /// a prospective snapshot nor a stale snapshot that could authorize a new page revision.
    pub fn library_snapshot(&self, query: LibraryQuery) -> Result<LibrarySnapshot, LibraryError> {
        self.allow_library_read()?;
        self.library.bounded_snapshot(query, self.page_id())
    }

    fn leaving_page(&self) -> Option<String> {
        if !self.wrote && self.now.saturating_sub(self.visit_started) < 5_000 { return None; }
        self.library.leaving_page(self.page_id()?)
    }

    pub fn find(&self, query: &crate::library::FindQuery, window: crate::library::NameWindow) -> Result<crate::library::NameResults, LibraryError> {
        self.allow_library_read()?;
        self.library.find(query, window, self.page_id())
    }

    fn allow_library_read(&self) -> Result<(), LibraryError> {
        if let Some(hold) = &self.pending_library { return Err(LibraryError::Uncertain(hold.why.clone())); }
        if self.worker_lost { return Err(LibraryError::Edit(EditError::StoreUnavailable)); }
        if self.repair_required || self.reload || self.read_error.is_some() || self.proof_failure.is_some() {
            return Err(LibraryError::Edit(EditError::SaveBlocked));
        }
        Ok(())
    }

    /// Runs on the owner, not the UI thread. The Store drains and independently proves prior
    /// ink before the metadata action. An accepted metadata action itself is never retried.
    pub fn apply_library_action(&mut self, action: LibraryAction, now: i64) -> Result<LibraryReceipt, LibraryError> {
        if let Some(hold) = &self.pending_library { return Err(LibraryError::Uncertain(hold.why.clone())); }
        if self.unsettled() { return Err(LibraryError::Edit(EditError::ContactUnresolved)); }
        // The bridge has already checked the opening, activation, revision and
        // frame. Folding changes only the owner's view, not Store or ink history.
        if let LibraryAction::SetPageFold { id, folded } = action {
            self.allow_write().map_err(LibraryError::Edit)?;
            let active = self.page_id().ok_or(LibraryError::InvalidState)?;
            return self.library.set_fold(id, folded, active);
        }
        let status = self.flush(now);
        self.allow_write().map_err(LibraryError::Edit)?;
        if status.waiting_ops != 0 || !self.submitted.is_empty() || self.unsettled() {
            return Err(LibraryError::Edit(EditError::SaveBlocked));
        }
        let current = self.page_id();
        let loaded = self.loaded_current_page().is_some();
        let open_created = matches!(action, LibraryAction::NewPage | LibraryAction::NewPageIn { .. } | LibraryAction::NewSubpage { .. });
        if let LibraryAction::BringBack(ready) = action {
            return self.restore_one(ready, current, loaded, now);
        }
        let open_created = open_created || matches!(action, LibraryAction::Duplicate { .. });
        let mut plan = match action {
            LibraryAction::Duplicate { .. } => self.library.copy_plan(action, current, loaded, &self.store, &mut self.remaining_ids)?,
            _ => self.library.plan(action, current, loaded)?,
        };
        if current != plan.receipt.page {
            // Same background transaction and proof as the active page. Never
            // submit a write on a stroke, timer tick, or a leaf-through visit.
            if let Some(value) = self.leaving_page() {
                self.library.plan_setting(&mut plan.settings, crate::library::RECENT, value)?;
            }
        }
        let mut receipt = self.commit_library_plan(plan)?;
        if open_created {
            // One owner request, separately proved writes. A refused switch leaves the created
            // page in the list and the old page active. Never retry an uncertain write.
            let id = receipt.created.expect("new page receipt");
            match self.apply_library_action(LibraryAction::SelectPage { id }, now) {
                Ok(opened) => receipt.page = opened.page,
                Err(error) if error.is_uncertain() => return Err(error),
                Err(_) => {}
            }
        }
        Ok(receipt)
    }

    fn commit_library_plan(&mut self, plan: LibraryPlan) -> Result<LibraryReceipt, LibraryError> {
        let plan = Arc::new(plan);
        self.pending_library = Some(LibraryHold { plan: plan.clone(), proof: None, why: "library action did not return a disposition".into() });
        let outcome = self.call_store(|store| store.apply_library(plan)).unwrap_or_else(|| LibraryWriteResult::Uncertain {
            proof: None, why: "the original Store did not confirm the action's disposition".into(),
        });
        self.finish_library_action(outcome)
    }

    /// Ask the original writer to re-read the exact evidence. No action is issued again, and
    /// mismatch or loss of the original connection leaves the same action frozen in custody.
    pub fn reconcile_library_action(&mut self) -> Result<LibraryReceipt, LibraryError> {
        let hold = self.pending_library.as_ref().ok_or(LibraryError::NoUncertainAction)?;
        let Some(proof) = hold.proof.clone() else { return Err(LibraryError::Uncertain(hold.why.clone())); };
        let outcome = self.call_store(|store| store.verify_library(proof)).ok_or_else(||
            LibraryError::Uncertain("the original Store is no longer available for action proof".into()))?;
        self.finish_library_action(outcome)
    }

    fn finish_library_action(&mut self, outcome: LibraryWriteResult) -> Result<LibraryReceipt, LibraryError> {
        let current = self.page_id();
        let hold = self.pending_library.as_mut().expect("only a retained library action can finish");
        match outcome {
            LibraryWriteResult::Committed(items) => {
                let plan = &hold.plan;
                if plan.preload != items.is_some() || (items.is_none() && plan.receipt.page != current)
                    || (items.is_some() && plan.receipt.page.is_none())
                {
                    hold.why = "the original Store returned an incomplete active page proof".into();
                    return Err(LibraryError::Uncertain(hold.why.clone()));
                }
                if current != plan.receipt.page {
                    self.heading_pin = None;
                    self.visit_started = self.now;
                    self.wrote = false;
                }
                if let Some(items) = items { self.page = Some(loaded_page(&self.store, plan.receipt.page.expect("checked page"), items)); }
                // A move to the existing slot still has an order witness, but
                // no revision change. Its accepted list must remain identical.
                if !plan.edit.is_empty() {
                    self.library.apply(&plan.edit);
                    self.library.update_folds(&plan.page_orders, plan.reveal);
                    // A row rename is outside page history, so its committed name wins
                    // over any earlier or pending title-name change on that page.
                    for change in &plan.edit {
                        if let Change::Node { id, before: Some(before), after: Some(after) } = change {
                            if before.kind == Kind::Page && after.kind == Kind::Page && before.name != after.name {
                                self.history.rebase_page_name(*id, &after.name);
                            }
                        }
                    }
                }
                for setting in &plan.settings { self.library.settings.insert(setting.key.clone(), setting.after.clone()); }
                let receipt = plan.receipt.clone();
                self.pending_library = None;
                Ok(receipt)
            }
            LibraryWriteResult::NotCommitted { busy, why } => {
                self.pending_library = None;
                Err(if busy { LibraryError::Busy(why) } else { LibraryError::Rejected(why) })
            }
            LibraryWriteResult::Uncertain { proof, why } => {
                hold.proof = proof;
                hold.why = why.clone();
                Err(LibraryError::Uncertain(why))
            }
        }
    }

    pub fn select_page(&mut self, id: Id, now: i64) -> Result<(), SelectError> {
        match self.apply_library_action(LibraryAction::SelectPage { id }, now) {
            Ok(_) => Ok(()),
            Err(LibraryError::Edit(e)) => Err(SelectError::Edit(e)),
            Err(LibraryError::StaleNode | LibraryError::UnsupportedNode | LibraryError::InvalidState) => Err(SelectError::Edit(EditError::UnsupportedPage)),
            Err(e) => Err(SelectError::Library(e)),
        }
    }

    pub fn reserve_contact(&mut self, contact: u64, now: i64) -> Result<ContactToken, EditError> {
        self.advance(now);
        self.allow_edit()?;
        let page = self.page.as_ref().ok_or(EditError::NoPage)?;
        let z = page.stacking_base().checked_add(1).ok_or(EditError::ZOrderExhausted)?;
        self.remaining_ids = self.remaining_ids.checked_sub(1).ok_or(EditError::IdsExhausted)?;
        let token = ContactToken { session: self.session, contact, page: page.id, id: self.library.item_id(), z };
        self.contact = Some(ContactSlot { status: ContactStatus { token, phase: ContactPhase::Preview }, whole: None });
        Ok(token)
    }

    /// Called only for a known volatile disposition, never just because the overlay disappeared.
    /// There are no disk writes to undo. A completed stroke cannot be "cancelled" by this API.
    pub fn discard_contact(&mut self, token: ContactToken) -> Result<ContactStatus, EditError> {
        let c = self.contact.as_mut().filter(|c| c.status.token == token).ok_or(EditError::StaleContact)?;
        match c.status.phase {
            ContactPhase::Preview | ContactPhase::BlockedPreview => c.status.phase = ContactPhase::Discarded,
            ContactPhase::Discarded => {},
            _ => return Err(EditError::AlreadyFinalized),
        }
        Ok(c.status)
    }

    /// Transfer the whole Stroke from a successful ink lift. Success means this editor owns it,
    /// not that it is durable. Query the token's phase; never resend an accepted lift on retry.
    pub fn accept_stroke(&mut self, token: ContactToken, stroke: Stroke, now: i64) -> Result<ContactStatus, UnacceptedStroke> {
        self.accept_with_form(token, stroke, now, None)
    }

    pub(crate) fn accept_with_form(&mut self, token: ContactToken, stroke: Stroke, now: i64,
        form: Option<crate::model::ShapeForm>) -> Result<ContactStatus, UnacceptedStroke> {
        self.advance(now);
        self.observe();
        let error = match self.contact_status() {
            Some(c) if c.token == token && c.phase != ContactPhase::Preview => Some(EditError::AlreadyFinalized),
            Some(c) if c.token == token && self.page_id() == Some(token.page) => {
                if stroke.samples.len() > MAX_STROKE_SAMPLES { Some(EditError::StrokeFull) }
                else if !valid_width(stroke.width_pt) || stroke.samples.is_empty() || !stroke.samples.iter().all(valid_sample) { Some(EditError::InvalidInk) }
                else { None }
            }
            _ => Some(EditError::StaleContact),
        };
        if let Some(error) = error {
            if matches!(error, EditError::StrokeFull | EditError::InvalidInk) {
                self.contact.as_mut().expect("validated preview token").status.phase = ContactPhase::BlockedPreview;
            }
            return Err(UnacceptedStroke { error, stroke });
        }
        let whole = Arc::new(Item::ink(token.id, token.z, stroke).with_form(form));
        self.contact = Some(ContactSlot { status: ContactStatus { token, phase: ContactPhase::Held }, whole: Some(whole) });
        self.queue_held();
        Ok(self.contact_status().expect("accepted contact"))
    }

    /// One node change and one history entry, even when both tile choices changed.
    pub fn set_paper(&mut self, choice: crate::page::PaperChoice, now: i64) -> Result<bool, EditError> {
        self.change_paper(now, |style| choice.apply(style))
    }

    /// Change just the guide-line kind, preserving all other paper keys (including unknown ones).
    pub fn set_lines(&mut self, lines: Lines, now: i64) -> Result<bool, EditError> {
        self.change_paper(now, |style| style.set_lines(lines))
    }

    pub(crate) fn set_spacing(&mut self, spacing: f32, now: i64) -> Result<bool, EditError> {
        self.change_paper(now, |style| style.set_spacing(spacing))
    }

    pub(crate) fn uses_paper_default(&self, paper: &crate::model::Look) -> bool {
        self.library.paper_default().is_some_and(|style| {
            let saved = style.look();
            saved.paper == paper.paper && saved.lines == paper.lines && saved.spacing == paper.spacing
                && saved.line_color == paper.line_color && saved.margin == paper.margin && saved.margin_color == paper.margin_color
        })
    }

    pub(crate) fn use_paper_for_new_pages(&mut self, now: i64) -> Result<bool, EditError> {
        self.advance(now);
        self.allow_edit()?;
        let paper = self.paper().ok_or(EditError::NoPage)?;
        if self.uses_paper_default(paper.look()) { return Ok(false); }
        // Never copy the source page's breaks, groups, writing origin or unknown
        // content keys into a setting. Preserve the setting's own unknown keys.
        let mut style = self.library.paper_default().unwrap_or_default();
        style.copy_paper(*paper.look());
        let edit = self.library.set(crate::library::PAPER_DEFAULT, style.encode());
        self.commit_paper_edit(edit)
    }

    pub(crate) fn change_paper(&mut self, now: i64, change: impl FnOnce(&mut PageStyle)) -> Result<bool, EditError> {
        self.advance(now);
        self.allow_edit()?;
        let id = self.page_id().ok_or(EditError::NoPage)?;
        let edit = self.library.change(id, |n| change(&mut n.style));
        self.commit_paper_edit(edit)
    }

    fn commit_paper_edit(&mut self, edit: Edit) -> Result<bool, EditError> {
        if edit.is_empty() { return Ok(false); }
        let ops = ops_of(&edit);
        let bytes = self.check_submission(&ops)?;
        self.apply(&edit, ops, bytes);
        self.history.push(edit);
        Ok(true)
    }

    fn change_title(&mut self, id: Id, change: crate::page_edit::TitleChange) -> Result<bool, EditError> {
        let node = self.library.nodes.get(&id).ok_or(EditError::NoPage)?;
        let old_limit = crate::library::MAX_LIBRARY_ROW_BYTES;
        if node.name != change.before_name || node.style.title_look() != change.before_look
            || change.before_name.len() > crate::library::MAX_LIBRARY_NAME_BYTES
            || change.after_name.len() > crate::library::MAX_LIBRARY_NAME_BYTES
            || (change.after_name != change.before_name && change.after_name.chars().any(char::is_control))
        { return Err(EditError::InvalidInk); }
        let mut style = node.style.clone();
        if node.style.encoded_text().len() > old_limit || !style.set_title_look(&change.after_look)
            || style.encoded_text().len() > old_limit { return Err(EditError::InvalidInk); }
        let edit = self.library.change(id, |n| { n.name = change.after_name; n.style = style; });
        if edit.is_empty() { return Ok(false); }
        let ops = ops_of(&edit);
        check_atomic_ink(&ops, 1)?;
        self.commit_ink(ops, vec![])?;
        self.apply_changes(&edit);
        self.history.push(edit);
        self.wrote = true;
        Ok(true)
    }

    /// Run on the owner only. Check both directions before changing a byte or consuming IDs.
    pub fn page_edit(&mut self, action: crate::page_edit::PageEdit, now: i64, admit: impl FnOnce(&Page) -> bool)
        -> Result<(bool, Vec<Id>), EditError>
    {
        self.page_edit_with_ids(action, now, |page, _| admit(page))
    }

    pub(crate) fn page_edit_with_ids(&mut self, action: crate::page_edit::PageEdit, now: i64,
        admit: impl FnOnce(&Page, &[Id]) -> bool,
    ) -> Result<(bool, Vec<Id>), EditError> {
        self.advance(now);
        // Finish saving an earlier change (such as a new paper style) instead of refusing this one.
        if !self.submitted.is_empty() { self.flush(now); }
        self.allow_edit()?;
        if !self.submitted.is_empty() { return Err(EditError::SaveBlocked); }
        let page = self.loaded_current_page().ok_or(EditError::NoPage)?;
        let first = self.library.next_item_id();
        let mut used = 0u32;
        let pasting = matches!(action, crate::page_edit::PageEdit::Paste { .. });
        // A duplicate uses paste bounds but must not consume a pending cut or change the clipboard.
        let inserting = pasting || matches!(action, crate::page_edit::PageEdit::Duplicate { .. });
        let cutting = matches!(action, crate::page_edit::PageEdit::Cut { .. });
        use crate::page_edit::PageEdit;
        let mut cap = if matches!(action, PageEdit::Room(_)) { MAX_ROOM_ITEMS } else { MAX_ATOMIC_ITEMS };
        let start = self.paper().ok_or(EditError::NoPage)?.look().start;
        let pin = self.heading_pin.filter(|p| p.matches(page.id, start));
        let limits = start.item_bounds(start.edit_min(page.scroll_min(), pin.and_then(|p| p.top)));
        let bounded_move = pin.is_some() && !start.infinite() && matches!(action, PageEdit::Transform { .. } | PageEdit::Text(_));
        let allocate = || {
            let id = first.saturating_add(i64::from(used));
            used += 1;
            id
        };
        let mut scratch = None;
        let (mut edit, copies, remembered) = if let PageEdit::Title(change) = action {
            let id = page.id;
            if !admit(page, &[]) { return Err(EditError::InvalidInk); }
            return self.change_title(id, change).map(|changed| (changed, vec![]));
        } else if let PageEdit::PageCuts(change) = action {
            let mut style = self.paper().ok_or(EditError::NoPage)?.clone();
            if page.id != change.page || style.breaks() != change.old || !style.set_breaks(&change.next) {
                return Err(EditError::InvalidInk);
            }
            // No re-indexing, item writes or coordinate transforms for a cut.
            if !admit(page, &[]) { return Err(EditError::InvalidInk); }
            return self.change_paper(now, |s| *s = style).map(|changed| (changed, vec![]));
        } else if let PageEdit::Room(pull) = action {
            let mut cuts = self.paper().unwrap().breaks();
            let first = cuts.partition_point(|&y| y <= pull.at());
            let mut dy = 0.;
            let mut edit = pull.plan_with_shift(page, limits.y0, cuts.get(first).copied(), &mut dy)?;
            if dy != 0. && first < cuts.len() {
                for y in &mut cuts[first..] { *y += dy; }
                let mut style = self.paper().unwrap().clone();
                // No partial move or silent deletion at an encoding limit.
                if cuts.windows(2).any(|p| p[0] >= p[1]) || !style.set_breaks(&cuts) {
                    return Err(EditError::InvalidInk);
                }
                edit.extend(self.library.change(page.id, |node| node.style = style));
                cap += 1; // one page alongside the original room item budget
            }
            (edit, vec![], vec![])
        } else if matches!(action, PageEdit::Erase { .. }) {
            action.plan(scratch.insert(page.clone()), &self.clipboard, allocate)?
        } else {
            action.plan_items_in(page, &self.clipboard, allocate, limits)?
        };
        if used > self.remaining_ids { return Err(EditError::IdsExhausted); }
        if edit.is_empty() {
            if !remembered.is_empty() {
                self.cut_source = cutting.then_some(page.id);
                self.clipboard = remembered;
            }
            return Ok((false, copies));
        }
        for c in &edit {
            if let Change::Item { before, after, .. } = c {
                // A gesture proved against this activation's heading may
                // use the strip, but cannot push a box or a selection past it.
                // A rebuilt stroke can round down by one sample pitch.
                if bounded_move && after.as_ref().is_some_and(|item| {
                    let tolerance = if item.stroke().is_some() { 1. / crate::model::GRID } else { 0. };
                    let edge = before.as_ref().map_or(limits.y0, |b| limits.y0.min(b.bounds.y0));
                    item.bounds.y0 < edge - tolerance
                }) { return Err(EditError::InvalidInk); }
                // Check off-screen results too. Older, wider originals may still be shrunk or deleted.
                if after.as_ref().and_then(|item| item.stroke())
                    .is_some_and(|s| s.width_pt > crate::demo_bridge::MAX_DEMO_STROKE_WIDTH_PT)
                { return Err(EditError::InvalidInk); }
                for item in before.iter().chain(after) {
                    if inserting && !limits.contains(&item.bounds)
                    { return Err(EditError::InvalidInk); }
                    if let Body::Image { rect, .. } = item.body {
                        if rect.w() <= 0. || rect.h() <= 0. || item.bounds != rect
                            || ![rect.x0, rect.x1, rect.y0, rect.y1].iter().all(|v| v.abs() <= MAX_COORD)
                        { return Err(EditError::InvalidInk); }
                    } else if crate::page_edit::text::Document::read(item).is_none() && display_ink(item).is_none_or(|s| s.samples.len() > MAX_STROKE_SAMPLES) {
                        return Err(EditError::InvalidInk);
                    }
                }
            }
        }
        // Price both directions as one history entry, but save the paste alone first.
        let inserted = edit.len();
        if let Some(page) = self.cut_source.filter(|_| pasting) {
            edit.extend(self.clipboard.iter().map(|item| Change::Item {
                page, id: item.id, before: Some(item.clone()), after: None,
            }));
        }
        check_atomic_ink(&crate::store::undo_ops_of(&edit), cap)?;
        let mut ops = ops_of(&edit);
        check_atomic_ink(&ops, cap)?;
        let removal = edit.split_off(inserted);
        let deletes = ops.split_off(inserted);
        // Remember/Cut and no-op selections never need a second copy of the page.
        // Admission always sees the full post-edit page, before any cut-source removal.
        let mut preview = scratch.unwrap_or_else(|| {
            let mut preview = page.clone();
            preview.apply(&edit);
            preview
        });
        let pictures = images::touches_picture(&edit);
        if pictures {
            if images::count(&preview) > crate::image_asset::PAGE_IMAGES { return Err(EditError::PictureLimit); }
            if pasting {
                images::trim(&mut preview);
                for item in &self.clipboard {
                    if let Body::Image { asset, .. } = item.body {
                        if !images::load(&mut preview, &self.store, asset) { return Err(EditError::PictureLimit); }
                    }
                }
            }
        }
        if !admit(&preview, &copies) { return Err(EditError::InvalidInk); }
        if pictures {
            self.commit_picture(&edit, ops)?;
            if pasting { self.page.as_mut().unwrap().pictures = preview.pictures; }
        } else {
            self.commit_ink(ops, vec![])?;
            self.apply_changes(&edit);
        }
        self.remaining_ids -= used;
        for _ in 0..used { self.library.item_id(); }
        if pasting { self.cut_source = None; }
        if !removal.is_empty() {
            // The copies are committed. Require both sets to still match, in the
            // deletion transaction itself. A definite refusal leaves a normal copy.
            let mut required = ops_of(&edit);
            required.extend(crate::store::undo_ops_of(&removal));
            match self.commit_ink(deletes, required) {
                Ok(()) => { self.apply_changes(&removal); edit.extend(removal); }
                Err(EditError::SaveBlocked) => {}
                Err(e) => return Err(e), // Uncertain commit: editing is blocked, never retry.
            }
        }
        self.wrote = true;
        self.history.push_with_limit(edit, cap);
        Ok((true, copies))
    }

    fn commit_ink(&mut self, ops: Vec<Op>, required: Vec<Op>) -> Result<(), EditError> {
        if !self.submitted.is_empty() { return Err(EditError::SaveBlocked); }
        match self.call_store(|store| store.atomic_ink(ops, required)) {
            Some(Ok(true)) => Ok(()),
            Some(Ok(false)) => Err(EditError::SaveBlocked),
            _ => {
                self.proof_failure = Some("Ink edit could not be verified; do not retry".into());
                Err(EditError::StoreUnavailable)
            }
        }
    }

    pub fn undo(&mut self, now: i64) -> Result<bool, EditError> {
        self.advance(now);
        self.allow_edit()?;
        let Some((index, source, cap)) = self.history_head(true)? else { return Ok(false); };
        let edit = self.history_for_write(source.iter().rev().map(Change::reversed))?;
        let ops = ops_of(&edit);
        self.apply_history(&edit, ops, cap)?;
        self.history.finish(index, true);
        Ok(true)
    }

    pub fn redo(&mut self, now: i64) -> Result<bool, EditError> {
        self.advance(now);
        self.allow_edit()?;
        let Some((index, source, cap)) = self.history_head(false)? else { return Ok(false); };
        let edit = self.history_for_write(source.iter().cloned())?;
        let ops = ops_of(&edit);
        self.apply_history(&edit, ops, cap)?;
        self.history.finish(index, false);
        Ok(true)
    }

    /// History never edits hierarchy, palette or selection. Existing ink stays bound to the
    /// original item/page IDs even when another page is displayed. Trash gates its replay
    /// without dropping the entry; restoration can make the original target usable again.
    /// Page metadata edits are full Node images. Copy only the edited fields
    /// from the exact preimage; independent renames and reorders survive.
    fn history_targets_available(&self, edit: &[Change], undo: bool) -> bool {
        edit.iter().all(|change| match change {
            Change::Setting { key, before, after } if key == crate::library::PAPER_DEFAULT =>
                self.library.settings.get(key).map_or("", String::as_str) == if undo { after } else { before },
            Change::Item { page, .. } => self.library.supports_page(*page),
            Change::Node { id, before: Some(before), after: Some(after) } => self.library.supports_page(*id)
                && self.library.nodes.get(id).is_some_and(|current| {
                    let expected = if undo { after } else { before };
                    current.style == expected.style && (before.name == after.name || current.name == expected.name)
                }),
            _ => false,
        })
    }

    fn history_for_write(&self, changes: impl Iterator<Item = Change>) -> Result<Edit, EditError> {
        changes.map(|change| match change {
            Change::Setting { ref key, ref before, .. } if key == crate::library::PAPER_DEFAULT
                && self.library.settings.get(key).map_or("", String::as_str) == before => Ok(change),
            Change::Item { page, .. } if self.library.supports_page(page) => Ok(change),
            Change::Node { id, before: Some(before), after: Some(after) } if self.library.supports_page(id) => {
                let current = self.library.nodes.get(&id).ok_or(EditError::UnsupportedPage)?;
                let names_changed = before.name != after.name;
                if current.style != before.style || (names_changed && current.name != before.name) {
                    return Err(EditError::SaveBlocked);
                }
                let mut next = current.clone();
                next.style = after.style;
                if names_changed { next.name = after.name; }
                Ok(Change::Node { id, before: Some(Box::new(current.clone())), after: Some(Box::new(next)) })
            }
            _ => Err(EditError::UnsupportedPage),
        }).collect()
    }

    /// Advance original-Store acknowledgements, including an immediate barrier once the worker
    /// reports no queued operations. Failed saves are retried on the injected 500 ms cadence. Store
    /// also has its inherited real-time retry; this never resubmits an accepted operation.
    pub fn tick(&mut self, now: i64) -> SaveStatus {
        self.advance(now);
        self.observe();
        if self.pending_library.is_some() { return self.status(); }
        let waiting = self.store.waiting().0;
        let completing = self.submitted.iter().any(|op| ink_id(op).is_some())
            || self.contact_status().is_some_and(|c| matches!(c.phase, ContactPhase::Held | ContactPhase::Pending));
        if !self.worker_lost && self.proof_failure.is_none() && (!self.repair_required || waiting != 0)
            && (self.next_flush.is_some_and(|at| self.now >= at) || (self.reload && self.next_flush.is_none())
                || (completing && waiting == 0 && self.blocked.is_none() && self.read_error.is_none()))
        {
            return self.flush(self.now);
        }
        self.status()
    }

    /// Drain the original Store and check last ink intents before retiring the bounded shadow.
    /// A second barrier is needed only if a preceding blocker cleared and we can send a held lift.
    pub fn flush(&mut self, now: i64) -> SaveStatus {
        self.advance(now);
        self.observe();
        if self.pending_library.is_some() { return self.status(); }
        for _ in 0..2 {
            if self.proof_failure.is_some() || self.worker_lost { break; }
            self.queue_held();
            let barrier = self.call_store(Store::save_barrier).flatten();
            self.observe();
            let Some((drained, _)) = barrier else { self.writer_lost(); break; };
            if self.worker_lost { break; }
            if !drained {
                self.next_flush = Some(self.now.saturating_add(RETRY_MS));
                break;
            }
            self.blocked = None;
            self.next_flush = None;
            let reloaded = self.reload;
            if reloaded {
                match self.reload_live() {
                    Ok(()) => { self.reload = false; self.read_error = None; }
                    Err(e) => {
                        self.read_error = Some(e.to_string());
                        self.next_flush = Some(self.now.saturating_add(RETRY_MS));
                        break;
                    }
                }
            }
            if !self.check_final_ink() { break; }
            self.ack_completion(reloaded);
            if self.repair_required || self.proof_failure.is_some() { break; }
            self.submitted_start += self.submitted.len() as u64;
            self.submitted.clear();
            self.submitted_bytes = 0;
            self.verified_ink.clear();
            if !self.contact_status().is_some_and(|c| c.phase == ContactPhase::Held) { break; }
        }
        self.status()
    }

    pub fn status(&self) -> SaveStatus {
        let (waiting_ops, waiting_bytes) = self.store.waiting();
        let unverified_ink = final_ink_positions(self.submitted_start, &self.submitted).values()
            .filter(|i| !self.verified_ink.contains(i)).count();
        SaveStatus { waiting_ops, waiting_bytes, unverified_ink, repair_required: self.repair_required,
            retained_refusals: self.refused.len(), last_refusal: self.last_refusal.clone(),
            blocked: self.pending_library.as_ref().map(|h| h.why.clone()).or_else(|| self.blocked.clone()),
            history_reset: self.history_reset, contact: self.contact_status(),
            read_error: self.proof_failure.clone().or_else(|| self.read_error.clone()) }
    }

    /// Hand off refused edits and retain a separate copy of their asset payloads, even when a
    /// subsequent clean Store close removes unreferenced assets from the library. Does not reset
    /// the divergence latch: close and reopen to get a new editable view of the actual disk state.
    pub fn take_refused(&mut self) -> Result<Recovery, Error> {
        self.observe();
        // Barrier after already submitted saves, not after future background retries. Any refusal
        // arriving later remains with this Store and is included in a subsequent handoff/close.
        if let Some(refused) = self.call_store(Store::take_indexed_refused) { self.absorb(refused); }
        let assets = self.assets_for(self.refused.iter().map(|r| &r.refusal.op))?;
        let contact = self.contact_status().filter(|c| self.refused.iter().any(|r| is_contact_write(&r.refusal.op, c.token)));
        let refused = std::mem::take(&mut self.refused).into_iter().map(|r| r.refusal).collect();
        Ok(Recovery { source: self.store.path.clone(), refused, contact, assets, ..Recovery::default() })
    }

    pub fn backup_due(&self, now: i64) -> bool { logical_time(now).max(self.now) >= self.next_backup }

    /// Optional caller-driven, blocking maintenance. The existing backup code is still authoritative
    /// about actual file ages/retention. Don't run it on a half-saved or diverged view of the library.
    pub fn backup_if_due(&mut self, now: i64) -> BackupOutcome {
        self.advance(now);
        if !self.backup_due(self.now) { return BackupOutcome::NotDue; }
        self.observe();
        if !self.can_edit() || self.store.waiting().0 != 0 {
            return BackupOutcome::Deferred;
        }
        let status = self.flush(self.now);
        if status.repair_required || status.blocked.is_some() || status.waiting_ops != 0 || status.read_error.is_some() {
            return BackupOutcome::Deferred;
        }
        let result = daily_backup_with(&self.store.path, self.store.desktop_backup);
        self.next_backup = self.now.saturating_add(if result.is_ok() { BACKUP_MS } else { BACKUP_ERROR_MS });
        match result { Ok(path) => BackupOutcome::Checked(path), Err(e) => BackupOutcome::Failed(e) }
    }

    /// Last exact ink intents for a custodian guarding a consuming close against unwinding.
    /// A fallback is always nonclean and is never a replay authorization. The shadow is bounded.
    pub(crate) fn ink_close_fallback(&self) -> Recovery {
        let final_ink = final_ink_positions(self.submitted_start, &self.submitted);
        let uncertain = self.submitted.iter().enumerate().filter_map(|(offset, op)| {
            let index = self.submitted_start + offset as u64;
            let id = ink_id(op)?;
            (final_ink.get(&id) == Some(&index) && !self.verified_ink.contains(&index)
                && !self.refused_positions.contains(&index)).then(|| op.clone())
        }).collect();
        let held = self.contact.as_ref().filter(|c| c.status.phase == ContactPhase::Held).and_then(ContactSlot::op);
        let refused = self.refused.iter().filter(|r| ink_id(&r.refusal.op).is_some()).map(|r| r.refusal.clone()).collect();
        Recovery { source: self.store.path.clone(), uncertain, held, refused, contact: self.contact_status(),
            why: Some("owner failed while closing; final ink could not be verified".into()), ..Recovery::default() }
    }

    pub fn close(mut self, now: i64) -> CloseOutcome {
        self.advance(now);
        if let Some(hold) = &self.pending_library {
            let why = format!("retain the live editor until its library action can be resolved: {}", hold.why);
            return CloseOutcome::StillOpen { editor: Box::new(self), why };
        }
        if self.contact_status().is_some_and(|c| matches!(c.phase, ContactPhase::Preview | ContactPhase::BlockedPreview)) {
            return CloseOutcome::StillOpen { editor: Box::new(self), why: "finish or explicitly discard the live contact; a missing overlay is not a disposition".into() };
        }
        self.observe();
        if !self.submitted.is_empty() || self.contact_status().is_some_and(|c| matches!(c.phase, ContactPhase::Held | ContactPhase::Pending)) {
            self.flush(self.now);
        }
        if let Some(value) = self.leaving_page() {
            self.remember_setting(crate::library::RECENT, value);
        }
        self.finish_close()
    }

    fn finish_close(self) -> CloseOutcome {
        // Capture asset dependencies before Store::close can purge unused data.
        let assets = match self.assets_for(self.submitted.iter().chain(self.refused.iter().map(|r| &r.refusal.op))) {
            Ok(assets) => assets,
            Err(e) => return CloseOutcome::StillOpen { editor: Box::new(self), why: e.to_string() },
        };
        let final_ink = final_ink_positions(self.submitted_start, &self.submitted);
        let mut report = Recovery { source: self.store.path.clone(), why: self.proof_failure.or(self.read_error), ..Recovery::default() };
        let mut refused = self.refused;
        let mut known_refused = self.refused_positions;
        let mut known_waiting = BTreeSet::new();
        let stopped = self.store.close_with_positions();
        let unknown_worker = self.worker_lost || stopped.is_none();
        if let Some(stopped) = stopped {
            if !stopped.waiting.is_empty() || !stopped.refused.is_empty() {
                report.why.get_or_insert(stopped.why);
            }
            for (offset, op) in stopped.waiting.into_iter().enumerate() {
                let index = stopped.waiting_start + offset as u64;
                known_waiting.insert(index);
                if latest_ink_or_other(&final_ink, index, &op) { report.waiting.push(op); }
            }
            for r in stopped.refused {
                known_refused.insert(r.index);
                if latest_ink_or_other(&final_ink, r.index, &r.refusal.op) { refused.push(r); }
            }
        }
        if unknown_worker {
            report.why.get_or_insert_with(|| "the writer disconnected before its final state could be confirmed".into());
        }
        report.refused = refused.into_iter().map(|r| r.refusal).collect();
        for (offset, op) in self.submitted.into_iter().enumerate() {
            let index = self.submitted_start + offset as u64;
            if let Some(id) = ink_id(&op) {
                if known_refused.contains(&index) {
                    // Do not turn a handed-back or superseded refusal into a clean close.
                    report.why.get_or_insert_with(|| "an ink write was refused; keep any recovery already handed back".into());
                } else if final_ink.get(&id) == Some(&index) && !known_waiting.contains(&index) && !self.verified_ink.contains(&index) {
                    // A shutdown retry can drain the original queue, but cannot provide live proof.
                    report.why.get_or_insert_with(|| "the final ink operation was not verified before the saving thread stopped".into());
                    report.uncertain.push(op);
                }
            } else if unknown_worker && !known_waiting.contains(&index) && !known_refused.contains(&index) {
                report.uncertain.push(op);
            }
        }
        if let Some(mut contact) = self.contact {
            let token = contact.status.token;
            match contact.status.phase {
                ContactPhase::Held => report.held = contact.op(),
                ContactPhase::Pending | ContactPhase::Uncertain => {
                    if report.refused.iter().any(|r| is_contact_write(&r.op, token)) {
                        contact.status.phase = ContactPhase::Refused;
                    } else if report.waiting.iter().any(|op| is_contact_write(op, token)) {
                        contact.status.phase = ContactPhase::Pending;
                    } else {
                        contact.status.phase = ContactPhase::Uncertain;
                        if !report.uncertain.iter().any(|op| is_contact_write(op, token)) {
                            report.uncertain.extend(contact.op());
                        }
                    }
                }
                _ => {}
            }
            report.contact = Some(contact.status);
        }
        if !report.clean() { report.assets = assets; }
        CloseOutcome::Closed(report)
    }

    fn queue_held(&mut self) {
        if !self.submitted.is_empty() || self.store.waiting().0 != 0 || !self.can_write() { return; }
        let Some(c) = &self.contact else { return };
        if c.status.phase != ContactPhase::Held { return; }
        let token = c.status.token;
        if !self.page.as_ref().is_some_and(|p| p.id == token.page && !p.items.contains_key(&token.id)) {
            self.contact.as_mut().unwrap().status.phase = ContactPhase::Uncertain;
            return;
        }
        let ops = vec![c.op().expect("held completion has an item")];
        let Ok(bytes) = self.check_submission(&ops) else { return; };
        self.contact.as_mut().unwrap().status.phase = ContactPhase::Pending;
        self.submit(ops, bytes);
    }

    fn check_final_ink(&mut self) -> bool {
        let final_ink = final_ink_positions(self.submitted_start, &self.submitted);
        let mut keys = vec![];
        let mut ops = vec![];
        for (offset, op) in self.submitted.iter().enumerate() {
            let index = self.submitted_start + offset as u64;
            let Some(id) = ink_id(op) else { continue };
            if final_ink.get(&id) == Some(&index) && !self.refused_positions.contains(&index) && !self.verified_ink.contains(&index) {
                keys.push((index, id));
                ops.push(op.clone());
            }
        }
        if ops.is_empty() { return true; }
        let result = self.call_store(|store| store.confirm_ink(ops));
        self.observe();
        if self.worker_lost { return false; }
        match result {
            Some(Ok(out)) if out.len() == keys.len() => {
                for ((index, id), issue) in keys.into_iter().zip(out) {
                    if let Some(issue) = issue {
                        self.proof_failure.get_or_insert_with(|| format!("could not verify final ink {id}: {issue}"));
                    } else {
                        self.verified_ink.insert(index);
                    }
                }
            }
            Some(Err(e)) => self.proof_failure = Some(format!("could not verify final ink: {e}")),
            _ => self.proof_failure = Some("could not verify final ink: incomplete writer readback".into()),
        }
        if self.proof_failure.is_some() {
            if let Some(c) = self.contact.as_mut().filter(|c| c.status.phase == ContactPhase::Pending) {
                c.status.phase = ContactPhase::Uncertain;
            }
            return false;
        }
        true
    }

    fn ack_completion(&mut self, reloaded: bool) {
        let Some(c) = &mut self.contact else { return };
        if c.status.phase != ContactPhase::Pending { return; }
        let token = c.status.token;
        let index = final_ink_positions(self.submitted_start, &self.submitted).get(&token.id).copied();
        if !index.is_some_and(|i| self.verified_ink.contains(&i)) {
            c.status.phase = ContactPhase::Uncertain;
            self.proof_failure = Some("no proof for the pending completed stroke".into());
            return;
        }
        let item = c.whole.clone().expect("pending completion has an item");
        let page = self.page.as_mut().filter(|p| p.id == token.page);
        if !page.as_ref().is_some_and(|p|
            if reloaded { p.items.get(&token.id) == Some(&item) } else { !p.items.contains_key(&token.id) })
        {
            c.status.phase = ContactPhase::Uncertain;
            if let Some(index) = index { self.verified_ink.remove(&index); }
            self.proof_failure = Some("the current page disagrees with the verified stroke".into());
            return;
        }
        if !reloaded {
            let page = page.expect("validated page");
            let e = vec![page.change(token.id, Some(item))];
            page.apply(&e);
            page.log.clear();
            self.history.push(e);
        }
        self.wrote = true;
        c.status.phase = ContactPhase::Durable;
        c.whole = None;
    }

    /// Rebuild the live view only after its original Store has drained. Keep the current ID reservation,
    /// not the placeholder allocator of read_contents. A queue barrier does not prove every optimistic
    /// history entry corresponds to the reloaded disk (or to pages other than the one in view).
    fn reload_live(&mut self) -> Result<(), Error> {
        let contents = self.call_store(Store::read_live_contents)
            .unwrap_or_else(|| Err(Error { code: -5, message: "the writer disconnected during reload".into() }))?;
        let disk = Library::new(contents);
        let selected = self.page_id().filter(|id| disk.supports_page(*id)).or_else(|| disk.opening_page());
        let restored = selected.map(|id| {
            self.call_store(|store| store.read_page(id))
                .unwrap_or_else(|| Err(Error { code: -5, message: "the writer disconnected during reload".into() }))
                .map(|items| loaded_page(&self.store, id, items))
        }).transpose()?;
        self.library.nodes = disk.nodes;
        self.library.settings = disk.settings;
        self.page = restored;
        self.history_reset |= self.history.clear();
        Ok(())
    }

    fn advance(&mut self, now: i64) { self.now = self.now.max(logical_time(now)); }

    fn observe(&mut self) {
        let mut take = false;
        loop {
            match self.store.events.try_recv() {
                Ok(Event::SaveFailed(why)) => self.blocked = Some(why),
                Ok(Event::SaveRecovered) => { self.blocked = None; self.reload = true; }
                Ok(Event::Refused(_, why)) => { self.repair_required = true; self.last_refusal = Some(why); take = true; }
                Ok(Event::ReadFailed(why)) => self.read_error = Some(why),
                Ok(Event::Items { .. } | Event::Asset { .. }) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.writer_lost();
                    break;
                }
            }
        }
        if take {
            if let Some(refused) = self.call_store(Store::take_indexed_refused) { self.absorb(refused); }
        }
    }

    fn writer_lost(&mut self) {
        self.worker_lost = true;
        if let Some(c) = &mut self.contact {
            if c.status.phase == ContactPhase::Pending { c.status.phase = ContactPhase::Uncertain; }
        }
        self.blocked = Some("the writer disconnected; preserve unsaved changes".into());
    }

    fn call_store<T>(&mut self, f: impl FnOnce(&Store) -> T) -> Option<T> {
        if self.worker_lost { return None; }
        // Store's send can panic if the receiver disappears between observation and send. Never
        // unwind the session away with its shadow log and completed ink in that case.
        match catch_unwind(AssertUnwindSafe(|| f(&self.store))) {
            Ok(value) => Some(value),
            Err(_) => { self.writer_lost(); None }
        }
    }

    fn absorb(&mut self, refused: Vec<IndexedRefusal>) {
        if refused.is_empty() { return; }
        self.repair_required = true;
        self.last_refusal = refused.last().map(|r| r.refusal.why.clone());
        let final_ink = final_ink_positions(self.submitted_start, &self.submitted);
        for r in refused {
            self.refused_positions.insert(r.index);
            if let Some(c) = &mut self.contact {
                if c.status.phase == ContactPhase::Pending && is_contact_write(&r.refusal.op, c.status.token) {
                    c.status.phase = ContactPhase::Refused;
                }
            }
            if latest_ink_or_other(&final_ink, r.index, &r.refusal.op) { self.refused.push(r); }
        }
    }

    fn can_write(&self) -> bool { self.allow_write().is_ok() }
    fn unsettled(&self) -> bool { self.contact_status().is_some_and(|c| !c.phase.settled()) }
    fn can_edit(&self) -> bool { !self.unsettled() && self.can_write() }
    fn allow_write(&self) -> Result<(), EditError> {
        if self.worker_lost { return Err(EditError::StoreUnavailable); }
        if self.pending_library.is_some() || self.blocked.is_some() || self.repair_required || self.reload || self.read_error.is_some() || self.proof_failure.is_some() { return Err(EditError::SaveBlocked); }
        if self.submitted.len() >= MAX_OUTSTANDING_OPS || self.submitted_bytes >= MAX_OUTSTANDING_BYTES { return Err(EditError::QueueFull); }
        Ok(())
    }

    fn allow_edit(&mut self) -> Result<(), EditError> {
        self.observe();
        if self.unsettled() { return Err(EditError::ContactUnresolved); }
        self.allow_write()
    }

    fn check_submission(&self, ops: &[Op]) -> Result<usize, EditError> {
        self.submitted_start.checked_add(self.submitted.len() as u64).and_then(|n| n.checked_add(ops.len() as u64))
            .ok_or(EditError::QueueFull)?;
        queue_bytes(self.submitted.len(), self.submitted_bytes, ops)
    }

    fn apply_history(&mut self, edit: &Edit, ops: Vec<Op>, cap: usize) -> Result<(), EditError> {
        check_atomic_ink(&ops, cap)?;
        if images::touches_picture(edit) { return self.replay_picture(edit, ops); }
        let text = edit.iter().any(|change| matches!(change, Change::Item { before, after, .. }
            if before.iter().chain(after).any(|i| matches!(i.body, Body::Unknown {kind: crate::page_edit::text::KIND, ..}))));
        let title = edit.iter().any(|change| matches!(change, Change::Node { before: Some(a), after: Some(b), .. }
            if a.name != b.name || a.style.title_look() != b.style.title_look()));
        if ops.len() > 1 || text || title {
            self.commit_ink(ops, vec![])?;
            self.apply_changes(edit);
        } else {
            let bytes = self.check_submission(&ops)?;
            self.apply(edit, ops, bytes);
        }
        Ok(())
    }

    fn apply_changes(&mut self, edit: &Edit) {
        self.library.apply(edit);
        if let Some(page) = &mut self.page { page.apply(edit); page.log.clear(); }
    }

    fn apply(&mut self, edit: &Edit, ops: Vec<Op>, projected_bytes: usize) {
        self.apply_changes(edit);
        self.submit(ops, projected_bytes);
    }

    /// Only call with a checked projection; the sole owner cannot enqueue between check and submit.
    fn submit(&mut self, ops: Vec<Op>, projected_bytes: usize) {
        if ops.is_empty() { return; }
        self.submitted.extend(ops.iter().cloned());
        self.submitted_bytes = projected_bytes;
        self.next_flush.get_or_insert_with(|| self.now.saturating_add(RETRY_MS));
        let _ = self.call_store(|store| store.save(ops));
    }

    fn assets_for<'a>(&self, ops: impl Iterator<Item = &'a Op>) -> Result<Vec<SavedAsset>, Error> {
        let ids: BTreeSet<_> = ops.filter_map(referenced_asset).collect();
        if ids.is_empty() { return Ok(vec![]); }
        let mut out: Vec<_> = self.submitted.iter().chain(self.refused.iter().map(|r| &r.refusal.op)).filter_map(|op| match op {
            Op::PutAsset { id, mime, data } if ids.contains(id) => Some(SavedAsset { id: *id, mime: mime.as_bytes().to_vec(), bytes: data.clone() }),
            _ => None,
        }).collect();
        if self.worker_lost {
            if ids.iter().all(|id| out.iter().any(|a| a.id == *id)) { return Ok(out); }
            return Err(Error { code: -8, message: "cannot identify every stored asset after disconnect; keep the recovery session".into() });
        }
        let db = Db::open_existing(&self.store.path)?;
        for id in ids {
            let mut s = db.prepare("SELECT CAST(mime AS BLOB),data FROM asset WHERE id=?")?;
            s.bind(&[id.into()])?;
            if s.next()? {
                let mime = s.blob(0).to_vec();
                let bytes = s.blob(1);
                if !out.iter().any(|a| a.id == id && a.mime == mime && a.bytes.as_slice() == bytes) {
                    out.push(SavedAsset { id, mime, bytes: Arc::new(bytes.to_vec()) });
                }
            } else if !out.iter().any(|a| a.id == id) {
                return Err(Error { code: -8, message: format!("asset {id} needed by a pending or refused edit could not be preserved") });
            }
        }
        Ok(out)
    }
}

fn check_atomic_ink(ops: &[Op], cap: usize) -> Result<(), EditError> {
    if ops.len() > cap { return Err(EditError::QueueFull); }
    // Same 8 MiB estimate per direction as queued work, priced independently of the queue.
    checked_bytes(0, ops).map(|_| ())
}

// Limit the count and aggregate byte estimate, including an entire prospective batch. A
// successful Store barrier releases the shadow estimate; background progress alone does not.
fn queue_bytes(existing_ops: usize, existing_bytes: usize, ops: &[Op]) -> Result<usize, EditError> {
    existing_ops.checked_add(ops.len()).filter(|&n| n <= MAX_OUTSTANDING_OPS).ok_or(EditError::QueueFull)?;
    checked_bytes(existing_bytes, ops)
}

pub(crate) fn checked_bytes(existing_bytes: usize, ops: &[Op]) -> Result<usize, EditError> {
    if existing_bytes > MAX_OUTSTANDING_BYTES { return Err(EditError::QueueFull); }
    ops.iter().try_fold(existing_bytes, |total, op|
        total.checked_add(estimated_op_bytes(op)).filter(|&n| n <= MAX_OUTSTANDING_BYTES).ok_or(EditError::QueueFull))
}

fn empty_library(store: &Store) -> Result<bool, Error> {
    let db = Db::open_existing(&store.path)?;
    db.int("SELECT NOT EXISTS(SELECT 1 FROM item) AND NOT EXISTS(SELECT 1 FROM draft) \
        AND NOT EXISTS(SELECT 1 FROM kept_draft) AND NOT EXISTS(SELECT 1 FROM asset)", &[]).map(|v| v == Some(1))
}

fn reserve_session_generation() -> Result<u64, Error> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let mut have = NEXT.load(Ordering::Relaxed);
    loop {
        let next = have.checked_add(1).ok_or_else(|| Error { code: -8, message: "editor generations exhausted".into() })?;
        match NEXT.compare_exchange_weak(have, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(value) => return Ok(value),
            Err(value) => have = value,
        }
    }
}

fn ink_id(op: &Op) -> Option<Id> {
    match op {
        Op::PutItem { item, .. } if item.stroke().is_some() => Some(item.id),
        Op::DeleteItem { id } => Some(*id),
        _ => None,
    }
}

fn final_ink_positions(start: u64, ops: &[Op]) -> BTreeMap<Id, u64> {
    ops.iter().enumerate().filter_map(|(offset, op)| ink_id(op).map(|id| (id, start + offset as u64))).collect()
}

fn latest_ink_or_other(final_ink: &BTreeMap<Id, u64>, index: u64, op: &Op) -> bool {
    ink_id(op).is_none_or(|id| final_ink.get(&id) == Some(&index))
}

fn is_contact_write(op: &Op, token: ContactToken) -> bool {
    matches!(op, Op::PutItem { page, item } if *page == token.page && item.id == token.id && item.z == token.z)
}

fn referenced_asset(op: &Op) -> Option<Id> {
    let (Op::PutItem { item, .. } | Op::Draft { item, .. }) = op else { return None };
    match item.body {
        Body::Image { asset, .. } => Some(asset),
        Body::Unknown { asset, .. } => asset,
        Body::Ink(_) => None,
    }
}

// Keep deadline arithmetic in range even if an injected clock reaches the integer boundary.
fn logical_time(now: i64) -> i64 { now.clamp(0, i64::MAX - BACKUP_MS) }

fn valid_sample(p: &Sample) -> bool {
    p.x.abs() <= MAX_COORD && p.y.abs() <= MAX_COORD && (0.0..=1.0).contains(&p.p)
}
fn valid_width(width: f32) -> bool { width > 0.0 && width <= MAX_WIDTH }

pub(crate) fn display_ink(item: &Item) -> Option<&Stroke> {
    item.stroke().filter(|s| valid_width(s.width_pt) && !s.samples.is_empty() && s.samples.iter().all(valid_sample))
}


fn loaded_page(store: &Store, id: Id, items: Vec<Item>) -> Page {
    let mut p = Page::new(id);
    for item in &items {
        if let Body::Image { asset, .. } = item.body { images::load(&mut p, store, asset); }
    }
    p.load(items);
    p.loaded = true;
    p.log.clear();
    p
}

#[cfg(test)]
mod tests {
    mod pictures;
    mod limits;
    mod room;
    use super::*;
    use crate::model::Rect;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn mixed_recolor_and_clipboard_keep_raw_rgb_and_marker_bytes() {
        use crate::ink_display::CURRENT;
        use crate::model::encode_ink;
        use crate::page_edit::PageEdit::{Paste, Recolor, Remember};

        // The same in-memory plans as page_edit_with_ids, without opening a store.
        let mut page = Page::new(7);
        let ids = vec![1, 2];
        page.load(ids.iter().map(|&id| Item::ink(id, id, Stroke {
            color: [3, 5, 7], highlighter: id == 2, width_pt: 2.,
            samples: vec![Sample { x: 16., y: 32., p: 0.5 }],
        })).collect());
        let raw = [0, 79, 139];
        let (edit, _, _) = Recolor { ids: ids.clone(), color: raw }
            .plan_items(&page, &[], || unreachable!()).unwrap();
        page.apply(&edit);
        let (_, _, clipboard) = Remember { ids: ids.clone() }
            .plan_items(&page, &[], || unreachable!()).unwrap();
        // Recolour the originals again. Pasting must keep the captured raw style.
        let (edit, _, _) = Recolor { ids, color: [0; 3] }
            .plan_items(&page, &[], || unreachable!()).unwrap();
        page.apply(&edit);
        let mut next = 3..=4;
        let (edit, pasted, _) = Paste { dx: 0., dy: 0. }
            .plan_items(&page, &clipboard, || next.next().unwrap()).unwrap();
        page.apply(&edit);
        assert_eq!(pasted, [3, 4]);
        for (i, id) in pasted.iter().enumerate() {
            let before = encode_ink(clipboard[i].stroke().unwrap());
            assert_eq!(&before[..5], &[1, i as u8, 0, 79, 139]);
            let stroke = page.items[id].stroke().unwrap();
            assert_eq!(CURRENT.stroke(stroke), raw);
            assert_eq!(encode_ink(stroke), before);
        }
    }

    struct Dir(PathBuf);
    impl Dir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            loop {
                let p = std::env::temp_dir().join(format!("nightink-editor-refused-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
                match std::fs::create_dir(&p) {
                    Ok(()) => return Self(p),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("synthetic recovery directory: {e}"),
                }
            }
        }
        fn file(&self) -> PathBuf { self.0.join("notes.db") }
    }
    impl Drop for Dir { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

    fn submit(editor: &mut Editor, ops: Vec<Op>) {
        let bytes = editor.check_submission(&ops).unwrap();
        editor.submit(ops, bytes);
    }

    fn asset(id: Id) -> Op { Op::PutAsset { id, mime: "image/synthetic".into(), data: Arc::new(vec![id as u8; 17]) } }
    fn image(page: Id, id: Id, asset: Id, bad: bool) -> Op {
        let mut item = Item::image(id, id, asset, Rect { x0: 0.0, y0: 0.0, x1: 20.0, y1: 20.0 });
        if bad { item.bounds.x0 = f32::NAN; }
        Op::PutItem { page, item: Arc::new(item) }
    }
    fn closed(editor: Editor) -> Recovery {
        match editor.close(0) {
            CloseOutcome::Closed(r) => r,
            CloseOutcome::StillOpen { why, .. } => panic!("close unexpectedly retained the Store: {why}"),
        }
    }

    #[test]
    fn laser_style_is_optional_strict_and_outside_history() {
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        assert_eq!(e.laser_style(), LaserStyle::default());
        e.remember_laser(LaserStyle::default());
        assert!(closed(e).clean());
        let mut e = Editor::open(&t.file(), 1).unwrap();
        assert!(!e.library.settings.contains_key(LASER_KEY));
        for bad in ["", "XYZABC;5", "00000;3", "+12345;8", "000000;4", "FF0000;05", "FF0000;3;", "🙂AB;12"] {
            assert_eq!(LaserStyle::decode(bad), None);
        }
        e.remember_setting(LASER_KEY, "112233;0".into());
        assert!(closed(e).clean());
        let mut e = Editor::open(&t.file(), 2).unwrap();
        assert_eq!(e.laser_style(), LaserStyle::default());
        let style = LaserStyle { color: [0, 7, 255], width: 12 };
        e.remember_laser(style);
        assert!(!e.can_undo() && !e.can_redo());
        assert!(closed(e).clean());
        let e = Editor::open(&t.file(), 3).unwrap();
        assert_eq!(e.laser_style(), style);
        assert_eq!(e.library.settings[LASER_KEY], "0007FF;12");
        assert!(closed(e).clean());
    }

    #[test]
    fn typography398_normal_close_only_preserves_unrelated_preferences_and_history() {
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        assert_eq!(e.typography(), None);
        e.flush(0); // As in the bridge: settle newly created notebook rows before preferences.
        let look = "A;B=C,%\n16\nauto\nTahoma\n20\nfabb12\nA;B=C,%";
        e.remember_typography(look.into());
        e.remember_eraser(false);
        assert!(!e.can_undo() && !e.can_redo());
        assert!(closed(e).clean());
        let mut e = Editor::open(&t.file(), 1).unwrap();
        assert_eq!(e.typography(), Some(look));
        e.remember_typography("x".repeat(1025));
        assert!(!e.whole_eraser());
        assert!(closed(e).clean());
        let e = Editor::open(&t.file(), 2).unwrap();
        assert_eq!(e.typography(), Some(look));
        assert!(closed(e).clean());
    }

    #[test]
    fn laser_unknown_library_setting_survives_normal_open_edit_and_close() {
        use crate::demo_presets::{PenPalette, PEN_PALETTE_KEY};
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let mut pens = PenPalette::default();
        assert!(pens.select(1));
        e.apply_library_action(LibraryAction::SetPens { pens: pens.clone() }, 1).unwrap();
        e.remember_setting("fixture.future.pointer", "FF2D20;5".into());
        assert!(closed(e).clean());

        let mut e = Editor::open(&t.file(), 2).unwrap();
        assert_eq!(e.library.settings["fixture.future.pointer"], "FF2D20;5");
        e.apply_library_action(LibraryAction::NewPage, 3).unwrap();
        e.remember_eraser(false);
        assert!(closed(e).clean());

        let e = Editor::open(&t.file(), 4).unwrap();
        assert_eq!(e.library.settings["fixture.future.pointer"].as_bytes(), b"FF2D20;5");
        assert_eq!(e.library.settings[PEN_PALETTE_KEY], pens.encode());
        assert!(!e.whole_eraser());
        assert!(closed(e).clean());
    }

    #[test]
    fn heading395_no_open_write_signed_epoch_legacy_prefix_and_invalid_setting() {
        use crate::library::EXPORT_TITLE_DATE;
        use crate::model::PageMinute;
        let t = Dir::new();
        let e = Editor::open(&t.file(), 0).unwrap();
        let page = e.page_id().unwrap();
        assert!(closed(e).clean());
        let db = Db::open_existing(&t.file()).unwrap();
        assert_eq!(db.int("PRAGMA user_version", &[]).unwrap(), Some(3));
        assert_eq!(db.int("SELECT 1 FROM setting WHERE key=?", &[EXPORT_TITLE_DATE.into()]).unwrap(), None);
        let name = format!("a{}", "ف".repeat(160));
        let raw = "date=2026-02-31T23:59;future=x;date=2001-12-30T06:08";
        db.run("UPDATE node SET name=?,created=0,style=? WHERE id=?", &[name.as_str().into(), raw.into(), page.into()]).unwrap();
        db.run("INSERT INTO setting VALUES(?,'true')", &[EXPORT_TITLE_DATE.into()]).unwrap();
        let epoch = PageMinute::local(&db, 0).unwrap();
        assert_eq!(PageMinute::local(&db, -1), PageMinute::local(&db, -60_000));
        assert_ne!(PageMinute::local(&db, -1), Some(epoch));
        assert_eq!(PageMinute::local(&db, i64::MAX), None);
        drop(db);
        let mut e = Editor::open(&t.file(), 1).unwrap();
        let h = e.page_heading().unwrap();
        assert!(h.clipped && !h.export && h.date.is_none());
        assert_eq!(h.name, &name[..255]);
        assert_eq!(h.created_ms, 0);
        assert_eq!(h.effective(), Some(epoch));
        assert!(!e.can_undo());
        assert!(closed(e).clean());
        let db = Db::open_reader(&t.file()).unwrap();
        assert_eq!(db.int("SELECT 1 FROM node WHERE id=? AND name=? AND created=0 AND style=?",
            &[page.into(),name.as_str().into(),raw.into()]).unwrap(), Some(1));
        assert_eq!(db.int("SELECT 1 FROM setting WHERE key=? AND value='true'", &[EXPORT_TITLE_DATE.into()]).unwrap(), Some(1));
    }

    fn edit_title(e: &mut Editor, name: &str, size: u8, now: i64) {
        use crate::page_edit::{PageEdit, TitleChange};
        let heading = e.page_heading().unwrap();
        let mut after_look = heading.title_look.clone();
        after_look.size = size;
        let change = TitleChange { before_name: heading.name, after_name: name.into(),
            before_look: heading.title_look, after_look };
        assert!(e.page_edit(PageEdit::Title(change), now, |_| true).unwrap().0);
    }

    #[test]
    fn heading398_row_rename_preserves_undo_redo_for_title_style_and_ink() {
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let id = e.page_id().unwrap();
        let original_size = e.page_heading().unwrap().title_look.size;
        edit_title(&mut e, "First title", 24, 1);
        edit_title(&mut e, "Obsolete title", 24, 2);
        let token = e.reserve_contact(1, 3).unwrap();
        let stroke = test_ink(token.id()).stroke().unwrap().clone();
        e.accept_stroke(token, stroke.clone(), 3).unwrap();
        assert_eq!(e.flush(3).contact.unwrap().phase, ContactPhase::Durable);
        assert!(e.apply_library_action(LibraryAction::Rename { id, name: "Row name".into() }, 4).unwrap().changed);
        edit_title(&mut e, "Row name", 27, 5);
        edit_title(&mut e, "Later title", 27, 6);
        for (i, (undo, name, size, ink)) in [
            (true, "Row name", 27, true), (true, "Row name", 24, true),
            (true, "Row name", 24, false), (true, "Row name", original_size, false),
            (false, "Row name", 24, false), (false, "Row name", 24, true),
            (false, "Row name", 27, true), (false, "Later title", 27, true),
        ].into_iter().enumerate() {
            let now = 7 + i as i64;
            if undo {
                assert!(e.can_undo() && e.undo(now).unwrap());
            } else {
                assert!(e.can_redo() && e.redo(now).unwrap());
            }
            assert_eq!(e.flush(now).waiting_ops, 0);
            let heading = e.page_heading().unwrap();
            assert_eq!((heading.name.as_str(), heading.title_look.size), (name, size));
            let actual = e.ink();
            assert_eq!(actual.len(), usize::from(ink));
            if ink { assert_eq!((actual[0].id, actual[0].stroke), (token.id(), &stroke)); }
            if i == 3 { assert!(!e.can_undo()); }
        }
        assert!(!e.can_redo());
        assert!(closed(e).clean());
    }

    #[test]
    fn heading398_row_rename_rebases_pending_title_redo_without_accepting_stale_title() {
        use crate::page_edit::{PageEdit, TitleChange};
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let id = e.page_id().unwrap();
        let original_size = e.page_heading().unwrap().title_look.size;
        edit_title(&mut e, "Applied title", 23, 1);
        edit_title(&mut e, "Obsolete redo", 23, 2);
        edit_title(&mut e, "Future title", 26, 3);
        assert!(e.undo(4).unwrap() && e.undo(5).unwrap());
        assert!(e.can_undo() && e.can_redo());
        let heading = e.page_heading().unwrap();
        let stale = TitleChange { before_name: heading.name, after_name: "Stale edit".into(),
            before_look: heading.title_look.clone(), after_look: heading.title_look };
        assert!(e.apply_library_action(LibraryAction::Rename { id, name: "Row name".into() }, 6).unwrap().changed);
        assert_eq!(e.page_edit(PageEdit::Title(stale), 7, |_| true), Err(EditError::InvalidInk));
        for (now, undo, size) in [(8, true, original_size), (9, false, 23), (10, false, 26)] {
            if undo {
                assert!(e.can_undo() && e.undo(now).unwrap());
            } else {
                assert!(e.can_redo() && e.redo(now).unwrap());
            }
            let heading = e.page_heading().unwrap();
            assert_eq!((heading.name.as_str(), heading.title_look.size), ("Row name", size));
        }
        assert!(!e.can_redo());
        assert!(closed(e).clean());
    }

    #[test]
    fn heading397_new_pages_show_creation_without_a_library_reader() {
        use crate::model::PageMinute;
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let check = |e: &mut Editor| {
            let id = e.page_id().unwrap();
            let ms = e.node_by_id(id).unwrap().created;
            // Make the old second-reader path fail without touching the actual library.
            let path = std::mem::replace(&mut e.store.path, t.file().with_extension("absent"));
            let h = e.page_heading();
            e.store.path = path;
            let h = h.unwrap();
            assert_eq!(h.created_ms, ms);
            let local = PageMinute::local_timestamp(ms);
            assert_eq!(h.created, local.or_else(|| PageMinute::utc(ms)));
            assert_eq!(h.created_utc, local.is_none());
            assert!(h.effective().is_some() && h.date.is_none());
        };
        check(&mut e);
        e.apply_library_action(LibraryAction::NewPage, 1).unwrap();
        check(&mut e);
        assert!(closed(e).clean());
    }

    #[test]
    fn heading397_transient_local_failure_retries_without_moving_the_heading() {
        use crate::model::{PageMinute, WritingStart};
        let utc = PageMinute::utc(0);
        let local = utc.map(|t| t.step(3, 1));
        let mut pin = HeadingPin { page: 1, start: WritingStart::LEFT, top: Some(-144.),
            created: utc, retry_created_at: Some(0) };
        assert_eq!(pin.creation(0, 0, |_| None), (utc, true));
        assert_eq!(pin.creation(0, 999, |_| panic!("retried during the same second")), (utc, true));
        assert_eq!(pin.creation(0, 1000, |ms| { assert_eq!(ms, 0); local }), (local, false));
        assert_eq!(pin.creation(0, 2000, |_| panic!("successful conversion was not cached")), (local, false));
        assert_eq!(pin.top, Some(-144.));
    }

    #[test]
    fn heading395_page_date_survives_duplicate_recycle_and_backup_not_new_siblings() {
        use crate::backup::restore::{dates, Selection};
        use LibraryAction as A;
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let id = e.page_id().unwrap();
        let date = PageStyle::decode("date=2024-02-29T22:04").page_date().unwrap();
        e.change_paper(1, |s| {
            *s = PageStyle::decode("future=unchanged;breaks=124;lines=grid");
            s.set_page_date(Some(date));
        }).unwrap();
        e.apply_library_action(A::Rename { id, name: "Named".into() }, 2).unwrap();
        let created = e.page_heading().unwrap().created_ms;
        assert!(matches!(e.backup_if_due(80), BackupOutcome::Checked(Some(_))));
        let days = dates(&t.file()).unwrap();
        let b = days[0].browse().unwrap();
        let book = b.window(None, 0).unwrap().0[0].id;
        let section = b.window(Some(book), 0).unwrap().0[0].id;
        let prepared = b.prepare(Selection { book, section: Some(section), pages: vec![id] }).unwrap();
        let copy = e.apply_library_action(A::Duplicate { id }, 81).unwrap().page.unwrap();
        assert_ne!(id, copy);
        assert_eq!(e.page_heading().unwrap().date, Some(date));
        e.use_paper_for_new_pages(82).unwrap();
        for action in [A::NewPage, A::NewSubpage { parent: id }, A::NewPageIn { section }] {
            e.select_page(id, 83).unwrap();
            e.apply_library_action(action, 84).unwrap();
            assert_eq!(e.page_heading().unwrap().date, None);
        }
        e.apply_library_action(A::SoftDelete { id: copy }, 85).unwrap();
        e.apply_library_action(A::Restore { id: copy }, 86).unwrap();
        e.select_page(copy, 87).unwrap();
        assert_eq!(e.page_heading().unwrap().date, Some(date));
        assert_eq!(e.node_by_id(id).unwrap().created, created);
        let restored = e.apply_library_action(A::BringBack(prepared), 88).unwrap().page.unwrap();
        assert_ne!(restored, copy);
        assert_eq!(e.page_heading().unwrap().date, Some(date));
        assert!(e.paper().unwrap().encode().contains("future=unchanged"));
        assert!(closed(e).clean());
    }

    #[test]
    fn heading395_snapshot_includes_exact_committed_preference_and_name() {
        use crate::store::pdf::{PdfTarget, Snapshot};
        use crate::export_layout::ExportMode;
        use LibraryAction as A;
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let id = e.page_id().unwrap();
        let section = e.node_by_id(id).unwrap().parent.unwrap();
        let capture = || Snapshot::open(&t.file(), PdfTarget::Collection(section)).unwrap();
        e.apply_library_action(A::Rename { id, name: "Named".into() }, 1).unwrap();
        e.change_paper(2, |s| assert!(s.set_breaks(&[810.]))).unwrap();
        e.flush(3);
        let old = capture();
        e.apply_library_action(A::SetTitleDateExport(true), 4).unwrap();
        let enabled = capture();
        let long = capture();
        e.apply_library_action(A::Rename { id, name: String::new() }, 5).unwrap();
        let unnamed = capture();
        e.apply_library_action(A::SetTitleDateExport(false), 6).unwrap();
        let a4 = |s: Snapshot| s.plan(ExportMode::A4).unwrap().1;
        let old = a4(old);
        let unnamed = a4(unnamed);
        let enabled = a4(enabled);
        assert!(!old.title_left_out() && !unnamed.title_left_out() && enabled.title_left_out());
        assert_eq!(old.encode_pdf().unwrap(), unnamed.encode_pdf().unwrap());
        let long = long.plan(ExportMode::Continuous).unwrap().1;
        assert_eq!(long.sheets().next().unwrap().start_y_pt, -75.);
        let pdf = long.encode_pdf().unwrap();
        assert_eq!(String::from_utf8_lossy(&pdf).matches("/Subtype /Image").count(), 1);
        assert!(closed(e).clean());
    }

    #[test]
    fn heading395_signed_ink_pinning_lasso_erasers_transform_room_and_reopen() {
        use crate::page_edit::{PageEdit, Room};
        use crate::demo_view::Selection;
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let id = e.page_id().unwrap();
        let pin = e.page_heading().unwrap();
        assert_eq!(pin.top_pt, Some(-75.));
        e.change_paper(1, |s| assert!(s.set_breaks(&[12., 500.]))).unwrap();
        e.flush(2);
        let mut expected = Vec::new();
        for (i, start) in [-50.01, -8.13].into_iter().enumerate() {
            let token = e.reserve_contact(i as u64 + 1, 3).unwrap();
            let mut s = Stroke { color: [15, 70, 180], width_pt: 1.5, highlighter: i == 1,
                samples: (0..=20).map(|p| Sample { x: 65. + p as f32 * 2., y: start + p as f32, p: 0.6 }).collect() };
            e.accept_stroke(token, s.clone(), 4).unwrap();
            assert_eq!(e.flush(5).contact.unwrap().phase, ContactPhase::Durable);
            for p in &mut s.samples { crate::model::quantize(p); }
            expected.push(Item::ink(token.id, token.z, s));
        }
        assert_eq!(e.page_heading().unwrap().top_pt, pin.top_pt);
        let disk = |e: &Editor| e.store.read_page(id).unwrap();
        assert_eq!(disk(&e), expected);
        let page = e.loaded_current_page().unwrap();
        let rect = Rect::new((60., -55.), (110., -25.));
        let ids = page.in_rect(rect);
        assert_eq!(ids, [expected[0].id]);
        assert_eq!(page.lasso(&[(60., -55.), (110., -55.), (110., -25.), (60., -25.)]), ids);
        let start = e.paper().unwrap().look().start;
        let min = start.edit_min(page.scroll_min(), pin.top_pt);
        let selection = Selection::from_ids(page, ids.clone()).unwrap();
        let by = selection.drag_with_limits(&[(85., -40.), (85., -56.)], 1., start.item_bounds(min)).unwrap();
        let beyond = PageEdit::Transform { ids: ids.clone(), by: crate::model::Xform::shift(0., -70.) };
        assert_eq!(e.page_edit(beyond, 6, |_| true), Err(EditError::InvalidInk));
        assert!(e.page_edit(PageEdit::Transform { ids, by }, 6, |_| true).unwrap().0);
        assert!(e.undo(7).unwrap());
        assert_eq!(disk(&e), expected);
        for whole in [false, true] {
            let erase = PageEdit::Erase { path: vec![(85., -40.)], radius_pt: 3., whole };
            assert!(e.page_edit(erase, 8, |_| true).unwrap().0);
            assert_eq!(disk(&e).len(), if whole { 1 } else { 3 });
            assert!(e.undo(9).unwrap());
            assert_eq!(disk(&e), expected);
        }
        let room = |dy: f32| PageEdit::Room(Room::pull(crate::model::Look { lines: Lines::Blank, ..Default::default() }, -60., -60. + dy, 1.));
        assert_eq!(e.page_edit(room(-20.), 10, |_| true), Err(EditError::InvalidInk));
        assert_eq!(disk(&e), expected);
        assert_eq!(e.paper().unwrap().breaks(), [12., 500.]);
        assert!(e.page_edit(room(20.), 11, |_| true).unwrap().0);
        assert_eq!(e.paper().unwrap().breaks(), [32., 520.]);
        assert!(e.undo(12).unwrap() && e.redo(13).unwrap() && e.undo(14).unwrap());
        assert_eq!(disk(&e), expected);
        assert!(closed(e).clean());
        let mut e = Editor::open(&t.file(), 15).unwrap();
        let above = e.page_heading().unwrap().top_pt.unwrap();
        assert!(above + 75. <= expected[0].bounds.y0 - 4.);
        assert_eq!(disk(&e), expected);
        assert!(closed(e).clean());
    }

    #[test]
    fn page_cuts_edit_undo_redo_room_and_reopen() {
        use crate::page_edit::{PageEdit, Room};
        use crate::export_layout::{plan, ExportDocument, ExportMode, ExportPageInput};
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let page = e.page_id().unwrap();
        let old = PageStyle::decode("dir=rtl;breaks=100,400,700;future=ok");
        assert!(e.change_paper(1, |s| *s = old.clone()).unwrap());
        e.flush(2);
        let token = e.reserve_contact(1, 3).unwrap();
        let stroke = Stroke { color: [50,70,100], width_pt: 2., highlighter: false,
            samples: vec![Sample { x: 120., y: 920., p: 0.5 }] };
        e.accept_stroke(token, stroke, 4).unwrap();
        assert!(closed(e).clean());
        let mut e = Editor::open(&t.file(), 5).unwrap();
        assert_eq!(e.paper(), Some(&old));
        let disk = |e: &Editor| e.store.read_page(page).unwrap();
        let original = disk(&e);
        let guides = |e: &Editor| {
            let doc = ExportDocument::try_new(&[ExportPageInput { page_id: page, style: e.paper().unwrap(), items: &disk(e) }]).unwrap();
            crate::demo_view::PageGuides::from_plan(&plan(&doc, ExportMode::A4).unwrap(), page).unwrap()
        };
        let change = guides(&e).cuts().change(1, Some(360.)).unwrap();
        assert!(e.page_edit(change.clone(), 6, |_| true).unwrap().0);
        assert!(e.page_edit(change, 7, |_| true).is_err());
        assert_eq!(e.paper().unwrap().breaks(), [100.,360.,700.]);
        assert!(e.undo(8).unwrap());
        assert_eq!(e.paper(), Some(&old));
        assert!(!e.can_undo());
        assert!(e.redo(9).unwrap());
        let reset = guides(&e).cuts().clear().unwrap();
        assert!(e.page_edit(reset, 10, |_| true).unwrap().0);
        assert!(e.paper().unwrap().breaks().is_empty());
        assert!(e.undo(11).unwrap());
        assert_eq!(disk(&e), original);
        let room = Room::pull(crate::model::Look { spacing: 24., ..Default::default() }, 200., 250., 1.);
        assert!(e.page_edit(PageEdit::Room(room), 12, |_| true).unwrap().0);
        assert_eq!(e.paper().unwrap().breaks(), [100.,408.,748.]);
        assert_eq!(disk(&e)[0].stroke().unwrap().samples[0].y, 968.);
        assert!(e.undo(13).unwrap());
        assert_eq!(e.paper().unwrap().breaks(), [100.,360.,700.]);
        assert_eq!(disk(&e), original);
        assert!(e.redo(14).unwrap());
        assert!(closed(e).clean());
        let e = Editor::open(&t.file(), 15).unwrap();
        assert_eq!(e.paper().unwrap(), &PageStyle::decode("dir=rtl;breaks=100,408,748;future=ok"));
        assert_eq!(disk(&e)[0].stroke().unwrap().samples[0].y, 968.);
        assert!(closed(e).clean());
    }

    #[test]
    fn page_cuts_room_picture_and_style_rollback_together() {
        use crate::page_edit::{PageEdit, Room};
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let page = e.page_id().unwrap();
        let mut dib = vec![0; 40 + 16 * 16 * 4];
        dib[0] = 40; dib[4] = 16; dib[8] = 16; dib[12] = 1; dib[14] = 32;
        let view = Rect::new((0., 300.), (100., 400.));
        assert!(e.paste(crate::image_asset::parse_dib(&dib).unwrap().into(), view, 1., 1).unwrap());
        assert!(e.change_paper(2, |s| assert!(s.set_breaks(&[120.,480.]))).unwrap());
        e.flush(3);
        let before = e.store.read_page(page).unwrap();
        let pull = || PageEdit::Room(Room::pull(crate::model::Look { spacing: 24., ..Default::default() }, 200., 170., 1.));
        let db = Db::open_existing(&t.file()).unwrap();
        db.exec("CREATE TRIGGER refuse BEFORE INSERT ON node BEGIN SELECT RAISE(ABORT,'full'); END").unwrap();
        assert_eq!(e.page_edit(pull(), 4, |_| true), Err(EditError::PictureNotSaved));
        assert_eq!(e.store.read_page(page).unwrap(),before);
        assert_eq!(e.paper().unwrap().breaks(), [120.,480.]);
        db.exec("DROP TRIGGER refuse").unwrap();
        drop(db);
        assert!(e.page_edit(pull(),5, |_| true).unwrap().0);
        assert_eq!(e.store.read_page(page).unwrap()[0].bounds.y0,before[0].bounds.y0 - 24.);
        assert_eq!(e.paper().unwrap().breaks(), [120.,456.]);
        assert!(e.undo(6).unwrap());
        assert_eq!(e.store.read_page(page).unwrap(),before);
        assert_eq!(e.paper().unwrap().breaks(), [120.,480.]);
        assert!(e.redo(7).unwrap());
        assert!(closed(e).clean());
        let e = Editor::open(&t.file(),8).unwrap();
        assert_eq!(e.paper().unwrap().breaks(), [120.,456.]);
        assert_eq!(e.store.read_page(page).unwrap()[0].bounds.y0,before[0].bounds.y0 - 24.);
        assert!(closed(e).clean());
    }

    #[test]
    fn paper_default_one_undo_redo_and_reopen_ignores_page_content() {
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let source = e.page_id().unwrap();
        let wanted = PageStyle::decode("paper=88EECC;lines=vertical;spacing=42;dir=rtl;breaks=75;keep=1+2;future=here");
        assert!(e.change_paper(1, |s| *s = wanted.clone()).unwrap());
        assert!(e.use_paper_for_new_pages(2).unwrap());
        assert!(!e.use_paper_for_new_pages(3).unwrap());
        assert!(e.undo(4).unwrap());
        assert_eq!(e.paper(), Some(&wanted));
        assert!(e.library.paper_default().is_none());
        assert!(e.redo(5).unwrap());
        assert!(e.uses_paper_default(wanted.look()));
        assert!(closed(e).clean());
        let mut e = Editor::open(&t.file(), 6).unwrap();
        assert_eq!(e.paper(), Some(&wanted));
        assert!(e.uses_paper_default(wanted.look()));
        assert!(e.set_lines(Lines::Columns, 7).unwrap());
        assert!(!e.uses_paper_default(e.paper().unwrap().look()));
        assert_eq!(e.flush(8).waiting_ops, 0);
        let new = e.apply_library_action(LibraryAction::NewPage, 9).unwrap().created.unwrap();
        assert_ne!(new, source);
        let style = e.paper().unwrap();
        assert!(e.uses_paper_default(style.look()));
        assert_eq!(style.look(), wanted.for_new_page().look());
        assert!(style.breaks().is_empty() && style.groups().is_empty() && !style.encode().contains("future"));
        assert!(closed(e).clean());
    }

    #[test]
    fn new_and_opened_empty_sections_use_the_chosen_new_page_paper() {
        use crate::library::{LibraryKind, Placement};
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let book = e.page_position().unwrap().notebook.0;
        let wanted = PageStyle::decode("paper=88EECC;lines=vertical;spacing=42");
        assert!(e.change_paper(1, |s| *s = wanted.clone()).unwrap());
        assert!(e.use_paper_for_new_pages(2).unwrap());
        assert!(e.set_lines(Lines::Columns, 3).unwrap());
        let empty = e.apply_library_action(LibraryAction::Create {
            kind: LibraryKind::Section, parent: Some(book), name: "Empty".into(), placement: Placement::End,
        }, 4).unwrap().created.unwrap();
        let added = e.apply_library_action(LibraryAction::NewSection { book }, 5).unwrap().created.unwrap();
        assert_eq!(e.page_position().unwrap().section.0, added);
        assert_eq!(e.page_position().unwrap().total, 1);
        assert_eq!(e.paper().unwrap().look(), wanted.look());
        let first = e.page_id().unwrap();
        let next = e.apply_library_action(LibraryAction::OpenSection { id: empty, preferred: None, rename: None }, 6).unwrap();
        assert_ne!(e.page_id(), Some(first));
        assert_eq!(next.created, e.page_id());
        assert_eq!(e.page_position().unwrap().section.0, empty);
        assert_eq!(e.page_position().unwrap().total, 1);
        assert_eq!(e.paper().unwrap().look(), wanted.look());
        assert!(closed(e).clean());
        let e = Editor::open(&t.file(), 7).unwrap();
        assert_eq!(e.paper().unwrap().look(), wanted.look());
        assert_eq!(e.node_by_id(first).unwrap().style.look(), wanted.look());
        assert!(closed(e).clean());
    }

    #[test]
    fn paper_preference_replacement_keeps_unknown_setting_fields() {
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let key = crate::library::PAPER_DEFAULT;
        let old = "future=keep;paper=331100;lines=blank";
        let edit = e.library.set(key, old.into());
        assert!(e.commit_paper_edit(edit).unwrap());
        assert!(e.use_paper_for_new_pages(1).unwrap());
        assert!(e.library.settings[key].starts_with("future=keep;"));
        assert!(e.undo(2).unwrap());
        assert_eq!(e.library.settings[key], old);
        assert!(closed(e).clean());
    }

    #[test]
    fn editable_shape_survives_adjust_transform_color_clipboard_undo_and_reopen() {
        use crate::model::{ShapeForm, ShapePart, Xform};
        use crate::page_edit::PageEdit::*;
        let dir = Dir::new();
        let mut e = Editor::open(&dir.file(), 0).unwrap();
        let line = |x, end, width_pt| Stroke { color: [3,5,7], highlighter: true, width_pt,
            samples: vec![Sample { x, y: 10., p: 0.5 }, Sample { x: end, y: 10., p: 0.5 }] };
        let form = ShapeForm { kind: 0, dashed: false, start: (20.,10.), end: (60.,10.), control: (0.5,0.5) };
        let part = |e: &Editor, ids: &[Id]| {
            let p = e.loaded_current_page().unwrap();
            ShapePart::complete(ids.iter().map(|id| p.items[id].as_ref())).map(|(p,s)| (p,s.clone()))
        };
        let token = e.reserve_contact(1,1).unwrap();
        e.accept_with_form(token, line(20.,60.,2.), 2, Some(form)).unwrap();
        e.flush(3);
        let id = token.id();
        assert_eq!(part(&e,&[id]).unwrap().0.form, form);
        let dashed = ShapeForm { kind: 1, dashed: true, end: (70.,10.), ..form };
        let draw = DrawShape { replace: vec![id], form: dashed, strokes: vec![line(20.,40.,3.),line(50.,70.,3.)] };
        assert!(e.page_edit(draw.clone(),4, |_| false).is_err());
        assert_eq!(part(&e,&[id]).unwrap().0.form, form);
        let (_,ids) = e.page_edit(draw,5, |_| true).unwrap();
        assert_eq!(part(&e,&ids).unwrap().0.form,dashed);
        assert!(part(&e,&ids[..1]).is_none());
        assert!(e.undo(6).unwrap());
        assert_eq!(part(&e,&[id]).unwrap().0.form, form);
        assert!(e.redo(7).unwrap());
        assert_eq!(part(&e,&ids).unwrap().1.width_pt,3.);
        let by = Xform { sx: 2., sy: 2., dx: 4., dy: 8. };
        e.page_edit(Transform { ids: ids.clone(), by },8, |_| true).unwrap();
        e.page_edit(Recolor { ids: ids.clone(), color: [9,8,7] },9, |_| true).unwrap();
        let (p,s) = part(&e,&ids).unwrap();
        assert_eq!((p.form.start,p.form.end), ((44.,28.),(144.,28.)));
        assert_eq!((s.color,s.width_pt,s.highlighter), ([9,8,7],6.,true));
        e.page_edit(Remember { ids: ids.clone() },10, |_| true).unwrap();
        let (_,copies) = e.page_edit(Paste { dx: 1.,dy: 50. },11, |_| true).unwrap();
        let (copy,_) = part(&e,&copies).unwrap();
        assert_ne!(p.group,copy.group);
        assert_eq!(copy.form.start,(45.,78.));
        assert!(part(&e,&[ids[0], copies[1]]).is_none());
        let (_,dup) = e.page_edit(Duplicate { ids: ids.clone(), dx: 1.,dy: 100. },12, |_| true).unwrap();
        assert_eq!(part(&e,&dup).unwrap().0.form.start,(45.,128.));
        e.page_edit(Erase { path: vec![(64.,28.)], radius_pt: 3., whole: false },13, |_| true).unwrap();
        assert!(part(&e,&ids).is_none());
        assert!(e.undo(14).unwrap());
        assert_eq!(part(&e,&ids).unwrap().0,p);
        e.page_edit(Erase { path: vec![(64.,28.)], radius_pt: 3., whole: true },15, |_| true).unwrap();
        assert!(!e.loaded_current_page().unwrap().items.contains_key(&ids[0]));
        assert!(part(&e,&ids[1..]).is_none());
        assert!(closed(e).clean());
        let e = Editor::open(&dir.file(),16).unwrap();
        assert_eq!(part(&e,&copies).unwrap().0,copy);
        assert!(part(&e,&ids[1..]).is_none());
        assert!(closed(e).clean());
    }

    #[test]
    fn text_box_durable_before_close_stale_refusal_undo_redo_and_print() {
        use crate::page_edit::{PageEdit, text::{ChangeBox, Document, Editor as Text}};
        use crate::store::pdf::{PdfTarget, Snapshot};
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let mut text = Text::default();
        let mut change = ChangeBox { before: None, doc: text.doc.clone(), bounds: Rect::new((1.,1.), (210.,80.)) };
        assert_eq!(e.page_edit(PageEdit::Text(change.clone()), 1, |_| true), Ok((false, vec![])));
        for u in "سلام Davaat".encode_utf16() { assert!(text.type_unit(u)); }
        change.doc = text.doc.clone();
        let (_, ids) = e.page_edit(PageEdit::Text(change.clone()), 2, |_| true).unwrap();
        let id = ids[0];
        let saved = |e:&Editor| e.loaded_current_page().unwrap().items[&id].clone();
        change.before = Some(saved(&e));
        let old = change.clone();
        change.bounds = Rect::new((-20.,25.), (230.,105.));
        text.mark(0, false);
        text.mark(4, true);
        text.format(|s| {s.size=20; s.face="Tahoma".into(); s.color=[201,84,66];});
        change.doc = text.doc.clone();
        assert!(e.page_edit(PageEdit::Text(change.clone()), 3, |_| true).unwrap().0);
        assert_eq!(e.page_edit(PageEdit::Text(old.clone()), 4, |_| true), Err(EditError::InvalidInk));
        assert!(e.undo(5).unwrap());
        assert_eq!(saved(&e), old.before.unwrap());
        assert!(e.redo(6).unwrap());
        assert_eq!(saved(&e).bounds, change.bounds);
        // Independent reader on a live WAL: no close, timer or blur needed for durable bytes.
        let page = e.page_id().unwrap();
        let source = e.node_by_id(page).unwrap().clone();
        let target = PdfTarget::Collection(source.parent.unwrap());
        assert_eq!(e.store.sheet(source).unwrap().item_count(), 1);
        let (_,plan) = Snapshot::open(&t.file(), target).unwrap().plan(crate::export_layout::ExportMode::A4).unwrap();
        let pdf = plan.encode_pdf().unwrap();
        assert!(pdf.windows(15).any(|p| p == b"/Subtype /Image"));
        assert!(closed(e).clean());
        let mut e = Editor::open(&t.file(), 7).unwrap();
        assert_eq!(Document::read(&saved(&e)), Some(text.doc));
        assert!(e.undisplayable_items().is_empty());
        change.before = Some(saved(&e));
        change.doc = Document::default();
        assert!(e.page_edit(PageEdit::Text(change), 8, |_| true).unwrap().0);
        assert!(!e.loaded_current_page().unwrap().items.contains_key(&id));
        assert!(e.undo(9).unwrap());
        assert_eq!(Document::read(&saved(&e)).unwrap().plain(), "سلام Davaat");
        assert!(closed(e).clean());
    }

    #[test]
    fn page_edit_width_limit_allows_shrinking_and_deleting_older_wide_ink() {
        use crate::model::Xform;
        use crate::page_edit::PageEdit::*;
        let t = Dir::new();
        let mut e = Editor::open(&t.file(), 0).unwrap();
        let token = e.reserve_contact(1, 1).unwrap();
        let wide = Stroke { color: [255; 3], width_pt: 284., highlighter: false,
            samples: vec![Sample { x: 200., y: 200., p: 0.5 }] };
        e.accept_stroke(token, wide.clone(), 2).unwrap();
        assert_eq!(e.flush(3).waiting_ops, 0);
        let ids = vec![token.id()];
        let recolor = Recolor { ids: ids.clone(), color: [0; 3] };
        assert_eq!(e.page_edit(recolor, 4, |_| unreachable!()), Err(EditError::InvalidInk));
        let shrink = Transform { ids: ids.clone(), by: Xform { sx: 0.5, sy: 0.5, ..Xform::ID } };
        assert!(e.page_edit(shrink, 5, |_| true).unwrap().0);
        assert_eq!(e.ink()[0].stroke.width_pt, 142.);
        assert!(e.undo(6).unwrap());
        assert_eq!(e.ink()[0].stroke, &wide);
        assert!(e.redo(7).unwrap());
        assert!(e.undo(8).unwrap());
        assert!(e.page_edit(Delete { ids }, 9, |_| true).unwrap().0);
        assert!(e.ink().is_empty());
        assert!(closed(e).clean());
    }

    #[test]
    fn randomized_stacking_matches_the_old_live_scan_and_stored_rows() {
        use crate::model::{encode_body, Xform};
        use crate::page_edit::PageEdit::*;

        let t = Dir::new();
        let mut editor = Editor::open(&t.file(), 0).unwrap();
        let mut seed = 0x9e37_79b9_u32;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        let mut dib = [0u8; 44]; // 1x1 synthetic RGB picture
        for (index, byte) in [(0, 40), (4, 1), (8, 1), (12, 1), (14, 32)] { dib[index] = byte; }
        let picture = Arc::new(crate::image_asset::parse_dib(&dib).unwrap());
        let view = Rect::new((0., 0.), (100., 100.));
        for now in 1..=160 {
            if now % 40 == 0 {
                assert!(closed(editor).clean());
                editor = Editor::open(&t.file(), now).unwrap();
            }
            // Old allocation rule, including images and all equal-z fragments.
            let page = editor.loaded_current_page().unwrap();
            let z = page.items.values().map(|i| i.z).max().unwrap_or(0).max(0) + 1;
            let mut ids: Vec<_> = page.items.keys().copied().collect();
            ids.sort_unstable_by_key(|id| (page.items[id].z, *id));
            let token = editor.reserve_contact(1, now).unwrap();
            assert_eq!(token.z(), z);
            let op = random() % 10;
            if ids.is_empty() || op < 3 {
                let mut ink = test_ink(token.id()).stroke().unwrap().clone();
                for p in &mut ink.samples { p.y += (now % 7) as f32 * 750.; }
                editor.accept_stroke(token, ink, now).unwrap();
            } else {
                editor.discard_contact(token).unwrap();
                let id = ids[random() % ids.len()];
                match op {
                    3 => {
                        editor.paste(picture.clone(), view, 1., now).unwrap();
                        assert_eq!(editor.loaded_current_page().unwrap().items.values().map(|i| i.z).max(), Some(z));
                    }
                    4 => { editor.page_edit(Delete { ids: vec![ids.pop().unwrap()] }, now, |_| true).unwrap(); }
                    5 => { editor.page_edit(Transform { ids: vec![id], by: Xform::shift(4., 810.) }, now, |_| true).unwrap(); }
                    6 | 7 => {
                        let action = if op == 6 {
                            editor.page_edit(Cut { ids: vec![id] }, now, |_| unreachable!()).unwrap();
                            Paste { dx: 3., dy: 20. }
                        } else {
                            editor.page_edit(Remember { ids: vec![id] }, now, |_| unreachable!()).unwrap();
                            Paste { dx: 4., dy: 32. }
                        };
                        let (_, copies) = editor.page_edit(action, now, |_| true).unwrap();
                        assert_eq!(editor.loaded_current_page().unwrap().items[&copies[0]].z, z);
                    }
                    8 => { editor.undo(now).unwrap(); }
                    _ => { editor.redo(now).unwrap(); }
                }
            }
            assert_eq!(editor.flush(now).waiting_ops, 0);
            let page = editor.loaded_current_page().unwrap();
            let db = Db::open_existing(&t.file()).unwrap();
            let mut rows = db.prepare("SELECT id,z,kind,data FROM item ORDER BY z,id").unwrap();
            let mut expected: Vec<_> = page.items.values().collect();
            expected.sort_unstable_by_key(|i| (i.z, i.id));
            for i in expected {
                assert!(rows.next().unwrap());
                let (kind, bytes) = encode_body(&i.body);
                assert_eq!((rows.int(0), rows.int(1), rows.int(2)), (i.id, i.z, kind));
                assert_eq!(rows.blob(3), bytes);
            }
            assert!(!rows.next().unwrap());
        }
        assert!(closed(editor).clean());
    }

    #[test]
    fn library_action_unreadable_commit_freezes_until_original_store_readback() {
        use crate::library::{LibraryAction as A, LibraryKind, Placement, ACTIVE_PAGE_KEY};
        let t = Dir::new();
        let path = t.file();
        let mut editor = Editor::open(&path, 0).unwrap();
        let first = editor.page_id().unwrap();
        let section = editor.library.nodes[&first].parent;
        let other = editor.apply_library_action(A::Create { kind: LibraryKind::Page, parent: section,
            name: "other".into(), placement: Placement::End }, 1).unwrap().created.unwrap();
        let token = editor.reserve_contact(9, 2).unwrap();
        let item = test_ink(token.id());
        editor.accept_stroke(token, item.stroke().unwrap().clone(), 2).unwrap();
        assert_eq!(editor.flush(2).contact.unwrap().phase, ContactPhase::Durable);
        let action = A::SoftDelete { id: first };
        let plan = Arc::new(editor.library.plan(action.clone(), Some(first), true).unwrap());
        editor.pending_library = Some(LibraryHold { plan: plan.clone(), proof: None, why: "unchecked".into() });
        let outcome = editor.store.apply_library_with_unreadable_commit(plan);
        assert!(editor.finish_library_action(outcome).unwrap_err().is_uncertain());
        assert_eq!(editor.page_id(), Some(first));
        assert_eq!(editor.contact_status().unwrap().phase, ContactPhase::Durable);
        let query = LibraryQuery::Trash { offset: 0, limit: 1 };
        assert!(editor.library_snapshot(query).unwrap_err().is_uncertain());
        assert!(editor.apply_library_action(action, 3).unwrap_err().is_uncertain());
        assert_eq!(editor.reserve_contact(10, 3), Err(EditError::SaveBlocked));
        assert!(matches!(editor.backup_if_due(BACKUP_MS), BackupOutcome::Deferred));
        let mut editor = match editor.close(3) {
            CloseOutcome::StillOpen { editor, .. } => editor,
            _ => panic!("the unresolved action left live custody"),
        };
        let db = Db::open_existing(&path).unwrap();
        let persisted = |key: &str| db.int("SELECT CAST(value AS INTEGER) FROM setting WHERE key=?", &[key.into()]).unwrap();
        assert_eq!(persisted(ACTIVE_PAGE_KEY), Some(other));
        let count = db.int("SELECT modified FROM node WHERE id=?", &[first.into()]).unwrap();
        let receipt = editor.reconcile_library_action().unwrap();
        assert_eq!((receipt.changed, receipt.page, editor.page_id()), (true, Some(other), Some(other)));
        assert_eq!(editor.library_snapshot(query).unwrap().rows[0].id, first);
        assert_eq!(db.int("SELECT modified FROM node WHERE id=?", &[first.into()]).unwrap(), count, "proof did not write the action again");
        assert_eq!(editor.reconcile_library_action(), Err(LibraryError::NoUncertainAction));
        assert!(closed(*editor).clean());
    }

    #[test]
    fn queue_admission_checks_exact_limits_and_the_entire_batch() {
        let empty = Op::DeleteItem { id: 1 };
        let bytes = estimated_op_bytes(&empty);
        assert_eq!(queue_bytes(MAX_OUTSTANDING_OPS - 1, MAX_OUTSTANDING_BYTES - bytes, &[empty.clone()]), Ok(MAX_OUTSTANDING_BYTES));
        assert_eq!(queue_bytes(MAX_OUTSTANDING_OPS - 1, 0, &[empty.clone(), empty.clone()]), Err(EditError::QueueFull));
        assert_eq!(queue_bytes(0, MAX_OUTSTANDING_BYTES - bytes, &[empty.clone(), empty.clone()]), Err(EditError::QueueFull));
        assert_eq!(queue_bytes(usize::MAX, 0, &[empty.clone()]), Err(EditError::QueueFull));
        assert_eq!(queue_bytes(0, usize::MAX, &[empty]), Err(EditError::QueueFull));
    }

    #[test]
    fn undo_projection_reverses_operation_order_and_prices_the_actual_direction() {
        use crate::model::Change;
        let item = Arc::new(Item::image(17, 1, 21, Rect { x0: 0.0, y0: 0.0, x1: 20.0, y1: 20.0 }));
        let edit = vec![
            Change::Item { page: 5, id: 17, before: None, after: Some(item) },
            Change::Setting { key: "k".into(), before: "old".into(), after: "much longer".into() },
        ];
        let forward = ops_of(&edit);
        let undo = crate::store::undo_ops_of(&edit);
        assert!(matches!(forward.as_slice(), [Op::PutItem { page: 5, .. }, Op::PutSetting { value, .. }] if value == "much longer"));
        assert!(matches!(undo.as_slice(), [Op::PutSetting { value, .. }, Op::DeleteItem { id: 17 }] if value == "old"));
        let inverse_cost = undo.iter().map(estimated_op_bytes).sum::<usize>();
        let occupied = MAX_OUTSTANDING_BYTES - inverse_cost;
        assert_eq!(queue_bytes(0, occupied, &undo), Ok(MAX_OUTSTANDING_BYTES));
        assert_eq!(queue_bytes(0, occupied, &forward), Err(EditError::QueueFull));
    }

    #[test]
    fn shutdown_success_without_a_live_readback_transfers_the_whole_item_once() {
        let dir = Dir::new();
        let path = dir.file();
        let mut editor = Editor::open(&path, 0).unwrap();
        editor.flush(0);
        let db = Db::open_existing(&path).unwrap();
        db.exec("CREATE TRIGGER stop_lift BEFORE INSERT ON item BEGIN SELECT RAISE(ABORT,'waiting'); END").unwrap();
        let token = editor.reserve_contact(1, 1).unwrap();
        let whole = Stroke { color: [19, 51, 72], width_pt: 3.0, highlighter: true,
            samples: vec![Sample { x: 2.0, y: 3.0, p: 0.5 }, Sample { x: 4.0, y: 6.0, p: 0.75 }] };
        assert_eq!(editor.accept_stroke(token, whole.clone(), 2).unwrap().phase, ContactPhase::Pending);
        assert_eq!(editor.flush(3).waiting_ops, 1);
        // Model the blocker clearing only after close's last live barrier. The original Store
        // still retries on shutdown, but this path no longer has a live canonical readback.
        db.exec("DROP TRIGGER stop_lift").unwrap();
        drop(db);
        let CloseOutcome::Closed(report) = editor.finish_close() else { panic!("expected a custody report"); };
        assert!(!report.clean() && report.why.as_deref().is_some_and(|why| why.contains("not verified")));
        assert_eq!(report.contact.unwrap().phase, ContactPhase::Uncertain);
        assert!(report.waiting.is_empty() && report.refused.is_empty() && report.held.is_none());
        let [Op::PutItem { page, item }] = report.uncertain.as_slice() else { panic!("expected one whole lift: {report:?}"); };
        assert_eq!((*page, item.as_ref()), (token.page(), &Item::ink(token.id(), token.z(), whole)));
        let reopened = Editor::open(&path, 4).unwrap();
        assert_eq!(reopened.ink()[0].stroke, item.stroke().unwrap());
        assert!(!reopened.can_undo() && !reopened.opened().recovered_stroke);
        assert!(closed(reopened).clean());
    }

    fn test_ink(id: Id) -> Item {
        Item::ink(id, 1, Stroke { color: [15, 41, 52], width_pt: 2.0, highlighter: false,
            samples: vec![Sample { x: 2.0, y: 3.0, p: 0.5 }, Sample { x: 4.0, y: 6.0, p: 0.75 }] })
    }

    fn put_test_ink(page: Id, id: Id) -> Op { Op::PutItem { page, item: Arc::new(test_ink(id)) } }

    fn start_redo(editor: &mut Editor) -> ContactToken {
        let token = editor.reserve_contact(4, 1).unwrap();
        editor.accept_stroke(token, test_ink(token.id()).stroke().unwrap().clone(), 1).unwrap();
        assert_eq!(editor.flush(1).contact.unwrap().phase, ContactPhase::Durable);
        assert!(editor.undo(2).unwrap());
        assert_eq!(editor.flush(2).unverified_ink, 0);
        token
    }

    #[test]
    fn redo_saved_only_at_shutdown_is_still_unverified() {
        let dir = Dir::new();
        let path = dir.file();
        let mut editor = Editor::open(&path, 0).unwrap();
        let token = start_redo(&mut editor);
        let db = Db::open_existing(&path).unwrap();
        db.exec("CREATE TRIGGER stop_redo BEFORE INSERT ON item BEGIN SELECT RAISE(ABORT,'waiting'); END").unwrap();
        assert!(editor.redo(3).unwrap());
        assert_eq!(editor.flush(4).waiting_ops, 1);
        // Clear only after the last live barrier. Shutdown may save the row but cannot certify it.
        db.exec("DROP TRIGGER stop_redo").unwrap();
        drop(db);
        let CloseOutcome::Closed(report) = editor.finish_close() else { panic!("expected a custody report"); };
        assert!(!report.clean() && report.why.as_deref().unwrap().contains("not verified"));
        assert!(report.waiting.is_empty() && report.refused.is_empty() && report.held.is_none());
        let [Op::PutItem { page, item }] = report.uncertain.as_slice() else { panic!("expected one redo: {report:?}"); };
        assert_eq!((*page, item.as_ref()), (token.page(), &test_ink(token.id())));
        let reopened = Editor::open(&path, 5).unwrap();
        assert_eq!(reopened.ink()[0].stroke, item.stroke().unwrap());
        assert!(!reopened.can_undo() && !reopened.opened().recovered_stroke);
        assert!(closed(reopened).clean());
    }

    #[test]
    fn a_writer_disconnect_keeps_the_exact_pending_redo() {
        let dir = Dir::new();
        let path = dir.file();
        let mut editor = Editor::open_with_wake(&path, 0, || panic!("synthetic writer disconnect")).unwrap();
        let token = start_redo(&mut editor);
        let db = Db::open_existing(&path).unwrap();
        db.exec("CREATE TRIGGER stop_redo BEFORE INSERT ON item BEGIN SELECT RAISE(ABORT,'waiting'); END").unwrap();
        assert!(editor.redo(3).unwrap());
        let status = editor.flush(4);
        assert_eq!(status.unverified_ink, 1);
        assert_eq!(editor.reserve_contact(5, 5), Err(EditError::StoreUnavailable));
        let report = closed(editor);
        assert!(!report.clean() && report.why.as_deref().unwrap().contains("disconnected"));
        assert!(report.waiting.is_empty() && report.refused.is_empty() && report.held.is_none());
        let [Op::PutItem { page, item }] = report.uncertain.as_slice() else { panic!("expected one redo: {report:?}"); };
        assert_eq!((*page, item.as_ref()), (token.page(), &test_ink(token.id())));
        db.exec("DROP TRIGGER stop_redo").unwrap();
        drop(db);
        let reopened = Editor::open(&path, 6).unwrap();
        assert!(reopened.ink().is_empty() && !reopened.opened().recovered_stroke);
        assert!(closed(reopened).clean());
    }

    #[test]
    fn superseded_refusal_cannot_mask_an_identical_final_write_or_other_custody() {
        let dir = Dir::new();
        let path = dir.file();
        let mut editor = Editor::open(&path, 0).unwrap();
        editor.flush(0);
        let page = editor.page_id().unwrap();
        let db = Db::open_existing(&path).unwrap();
        db.exec("CREATE TABLE fixture_failure(v INTEGER NOT NULL); \
            CREATE TRIGGER refused BEFORE INSERT ON item WHEN NEW.id=103 OR \
            (NEW.id=101 AND NOT EXISTS(SELECT 1 FROM setting WHERE key='fixture-switch')) \
            BEGIN INSERT INTO fixture_failure VALUES(NULL); END; \
            CREATE TRIGGER lose_other AFTER INSERT ON item WHEN NEW.id=102 BEGIN DELETE FROM item WHERE id=NEW.id; END;").unwrap();
        submit(&mut editor, vec![put_test_ink(page, 101), Op::PutSetting { key: "fixture-switch".into(), value: "yes".into() },
            put_test_ink(page, 102), put_test_ink(page, 101), put_test_ink(page, 103)]);
        let status = editor.flush(1);
        assert_eq!((status.waiting_ops, status.unverified_ink, status.retained_refusals), (0, 2, 1));
        assert!(status.repair_required && status.read_error.unwrap().contains("102"));
        let handoff = editor.take_refused().unwrap();
        assert!(matches!(handoff.refused.as_slice(), [Refused { op: Op::PutItem { item, .. }, .. }] if item.as_ref() == &test_ink(103)));
        let report = closed(editor);
        assert!(!report.clean() && report.refused.is_empty() && report.waiting.is_empty());
        assert!(matches!(report.uncertain.as_slice(), [Op::PutItem { item, .. }] if item.as_ref() == &test_ink(102)));
        drop(db);
        let reopened = Editor::open(&path, 2).unwrap();
        assert_eq!(reopened.ink().iter().map(|i| i.id).collect::<Vec<_>>(), [101]);
        assert!(closed(reopened).clean());
    }

    #[test]
    fn waiting_final_intent_wins_over_earlier_refusal_and_keeps_other_unverified_ink() {
        let dir = Dir::new();
        let path = dir.file();
        let mut editor = Editor::open(&path, 0).unwrap();
        editor.flush(0);
        let page = editor.page_id().unwrap();
        let db = Db::open_existing(&path).unwrap();
        db.exec("CREATE TABLE fixture_failure(v INTEGER NOT NULL); \
            CREATE TRIGGER refused BEFORE INSERT ON item WHEN NEW.id=101 \
            BEGIN INSERT INTO fixture_failure VALUES(NULL); END; \
            CREATE TRIGGER wait BEFORE INSERT ON item WHEN NEW.id=103 BEGIN SELECT RAISE(ABORT,'hold queue'); END;").unwrap();
        // The left split handles 101 (refused) and 102 (saved); the right split stalls.
        // 101's identical second write is waiting, and 103's final operation is a delete.
        submit(&mut editor, vec![put_test_ink(page, 101), put_test_ink(page, 102), put_test_ink(page, 103),
            put_test_ink(page, 101), Op::DeleteItem { id: 103 }]);
        let status = editor.flush(1);
        assert_eq!((status.waiting_ops, status.unverified_ink), (3, 3));
        assert!(editor.take_refused().unwrap().refused.is_empty());
        let report = closed(editor);
        assert!(!report.clean() && report.refused.is_empty());
        assert!(matches!(report.waiting.as_slice(), [Op::PutItem { item, .. }, Op::DeleteItem { id: 103 }] if item.as_ref() == &test_ink(101)));
        assert!(matches!(report.uncertain.as_slice(), [Op::PutItem { item, .. }] if item.as_ref() == &test_ink(102)));
        drop(db);
        let reopened = Editor::open(&path, 2).unwrap();
        assert_eq!(reopened.ink().iter().map(|i| i.id).collect::<Vec<_>>(), [102]);
        assert!(closed(reopened).clean());
    }

    #[test]
    fn handed_off_refusal_owns_asset_after_an_unrelated_clean_close() {
        let dir = Dir::new();
        let path = dir.file();
        let mut editor = Editor::open(&path, 0).unwrap();
        let page = editor.page_id().unwrap();
        submit(&mut editor, vec![asset(81)]);
        assert_eq!(editor.flush(0).waiting_ops, 0);
        submit(&mut editor, vec![image(page, 80, 81, true)]);
        let status = editor.flush(0);
        assert_eq!(status.waiting_ops, 0);
        assert!(status.repair_required);
        assert_eq!(status.retained_refusals, 1);
        assert!(status.last_refusal.unwrap().contains("NOT NULL"));
        let report = editor.take_refused().unwrap();
        assert!(matches!(report.refused.as_slice(), [Refused { op: Op::PutItem { item, .. }, .. }] if item.id == 80));
        assert!(editor.take_refused().unwrap().clean(), "handoff is not duplicated");
        assert!(editor.status().repair_required, "handoff does not authorize further edits on a divergent view");
        assert!(closed(editor).clean());
        assert!(closed(Editor::open(&path, 10).unwrap()).clean());
        let db = Db::open_existing(&path).unwrap();
        assert_eq!(db.int("SELECT count(*) FROM asset WHERE id=81", &[]).unwrap(), Some(0));
        assert_eq!(report.assets.len(), 1);
        assert_eq!((report.assets[0].id, report.assets[0].mime.as_slice(), report.assets[0].bytes.as_slice()), (81, b"image/synthetic".as_slice(), [81; 17].as_slice()));
    }

    #[test]
    fn completed_lift_waits_behind_an_existing_block_and_is_not_appended_to_it() {
        let dir = Dir::new();
        let path = dir.file();
        for will_recover in [true, false] {
            let mut editor = Editor::open(&path, 0).unwrap();
            editor.flush(0);
            let prefix = editor.ink().len();
            let token = editor.reserve_contact(10, 0).unwrap();
            let db = Db::open_existing(&path).unwrap();
            db.exec("CREATE TRIGGER stop_settings BEFORE INSERT ON setting BEGIN SELECT RAISE(ABORT,'waiting for settings'); END").unwrap();
            // Model a previously queued edit becoming blocked while the viewport holds its contact.
            submit(&mut editor, vec![Op::PutSetting { key: "k".into(), value: "retained".into() }]);
            assert_eq!(editor.flush(0).waiting_ops, 1);
            let s = Stroke { color: [255; 3], width_pt: 2.0, highlighter: false, samples: vec![Sample { x: 2.0, y: 3.0, p: 0.5 }] };
            assert_eq!(editor.accept_stroke(token, s.clone(), 1).unwrap().phase, ContactPhase::Held);
            assert_eq!(editor.pending_ink().unwrap().stroke, &s);
            assert_eq!(editor.status().waiting_ops, 1, "the final stroke was never appended behind the blocked prefix");
            assert_eq!(editor.ink().len(), prefix);
            assert_eq!(editor.reserve_contact(11, 1), Err(EditError::ContactUnresolved));
            assert_eq!(editor.discard_contact(token), Err(EditError::AlreadyFinalized));
            assert_eq!(db.int("SELECT count(*) FROM draft", &[]).unwrap(), Some(0));
            if will_recover {
                db.exec("DROP TRIGGER stop_settings").unwrap();
                assert_eq!(editor.next_flush, Some(RETRY_MS));
                let settled = editor.tick(RETRY_MS);
                assert_eq!(settled.contact.unwrap().phase, ContactPhase::Durable, "{settled:?}");
                assert_eq!(editor.ink().len(), prefix + 1);
                assert!(closed(editor).clean());
            } else {
                let report = closed(editor);
                assert!(matches!(report.waiting.as_slice(), [Op::PutSetting { key, .. }] if key == "k"));
                assert!(matches!(report.held, Some(Op::PutItem { item, .. }) if item.id == token.id() && item.stroke() == Some(&s)));
                assert_eq!(report.contact.unwrap().phase, ContactPhase::Held);
                db.exec("DROP TRIGGER stop_settings").unwrap();
                assert_eq!(db.int("SELECT count(*) FROM item", &[]).unwrap(), Some(prefix as i64));
            }
        }
    }

    #[test]
    fn mixed_waiting_and_refused_close_retains_both_saved_and_queued_assets() {
        let dir = Dir::new();
        let path = dir.file();
        let mut editor = Editor::open(&path, 0).unwrap();
        let page = editor.page_id().unwrap();
        submit(&mut editor, vec![asset(91)]);
        editor.flush(0);
        Db::open_existing(&path).unwrap().exec("CREATE TRIGGER stop_settings BEFORE INSERT ON setting BEGIN INSERT INTO absent VALUES(1); END").unwrap();
        submit(&mut editor, vec![image(page, 90, 91, true), Op::PutSetting { key: "k".into(), value: "first".into() }, asset(93), image(page, 92, 93, false)]);
        let status = editor.flush(10);
        assert_eq!(status.waiting_ops, 3);
        assert!(status.repair_required && status.blocked.is_some());
        assert_eq!(editor.next_flush, Some(10 + RETRY_MS));
        assert_eq!(editor.tick(10 + RETRY_MS - 1).waiting_ops, 3);
        assert_eq!(editor.next_flush, Some(10 + RETRY_MS));
        assert_eq!(editor.tick(10 + RETRY_MS).waiting_ops, 3);
        assert_eq!(editor.next_flush, Some(10 + 2 * RETRY_MS));
        let report = closed(editor);
        assert!(matches!(report.refused.as_slice(), [Refused { op: Op::PutItem { item, .. }, .. }] if item.id == 90));
        assert!(matches!(report.waiting.as_slice(), [Op::PutSetting { value, .. }, Op::PutAsset { id: 93, .. }, Op::PutItem { item, .. }] if value == "first" && item.id == 92));
        assert!(report.assets.iter().any(|a| a.id == 91 && a.bytes.as_slice() == [91; 17]));
        assert!(report.assets.iter().any(|a| a.id == 93 && a.bytes.as_slice() == [93; 17]));
        assert!(closed(Editor::open(&path, 100).unwrap()).clean());
        assert_eq!(Db::open_existing(&path).unwrap().int("SELECT count(*) FROM asset", &[]).unwrap(), Some(0));
        assert_eq!(report.waiting.len(), 3, "a reopened Store never consumes the detached envelope");
    }
}
