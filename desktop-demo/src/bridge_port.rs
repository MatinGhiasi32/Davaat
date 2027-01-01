//! Nonblocking translation of the exact native lifecycle into the actual Editor bridge.
//! At most one reservation/operation is outstanding in this port; Bridge owns the one-slot lanes.
use crate::demo_adapter::{DesktopPort, Snapshot, Visible};
use crate::demo_lifecycle::{
    valid_stroke, Ack, Disposition, Edit, History, InkBasis, Port, Scope, Submit, Ticket, Token,
};
use crate::demo_view::PageGuides;
use crate::ink::Stroke;
use nightink::demo_bridge::{
    Bridge, ContactKey, Direction, Reject, FrameTag, HistoryKey, Quit, SavePhase, TryError, Update,
    LibraryKey, LibraryResult, LibraryUpdate, LibraryVersion, RecoveryProof, ViewSpec,
};
use nightink::library::{LibraryAction, LibraryQuery};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy)]
enum Lease {
    Asked(bool), // true: the occurrence was already cancelled; retire once the keyed reply arrives
    Ready,
    Cancel,
    Discarding,
    Published(Ticket),
    Sent(Ticket),
    Adopted(Ticket),
    Denied,
}
#[derive(Clone, Copy)]
enum Work {
    Idle,
    // A Down may keep the exact displayed frame behind one speculative view
    // or a pure list read. The keyed read still owns the mailbox until drained.
    InkWaiting { token: Token, frame: FrameTag, read: Option<LibraryKey> },
    Library { key: LibraryKey, action: bool },
    PageEdit { key: HistoryKey, adopted: bool, room: bool, select_all: bool, clipboard: bool },
    Ink {
        token: Token,
        key: ContactKey,
        lease: Lease,
    },
    History {
        ticket: Ticket,
        key: HistoryKey,
        adopted: bool,
    },
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameState {
    Wanted,
    Sent,
    Ready,
    Rejected,
}

const SAVE_REFUSED: &str = "Could not save. Keep Davaat open.";

pub struct BridgePort {
    bridge: Bridge,
    scope: Option<Scope>,
    recovery_scene: Option<(crate::demo_lifecycle::PaintTag, RecoveryProof)>,
    recovery_presented: Option<(crate::demo_lifecycle::PaintTag, RecoveryProof)>,
    frame: Option<(Visible, FrameTag, FrameState)>,
    navigation: Option<(Visible, FrameTag, FrameState)>,
    presented: Option<FrameTag>,
    work: Work,
    history_offer: Option<(Token, FrameTag)>,
    library_reply: Option<LibraryUpdate>,
    page_edit_reply: Option<Result<nightink::demo_bridge::PageEditResult, Reject>>,
    failed: bool,
    save_warning: Option<&'static str>,
    recheck_lift: bool,
    #[cfg(test)]
    injected_time: Option<i64>,
    #[cfg(test)]
    pub(crate) defer_pdf_plan: bool,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn port_scope(s: nightink::demo_bridge::Scope) -> Option<Scope> {
    Some(Scope { session: s.opening, library: s.opening, page: u64::try_from(s.page).ok()?, activation: s.activation })
}

impl BridgePort {
    /// Only after the launcher's exact successful Open reply, off the window event thread.
    pub fn opened(bridge: Bridge) -> Option<Self> {
        let scope = match bridge.scope() {
            Some(s) => Some(port_scope(s)?),
            None => { if bridge.library_version()?.scope.page.is_some() { return None; } None }
        };
        Some(Self {
            bridge,
            scope,
            recovery_scene: None,
            recovery_presented: None,
            frame: None,
            navigation: None,
            presented: None,
            work: Work::Idle,
            history_offer: None,
            library_reply: None,
            page_edit_reply: None,
            failed: false,
            save_warning: None,
            recheck_lift: false,
            #[cfg(test)]
            injected_time: None,
            #[cfg(test)]
            defer_pdf_plan: false,
        })
    }
    fn now(&self) -> i64 {
        #[cfg(test)]
        if let Some(now) = self.injected_time {
            return now;
        }
        now_ms()
    }
    #[cfg(test)]
    pub(crate) fn set_test_time(&mut self, now: i64) {
        self.injected_time = Some(now);
    }
    pub fn into_bridge(self) -> Bridge {
        self.bridge
    }
    fn check_lift(&self, token: Token, stroke: &Stroke) -> Result<(), crate::demo_bitmap::Error> {
        use crate::demo_bitmap::{check_committed_lift, Error};
        let Work::Ink { token: reserved, key, lease: Lease::Asked(false) | Lease::Ready } = self.work else {
            return Err(Error::InvalidStroke);
        };
        let Some((view, tag, FrameState::Ready)) = self.frame else { return Err(Error::InvalidStroke) };
        if self.failed || reserved != token || tag != key.frame || Some(view.scope) != self.scope {
            return Err(Error::InvalidStroke);
        }
        let frame = self.bridge.frame().filter(|f| f.tag == tag).ok_or(Error::InvalidStroke)?;
        if !frame.lift_fits_index(stroke) { return Err(Error::SampleLimit); }
        with_strokes(frame, |base| check_committed_lift(view.width, view.height, view.viewport, base, stroke))
            .ok_or(Error::Allocation)?
    }
    fn available(&self, generation: u64) -> Option<FrameTag> {
        if !matches!(self.work, Work::Idle) { return None; }
        self.presented_frame(generation)
    }
    fn presented_frame(&self, generation: u64) -> Option<FrameTag> {
        let (visible, actual, FrameState::Ready) = self.frame? else {
            return None;
        };
        (!self.failed
            && visible.generation == generation
            && self.presented == Some(actual))
        .then_some(actual)
    }
    fn reading_frame(&self, generation: u64) -> Option<(LibraryKey, FrameTag)> {
        let Work::Library { key, action: false } = self.work else { return None };
        let frame = self.presented_frame(generation)?;
        (self.recovery_scene.is_none() && self.library_reply.is_none()
            && self.bridge.frame()?.tag == frame && key.scope == frame.scope.into())
            .then_some((key, frame))
    }
    fn pdf_frame(&self, generation: u64) -> Result<&nightink::demo_bridge::Frame, &'static str> {
        // A submitted lift/history retires the frame; Work becomes Idle only after proof.
        let tag = self.available(generation).ok_or("Wait for the page to save, then retry")?;
        #[cfg(test)]
        if self.defer_pdf_plan { return Err("Preparing page; try Export PDF again"); }
        self.bridge.frame().filter(|f| f.tag == tag).ok_or("Page changed; retry")
    }
    fn ready_page_frame(&self, wanted: Visible) -> Option<&nightink::demo_bridge::Frame> {
        let (actual, tag, FrameState::Ready) = self.frame? else { return None };
        if self.failed || actual != wanted || self.scope != Some(wanted.scope) { return None; }
        self.bridge.frame().filter(|frame| frame.tag == tag)
    }
    fn retry_reservation(&mut self) {
        if self.failed { return; }
        let Work::InkWaiting { token, frame, read: None } = self.work else { return };
        match self.bridge.try_reserve(frame, token.serial, self.now()) {
            Ok(key) => {
                self.work = Work::Ink { token, key, lease: Lease::Asked(false) };
                if self.presented.is_none() { self.bridge.revoke_presentation(); }
            }
            Err(TryError::Full | TryError::Busy) => {},
            Err(_) => self.failed = true, // keep any finished stroke in Life, never replay it
        }
    }

    fn forget_frame(&mut self) {
        self.revoke_presentation();
        self.frame = None;
        self.navigation = None;
    }
    fn sync_library_scope(&mut self) -> bool {
        let next = match self.bridge.scope() {
            Some(scope) => match port_scope(scope) { Some(s) => Some(s), None => { self.failed = true; return false } },
            None if self.scope.is_none() && self.bridge.library_version().is_some_and(|v| v.scope.page.is_none()) => None,
            None => { self.failed = true; return false },
        };
        if next != self.scope { self.scope = next; self.save_warning = None; self.forget_frame(); }
        true
    }
    fn keep_library_reply(&mut self, reply: LibraryUpdate) {
        self.failed |= matches!(&reply.result, LibraryResult::Uncertain);
        if !self.sync_library_scope() || self.library_reply.is_some() { self.failed = true; }
        self.library_reply = Some(reply);
    }
    fn settle_reply(&mut self, reply: Update) -> Option<Ack> {
        match (self.work, reply) {
            (_, Update::Idle | Update::StaleFrame(_)) => None,
            (Work::PageEdit { key, adopted: false, room, select_all, clipboard }, Update::History(reply, result)) if key == reply => {
                if result == Ok(true) {
                    self.save_warning = None;
                    self.work = Work::PageEdit { key, adopted: true, room, select_all, clipboard };
                    return None;
                }
                let reply = self.bridge.take_page_edit_result();
                self.save_warning = match result {
                    Ok(_) if select_all && reply.selection.is_none() => Some("No ink or pictures to select"),
                    Ok(_) => None,
                    Err(Reject::Editor(nightink::editor::EditError::QueueFull)) if select_all => Some("Selection too large (4,096 items or 8 MiB)"),
                    Err(Reject::Editor(nightink::editor::EditError::StrokeFull)) if select_all => Some("Too many ink samples to select all"),
                    Err(Reject::HistoryNotDrawable) if select_all => Some("Cannot select all: unsupported ink or picture"),
                    Err(Reject::Editor(nightink::editor::EditError::PictureLimit)) if select_all => Some("Cannot select all: picture unavailable"),
                    Err(Reject::Editor(nightink::editor::EditError::StoreUnavailable)) => {
                        self.failed = true;
                        Some(crate::demo_lifecycle::SAVE_UNCONFIRMED)
                    }
                    Err(Reject::Editor(nightink::editor::EditError::QueueFull)) if room => Some(crate::demo_lifecycle::ROOM_FULL),
                    Err(Reject::Editor(nightink::editor::EditError::PageTooLong)) => Some(crate::demo_lifecycle::PAGE_FULL),
                    Err(Reject::Editor(nightink::editor::EditError::QueueFull)) => Some("Edit too large (4,096 items or 8 MiB)"),
                    Err(Reject::Editor(nightink::editor::EditError::PictureLimit)) => Some("Check pictures: 64 or 32 megapixels per page"),
                    Err(_) if room => Some(crate::demo_lifecycle::ROOM_UNSAFE),
                    Err(Reject::HistoryNotDrawable) => Some("Page edit exceeds drawing limits; nothing changed"),
                    Err(_) => Some("Could not apply page edit; nothing changed"),
                };
                self.page_edit_reply = Some(result.map(|_| reply));
                self.work = Work::Idle;
                Some(Ack::FrameRetired)
            }
            (Work::PageEdit { key, adopted: true, .. }, Update::Status(s)) => {
                match s.history.filter(|h| h.key == key).map(|h| h.phase) {
                    Some(SavePhase::Durable) => {
                        self.page_edit_reply = Some(Ok(self.bridge.take_page_edit_result()));
                        self.save_warning = None;
                        self.work = Work::Idle;
                        Some(Ack::FrameRetired)
                    }
                    Some(SavePhase::Pending) => None,
                    _ => {
                        self.failed = true;
                        self.save_warning = Some(crate::demo_lifecycle::SAVE_UNCONFIRMED);
                        None
                    }
                }
            }
            (Work::Library { key, action }, Update::Library(reply)) if key == reply.key => {
                self.keep_library_reply(reply);
                if !self.failed { self.work = Work::Idle; }
                if action { self.forget_frame(); Some(Ack::FrameRetired) } else { None }
            }
            (Work::InkWaiting { token, frame, read: Some(key) }, Update::Library(reply)) if key == reply.key => {
                // A failed/retired read is not a failed save. Keep its exact
                // reply for the list controller. Never substitute a newer frame.
                self.keep_library_reply(reply);
                if !self.failed && self.scope == Some(token.scope) {
                    self.work = Work::InkWaiting { token, frame, read: None };
                    self.retry_reservation();
                } else { self.failed = true; }
                None
            }
            (_, Update::PreparedView(key, result)) => {
                if let Some((_, tag, state)) = &mut self.navigation {
                    if *tag == key { *state = if result.is_ok() { FrameState::Ready } else { FrameState::Rejected }; }
                }
                self.retry_reservation();
                None
            }
            (_, Update::FrameReady(key)) => {
                if let Some((_, actual, state)) = &mut self.frame {
                    if *actual == key {
                        *state = FrameState::Ready;
                    }
                }
                None
            }
            (_, Update::FrameRejected(key, _)) => {
                if let Some((_, actual, state)) = &mut self.frame {
                    if *actual == key {
                        *state = FrameState::Rejected;
                    }
                }
                None
            }
            (
                Work::Ink {
                    token,
                    key,
                    lease: Lease::Asked(retired),
                },
                Update::Reserved(reply, result),
            ) if key == reply => {
                self.work = match (retired, result) {
                    (true, Err(_)) => Work::Idle,
                    (true, Ok(())) => Work::Ink {
                        token,
                        key,
                        lease: Lease::Cancel,
                    },
                    (false, Ok(())) => Work::Ink {
                        token,
                        key,
                        lease: Lease::Ready,
                    },
                    (false, Err(_)) => Work::Ink {
                        token,
                        key,
                        lease: Lease::Denied,
                    },
                };
                None
            }
            (
                Work::Ink {
                    key,
                    lease: Lease::Discarding,
                    ..
                },
                Update::Discarded(reply, Ok(())),
            ) if key == reply => {
                self.forget_frame();
                self.work = Work::Idle;
                Some(Ack::FrameRetired)
            }
            (
                Work::Ink {
                    token,
                    key,
                    lease: Lease::Sent(ticket),
                },
                Update::Ink(r),
            ) if key == r.key => {
                let disposition = match r.phase {
                    SavePhase::Adopted => {
                        self.save_warning = None;
                        self.recheck_lift = true;
                        self.work = Work::Ink {
                            token,
                            key,
                            lease: Lease::Adopted(ticket),
                        };
                        Disposition::Adopted
                    }
                    SavePhase::Rejected(_) => {
                        self.failed = true;
                        Disposition::Rejected
                    }
                    _ => {
                        self.failed = true;
                        Disposition::Uncertain
                    }
                };
                Some(Ack::Offer(ticket, disposition))
            }
            (
                Work::History {
                    key,
                    ticket,
                    adopted: false,
                },
                Update::History(reply, result),
            ) if key == reply => {
                match result {
                    Ok(true) => {
                        self.save_warning = None;
                        self.work = Work::History {
                            key,
                            ticket,
                            adopted: true,
                        };
                        Some(Ack::Offer(ticket, Disposition::Adopted))
                    }
                    Ok(false) => {
                        self.save_warning = match key.direction {
                            Direction::Undo => Some("Nothing to undo on this page"),
                            Direction::Redo => Some("Nothing to redo on this page"),
                            _ => None,
                        };
                        self.work = Work::Idle;
                        Some(Ack::NoChange(ticket))
                    }
                    Err(Reject::Editor(nightink::editor::EditError::HistoryBlocked)) => {
                        self.save_warning = Some(if key.direction == Direction::Undo {
                            "Undo the newer change on the other page before undoing this move"
                        } else {
                            "Redo the earlier change on the other page before redoing this move"
                        });
                        self.work = Work::Idle;
                        Some(Ack::NoChange(ticket))
                    }
                    Err(nightink::demo_bridge::Reject::Editor(nightink::editor::EditError::PictureLimit)) => {
                        self.save_warning = Some("Picture won't fit; check page width, 64 pictures or 32 megapixels per page");
                        self.work = Work::Idle;
                        Some(Ack::NoChange(ticket))
                    }
                    Err(nightink::demo_bridge::Reject::Editor(nightink::editor::EditError::PictureNotSaved)) => {
                        self.save_warning = Some("Picture edit not saved; check disk space and try again");
                        self.work = Work::Idle;
                        Some(Ack::NoChange(ticket))
                    }
                    Err(nightink::demo_bridge::Reject::HistoryNeedsTargetPage) => {
                        self.save_warning = Some("Open the page where the ink would appear; nothing changed");
                        self.work = Work::Idle;
                        Some(Ack::NoChange(ticket))
                    }
                    Err(nightink::demo_bridge::Reject::HistoryNotDrawable) => {
                        self.save_warning = Some(if matches!(key.direction, Direction::SwitchStart(_) | Direction::SetSetup(..) | Direction::Background(_) | Direction::Distance(_)
                            | Direction::SetPaper(_) | Direction::UseForNewPages) {
                            "Paper change would exceed this view's drawing limits; nothing changed"
                        } else { "Undo or redo would exceed this view's drawing limits; nothing changed" });
                        self.work = Work::Idle;
                        Some(Ack::NoChange(ticket))
                    }
                    Err(Reject::Editor(nightink::editor::EditError::SaveBlocked)) => {
                        // The writer refused this transaction before moving either history stack.
                        self.save_warning = Some(if matches!(key.direction, Direction::SwitchStart(_) | Direction::SetSetup(..) | Direction::Background(_) | Direction::Distance(_)
                            | Direction::SetPaper(_) | Direction::UseForNewPages) {
                            "Paper change not saved; nothing changed"
                        } else { "Undo or redo not saved; nothing changed" });
                        self.work = Work::Idle;
                        Some(Ack::NoChange(ticket))
                    }
                    Err(nightink::demo_bridge::Reject::Editor(nightink::editor::EditError::UnsupportedPage)) => {
                        // Editor's history preflight proved no write for an inaccessible target.
                        self.save_warning = Some("Undo or redo target is unavailable; recover its page to try again");
                        self.work = Work::Idle;
                        Some(Ack::NoChange(ticket))
                    }
                    // Do not assume any other failure was a harmless no-op. Retain the intent and owner.
                    Err(_) => {
                        self.failed = true;
                        Some(Ack::Offer(ticket, Disposition::Uncertain))
                    }
                }
            }
            (
                Work::Ink {
                    key,
                    lease: Lease::Adopted(ticket),
                    ..
                },
                Update::Status(s),
            ) => {
                let phase = s.ink.filter(|a| a.key == key).map(|a| a.phase);
                let blocked = s.save.blocked.is_some();
                let ack = self.canonical(ticket, phase, blocked);
                // The first status can race the writer. Ask once more on receipt, rather
                // than leave following whole lifts in RAM until 100 ms maintenance.
                // Status only: never replay an offer, force a barrier or loop on a busy DB.
                if std::mem::take(&mut self.recheck_lift) && phase == Some(SavePhase::Pending) && !blocked {
                    self.try_drain();
                }
                ack
            }
            (
                Work::History {
                    key,
                    ticket,
                    adopted: true,
                },
                Update::Status(s),
            ) => {
                self.sync_library_scope();
                self.canonical(ticket, s.history.filter(|a| a.key == key).map(|a| a.phase), s.save.blocked.is_some())
            }
            (_, _) => {
                self.failed = true;
                match self.work {
                    Work::Ink {
                        lease: Lease::Sent(ticket),
                        ..
                    }
                    | Work::History {
                        ticket,
                        adopted: false,
                        ..
                    } => Some(Ack::Offer(ticket, Disposition::Uncertain)),
                    Work::Ink {
                        lease: Lease::Adopted(ticket),
                        ..
                    }
                    | Work::History {
                        ticket,
                        adopted: true,
                        ..
                    } => Some(Ack::DrainFailed(ticket)),
                    _ => None,
                }
            }
        }
    }
    fn canonical(
        &mut self,
        ticket: Ticket,
        phase: Option<SavePhase>,
        blocked: bool,
    ) -> Option<Ack> {
        match phase {
            Some(SavePhase::Durable) => {
                self.save_warning = None;
                self.work = Work::Idle;
                Some(Ack::Durable(ticket))
            }
            Some(SavePhase::Pending | SavePhase::Adopted) => {
                self.save_warning =
                    blocked.then_some("Save delayed. Retrying… Keep Davaat open.");
                None
            }
            _ => {
                self.failed = true;
                self.save_warning = (phase == Some(SavePhase::Refused)).then_some(SAVE_REFUSED);
                Some(Ack::DrainFailed(ticket))
            }
        }
    }
}

impl Port for BridgePort {
    fn failed(&self) -> bool { self.failed }
    fn scroll_frame(&self) -> Option<&nightink::demo_bridge::Frame> {
        let frame = self.bridge.frame()?;
        (port_scope(frame.tag.scope)? == self.scope?).then_some(frame)
    }
    fn ink_basis(&self) -> Option<InkBasis> {
        if self.failed || !matches!(self.work, Work::Ink { .. } | Work::InkWaiting { .. } | Work::Idle) { return None; }
        let tag = self.bridge.frame()?.tag;
        let scope = self.scope?;
        if port_scope(tag.scope) != Some(scope) { return None; }
        Some(InkBasis { scope, view: tag.spec, revision: self.bridge.library_version()?.revision })
    }
    fn opening_typography(&self) -> Option<&str> { self.bridge.opening_typography() }
    fn remember_typography_on_close(&mut self, style: String) { self.bridge.remember_typography_on_close(style); }
    fn laser_style(&self) -> nightink::demo_presets::LaserStyle { self.bridge.opening_laser() }
    fn remember_laser_on_close(&mut self, style: nightink::demo_presets::LaserStyle) {
        self.bridge.remember_laser_on_close(style);
    }
    fn whole_eraser(&self) -> bool {
        self.bridge.library_version().is_none_or(|v| v.whole_eraser)
    }
    fn remember_eraser_on_close(&mut self, whole: bool) {
        self.bridge.remember_eraser_on_close(whole);
    }
    fn visible_frame(&self, view: Visible) -> Option<&nightink::demo_bridge::Frame> {
        self.ready_page_frame(view)
    }
    fn reservation_ready(&self, token: Token) -> bool {
        matches!(self.work, Work::Ink { token: current, lease: Lease::Ready, .. } if current == token)
    }
    fn try_begin_contact(&mut self, token: Token, generation: u64) -> bool {
        if Some(token.scope) != self.scope {
            return false;
        }
        if let Some((key, frame)) = self.reading_frame(generation) {
            self.work = Work::InkWaiting { token, frame, read: Some(key) };
            return true;
        }
        let Some(frame) = self.available(generation) else {
            return false;
        };
        match self.bridge.try_reserve(frame, token.serial, self.now()) {
            Ok(key) => {
                self.work = Work::Ink {
                    token,
                    key,
                    lease: Lease::Asked(false),
                };
                true
            }
            Err(TryError::Full) if self.bridge.preparing_view() => {
                // The old exact view is still authorized. Keep native samples immediately;
                // reserve as soon as the speculative reply drains, even if Up arrived first.
                self.work = Work::InkWaiting { token, frame, read: None };
                true
            }
            Err(TryError::Full | TryError::Busy | TryError::ContactActive | TryError::Stale) => {
                false
            }
            Err(_) => {
                self.failed = true;
                false
            }
        }
    }
    fn retire_contact(&mut self, target: Token) {
        if let Work::InkWaiting { token, read, .. } = self.work {
            if token != target { return; }
            // Cancellation releases only the contact, not the intervening read.
            self.work = read.map_or(Work::Idle, |key| Work::Library { key, action: false });
            if self.presented.is_none() { self.bridge.revoke_presentation(); }
        }
        if let Work::Ink { token, key, lease } = self.work {
            if token != target {
                return;
            }
            self.work = match lease {
                Lease::Asked(_) => Work::Ink {
                    token,
                    key,
                    lease: Lease::Asked(true),
                },
                Lease::Ready => Work::Ink {
                    token,
                    key,
                    lease: Lease::Cancel,
                },
                Lease::Denied => Work::Idle,
                _ => self.work, // Cannot discard a published/adopted whole edit as a preview.
            };
        }
    }
    fn stage_history(&mut self, token: Token, generation: u64) -> bool {
        if Some(token.scope) != self.scope || self.history_offer.is_some() {
            return false;
        }
        let Some(frame) = self.available(generation) else {
            return false;
        };
        self.history_offer = Some((token, frame));
        true
    }
    fn cancel_history(&mut self, token: Token) {
        if self.history_offer.is_some_and(|(t, _)| t == token) {
            self.history_offer = None;
        }
    }
    fn commit_presentation(&mut self, painted: crate::demo_lifecycle::PaintTag) -> bool {
        if let Some((tag, proof)) = self.recovery_scene {
            if self.failed || tag != painted || !matches!(self.work, Work::Idle) || self.bridge.mark_recovery_presented(proof).is_err() { return false; }
            self.recovery_presented = Some((tag, proof));
            return true;
        }
        let Some((visible, tag, FrameState::Ready)) = self.frame else {
            return false;
        };
        if self.failed || visible.generation != painted.generation {
            return false;
        }
        if self.bridge.mark_presented(tag).is_err() {
            return false;
        }
        self.presented = Some(tag);
        true
    }
    fn revoke_presentation(&mut self) {
        self.recovery_scene = None;
        self.recovery_presented = None;
        self.presented = None;
        self.history_offer = None;
        // Preview/Up may revoke the front before an outstanding view or list reply drains. The
        // already-admitted Down alone owns this bridge proof until it reserves or cancels.
        if !matches!(self.work, Work::InkWaiting { .. }) { self.bridge.revoke_presentation(); }
    }
    fn library_action_in_flight(&self) -> bool {
        !self.failed && matches!(self.work, Work::Library { action: true, .. })
    }
    fn save_in_flight(&self) -> Option<crate::demo_lifecycle::SaveId> {
        use crate::demo_lifecycle::SaveId;
        match self.work {
            Work::Library { key, action: true } => Some(SaveId::Library(key.id)),
            Work::PageEdit { key, select_all: false, clipboard: false, .. } => Some(SaveId::Page(key.serial)),
            Work::History { ticket, .. } => Some(SaveId::Edit(ticket.token.serial)),
            _ => None,
        }
    }
    fn owner_needs_settlement(&self) -> bool {
        self.failed || !matches!(self.work, Work::Idle)
    }

