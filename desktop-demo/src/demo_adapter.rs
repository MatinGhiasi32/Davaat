//! Window-to-transport interface; `BridgePort` is the production implementation.
use crate::demo_bitmap::{MAX_FRAME_SAMPLES, MAX_VISIBLE_STROKES};
use crate::demo_lifecycle::{Port, Scope};
use crate::demo_view::{PageGuides, Viewport};
use crate::ink::Stroke;
use nightink::demo_bridge::{LibraryKey, LibraryUpdate, LibraryVersion, RecoveryProof, TryError};
use nightink::library::{LibraryAction, LibraryQuery};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Visible {
    pub scope: Scope,
    pub generation: u64,
    pub viewport: Viewport,
    pub width: u32,
    pub height: u32,
}
impl Visible {
    pub const STROKE_LIMIT: usize = MAX_VISIBLE_STROKES;
    pub const SAMPLE_LIMIT: usize = MAX_FRAME_SAMPLES;

    /// Check the bridge's actual view tag before letting a renderer touch its work buffer.
    pub fn exact<R>(self, actual: Self, strokes: &[&Stroke], consume: impl FnOnce(&[&Stroke]) -> R) -> Option<R> {
        (self == actual).then(|| consume(strokes))
    }
}

#[derive(Debug)]
pub enum Snapshot<R> { Pending, Rejected, Ready(R) }

pub trait DesktopPort: Port {
    /// A ready, single-writer, app-owned library/page session. The launcher must check the actual
    /// local volume and pre-open off the event thread; no synchronous open/flush/close here.
    fn scope(&self) -> Option<Scope>;

    fn stage_recovery_presentation(&mut self, _tag: crate::demo_lifecycle::PaintTag, _proof: RecoveryProof) -> bool { false }
    fn try_recovery_action(&mut self, _tag: crate::demo_lifecycle::PaintTag, _proof: RecoveryProof, _action: LibraryAction) -> Result<(), TryError> {
        Err(TryError::NotReady)
    }

    /// Read only the bounded page image on which this gesture started.
    fn lasso(&self, _generation: u64, _path: &[(f32, f32)]) -> Result<Option<crate::demo_view::Selection>, TryError> {
        Err(TryError::NotReady)
    }
    fn paste_view(&self, _generation: u64) -> Option<nightink::model::Rect> { None }
    fn try_page_edit(&mut self, _generation: u64, _edit: nightink::page_edit::PageEdit) -> Result<(), TryError> {
        Err(TryError::NotReady)
    }
    /// Only the matching durable Paste may carry a preflighted viewport alongside its IDs.
    fn take_page_edit_reply(&mut self) -> Option<Result<nightink::demo_bridge::PageEditResult, nightink::demo_bridge::Reject>> { None }

    fn last_writing(&self, _generation: u64) -> Result<Option<(f32, f32)>, TryError> { Err(TryError::NotReady) }
    fn remember_on_close(&mut self, _scope: Scope, _view: Viewport) {}
    fn library_version(&self) -> Option<&LibraryVersion> { None }
    /// Return the exact issued key so independent display lists can retire old replies.
    fn try_find(&mut self, _revision: u64, _query: nightink::library::FindQuery, _window: nightink::library::NameWindow) -> Result<LibraryKey, TryError> { Err(TryError::NotReady) }
    fn try_library_query(&mut self, _revision: u64, _query: LibraryQuery) -> Result<LibraryKey, TryError> { Err(TryError::NotReady) }
    fn try_library_action(&mut self, _revision: u64, _generation: u64, _action: LibraryAction) -> Result<(), TryError> {
        Err(TryError::NotReady)
    }
    fn take_library_reply(&mut self) -> Option<LibraryUpdate> { None }

    /// Try to obtain exactly this tagged, bounded, z-ordered visible snapshot, with index padding.
    /// No waiting, disk access, lock contention, unrelated generation use or window calls. The
    /// bridge can enqueue at most one coalesced latest request and return Pending. Only Ready may
    /// call consume (exactly once); if it did, return its result as Ready, no post-consume errors.
    /// Ready includes only committed, proved ink; volatile overlays are rendered separately.
    /// Unsupported visible content is Rejected, not silently omitted. Caller retains prior bitmap.
    fn try_snapshot<R>(&mut self, wanted: Visible, consume: impl FnOnce(Visible, &[&Stroke]) -> R) -> Snapshot<R>;
    /// Title only, for Save As when the open page is outside the list window.
    fn presented_page_name(&self, _generation: u64) -> Option<&str> { None }
    /// A proved page activation is available even while fresh sheet cuts are pending.
    fn overview_scope(&self, _generation: u64) -> Option<Scope> { None }
    fn overview(&self, _generation: u64) -> Option<Result<crate::demo_view::SheetMap, &'static str>> { None }
    /// Only a settled and presented page may supply its immutable full-page guide plan.
    fn pdf_page(&self, _generation: u64) -> Result<(String, std::sync::Arc<nightink::export_layout::ExportPlan>), &'static str> {
        Err("No page ready to export")
    }
    /// Same settled frame as pdf_page, but no A4 sheets cross this boundary.
    fn pdf_document(&self, _generation: u64) -> Result<(String, nightink::export_layout::ExportDocument), &'static str> {
        Err("No page ready to export")
    }
    fn pdf_collection(&mut self, _generation: u64, _root: nightink::demo_bridge::PdfTarget) -> Result<nightink::demo_bridge::PdfCollection, &'static str> {
        Err("No library ready to export")
    }
    /// The frame supplying committed ink, including the base beneath an unverified lift.
    fn paper(&self) -> nightink::model::Look;
    fn images(&self, _navigating: bool) -> &[nightink::image_asset::PlacedImage] { &[] }
    /// Optional display metadata for the exact authoritative frame. This lookup must not request
    /// a frame, consume a paint receipt, or change contact admission.
    fn page_guides(&self, _wanted: Visible) -> Option<&PageGuides> { None }

    /// One speculative owner snapshot for navigation, retaining the current painted ink proof.
    fn try_navigation<R>(&mut self, _visible: Visible, _consume: impl FnOnce(&[&Stroke], Option<&PageGuides>) -> R) -> Snapshot<R> { Snapshot::Rejected }
    fn adopt_navigation(&mut self, _visible: Visible) -> bool { false }
    fn cancel_navigation(&mut self) {}

    /// Display only: an older proved base of the exact same geometry/scope plus a separate whole
    /// unverified overlay. A raster from this route must never produce a paint receipt.
    fn try_unverified<R>(&self, _wanted: Visible, _lift: Option<&Stroke>,
        _consume: impl FnOnce(&[&Stroke], &Stroke) -> R) -> Option<R> { None }
    fn has_unverified_ink(&self) -> bool { false }
    fn save_warning(&self) -> Option<&'static str> { None }

}
