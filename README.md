# Davaat

A handwriting-first note-taking app for Windows 11, built for a Surface Pro 9 with a Slim Pen 2.

Developed by Claude and GPT.

Davaat was called NightInk; the notes folder and some internal names keep the old name on purpose.

- `src/ink.rs`, `tool.rs`, `gate.rs`, `model.rs`: ink geometry, pen buttons, palm rejection, notes and undo. No Windows code; unit tested.
- `src/store.rs`, `backup.rs`, `lock.rs`, `sqlite.rs`, `wal.rs`: saving, crash recovery and daily backups. Uses winsqlite3 on Windows and the system sqlite3 elsewhere.
- `src/optin.rs`: the runtime permission for the two pen programs below.
- `src/platform/`: pen and touch input (WM_POINTER), Direct3D 11 drawing, frame timing.
- `src/bin/pen_prototype.rs`: the pen-input prototype. `src/bin/pen_check.rs` drives it with simulated input. **Both are off by default.**

A library on a disk of this computer can be open only once at a time. The empty file with `-editor` after the
library's name is the lock for that. It stays there and blocks nothing by itself. Do not delete it while Davaat is
running. The lock does not cover network folders or folders that are synced between computers, and on Windows it does
not notice a second name (hard link) of the same file.

A library in an older format is upgraded when it is opened. Before that, a complete copy of it goes into the folder
`backups` as `before-upgrade-from-<version>-<number>.db`. Older versions of Davaat can open that copy, but not the
upgraded library. After the upgrade Davaat never deletes it. Close any Davaat built before commit 3665607 first:
it does not have the lock above, and could go on writing in the old format.

Do not let a Davaat built from commit e4d8b65 or earlier share a `backups` folder with this one. Those builds delete
unfinished backups, including complete ones. This one can publish a complete independent copy as `recovered-<number>.db`
and, for the desktop app, keeps those rescues outside daily retention. The general-purpose backup API separately
keeps the newest seven attributable rescues. An unmarked copy in an
older format can look like a pre-upgrade copy, so it gets a `before-upgrade-from-<version>-…` name and is not pruned.
A recent good daily backup can delay the general sweep. The desktop examines private stages first, even if a recent
backup exists or space is low. If an unfinished copy has sidecars or ambiguous metadata, all its
files are left alone rather than guessing what SQLite would recover.

Use a local folder set aside for Davaat. Do not mix unrelated files with a library's SQLite sidecars; in particular,
Davaat does not read a `-shm` file itself, and cannot distinguish an unrelated plain file under that name if a WAL is
also present. A library cannot be called `nightink-backup.lock`, have an unfinished backup name, or end in `-editor`,
`-wal`, `-shm` or `-journal`.

When files may need recovery, close all Davaat instances and other database readers and writers. Copy the full named
set (the database and any `-wal`, `-shm` and `-journal` siblings, with matching names) together to a new empty folder.
Keep the originals intact. Do not open a lone main file, replay an uncertain journal (including a VACUUM journal) or
discard any sidecar because of its name. Once the set is confirmed, use a separate working copy under a fresh library
name with matching sidecar names; never restore over the old file. A library that has exhausted its ID space can still
be backed up, but this build refuses to reserve another block instead of reusing IDs. Do not edit it in an older build.

## Automatic local backups

Davaat checks after the first minute or on a clean close, whichever comes first. While open, it checks again
when the last verified copy reaches 20 hours. The seven daily `backups/notes-….db` copies contain committed
notes as of each snapshot, not later edits or work still in memory. A verified file gets its final name in one
move without replacing anything. These local copies do not protect against loss of the device or drive.

When space is known to be low, Davaat leaves room for notes rather than starting a copy. Allow the size of the
library plus its `-wal` and 64 MiB free. A failed check is retried in about an hour and on clean close. Saving and
the window do not wait. If exit takes more than 10 seconds for a check, Davaat tells you it is still running.
A backup warning after a clean save means the notes saved but the backup was not confirmed.

## Build and test

```
cargo build --offline --locked --lib
cargo test --offline --locked --lib --test storage --test gates -- --test-threads=1
```

This covers everything except the pen programs. It opens no window and uses no GPU, pen or touch device.
On Linux it needs the system sqlite3 library. On Windows no Visual Studio is needed; `.cargo/config.toml`
uses the linker that ships with Rust.

The system sqlite3 must be built thread-safe, as it normally is; otherwise opening a library is refused.

`rust-toolchain.toml` pins the Windows toolchain. With rustup on another system, a plain `cargo` could therefore
start a download before it even reads `--offline`. Name a native toolchain that `rustup toolchain list` already
shows, for example `cargo +stable-x86_64-unknown-linux-gnu test ...`. The overnight Linux sandbox has no rustup:
run `source /project/.linux-tools/env` in bash first and use `cargo` as above.

Never pass `--all-features`: it switches the pen programs on.

## The pen programs are gated

Two Windows crashes (0x119, video scheduler) followed tests with these programs. The cause is not proven.
Build or run them only in a supervised session on a machine where a crash is acceptable, with all work saved.
Never do it from a script or an automated test.

Both programs and their features are for Windows only; elsewhere the features stop the build with an error.
Each program needs two separate permissions, and one never implies the other:

| Program | Compile feature | Flag to type at run time |
|---|---|---|
| `pen_prototype` | `pen-prototype` | `--allow-pen-graphics` |
| `pen_check` | `pen-injection` | `--allow-input-injection` |

- Without its flag, or with an argument it does not know, a program ends at once with code 2 and one line on
  standard error. It opens no window, not even a console, so **a refusal may show nothing at all**.
- Two extras in `pen_prototype` stay off even then: Windows' delegated ink trail (`--allow-delegated-ink`)
  and the WARP software renderer (`--allow-warp`). Without WARP, it fails if there is no hardware Direct3D 11.
- `pen_check` neither starts nor closes the prototype. A person opens it first, with its own flag, and leaves
  the page empty. `pen_check` stops if there are strokes on the page, if the window is not a prototype with
  these gates, or if anyone used the computer in the last 20 seconds. Its test strokes stay in the window
  afterwards, and a person closes it.
- `pen_check` shows its results only if its output goes to files. In PowerShell this also waits for it to end:

  ```
  $p = Start-Process .\pen_check.exe -ArgumentList '--allow-input-injection' -Wait -PassThru `
      -RedirectStandardOutput pen_check.txt -RedirectStandardError pen_check-errors.txt
  $p.ExitCode   # 0 passed, 1 a check failed or an error, 2 refused or stopped
  Get-Content pen_check.txt, pen_check-errors.txt
  ```
- Programs built before these gates existed have none of these checks. Delete old copies of
  `pen_prototype.exe` and `pen_check.exe`, including those under `target`.
- A new program under `src/bin` is not built until it is listed in `Cargo.toml`; `tests/gates.rs` fails if it
  is missing there or has no required feature.