    fn try_submit(&mut self, ticket: Ticket, edit: &Edit) -> Submit {
        self.try_submit_drawing(ticket, edit, None)
    }

    fn try_submit_drawing(&mut self, ticket: Ticket, edit: &Edit, form: Option<nightink::model::ShapeForm>) -> Submit {
        if Some(ticket.token.scope) != self.scope {
            return Submit::Rejected;
        }
        match (edit, self.work) {
            (Edit::Ink(_), Work::InkWaiting { token, .. }) if token == ticket.token => {
                if self.failed { Submit::Rejected } else { Submit::Full }
            }
            (
                Edit::Ink(stroke),
                Work::Ink {
                    token,
                    key,
                    mut lease,
                },
            ) if token == ticket.token => {
                if self.failed {
                    return Submit::Rejected;
                }
                if matches!(lease, Lease::Asked(false) | Lease::Ready) && !valid_stroke(stroke) {
                    self.retire_contact(token);
                    return Submit::Rejected;
                }
                match lease {
                    Lease::Asked(false) => return Submit::Full, // same whole stroke stays with Life
                    Lease::Denied => {
                        self.work = Work::Idle;
                        return Submit::Rejected;
                    }
                    Lease::Ready => {
                        if let Err(why) = self.check_lift(token, stroke) {
                            self.retire_contact(token);
                            return Submit::InkNotDrawable(why);
                        }
                        if self
                            .bridge
                            .publish_drawing(key, Arc::new(stroke.clone()), form)
                            .is_err()
                        {
                            self.failed = true;
                            return Submit::Rejected; // Life still owns the original; no second publication.
                        }
                        lease = Lease::Published(ticket);
                        self.work = Work::Ink { token, key, lease };
                    }
                    Lease::Published(old) if old == ticket => {}
                    _ => return Submit::Rejected,
                }
                match self.bridge.try_adopt(self.now()) {
                    Ok(()) => {
                        self.work = Work::Ink {
                            token,
                            key,
                            lease: Lease::Sent(ticket),
                        };
                        self.forget_frame();
                        Submit::Queued
                    }
                    Err(TryError::Full | TryError::Busy) => Submit::Full, // only retry scheduling, never publish twice
                    Err(_) => {
                        self.failed = true;
                        Submit::Rejected
                    }
                }
            }
            (Edit::History(_) | Edit::Paste(_), Work::Idle) if !self.failed => {
                let Some((token, tag)) = self.history_offer else {
                    return Submit::Rejected;
                };
                if token != ticket.token || self.presented != Some(tag) {
                    return Submit::Rejected;
                }
                let sent = match edit {
                    Edit::Paste(picture) => self.bridge.try_paste(picture.clone(), self.now()),
                    Edit::History(action) => {
                        let dir = match action {
                            History::SetPageDate { before, after } => Direction::SetPageDate { before: *before, after: *after },
                            History::Undo => Direction::Undo,
                            History::Redo => Direction::Redo,
                            History::CyclePaper => Direction::CyclePaper,
                            History::CycleSpacing => Direction::CycleSpacing,
                            History::SwitchStart(dpi) => Direction::SwitchStart(*dpi),
                            History::SetSetup(choice, dpi) => Direction::SetSetup(*choice, *dpi),
                            History::SetPaper(choice) => Direction::SetPaper(*choice),
                            History::Background(rgb) => Direction::Background(*rgb),
                            History::Distance(mm10) => Direction::Distance(*mm10),
                            History::UseForNewPages => Direction::UseForNewPages,
                        };
                        self.bridge.try_history_checked(dir, self.now(), admit_history_frame)
                    }
                    Edit::Ink(_) => unreachable!(),
                };
                match sent {
                    Ok(key) => {
                        self.work = Work::History {
                            ticket,
                            key,
                            adopted: false,
                        };
                        self.forget_frame();
                        Submit::Queued
                    }
                    Err(TryError::Busy | TryError::Full) => Submit::Full,
                    Err(TryError::Stale) => {
                        self.forget_frame();
                        Submit::Rejected
                    }
                    Err(_) => {
                        self.history_offer = None;
                        self.failed = true;
                        Submit::Rejected
                    }
                }
            }
            _ => Submit::Rejected,
        }
    }
    fn try_drain(&mut self) {
        let now = self.now();
        self.bridge.drive(now, false);
        if self.failed {
            return;
        }
        match self.work {
            Work::InkWaiting { .. } => self.retry_reservation(),
            Work::Ink {
                token,
                key,
                lease: Lease::Cancel,
            } => match self.bridge.try_cancel(now) {
                Ok(()) => {
                    self.work = Work::Ink {
                        token,
                        key,
                        lease: Lease::Discarding,
                    };
                }
                Err(TryError::Busy | TryError::Full) => {}
                Err(_) => self.failed = true,
            },
            Work::Ink {
                lease: Lease::Adopted(_),
                ..
            }
            | Work::PageEdit { adopted: true, .. }
            | Work::History { adopted: true, .. } => match self.bridge.try_status(now) {
                Ok(()) | Err(TryError::Busy | TryError::Full) => {}
                Err(_) => self.failed = true,
            },
            _ => {}
        }
    }
    fn try_ack(&mut self) -> Option<Ack> {
        let update = self.bridge.poll();
        self.settle_reply(update)
    }
}

// Only the desktop pump needs a wake lane. A late/duplicate wake must not accidentally
// consume an ink, library or close reply outside the normal lifecycle dispatch.
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) trait NavigationReplies {
    fn set_navigation_wake(&self, wake: impl Fn() + Send + Sync + 'static);
    fn poll_navigation(&mut self) -> bool;
    fn draft_base_pending(&mut self, view: Visible) -> bool;
}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
impl NavigationReplies for BridgePort {
    fn set_navigation_wake(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.bridge.set_navigation_wake(wake);
    }

    fn draft_base_pending(&mut self, view: Visible) -> bool {
        // While saving, the normal refresh can still show the held lift.
        if self.owner_needs_settlement() { return false; }
        if let Some((current, _, state)) = self.frame {
            if current == view && state != FrameState::Wanted { return state == FrameState::Sent; }
        }
        // Missing or not yet sent. No ready stroke list is built or rasterized here.
        matches!(self.try_snapshot(view, |_, _| ()), Snapshot::Pending)
    }

    fn poll_navigation(&mut self) -> bool {
        if !matches!(self.work, Work::Idle) || !self.bridge.preparing_view() { return false; }
        let update = self.bridge.poll();
        let prepared = matches!(update, Update::PreparedView(..));
        self.settle_reply(update);
        prepared
    }
}

// After a save, request the new base for the next pen stroke without spending
// a raster slot. Normal pump preflight checks the reply; only refresh draws.
#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) fn pen_frame_due<P: DesktopPort + NavigationReplies>(
    life: &mut crate::demo_lifecycle::Life<P>, size: Option<(u32, u32)>, due: bool,
) -> bool {
    if life.is_current() || !matches!(life.bound(), Some(crate::demo_lifecycle::Device::Pen { .. }))
        || life.editing_overlay() || life.preview().is_none() { return due; }
    let (Some((width, height)), Some(scope), Some(generation)) = (size, life.scope(), life.desired()) else { return due };
    let view = Visible { scope, generation, viewport: life.viewport(), width, height };
    !life.transport().draft_base_pending(view) && due
}

