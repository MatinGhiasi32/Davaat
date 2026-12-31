//! One export at a time. Neither the editor nor the window waits on export I/O.
use crate::demo_bitmap::page_png;
use crate::demo_adapter::DesktopPort;
use crate::demo_lifecycle::Life;
use nightink::demo_bridge::{PdfCollection, PdfTarget};
use nightink::export_layout::{ExportError, ExportMode, ExportPlan, PictureCapture};
use nightink::export_pdf::encode_pdf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[path = "pdf_intent.rs"]
mod intent;
#[path="pdf_modal.rs"]
pub(crate) mod modal;
#[path = "pdf_destination.rs"]
mod destination;
pub(crate) use destination::{Destination, Dialog, Format};
#[cfg(windows)]
pub(crate) use destination::DirectoryId;
pub(crate) use intent::{Change, Phase, PickerLayout, Receipt};

enum Source {
    A4Page((String, Arc<ExportPlan>)),
    LongPage((String, nightink::export_layout::ExportDocument)),
    Collection(PdfCollection),
}

enum Update {
    Pages(usize),
    Done(Result<String,String>),
}

const INCOMPLETE_FILE: &str = "Saving failed. An incomplete file may remain.";

#[derive(Default)]
pub struct PdfExport {
    pub(crate) mode: ExportMode,
    pending: Option<intent::Pending>,
    dialog: Option<Dialog>,
    last_writing: Option<Instant>,
    unseen_failure: bool,
    // Title expiry and a new Save As must not acknowledge an earlier warning.
    unseen_cleanup: Option<Format>,
    prior_unseen_cleanup: bool,
    format: Format,
    active: Option<(Receiver<Update>, thread::JoinHandle<()>)>,
    status: String,
    updated: Option<Instant>,
}

impl PdfExport {
    #[cfg(test)]
    pub(crate) fn start_with(
        &mut self, life: &mut Life<impl DesktopPort>, generation: u64, root: Option<PdfTarget>,
        save: impl FnOnce(&str, &[u8]) -> Result<String, String> + Send + 'static,
    ) {
        self.start_checked(life, generation, root, None, save);
    }

    fn start_checked(
        &mut self,
        life: &mut Life<impl DesktopPort>,
        generation: u64,
        root: Option<PdfTarget>,
        picture: Option<&PictureCapture>,
        save: impl FnOnce(&str, &[u8]) -> Result<String, String> + Send + 'static,
    ) {
        if self.active.is_some() {
            self.status = "Exporting PDF…".into();
            return;
        }
        self.updated = Some(Instant::now());
        if !life.idle_for_edit() || life.save_failed() || life.accepted().next().is_some() {
            self.status = "Wait for the page to save, then retry".into();
            return;
        }
        let mode = self.mode;
        // Only explicit SavePicture carries a capture. It always needs the
        // complete current document, independent of the selected PDF mode.
        let source = match (root, mode) {
            (None, _) if picture.is_some() => life.transport().pdf_document(generation).map(Source::LongPage),
            (Some(id), _) => life.transport().pdf_collection(generation, id).map(Source::Collection),
            (None, ExportMode::A4) => life.transport().pdf_page(generation).map(Source::A4Page),
            (None, ExportMode::Continuous) => life.transport().pdf_document(generation).map(Source::LongPage),
        };
        let source = match source {
            Ok(source) => source,
            Err(why) => {
                self.status = why.into();
                return;
            }
        };
        if let Some(expected) = picture {
            if !matches!(&source, Source::LongPage((_, doc)) if expected.matches(doc)) {
                self.status = "Page changed; retry".into();
                return;
            }
        }
        let png = picture.is_some();
        let (send, receive) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("nightink-pdf".into())
            .spawn(move || {
                let export = || {
                    let mut omitted = false;
                    let (name, bytes) = match source {
                        Source::LongPage((name, document)) if png => {
                            let plan = nightink::export_layout::plan(&document, ExportMode::Continuous)
                                .map_err(|_| page_png::FAILED)?;
                            (name, page_png::encode(&plan)?)
                        }
                        Source::A4Page((name, plan)) => {
                            omitted = plan.title_left_out();
                            (name, encode_pdf(&plan).map_err(ExportError::pdf_message)?)
                        }
                        Source::LongPage((name, document)) => {
                            let plan = nightink::export_layout::plan(&document, ExportMode::Continuous)
                                .map_err(ExportError::pdf_message)?;
                            (name, encode_pdf(&plan).map_err(ExportError::pdf_message)?)
                        }
                        Source::Collection(collection) => {
                            let (name, plan) = collection.plan_for(mode)?;
                            omitted = plan.title_left_out();
                            if plan.pages().len() > 1 {
                                let _ = send.send(Update::Pages(plan.pages().len()));
                            }
                            (name, plan.encode_pdf()?)
                        }
                    };
                    let kind = if png { "PNG" } else { "PDF" };
                    saved_message(save(&name, &bytes), kind, omitted)
                };
                let _ = send.send(Update::Done(export()));
            });
        if let Ok(worker) = worker {
            self.status = if png { "Making the picture…" } else if root.is_some() { "Exporting pages to PDF…" } else { "Exporting PDF…" }.into();
            self.active = Some((receive, worker));
        } else {
            self.status = "Could not start PDF export".into();
        }
    }

