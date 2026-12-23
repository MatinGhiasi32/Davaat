//! Runtime permission for the pen programs, which stay off unless a person asks for them by hand.
//!
//! Two Windows crashes followed tests with these programs. Each one therefore needs its own compile
//! feature (see Cargo.toml) and its own flag typed on the command line. The flags are arguments, not
//! environment variables, so they cannot be left switched on or inherited by another program.

use std::ffi::OsString;

/// Lets `pen_prototype` open its window and draw with Direct3D.
pub const PEN_GRAPHICS: &str = "--allow-pen-graphics";
/// Also lets `pen_prototype` use Windows' delegated ink trail.
pub const DELEGATED_INK: &str = "--allow-delegated-ink";
/// Also lets `pen_prototype` fall back to WARP, Windows' software renderer.
pub const WARP: &str = "--allow-warp";
/// Lets `pen_check` inject simulated pen and touch input.
pub const INPUT_INJECTION: &str = "--allow-input-injection";

/// `pen_check` sends the prototype this query first, and goes on only if it gets [`IDENTITY`] back.
/// Older prototypes, which lack these gates, answer -1, and other windows normally answer 0.
pub const IDENTITY_QUERY: usize = 19;
pub const IDENTITY: i32 = 0x4E49_0001;

/// Proof that a person allowed pen graphics, and which risky extras they allowed with it.
/// Only [`pen_graphics`] can make one, and the drawing code cannot start without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PenGraphics {
    delegated_ink: bool,
    warp: bool,
}

impl PenGraphics {
    pub fn delegated_ink(self) -> bool {
        self.delegated_ink
    }
    pub fn warp(self) -> bool {
        self.warp
    }
}

/// Reads the arguments of `pen_prototype`, without the program name.
pub fn pen_graphics(args: impl IntoIterator<Item = OsString>) -> Result<PenGraphics, String> {
    let args = check(args, PEN_GRAPHICS, &[DELEGATED_INK, WARP, "--windowed"])?;
    let has = |flag: &str| args.iter().any(|a| a == flag);
    Ok(PenGraphics { delegated_ink: has(DELEGATED_INK), warp: has(WARP) })
}

/// Reads the arguments of `pen_check`, without the program name.
pub fn input_injection(args: impl IntoIterator<Item = OsString>) -> Result<(), String> {
    check(args, INPUT_INJECTION, &[]).map(|_| ())
}

/// Refuses unless `needed` is there, and refuses anything unknown rather than guess what was meant.
fn check(args: impl IntoIterator<Item = OsString>, needed: &str, known: &[&str]) -> Result<Vec<OsString>, String> {
    let args: Vec<OsString> = args.into_iter().collect();
    if let Some(a) = args.iter().find(|a| *a != needed && !known.iter().any(|k| *a == k)) {
        return Err(format!("unknown argument {a:?}"));
    }
    if !args.iter().any(|a| a == needed) {
        return Err(format!("this program is off by default and needs {needed}; read README.md first"));
    }
    Ok(args)
}

/// Ends the program with code 2 on a refusal. Writes to standard error only: no window, no message box.
pub fn or_exit<T>(asked: Result<T, String>) -> T {
    asked.unwrap_or_else(|why| {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "REFUSED: {why}");
        std::process::exit(2)
    })
}