impl DesktopPort for BridgePort {
    fn lasso(&self, generation: u64, path: &[(f32, f32)]) -> Result<Option<crate::demo_view::Selection>, TryError> {
        // A late side-button press can still be retiring the original ink reservation.
        let (view, _, FrameState::Ready) = self.frame.ok_or(TryError::NotReady)? else { return Err(TryError::NotReady) };
        if view.generation != generation { return Err(TryError::Stale); }
        Ok(self.ready_page_frame(view).ok_or(TryError::Stale)?.lasso(path))
    }
    fn paste_view(&self, generation: u64) -> Option<nightink::model::Rect> {
        let view = self.available(generation)?.spec;
        let a = view.viewport.to_page(0., 0.).ok()?;
        let b = view.viewport.to_page(view.width.into(), view.height.into()).ok()?;
        Some(nightink::model::Rect::new(a, b))
    }
    fn try_page_edit(&mut self, generation: u64, edit: nightink::page_edit::PageEdit) -> Result<(), TryError> {
        self.available(generation).ok_or(TryError::NotReady)?;
        if self.history_offer.is_some() || self.library_reply.is_some() { return Err(TryError::Busy); }
        let room = matches!(edit, nightink::page_edit::PageEdit::Room(_));
        let select_all = matches!(edit, nightink::page_edit::PageEdit::SelectAll);
        // Copy and Cut only stage the internal clipboard; source removal
        // is part of a later successful paste, never this read.
        let clipboard = matches!(edit, nightink::page_edit::PageEdit::Remember { .. } | nightink::page_edit::PageEdit::Cut { .. });
        let key = self.bridge.try_page_edit(edit, self.now(), admit_history_frame)?;
        self.page_edit_reply = None;
        self.work = Work::PageEdit { key, adopted: false, room, select_all, clipboard };
        self.forget_frame();
        Ok(())
    }
    fn take_page_edit_reply(&mut self) -> Option<Result<nightink::demo_bridge::PageEditResult, Reject>> {
        self.page_edit_reply.take()
    }
    fn scope(&self) -> Option<Scope> {
        self.scope
    }
    fn stage_recovery_presentation(&mut self, tag: crate::demo_lifecycle::PaintTag, proof: RecoveryProof) -> bool {
        if self.failed || !matches!(self.work, Work::Idle) || self.library_reply.is_some() { return false; }
        self.forget_frame(); // A control-only scene never inherits any earlier ink/history proof.
        self.recovery_scene = Some((tag, proof));
        true
    }
    fn try_recovery_action(&mut self, tag: crate::demo_lifecycle::PaintTag, proof: RecoveryProof, action: LibraryAction) -> Result<(), TryError> {
        if self.failed || !matches!(self.work, Work::Idle) || self.library_reply.is_some()
            || self.recovery_presented != Some((tag, proof)) { return Err(TryError::Stale); }
        let result = self.bridge.try_recovery_action(proof, action, self.now());
        self.forget_frame();
        let key = result?;
        self.save_warning = None;
        self.work = Work::Library { key, action: true };
        Ok(())
    }
    fn last_writing(&self, generation: u64) -> Result<Option<(f32, f32)>, TryError> {
        let tag = self.available(generation).ok_or(TryError::NotReady)?;
        let frame = self.bridge.frame().filter(|f| f.tag == tag).ok_or(TryError::Stale)?;
        Ok(frame.last_writing())
    }
    fn remember_on_close(&mut self, scope: Scope, view: crate::demo_view::Viewport) {
        if self.scope == Some(scope) { self.bridge.remember_on_close(view); }
    }
    fn library_version(&self) -> Option<&LibraryVersion> { self.bridge.library_version() }
    fn try_find(&mut self, revision: u64, query: nightink::library::FindQuery, window: nightink::library::NameWindow) -> Result<LibraryKey, TryError> {
        if self.failed || !matches!(self.work, Work::Idle) || self.library_reply.is_some() { return Err(TryError::Busy); }
        if self.recovery_scene.is_some() || self.scope.is_none() { return Err(TryError::NotReady); }
        let key = self.bridge.try_find(revision, query, window, self.now())?;
        self.work = Work::Library { key, action: false };
        Ok(key)
    }
    fn try_library_query(&mut self, revision: u64, query: LibraryQuery) -> Result<LibraryKey, TryError> {
        if self.failed || !matches!(self.work, Work::Idle) || self.library_reply.is_some() { return Err(TryError::Busy); }
        let key = self.bridge.try_library_query(revision, query, self.now())?;
        if self.recovery_scene.is_some() || self.scope.is_none() { self.forget_frame(); }
        self.work = Work::Library { key, action: false };
        Ok(key)
    }
    fn try_library_action(&mut self, revision: u64, generation: u64, action: LibraryAction) -> Result<(), TryError> {
        if self.library_reply.is_some() { return Err(TryError::Busy); }
        let tag = self.available(generation).ok_or(TryError::NotReady)?;
        let key = self.bridge.try_library_action(revision, tag, action, self.now())?;
        self.save_warning = None;
        self.work = Work::Library { key, action: true };
        self.forget_frame();
        Ok(())
    }
    fn take_library_reply(&mut self) -> Option<LibraryUpdate> { self.library_reply.take() }
    fn has_unverified_ink(&self) -> bool {
        self.bridge.held_ink().is_some()
    }
    fn save_warning(&self) -> Option<&'static str> {
        // An older no-op hint must not hide a new failure.
        if self.failed && self.save_warning != Some(SAVE_REFUSED) {
            return Some(crate::demo_lifecycle::SAVE_UNCONFIRMED);
        }
        self.save_warning
    }
    fn try_unverified<R>(
        &self,
        wanted: Visible,
        lift: Option<&Stroke>,
        consume: impl FnOnce(&[&Stroke], &Stroke) -> R,
    ) -> Option<R> {
        if self.failed || Some(wanted.scope) != self.scope {
            return None;
        }
        // Once durable, the old base lacks the stroke just saved. A later live draft
        // cannot fill that gap: retain the bitmap until its replacement arrives.
        if !matches!(self.work, Work::Ink { .. } | Work::InkWaiting { .. }) { return None; }
        let overlay = lift
            .or_else(|| self.bridge.held_ink().map(|(_, whole)| whole))
            .filter(|stroke| valid_stroke(stroke))?;
        let scope = self.bridge.scope()?;
        let frame = self.bridge.frame().filter(|f| {
            f.tag.scope == scope
                && f.tag.spec
                    == ViewSpec {
                        viewport: wanted.viewport,
                        width: wanted.width,
                        height: wanted.height,
                    }
        })?;
        with_strokes(frame, |strokes| consume(strokes, overlay))
    }
    fn presented_page_name(&self, generation: u64) -> Option<&str> {
        let tag = self.presented_frame(generation)?;
        Some(self.bridge.frame().filter(|f| f.tag == tag)?.page_name())
    }
    fn overview_scope(&self, generation: u64) -> Option<Scope> {
        let tag = self.available(generation)?;
        let frame = self.bridge.frame().filter(|f| f.tag == tag)?;
        port_scope(frame.tag.scope)
    }
    fn overview(&self, generation: u64) -> Option<Result<crate::demo_view::SheetMap, &'static str>> {
        let tag = self.available(generation)?;
        self.bridge.frame().filter(|f| f.tag == tag)?.overview()
    }
    fn pdf_page(&self, generation: u64) -> Result<(String, Arc<nightink::export_layout::ExportPlan>), &'static str> {
        self.pdf_frame(generation)?.pdf_page()
    }
    fn pdf_document(&self, generation: u64) -> Result<(String, nightink::export_layout::ExportDocument), &'static str> {
        self.pdf_frame(generation)?.pdf_document()
    }
    fn pdf_collection(&mut self, generation: u64, root: nightink::demo_bridge::PdfTarget) -> Result<nightink::demo_bridge::PdfCollection, &'static str> {
        let tag = self.available(generation).ok_or("Wait for the page to save, then retry")?;
        self.bridge.try_pdf_target(tag, root, self.now()).map_err(|_| "Wait for the page to save, then retry")
    }
    fn images(&self, navigating: bool) -> &[nightink::image_asset::PlacedImage] {
        let frame = if navigating { self.bridge.prepared_view() } else { self.bridge.frame() };
        frame.map_or(&[], |f| &f.images)
    }
    fn paper(&self) -> nightink::model::Look {
        self.bridge.frame().map(|frame| frame.paper).unwrap_or_default()
    }
    fn page_guides(&self, wanted: Visible) -> Option<&PageGuides> {
        self.ready_page_frame(wanted)?.page_guides()
    }
    fn try_navigation<R>(&mut self, visible: Visible, consume: impl FnOnce(&[&Stroke], Option<&PageGuides>) -> R) -> Snapshot<R> {
        let Some((old, keep, FrameState::Ready)) = self.frame else { return Snapshot::Rejected };
        if self.failed || old.scope != visible.scope || (old.width, old.height) != (visible.width, visible.height)
            || self.presented != Some(keep) || !matches!(self.work, Work::Idle)
        { return Snapshot::Rejected; }
        if !self.navigation.is_some_and(|(wanted, _, _)| wanted == visible) {
            let spec = ViewSpec { viewport: visible.viewport, width: visible.width, height: visible.height };
            match self.bridge.try_prepare_view(keep, spec, self.now()) {
                Ok(tag) => self.navigation = Some((visible, tag, FrameState::Sent)),
                Err(TryError::Full | TryError::Busy) => return Snapshot::Pending,
                Err(_) => return Snapshot::Rejected,
            }
        }
        match self.navigation {
            Some((_, tag, FrameState::Ready)) => self.bridge.prepared_view().filter(|frame| frame.tag == tag)
                .and_then(|frame| with_strokes(frame, |ink| consume(ink, frame.page_guides())))
                .map_or(Snapshot::Rejected, Snapshot::Ready),
            Some((_, _, FrameState::Sent)) => Snapshot::Pending,
            _ => Snapshot::Rejected,
        }
    }

    fn adopt_navigation(&mut self, visible: Visible) -> bool {
        let Some((wanted, tag, FrameState::Ready)) = self.navigation.take() else { return false };
        let Some(keep) = self.presented else { return false };
        if wanted != visible || !matches!(self.work, Work::Idle)
            || self.bridge.adopt_prepared_view(keep, tag).is_err()
        { return false; }
        self.revoke_presentation();
        self.frame = Some((visible, tag, FrameState::Ready));
        true
    }

    fn cancel_navigation(&mut self) { self.navigation = None; }

    fn try_snapshot<R>(
        &mut self,
        wanted: Visible,
        consume: impl FnOnce(Visible, &[&Stroke]) -> R,
    ) -> Snapshot<R> {
        if self.failed || Some(wanted.scope) != self.scope {
            self.revoke_presentation();
            return Snapshot::Rejected;
        }
        if !self.frame.is_some_and(|(v, _, _)| v == wanted) {
            self.revoke_presentation();
            if !matches!(self.work, Work::Idle) {
                return Snapshot::Pending;
            }
            let spec = ViewSpec {
                viewport: wanted.viewport,
                width: wanted.width,
                height: wanted.height,
            };
            match self.bridge.want_view(spec) {
                Ok(tag) => self.frame = Some((wanted, tag, FrameState::Wanted)),
                Err(TryError::Busy | TryError::Full | TryError::ContactActive) => {
                    return Snapshot::Pending
                }
                Err(_) => {
                    self.frame = None;
                    return Snapshot::Rejected;
                }
            }
        }
        let Some((actual, tag, state)) = self.frame else {
            return Snapshot::Rejected;
        };
        match state {
            FrameState::Wanted => {
                match self.bridge.try_snapshot(self.now()) {
                    Ok(()) => self.frame = Some((actual, tag, FrameState::Sent)),
                    Err(TryError::Busy | TryError::Full) => {}
                    Err(_) => {
                        self.frame = Some((actual, tag, FrameState::Rejected));
                        return Snapshot::Rejected;
                    }
                }
                Snapshot::Pending
            }
            FrameState::Sent => Snapshot::Pending,
            FrameState::Rejected => Snapshot::Rejected,
            FrameState::Ready => {
                let Some(f) = self.bridge.frame().filter(|f| f.tag == tag) else {
                    return Snapshot::Rejected;
                };
                with_strokes(f, |strokes| consume(actual, strokes))
                    .map_or(Snapshot::Rejected, Snapshot::Ready)
            }
        }
    }
}

// An enabled, named heading is printable even on a page without items.
// This hint must not change writing bounds or the owner content predicate.
pub(crate) fn picture_content(frame: &nightink::demo_bridge::Frame) -> bool {
    frame.has_content() || frame.heading().is_some_and(|h| h.export && !h.name.trim().is_empty())
}

fn admit_history_frame(frame: &nightink::demo_bridge::Frame) -> bool {
    let spec = frame.tag.spec;
    with_strokes(frame, |strokes| crate::demo_bitmap::check_committed_frame(spec.width, spec.height, spec.viewport, strokes))
        .is_some_and(|result| result.is_ok())
}

pub(crate) fn with_strokes<R>(
    f: &nightink::demo_bridge::Frame,
    consume: impl FnOnce(&[&Stroke]) -> R,
) -> Option<R> {
    if f.samples > Visible::SAMPLE_LIMIT || f.ink.len() > Visible::STROKE_LIMIT {
        return None;
    }
    let mut strokes = Vec::new();
    strokes.try_reserve_exact(f.ink.len()).ok()?;
    strokes.extend(f.ink.iter().map(|ink| ink.stroke()));
    Some(consume(&strokes))
}

/// The launcher additionally checks the collected Supervisor result. This receipt alone is not clean.
pub fn is_clean_quit(update: &Update) -> bool {
    matches!(update, Update::Quit(Quit::Clean))
}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
mod custody {
    use super::{ContactKey, Edit, Stroke, Ticket};
    use crate::demo_lifecycle::{Hold, Pending, MAX_ACCEPTED};
    use nightink::demo_bridge::{Custody, OwnerExit};

    /// Evidence actually collected at shutdown. Accepted ticket numbers do not provide payloads;
    /// a failed join or missing HWND result cannot be inferred from what another lane returned.
    #[derive(Default)]
    pub(crate) struct FrontCustody {
        pending: Option<Pending>,
        waiting: Vec<Pending>,
        accepted: [Option<Ticket>; MAX_ACCEPTED],
        unpublished: Option<(ContactKey, Stroke)>,
        incomplete_cancelled: bool,
        no_window_report: bool,
        loss: Option<(usize, crate::demo_lifecycle::Loss, Option<crate::demo_lifecycle::Notice>)>,
    }

    impl FrontCustody {
        pub(crate) fn from_owner<P: crate::demo_lifecycle::Port>(
            owner: crate::demo_lifecycle::Owner<P>,
        ) -> (P, Self) {
            let cancelled = owner.incomplete_cancelled();
            let loss = owner.unacknowledged();
            let (port, pending, accepted, waiting) = owner.hand_to_owner();
            let mut front = Self::from_window(pending, accepted, cancelled, waiting);
            front.loss = loss;
            (port, front)
        }

        #[cfg(test)]
        pub(crate) fn waiting_lifts(&self) -> &[Pending] { &self.waiting }

        pub(crate) fn report(&self, owner: Option<&OwnerExit>, mut say: impl FnMut(&str)) {
            self.describe(owner, |line| say(line));
            let Some((count, evidence, refusal)) = self.loss else { return };
            let lower = if count == usize::MAX { "at least " } else { "" };
            say(&format!("Unacknowledged ink loss: {lower}{count}. This is a count, not proof of recovery."));
            if evidence == crate::demo_lifecycle::Loss::PenEvidence {
                say("Pen input could not be verified.");
            }
            match refusal {
                Some(crate::demo_lifecycle::Notice::RasterLimit) => say("A stroke was refused: too much ink here."),
                Some(crate::demo_lifecycle::Notice::RasterUnverified) => say("A stroke was refused: could not check it."),
                _ => {}
            }
        }

        pub(crate) fn from_window(
            pending: Option<Pending>,
            accepted: [Option<Ticket>; MAX_ACCEPTED],
            incomplete_cancelled: bool,
            waiting: Vec<Pending>,
        ) -> Self {
            Self {
                pending,
                waiting,
                accepted,
                incomplete_cancelled,
                ..Self::default()
            }
        }
        pub(crate) fn without_window_report() -> Self {
            Self {
                no_window_report: true,
                ..Self::default()
            }
        }
        pub(crate) fn observe_unpublished(&mut self, evidence: Option<(ContactKey, &Stroke)>) {
            if self.unpublished.is_none() {
                self.unpublished = evidence.map(|(key, whole)| (key, whole.clone()));
            }
        }
        pub(crate) fn has_unpublished(&self) -> bool {
            self.unpublished.is_some()
        }

