//! The shell queues only a fully proved command, never coordinates or a
//! transport snapshot. A save retires the frame, not the library revision.
use super::*;
use crate::demo_lifecycle::{Close, Hold, PaintHit, Scope};
use crate::demo_ui::{browser::Browser, Act, Geometry};
use nightink::demo_bridge::LibraryScope;

pub(crate) enum Change {
    None,
    Receipt,
    Controls,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Phase {
    Working,
    Done,
    Failed { safe: bool },
}

impl Phase {
    pub(crate) fn cleanup_warning(self, detail: &str) -> bool {
        matches!(self, Self::Failed { .. }) && detail == INCOMPLETE_FILE
    }
}

#[derive(Clone)]
pub(crate) struct Receipt {
    pub action: Act,
    pub format: Format,
    pub phase: Phase,
    pub detail: String,
    pub folder: String,
    pub seen: bool,
}

/// Only for granting Show, never for starting the writer. A pending save
/// can withdraw the input front but retain the same displayed controls.
/// Geometry loss instead hides the scene, even before the next refit.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct PickerLayout(Geometry);

impl PickerLayout {
    pub(crate) fn checked(
        cached: Option<Geometry>, scene: Option<&crate::demo_ui::Chrome>,
        controls_only: bool, recovery_front: bool, rebuild: bool, paint_failed: bool,
    ) -> Option<Self> {
        if rebuild || paint_failed || !scene?.retain_bitmap(controls_only || recovery_front, cached) {
            return None;
        }
        cached.map(Self)
    }
}

pub(super) struct Pending {
    action: Act,
    picture: Option<PictureCapture>,
    scope: Option<Scope>,
    activation: Option<LibraryScope>,
    revision: u64,
    mode: ExportMode,
    cut: u64,
    since: Instant,
    checking_folder: bool,
    pub(super) destination: Option<Arc<Destination>>,
}

const CHANGED: &str = "The page or item changed. Choose it again.";
const LOST: &str = "Some strokes were lost. Check the page first.";
const SAVE_FAILED: &str = "Page not saved. Keep this window open.";
const STILL_SAVING: &str = "The page is still being saved. Try again in a moment.";

impl Receipt {
    pub(crate) fn failed(action: Act, why: &str) -> Self {
        let detail = Self::reason(why);
        let safe = detail != INCOMPLETE_FILE && !matches!(why, LOST | SAVE_FAILED | STILL_SAVING);
        Self { format: action.export_format(), action, phase: Phase::Failed { safe }, detail: detail.into(), folder: String::new(), seen: false }
    }
    pub(super) fn reason(why: &str) -> &str {
        match why {
            s if s.starts_with("Save As") => "Save As could not open. Try again.",
            s if s.starts_with("PDF write failed; incomplete file may remain") => {
                INCOMPLETE_FILE
            }
            s if s.starts_with("Cannot create PDF") || s.starts_with("PDF write failed") => {
                "Could not save the file. Try another folder."
            }
            s if s.starts_with("Could not start") || s.starts_with("PDF export stopped") => {
                "The export stopped. Try again."
            }
            "Page changed; retry" | "Select the item again" => CHANGED,
            "Wait for the page to save, then retry" => STILL_SAVING,
            s if s.starts_with("PDF limit:") => "Too much for one PDF. Try fewer pages.",
            // Only known, path-free application messages reach any UI.
            CHANGED
            | LOST
            | SAVE_FAILED
            | STILL_SAVING
            | "Page changed. Export again."
            | "Clear the ink selection and try again."
            | "Finish editing the pen and try again."
            | "The file is open in another program."
            | "File already exists. Choose a different name."
            | destination::LOCAL_FOLDER
            | "Choose a folder outside the notes library."
            | "Choose a PDF file ending in .pdf."
            | "Choose a PNG file ending in .png."
            | page_png::TOO_LONG | page_png::TOO_WIDE | page_png::WAIT | page_png::EMPTY | page_png::FAILED
            | "This section has no pages"
            | "This notebook has no pages"
            | "Page too large to export as PDF"
            | "Page contains invalid or unsupported content"
            | "Page too large or contains unsupported items"
            | "Could not prepare PDF page"
            | "Could not save the file. Try another folder."
            | INCOMPLETE_FILE
            | "Too much for one PDF. Try fewer pages."
            | "Could not read the library for PDF" => why,
            s if s
                .strip_prefix("Page ")
                .and_then(|v| v.strip_suffix(" could not be read or drawn"))
                .is_some_and(|n| n.parse::<u32>().is_ok()) =>
            {
                s
            }
            _ => "The export stopped. Try again.",
        }
    }
}

impl PdfExport {
    #[cfg(test)]
    pub(crate) fn expire_wait(&mut self) {
        self.pending.as_mut().unwrap().since -= Duration::from_secs(31);
    }

