//! Nonblocking translation of the exact native lifecycle into the actual Editor bridge.
//! At most one reservation/operation is outstanding in this port; Bridge owns the one-slot lanes.
use crate::demo_adapter::{DesktopPort, Snapshot, Visible};
use crate::demo_lifecycle::{
    valid_stroke, Ack, Disposition, Edit, History, Port, Scope, Submit, Ticket, Token,
};
use crate::ink::Stroke;
use nightink::demo_bridge::{
    Bridge, ContactKey, Direction, FrameTag, HistoryKey, Quit, SavePhase, TryError, Update,
    ViewSpec,
};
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

pub struct BridgePort {
    bridge: Bridge,
    scope: Scope,
    frame: Option<(Visible, FrameTag, FrameState)>,
    presented: Option<FrameTag>,
    work: Work,
    history_offer: Option<(Token, FrameTag)>,
    failed: bool,
    save_warning: Option<&'static str>,
    #[cfg(test)]
    injected_time: Option<i64>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

impl BridgePort {
    /// Only after the launcher's exact successful Open reply, off the window event thread.
    pub fn opened(bridge: Bridge) -> Option<Self> {
        let s = bridge.scope()?;
        let scope = Scope {
            session: s.opening,
            library: s.opening,
            page: u64::try_from(s.page).ok()?,
        };
        Some(Self {
            bridge,
            scope,
            frame: None,
            presented: None,
            work: Work::Idle,
            history_offer: None,
            failed: false,
            save_warning: None,
            #[cfg(test)]
            injected_time: None,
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
    #[cfg(test)]
    pub(crate) fn failed(&self) -> bool {
        self.failed
    }
    fn available(&self, generation: u64) -> Option<FrameTag> {
        let (visible, actual, FrameState::Ready) = self.frame? else {
            return None;
        };
        (!self.failed
            && visible.generation == generation
            && self.presented == Some(actual)
            && matches!(self.work, Work::Idle))
        .then_some(actual)
    }
    fn forget_frame(&mut self) {
        self.revoke_presentation();
        self.frame = None;
    }
    fn settle_reply(&mut self, reply: Update) -> Option<Ack> {
        match (self.work, reply) {
            (_, Update::Idle | Update::StaleFrame(_)) => None,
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
                        self.work = Work::History {
                            key,
                            ticket,
                            adopted: true,
                        };
                        Some(Ack::Offer(ticket, Disposition::Adopted))
                    }
                    Ok(false) => {
                        self.work = Work::Idle;
                        Some(Ack::NoChange(ticket))
                    }
                    // Do not assume a failed write was a harmless no-op. Retain the intent and owner.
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
            ) => self.canonical(
                ticket,
                s.ink.filter(|a| a.key == key).map(|a| a.phase),
                s.save.blocked.is_some(),
            ),
            (
                Work::History {
                    key,
                    ticket,
                    adopted: true,
                },
                Update::Status(s),
            ) => self.canonical(
                ticket,
                s.history.filter(|a| a.key == key).map(|a| a.phase),
                s.save.blocked.is_some(),
            ),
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
                    blocked.then_some("Save blocked; original owner keeps retrying");
                None
            }
            _ => {
                self.failed = true;
                self.save_warning = Some(if phase == Some(SavePhase::Refused) {
                    "Permanent save refusal; handoff is not a save"
                } else {
                    "Canonical save unverified; no replay"
                });
                Some(Ack::DrainFailed(ticket))
            }
        }
    }
}

impl Port for BridgePort {
    fn try_begin_contact(&mut self, token: Token, generation: u64) -> bool {
        if token.scope != self.scope {
            return false;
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
        if token.scope != self.scope || self.history_offer.is_some() {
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
    fn commit_presentation(&mut self, generation: u64) -> bool {
        let Some((visible, tag, FrameState::Ready)) = self.frame else {
            return false;
        };
        if self.failed || visible.generation != generation {
            return false;
        }
        if self.bridge.mark_presented(tag).is_err() {
            return false;
        }
        self.presented = Some(tag);
        true
    }
    fn revoke_presentation(&mut self) {
        self.presented = None;
        self.history_offer = None;
        self.bridge.revoke_presentation();
    }
    fn owner_needs_settlement(&self) -> bool {
        self.failed || !matches!(self.work, Work::Idle)
    }

    fn try_submit(&mut self, ticket: Ticket, edit: &Edit) -> Submit {
        if ticket.token.scope != self.scope {
            return Submit::Rejected;
        }
        match (edit, self.work) {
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
                        if self
                            .bridge
                            .publish_captured_lift(key, Arc::new(stroke.clone()))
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
            (Edit::History(action), Work::Idle) if !self.failed => {
                let Some((token, tag)) = self.history_offer else {
                    return Submit::Rejected;
                };
                if token != ticket.token || self.presented != Some(tag) {
                    return Submit::Rejected;
                }
                let dir = match action {
                    History::Undo => Direction::Undo,
                    History::Redo => Direction::Redo,
                };
                match self.bridge.try_history(dir, self.now()) {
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

impl DesktopPort for BridgePort {
    fn scope(&self) -> Scope {
        self.scope
    }
    fn has_unverified_ink(&self) -> bool {
        self.bridge.held_ink().is_some()
    }
    fn save_warning(&self) -> Option<&'static str> {
        self.save_warning.or_else(|| {
            self.failed
                .then_some("Editor connection or proof failed; no replay")
        })
    }
    fn try_unverified<R>(
        &self,
        wanted: Visible,
        lift: Option<&Stroke>,
        consume: impl FnOnce(&[&Stroke], &Stroke) -> R,
    ) -> Option<R> {
        if self.failed || wanted.scope != self.scope {
            return None;
        }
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
    fn try_snapshot<R>(
        &mut self,
        wanted: Visible,
        consume: impl FnOnce(Visible, &[&Stroke]) -> R,
    ) -> Snapshot<R> {
        if self.failed || wanted.scope != self.scope {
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

fn with_strokes<R>(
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
        accepted: [Option<Ticket>; MAX_ACCEPTED],
        unpublished: Option<(ContactKey, Stroke)>,
        incomplete_cancelled: bool,
        no_window_report: bool,
    }

    impl FrontCustody {
        pub(crate) fn from_window(
            pending: Option<Pending>,
            accepted: [Option<Ticket>; MAX_ACCEPTED],
            incomplete_cancelled: bool,
        ) -> Self {
            Self {
                pending,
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
            if let Some(pending) = &self.pending {
                match pending.edit {
                    Edit::Ink(_) => {
                        say("A whole completed stroke from the window remains in memory.")
                    }
                    Edit::History(_) => {
                        say("A pending history request from the window remains in memory.")
                    }
                }
                if matches!(pending.hold, Hold::InFlight | Hold::Uncertain) {
                    say("The pending request's adoption is unconfirmed; do not replay it.");
                }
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