        /// Nonclean console wording describes positive evidence by lane and never asserts that
        /// a complete transfer or save happened. No library details or payloads are printed.
        pub(crate) fn describe(
            &self,
            owner: Option<&OwnerExit>,
            mut say: impl FnMut(&'static str),
        ) {
            say("NOT a clean close. Not all custody or save outcomes are confirmed.");
            if self.incomplete_cancelled {
                say(
                    "An incomplete contact was cancelled; its preview was not saved or handed off.",
                );
            }
            if self.no_window_report {
                say("The window did not return a custody report; window-side custody is unconfirmed.");
            }
            let mut rejected = false;
            if let Some(pending) = &self.pending {
                match pending.edit {
                    Edit::Ink(_) if pending.hold == Hold::Rejected => rejected = true,
                    Edit::Ink(_) => {
                        say("A whole completed stroke from the window remains in memory.")
                    }
                    Edit::History(_) | Edit::Paste(_) => {
                        say("A pending history request from the window remains in memory.")
                    }
                }
                if matches!(pending.hold, Hold::InFlight | Hold::Uncertain) {
                    say("The pending request's adoption is unconfirmed; do not replay it.");
                }
            }
            if rejected || self.waiting.iter().any(|p| p.hold == Hold::Rejected) {
                say("Rejected ink data remains in memory; do not replay it.");
            }
            if self.waiting.iter().any(|p| p.hold != Hold::Rejected) {
                say("Completed pen strokes are waiting in window memory; they were not offered or saved.");
            }
            if self.unpublished.is_some() {
                say("The window kept a whole unpublished stroke in memory; it was not offered to the editor.");
            }
            if self.accepted.iter().any(Option::is_some) {
                say("The window returned acceptance tickets, not payloads or proof of saving.");
            }
            let contact = match owner {
                Some(OwnerExit::Live { contact, .. }) => {
                    say("The original editor was collected. Its presence does not verify its edits.");
                    contact.as_ref()
                }
                Some(OwnerExit::Closed {
                    recovery, contact, ..
                }) => {
                    if !recovery.clean() {
                        say("The editor returned an unsettled recovery record; it does not account for all lanes.");
                    } else {
                        say("The editor returned a close record, but the complete close was not verified.");
                    }
                    contact.as_ref()
                }
                Some(OwnerExit::OpenFailed(_)) => {
                    say("The editor reported an open failure; no live editor was returned.");
                    None
                }
                None => {
                    say("No owner result was collected; owner-side custody is unconfirmed.");
                    None
                }
            };
            if let Some(contact) = contact {
                if contact.whole().is_some() {
                    say(
                        "The owner returned a whole stroke in memory; this does not verify a save.",
                    );
                } else {
                    say("The owner returned contact metadata without a whole stroke in that record.");
                }
                if contact.custody == Custody::Uncertain {
                    say("The returned contact's adoption is uncertain; do not replay it.");
                }
            }
        }
    }
}

#[cfg(any(test, all(windows, feature = "nightink_demo")))]
pub(crate) use custody::FrontCustody;

#[cfg(test)]
mod admission_tests {
    use nightink::demo_bridge::PdfTarget;
    use super::*;
    use crate::demo_bitmap::Renderer;
    use crate::demo_lifecycle::PaintTag;
    use crate::demo_view::Viewport;
    use crate::ink::{mm_to_pt, Sample};
    use nightink::editor::{CloseOutcome, Editor};
    use nightink::sqlite::Db;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!("nightink-admission-{}-{}",
                std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir(&root).unwrap();
            Self(root)
        }
        fn path(&self) -> PathBuf { self.0.join("demo.db") }
    }
    impl Drop for Temp {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    fn wait<T>(mut step: impl FnMut() -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(result) = step() { return result; }
            assert!(Instant::now() < until, "admission fixture transport deadline");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    fn open(path: &Path) -> (BridgePort, nightink::demo_bridge::Supervisor) {
        let (mut bridge, owner) = nightink::demo_bridge::launch(path.to_owned(), 0).unwrap();
        assert!(matches!(wait(|| match bridge.poll() { Update::Idle => None, update => Some(update) }), Update::Open(Ok(_))));
        let mut port = BridgePort::opened(bridge).unwrap();
        port.set_test_time(1);
        (port, owner)
    }
    fn close(port: BridgePort, owner: nightink::demo_bridge::Supervisor) {
        let mut bridge = port.into_bridge();
        bridge.try_close(12_000).unwrap();
        assert!(matches!(wait(|| match bridge.poll() { Update::Idle => None, update => Some(update) }), Update::Quit(Quit::Clean)));
        assert!(matches!(owner.join().unwrap(), nightink::demo_bridge::OwnerExit::Closed { recovery, contact: None, .. } if recovery.clean()));
    }
    fn mark(xs: impl IntoIterator<Item = f32>) -> Stroke {
        Stroke { highlighter: true, color: [250, 230, 15], width_pt: mm_to_pt(50.0),
            samples: xs.into_iter().map(|x| Sample { x, y: 150.0, p: 0.5 }).collect() }
    }
    fn ticket(port: &BridgePort, serial: u64) -> Ticket {
        Ticket { token: Token { scope: port.scope().unwrap(), serial }, attempt: 1 }
    }
    fn ack(port: &mut BridgePort) -> Ack {
        wait(|| { port.try_drain(); port.try_ack() })
    }
    fn frame(port: &mut BridgePort, generation: u64, width: u32) -> (PaintTag, usize, Vec<u8>) {
        let visible = Visible { scope: port.scope().unwrap(), generation,
            viewport: Viewport::new(4.0 / 3.0, 0.0).unwrap(), width, height: 400 };
        let (count, pixels) = wait(|| {
            port.try_ack();
            match port.try_snapshot(visible, |v, ink| {
                let mut renderer = Renderer::default();
                renderer.render(v.width, v.height, v.viewport, ink, None).unwrap();
                (ink.len(), renderer.front().unwrap().bytes().to_vec())
            }) {
                Snapshot::Ready(result) => Some(result), Snapshot::Pending => None,
                Snapshot::Rejected => panic!("expected drawable base"),
            }
        });
        (PaintTag { generation, raster: generation }, count, pixels)
    }
    fn offer_history(port: &mut BridgePort, paint: PaintTag, ticket: Ticket, direction: History) -> Ack {
        assert!(port.stage_history(ticket.token, paint.generation));
        assert_eq!(port.try_submit(ticket, &Edit::History(direction)), Submit::Queued);
        assert_eq!(port.try_submit(ticket, &Edit::History(direction)), Submit::Rejected);
        ack(port)
    }

    fn present_heading(life: &mut crate::demo_lifecycle::Life<BridgePort>) -> Visible {
        let g = crate::demo_ui::Geometry::new(crate::demo_ui::Metrics::new(96), 1136, 800).unwrap();
        present_at(life, g)
    }

    fn present_at(life: &mut crate::demo_lifecycle::Life<BridgePort>, g: crate::demo_ui::Geometry) -> Visible {
        use crate::demo_lifecycle::{After, Before, PaintProbe, ReceiptAction};
        let view = Visible { scope: life.scope().unwrap(), generation: life.desired().unwrap(), viewport: life.viewport(),
            width: g.canvas.w as u32, height: g.canvas.h as u32 };
        wait(|| {
            life.drive();
            match life.transport().try_snapshot(view, |_,_| ()) {
                Snapshot::Ready(()) => Some(()), Snapshot::Pending => None, Snapshot::Rejected => panic!("page")
            }
        });
        let tag = PaintTag { generation: view.generation, raster: view.generation + 5 };
        let probe = PaintProbe { receipt: Some(tag), front: Some(tag), damaged: false };
        life.pump_before(Before::default());
        life.presentation_before(probe);
        assert_eq!(life.presentation_after(probe), ReceiptAction::Retire(tag));
        life.pump_after(After::default());
        view
    }

    #[test]
    fn heading398_page_edit_after_pump_proves_name_look_and_preferences_on_reopen() {
        use crate::demo_lifecycle::{After, Before, Life};
        use crate::demo_ui::{format::Choice, heading::{Command, Save, State}, text, Geometry, Metrics};
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let mut life = Life::new(p.scope().unwrap(), Viewport::with_offset(1.,0.,-75.).unwrap(), p);
        let view = present_heading(&mut life);
        let g = Geometry::new(Metrics::new(96), 1136, 800).unwrap();
        let mut h = State::default();
        let mut text = text::State::default();
        let frame = life.transport().visible_frame(view).unwrap();
        let paper = frame.paper;
        let before = frame.heading().unwrap().clone();
        h.prepare(view, g, frame, false, &mut Renderer::default());
        h.activate(Command::Title, frame, 60., 134., 1000);
        h.key(65, true, false, 1);
        h.paste(2, Some("One change"));
        assert!(text.choose_style(&mut h, Choice::Font("Tahoma".into()), paper.paper));
        assert!(text.choose_style(&mut h, Choice::Size(26), paper.paper));
        assert!(text.choose_style(&mut h, Choice::Color(Some([18,30,51])), paper.paper));
        let new = h.title_look().unwrap();
        let Some(Save::Title(change)) = h.finish(false).unwrap() else { panic!("expected a title") };
        life.pump_before(Before::default());
        life.pump_after(After::default());
        assert!(life.submit_title(change));
        for step in [None, Some(History::Undo), Some(History::Redo)] {
            if let Some(step) = step {
                life.pump_before(Before::default());
                assert!(life.history(step));
                life.pump_after(After::default());
            }
            wait(|| {
                life.pump_before(Before::default());
                life.pump_after(After { maintenance:true, ..Default::default() });
                life.finish_lasso(1.);
                (life.pending().is_none() && !life.transport().owner_needs_settlement()).then_some(())
            });
            let view = present_heading(&mut life);
            let page = life.transport().visible_frame(view).unwrap().heading().unwrap();
            if step == Some(History::Undo) {
                assert_eq!(page, &before);
            } else {
                assert_eq!(page.name, "One change");
                assert_eq!(page.title_look, new);
            }
            if step.is_none() { h.settled(true); }
        }
        assert_eq!(h.last_look, new);
        assert!(text.choose_style(&mut h, Choice::Size(15), paper.paper));
        let setting = text.preferences(&h.last_look);
        assert!(!setting.contains("One change"));
        life.transport().remember_typography_on_close(setting.clone());
        life.pump_before(Before { close:true, ..Default::default() });
        life.pump_after(After::default());
        close(life.take_clean().ok().unwrap(), owner);
        let (p, owner) = open(&tmp.path());
        assert_eq!(p.opening_typography(), Some(setting.as_str()));
        close(p, owner);
    }

    #[test]
    fn heading395_date_done_after_pump_precedes_due_repaint_and_one_undo() {
        use crate::demo_lifecycle::{After, Before, Close, Hold, Life};
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let mut life = Life::new(p.scope().unwrap(), Viewport::new(1., 0.).unwrap(), p);
        let mut browser = crate::demo_ui::browser::Browser::default();
        let after = Some(nightink::model::PageMinute { year:2026,month:12,day:31,hour:15,minute:48 });
        present_heading(&mut life);
        life.pump_before(Before::default());
        life.pump_after(After::default()); // Done is resolved by drive_editors only now.
        assert!(browser.submit_date(&mut life, None, after));
        assert!(!browser.pen_redraw && pen_frame_due(&mut life, None, true));
        life.transport().revoke_presentation(); // due in this same turn, no intermediate drive
        assert_eq!(life.pending().unwrap().hold, Hold::InFlight);
        for expected in [after, None] {
            if expected.is_none() {
                life.pump_before(Before::default());
                assert!(life.history(History::Undo));
                life.pump_after(After::default());
            }
            wait(|| {
                life.pump_before(Before::default());
                life.pump_after(After { maintenance:true, ..Default::default() });
                (life.pending().is_none() && !life.transport().owner_needs_settlement()).then_some(())
            });
            let view = present_heading(&mut life);
            assert_eq!(life.transport().visible_frame(view).unwrap().heading().unwrap().date, expected);
        }
        life.pump_before(Before { close:true, ..Default::default() });
        life.pump_after(After::default());
        assert_eq!(life.close(), Close::Clean);
        close(life.take_clean().ok().unwrap(), owner);
    }

    #[test]
    fn heading395_picture_hint_requires_real_content_or_enabled_name() {
        use crate::demo_lifecycle::{After, Before, Life};
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let mut life = Life::new(p.scope().unwrap(), Viewport::new(1.,0.).unwrap(), p);
        let mut view = present_heading(&mut life);
        let id = life.transport().visible_frame(view).unwrap().tag.scope.page;
        for (action, expected) in [
            (LibraryAction::Rename { id, name:"Only a title".into() }, false),
            (LibraryAction::SetTitleDateExport(true), true),
            (LibraryAction::Rename { id, name:String::new() }, false),
        ] {
            let revision = life.transport().library_version().unwrap().revision;
            life.transport().try_library_action(revision, view.generation, action).unwrap();
            life.retire_frame();
            let reply = wait(|| { life.drive(); life.transport().take_library_reply() });
            assert!(matches!(reply.result, LibraryResult::Action(Ok(_))));
            view = present_heading(&mut life);
            let current = life.transport().visible_frame(view).unwrap();
            assert!(!current.has_content());
            assert_eq!(picture_content(current), expected);
        }
        life.pump_before(Before { close:true, ..Default::default() });
        life.pump_after(After::default());
        close(life.take_clean().ok().unwrap(), owner);
    }

    #[test]
    fn heading398_terminal_submit_title_keeps_adopted_edit_until_explicit_handoff() {
        use crate::demo_lifecycle::{Close, ExitReason, Life};
        use crate::demo_ui::{heading::{Command, Save, State}, Geometry, Metrics};
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let mut life = Life::new(p.scope().unwrap(), Viewport::with_offset(1.,0.,-75.).unwrap(), p);
        let view = present_heading(&mut life);
        let g = Geometry::new(Metrics::new(96), 1136, 800).unwrap();
        let mut heading = State::default();
        let frame = life.transport().visible_frame(view).unwrap();
        heading.prepare(view, g, frame, false, &mut Renderer::default());
        heading.activate_prepared(Command::Title, 60., 134., 1000);
        heading.unit(65);
        let Some(Save::Title(change)) = heading.finish(false).unwrap() else { panic!("title") };
        assert!(life.submit_title(change.clone()));
        let key = wait(|| match life.transport().bridge.poll() {
            Update::History(key, Ok(true)) => Some(key), Update::Idle => None, _ => panic!("title reply")
        });
        let port = life.transport();
        assert!(port.settle_reply(Update::History(key, Ok(true))).is_none());
        port.try_drain();
        let mut status = wait(|| match port.bridge.poll() {
            Update::Status(s) => Some(s), Update::Idle => None, _ => panic!("status reply")
        });
        assert_eq!(status.history.take().unwrap().key, key); // Lose the proof, not the adoption.
        assert!(port.settle_reply(Update::Status(status)).is_none());
        assert!(life.loss_save_failed() && !life.idle_for_library() && !life.submit_title(change));
        assert!(life.transport().take_page_edit_reply().is_none());
        let mut exit = true;
        assert!(!heading.confirm_unavailable(life.loss_save_failed(), &mut exit, || false));
        assert!(!exit && heading.active() && heading.finish(false).is_err());
        assert_eq!(life.close(), Close::Open);
        exit = true;
        assert!(heading.confirm_unavailable(life.loss_save_failed(), &mut exit, || true));
        assert!(!heading.active() && life.request_handoff());
        assert_eq!(life.close(), Close::OwnerHandoff);
        let (port, _, _, _) = life.into_owner(ExitReason::RequestedHandoff).hand_to_owner();
        assert!(port.failed() && matches!(port.work, Work::PageEdit { key: k, adopted: true, .. } if k == key));
        close(port, owner);
    }

    #[test]
    fn draw398_eraser_to_pen_after_clean_title_saved_title_and_dirty_text() {
        for slot in 0..3 { pen_after_editor(1136, slot, slot); }
    }

    #[test]
    fn draw398_hidden_tools_pens_survive_all_three_editor_exits_and_early_strokes() {
        for (width, slot) in [(320, 1), (480, 2), (720, 5)] {
            for edit in 0..3 { pen_after_editor(width, slot, edit); }
        }
    }

    fn pen_after_editor(width: i32, slot: usize, edit: usize) {
        use crate::demo_lifecycle::{After, Before, Life};
        use crate::demo_ui::{after_edit::Pending, browser::Browser, heading::{Command, Save, State},
            text, Act, Geometry, Metrics, Role, Tab};
        let compact = width < 1000;
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let mut life = Life::new(p.scope().unwrap(), Viewport::with_offset(1.,0.,-75.).unwrap(), p);
        let m = Metrics::new(96);
        let g = Geometry::layout(m, width, 800, compact).unwrap();
        let view = present_at(&mut life, g);
        let mut b = Browser::default();
        let v = life.transport().library_version().unwrap().clone();
        b.follow(v.clone(), true);
        b.take_tool(&mut life, Act::Eraser);
        b.toolbar = Tab::Page;
        let mut heading = State::default();
        let mut text = text::State::default();
        let frame = life.transport().visible_frame(view).unwrap();
        let paper = frame.paper;
        if edit == 2 {
            text.open_empty(view, frame, g, None).unwrap();
            text.tap(view.scope, frame, (60.,85.), 40, 0.75).unwrap();
            text.unit(65);
            assert!(text.unsaved());
        } else {
            heading.prepare(view, g, frame, false, &mut Renderer::default());
            heading.activate_prepared(Command::Title, 60., 134., 1000);
            if edit == 1 { heading.unit(65); }
            assert!(heading.active());
        }
        b.toolbar = Tab::Draw;
        let (g, view) = if compact {
            b.route_at(g, Act::Utilities, false, None);
            let g = b.geometry(m, width, 800, false).unwrap();
            life.retire_frame();
            (g, present_at(&mut life, g))
        } else { (g, view) };
        let (scene, index) = (0..20).find_map(|page| {
            b.panel_page = page;
            let scene = b.scene(g, Default::default(), Some(&v.palette), paper, life.eraser, life.lasso, None, 0, None);
            let index = scene.cells.iter().position(|c| c.action == Some(Act::Pen(slot)) && (!compact || c.role == Role::Tile))?;
            Some((scene, index))
        }).unwrap_or_else(|| panic!("missing slot {slot} at {width}"));
        if compact {
            assert!(!scene.cells.iter().any(|c| c.rect.y == 0 && c.action == Some(Act::Pen(slot))), "slot {slot} at {width} must be hidden");
        }
        let tag = |v: Visible| PaintTag { generation:v.generation, raster:v.generation+5 };
        let hit = b.control_hit(&scene, index, tag(view)).unwrap();
        let mut request = None;
        assert!(life.eraser.selected && (heading.active() || text.unsaved()));
        assert!(b.stage_tap(&scene, hit, &mut life, &mut request, Some(10)) == Some(Act::Pen(slot)));
        assert!(!life.eraser.selected && request.is_some());
        // Same admission function as the shell, including both mouse probes.
        for _ in 0..2 {
            assert!(!Pending::allow_down(&mut request, true, &mut b, &life, 20));
            assert!(request.is_some() && life.bound().is_none());
        }
        let fresh = if edit == 2 {
            text.finish();
            wait(|| {
                life.drive();
                life.finish_lasso(0.75);
                text.drive(&mut life, Some(g));
                (!text.enabled()).then_some(())
            });
            let fresh = present_at(&mut life, g);
            assert_eq!(life.transport().visible_frame(fresh).unwrap().text_boxes.len(), 1);
            fresh
        } else if edit == 1 {
            let Some(Save::Title(change)) = heading.finish(false).unwrap() else { panic!("rename") };
            assert!(life.submit_title(change.clone()));
            wait(|| {
                life.drive();
                life.finish_lasso(0.75);
                (!life.transport().owner_needs_settlement()).then_some(())
            });
            let fresh = present_at(&mut life, g);
            assert_eq!(life.transport().visible_frame(fresh).unwrap().heading().unwrap().name, change.after_name);
            heading.settled(true);
            assert_ne!(life.transport().library_version().unwrap().revision, v.revision);
            fresh
        } else {
            assert!(heading.finish(false).unwrap().is_none());
            view
        };
        assert!(!text.enabled() && !heading.active() && !life.eraser.selected);
        let next = life.transport().library_version().unwrap().clone();
        b.follow(next.clone(), false);
        let scene = b.scene(g, Default::default(), Some(&next.palette), paper, life.eraser, life.lasso, None, 0, None);
        let pending = request.take().unwrap();
        let hit = pending.resolve(&b, &mut life, &scene, tag(fresh), 50).unwrap();
        let current = b.stage_tap(&scene, hit, &mut life, &mut request, None).unwrap();
        assert!(pending.matches(&current) && pending.action == Act::Pen(slot));
        b.laser_action(&mut life, &pending.action);
        let command = b.return_to_pen(&mut life, &next.palette, slot);
        assert!(!life.eraser.selected && !life.lasso.selected && life.selection.is_none());
        if let Some(command) = command {
            assert!(matches!(command, LibraryAction::SelectPen { slot: s } if s == slot));
            life.transport().try_library_action(next.revision, fresh.generation, command).unwrap();
            life.retire_frame();
            let reply = wait(|| { life.drive(); life.transport().take_library_reply() });
            assert!(matches!(reply.result, LibraryResult::Action(Ok(_))));
        }
        let active = life.transport().library_version().unwrap().palette.clone();
        assert_eq!(active.selected(), slot);
        assert_eq!(active.active_pen(), &v.palette.presets()[slot]);
        assert!(life.set_pen(active.active_pen().clone()));
        assert!(Pending::allow_down(&mut request, true, &mut b, &life, 60));
        assert!(!life.erases_at_down(Default::default()));
        life.pump_before(Before { close:true, ..Default::default() });
        life.pump_after(After::default());
        close(life.take_clean().ok().unwrap(), owner);
    }

    #[test]
    fn draw398_all_tool_taps_disarm_even_on_failed_capture_but_the_eraser_end_still_erases() {
        use crate::demo_lifecycle::{After, Before, Life};
        use crate::demo_ui::{browser::Browser, heading::{Command, State}, Act, Geometry, Metrics, Role, Swatch};
        use crate::shape_tool::Shape;
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let mut life = Life::new(p.scope().unwrap(), Viewport::with_offset(1.,0.,-75.).unwrap(), p);
        let view = present_heading(&mut life);
        let tag = PaintTag { generation:view.generation, raster:view.generation+5 };
        let g = Geometry::new(Metrics::new(96), 1136, 800).unwrap();
        let mut b = Browser::default();
        let v = life.transport().library_version().unwrap().clone();
        b.follow(v.clone(), true);
        let mut heading = State::default();
        heading.prepare(view, g, life.transport().visible_frame(view).unwrap(), false, &mut Renderer::default());
        heading.activate_prepared(Command::Title, 60., 134., 1000);
        let mut request = None;
        for action in [Act::Pen(1), Act::EditPen, Act::Lasso, Act::SelectRectangle, Act::InsertSpace,
                       Act::Shapes, Act::OpenShapes, Act::PickShape(Shape::Line), Act::Laser,
                       Act::EditLaser, Act::Ruler, Act::PageCuts] {
            life.eraser.selected = true;
            let mut scene = b.scene(g, Default::default(), Some(&v.palette), Default::default(), life.eraser, life.lasso, None, 0, None);
            // Supply a proved command even for a chooser-only row. Make the
            // saved bank proof unavailable, so no capture can mask the result.
            let i = scene.cells.iter().position(|c| c.action == Some(Act::Pen(1))).unwrap();
            scene.cells[i].action = Some(action.clone());
            let hit = b.control_hit(&scene, i, tag).unwrap();
            b.revision += 1;
            assert!(b.stage_tap(&scene, hit, &mut life, &mut request, Some(10)) == Some(action));
            b.revision = v.revision;
            assert!(heading.active() && request.is_none() && !life.eraser.selected);
            assert!(!life.erases_at_down(Default::default()));
            assert!(life.erases_at_down(crate::tool::PenButtons { eraser:true, barrel:false }));
        }
        // Unlike the bank tiles, Edit preset identifies the active slot
        // without artwork or colour. Resolve on the plain Tools row again.
        life.eraser.selected = true;
        let g = Geometry::new(Metrics::new(96), 320, 800).unwrap();
        b.route_at(g, Act::Utilities, false, None);
        let tools = b.scene(g, Default::default(), Some(&v.palette), Default::default(), life.eraser, life.lasso, None, 0, None);
        let i = tools.cells.iter().position(|c| c.text == "Edit preset").unwrap();
        let hit = b.control_hit(&tools, i, tag).unwrap();
        assert!(b.stage_tap(&tools, hit, &mut life, &mut request, Some(20)) == Some(Act::EditPen));
        assert!(!life.eraser.selected);
        assert_eq!(request.take().unwrap().resolve(&b, &mut life, &tools, tag, 21), Some(hit));
        let (mut tools, i) = (0..20).find_map(|page| {
            b.panel_page = page;
            let s = b.scene(g, Default::default(), Some(&v.palette), Default::default(), life.eraser, life.lasso, None, 0, None);
            let i = s.cells.iter().position(|c| c.role == Role::Tile && c.action == Some(Act::Pen(1)))?;
            Some((s, i))
        }).unwrap();
        for swatch in [None, Some(Swatch::Tile([7,9,21]))] {
            life.eraser.selected = true;
            tools.cells[i].swatch = swatch;
            let hit = b.control_hit(&tools, i, tag).unwrap();
            assert!(b.stage_tap(&tools, hit, &mut life, &mut request, Some(30)) == Some(Act::Pen(1)));
            assert!(!life.eraser.selected && request.is_none());
        }
        heading.cancel();
        life.pump_before(Before { close:true, ..Default::default() });
        life.pump_after(After::default());
        close(life.take_clean().ok().unwrap(), owner);
    }

    #[test]
    fn draw398_last_tap_wins_and_failed_save_expiry_or_page_change_never_rearms() {
        use crate::demo_lifecycle::{After, Before, Life};
        use crate::demo_ui::{after_edit::Pending, browser::Browser, Act, Geometry, Metrics};
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let mut life = Life::new(p.scope().unwrap(), Viewport::with_offset(1.,0.,-75.).unwrap(), p);
        let view = present_heading(&mut life);
        let tag = PaintTag { generation:view.generation, raster:view.generation+5 };
        let g = Geometry::new(Metrics::new(96), 1136, 800).unwrap();
        let mut b = Browser::default();
        let v = life.transport().library_version().unwrap().clone();
        b.follow(v.clone(), true);
        let scene = b.scene(g, Default::default(), Some(&v.palette), Default::default(), life.eraser, life.lasso, None, 0, None);
        let tap = |b: &mut Browser, life: &mut Life<BridgePort>, request: &mut Option<Pending>, action: Act| {
            let i = scene.cells.iter().position(|c| c.action.as_ref() == Some(&action)).unwrap();
            let hit = b.control_hit(&scene, i, tag).unwrap();
            assert!(b.stage_tap(&scene, hit, life, request, Some(10)) == Some(action.clone()));
            assert!(request.as_ref().unwrap().action == action);
        };
        let mut request = None;
        for (first, last) in [(Act::Eraser, Act::Pen(1)), (Act::Pen(1), Act::Eraser)] {
            tap(&mut b, &mut life, &mut request, first);
            tap(&mut b, &mut life, &mut request, last.clone());
            assert!(!life.eraser.selected);
            let p = request.take().unwrap();
            let hit = p.resolve(&b, &mut life, &scene, tag, 11).unwrap();
            assert!(b.stage_tap(&scene, hit, &mut life, &mut request, None) == Some(last.clone()));
            if last == Act::Eraser { b.take_tool(&mut life, last); }
            else { assert!(matches!(b.return_to_pen(&mut life, &v.palette, 1), Some(LibraryAction::SelectPen { slot:1 }))); }
            assert_eq!(life.erases_at_down(Default::default()), p.action == Act::Eraser);
            assert!(request.is_none());
        }
        for reason in 0..3 {
            life.eraser.selected = true;
            tap(&mut b, &mut life, &mut request, Act::Pen(1));
            assert!(!life.eraser.selected);
            let p = request.take().unwrap();
            match reason {
                0 => {
                    assert!(p.resolve(&b, &mut life, &scene, tag, 2010).is_none());
                    assert!(p.interrupt(&mut b, &life, 2010, false));
                }
                1 => {
                    let stale = nightink::page_edit::TitleChange { before_name: "stale".into(), after_name: "new".into(),
                        before_look: Default::default(), after_look: Default::default() };
                    assert!(life.submit_title(stale));
                    let refused = wait(|| { life.drive(); life.transport().take_page_edit_reply() });
                    assert!(refused.is_err());
                    assert!(p.interrupt(&mut b, &life, 11, true));
                    present_heading(&mut life);
                }
                _ => {
                    let next = Scope { activation:view.scope.activation+1, page:view.scope.page+1, ..view.scope };
                    assert!(life.change_scope(next, view.viewport));
                    assert!(!p.same_page(life.scope()) && p.resolve(&b, &mut life, &scene, tag, 11).is_none());
                    assert!(p.interrupt(&mut b, &life, 11, true));
                }
            }
            assert!(Pending::allow_down(&mut request, true, &mut b, &life, 2011));
            assert!(!life.erases_at_down(Default::default()));
        }
        life.pump_before(Before { close:true, ..Default::default() });
        life.pump_after(After::default());
        close(life.take_clean().ok().unwrap(), owner);
    }

    #[test]
    fn draw398_canvas_down_before_tick_blocks_only_live_same_page_requests() {
        use crate::demo_lifecycle::{After, Before, Life};
        use crate::demo_ui::{after_edit::Pending, browser::Browser, Act, Geometry, Metrics};
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let mut life = Life::new(p.scope().unwrap(), Viewport::new(1.,0.).unwrap(), p);
        let view = present_heading(&mut life);
        let tag = PaintTag { generation:view.generation, raster:view.generation+5 };
        let g = Geometry::new(Metrics::new(96), 1136, 800).unwrap();
        let mut b = Browser::default();
        let v = life.transport().library_version().unwrap().clone();
        b.follow(v.clone(), true);
        for (start, age, switched) in [(10, 2000, false), (3000, 3000, false), (7000, 1, true)] {
            b.take_tool(&mut life, Act::Eraser);
            let scene = b.scene(g, Default::default(), Some(&v.palette), Default::default(), life.eraser, life.lasso, None, 0, None);
            let i = scene.cells.iter().position(|c| c.action == Some(Act::Pen(1))).unwrap();
            let hit = b.control_hit(&scene, i, tag).unwrap();
            let mut request = None;
            assert!(b.stage_tap(&scene, hit, &mut life, &mut request, Some(start)) == Some(Act::Pen(1)));
            assert!(request.is_some() && !life.eraser.selected);
            if switched {
                let next = Scope { activation:view.scope.activation+1, page:view.scope.page+1, ..view.scope };
                assert!(life.change_scope(next, view.viewport));
            } else {
                for _ in 0..2 {
                    assert!(!Pending::allow_down(&mut request, true, &mut b, &life, start+1999));
                    assert!(request.is_some());
                }
            }
            // No timer, completion, or manual cancellation before either probe.
            for _ in 0..2 {
                assert!(Pending::allow_down(&mut request, true, &mut b, &life, start+age));
                assert!(request.is_none() && !life.erases_at_down(Default::default()));
            }
        }
        life.pump_before(Before { close:true, ..Default::default() });
        life.pump_after(After::default());
        close(life.take_clean().ok().unwrap(), owner);
    }

    #[test]
    fn draw398_new_page_clears_eraser_notice_before_timeout() {
        use crate::demo_lifecycle::{After, Before, Life};
        use crate::demo_ui::{browser::Browser, Act};
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let mut life = Life::new(p.scope().unwrap(), Viewport::new(1.,0.).unwrap(), p);
        let mut b = Browser::default();
        b.take_tool(&mut life, Act::Eraser);
        b.interrupted_action(10, true, life.eraser.selected);
        b.update_messages(10, false, Default::default(), None, "");
        assert!(b.message_line().0.contains("Eraser still on"));
        b.reset_new_page_tools(&mut life);
        b.update_messages(11, false, Default::default(), None, "");
        assert!(!life.eraser.selected && !b.message_line().0.contains("Eraser"));
        life.pump_before(Before { close:true, ..Default::default() });
        life.pump_after(After::default());
        close(life.take_clean().ok().unwrap(), owner);
    }

    #[test]
    fn draw398_stale_or_expired_tool_is_not_a_recolour_and_warns_even_on_save_failure() {
        use crate::demo_lifecycle::{After, Before, Life};
        use crate::demo_ui::{after_edit::Pending, browser::Browser, Act, Geometry, Metrics, Tab};
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let mut life = Life::new(p.scope().unwrap(), Viewport::with_offset(1.,0.,-75.).unwrap(), p);
        let view = present_heading(&mut life);
        let tag = PaintTag { generation:view.generation, raster:view.generation+5 };
        let g = Geometry::new(Metrics::new(96), 1136, 800).unwrap();
        let mut b = Browser::default();
        let v = life.transport().library_version().unwrap().clone();
        b.follow(v.clone(), true);
        b.take_tool(&mut life, Act::Eraser);
        let scene = |b: &Browser, pens, ink| b.scene(g, Default::default(), Some(pens), Default::default(),
            crate::demo_lifecycle::Eraser { selected:true, whole:false }, Default::default(), ink, 0, None);
        let draw = scene(&b, &v.palette, None);
        let capture = |life: &mut Life<BridgePort>, b: &Browser, s: &crate::demo_ui::Chrome, a: Act| {
            let i = s.cells.iter().position(|c| c.action.as_ref() == Some(&a)).unwrap();
            Pending::capture(b, life, s, i, &a, 10).unwrap()
        };
        for a in [Act::Eraser, Act::Lasso, Act::SelectRectangle, Act::InsertSpace, Act::Shapes,
                  Act::Laser, Act::Ruler, Act::PageCuts] {
            let p = capture(&mut life, &b, &draw, a);
            assert!(p.resolve(&b, &mut life, &draw, tag, 11).is_some());
        }
        let writing = b.scene(g, Default::default(), Some(&v.palette), Default::default(),
            Default::default(), Default::default(), None, 0, None);
        let edit = capture(&mut life, &b, &writing, Act::EditPen);
        assert!(edit.resolve(&b, &mut life, &writing, tag, 11).is_some());
        assert!(edit.resolve(&b, &mut life, &draw, tag, 11).is_none());
        let eraser = capture(&mut life, &b, &draw, Act::Eraser);
        assert!(eraser.interrupt(&mut b, &life, 10, true));
        b.update_messages(10, false, Default::default(), None, "");
        assert!(b.message_line().0.contains("Eraser still on"));
        let i = draw.cells.iter().position(|c| c.action == Some(Act::Pen(1))).unwrap();
        let hit = b.control_hit(&draw, i, tag).unwrap();
        let mut pending = None;
        assert!(b.stage_tap(&draw, hit, &mut life, &mut pending, Some(10)) == Some(Act::Pen(1)));
        let pending = pending.unwrap();
        assert!(pending.resolve(&b, &mut life, &draw, tag, 2009).is_some());
        assert!(pending.resolve(&b, &mut life, &draw, tag, 2010).is_none());
        let selected = scene(&b, &v.palette, Some(&[1]));
        assert!(pending.resolve(&b, &mut life, &selected, tag, 20).is_none());
        let mut pens = v.palette.presets().to_vec();
        pens[1].color = [7, 9, 21];
        let changed = nightink::demo_presets::PenPalette::new(pens, v.palette.selected()).unwrap();
        let stale = scene(&b, &changed, None);
        assert!(pending.resolve(&b, &mut life, &stale, tag, 20).is_none());
        b.toolbar = Tab::Page;
        let page = scene(&b, &v.palette, None);
        assert!(pending.resolve(&b, &mut life, &page, tag, 20).is_none());
        let paper = capture(&mut life, &b, &page, Act::Paper);
        assert!(paper.expired(2010));
        assert!(paper.interrupt(&mut b, &life, 2010, false));
        b.update_messages(2010, false, Default::default(), None, "");
        assert!(b.message_line().0.contains("Action expired"));
        b.clear_action_notice();
        let superseded = capture(&mut life, &b, &page, Act::Paper);
        assert!(!superseded.interrupt(&mut b, &life, 2010, true));
        assert!(pending.interrupt(&mut b, &life, 2020, true));
        b.update_messages(2020, false, Default::default(), Some("Text not saved."), "");
        assert!(b.message_line().0.contains("Choose the tool again.") && b.message_line().0.contains("Text not saved."));
        assert!(!life.eraser.selected && !b.message_line().0.contains("Eraser"));
        b.update_messages(8020, false, Default::default(), None, "");
        assert!(!b.message_line().0.contains("Choose the tool again."));

        // The same shown preset in the same slot is not enough if the
        // bank changed elsewhere between the accepted command and resume.
        b.toolbar = Tab::Draw;
        let other = capture(&mut life, &b, &draw, Act::Pen(0));
        life.transport().try_library_action(v.revision, view.generation, LibraryAction::SetPens { pens: changed.clone() }).unwrap();
        life.retire_frame();
        let reply = wait(|| { life.drive(); life.transport().take_library_reply() });
        assert!(matches!(reply.result, LibraryResult::Action(Ok(_))));
        let fresh = present_heading(&mut life);
        let v2 = life.transport().library_version().unwrap().clone();
        b.follow(v2.clone(), false);
        let fresh_tag = PaintTag { generation:fresh.generation, raster:fresh.generation+5 };
        let draw = scene(&b, &v2.palette, None);
        assert!(other.resolve(&b, &mut life, &draw, fresh_tag, 25).is_none());
        assert!(!life.eraser.selected);
        life.pump_before(Before { close:true, ..Default::default() });
        life.pump_after(After::default());
        close(life.take_clean().ok().unwrap(), owner);
    }

    #[test]
    fn heading395_terminal_rename_and_date_preserve_custody_until_explicit_handoff() {
        use crate::demo_lifecycle::{After, Before, Close, ExitReason, Life};
        use crate::demo_ui::{browser::Browser, heading::{Command, Save, State}, Geometry, Metrics};
        for title in [true, false] {
            let tmp = Temp::new();
            let (p, owner) = open(&tmp.path());
            let mut life = Life::new(p.scope().unwrap(), Viewport::with_offset(1.,0.,-75.).unwrap(),p);
            let view = present_heading(&mut life);
            let g = Geometry::new(Metrics::new(96), 1136, 800).unwrap();
            let frame = life.transport().visible_frame(view).unwrap();
            let id = frame.tag.scope.page;
            let mut heading = State::default();
            heading.prepare(view, g, frame, false, &mut Renderer::default());
            if title {
                heading.activate_prepared(Command::Title, 60., 134., 1000);
                heading.unit(65);
                let Some(Save::Title(change)) = heading.finish(false).unwrap() else { panic!("rename") };
                assert_eq!(change.before_look, change.after_look);
                let name = change.after_name;
                let rev = life.transport().library_version().unwrap().revision;
                life.transport().try_library_action(rev, view.generation, LibraryAction::Rename { id, name }).unwrap();
                life.retire_frame();
                // The synthetic owner succeeded, but the adapter receives no proof.
                let mut reply = wait(|| match life.transport().bridge.poll() {
                    Update::Library(r) => Some(r), Update::Idle => None, _ => panic!("library reply")
                });
                reply.result = LibraryResult::Uncertain;
                life.transport().settle_reply(Update::Library(reply));
                assert!(matches!(life.transport().take_library_reply().unwrap().result, LibraryResult::Uncertain));
            } else {
                heading.activate_prepared(Command::Date, 60., 134., 1000);
                heading.activate_prepared(Command::Step(0, 1), 0., 0., 1010);
                let Some(Save::Date { before, after }) = heading.finish(false).unwrap() else { panic!("date") };
                assert!(Browser::default().submit_date(&mut life, before, after));
                wait(|| {
                    life.pump_before(Before::default());
                    life.pump_after(After::default());
                    life.accepted().next()
                });
                let mut status = wait(|| match life.transport().bridge.poll() {
                    Update::Status(s) => Some(s), Update::Idle => None, _ => panic!("status reply")
                });
                status.history = None; // Lose the proof for this adopted date ticket.
                assert!(matches!(life.transport().settle_reply(Update::Status(status)), Some(Ack::DrainFailed(_))));
            }
            assert!(life.loss_save_failed() && !life.idle_for_library());
            let mut exit = false;
            assert!(!heading.confirm_unavailable(true, &mut exit, || panic!("no user request")));
            exit = true;
            assert!(!heading.confirm_unavailable(life.loss_save_failed(), &mut exit, || false));
            assert!(!exit && heading.active() && heading.finish(false).is_err());
            assert_eq!(life.close(), Close::Open);
            exit = true;
            assert!(heading.confirm_unavailable(life.loss_save_failed(), &mut exit, || true));
            assert!(!exit && !heading.active() && life.loss_save_failed());
            assert_eq!(life.close(), Close::Open);
            assert!(life.request_handoff());
            assert_eq!(life.close(), Close::OwnerHandoff);
            let (port, _, accepted, _) = life.into_owner(ExitReason::RequestedHandoff).hand_to_owner();
            assert!(port.failed());
            assert_eq!(accepted.iter().flatten().count(), usize::from(!title));
            close(port, owner); // fixture teardown only, after the handoff assertions
        }
    }

    #[test]
    fn text395_actual_retained_basis_and_edit() {
        use crate::demo_lifecycle::{Life, Before, After, PaintProbe, ReceiptAction};
        use crate::demo_ui::{Geometry, Metrics, paint::{PanelPaint, Damage}, text::{text_basis, State}};
        use crate::guide_paint::{GuideKey, PaintRect};
        let tmp = Temp::new();
        let (p, owner) = open(&tmp.path());
        let scope = p.scope().unwrap();
        let g = Geometry::new(Metrics::new(192), 2880, 1800).unwrap();
        let mut life = Life::new(scope, Viewport::new(g.metrics.page_scale(), 0.).unwrap(), p);
        let mut text = State::default();
        let panel = PanelPaint::default();
        let show = |life: &mut Life<BridgePort>| {
            let view = Visible { scope, generation: life.desired().unwrap(), viewport: life.viewport(),
                width:g.canvas.w as u32, height:g.canvas.h as u32 };
            wait(|| {
                life.drive();
                match life.transport().try_snapshot(view, |actual,_| assert_eq!(view,actual)) {
                    Snapshot::Pending => None, Snapshot::Ready(()) => Some(()), Snapshot::Rejected => panic!("page")
                }
            });
            let tag = PaintTag { generation:view.generation, raster:view.generation+100 };
            let all = PaintRect { left:0, top:0, right:2880, bottom:1800 };
            assert_eq!(panel.painted(Damage::new(all, g, true), Some(tag)), Some(tag));
            let mut probe = PaintProbe { receipt:Some(tag), front:Some(tag), damaged:false };
            life.pump_before(Before::default());
            life.presentation_before(probe);
            assert_eq!(life.presentation_after(probe), ReceiptAction::Retire(tag));
            life.pump_after(After::default());
            probe.receipt = None;
            assert!(!probe.matches(tag, life.shown()));
            (GuideKey { view, tag }, probe)
        };
        let (key, probe) = show(&mut life);
        for mismatch in 0..6 {
            let mut k = key;
            match mismatch {
                0 => k.tag.raster += 1, 1 => k.view.width += 1, 2 => k.view.scope.activation += 1,
                3 => k.view.viewport = Viewport::new(1., 10.).unwrap(), 4 => k.view.generation += 1, _ => {}
            }
            assert!(text_basis(&mut life, &panel, probe, k, mismatch != 5).is_none());
        }
        let frame = text_basis(&mut life, &panel, probe, key, true).unwrap();
        text.open_empty(key.view, frame, g, None).unwrap();
        assert!(text.prompt() && !text.unsaved());
        text.tap(scope, frame, (60.,85.), 40, 0.75).unwrap();
        assert!(!text.unsaved());
        for u in "Note یادداشت 📘".encode_utf16() { text.unit(u); }
        assert!(!text.prompt() && text.unsaved());
        text.finish();
        wait(|| {
            life.drive();
            life.finish_lasso(0.75);
            text.drive(&mut life, Some(g));
            (!text.enabled()).then_some(())
        });
        let (fresh, probe) = show(&mut life);
        let frame = text_basis(&mut life, &panel, probe, fresh, true).unwrap();
        let item = &frame.text_boxes[0];
        assert_eq!(nightink::page_edit::text::Document::read(item).unwrap().plain(), "Note یادداشت 📘");
        text.tap(scope, frame, item.bounds.center(), 700, 0.75).unwrap();
        assert!(text.editing() && !text.unsaved());
        text.finish();
        text.drive(&mut life, Some(g));
        assert!(life.history(History::Undo));
        wait(|| { life.drive(); (life.pending().is_none() && !life.transport().owner_needs_settlement()).then_some(()) });
        let (fresh, probe) = show(&mut life);
        assert!(text_basis(&mut life, &panel, probe, fresh, true).unwrap().text_boxes.is_empty());
        let after = Some(nightink::model::PageMinute { year:2026,month:12,day:31,hour:15,minute:48 });
        let history = |life: &mut Life<BridgePort>, action| {
            assert!(life.history(action));
            wait(|| { life.drive(); (life.pending().is_none() && !life.transport().owner_needs_settlement()).then_some(()) });
            show(life)
        };
        let (key, probe) = history(&mut life,History::SetPageDate { before:None,after });
        let current = text_basis(&mut life,&panel,probe,key,true).unwrap();
        assert_eq!(current.heading().unwrap().date,after);
        let id = current.tag.scope.page;
        let (key, probe) = history(&mut life,History::SetPageDate { before:after,after });
        assert_eq!(text_basis(&mut life,&panel,probe,key,true).unwrap().heading().unwrap().date,after);
        let rev = life.transport().library_version().unwrap().revision;
        let rename = || LibraryAction::Rename { id, name:"صفحه".into() };
        assert!(life.transport().try_library_action(rev,key.view.generation+1,rename()).is_err());
        life.transport().try_library_action(rev,key.view.generation,rename()).unwrap();
        life.retire_frame();
        let reply = wait(|| { life.drive(); life.transport().take_library_reply() });
        assert!(matches!(reply.result,LibraryResult::Action(Ok(_))));
        let (key, probe) = show(&mut life);
        let current = text_basis(&mut life,&panel,probe,key,true).unwrap();
        assert_eq!(current.heading().unwrap().name,"صفحه");
        assert_eq!(current.heading().unwrap().date,after);
        let (key, probe) = history(&mut life,History::Undo);
        let current = text_basis(&mut life,&panel,probe,key,true).unwrap();
        assert_eq!(current.heading().unwrap().name,"صفحه");
        assert_eq!(current.heading().unwrap().date,None);
        let (key, probe) = history(&mut life,History::Redo);
        assert_eq!(text_basis(&mut life,&panel,probe,key,true).unwrap().heading().unwrap().date,after);
        life.pump_before(Before { close:true, ..Default::default() });
        life.pump_after(After::default());
        wait(|| { life.drive(); (life.close() == crate::demo_lifecycle::Close::Clean).then_some(()) });
        close(life.take_clean().ok().unwrap(), owner);
    }

    #[test]
    fn terminal_waiter_drains_prepared_view_without_reserving() {
        let tmp = Temp::new();
        let (mut p, owner) = open(&tmp.path());
        let base = Visible { scope: p.scope().unwrap(), generation: 1,
            viewport: Viewport::new(1., 0.).unwrap(), width: 128, height: 128 };
        wait(|| {
            p.try_ack();
            match p.try_snapshot(base, |_, _| ()) {
                Snapshot::Ready(()) => Some(()), Snapshot::Pending => None,
                Snapshot::Rejected => panic!("synthetic base unavailable"),
            }
        });
        assert!(p.commit_presentation(PaintTag { generation: 1, raster: 1 }));
        let next = Visible { generation: 2, viewport: Viewport::new(2., 10.).unwrap(), ..base };
        assert!(matches!(p.try_navigation(next, |_, _| ()), Snapshot::Pending));
        let token = ticket(&p, 1).token;
        assert!(p.bridge.preparing_view() && p.try_begin_contact(token, 1));
        assert!(matches!(p.work, Work::InkWaiting { read: None, .. }));
        // The real queued reply has not yet been polled. Inject only the terminal port flag.
        p.failed = true;
        wait(|| { p.try_ack(); (!p.bridge.preparing_view()).then_some(()) });
        assert!(matches!(p.navigation, Some((v, _, FrameState::Ready)) if v == next));
        assert!(matches!(p.work, Work::InkWaiting { token: t, read: None, .. } if t == token));
        assert!(p.failed() && p.owner_needs_settlement());
        drop(p);
        assert!(matches!(owner.join().unwrap(), nightink::demo_bridge::OwnerExit::Live {
            cause: nightink::demo_bridge::ExitCause::EndpointLost, contact: None, ..
        }));
    }

    #[test]
    fn rejected_and_ordinary_custody_lines_are_independent() {
        let held = |serial, hold| crate::demo_lifecycle::Pending {
            ticket: Ticket { token: Token { scope: Scope { session: 1, library: 1, page: 1, activation: 1 }, serial }, attempt: 0 },
            hold, edit: Edit::Ink(mark([10.])),
        };
        for (primary, ordinary) in [(true, false), (false, false), (true, true), (false, true)] {
            let mut waiting = vec![held(2, crate::demo_lifecycle::Hold::Rejected)];
            if ordinary { waiting.push(held(3, crate::demo_lifecycle::Hold::Retryable)); }
            let f = FrontCustody::from_window(primary.then(|| held(1, crate::demo_lifecycle::Hold::Rejected)),
                [None; crate::demo_lifecycle::MAX_ACCEPTED], false, waiting);
            let mut text = String::new();
            f.report(None, |s| text.push_str(s));
            assert_eq!(text.matches("Rejected ink data remains in memory; do not replay it.").count(), 1);
            assert_eq!(text.contains("not offered or saved"), ordinary);
            assert!(!text.contains("whole completed stroke") && !text.contains("Unacknowledged ink loss"));
        }
    }

    #[test]
    fn setup_round_trip_restores_exact_ink_and_ruling_pixels() {
        use nightink::demo_bridge::PageSetup::{Left, Right, Infinite};
        let t = Temp::new();
        let mut editor = Editor::open(&t.path(), 0).unwrap();
        let pen = editor.reserve_contact(1, 0).unwrap();
        editor.accept_stroke(pen, mark([24., 68., 96.]), 1).unwrap();
        assert_eq!(editor.flush(2).waiting_ops, 0);
        assert!(matches!(editor.close(3), CloseOutcome::Closed(r) if r.clean()));
        let (mut port, owner) = open(&t.path());
        let mut original = vec![];
        for (idx, mode) in [Left, Right, Infinite, Left, Infinite, Right, Left].into_iter().enumerate() {
            let generation = idx as u64 + 1;
            if idx > 0 {
                let prev = generation - 1;
                let tag = PaintTag { generation: prev, raster: prev };
                let edit = ticket(&port, prev);
                assert_eq!(offer_history(&mut port, tag, edit, History::SetSetup(mode, 96)),
                    Ack::Offer(edit, Disposition::Adopted));
                port.set_test_time(800 * generation as i64);
                assert_eq!(ack(&mut port), Ack::Durable(edit));
            }
            let (tag, count, _) = frame(&mut port, generation, 800);
            assert_eq!(count, 1);
            assert!(port.commit_presentation(tag));
            let frame = port.bridge.frame().unwrap();
            let mut r = Renderer::default();
            r.paper = frame.paper;
            r.render(800, 400, frame.tag.spec.viewport, &[frame.ink[0].stroke()], None).unwrap();
            let pixels = r.front().unwrap().bytes();
            if original.is_empty() { original = pixels.to_vec(); }
            if mode == Left { assert!(pixels == original.as_slice()); }
        }
        close(port, owner);
    }

    #[test]
    fn setup_history_and_signed_pen_ink_reach_the_owner_and_reopen() {
        use nightink::demo_bridge::PageSetup;
        use crate::view_navigation::Limits;
        let t = Temp::new();
        let (mut port, owner) = open(&t.path());
        let (tag, _, _) = frame(&mut port, 1, 800);
        assert!(port.commit_presentation(tag));
        let edit = ticket(&port, 1);
        let setup = History::SetSetup(PageSetup::Infinite, 96);
        assert_eq!(offer_history(&mut port, tag, edit, setup), Ack::Offer(edit, Disposition::Adopted));
        port.set_test_time(700);
        assert_eq!(ack(&mut port), Ack::Durable(edit));
        let start = port.library_version().unwrap().start;
        assert!(start.infinite());
        let limits = Limits::new(300, 240, 1.).for_start(start);
        let viewport = limits.bound(1., -4100., -990.);
        let visible = Visible { scope: port.scope().unwrap(), generation: 2, viewport, width: 300, height: 240 };
        wait(|| {
            port.try_ack();
            match port.try_snapshot(visible, |_, _| ()) {
                Snapshot::Ready(()) => Some(()), Snapshot::Pending => None,
                Snapshot::Rejected => panic!("expected drawable signed page"),
            }
        });
        assert!(port.commit_presentation(PaintTag { generation: 2, raster: 2 }));
        let pen = ticket(&port, 2);
        assert!(port.try_begin_contact(pen.token, 2));
        wait(|| { port.try_ack(); port.reservation_ready(pen.token).then_some(()) });
        let (x, y) = viewport.to_page(40., 50.).unwrap();
        assert!(x < 0. && y < 0.);
        let stroke = Stroke { color: [225; 3], width_pt: 2., highlighter: false,
            samples: vec![Sample { x, y, p: 0.5 }, Sample { x: x + 5., y, p: 0.5 }] };
        assert_eq!(port.try_submit(pen, &Edit::Ink(stroke)), Submit::Queued);
        assert_eq!(ack(&mut port), Ack::Offer(pen, Disposition::Adopted));
        port.set_test_time(1500);
        assert_eq!(ack(&mut port), Ack::Durable(pen));
        port.remember_on_close(visible.scope, viewport);
        close(port, owner);
        let (port, owner) = open(&t.path());
        assert_eq!(port.library_version().unwrap().resume, Some(viewport));
        close(port, owner);
        let e = Editor::open(&t.path(), 0).unwrap();
        let mut expected = Sample { x, y, p: 0.5 };
        nightink::model::quantize(&mut expected);
        assert_eq!(e.ink()[0].stroke.samples[0], expected);
        assert!(matches!(e.close(1), CloseOutcome::Closed(r) if r.clean()));
    }

    #[test]
    fn writing_start_rejections_name_the_paper_not_undo_or_redo() {
        let t = Temp::new();
        let (mut port, owner) = open(&t.path());
        let (paint, _, _) = frame(&mut port, 1, 800);
        assert!(port.commit_presentation(paint));
        let key = HistoryKey { frame: port.presented.unwrap(), serial: 1, direction: Direction::SwitchStart(96) };
        let ticket = ticket(&port, 1);
        for (error, message) in [
            (Reject::HistoryNotDrawable, "Paper change would exceed this view's drawing limits; nothing changed"),
            (Reject::Editor(nightink::editor::EditError::SaveBlocked), "Paper change not saved; nothing changed"),
        ] {
            port.work = Work::History { ticket, key, adopted: false };
            assert_eq!(port.settle_reply(Update::History(key, Err(error))), Some(Ack::NoChange(ticket)));
            assert_eq!(port.save_warning(), Some(message));
        }
        close(port, owner);
    }

    #[test]
    fn a_raced_lift_gets_one_early_proof_without_replay_or_maintenance() {
        let tmp = Temp::new();
        let path = tmp.path();
        let (mut port, owner) = open(&path);
        let db = Db::open_existing(&path).unwrap();
        // Model losing everything in memory by reopening only a committed SQLite
        // snapshot twice. No use of the live owner's retry or shutdown path.
        let cut = |name: &str, count: usize| {
            let copy = tmp.0.join(name);
            db.copy_to(&copy).unwrap();
            for _ in 0..2 {
                let e = Editor::open(&copy, 0).unwrap();
                assert!(!e.opened().recovered_stroke);
                let ink = e.ink();
                assert_eq!(ink.len(), count);
                for (i, item) in ink.iter().enumerate() {
                    let x = 120. + 20. * i as f32;
                    let mut expected = mark([x, x + 5., x + 15.]);
                    expected.samples.iter_mut().for_each(nightink::model::quantize);
                    assert_eq!(item.stroke, &expected);
                }
                assert!(matches!(e.close(1), CloseOutcome::Closed(r) if r.clean()));
            }
        };
        let lock = Db::open_existing(&path).unwrap();
        for i in 0..2 {
            let (tag, count, _) = frame(&mut port, i + 1, 800);
            assert_eq!(count, i as usize);
            assert!(port.commit_presentation(tag));
            let pen = ticket(&port, i + 1);
            assert!(port.try_begin_contact(pen.token, i + 1));
            wait(|| { port.try_ack(); port.reservation_ready(pen.token).then_some(()) });
            cut(&format!("reserved-{i}.db"), count);
            lock.exec("BEGIN IMMEDIATE").unwrap();
            let x = 120. + 20. * i as f32;
            assert_eq!(port.try_submit(pen, &Edit::Ink(mark([x, x + 5., x + 15.]))), Submit::Queued);
            assert_eq!(wait(|| port.try_ack()), Ack::Offer(pen, Disposition::Adopted));
            port.try_drain();
            let pending = wait(|| match port.bridge.poll() { Update::Idle => None, u => Some(u) });
            assert!(matches!(&pending, Update::Status(s) if s.ink.unwrap().phase == SavePhase::Pending));
            cut(&format!("pending-{i}.db"), count);
            lock.exec("ROLLBACK").unwrap();
            wait(|| (db.int("SELECT count(*) FROM item", &[]).unwrap() == Some(i as i64 + 1)).then_some(()));
            cut(&format!("committed-{i}.db"), count + 1);
            assert_eq!(port.settle_reply(pending), None);
            assert!(!port.recheck_lift);
            // No drive, no second submission, no injected clock advance.
            assert_eq!(wait(|| port.try_ack()), Ack::Durable(pen));
            cut(&format!("verified-{i}.db"), count + 1);
        }
        close(port, owner);
    }

    #[test]
    fn paste_requires_a_painted_frame_and_settles_before_ink() {
        let tmp = Temp::new();
        let (mut port, owner) = open(&tmp.path());
        let (first, _, _) = frame(&mut port, 1, 800);
        let t = ticket(&port, 1);
        assert!(!port.stage_history(t.token, 1));
        assert!(port.commit_presentation(first));
        let mut dib = vec![0u8; 40];
        dib[0] = 40; dib[4] = 1; dib[8] = 1; dib[12] = 1; dib[14] = 32;
        dib.extend([1, 2, 3, 0]);
        let edit = Edit::Paste(nightink::image_asset::parse_dib(&dib).unwrap().into());
        assert!(port.stage_history(t.token, 1));
        assert_eq!(port.try_submit(t, &edit), Submit::Queued);
        let pen = ticket(&port, 2);
        assert!(!port.try_begin_contact(pen.token, 1));
        assert_eq!(ack(&mut port), Ack::Offer(t, Disposition::Adopted));
        assert_eq!(ack(&mut port), Ack::Durable(t));
        let (second, _, _) = frame(&mut port, 2, 800);
        assert!(port.commit_presentation(second));
        assert_eq!(port.images(false)[0].picture.pixels(), &[[3, 2, 1]]);
        assert!(port.try_begin_contact(pen.token, 2));
        wait(|| { port.try_ack(); matches!(port.work, Work::Ink { lease: Lease::Ready, .. }).then_some(()) });
        assert_eq!(port.try_submit(pen, &Edit::Ink(mark([150.0]))), Submit::Queued);
        assert_eq!(ack(&mut port), Ack::Offer(pen, Disposition::Adopted));
        port.set_test_time(1_000);
        assert_eq!(ack(&mut port), Ack::Durable(pen));
        assert_eq!(frame(&mut port, 3, 800).1, 1);
        assert_eq!(port.images(false).len(), 1);
        close(port, owner);
    }

    #[test]
    fn surface_picture_and_writing_stay_selectable_at_edges_after_reopen_and_enlargement() {
        use crate::demo_view::{Selection, PAGE_WIDTH_PT};
        use crate::view_navigation::Limits;
        use nightink::model::Rect;
        use nightink::page_edit::PageEdit;

        fn show(port: &mut BridgePort, generation: u64, viewport: Viewport, count: usize) {
            let visible = Visible { scope: port.scope().unwrap(), generation, viewport, width: 2032, height: 1776 };
            wait(|| {
                port.try_ack();
                match port.try_snapshot(visible, |_, ink| assert_eq!(ink.len(), count)) {
                    Snapshot::Ready(()) => Some(()), Snapshot::Pending => None,
                    Snapshot::Rejected => panic!("expected a drawable Surface view"),
                }
            });
            assert!(port.commit_presentation(PaintTag { generation, raster: generation }));
        }
        fn circle(port: &BridgePort, generation: u64) -> Selection {
            let b = port.images(false)[0].rect;
            let r = b.grow(-6.0); // 4 physical pixels inside the edges at minimum zoom
            let path = [(r.x0, r.y0), (r.x1, r.y0), (r.x1, r.y1), (r.x0, r.y1)];
            let view = port.bridge.frame().unwrap().tag.spec.viewport;
            for (x, y) in path {
                let (px, py) = view.to_view(x, y).unwrap();
                assert!((0.0..2032.0).contains(&px) && (0.0..1776.0).contains(&py));
            }
            let s = port.lasso(generation, &path).unwrap().unwrap();
            assert!(s.has_picture && s.ids.len() == 2);
            assert_eq!(s.bounds, b);
            s
        }
        fn drag(port: &mut BridgePort, generation: u64, s: Selection, path: [(f32, f32); 2]) {
            let by = s.drag(&path, 3.0).unwrap(); // 200% DPI, 2/3 px per point
            port.try_page_edit(generation, PageEdit::Transform { ids: s.ids, by }).unwrap();
            assert_eq!(ack(port), Ack::FrameRetired);
            assert_eq!(port.take_page_edit_reply(), Some(Ok(nightink::demo_bridge::PageEditResult { changed: true, ..Default::default() })));
        }

        let tmp = Temp::new();
        let (mut port, owner) = open(&tmp.path());
        let limits = Limits::new(2032, 1776, 8.0 / 3.0);
        let normal = limits.bound(limits.normal, 0., 0.);
        show(&mut port, 1, normal, 0);
        let mut dib = vec![0u8; 40];
        dib[0] = 40; dib[12] = 1; dib[14] = 32;
        dib[4..8].copy_from_slice(&400i32.to_le_bytes());
        dib[8..12].copy_from_slice(&400i32.to_le_bytes());
        dib.resize(40 + 400 * 400 * 4, 123);
        let t = ticket(&port, 1);
        assert!(port.stage_history(t.token, 1));
        let edit = Edit::Paste(nightink::image_asset::parse_dib(&dib).unwrap().into());
        assert_eq!(port.try_submit(t, &edit), Submit::Queued);
        assert_eq!(ack(&mut port), Ack::Offer(t, Disposition::Adopted));
        assert_eq!(ack(&mut port), Ack::Durable(t));
        show(&mut port, 2, normal, 0);
        let pen = ticket(&port, 2);
        assert!(port.try_begin_contact(pen.token, 2));
        wait(|| { port.try_ack(); matches!(port.work, Work::Ink { lease: Lease::Ready, .. }).then_some(()) });
        let samples = [205., 390.].map(|x| Sample { x, y: 333., p: 0.5 }).to_vec();
        let ink = Stroke { samples, width_pt: 2., color: [200; 3], highlighter: false };
        assert_eq!(port.try_submit(pen, &Edit::Ink(ink)), Submit::Queued);
        assert_eq!(ack(&mut port), Ack::Offer(pen, Disposition::Adopted));
        port.set_test_time(1_000);
        assert_eq!(ack(&mut port), Ack::Durable(pen));

        let right = limits.bound(0., PAGE_WIDTH_PT, 0.);
        assert_eq!(right.scroll_x_pt(), 24.);
        show(&mut port, 3, right, 1);
        let small = [(190., 310.), (402., 310.), (402., 350.), (190., 350.)];
        let writing = port.lasso(3, &small).unwrap().unwrap();
        assert!(!writing.has_picture && writing.ids.len() == 1);
        let selected = circle(&port, 3);
        drag(&mut port, 3, selected, [(250., 333.), (3066., 333.)]);
        close(port, owner);

        let (mut port, owner) = open(&tmp.path());
        show(&mut port, 1, right, 1);
        let selected = circle(&port, 1);
        assert_eq!(selected.bounds.x1, PAGE_WIDTH_PT as f32);
        drag(&mut port, 1, selected, [(2980., 333.), (25., 1.)]);
        let left = limits.bound(0., 0., 0.);
        show(&mut port, 2, left, 1);
        let selected = circle(&port, 2);
        assert_eq!(selected.bounds, Rect::new((0., 0.), (300., 300.)));
        let handle = selected.outline(3.0);
        drag(&mut port, 2, selected, [(handle.x1, handle.y1), (2930., 2600.)]);
        show(&mut port, 3, left, 1);
        assert_eq!(circle(&port, 3).bounds, Rect::new((0., 0.), (2400., 2400.)));
        close(port, owner);
    }

    #[test]
    fn pdf_export_does_not_hold_the_pen_or_omit_a_pending_lift() {
        use crate::demo_lifecycle::Life;
        use crate::pdf_export::PdfExport;
        use std::sync::mpsc;
        let tmp = Temp::new();
        let (mut port, owner) = open(&tmp.path());
        let (first, count, _) = frame(&mut port, 1, 800);
        assert_eq!(count, 0);
        assert!(port.commit_presentation(first));
        let before = wait(|| port.pdf_page(1).ok()).1;
        assert!(port.pdf_page(2).is_err());
        assert!(port.pdf_document(2).is_err());
        let mut life = Life::new(port.scope().unwrap(), Viewport::new(4.0 / 3.0, 0.0).unwrap(), port);
        life.show(1);
        let mut export = PdfExport::default();
        let (started, ready) = mpsc::channel();
        let (release, held) = mpsc::channel();
        export.start_with(&mut life, 1, None, move |_, bytes| {
            started.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(8)).unwrap();
            assert_eq!(bytes, nightink::export_pdf::encode_pdf(&before).unwrap());
            Ok("First.pdf".into())
        });
        ready.recv_timeout(Duration::from_secs(8)).unwrap();
        assert!(export.status().starts_with("Exporting"));
        // Submit data to the real portable bridge while the PDF worker is paused at save.
        let port = life.transport();
        let edit = ticket(port, 1);
        assert!(port.try_begin_contact(edit.token, 1));
        wait(|| { port.try_ack(); matches!(port.work, Work::Ink { lease: Lease::Ready, .. }).then_some(()) });
        assert_eq!(port.try_submit(edit, &Edit::Ink(mark([150.0]))), Submit::Queued);
        assert!(port.pdf_page(1).is_err());
        assert!(port.pdf_document(1).is_err());
        assert_eq!(ack(port), Ack::Offer(edit, Disposition::Adopted));
        assert!(port.pdf_page(1).is_err());
        assert!(port.pdf_document(1).is_err());
        port.set_test_time(1_000);
        assert_eq!(ack(port), Ack::Durable(edit));
        let (second, count, _) = frame(port, 2, 800);
        assert_eq!(count, 1);
        assert!(port.commit_presentation(second));
        let after = wait(|| port.pdf_page(2).ok()).1;
        let pdf = nightink::export_pdf::encode_pdf(&after).unwrap();
        assert!(String::from_utf8_lossy(&pdf).contains("/HL gs"));
        release.send(()).unwrap();
        wait(|| (!export.status().starts_with("Exporting")).then_some(()));
        assert_eq!(export.status(), "PDF: First.pdf");
        close(life.into_owner(crate::demo_lifecycle::ExitReason::LoopFailed).hand_to_owner().0, owner);
    }