    pub(crate) fn idle_for_study(&self) -> bool {
        // An already running writer owns an immutable snapshot. No new
        // chooser or snapshot may be admitted between Study entry and Done.
        !self.picking() && self.pending.is_none()
    }

    pub(crate) fn picking(&self) -> bool {
        self.dialog.is_some()
    }
    pub(crate) fn cancel_dialog(&self) {
        if let Some(dialog) = &self.dialog {
            dialog.cancel();
        }
    }

    /// Both mouse/pen and touch have already passed the same tag, command,
    /// activation, loss and clock checks. No request goes to the owner here.
    pub(crate) fn request(
        &mut self,
        life: &mut Life<impl DesktopPort>,
        browser: &mut Browser,
        hit: PaintHit,
        action: Act,
        pick: impl FnOnce(String) -> Result<Dialog, String>,
    ) {
        if browser.studying() || !hit.export || !action.pdf_intent() {
            return;
        }
        if self.active.is_some() && action == Act::OpenExport && !browser.can_open_export(false) {
            return;
        }
        if self.picking() {
            return;
        }
        if self.pending.is_some() || self.active.is_some() && action != Act::OpenExport {
            if let Some(r) = &mut browser.receipt {
                r.detail = "Still working…".into();
            }
            return;
        }
        if life.shown() != Some(hit.tag.generation) {
            self.refuse(browser, action, CHANGED);
            return;
        }
        // Open Save As only on the dispatch which proved this tap. Waiting for
        // a committed frame or a guide plan must never interrupt later writing.
        let mut picture = None;
        if matches!(action, Act::ExportRow(_) | Act::ExportTool(_) | Act::ExportCurrent(_) | Act::ExportPdf(_) | Act::SavePicture { .. }) {
            self.format = action.export_format();
            if life.lost_strokes() != 0 {
                self.refuse(browser, action, LOST);
                return;
            }
            if life.selection.is_some() {
                self.refuse(browser, action, "Clear the ink selection and try again.");
                return;
            }
            if life.transport().library_version().is_none_or(|v| {
                browser.activation() != Some(v.scope)
                    || browser.revision != v.revision
                    || browser.position != v.position
            }) {
                self.refuse(browser, action, CHANGED);
                return;
            }
            if let Act::SavePicture { revision, .. } = action {
                if revision != browser.revision || !browser.picture_available {
                    self.refuse(browser, action, CHANGED);
                    return;
                }
                let unsaved = life.accepted().next().is_some();
                if life.save_failed() || life.transport().failed() {
                    self.refuse(browser, action, SAVE_FAILED);
                    return;
                }
                if !life.idle_for_edit() || life.has_local_overlay()
                    || unsaved || life.transport().has_unverified_ink()
                {
                    self.refuse(browser, action, STILL_SAVING);
                    return;
                }
                // No A4 cut count, Overview geometry or displayed bitmap is
                // authoritative here. Validate the full presented document.
                let capture = match life.transport().pdf_document(hit.tag.generation) {
                    Ok((_, document)) => document.picture_capture(),
                    Err(why) => {
                        self.refuse(browser, action, match why {
                            "Preparing page; try Export PDF again" => page_png::WAIT,
                            // This is a shared snapshot failure, not a PNG size
                            // limit. Preserve the existing allowlisted PDF reason;
                            // never suggest an export we already know was refused.
                            _ => why,
                        });
                        return;
                    }
                };
                if let Err(why) = page_png::preflight(capture.area) {
                    self.refuse(browser, action, why);
                    return;
                }
                picture = Some(capture);
            }
            let label = browser.pdf_label(&action);
            let name = label
                .as_deref()
                .or_else(|| life.transport().presented_page_name(hit.tag.generation))
                .unwrap_or("Notes");
            // The previous receipt belongs to a different attempt. Cancellation
            // returns to the plain chooser, never to a stale success message.
            browser.receipt = None;
            self.unseen_failure = false;
            self.status.clear();
            self.updated = None;
            match pick(destination::suggest(name, self.format)) {
                Ok(dialog) => self.dialog = Some(dialog),
                Err(why) => {
                    self.refuse(browser, action, &why);
                    return;
                }
            }
        }
        self.pending = Some(Pending {
            action,
            picture,
            scope: life.scope(),
            activation: browser.activation(),
            revision: browser.revision,
            mode: self.mode,
            cut: life.edit_cut(),
            since: Instant::now(),
            checking_folder: false,
            destination: None,
        });
    }

