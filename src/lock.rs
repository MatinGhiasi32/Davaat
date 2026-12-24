//! Files that are only locked, never written. The system ends a lock when the program that has it dies, so one that
//! was left behind never blocks anything.

use std::fs::{self, File, TryLockError};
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

/// Makes the file if it is not there. None if somebody else has it locked.
pub(crate) fn try_lock(path: &Path) -> Result<Option<Lock>, String> {
    if fs::symlink_metadata(path).is_ok_and(|m| !m.is_file()) {
        return Err(format!("{path:?} is not a file"));
    }
    let open = File::options().read(true).write(true).create(true).truncate(false).open(path);
    let file = open.map_err(|e| format!("could not open {path:?}: {e}"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(Lock(file))),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(format!("could not lock {path:?}: {e}")),
    }
}
