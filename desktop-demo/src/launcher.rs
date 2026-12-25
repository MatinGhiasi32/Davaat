//! Off-event startup and owner collection. Nonclean exits stay in this process, without replay.
use crate::bridge_port::{is_clean_quit, now_ms, BridgePort, FrontCustody};
use crate::demo_desktop::{self, RunExit};
use crate::launch_args::gated_path;
use crate::local_library::{self, LocalLibrary};
use nightink::demo_bridge::{self, Bridge, ExitCause, OwnerExit, TryError, Update};
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(30);
const WAIT: Duration = Duration::from_millis(10);

pub fn run(args: impl Iterator<Item = OsString>) -> ExitCode {
    let Ok(request) = gated_path(args) else {
        notice(
            r"Usage: nightink_demo --allow-cpu-demo --library <LocalAppData\NightInkCpuDemoV1\notes.db>",
        );
        return ExitCode::FAILURE;
    };
    let library = match local_library::validate(request) {
        Ok(library) => library,
        Err(reason) => {
            notice(reason);
            return ExitCode::FAILURE;
        }
    };
    let (mut bridge, supervisor) = match demo_bridge::launch(library.path().to_path_buf(), now_ms())
    {
        Ok(opened) => opened,
        Err(_) => {
            notice("Cannot start SQLite owner lane");
            return ExitCode::FAILURE;
        }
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
        if matches!(collected, Some(OwnerExit::OpenFailed(_))) {
            notice("Library open refused. Keep the existing database and all sidecars together; no window started.");
            return ExitCode::FAILURE;
        }
        retain(
            library,
            collected,
            FrontCustody::default(),
            "Editor startup did not settle cleanly",
        );
    };
    if recovered_stroke || kept_draft {
        notice("Storage recovered or kept older draft material; preserve the complete database set. This demo does not write live drafts.");
    }
    let mut slot = BridgePort::opened(bridge);
    if slot.is_none() {
        retain(
            library,
            supervisor.join().ok(),
            FrontCustody::default(),
            "Opened editor had unsupported scope",
        );
    }
    // The launcher retains both path locks and Supervisor. No SQLite open, wait, drain barrier,
    // close or thread join can run inside the separate event lane.
    let exited = thread::scope(|scope| {
        match thread::Builder::new()
            .name("nightink-demo-window".into())
            .spawn_scoped(scope, || {
                demo_desktop::run(slot.take().expect("launcher installed a port"))
            }) {
            Ok(window) => window.join().ok(),
            Err(_) => None,
        }
    });
    let (mut bridge, mut front, requested_clean, detail) = match exited {
        Some(RunExit::Clean(port)) => (
            Some(port.into_bridge()),
            FrontCustody::default(),
            true,
            "Verified close not received",
        ),
        Some(RunExit::OwnerRequired { detail, custody }) => {
            let cancelled = custody.incomplete_cancelled();
            let (port, pending, accepted) = custody.hand_to_owner();
            (
                Some(port.into_bridge()),
                FrontCustody::from_window(pending, accepted, cancelled),
                false,
                detail,
            )
        }
        None => (
            slot.take().map(BridgePort::into_bridge),
            FrontCustody::without_window_report(),
            false,
            "Window lane could not complete normally",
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
        return ExitCode::SUCCESS;
    }
    retain(library, collected, front, detail);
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
    library: LocalLibrary,
    owner: Option<OwnerExit>,
    front: FrontCustody,
    detail: &'static str,
) -> ! {
    notice(detail);
    front.describe(owner.as_ref(), notice);
    notice("Keep this process alive if any memory-only material remains. Do not reopen, move, or delete the library set. No automatic replay or export.");
    let custody = (library, owner, front);
    loop {
        // This is the launcher, after window teardown. No contention, retries or new operations.
        std::hint::black_box(&custody);
        thread::park();
    }
}
fn notice(message: &str) {
    let _ = writeln!(io::stderr().lock(), "NightInk CPU demo: {message}");
}
