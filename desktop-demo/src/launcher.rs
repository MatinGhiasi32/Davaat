//! Off-event startup and owner collection. Nonclean exits stay in this process, without replay.
mod daily;
use crate::bridge_port::{is_clean_quit, now_ms, BridgePort, FrontCustody};
use crate::demo_desktop::{self, RunExit};
use crate::launch_args::{startup_path, StartupMode};
use crate::local_library::{self, LocalLibrary};
use nightink::demo_bridge::{self, Bridge, ExitCause, OwnerExit, TryError, Update};
use std::ffi::OsString;
use std::io::{self, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::ExitCode;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::System::Console::FreeConsole;
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

const LIMIT: Duration = Duration::from_secs(30);
const WAIT: Duration = Duration::from_millis(10);

pub fn run(args: impl Iterator<Item = OsString>) -> ExitCode {
    let mut args = args.peekable();
    let mode = StartupMode::from_first_arg(args.peek());
    if mode == StartupMode::Explicit {
        return run_checked(args, mode);
    }
    // The usual hook writes to stderr. Do not do I/O (or show a blocking dialog) on a
    // panicking lane: the existing unwind/custody paths below report after collecting it.
    std::panic::set_hook(Box::new(|_| {}));
    mode.detach_console(|| unsafe { FreeConsole() }); // Best effort, before any validation or open.
    match catch_unwind(AssertUnwindSafe(|| run_checked(args, mode))) {
        Ok(result) => result,
        Err(_) => refused(mode, "NightInk stopped unexpectedly. Do not remove the library or its sidecars; unsaved work may not have been saved."),
    }
}

fn run_checked(args: impl Iterator<Item = OsString>, mode: StartupMode) -> ExitCode {
    let request = match startup_path(args, || std::env::var_os("LOCALAPPDATA")) {
        Ok(request) => request,
        Err(error) => return refused(mode, error.message()),
    };
    let mut timings = request.timings.then(crate::view_navigation::NavTimings::default);
    let library = match local_library::validate(request) {
        Ok(library) => Arc::new(library),
        Err(reason) => return refused(mode, reason),
    };
    let (mut bridge, supervisor) = match demo_bridge::launch_pinned(library.path().to_path_buf(), now_ms(), daily::DESKTOP)
    {
        Ok(opened) => opened,
        Err(_) => return refused(mode, "Cannot start SQLite owner lane"),
    };
    let start = Instant::now();
    let opened = loop {
        match bridge.poll() {
            Update::Open(Ok(opened)) => break Some((opened.recovered_stroke, opened.kept_draft)),
            Update::RecoveryOpen(opened) => break Some((opened.recovered_stroke, opened.kept_draft)),
            Update::Idle if start.elapsed() < LIMIT => thread::sleep(WAIT),
            _ => break None,
        }
    };
    let Some((recovered_stroke, kept_draft)) = opened else {
        drop(bridge);
        let collected = supervisor.join().ok();
        if let Some(OwnerExit::OpenFailed(issue)) = &collected {
            const OPEN_REFUSED: &str = "Library open refused. Keep the existing database and all sidecars together; no window started.";
            if mode == StartupMode::Direct {
                let reason = match issue {
                    demo_bridge::OpenIssue::File(error) => error.to_string(),
                    demo_bridge::OpenIssue::NoPage => "No usable page was found".into(),
                    demo_bridge::OpenIssue::Library(error) => format!("Library metadata was refused: {error:?}"),
                };
                return refused(mode, &format!("{OPEN_REFUSED}\n\n{reason}"));
            }
            return refused(mode, OPEN_REFUSED);
        }
        retain(
            library,
            collected,
            FrontCustody::default(),
            "Editor startup did not settle cleanly",
            mode,
            RecoveryNotice::None,
        );
    };
    let recovery_notice = RecoveryNotice::start(mode, recovered_stroke || kept_draft);
    let mut slot = BridgePort::opened(bridge);
    if slot.is_none() {
        retain(
            library,
            supervisor.join().ok(),
            FrontCustody::default(),
            "Opened editor had unsupported scope",
            mode,
            recovery_notice,
        );
    }
    let daily = daily::Daily::start(library.path(), Arc::clone(&library));
    // The launcher retains both path locks and Supervisor. No SQLite open, wait, drain barrier,
    // close or thread join can run inside the separate event lane.
    let exited = thread::scope(|scope| {
        match thread::Builder::new()
            .name("nightink-demo-window".into())
            .spawn_scoped(scope, || {
                demo_desktop::run(slot.take().expect("launcher installed a port"), &mut timings)
            }) {
            Ok(window) => window.join().ok(),
            Err(_) => None,
        }
    });
    let (mut bridge, mut front, requested_clean, detail, pdf) = match exited {
        Some(RunExit::Clean(port, pdf)) => (
            Some(port.into_bridge()),
            FrontCustody::default(),
            true,
            "Verified close not received",
            Some(pdf),
        ),
        Some(RunExit::OwnerRequired { detail, custody }) => {
            let cancelled = custody.incomplete_cancelled();
            let (port, pending, accepted, waiting) = custody.hand_to_owner();
            (
                Some(port.into_bridge()),
                FrontCustody::from_window(pending, accepted, cancelled, waiting),
                false,
                detail,
                None,
            )
        }
        None => (
            slot.take().map(BridgePort::into_bridge),
            FrontCustody::without_window_report(),
            false,
            "Window lane could not complete normally",
            None,
        ),
    };
    let mut quit = false;
    if let Some(bridge) = bridge.as_mut() {
        // Losing the terminal CAS leaves this exact whole stroke only on the frontend. Copy it
        // while the frontend still owns the endpoint; never merge it with Editor recovery.
        front.observe_unpublished(bridge.unpublished_ink());
        quit = collect_quit(bridge, requested_clean);
        front.observe_unpublished(bridge.unpublished_ink());
    }
    drop(bridge); // Also triggers endpoint-lost transfer if explicit handoff couldn't queue.
    let collected = supervisor.join().ok();
    if requested_clean
        && quit
        && !front.has_unpublished()
        && matches!(collected,
        Some(OwnerExit::Closed { cause: ExitCause::RequestedClose, ref recovery, contact: None }) if recovery.clean())
    {
        let notice = |text| match mode {
            StartupMode::Direct => show_dialog(text),
            StartupMode::Explicit => console_notice(text),
        };
        if !daily.finish_after_save(|| notice("Notes saved. NightInk is still checking the local backup. Please leave it running until the check finishes.")) {
            notice("Notes saved. NightInk could not verify a recent local backup. If space is low it skips the copy to leave room for notes. Check free disk space and keep the library and backups together. NightInk will retry next time.");
        }
        if let Some(pdf) = pdf { pdf.finish_after_save(); }
        recovery_notice.finish_after_save();
        // Never put an extra file in the strictly checked library directory.
        // Only the explicit launcher can request this numeric stdout stream.
        if let Some(log) = timings { let _ = log.write(io::stdout().lock()); }
        return ExitCode::SUCCESS;
    }
    drop(daily);
    retain(library, collected, front, detail, mode, recovery_notice);
}

fn collect_quit(bridge: &mut Bridge, close: bool) -> bool {
    let start = Instant::now();
    let mut queued = false;
    while start.elapsed() < LIMIT {
        let update = bridge.poll();
        if queued && matches!(update, Update::Quit(_)) {
            return close && is_clean_quit(&update);
        }
        if matches!(update, Update::Disconnected | Update::Protocol) {
            return false;
        }
        if !queued {
            let result = if close {
                bridge.try_close(now_ms())
            } else {
                bridge.try_handoff(now_ms())
            };
            match result {
                Ok(()) => queued = true,
                Err(TryError::Full | TryError::Busy) => {}
                Err(_) => return false,
            }
        }
        thread::sleep(WAIT);
    }
    false
}

fn retain(
    library: Arc<LocalLibrary>,
    owner: Option<OwnerExit>,
    front: FrontCustody,
    detail: &'static str,
    mode: StartupMode,
    recovery_notice: RecoveryNotice,
) -> ! {
    const KEEP: &str = "Keep this process alive if any memory-only material remains. Do not reopen, move, or delete the library set. No automatic replay or export.";
    // All owner requests, retries and collection are already finished on these paths. Keep
    // custody while the dialog is visible and after it is dismissed; it is not a close button.
    if mode == StartupMode::Direct {
        let mut message = format!("{detail}\n\nNightInk is still running to hold any unsaved work it could retain. Do not end this app: ending it can lose unsaved work.\n\n");
        front.describe(owner.as_ref(), |line| { message.push_str(line); message.push('\n'); });
        if recovery_notice.pending() { message.push_str(RECOVERED); message.push('\n'); }
        message.push_str("\nDo not reopen, move, or delete the library set. No automatic replay or export.");
        show_dialog(&message);
    } else {
        console_notice(detail);
        front.describe(owner.as_ref(), console_notice);
        console_notice(KEEP);
    }
    let custody = (library, owner, front);
    loop {
        // This is the launcher, after window teardown. No contention, retries or new operations.
        std::hint::black_box(&custody);
        thread::park();
    }
}
fn refused(mode: StartupMode, message: &str) -> ExitCode {
    match mode {
        StartupMode::Direct => show_dialog(message),
        StartupMode::Explicit => console_notice(message),
    }
    ExitCode::FAILURE
}

const RECOVERED: &str = "Storage recovered or kept older draft material; preserve the complete database set. This demo does not write live drafts.";

enum RecoveryNotice {
    None,
    Showing(thread::JoinHandle<()>),
    Deferred,
}
impl RecoveryNotice {
    fn start(mode: StartupMode, needed: bool) -> Self {
        if !needed { return Self::None; }
        if mode == StartupMode::Explicit {
            console_notice(RECOVERED);
            return Self::None;
        }
        // The modal advisory must not prevent the window or owner lanes from doing work.
        match thread::Builder::new().name("nightink-demo-notice".into()).spawn(|| show_dialog(RECOVERED)) {
            Ok(thread) => Self::Showing(thread),
            Err(_) => Self::Deferred, // Still report it once the owner settles.
        }
    }

    fn pending(&self) -> bool {
        match self {
            Self::None => false,
            Self::Showing(thread) => !thread.is_finished(),
            Self::Deferred => true,
        }
    }

    fn finish_after_save(self) {
        match self {
            Self::None => {}
            Self::Showing(thread) => { if thread.join().is_err() { show_dialog(RECOVERED); } }
            Self::Deferred => show_dialog(RECOVERED),
        }
    }
}

fn show_dialog(message: &str) {
    // No application window or rendering context is needed. The owned UTF-16 buffer stays
    // alive for this synchronous notification. Call only off the editor and event lanes.
    let text: Vec<u16> = message.replace('\0', "\u{fffd}").encode_utf16().chain([0]).collect();
    let _ = unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("NightInk CPU demo"), MB_OK | MB_ICONERROR) };
}

fn console_notice(message: &str) {
    let _ = writeln!(io::stderr().lock(), "NightInk CPU demo: {message}");
}