    #[test]
    fn current_long_pdf_worker_accepts_a_page_past_the_a4_limit() {
        let tmp = Temp::new();
        let path = tmp.path();
        let mut editor = Editor::open(&path, 0).unwrap();
        editor.set_lines(nightink::model::Lines::Blank, 1).unwrap();
        let mut ink = mark([100.]);
        ink.width_pt = 2.;
        ink.samples[0].y = 960_000.;
        let token = editor.reserve_contact(1, 2).unwrap();
        editor.accept_stroke(token, ink, 3).unwrap();
        assert!(matches!(editor.close(700), CloseOutcome::Closed(r) if r.clean()));

        let (mut port, owner) = open(&path);
        let scope = port.scope().unwrap();
        let viewport = Viewport::new(4.0 / 3.0, 0.0).unwrap();
        let visible = Visible { scope, generation: 1, viewport, width: 800, height: 400 };
        wait(|| {
            port.try_ack();
            match port.try_snapshot(visible, |_, strokes| assert!(strokes.is_empty())) {
                Snapshot::Ready(()) => Some(()),
                Snapshot::Pending => None,
                Snapshot::Rejected => panic!("expected a blank viewport above the distant mark"),
            }
        });
        assert!(port.commit_presentation(PaintTag { generation: 1, raster: 1 }));
        let map = wait(|| port.overview(1)).unwrap();
        assert!(map.truncated());
        assert!(port.pdf_page(1).is_err() && port.pdf_document(1).is_ok());
        let mut life = crate::demo_lifecycle::Life::new(scope, viewport, port);
        life.show(1);
        let mut export = crate::pdf_export::PdfExport::default();
        export.start_with(&mut life, 1, None, |_, _| panic!("must not save an A4 prefix"));
        assert_eq!(export.status(), "Page too large to export as PDF");
        export.mode = nightink::export_layout::ExportMode::Continuous;
        export.start_with(&mut life, 1, None, |_, bytes| {
            let pdf = String::from_utf8_lossy(bytes);
            assert!(pdf.starts_with("%PDF-1.6") && pdf.contains("/Count 1 "));
            assert!(pdf.contains(&format!("/UserUnit {:.9} ", 960_037.5 / 14_400.0)));
            Ok("Long.pdf".into())
        });
        wait(|| (!export.status().starts_with("Exporting")).then_some(()));
        assert_eq!(export.status(), "PDF: Long.pdf");
        assert!(life.transport().overview(1).unwrap().unwrap().same(&map));
        assert!(life.transport().pdf_page(1).is_err());
        close(life.into_owner(crate::demo_lifecycle::ExitReason::LoopFailed).hand_to_owner().0, owner);
    }

