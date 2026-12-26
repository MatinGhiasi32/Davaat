//! Windows-only CPU demo entry point; no library access before the native launcher checks.
#![cfg(windows)]
fn main() -> std::process::ExitCode {
    nightink_desktop_demo::launcher::run(std::env::args_os().skip(1))
}