    fn record_cleanup_warning(&mut self, reason: &str) {
        if reason == INCOMPLETE_FILE {
            // One update per failed export, never per repaint. The scene
            // cannot prove per-attempt disclosure, so retain both warnings.
            self.prior_unseen_cleanup |= self.unseen_cleanup.replace(self.format).is_some();
        }
    }

    /// Only the launcher waits, after a verified editor close. Export failure is not
    /// an ink failure; the worker owns its read snapshot and needs no UI or owner reply.
    pub(crate) fn finish_after_save(mut self) -> Option<&'static str> {
        let incomplete = if let Some((updates, worker)) = self.active.take() {
            let failed = worker.join().is_err();
            // Drain even on panic: a terminal warning may already be queued.
            let mut saved = false;
            for update in updates.try_iter() {
                match update {
                    Update::Done(Ok(_)) => saved = true,
                    Update::Done(Err(why)) => self.record_cleanup_warning(Receipt::reason(&why)),
                    Update::Pages(_) => {}
                }
            }
            failed || !saved
        } else {
            self.unseen_failure || self.pending.as_ref().is_some_and(|p|p.destination.is_some())
                || self.dialog.as_ref().is_some_and(Dialog::confirmed)
        };
        if self.prior_unseen_cleanup {
            return Some("Multiple exports failed. Temporary files with private content may remain in the chosen folders.");
        }
        if self.unseen_cleanup.is_some() {
            return Some("An export failed. A temporary file with private content may remain in the chosen folder.");
        }
        incomplete.then_some(match self.format {
            Format::Pdf => "PDF not saved. Export again after reopening the app.",
            Format::Png => "Picture not saved. Export again after reopening the app.",
        })
    }

    pub(crate) fn status(&mut self) -> &str {
        if let Some((result, _)) = &self.active {
            self.status = match result.try_recv() {
                Ok(Update::Done(Ok(message))) => message,
                Ok(Update::Done(Err(why))) => {
                    let reason = Receipt::reason(&why);
                    self.unseen_failure = true;
                    self.record_cleanup_warning(reason);
                    reason.into()
                }
                Ok(Update::Pages(n)) => {
                    self.status = format!("Exporting {n} pages…");
                    return &self.status;
                }
                Err(TryRecvError::Disconnected) => { self.unseen_failure=true; "The export stopped. Try again.".into() },
                Err(TryRecvError::Empty) => return &self.status,
            };
            self.active = None;
            self.updated = Some(Instant::now());
        } else if self
            .updated
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(12))
        {
            self.status.clear();
            self.updated = None;
        }
        &self.status
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = "PDF write failed; incomplete file may remain: SYNTHETIC-PRIVATE-A";
    const WARNING: &str = "An export failed. A temporary file with private content may remain in the chosen folder.";

    fn queue(job: &mut PdfExport, format: Format, result: Result<String, String>) {
        assert!(job.active.is_none());
        let (send, receive) = mpsc::channel();
        if format == Format::Pdf { send.send(Update::Pages(3)).unwrap(); }
        send.send(Update::Done(result)).unwrap();
        // Mirror the ordinary request reset, then install a deterministic result.
        job.format = format;
        job.unseen_failure = false;
        job.status.clear();
        job.active = Some((receive, thread::spawn(|| {})));
    }

    fn poll_warning(job: &mut PdfExport) {
        if job.format == Format::Pdf { assert_eq!(job.status(), "Exporting 3 pages…"); }
        assert_eq!(job.status(), "Saving failed. An incomplete file may remain.");
        job.status.clear(); // Expired or replaced, not proof of presentation.
    }

    impl PdfExport {
        // Reuse the deterministic worker channel and title expiry from the
        // close tests. The receipt test supplies its actual browser, not a
        // synthetic seen flag, to observed after drawing.
        pub(crate) fn polled_cleanup_for_test(format: Format, raw: &str) -> Self {
            let mut job = Self::default();
            queue(&mut job, format, Err(raw.to_owned()));
            poll_warning(&mut job);
            job
        }
    }

    fn failure(format: Format, detail: &str, seen: bool) -> crate::demo_ui::browser::Browser {
        let action = match format {
            Format::Pdf => crate::demo_ui::Act::ExportPdf(None),
            Format::Png => crate::demo_ui::Act::SavePicture { chooser: true, revision: 1 },
        };
        let mut browser = crate::demo_ui::browser::Browser::default();
        let mut receipt = Receipt::failed(action, detail);
        receipt.seen = seen;
        browser.receipt = Some(receipt);
        browser
    }

    #[test]
    fn b33_export_cleanup_warning_survives_close_before_and_after_poll() {
        for (format, other) in [(Format::Pdf, Format::Png), (Format::Png, Format::Pdf)] {
            let queued = |result| {
                let mut job = PdfExport::default();
                queue(&mut job, format, result);
                job
            };
            assert_eq!(queued(Err(RAW.into())).finish_after_save(), Some(WARNING));
            for (shown, detail, seen, expected) in [
                (format, RAW, false, Some(WARNING)),
                (format, "PDF write failed: unrelated", true, Some(WARNING)),
                (other, RAW, true, Some(WARNING)),
                (format, RAW, true, Some(WARNING)), // Seen alone cannot prove disclosure.
            ] {
                let mut job = queued(Err(RAW.into()));
                poll_warning(&mut job);
                job.observed(&failure(shown, detail, seen));
                assert_eq!(job.finish_after_save(), expected);
            }
            let ordinary = match format {
                Format::Pdf => "PDF not saved. Export again after reopening the app.",
                Format::Png => "Picture not saved. Export again after reopening the app.",
            };
            assert_eq!(queued(Err("PDF write failed: unrelated".into())).finish_after_save(), Some(ordinary));
            assert_eq!(queued(Ok("success".into())).finish_after_save(), None);
        }
    }

    #[test]
    fn b33_export_cleanup_second_receipt_cannot_acknowledge_first_folder() {
        const SECOND: &str = "PDF write failed; incomplete file may remain: SYNTHETIC-PRIVATE-B";
        const MULTIPLE: &str = "Multiple exports failed. Temporary files with private content may remain in the chosen folders.";
        for (a, b) in [
            (Format::Pdf, Format::Png), (Format::Png, Format::Pdf),
            (Format::Pdf, Format::Pdf), (Format::Png, Format::Png),
        ] {
            for poll_second in [false, true] {
                let mut job = PdfExport::default();
                queue(&mut job, a, Err(RAW.into()));
                poll_warning(&mut job);
                job.observed(&failure(a, RAW, false)); // Badge only, no receipt.
                queue(&mut job, b, Err(SECOND.into()));
                if poll_second {
                    poll_warning(&mut job);
                    let current = failure(b, SECOND, true);
                    job.observed(&current);
                    job.observed(&current);
                    job.observed(&failure(a, RAW, true)); // A stale receipt must not consume B either.
                    assert_eq!(job.unseen_cleanup, Some(b));
                    assert!(job.prior_unseen_cleanup);
                }
                assert_eq!(job.finish_after_save(), Some(MULTIPLE));
            }
        }
    }

    #[test]
    fn b33_old_private_receipt_cannot_clear_a_new_failure_or_be_counted_twice() {
        for format in [Format::Pdf, Format::Png] {
            let stale = failure(format, RAW, true);
            let mut job = PdfExport::default();
            queue(&mut job, format, Err(RAW.into()));
            poll_warning(&mut job);
            job.observed(&stale);
            job.observed(&stale);
            assert!(!job.prior_unseen_cleanup && job.unseen_cleanup == Some(format));
            queue(&mut job, format, Ok("success".into()));
            assert_eq!(job.finish_after_save(), Some(WARNING));

            let mut ordinary = PdfExport::default();
            let why = "PDF write failed: unrelated";
            queue(&mut ordinary, format, Err(why.into()));
            if format == Format::Pdf { assert_eq!(ordinary.status(), "Exporting 3 pages…"); }
            assert_eq!(ordinary.status(), "Could not save the file. Try another folder.");
            ordinary.observed(&stale);
            assert!(ordinary.unseen_failure);
            ordinary.observed(&failure(format, why, true));
            assert_eq!(ordinary.finish_after_save(), None);
        }
    }

    #[test]
    fn idle_or_panicked_export_does_not_prevent_clean_close() {
        let idle = PdfExport::default();
        assert!(idle.active.is_none());
        assert_eq!(idle.finish_after_save(),None);
        let (_, receive) = mpsc::channel();
        let worker = thread::spawn(|| panic!("synthetic PDF failure"));
        assert!(PdfExport { active: Some((receive, worker)), ..Default::default() }.finish_after_save().is_some());
    }

}