    #[test]
    fn long_pdf_mode_applies_to_the_open_page_section_and_notebook() {
        use crate::demo_lifecycle::Life;
        use crate::pdf_export::PdfExport;
        use nightink::export_layout::ExportMode;
        let tmp = Temp::new();
        let path = tmp.path();
        let mut editor = Editor::open(&path, 0).unwrap();
        let mut ink = mark([100.]);
        ink.width_pt = 2.;
        ink.samples[0].y = 1700.;
        let token = editor.reserve_contact(1, 1).unwrap();
        editor.accept_stroke(token, ink, 2).unwrap();
        assert!(matches!(editor.close(700), CloseOutcome::Closed(r) if r.clean()));
        let db = Db::open_existing(&path).unwrap();
        let book = db.int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
        let section = db.int("SELECT id FROM node WHERE kind=2", &[]).unwrap().unwrap();
        db.run("INSERT INTO node VALUES(100,?,3,'Blank',1,0,'',0,0,NULL,'')", &[section.into()]).unwrap();
        drop(db);
        let (mut port, owner) = open(&path);
        let (paint, _, _) = frame(&mut port, 1, 800);
        assert!(port.commit_presentation(paint));
        let a4 = wait(|| port.pdf_page(1).ok()).1;
        assert_eq!(a4.sheets().len(), 3);
        let mut life = Life::new(port.scope().unwrap(), Viewport::new(4.0 / 3.0, 0.0).unwrap(), port);
        life.show(1);
        let mut export = PdfExport::default();
        assert_eq!(export.mode, ExportMode::A4);
        export.mode = ExportMode::Continuous;
        for (root, count) in [(None, 1), (Some(section), 2), (Some(book), 2)] {
            export.start_with(&mut life, 1, root.map(PdfTarget::Collection), move |_, bytes| {
                let pdf = String::from_utf8_lossy(bytes);
                assert!(pdf.contains(&format!("/Count {count} ")));
                assert!(pdf.contains("/MediaBox [0 0 595.280000000 1737.500000000]"));
                Ok("Long.pdf".into())
            });
            wait(|| (!export.status().starts_with("Exporting")).then_some(()));
            assert_eq!(export.status(), "PDF: Long.pdf");
        }
        assert_eq!(life.transport().pdf_page(1).unwrap().1.end_guides(), a4.end_guides());
        close(life.into_owner(crate::demo_lifecycle::ExitReason::LoopFailed).hand_to_owner().0, owner);
    }