    fn refuse(&mut self, browser: &mut Browser, action: Act, why: &str) -> Change {
        if self.active.is_some() {
            return Change::Receipt;
        }
        // A stale generation can be refused before request sets the format.
        self.format = action.export_format();
        self.unseen_failure = true;
        self.status = Receipt::reason(why).into();
        self.updated = Some(Instant::now());
        browser.receipt = Some(Receipt::failed(action, why));
        Change::Receipt
    }

    /// Run once after pump_after, before starting another list request. Late
    /// results change only the panel, never the canvas or its paint receipt.
    pub(crate) fn advance(
        &mut self,
        life: &mut Life<impl DesktopPort>,
        browser: &mut Browser,
        geometry: Option<Geometry>,
        save: impl FnOnce(&Destination, &[u8]) -> Result<String, String> + Send + 'static,
    ) -> Change {
        if life.bound().is_some() && !life.bound_to_control() || life.has_local_overlay() {
            self.last_writing = Some(Instant::now());
        }
        let Some(mut p) = self.pending.take() else {
            if self.active.is_some()
                && (life.bound().is_some()
                    || self.last_writing.is_some_and(|t| t.elapsed() < Duration::from_secs(2)))
            {
                return Change::None;
            }
            let active = self.active.is_some();
            self.status();
            if !active {
                return Change::None;
            }
            let Some(r) = &mut browser.receipt else { return Change::None };
            if self.active.is_none() {
                let prefix = if r.format == Format::Png { "PNG: " } else { "PDF: " };
                if let Some(file) = self.status.strip_prefix(prefix) {
                    r.phase = Phase::Done;
                    r.detail = file.into();
                } else {
                    let format = r.format;
                    *r = Receipt::failed(r.action.clone(), &self.status);
                    r.format = format;
                }
                return Change::Receipt;
            }
            if let Some(pages) = self.status.strip_prefix("Exporting ").and_then(|s| s.strip_suffix('…')) {
                if pages.ends_with(" pages") && pages != r.detail {
                    r.detail = pages.into();
                    return Change::Receipt;
                }
            }
            return Change::None;
        };
        // Entry normally requires no outstanding intent. If a stale one
        // survives a mode change, cancel setup and never start its writer.
        if browser.studying() { self.cancel_dialog(); }
        if let Some(dialog) = &self.dialog {
            if life.close() != Close::Open {
                self.unseen_failure |= dialog.confirmed();
                self.dialog = None;
                return Change::None;
            }
            // The STA can publish acceptance between the owner's event poll
            // and this call. Time in Show is never time spent checking a folder.
            if p.checking_folder && p.since.elapsed() >= Duration::from_secs(30) {
                self.dialog = None;
                return self.refuse(browser, p.action, "Could not save the file. Try another folder.");
            }
            let Some(answer) = dialog.poll() else {
                self.pending = Some(p);
                return Change::None;
            };
            let confirmed = dialog.confirmed();
            self.dialog = None;
            match answer {
                Ok(None) if confirmed => return self.refuse(browser, p.action, "The export stopped. Try again."),
                Ok(None) => return Change::None, // plain original menu; no write, no new message
                Err(why) => return self.refuse(browser, p.action, &why),
                Ok(Some(destination)) => {
                    if destination.format != p.action.export_format() {
                        return self.refuse(browser, p.action, "Save As stopped");
                    }
                    p.destination = Some(Arc::new(destination));
                    if !confirmed {
                        p.since = Instant::now();
                    }
                }
            }
        }
        if life.close() != Close::Open && p.destination.is_some() {
            self.unseen_failure = true;
            return Change::None;
        }
        let why = if life.lost_strokes() != 0 {
            Some(LOST)
        } else if life.edit_cut() != p.cut {
            Some("Page changed. Export again.")
        } else if life.selection.is_some() {
            Some("Clear the ink selection and try again.")
        } else if life.save_failed()
            || life.transport().failed()
            || life.pending().is_some_and(|p| matches!(p.hold, Hold::Rejected | Hold::Uncertain))
        {
            Some(SAVE_FAILED)
        } else if browser.studying() || life.close() != Close::Open
            || life.scope() != p.scope
            || p.scope.is_none()
            || life.transport().scope() != p.scope
            || browser.activation() != p.activation
            || browser.revision != p.revision
            || browser.action_pending
            || browser.section_pending.is_some()
            || self.mode != p.mode
            || life.transport().library_version().is_none_or(|v| {
                Some(v.scope) != p.activation || v.revision != p.revision || v.position != browser.position
            })
        {
            Some(CHANGED)
        } else if p.since.elapsed() >= Duration::from_secs(30) {
            Some(STILL_SAVING)
        } else {
            None
        };
        if let Some(why) = why {
            return self.refuse(browser, p.action, why);
        }
        let wait = |this: &mut Self, browser: &mut Browser, p: Pending| {
            let show = browser.receipt.is_none();
            if show {
                this.status = "Waiting for the page…".into();
                browser.receipt = Some(Receipt {
                    action: p.action.clone(),
                    format: p.action.export_format(),
                    phase: Phase::Working,
                    detail: "Waiting for the page…".into(),
                    folder: String::new(),
                    seen: false,
                });
            }
            this.pending = Some(p);
            if show {
                Change::Receipt
            } else {
                Change::None
            }
        };
        if !life.idle_for_library() || !browser.can_change(life) || browser.reading_lists() || geometry.is_none() {
            return wait(self, browser, p);
        }
        let g = geometry.unwrap();
        let version = life.transport().library_version().unwrap();
        match p.action {
            Act::OpenExport => {
                if !browser.open_pdf(g, &version.palette) {
                    return self.refuse(browser, p.action, "Finish editing the pen and try again.");
                }
                if self.active.is_none() && browser.receipt.as_ref().is_some_and(|r| r.phase == Phase::Working) {
                    browser.receipt = None;
                }
                return Change::Controls;
            }
            Act::SetPdfMode(mode) => {
                if browser.receipt.as_ref().is_some_and(|r| r.phase == Phase::Working) {
                    browser.receipt = None;
                }
                self.mode = mode;
                return Change::Controls;
            }
            _ => {}
        }
        let Some(root) = browser.pdf_target(&p.action, g, version, p.mode) else {
            return self.refuse(browser, p.action, CHANGED);
        };
        let generation = life.shown().expect("idle and current");
        let Some(destination) = p.destination.clone() else {
            return self.refuse(browser, p.action, "Save As stopped");
        };
        let folder = destination.folder();
        if (p.picture.is_some() != (destination.format == Format::Png)) || (p.picture.is_some() && root.is_some()) {
            return self.refuse(browser, p.action, CHANGED);
        }
        self.start_checked(life, generation, root, p.picture.as_ref(), move |_, bytes| save(&destination, bytes));
        if self.active.is_some() {
            let detail = browser.pdf_label(&p.action).or_else(|| {
                p.picture.as_ref()?;
                life.transport().presented_page_name(generation).map(str::to_owned)
            }).unwrap_or_else(|| "Current page".into());
            browser.receipt =
                Some(Receipt { format: p.action.export_format(), action: p.action, phase: Phase::Working, detail, folder, seen: false });
        } else if matches!(
            self.status.as_str(),
            "Preparing page; try Export PDF again" | "Wait for the page to save, then retry"
        ) {
            return wait(self, browser, p);
        } else {
            self.unseen_failure = true;
            self.status = Receipt::reason(&self.status).to_owned();
            browser.receipt = Some(Receipt::failed(p.action, &self.status));
        }
        Change::Receipt
    }

