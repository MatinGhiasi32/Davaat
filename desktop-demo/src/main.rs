//! Explicit Windows-only binary; no application or device access before the runtime gate.
#![cfg(windows)]
fn main() -> std::process::ExitCode {
    nightink_desktop_demo::launcher::run(std::env::args_os().skip(1))
}
