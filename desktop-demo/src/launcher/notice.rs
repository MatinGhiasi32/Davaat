//! One startup advisory, independent of the window's changing save status.
use crate::launch_args::StartupMode;
use nightink::demo_bridge::Update;
use std::thread;

const DRAFT: &str = "Storage recovered or kept older draft material; preserve the complete database set. This demo does not write live drafts.";

pub(super) enum RecoveryNotice {
    None,
    Showing(thread::JoinHandle<()>, String),
    Deferred(String),
}

impl RecoveryNotice {
    pub(super) fn start(
        mode: StartupMode,
        update: &Update,
        show_dialog: impl FnOnce(&str) + Send + 'static,
        console_notice: impl FnOnce(&str),
    ) -> Self {
        let (copy, draft) = match update {
            Update::Open(Ok(o)) => (&o.checkpoint_copy, o.recovered_stroke || o.kept_draft),
            Update::RecoveryOpen(o) => (&o.checkpoint_copy, o.recovered_stroke || o.kept_draft),
            _ => return Self::None,
        };
        let mut text = String::new();
        if let Some(path) = copy {
            // Only the generated name, never the user's path.
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            text = format!("NightInk recovered your notes after an interrupted save. Please check the last thing you wrote.\n\n\
                The original files are kept in the backups folder:\n{name}\n{name}-wal");
        }
        if draft {
            if !text.is_empty() { text.push_str("\n\n"); }
            text.push_str(DRAFT);
        }
        if text.is_empty() { return Self::None; }
        if mode == StartupMode::Explicit {
            console_notice(&text);
            return Self::None;
        }
        // The modal advisory must not prevent the window or owner lanes from doing work.
        let message = text.clone();
        match thread::Builder::new().name("nightink-demo-notice".into()).spawn(move || show_dialog(&message)) {
            Ok(thread) => Self::Showing(thread, text),
            Err(_) => Self::Deferred(text), // Still report it once the owner settles.
        }
    }

    pub(super) fn finish_after_save(self, show_dialog: impl FnOnce(&str)) {
        match self {
            Self::None => {}
            Self::Showing(thread, text) => { if thread.join().is_err() { show_dialog(&text); } }
            Self::Deferred(text) => show_dialog(&text),
        }
    }
}