    pub(crate) fn title(&self) -> &str {
        &self.status
    }
}

impl PdfExport {
    pub(crate) fn restored(&mut self, browser: &mut Browser) -> bool {
        if self.dialog.as_ref().is_some_and(Dialog::confirmed) {
            if let Some(p) = &mut self.pending {
                p.since = Instant::now();
                p.checking_folder = true;
                browser.receipt = Some(Receipt {
                    action: p.action.clone(),
                    format: p.action.export_format(),
                    phase: Phase::Working,
                    detail: "Checking the folder…".into(),
                    folder: String::new(),
                    seen: false,
                });
                return true;
            }
        }
        false
    }
    pub(crate) fn modal_event(&self) -> Option<modal::Event> {
        self.dialog.as_ref()?.modal.as_ref()?.event()
    }
    pub(crate) fn resume_dialog(&self) -> bool {
        self.dialog.as_ref().and_then(|d| d.modal.as_ref()).is_some_and(|m| m.resume())
    }
    pub(crate) fn ready_to_show(
        &self,
        life: &mut Life<impl DesktopPort>,
        browser: &Browser,
        layout: Option<PickerLayout>,
        focused: bool,
    ) -> bool {
        let (Some(p), Some(PickerLayout(g))) = (&self.pending, layout) else { return false };
        if browser.studying() || !focused
            || life.close() != Close::Open
            || life.bound().is_some()
            || life.edit_cut() != p.cut
            || life.scope() != p.scope
            || life.lost_strokes() != 0
            || life.selection.is_some()
            || browser.action_pending
            || browser.activation() != p.activation
            || browser.revision != p.revision
            || self.mode != p.mode
        {
            return false;
        }
        if let Some(expected) = &p.picture {
            let Some(generation) = life.shown() else { return false };
            let unsaved = life.accepted().next().is_some();
            if !life.idle_for_edit() || life.save_failed() || unsaved
                || life.has_local_overlay() || life.transport().has_unverified_ink()
                || !life.transport().pdf_document(generation).is_ok_and(|(_, doc)| expected.matches(&doc))
            {
                return false;
            }
        }
        let Some(v) = life.transport().library_version() else { return false };
        if Some(v.scope) != p.activation || v.revision != p.revision || v.position != browser.position
            || !browser.displayed_pdf(&p.action, g, v, p.mode)
        {
            return false;
        }
        // Identity alone does not prove that the action is still offered.
        // Rebuild the current commands (including compact More, pager and
        // chooser free height) only at grant. After selection a Working
        // receipt deliberately disables them; advance checks the target.
        if browser.geometry(g.metrics, g.client().w, g.client().h, false) != Some(g) {
            return false;
        }
        let palette = v.palette.clone();
        let scene = browser.scene_with_shape(
            g, p.mode, Some(&palette), life.transport().paper(), life.eraser, life.lasso, life.shape, None, 0, None,
        );
        browser.has_pdf_slot(&scene, &p.action)
    }
    pub(crate) fn reject_setup(&mut self, browser: &mut Browser, interrupted: bool) {
        self.dialog = None;
        if let Some(p) = self.pending.take() {
            self.refuse(
                browser,
                p.action,
                if interrupted { "Page changed. Export again." } else { "Save As stopped" },
            );
        }
    }
    pub(crate) fn observed(&mut self, browser: &Browser) {
        // Seen is not proof of an untruncated warning for this particular
        // attempt. Keep the private-file notice through verified close.
        if browser.receipt.as_ref().is_some_and(|r| {
            r.seen && matches!(r.phase, Phase::Failed { .. }) && !r.phase.cleanup_warning(&r.detail)
        }) {
            self.unseen_failure = false;
        }
    }
}
