//! The shelf reads at most one snapshot window at a time. Only an explicit
//! Bring back starts an immutable selection. The editor sees one page at a
//! time, never an open backup or any work from the input thread.
use super::{browser::Browser, shelf::Tile, *};
use crate::demo_adapter::DesktopPort;
use crate::demo_lifecycle::{Close, Life};
use nightink::backup::restore::{self, Browse, Day, Entry, Prepared, Selection};
use nightink::demo_bridge::{LibraryResult, LibraryScope};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Command {
    Open,
    Back,
    Day(usize),
    Row(Id),
    Step(usize),
    Bring(u64),
    Cancel(u64),
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Icon {
    Date,
    Book([u8; 3]),
    Section([u8; 3]),
    Page(i32),
}

enum Reply {
    Days(Vec<Day>),
    Window(Browse, Vec<Entry>, bool),
    Ready(Prepared),
}
type Read = Result<Reply, &'static str>;
// Every donor/window change and tick edit retires the previous Bring command.
// A new run owns one stable Cancel ID until its last confirmed reply.
#[derive(Debug)]
struct Revision(u64);
impl Default for Revision {
    fn default() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(PartialEq, Eq)]
struct Progress {
    geometry: Geometry,
    heading: Box2,
    cancel: Box2,
    guard: u64,
}

#[derive(Default)]
pub(crate) struct Panel {
    revision: Revision,
    cancel_after_page: bool,
    progress_shown: Option<(Progress, Instant)>,
    rearm: bool,
    path: PathBuf,
    days: Vec<Day>,
    day: Option<usize>,
    browse: Option<Browse>,
    book: Option<Entry>,
    section: Option<Entry>,
    rows: Vec<Entry>,
    offset: usize,
    first: usize,
    more: bool,
    ticks: BTreeSet<Id>,
    reading: Option<Receiver<Read>>,
    message: String,
    warning: bool,
    owner: Option<LibraryScope>,
    ready: Option<Prepared>,
    sent: bool,
    done: usize,
    total: usize,
    first_page: Option<Id>,
    wait: Option<Instant>,
}

fn pages(n: usize) -> String {
    if n == 1 {
        "1 page".into()
    } else {
        format!("{n} pages")
    }
}
impl Panel {
    fn start(path: &Path) -> Self {
        let mut p = Self {
            path: path.to_owned(),
            ..Default::default()
        };
        p.load(0);
        p
    }
    fn read(&mut self, work: impl FnOnce() -> Read + Send + 'static) {
        self.message.clear();
        self.warning = false;
        let (tx, rx) = mpsc::channel();
        self.reading = Some(rx);
        // A retired selection drops its channel. The worker has no route to
        // the writer, so a late reply can never perform an edit.
        let _ = std::thread::Builder::new()
            .name("Read backup".into())
            .spawn(move || {
                let _ = tx.send(work());
            });
    }
    fn load(&mut self, first: usize) {
        self.revision = Revision::default();
        self.done = 0;
        self.total = 0;
        self.rows.clear();
        self.more = false;
        self.first = first;
        self.offset = first / 64 * 64;
        if let Some(i) = self.day {
            let day = self.days[i].clone();
            let prior = self.browse.clone();
            let parent = self.section.as_ref().or(self.book.as_ref()).map(|e| e.id);
            let offset = self.offset;
            self.read(move || {
                let browse = match prior {
                    Some(b) => b,
                    None => day.browse()?,
                };
                let (rows, more) = browse.window(parent, offset)?;
                Ok(Reply::Window(browse, rows, more))
            });
        } else {
            let path = self.path.clone();
            self.read(move || restore::dates(&path).map(Reply::Days));
        }
    }
    pub(super) fn dismiss(&self) -> Command {
        if self.owner.is_some() {
            Command::Cancel(self.revision.0)
        } else {
            Command::Back
        }
    }
    fn release(&mut self) {
        // A cancelled or completed selection can hold thousands of rows.
        if let Some(ready) = self.ready.take() {
            let _ = std::thread::Builder::new()
                .name("Release backup".into())
                .spawn(move || drop(ready));
        }
    }
    fn stop(&mut self, reason: &str) {
        self.revision = Revision::default();
        self.cancel_after_page = false;
        self.reading = None;
        self.owner = None;
        self.release();
        self.sent = false;
        self.warning = true;
        self.message = if self.done == 0 {
            reason.into()
        } else {
            let reason = match reason {
                "Cancelled. Nothing brought back." => "Cancelled.",
                "Busy. Nothing brought back." | "Library busy. Nothing changed." => "Library busy.",
                "Nothing changed. Check the list." => "Check the list.",
                "Nothing brought back." => "Stopped.",
                other => other,
            };
            format!("{reason} {} of {} pages back.", self.done, self.total)
        };
    }
    fn command(&mut self, c: Command, scope: LibraryScope) -> bool {
        if self.owner.is_some() {
            if c == Command::Cancel(self.revision.0) {
                if self.sent { self.cancel_after_page = true; }
                else { self.stop("Cancelled. Nothing brought back."); }
            }
            return true;
        }
        if c == Command::Back {
            self.ticks.clear();
            if self.section.take().is_none() && self.book.take().is_none() {
                if self.day.take().is_none() {
                    return false;
                }
                self.browse = None;
            }
            self.load(0);
            return true;
        }
        if self.reading.is_some() {
            return true;
        }
        match c {
            Command::Day(i)
                if self.day.is_none()
                    && self.days.get(i).is_some_and(|d| d.unavailable.is_none()) =>
            {
                self.day = Some(i);
                self.load(0);
            }
            Command::Row(id) => {
                if let Some(row) = self.rows.iter().find(|r| r.id == id).cloned() {
                    self.message.clear();
                    if self.section.is_some() {
                        self.revision = Revision::default();
                        if !self.ticks.remove(&id) {
                            self.ticks.insert(id);
                        }
                    } else {
                        if self.book.is_some() {
                            self.section = Some(row);
                        } else {
                            self.book = Some(row);
                        }
                        self.load(0);
                    }
                }
            }
            Command::Step(i) => {
                if self.day.is_some() && (i < self.offset || i >= self.offset + self.rows.len()) {
                    self.load(i);
                } else {
                    self.first = i;
                }
            }
            Command::Bring(revision) if revision == self.revision.0 && !self.rows.is_empty() => {
                if let (Some(browse), Some(book)) = (self.browse.clone(), &self.book) {
                    let selection = Selection {
                        book: book.id,
                        section: self.section.as_ref().map(|s| s.id),
                        pages: self.ticks.iter().copied().collect(),
                    };
                    self.revision = Revision::default();
                    self.progress_shown = None;
                    self.rearm = false;
                    self.cancel_after_page = false;
                    self.owner = Some(scope);
                    self.done = 0;
                    self.total = 0;
                    self.first_page = None;
                    self.read(move || browse.prepare(selection).map(Reply::Ready));
                }
            }
            _ => (),
        }
        true
    }
    fn receive(&mut self) -> bool {
        let Some(rx) = &self.reading else {
            return false;
        };
        let reply = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return false,
            Err(_) => Err("Cannot open the backup."),
        };
        self.reading = None;
        match reply {
            Err(problem) => {
                if self.browse.is_none() {
                    if let Some(i) = self.day {
                        self.days[i].unavailable = Some(problem);
                    }
                }
                self.stop(problem);
            }
            Ok(Reply::Days(days)) => self.days = days,
            Ok(Reply::Window(b, rows, more)) => {
                self.browse = Some(b);
                self.rows = rows;
                self.more = more;
            }
            Ok(Reply::Ready(p)) => {
                self.total = p.count();
                self.ready = Some(p);
                self.wait = None;
            }
        }
        true
    }
    fn header(&self) -> &str {
        if let Some(entry) = self.section.as_ref().or(self.book.as_ref()) {
            &entry.name
        } else if let Some(i) = self.day {
            &self.days[i].short
        } else {
            "Backups"
        }
    }
    fn progress(&self) -> String {
        if self.total == 0 { "Bringing back…".into() }
        else { format!("Bringing back {}…", pages(self.total)) }
    }

    fn accepts(&self, command: Command) -> bool {
        match command {
            Command::Bring(id) => self.owner.is_none() && self.reading.is_none()
                && self.revision.0 == id && self.book.is_some() && !self.rows.is_empty(),
            Command::Cancel(id) => self.owner.is_some() && self.revision.0 == id && !self.cancel_after_page,
            _ => self.owner.is_none(),
        }
    }

    fn pause(&mut self) {
        self.progress_shown = None;
        self.rearm = true;
    }

    pub(super) fn fit(&mut self, m: Metrics, w: i32, h: i32, auto: bool, controls_only: bool) {
        if self.owner.is_none() { return; }
        let changed = self.progress_shown.as_ref().map_or(auto, |(p, _)| {
            p.geometry.metrics != m || p.geometry.client().w != w || p.geometry.client().h != h
        });
        if changed || controls_only || w < m.min_client().0 || h < m.px(180) { self.pause(); }
    }

    fn visible_progress(&self, scene: &Chrome, proof: &paint::PanelPaint) -> Option<Progress> {
        let geometry = scene.geometry;
        let client = geometry.client();
        let m = geometry.metrics;
        let canvas = geometry.canvas;
        let usable = |r: Box2| r.x >= 0 && r.y >= canvas.y && r.w >= m.px(40) && r.h >= m.px(40)
            && r.x + r.w <= client.w && r.y + r.h <= client.h
            && (r.x + r.w <= canvas.x || r.x >= canvas.x + canvas.w);
        let heading = scene.cells.iter().find(|c| c.nav == Some(Nav::Shelf(Tile::Progress)))?;
        let action = Command::Cancel(self.revision.0);
        let (i, button) = scene.cells.iter().enumerate().find(|(_, c)| c.action == Some(Act::Backup(action)))?;
        let cancel = button.rect;
        let (x, y) = (f64::from(cancel.x + cancel.w / 2), f64::from(cancel.y + cancel.h / 2));
        if !self.accepts(action) || !scene.has_bitmap || !usable(heading.rect) || !usable(cancel)
            || heading.rect.y + heading.rect.h > cancel.y || heading.text != self.progress()
            || scene.hit(x, y) != Some(i)
        { return None; }
        Some(Progress { geometry, heading: heading.rect, cancel, guard: proof.guard(scene, button)? })
    }

    fn note_progress(&mut self, scene: &Chrome, proof: &paint::PanelPaint, now: Instant) {
        let Some(view) = self.visible_progress(scene, proof) else { self.pause(); return };
        if let Some((old, _)) = &self.progress_shown {
            if *old == view { return; }
            self.rearm = true;
        }
        self.progress_shown = Some((view, now));
    }

    // A quick two-page job must leave a real opportunity to stop after page one.
    // Count from accepted progress, not the owner reply or a speculative layout.
    fn can_submit(&self, now: Instant) -> bool {
        if self.sent || self.cancel_after_page { return false; }
        let Some((_, shown)) = &self.progress_shown else { return false };
        let delay = if self.rearm { Duration::from_secs(1) } else { Duration::from_millis(200) };
        if now.saturating_duration_since(*shown) < delay { return false; }
        self.wait.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(150))
    }

    fn button(&self) -> String {
        if let Some(s) = &self.section {
            if self.ticks.is_empty() {
                format!("Bring back all {}", pages(s.count))
            } else {
                format!("Bring back {}", pages(self.ticks.len()))
            }
        } else {
            "Bring back this notebook".into()
        }
    }
    pub(super) fn paint(&self, out: &mut Chrome, area: Box2, compact: bool) {
        let m = out.geometry.metrics;
        let act = |cmd| Some(Act::Backup(cmd));
        let mut head = Box2 {
            h: m.px(if compact { 44 } else { 60 }),
            ..area
        };
        let bottom = area.y + area.h;
        let pad = m.px(if compact { 8 } else { 12 });
        let foot = Box2 {
            x: area.x + pad,
            w: area.w - 2 * pad,
            h: m.px(if compact { 40 } else { 44 }),
            y: bottom - m.px(if compact { 44 } else { 52 }),
        };
        let small = area.h < m.px(188);
        let line = m.px(if compact { 48 } else { 56 });
        if self.owner.is_some() {
            out.tile(head, self.progress(), Tile::Progress, None, false);
            let label = if self.cancel_after_page { "Stopping after this page…" } else { "Cancel" };
            out.tile(foot, label, Tile::Bring,
                (!self.cancel_after_page).then_some(Act::Backup(Command::Cancel(self.revision.0))), false);
            return;
        }
        let bring = self.book.is_some() && self.reading.is_none() && !self.rows.is_empty();
        if small && bring {
            head.w = m.px(56);
        }
        out.tile(
            head,
            if small && bring { "" } else { self.header() },
            Tile::Back,
            act(Command::Back),
            false,
        );
        let mut y = head.y + head.h;
        let mut end = bottom;
        if bring {
            let button = if small {
                Box2 {
                    x: area.x + head.w,
                    w: area.w - head.w - pad,
                    ..head
                }
            } else {
                end = foot.y - m.px(4);
                foot
            };
            let label = if small {
                match &self.section {
                    None => "Bring back notebook".into(),
                    Some(s) if self.ticks.is_empty() => format!("Bring back all {}", s.count),
                    Some(_) => format!("Bring back {}", self.ticks.len()),
                }
            } else {
                self.button()
            };
            out.tile(button, label, Tile::Bring, act(Command::Bring(self.revision.0)), false);
        }
        let count = if self.day.is_none() {
            self.days.len()
        } else {
            self.offset + self.rows.len()
        };
        let mut hint = |at: i32, text: &str, warning: bool| {
            let r = Box2 {
                x: area.x + pad,
                w: area.w - pad * 2,
                y: at,
                h: m.px(22),
            };
            if at + r.h <= bottom {
                out.tile(
                    r,
                    text,
                    if warning {
                        Tile::Notice
                    } else {
                        Tile::Question
                    },
                    None,
                    false,
                );
            }
        };
        if self.reading.is_some() {
            hint(y, "Opening the backup…", false);
            return;
        }
        if !self.message.is_empty() {
            if self.message == "Too much at once. Choose fewer pages." {
                hint(y, "Too much at once.", true);
                hint(y + m.px(22), "Choose fewer pages.", true);
                y += m.px(46);
            } else {
                hint(y, &self.message, self.warning);
                y += m.px(24);
            }
            if small {
                return;
            }
        }
        if count <= self.offset {
            if !self.message.is_empty() {
                return;
            }
            if self.day.is_none() {
                hint(y + m.px(6), "No backup yet.", false);
                hint(y + m.px(26), "Davaat makes one a day.", false);
            } else {
                hint(y, "Nothing here.", false);
            }
            return;
        }
        if end - y < line {
            return;
        }
        let start = self.first.clamp(self.offset, count - 1);
        let paged = start > 0 || self.more || (count - start) as i32 * line > end - y;
        let side = paged && end - y < line + m.px(44);
        if paged && !side {
            end -= m.px(44);
        }
        let stop = count.min(start + ((end - y) / line) as usize);
        if paged {
            let h = if side { line } else { m.px(44) };
            let w = if side { m.px(44) } else { area.w / 2 };
            let pager = Box2 {
                x: area.x,
                y: if side { y } else { end },
                w,
                h,
            };
            if start > 0 {
                out.nav(
                    pager,
                    if side { "‹" } else { "Earlier" },
                    if side {
                        Nav::Shelf(Tile::Bring)
                    } else {
                        Nav::Earlier
                    },
                    act(Command::Step(start.saturating_sub(
                        (stop - start).min(start - self.offset).max(1),
                    ))),
                    false,
                );
            }
            if stop < count || self.more {
                out.nav(
                    Box2 {
                        x: area.x + area.w - w,
                        ..pager
                    },
                    if side { "›" } else { "More" },
                    if side {
                        Nav::Shelf(Tile::Bring)
                    } else {
                        Nav::Later
                    },
                    act(Command::Step(stop)),
                    false,
                );
            }
        }
        for i in start..stop {
            let gap = if side { m.px(44) } else { 0 };
            let rect = Box2 {
                x: area.x + gap,
                y,
                h: line,
                w: area.w - gap * 2,
            };
            let (name, subtitle, icon, cmd, checked, missing) = if self.day.is_none() {
                let day = &self.days[i];
                (
                    day.name.as_str(),
                    if let Some(problem) = day.unavailable {
                        problem.into()
                    } else {
                        day.time.clone()
                    },
                    Icon::Date,
                    day.unavailable.is_none().then_some(Command::Day(i)),
                    false,
                    false,
                )
            } else {
                let row = &self.rows[i - self.offset];
                let (name, icon, sub) = if self.section.is_some() {
                    (
                        if row.name.is_empty() {
                            "Untitled page"
                        } else {
                            row.name.as_str()
                        },
                        Icon::Page(row.level.clamp(0, 2) as i32),
                        String::new(),
                    )
                } else if self.book.is_some() {
                    (
                        row.name.as_str(),
                        Icon::Section(row.color),
                        pages(row.count),
                    )
                } else {
                    (
                        row.name.as_str(),
                        Icon::Book(row.color),
                        if row.count == 1 {
                            "1 section".into()
                        } else {
                            format!("{} sections", row.count)
                        },
                    )
                };
                (
                    name,
                    row.note.map(String::from).unwrap_or(sub),
                    icon,
                    Some(Command::Row(row.id)),
                    self.ticks.contains(&row.id),
                    row.note == Some("Not in your notes now"),
                )
            };
            out.tile(rect, name, Tile::Backup(icon), cmd.and_then(act), checked);
            let cell = out.cells.last_mut().unwrap();
            cell.subtitle = Some(subtitle.into());
            if cmd.is_none() {
                cell.role = Role::Disabled;
            } else if missing {
                cell.role = Role::Warning;
            }
            y += line;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LossRoute { Direct, Paused(u64) }

impl Browser {
    // The donor read cannot write. Only a stable, unsent run may pause for this command.
    fn paused_run(&self) -> Option<u64> {
        let p = self.shelf.backups.as_ref()?;
        let id = p.revision.0;
        (p.owner.is_some() && p.owner == self.scope && !p.sent
            && p.accepts(Command::Cancel(id))).then_some(id)
    }

    pub(crate) fn loss_route(&self, life: &mut Life<impl DesktopPort>) -> Option<LossRoute> {
        if !life.loss_needs_ack() || !self.can_change(life) || life.save_failed()
            || life.transport().failed() || life.transport().owner_needs_settlement()
            || life.transport().library_action_in_flight() { return None; }
        match self.dismissal() {
            None if !self.transferring() => Some(LossRoute::Direct),
            Some(Act::Backup(Command::Cancel(id))) if self.paused_run() == Some(id) => Some(LossRoute::Paused(id)),
            _ => None,
        }
    }

    pub(crate) fn prepare_loss_key(&mut self, life: &mut Life<impl DesktopPort>, captured: Option<LossRoute>) -> bool {
        if captured.is_none() || captured != self.loss_route(life) { return false; }
        if matches!(captured, Some(LossRoute::Paused(_))) { self.pause_backup(); }
        true
    }

    // Unlike Esc, the explicit OK button never dismisses a menu.
    pub(crate) fn ok_run(&self) -> Option<Option<u64>> {
        if self.action_pending || self.reading_lists() || matches!(self.status, Status::Uncertain)
            || matches!(self.query_status, Status::Uncertain) { return None; }
        if self.transferring() { self.paused_run().map(Some) } else { Some(None) }
    }

    pub(crate) fn transferring(&self) -> bool {
        self.shelf
            .backups
            .as_ref()
            .is_some_and(|b| b.owner.is_some())
    }
    pub(crate) fn open_backups(&mut self, path: &Path) {
        if self.trash
            && self.form.is_none()
            && !self.action_pending
            && self.scope.is_some_and(|s| s.page.is_some())
        {
            self.shelf.backups = Some(Panel::start(path));
            self.restore_message.clear();
        }
    }
    pub(super) fn restore_hit(&self, action: &Act) -> Option<crate::demo_lifecycle::RestoreHit> {
        use crate::demo_lifecycle::RestoreHit;
        match *action {
            Act::Backup(Command::Bring(id)) => Some(RestoreHit::Bring(id)),
            Act::Backup(Command::Cancel(id)) => Some(RestoreHit::Cancel(id)),
            _ => None,
        }
    }
    pub(super) fn accepts_backup(&self, c: Command) -> bool {
        if c == Command::Open { return self.shelf.backups.is_none() && !self.action_pending; }
        self.shelf.backups.as_ref().is_some_and(|p| p.accepts(c))
    }
    pub(crate) fn cancel_backup(&self, action: &Act) -> bool {
        matches!(action, Act::Backup(c @ Command::Cancel(_)) if self.accepts_backup(*c))
    }
    // Loss or an interrupted press can only postpone another page. It can
    // neither cancel on Down nor authorize an Up against a retired frame.
    pub(crate) fn backup_press(&mut self, hit: crate::demo_lifecycle::PaintHit) {
        if let Some(crate::demo_lifecycle::RestoreHit::Cancel(id)) = hit.restore {
            if self.accepts_backup(Command::Cancel(id)) { self.pause_backup(); }
        }
    }
    pub(crate) fn pause_backup(&mut self) {
        if let Some(p) = self.shelf.backups.as_mut().filter(|p| p.owner.is_some()) { p.pause(); }
    }
    pub(super) fn backup_command(&mut self, c: Command) {
        if !self.accepts_backup(c) { return; }
        if matches!(c, Command::Bring(_)) {
            self.restore_message.clear();
        }
        if let (Some(scope), Some(p)) = (self.scope, self.shelf.backups.as_mut()) {
            if !p.command(c, scope) {
                self.shelf.backups = None;
            } else if matches!(c, Command::Cancel(_)) {
                self.restore_message = p.message.clone();
            }
        }
    }
    // Never queue a restore behind a pen contact. A fresh, accepted frame and
    // unchanged opening/activation are required for every single page.
    pub(crate) fn advance_backup(&mut self, life: &mut Life<impl DesktopPort>,
        front: Option<(&Chrome, &paint::PanelPaint)>, now: Instant) -> bool {
        if life.loss_needs_ack() { self.pause_backup(); return false; }
        if self.shelf.backups.is_none()
            || self.reading_lists()
            || !self.can_change(life)
            || !life.idle_for_library()
            || life.close() != Close::Open
        {
            return false;
        }
        let panel = self.shelf.backups.as_mut().unwrap();
        if panel.receive() {
            if panel.warning {
                self.restore_message = panel.message.clone();
            }
            return true;
        }
        if panel.ready.is_none() { return false; }
        let Some(generation) = life.shown() else { return false };
        let Some((scene, proof)) = front else { return false };
        if proof.get().map(|t| t.generation) != Some(generation) { panel.pause(); return false; }
        panel.note_progress(scene, proof, now);
        if !panel.can_submit(now) { return false; }
        let Some(ready) = &panel.ready else { return false };
        if panel.owner != self.scope
            || !life
                .transport()
                .library_version()
                .is_some_and(|v| Some(v.scope) == panel.owner && v.revision == self.revision)
        {
            panel.stop("The open page changed.");
            return true;
        }
        if life
            .transport()
            .try_library_action(
                self.revision,
                generation,
                LibraryAction::BringBack(ready.clone()),
            )
            .is_err()
        {
            panel.stop("Busy. Nothing brought back.");
            return true;
        }
        panel.sent = true;
        self.action_pending = true;
        self.retire_list();
        true
    }
    pub(crate) fn finish_backup(&mut self, result: &LibraryResult, wide: bool) {
        let Some(b) = self.shelf.backups.as_mut().filter(|b| b.sent) else {
            return;
        };
        b.sent = false;
        match result {
            LibraryResult::Action(Ok(receipt)) => {
                if b.done == 0 {
                    b.first_page = receipt.created;
                }
                b.done += 1;
                if b.done < b.total {
                    if b.cancel_after_page {
                        b.stop("Cancelled. Nothing brought back.");
                        self.restore_message = b.message.clone();
                    } else {
                        if b.done == 1 { b.pause(); }
                        b.wait = Some(Instant::now());
                    }
                    return;
                }
                b.message = if b.done == 1 {
                    "1 page is back".into()
                } else {
                    format!("{} pages are back", b.done)
                };
                if b.first_page != receipt.page {
                    b.message.push_str(". Page not opened.");
                }
                b.owner = None;
                b.release();
                b.revision = Revision::default();
                b.cancel_after_page = false;
                for row in &mut b.rows {
                    if row.note == Some("Not in your notes now") && (b.ticks.is_empty() || b.ticks.contains(&row.id)) {
                        row.note = Some("Brought back");
                    }
                }
                b.ticks.clear();
                b.warning = false;
            }
            LibraryResult::Uncertain => {
                b.stop("Save uncertain. Keep open.");
                b.message = format!("{} back. Save uncertain. Keep open.", b.done);
            }
            LibraryResult::Action(Err(e)) => {
                b.stop(crate::demo_lifecycle::control_list::library_error(e))
            }
            _ => b.stop("Nothing brought back."),
        }
        self.restore_message = b.message.clone();
        if b.done == b.total && !b.warning {
            if wide {
                self.shelf.open = true;
                self.shelf.bin = true;
                self.trash = true;
            } else {
                self.close_shelf();
                self.shelf.backups = None;
            }
        }
    }
}
#[cfg(test)]
impl CellPaint {
    pub(crate) fn backup_detail(&self) -> Option<&str> {
        self.subtitle.as_deref()
    }
}
#[cfg(test)]
impl Panel {
    pub(crate) fn missing_rows() -> Self {
        let entry = |id| Entry {
            id,
            name: "فیزیک".into(),
            color: [140, 40, 220],
            level: 2,
            note: Some("Not in your notes now"),
            count: 64,
        };
        Self {
            day: Some(0),
            book: Some(entry(2)),
            section: Some(entry(3)),
            rows: (10..74).map(entry).collect(),
            ticks: [11].into_iter().collect(),
            ..Default::default()
        }
    }
}

#[cfg(test)]
#[path = "backup_proof_tests.rs"]
mod proof_tests;

#[cfg(test)]
impl Panel {
    pub(crate) fn for_probe(mode: &str) -> Self {
        let mut p = Self::missing_rows();
        p.section.as_mut().unwrap().count = 14;
        match mode {
            "all" => p.ticks.clear(),
            "subset" => p.ticks.extend([10, 12]),
            "book" => { p.ticks.clear(); p.section = None; }
            "unknown" | "one" | "sent" | "wait" | "done" => {
                p.owner = Some(LibraryScope { opening: 1, activation: 1, page: Some(10) });
                p.total = match mode { "unknown" => 0, "one" | "done" => 1, _ => 14 };
                p.sent = matches!(mode, "sent" | "done");
            }
            _ => panic!(),
        }
        p
    }
}
