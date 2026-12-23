# NightInk

A handwriting-first note-taking app for Windows 11, built for a Surface Pro 9 with a Slim Pen 2.

- `src/ink.rs`, `tool.rs`, `gate.rs`, `model.rs`: ink geometry, pen buttons, palm rejection, notes and undo. No Windows code; unit tested.
- `src/platform/`: pen and touch input (WM_POINTER), Direct3D 11 drawing, frame timing.
- `src/bin/pen_prototype.rs`: the pen-input prototype. `src/bin/pen_check.rs` drives it with simulated input.

Build: `%USERPROFILE%\.cargo\bin\cargo build --release`. Tests: `cargo test`.
No Visual Studio is needed; `.cargo/config.toml` uses the linker that ships with Rust.