#[test]
fn b28_r2_terminal_failures_are_distinct_from_note_close() {
    for result in ["ok","error","panic","disconnected"] {
        let (send,recv)=mpsc::channel();
        let worker=thread::spawn(move ||{
            send.send(Update::Pages(3)).unwrap();
            match result {
                "ok"=>send.send(Update::Done(Ok("PDF: chosen.pdf".into()))).unwrap(),
                "error"=>send.send(Update::Done(Err("PRIVATE\\NAME".into()))).unwrap(),
                "panic"=>panic!("synthetic failure"),
                _=>{}
            }
        });
        let pdf=PdfExport{active:Some((recv,worker)),..Default::default()};
        let warning=pdf.finish_after_save();
        assert_eq!(warning.is_none(),result=="ok");
        assert!(!warning.unwrap_or("").contains("PRIVATE"));
    }
    let (send,recv)=mpsc::channel();
    let worker=thread::spawn(move ||send.send(Update::Done(Err("PDF write failed: PRIVATE\\NAME".into()))).unwrap());
    let mut pdf=PdfExport{active:Some((recv,worker)),..Default::default()};
    while pdf.active.is_some(){pdf.status();thread::yield_now();}
    assert!(!pdf.title().contains("PRIVATE"));
    assert!(pdf.finish_after_save().is_some());
}


pub(crate) const TITLE_OMITTED: &str = "Title left out: no room above your first cut. ";

fn saved_message(result: Result<String,String>, kind: &str, omitted: bool) -> Result<String,String> {
    result.map(|file| if omitted {
        format!("{kind}: {TITLE_OMITTED}{file}")
    } else { format!("{kind}: {file}") })
}
#[test]
fn text395_collection_warning_only_after_success() {
    assert_eq!(saved_message(Ok("file".into()), "PDF", false).unwrap(), "PDF: file");
    assert!(saved_message(Ok("file".into()), "PDF", true).unwrap().starts_with("PDF: Title left out: no room above your first cut."));
    assert_eq!(saved_message(Err(INCOMPLETE_FILE.into()), "PDF", true), Err(INCOMPLETE_FILE.into()));
}

impl PdfExport {
    pub(crate) fn can_change_heading(&self) -> bool {
        self.pending.is_none() && self.dialog.is_none() && self.active.is_none()
    }
}