    #[test]
    fn pdf_collection_never_saves_a_prefix_or_mutates_the_library() {
        use crate::demo_lifecycle::Life;
        use crate::pdf_export::PdfExport;
        use nightink::export_layout::MAX_LOGICAL_PAGES;
        let tmp = Temp::new();
        let path = tmp.path();
        let editor = Editor::open(&path, 0).unwrap();
        assert!(matches!(editor.close(0), CloseOutcome::Closed(r) if r.clean()));
        let db = Db::open_existing(&path).unwrap();
        let book = db.int("SELECT id FROM node WHERE kind=1", &[]).unwrap().unwrap();
        let section = db.int("SELECT id FROM node WHERE kind=2", &[]).unwrap().unwrap();
        db.exec(&format!("INSERT INTO node VALUES
            (100,{book},2,'Broken',1,0,'',0,0,NULL,''),
            (101,100,3,'Blank',0,0,'',0,0,NULL,''),
            (102,100,3,'Broken',1,0,'',0,0,NULL,''),
            (103,{book},2,'Empty',2,0,'',0,0,NULL,''),
            (104,{book},2,'Large',3,0,'',0,0,NULL,''),
            (105,{section},3,'Blank',1,0,'',0,0,NULL,'');
            INSERT INTO item VALUES(200,102,1,1,0,0,1,1,0,NULL,0,x'FF');
            WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<{MAX_LOGICAL_PAGES})
            INSERT INTO node SELECT 300+i,104,3,'',i,0,'',0,0,NULL,'' FROM n")).unwrap();
        drop(db);
        let (mut port, owner) = open(&path);
        let (paint, _, _) = frame(&mut port, 1, 800);
        assert!(port.commit_presentation(paint));
        let mut life = Life::new(port.scope().unwrap(), Viewport::new(4.0 / 3.0, 0.0).unwrap(), port);
        life.show(1);
        let mut export = PdfExport::default();
        let db = Db::open_existing(&path).unwrap();
        let version = || db.int("PRAGMA data_version", &[]).unwrap().unwrap();
        let before = version();
        for (root, message) in [(100, "Page 2 could not be read or drawn".to_owned()),
                                (103, "This section has no pages".into()),
                                (104, "Too much for one PDF. Try fewer pages.".into())] {
            export.start_with(&mut life, 1, Some(PdfTarget::Collection(root)), |_, _| panic!("must never attempt a write"));
            wait(|| (!export.status().starts_with("Exporting")).then_some(()));
            assert_eq!(export.status(), message);
        }
        export.start_with(&mut life, 1, Some(PdfTarget::Collection(section)), |title, bytes| {
            assert_eq!(title, "Notes");
            assert!(String::from_utf8_lossy(bytes).contains("/Count 2 "));
            Ok("Notes.pdf".into())
        });
        let mut saw_count = false;
        wait(|| {
            let status = export.status();
            saw_count |= status == "Exporting 2 pages…";
            (!status.starts_with("Exporting")).then_some(())
        });
        assert_eq!(export.status(), "PDF: Notes.pdf");
        assert!(saw_count);
        assert_eq!(version(), before);
        close(life.into_owner(crate::demo_lifecycle::ExitReason::LoopFailed).hand_to_owner().0, owner);
    }

    #[test]
    fn normal_close_saves_ink_before_waiting_for_a_large_pdf() {
        use crate::demo_lifecycle::Life;
        use crate::pdf_export::PdfExport;
        use nightink::model::{encode_ink, Item};
        use std::io::Write;
        use std::sync::mpsc;
        let tmp = Temp::new();
        let path = tmp.path();
        let editor = Editor::open(&path, 0).unwrap();
        assert!(matches!(editor.close(0), CloseOutcome::Closed(r) if r.clean()));
        let db = Db::open_existing(&path).unwrap();
        let section = db.int("SELECT id FROM node WHERE kind=2", &[]).unwrap().unwrap();
        db.run("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<39)
            INSERT INTO node SELECT 100+i,?,3,'',i,0,'',0,0,NULL,'' FROM n", &[section.into()]).unwrap();
        let item = Item::ink(1, 1, mark((0..32).map(|k| 90. + 10. * k as f32)));
        let b = item.bounds;
        let data = encode_ink(item.stroke().unwrap());
        db.run("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<12)
            INSERT INTO item SELECT id*100+i,id,1,i,?,?,?,?,0,NULL,0,? FROM node,n WHERE id BETWEEN 101 AND 139",
            &[f64::from(b.x0).into(), f64::from(b.y0).into(), f64::from(b.x1).into(),
              f64::from(b.y1).into(), data.as_slice().into()]).unwrap();
        drop(db);
        let (mut port, owner) = open(&path);
        let (paint, _, _) = frame(&mut port, 1, 800);
        assert!(port.commit_presentation(paint));
        let mut life = Life::new(port.scope().unwrap(), Viewport::new(4.0 / 3.0, 0.0).unwrap(), port);
        life.show(1);
        let mut export = PdfExport::default();
        let (halfway, written) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let file = tmp.0.join("Notes.pdf");
        let output = file.clone();
        export.start_with(&mut life, 1, Some(PdfTarget::Collection(section)), move |_, bytes| {
            let mut f = std::fs::File::create_new(output).unwrap();
            let (head, tail) = bytes.split_at(bytes.len() / 2);
            f.write_all(head).unwrap();
            halfway.send(bytes.len()).unwrap();
            paused.recv_timeout(Duration::from_secs(8)).unwrap();
            f.write_all(tail).unwrap();
            f.sync_all().unwrap();
            Ok("Notes.pdf".into())
        });

        // The original owner must settle the next edit and close without waiting on the PDF.
        let port = life.transport();
        let edit = ticket(port, 1);
        assert!(port.try_begin_contact(edit.token, 1));
        wait(|| { port.try_ack(); matches!(port.work, Work::Ink { lease: Lease::Ready, .. }).then_some(()) });
        assert_eq!(port.try_submit(edit, &Edit::Ink(mark([150.0]))), Submit::Queued);
        assert_eq!(ack(port), Ack::Offer(edit, Disposition::Adopted));
        port.set_test_time(1_000);
        assert_eq!(ack(port), Ack::Durable(edit));
        life.begin_dispatch(true, false);
        life.end_dispatch(true, false);
        close(life.take_clean().ok().unwrap(), owner);
        let size = written.recv_timeout(Duration::from_secs(8)).unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().len(), (size / 2) as u64);
        let reopened = Editor::open(&path, 13_000).unwrap();
        assert_eq!(reopened.ink().len(), 1);
        assert_eq!(reopened.ink()[0].stroke.samples[0].x, 150.);
        assert!(matches!(reopened.close(13_001), CloseOutcome::Closed(r) if r.clean()));

        let (finished, done) = mpsc::channel();
        let launcher = std::thread::spawn(move || { export.finish_after_save(); finished.send(()).unwrap(); });
        assert_eq!(done.recv_timeout(Duration::from_millis(25)), Err(mpsc::RecvTimeoutError::Timeout));
        resume.send(()).unwrap();
        launcher.join().unwrap();
        let bytes = std::fs::read(file).unwrap();
        assert_eq!(bytes.len(), size);
        assert!(bytes.starts_with(b"%PDF-1.4") && bytes.ends_with(b"%%EOF\n"));
        assert!(String::from_utf8_lossy(&bytes).contains("/Count 40 "));
    }

    #[test]
    fn dense_off_right_band_refuses_the_extra_lift_before_publication() {
        use nightink::model::{encode_ink, Item};
        let tmp = Temp::new(); let path = tmp.path();
        let editor = Editor::open(&path, 0).unwrap();
        let page = editor.page_id().unwrap();
        assert!(matches!(editor.close(0), CloseOutcome::Closed(r) if r.clean()));
        let db = Db::open_existing(&path).unwrap();
        let off_right = Item::ink(10, 0, mark([10_000.0]));
        let b = off_right.bounds;
        let data = encode_ink(off_right.stroke().unwrap());
        db.run("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<32767) \
            INSERT INTO item SELECT i+10,?,1,i,?,?,?,?,0,NULL,0,? FROM n", &[
            page.into(), f64::from(b.x0).into(), f64::from(b.y0).into(),
            f64::from(b.x1).into(), f64::from(b.y1).into(), data.as_slice().into(),
        ]).unwrap();
        drop(db);
        let (mut port, owner) = open(&path);
        let first = frame(&mut port, 1, 800);
        assert_eq!(first.1, 0);
        assert!(port.commit_presentation(first.0));
        let accepted = ticket(&port, 10);
        assert!(port.try_begin_contact(accepted.token, first.0.generation));
        wait(|| { port.try_ack(); matches!(port.work, Work::Ink { lease: Lease::Ready, .. }).then_some(()) });
        assert_eq!(port.try_submit(accepted, &Edit::Ink(mark([150.0]))), Submit::Queued);
        assert_eq!(ack(&mut port), Ack::Offer(accepted, Disposition::Adopted));
        port.set_test_time(1_000);
        assert_eq!(ack(&mut port), Ack::Durable(accepted));
        let full = frame(&mut port, 2, 800);
        assert_eq!(full.1, 1);
        assert!(port.commit_presentation(full.0));
        let refused = ticket(&port, 11);
        assert!(port.try_begin_contact(refused.token, full.0.generation));
        wait(|| { port.try_ack(); matches!(port.work, Work::Ink { lease: Lease::Ready, .. }).then_some(()) });
        assert_eq!(port.try_submit(refused, &Edit::Ink(mark([160.0]))),
            Submit::InkNotDrawable(crate::demo_bitmap::Error::SampleLimit));
        assert!(!port.has_unverified_ink());
        wait(|| { port.try_drain(); port.try_ack(); (!port.owner_needs_settlement()).then_some(()) });
        let (_, count, same_pixels) = frame(&mut port, 3, 800);
        assert_eq!(count, 1);
        assert_eq!(same_pixels, full.2);
        close(port, owner);
        let db = Db::open_existing(&path).unwrap();
        assert_eq!(db.int("SELECT count(*) FROM item", &[]).unwrap(), Some(32_768));
        assert_eq!(db.int("SELECT count(*) FROM draft", &[]).unwrap(), Some(0));
    }

    #[test]
    fn marker_redo_requires_original_page_and_a_drawable_painted_view() {
        use nightink::library::{LibraryAction as A, LibraryKind as K, LibraryReceipt, Placement};
        use nightink::model::Id;
        let tmp = Temp::new(); let path = tmp.path();
        let mut editor = Editor::open(&path, 0).unwrap();
        let a = editor.page_id().unwrap();
        let pass = mark((0..100).map(|i| 150.0 + 3.0 * i as f32));
        for i in 1..=7 {
            let token = editor.reserve_contact(i as u64, i * 1_000).unwrap();
            editor.accept_stroke(token, pass.clone(), i * 1_000 + 1).unwrap();
            assert!(editor.flush(i * 1_000 + 700).waiting_ops == 0);
        }
        assert!(matches!(editor.close(8_000), CloseOutcome::Closed(r) if r.clean()));
        let section = Db::open_existing(&path).unwrap().int("SELECT parent FROM node WHERE id=?", &[a.into()]).unwrap();
        let mut editor = Editor::open(&path, 0).unwrap();
        let b = editor.apply_library_action(A::Create { kind: K::Page, parent: section,
            name: "Other page".into(), placement: Placement::End }, 2).unwrap().created.unwrap();
        editor.select_page(b, 3).unwrap();
        let token = editor.reserve_contact(8, 4).unwrap();
        let unrelated = Stroke { width_pt: 1.0, highlighter: false, ..mark([200.0]) };
        editor.accept_stroke(token, unrelated, 5).unwrap();
        assert_eq!(editor.flush(700).waiting_ops, 0);
        editor.select_page(a, 701).unwrap();
        assert!(matches!(editor.close(702), CloseOutcome::Closed(r) if r.clean()));

        let rows = |page: Id| {
            let db = Db::open_existing(&path).unwrap();
            let mut query = db.prepare("SELECT id,z,data FROM item WHERE page=? ORDER BY id").unwrap();
            query.bind(&[page.into()]).unwrap();
            let mut items = Vec::new();
            while query.next().unwrap() { items.push((query.int(0), query.int(1), query.blob(2).to_vec())); }
            items
        };
        let select = |port: &mut BridgePort, tag: PaintTag, id: Id| -> LibraryReceipt {
            assert!(port.commit_presentation(tag));
            let rev = port.library_version().unwrap().revision;
            port.try_library_action(rev, tag.generation, A::SelectPage { id }).unwrap();
            let reply = wait(|| { port.try_ack(); port.take_library_reply() });
            let LibraryResult::Action(Ok(receipt)) = reply.result else { panic!("expected verified page selection") };
            assert_eq!(receipt.page, Some(id));
            receipt
        };
        let before_b = rows(b);
        assert_eq!(before_b.len(), 1);
        let (mut port, owner) = open(&path);
        assert_eq!(port.scope().unwrap().page, a as u64);
        let (first, count, _) = frame(&mut port, 1, 800);
        assert_eq!(count, 7);
        assert!(port.commit_presentation(first));
        let tap = ticket(&port, 10);
        assert!(port.try_begin_contact(tap.token, first.generation));
        wait(|| { port.try_ack(); matches!(port.work, Work::Ink { lease: Lease::Ready, .. }).then_some(()) });
        // Client x=799 at 4/3 scale, close enough to the right clip to fit at 800 px.
        assert_eq!(port.try_submit(tap, &Edit::Ink(mark([599.25]))), Submit::Queued);
        assert_eq!(ack(&mut port), Ack::Offer(tap, Disposition::Adopted));
        port.set_test_time(1_000);
        assert_eq!(ack(&mut port), Ack::Durable(tap));
        let original = rows(a);
        assert_eq!(original.len(), 8);

        let (narrow, count, durable_pixels) = frame(&mut port, 2, 800);
        assert_eq!(count, 8);
        assert!(port.commit_presentation(narrow));
        let undo = ticket(&port, 11);
        assert_eq!(offer_history(&mut port, narrow, undo, History::Undo), Ack::Offer(undo, Disposition::Adopted));
        port.set_test_time(2_000);
        assert_eq!(ack(&mut port), Ack::Durable(undo));
        let without_tap = rows(a);
        assert_eq!(without_tap.as_slice(), &original[..7]);

        let (leave_a, _, _) = frame(&mut port, 3, 800);
        select(&mut port, leave_a, b);
        let (other, count, b_pixels) = frame(&mut port, 4, 1000);
        assert_eq!(count, 1);
        assert!(port.commit_presentation(other));
        let wrong_page = ticket(&port, 12);
        assert_eq!(offer_history(&mut port, other, wrong_page, History::Redo), Ack::NoChange(wrong_page));
        assert_eq!(rows(a), without_tap);
        assert_eq!(rows(b), before_b);
        assert_eq!(port.scope().unwrap().page, b as u64);
        assert!(!port.failed() && !port.owner_needs_settlement() && !port.has_unverified_ink());
        assert_eq!(port.save_warning(), Some("Nothing to redo on this page"));
        assert!(!port.commit_presentation(other));
        assert!(!port.stage_history(wrong_page.token, other.generation));
        let (leave_b, _, identical_b) = frame(&mut port, 5, 1000);
        assert_eq!(identical_b, b_pixels);
        select(&mut port, leave_b, a);

        let (wide, count, pixels) = frame(&mut port, 6, 1000);
        assert_eq!(count, 7);
        assert!(port.commit_presentation(wide));
        let redo = ticket(&port, 13);
        assert_eq!(offer_history(&mut port, wide, redo, History::Redo), Ack::NoChange(redo));
        assert_eq!(rows(a), without_tap);
        assert_eq!(rows(b), before_b);
        assert!(!port.failed() && !port.owner_needs_settlement() && !port.has_unverified_ink());
        assert!(port.save_warning().unwrap().contains("drawing limits"));
        assert!(!port.commit_presentation(wide));
        assert!(!port.stage_history(redo.token, wide.generation));
        let (_, count, same_pixels) = frame(&mut port, 7, 1000);
        assert_eq!(count, 7);
        assert_eq!(same_pixels, pixels);

        let (fresh, _, _) = frame(&mut port, 8, 800);
        assert!(port.commit_presentation(fresh));
        let retry = ticket(&port, 14);
        assert_eq!(offer_history(&mut port, fresh, retry, History::Redo), Ack::Offer(retry, Disposition::Adopted));
        port.set_test_time(3_000);
        assert_eq!(ack(&mut port), Ack::Durable(retry));
        let (_, count, redone_pixels) = frame(&mut port, 9, 800);
        assert_eq!(count, 8);
        assert_eq!(redone_pixels, durable_pixels);
        close(port, owner);
        assert_eq!(rows(a), original);
        assert_eq!(rows(b), before_b);
    }
}
