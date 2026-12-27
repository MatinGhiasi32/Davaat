//! One PDF export at a time. Neither the editor nor the window waits on PDF I/O.
use crate::demo_adapter::DesktopPort;
use crate::demo_lifecycle::Life;
use nightink::demo_bridge::{PdfCollection, PdfTarget};
use nightink::export_layout::{ExportError, ExportMode, ExportPlan};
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
pub(crate) use destination::{Destination, Dialog};
#[cfg(windows)]
pub(crate) use destination::DirectoryId;
pub(crate) use intent::{Change, Phase, Receipt};

enum Source {
    Page((String, Arc<ExportPlan>)),
    Collection(PdfCollection),
}

enum Update {
    Pages(usize),
    Done(Result<String,String>),
}

#[derive(Default)]
pub struct PdfExport {
    pub(crate) mode: ExportMode,
    pending: Option<intent::Pending>,
    dialog: Option<Dialog>,
    last_writing: Option<Instant>,
    unseen_failure: bool,
    active: Option<(Receiver<Update>, thread::JoinHandle<()>)>,
    status: String,
    updated: Option<Instant>,
}

impl PdfExport {
    pub(crate) fn start_with(
        &mut self,
        life: &mut Life<impl DesktopPort>,
        generation: u64,
        root: Option<PdfTarget>,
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
        let source = match root {
            Some(id) => life.transport().pdf_collection(generation, id).map(Source::Collection),
            None => life.transport().pdf_page(generation).map(Source::Page),
        };
        let source = match source {
            Ok(source) => source,
            Err(why) => {
                self.status = why.into();
                return;
            }
        };
        let mode = self.mode;
        let (send, receive) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("nightink-pdf".into())
            .spawn(move || {
                let export = || {
                    let (name, bytes) = match source {
                        Source::Page((name, plan)) => {
                            let bytes = if mode == plan.mode() {
                                encode_pdf(&plan)
                            } else {
                                plan.replan(mode).and_then(|p| encode_pdf(&p))
                            };
                            (name, bytes.map_err(ExportError::pdf_message)?)
                        }
                        Source::Collection(collection) => {
                            let (name, plan) = collection.plan_for(mode)?;
                            if plan.pages().len() > 1 {
                                let _ = send.send(Update::Pages(plan.pages().len()));
                            }
                            (name, plan.encode_pdf()?)
                        }
                    };
                    save(&name, &bytes).map(|file| format!("PDF: {file}"))
                };
                let _ = send.send(Update::Done(export()));
            });
        if let Ok(worker) = worker {
            self.status = if root.is_some() { "Exporting pages to PDF…" } else { "Exporting PDF…" }.into();
            self.active = Some((receive, worker));
        } else {
            self.status = "Could not start PDF export".into();
        }
    }

    /// Only the launcher waits, after a verified editor close. Export failure is not
    /// an ink failure; the worker owns its read snapshot and needs no UI or owner reply.
    pub(crate) fn finish_after_save(self) -> Option<&'static str> {
        let incomplete = if let Some((updates, worker)) = self.active {
            worker.join().is_err() || !updates.try_iter().any(|u|matches!(u, Update::Done(Ok(_))))
        } else {
            self.unseen_failure || self.pending.as_ref().is_some_and(|p|p.destination.is_some())
                || self.dialog.as_ref().is_some_and(Dialog::confirmed)
        };
        incomplete.then_some("PDF not saved. Export again after reopening the app.")
    }

    pub(crate) fn status(&mut self) -> &str {
        if let Some((result, _)) = &self.active {
            self.status = match result.try_recv() {
                Ok(Update::Done(Ok(message))) => message,
                Ok(Update::Done(Err(why))) => {self.unseen_failure=true; Receipt::reason(&why).into()},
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
