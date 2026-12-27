//! No HWND crosses the thread boundary. The owner grants a single Show
//! only after setup; the STA cannot begin path work until restoration.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Event {
    Ready,
    Returned,
    Disconnected,
}

pub(crate) struct Setup {
    events: mpsc::Sender<Event>,
    resume: mpsc::Receiver<()>,
    accepted: Arc<AtomicBool>,
}

pub(super) struct Controller {
    events: mpsc::Receiver<Event>,
    resume: mpsc::Sender<()>,
    accepted: Arc<AtomicBool>,
}

impl Controller {
    pub(super) fn pair() -> (Self, Setup) {
        let (send, events) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let accepted = Arc::new(AtomicBool::new(false));
        (Self { events, resume, accepted: accepted.clone() }, Setup { events: send, resume: wait, accepted })
    }
    pub(super) fn event(&self) -> Option<Event> {
        match self.events.try_recv() {
            Ok(e) => Some(e),
            Err(mpsc::TryRecvError::Disconnected) => Some(Event::Disconnected),
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
    pub(super) fn resume(&self) -> bool {
        self.resume.send(()).is_ok()
    }
    pub(super) fn accepted(&self) -> bool {
        self.accepted.load(Ordering::Acquire)
    }
}
impl Setup {
    pub(crate) fn ready(&self) -> bool {
        self.events.send(Event::Ready).is_ok() && self.resume.recv().is_ok()
    }
    pub(crate) fn returned(&self, saved: bool) -> bool {
        self.post_return(saved) && self.resume.recv().is_ok()
    }
    pub(crate) fn post_return(&self, saved: bool) -> bool {
        self.accepted.store(saved, Ordering::Release);
        self.events.send(Event::Returned).is_ok()
    }
}

/// Time of actual WM_ENABLE, never time of polling a destination result.
/// If disable and restore share a clock tick there is no way to disambiguate
/// the boundary. Otherwise the first Down at the restoration tick is fresh.
#[derive(Clone, Copy, Default)]
pub(crate) struct Gate {
    disabled: Option<u64>,
    floor: Option<(u64, bool)>,
}
impl Gate {
    pub(crate) fn enabled(&mut self, enabled: bool, now: u64) {
        if enabled {
            if let Some(start) = self.disabled.take() {
                self.floor = Some((now, now == start));
            }
        } else if self.disabled.is_none() {
            self.disabled = Some(now);
        }
    }
    pub(crate) fn disabled(&self) -> bool {
        self.disabled.is_some()
    }
    pub(crate) fn blocks(&self, queued: u32, now: u64) -> bool {
        if self.disabled() {
            return true;
        }
        let Some((tick, tie)) = self.floor else { return false };
        if now.saturating_sub(tick) >= 1 << 31 {
            return false;
        }
        let at = now.saturating_add_signed(i64::from(queued.wrapping_sub(now as u32) as i32));
        at < tick || tie && at == tick
    }
}
