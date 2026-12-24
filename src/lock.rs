//! Files that are only locked, never written. The system ends a lock when the program that has it dies, so one that
//! was left behind never blocks anything.

use std::fs::{File, TryLockError};
use std::path::Path;

/// Nobody else gets the lock while this exists, in this program or another.
pub(crate) struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        // Closing the file would leave it locked for a moment if a program is just being started, because on Unix
        // that begins as a copy of this one with the same files open.
        let _ = self.0.unlock();
    }
}

/// Preserve evidence before diagnosing any ambiguous database set. Never recommend opening a lone main file or
/// replaying a journal just because its file name matches: an unfinished VACUUM is not an ordinary rollback.
pub(crate) fn preserve_set(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default();
    let [wal, shm, journal] = ["-wal", "-shm", "-journal"].map(|end| {
        let mut side = name.to_owned();
        side.push(end);
        side
    });
    format!("First close every NightInk and other database reader or writer. Copy the full named set together to a \
        new empty folder: {name:?} and any {wal:?}, {shm:?} and {journal:?}, with matching names. Keep the originals; \
        do not delete, move or replace any of them. Do not open the main file alone or replay or discard an uncertain \
        sidecar, including an unfinished VACUUM journal. Confirm which files belong together before opening a \
        separate working copy under a fresh library name with matching sidecar names.")
}

/// What to do with a file that is in the way, and may be a library.
pub(crate) fn how_to_rescue(file: &Path) -> String {
    format!("If it holds notes of yours, preserve it before trying to open it. {}", preserve_set(file))
}

/// Makes the file if it is not there. None if somebody else has it locked.
pub(crate) fn try_lock(path: &Path) -> Result<Option<Lock>, String> {
    match crate::wal::plain(path) {
        // Not even opened: it could be a library that is in use, and on Unix closing it again would drop SQLite's own
        // locks on it.
        Ok(Some(m)) if m.len() > 0 => return Err(format!("{path:?} is in the way, because NightInk needs an empty file there. {}", how_to_rescue(path))),
        Ok(_) => {}
        Err(e) => return Err(format!("cannot look at {path:?}: {e}")),
    }
    let open = File::options().read(true).write(true).create(true).truncate(false).open(path);
    let file = open.map_err(|e| format!("could not open {path:?}: {e}"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Lock(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(format!("could not lock {path:?}: {e}")),
    }
}
