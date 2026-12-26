//! One PDF export at a time. Neither the editor nor the window waits on PDF I/O.
use crate::demo_adapter::DesktopPort;
use crate::demo_lifecycle::Life;
use nightink::demo_bridge::PdfCollection;
use nightink::export_layout::{ExportError, ExportMode, ExportPlan};
use nightink::export_pdf::encode_pdf;
use nightink::model::Id;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

enum Source {
    Page((String, Arc<ExportPlan>)),
    Collection(PdfCollection),
}

enum Update {
    Pages(usize),
    Done(String),
}

#[derive(Default)]
pub struct PdfExport {
    pub(crate) mode: ExportMode,
    active: Option<(Receiver<Update>, thread::JoinHandle<()>)>,
    status: String,
    updated: Option<Instant>,
}

impl PdfExport {
    #[cfg(all(windows, feature = "nightink_demo"))]
    pub(crate) fn start(&mut self, life: &mut Life<impl DesktopPort>, generation: u64, root: Option<Id>) {
        self.start_with(life, generation, root, save_profile);
    }

    pub(crate) fn start_with(
        &mut self,
        life: &mut Life<impl DesktopPort>,
        generation: u64,
        root: Option<Id>,
        save: impl FnOnce(&str, &[u8]) -> Result<String, String> + Send + 'static,
    ) {
        if self.active.is_some() {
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
                    save(&name, &bytes).map(|file| format!("Saved to NightInkExports\\{file}"))
                };
                let _ = send.send(Update::Done(export().unwrap_or_else(|why| why)));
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
    pub(crate) fn finish_after_save(self) {
        if let Some((_, worker)) = self.active {
            let _ = worker.join();
        }
    }

    pub(crate) fn status(&mut self) -> &str {
        if let Some((result, _)) = &self.active {
            self.status = match result.try_recv() {
                Ok(Update::Done(message)) => message,
                Ok(Update::Pages(n)) => {
                    self.status = format!("Exporting {n} pages…");
                    return &self.status;
                }
                Err(TryRecvError::Disconnected) => "PDF export stopped before completion".into(),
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

#[cfg(all(windows, feature = "nightink_demo"))]
fn save_profile(name: &str, bytes: &[u8]) -> Result<String, String> {
    use std::path::PathBuf;
    use windows::Win32::System::SystemInformation::GetLocalTime;

    let profile = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("Could not find your profile folder")?;
    let now = unsafe { GetLocalTime() };
    let time = [
        now.wYear,
        now.wMonth,
        now.wDay,
        now.wHour,
        now.wMinute,
        now.wSecond,
    ];
    save_at(&profile.join("NightInkExports"), name, time, |file| {
        write_pdf(file, bytes)
    })
}

fn write_pdf(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_all()
}

fn save_at(
    folder: &Path,
    name: &str,
    [year, month, day, hour, minute, second]: [u16; 6],
    write_and_sync: impl FnOnce(&mut File) -> io::Result<()>,
) -> Result<String, String> {
    // No dots, separators or drive/stream syntax. The date is part of the basename, so
    // reserved Windows names like CON cannot be the whole stem. Preserve Unicode titles.
    let clean: String = name
        .chars()
        .take(56)
        .map(|c| match c {
            c if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '\u{200c}') => c,
            _ => '_',
        })
        .collect();
    let title = clean.trim_matches([' ', '_']);
    let title = if title.is_empty() { "Notes" } else { title };
    let stem = format!("{title} {year:04}-{month:02}-{day:02} {hour:02}-{minute:02}-{second:02}");
    fs::create_dir_all(folder).map_err(|e| format!("Cannot create NightInkExports: {e}"))?;
    for i in 1..=999 {
        let file_name = if i == 1 {
            format!("{stem}.pdf")
        } else {
            format!("{stem} ({i}).pdf")
        };
        let path = folder.join(&file_name);
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Cannot create PDF: {e}")),
        };
        let result = write_and_sync(&mut file);
        drop(file);
        if let Err(e) = result {
            // Never clean up a collision, only the file we just created.
            return Err(match fs::remove_file(&path) {
                Ok(()) => format!("PDF write failed; incomplete file removed: {e}"),
                Err(_) => {
                    format!("PDF write failed; incomplete file may remain: {file_name} ({e})")
                }
            });
        }
        return Ok(file_name);
    }
    Err("Too many PDFs with the same name; try again".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_or_panicked_export_does_not_prevent_clean_close() {
        let idle = PdfExport::default();
        assert!(idle.active.is_none());
        idle.finish_after_save();
        let (_, receive) = mpsc::channel();
        let worker = thread::spawn(|| panic!("synthetic PDF failure"));
        PdfExport { active: Some((receive, worker)), ..Default::default() }.finish_after_save();
    }

    #[test]
    fn unicode_names_collisions_and_one_failed_write() {
        let root = std::env::temp_dir().join(format!("pdf-export-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let folder = root.join("NightInkExports");
        let title = "../یادداشت:東京\\عدد?";
        let time = [2024, 2, 29, 17, 8, 2];
        let first = save_at(&folder, title, time, |f| write_pdf(f, b"original")).unwrap();
        let second = save_at(&folder, title, time, |f| write_pdf(f, b"new")).unwrap();
        assert_eq!(first, "یادداشت_東京_عدد 2024-02-29 17-08-02.pdf");
        assert_eq!(second, "یادداشت_東京_عدد 2024-02-29 17-08-02 (2).pdf");
        let reason = save_at(&folder, title, time, |file| {
            file.write_all(b"partial")?;
            Err(io::Error::other("disk full"))
        })
        .unwrap_err();
        assert!(reason.contains("removed") && reason.contains("disk full"));
        assert_eq!(fs::read(folder.join(first)).unwrap(), b"original");
        assert_eq!(fs::read(folder.join(second)).unwrap(), b"new");
        assert_eq!(fs::read_dir(folder).unwrap().count(), 2);
        fs::remove_dir_all(root).unwrap();
    }
}
