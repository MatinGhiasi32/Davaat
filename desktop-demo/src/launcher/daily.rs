//! One maintenance lane per admitted library. No messages to the window or editor owner.
use nightink::backup::{daily_backup_pinned, DAILY_INTERVAL};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

#[cfg(target_os = "linux")]
pub(super) use nightink::backup::HEADLESS as DESKTOP;

#[cfg(all(windows, feature = "nightink_demo"))]
pub(super) const DESKTOP: nightink::backup::DesktopBackup = nightink::backup::DesktopBackup {
    available_bytes: platform::available_bytes,
    publish_new: platform::publish_new,
};

#[cfg(all(windows, feature = "nightink_demo"))]
mod platform {
    use std::{io, os::windows::ffi::OsStrExt, path::Path};
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, MoveFileExW, MOVEFILE_WRITE_THROUGH};

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    pub(super) fn available_bytes(directory: &Path) -> Option<u64> {
        let path = wide(directory);
        let mut available = 0;
        // Only the pinned backup directory, and only the caller's quota-aware output.
        unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), Some(&mut available), None, None) }.ok()?;
        Some(available)
    }

    pub(super) fn publish_new(from: &Path, to: &Path) -> io::Result<()> {
        let (from, to) = (wide(from), wide(to));
        // Same directory, no replacement or cross-volume copying. Buffers live through the call.
        unsafe { MoveFileExW(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), MOVEFILE_WRITE_THROUGH) }
            .map_err(|_| io::Error::other("atomic backup move failed"))
    }
}

const TICK: Duration = Duration::from_secs(60);
const NOTICE_AFTER: Duration = Duration::from_secs(10);

// On handoff, dropping the sender cancels future attempts and dropping the handle detaches.
// A busy worker independently holds the library pins until its last operation finishes.
pub(super) struct Daily {
    lane: Option<(Sender<()>, JoinHandle<bool>)>,
}

impl Daily {
    pub(super) fn start(path: &Path, pins: impl Send + 'static) -> Self {
        let source = path.to_owned();
        let (close, receiver) = mpsc::channel();
        let lane = thread::Builder::new()
            .name("nightink-daily".into())
            .spawn(move || {
                let _pins = pins;
                maintain(receiver, TICK, || daily_backup_pinned(&source, DESKTOP))
            })
            .ok()
            .map(|worker| (close, worker));
        Self { lane }
    }

    /// Only after clean owner settlement. Bound the silent wait, never release pins early.
    pub(super) fn finish_after_save(self, notice: impl FnOnce()) -> bool {
        let Some((close, worker)) = self.lane else { return false };
        let _ = close.send(());
        finish(worker, NOTICE_AFTER, notice)
    }
}

fn finish(worker: JoinHandle<bool>, after: Duration, notice: impl FnOnce()) -> bool {
    let start = Instant::now();
    while !worker.is_finished() {
        if start.elapsed() >= after {
            notice();
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    worker.join().unwrap_or(false)
}

fn due(checked: Option<SystemTime>, now: SystemTime) -> bool {
    // Future timestamps (clock moved back) are never proof of a recent backup.
    !checked.and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age < DAILY_INTERVAL)
}

fn maintain(
    close: Receiver<()>,
    tick: Duration,
    mut check: impl FnMut() -> Result<SystemTime, String>,
) -> bool {
    let mut checked = None;
    let mut wait = tick;
    loop {
        let closing = match close.recv_timeout(wait) {
            Err(RecvTimeoutError::Disconnected) => return false,
            Err(RecvTimeoutError::Timeout) => false,
            Ok(()) => true,
        };
        if due(checked, SystemTime::now()) {
            checked = check().ok();
            // Avoid repeated pressure on a full disk. Clean close wakes either timeout.
            wait = if checked.is_some() { tick } else { tick * 60 };
        }
        if closing { return checked.is_some(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unclean_handoff_warns_before_a_stalled_copy_completes() {
        let (close, receiver) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let (warn, notice) = mpsc::channel();
        let worker = thread::spawn(move || {
            assert!(receiver.recv().is_err());
            let _ = paused.recv_timeout(Duration::from_secs(5));
            false
        });
        let daily = Daily { lane: Some((close, worker)) };
        let launcher = thread::spawn(move || {
            drop(daily);
            warn.send(()).unwrap();
        });
        let immediate = notice.recv_timeout(Duration::from_millis(500)).is_ok();
        resume.send(()).unwrap();
        launcher.join().unwrap();
        assert!(immediate, "unsaved-work warning waited for the disk");
    }
    #[test]
    fn slow_clean_close_notifies_once_before_releasing_pins() {
        let (release, paused) = mpsc::channel();
        let worker = thread::spawn(move || paused.recv_timeout(Duration::from_secs(5)).is_ok());
        assert!(finish(worker, Duration::ZERO, || release.send(()).unwrap()));
    }

    #[test]
    fn close_interrupts_the_hour_backoff_after_a_failure() {
        let (close, receiver) = mpsc::channel();
        let (first, failed) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut attempts = 0;
            let ok = maintain(receiver, Duration::from_millis(10), || {
                attempts += 1;
                first.send(attempts).unwrap();
                Err("no space".into())
            });
            (ok, attempts)
        });
        assert_eq!(failed.recv_timeout(Duration::from_secs(5)).unwrap(), 1);
        assert!(failed.recv_timeout(Duration::from_millis(70)).is_err());
        close.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), (false, 2));
    }

    #[test]
    fn due_at_twenty_hours_or_on_clock_rollback() {
        let t = SystemTime::now();
        assert!(due(None, t));
        assert!(!due(Some(t), t + DAILY_INTERVAL - Duration::from_secs(1)));
        assert!(due(Some(t), t + DAILY_INTERVAL));
        assert!(due(Some(t), t - Duration::from_secs(1)));
    }

    #[test]
    fn long_session_retries_errors_and_uses_copy_age_not_launch_time() {
        let (close, receiver) = mpsc::channel();
        let mut calls = 0;
        assert!(maintain(receiver, Duration::ZERO, || {
            calls += 1;
            match calls {
                1 => Err("disk full".into()),
                2 => Ok(SystemTime::now() - DAILY_INTERVAL),
                3 => { close.send(()).unwrap(); Ok(SystemTime::now()) }
                _ => panic!("a fresh copy was checked twice"),
            }
        }));
        assert_eq!(calls, 3);
        let (close, receiver) = mpsc::channel();
        close.send(()).unwrap();
        assert!(!maintain(receiver, TICK, || Err("still full".into())));
        let (close, receiver) = mpsc::channel();
        drop(close);
        assert!(!maintain(receiver, TICK, || panic!("handoff is not clean close")));
    }

    #[test]
    fn close_waits_for_the_running_check_without_queuing_a_second_copy() {
        let (close, receiver) = mpsc::channel();
        let (started, running) = mpsc::channel();
        let (release, paused) = mpsc::channel();
        let worker = thread::spawn(move || maintain(receiver, Duration::from_millis(1), || {
            started.send(()).unwrap();
            paused.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(SystemTime::now())
        }));
        running.recv_timeout(Duration::from_secs(5)).unwrap();
        let daily = Daily { lane: Some((close, worker)) };
        let launcher = thread::spawn(move || daily.finish_after_save(|| panic!("unexpected delay")));
        assert!(!launcher.is_finished());
        release.send(()).unwrap();
        assert!(launcher.join().unwrap());
        assert!(running.try_recv().is_err());
    }
}
