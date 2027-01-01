//! The page heading is decoration, not a document item. Hit testing uses the same
//! physical edges and shaped stops as the prepared picture. Only finish() can
//! hand a mutation back to the shell; the draft survives until owner readback.
use super::{Act, Box2, CellPaint, Chrome, Geometry, Metrics, Role};
use super::painter::{self, Align, Rgb, Surface, CHROME, OFF, PRESS, RAISED, RIM, SOFT, TEXT, WARNING};
use crate::demo_adapter::Visible;
use crate::demo_bitmap::{HeadingPatch, Renderer};
use crate::demo_lifecycle::Scope;
use nightink::demo_bridge::Frame;
use nightink::image_asset::Picture;
use nightink::model::{Look, PageHeading, PageMinute, TitleLook};
use nightink::page_edit::TitleChange;
#[cfg(test)]
use nightink::page_edit::text::heading_line;
use nightink::page_edit::text::{heading_line_at, heading_width, title_line_at, title_row_pt, title_width, Editor, Layout};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Title,
    Date,
    Step(usize, i8),
    Value(usize),
    Reset,
    Done,
    Export(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Save {
    Title(TitleChange),
    Date { before: Option<PageMinute>, after: Option<PageMinute> },
}

const FULL: &str = "Title is full.";
const DATE_INVALID: &str = "Check the date and time.";
const DATE_UNKNOWN: &str = "Creation time unavailable";
const TITLE_FAILED: &str = "Title not saved. Press Enter to try again.";
const DATE_FAILED: &str = "Date not saved. Press Enter to try again.";
const LOAD_FAILED: &str = "Heading could not be displayed.";

struct Title {
    // Legacy names can contain control characters that the single-line editor
    // cannot represent. Navigation, selection and undo must never rename them.
    initial: String,
    initial_look: TitleLook,
    look: TitleLook,
    editor: Editor,
    undo: Vec<(Editor, TitleLook)>,
    redo: Vec<(Editor, TitleLook)>,
    tap: Option<(u32, f64, f64)>,
    down: Option<(f64, f64)>,
}

impl Title {
    fn checkpoint(&mut self) {
        self.redo.clear();
        if self.undo.len() == 256 { self.undo.remove(0); }
        self.undo.push((self.editor.clone(), self.look.clone()));
    }

    fn edit(&mut self, warning: &mut Option<&'static str>, change: impl FnOnce(&mut Editor) -> bool) {
        let mut next = self.editor.clone();
        if !change(&mut next) || next.doc.plain().len() > 256 {
            *warning = Some(FULL);
            return;
        }
        if self.editor.doc != next.doc {
            self.checkpoint();
            *warning = None;
        }
        self.editor = next;
        self.tap = None;
    }
}

struct Date {
    original: Option<PageMinute>,
    created: Option<PageMinute>,
    created_utc: bool,
    initial: PageMinute,
    initial_utc: bool,
    value: PageMinute,
    field: usize,
    digits: Option<String>,
    reset: bool,
}

impl Date {
    fn open(page: &PageHeading, now: impl FnOnce() -> (PageMinute, bool)) -> Self {
        let (initial, initial_utc) = match page.effective() {
            Some(t) => (t, page.date_uses_utc_fallback()),
            None => now(),
        };
        Self { original: page.date, created: page.created, created_utc: page.created_utc,
            initial, initial_utc, value: initial, field: 0, digits: None, reset: false }
    }

    fn uses_utc_fallback(&self, shown: PageMinute) -> bool {
        // Edits are wall-clock overrides; only the unchanged source minute has a zone.
        if self.reset && Some(shown) == self.created { self.created_utc }
        else { shown == self.initial && self.initial_utc }
    }

    fn preview(&self) -> Option<PageMinute> {
        match self.digits.as_deref() {
            None | Some("") => Some(self.value),
            Some(s) => self.value.replace(self.field, s.parse().ok()?),
        }
    }

    fn accept(&mut self) -> bool {
        if self.digits.is_none() { return true; }
        let Some(value) = self.preview() else { return false };
        self.value = value;
        self.digits = None;
        true
    }

    fn change(&mut self, cmd: Command) -> bool {
        if let Some(created) = self.created.filter(|_| cmd == Command::Reset) {
            self.digits = None;
            self.value = created;
            self.reset = true;
            return true;
        }
        if matches!(cmd, Command::Value(i) if i == self.field) && self.digits.is_some() {
            self.digits = Some(String::new());
            return true;
        }
        if !self.accept() { return false; }
        match cmd {
            Command::Value(i) if i < 5 => {
                self.field = i;
                self.digits = Some(String::new());
            }
            Command::Step(i, d @ (-1 | 1)) if i < 5 => {
                self.field = i;
                self.value = self.value.step(i, i32::from(d));
            }
            _ => {}
        }
        true
    }

    fn digit(&mut self, unit: u16) {
        let Some(s) = &mut self.digits else { return };
        let digit = match unit {
            48..=57 => unit - 48,
            0x6f0..=0x6f9 => unit - 0x6f0,
            0x660..=0x669 => unit - 0x660,
            _ => return,
        };
        if s.len() == if self.field == 2 { 4 } else { 2 } { s.clear(); }
        s.push(char::from(b'0' + digit as u8));
    }

    fn save(&mut self) -> Result<Option<Save>, &'static str> {
        if !self.accept() { return Err(DATE_INVALID); }
        let after = if self.reset && Some(self.value) == self.created {
            None
        } else if self.value == self.initial {
            self.original
        } else { Some(self.value) };
        Ok((after != self.original).then_some(Save::Date { before: self.original, after }))
    }
}

enum Draft { Title(Title), Date(Date) }
struct Visit {
    scope: Scope,
    page: PageHeading,
    draft: Draft,
    // Some only between submission and a definitive answer. A positive flag
    // means Tab requested the date after the title is committed.
    pending: Option<bool>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) last_look: TitleLook,
    visit: Option<Visit>,
    prepared: Option<Prepared>,
    revision: u64,
    clip: Option<(u32, String)>,
    warning: Option<&'static str>,
}

impl State {
    pub(crate) fn active(&self) -> bool { self.visit.is_some() }

    pub(crate) fn title_look(&self) -> Option<TitleLook> {
        let Draft::Title(t) = &self.visit.as_ref()?.draft else { return None };
        Some(t.look.clone())
    }

    pub(crate) fn title_text(&self) -> Option<String> {
        let Draft::Title(t) = &self.visit.as_ref()?.draft else { return None };
        Some(t.editor.doc.plain())
    }

    pub(crate) fn set_title_look(&mut self, look: TitleLook) {
        let Some(Visit { draft: Draft::Title(t), pending: None, .. }) = &mut self.visit else { return };
        if look != t.look && look.valid() {
            t.checkpoint();
            t.look = look;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub(crate) fn typing(&self) -> bool {
        self.visit.as_ref().is_some_and(|v| v.pending.is_none() && match &v.draft {
            Draft::Title(_) => true,
            Draft::Date(d) => d.digits.is_some(),
        })
    }
    pub(crate) fn date_open(&self) -> bool {
        matches!(self.visit.as_ref().map(|v| &v.draft), Some(Draft::Date(_)))
    }

    pub(crate) fn prepare(&mut self, view: Visible, g: Geometry, frame: &Frame,
        cuts: bool, bitmap: &mut Renderer) {
        let pill = if cuts {
            crate::demo_bitmap::cuts::first_pill(frame.page_guides(), view.viewport, view.width,
                view.height, frame.paper.start.right(), f64::from(g.metrics.dpi()) / 96.)
        } else { None };
        self.prepare_page(view, g, frame.paper, frame.heading(), pill, bitmap);
    }

    // Also used by the headless proof: no session, library, or shell required.
    pub(crate) fn prepare_page(&mut self, view: Visible, g: Geometry, paper: Look,
        page: Option<&PageHeading>, pill: Option<Box2>, bitmap: &mut Renderer) {
        let Some(page) = page.filter(|_| view.width == g.canvas.w as u32 && view.height == g.canvas.h as u32) else {
            self.prepared = None;
            bitmap.clear_heading();
            return;
        };
        let visit = self.visit.as_ref().filter(|v| v.scope == view.scope);
        let key = Key { g, page: page.clone(), paper, pill, revision: self.revision };
        let same = self.prepared.as_ref().is_some_and(|p| p.key == key && p.view.scope == view.scope
            && p.view.viewport == view.viewport);
        if same {
            self.prepared.as_mut().unwrap().view = view;
        } else {
            self.prepared = Some(Prepared::new(view, key, visit));
        }
        let patch = self.prepared.as_ref().and_then(|p| p.rows.as_ref()).filter(|r| !r.separate)
            .map(|r| (view.viewport, r.patch.clone()));
        bitmap.set_heading_top(page.top_pt);
        bitmap.set_heading(patch);
    }

    pub(crate) fn hit(&self, view: Visible, x: f64, y: f64) -> Option<Command> {
        let p = self.prepared.as_ref().filter(|p| p.view == view && p.key.g.canvas.contains(x,y))?;
        let r = p.rows.as_ref().filter(|r| !r.separate)?;
        if r.title.contains(x,y) { Some(Command::Title) }
        else if r.date_hit && r.date.contains(x,y) { Some(Command::Date) }
        else { None }
    }

    pub(crate) fn activate(&mut self, cmd: Command, frame: &Frame, x: f64, y: f64, time: u32) {
        let Some(p) = &self.prepared else { return };
        let owner = frame.tag.scope;
        let scope = p.view.scope;
        if frame.heading() != Some(&p.key.page) || frame.paper != p.key.paper
            || owner.activation != scope.activation || owner.opening != scope.session
            || u64::try_from(owner.page).ok() != Some(scope.page) { return; }
        self.activate_prepared(cmd, x, y, time);
    }

    pub(crate) fn activate_prepared(&mut self, cmd: Command, x: f64, y: f64, time: u32) {
        let Some(p) = &self.prepared else { return };
        if self.visit.is_none() {
            let draft = match cmd {
                Command::Title if !p.key.page.clipped => {
                    let look = if p.key.page.name.trim().is_empty() { &self.last_look } else { &p.key.page.title_look };
                    let color = look.ink(p.key.paper.paper);
                    let editor = title_editor(&p.key.page.name, p.key.paper.start.right(), look, color);
                    Draft::Title(Title {
                        initial: editor.doc.plain(), initial_look: look.clone(), look: look.clone(),
                        editor, undo: vec![], redo: vec![], tap: None, down: None,
                    })
                }
                Command::Date => Draft::Date(Date::open(&p.key.page, PageMinute::now_with_utc_fallback)),
                _ => return,
            };
            self.visit = Some(Visit { scope: p.view.scope, page: p.key.page.clone(), draft, pending: None });
        }
        let Some(v) = self.visit.as_mut().filter(|v| v.scope == p.view.scope && v.pending.is_none()) else { return };
        self.revision = self.revision.wrapping_add(1);
        match &mut v.draft {
            Draft::Title(t) if cmd == Command::Title => {
                if let Some(r) = &p.rows {
                    let (u, w) = r.at(x, y);
                    t.down = Some((x,y));
                    let e = &mut t.editor;
                    let slop = p.key.g.metrics.px(8) as f64;
                    if t.tap.take().is_some_and(|(last,a,b)| time.wrapping_sub(last) <= 440 && (x-a).hypot(y-b) <= slop) {
                        e.select_word(r.layout.hit(u, w));
                    } else {
                        r.layout.place(e, u, w, false);
                        t.tap = Some((time,x,y));
                    }
                }
            }
            Draft::Date(d) => self.warning = (!d.change(cmd)).then_some(DATE_INVALID),
            _ => {}
        }
    }

    pub(crate) fn drag_title(&mut self, x: f64, y: f64) {
        let Some(r) = self.prepared.as_ref().and_then(|p| p.rows.as_ref()) else { return };
        if let Some(Visit { draft: Draft::Title(t), pending: None, .. }) = &mut self.visit {
            let (u, w) = r.at(x, y);
            // An Up at the original position must not collapse a double-tap word.
            if t.down.is_some_and(|(a,b)| (x-a).hypot(y-b) < 2.) { return; }
            t.down = None;
            r.layout.place(&mut t.editor, u, w, true);
            if !t.editor.range().is_empty() { t.tap = None; }
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub(crate) fn key(&mut self, vk: usize, ctrl: bool, shift: bool, sequence: u32) -> bool {
        let Some(v) = &mut self.visit else { return false };
        if v.pending.is_some() { return true; }
        self.revision = self.revision.wrapping_add(1);
        match &mut v.draft {
            Draft::Date(d) => {
                let cmd = match vk {
                    9 => Command::Value((d.field + if shift { 4 } else { 1 }) % 5),
                    38 | 40 => Command::Step(d.field, if vk == 38 { 1 } else { -1 }),
                    8 | 46 => {
                        if let Some(s) = &mut d.digits { s.pop(); }
                        self.warning = None;
                        return true;
                    }
                    _ => return ctrl,
                };
                self.warning = (!d.change(cmd)).then_some(DATE_INVALID);
            }
            Draft::Title(t) => match (ctrl, vk) {
                (true, 65) => {
                    t.editor.mark(0, false);
                    t.editor.mark(t.editor.doc.len(), true);
                }
                (true, 67 | 88) => if let Some(doc) = t.editor.copy() {
                    self.clip = Some((sequence, doc.plain()));
                    if vk == 88 { t.edit(&mut self.warning, |e| { e.delete(false); true }); }
                },
                (true, 86) => self.paste(sequence, None),
                (true, 89 | 90) => {
                    let (from, to) = if vk == 89 || shift { (&mut t.redo, &mut t.undo) }
                        else { (&mut t.undo, &mut t.redo) };
                    if let Some((editor, look)) = from.pop() {
                        to.push((std::mem::replace(&mut t.editor, editor), std::mem::replace(&mut t.look, look)));
                        self.warning = None;
                    }
                }
                (_, 8 | 46) => t.edit(&mut self.warning, |e| { e.delete(vk == 8); true }),
                (_, 36 | 35) => t.editor.mark(if vk == 36 { 0 } else { t.editor.doc.len() }, shift),
                (_, 37 | 39) => if let Some(r) = self.prepared.as_ref().and_then(|p| p.rows.as_ref()) {
                    r.layout.arrow(&mut t.editor, if vk == 37 { -1 } else { 1 }, 0, shift);
                },
                _ => return ctrl,
            },
        }
        true
    }

    pub(crate) fn unit(&mut self, utf16: u16) {
        if utf16 < 32 || utf16 == 127 { return; }
        let Some(v) = self.visit.as_mut().filter(|v| v.pending.is_none()) else { return };
        self.revision = self.revision.wrapping_add(1);
        match &mut v.draft {
            Draft::Title(t) => t.edit(&mut self.warning, |e| e.type_unit(utf16)),
            Draft::Date(d) => { d.digit(utf16); self.warning = None; }
        }
    }

    pub(crate) fn paste(&mut self, sequence: u32, external: Option<&str>) {
        let Some(Visit { draft: Draft::Title(t), pending: None, .. }) = &mut self.visit else { return };
        let Some(s) = self.clip.as_ref().filter(|(seq,_)| *seq == sequence).map(|(_,s)| s.as_str()).or(external) else { return };
        let clean = s.replace("\r\n", " ").replace(['\r','\n','\t','\u{2028}','\u{2029}'], " ");
        if clean.is_empty() { return; }
        self.revision = self.revision.wrapping_add(1);
        t.edit(&mut self.warning, |e| clean.len() <= 256 && e.paste_plain(&clean));
    }

    pub(crate) fn cancel(&mut self) {
        if self.visit.as_ref().is_some_and(|v| v.pending.is_some()) { return; }
        self.visit = None;
        self.warning = None;
        self.revision = self.revision.wrapping_add(1);
    }

    pub(crate) fn finish(&mut self, then_date: bool) -> Result<Option<Save>, &'static str> {
        let Some(v) = &mut self.visit else { return Ok(None) };
        if v.pending.is_some() { return Err("One moment…"); }
        let save = match &mut v.draft {
            Draft::Title(t) => {
                let mut name = t.editor.doc.plain();
                if name == t.initial { name.clone_from(&v.page.name); }
                else if name.trim().is_empty() { name.clear(); }
                (name != v.page.name || t.look != t.initial_look).then(|| Save::Title(TitleChange {
                    before_name: v.page.name.clone(), after_name: name,
                    before_look: v.page.title_look.clone(), after_look: t.look.clone(),
                }))
            }
            Draft::Date(d) => match d.save() {
                Ok(save) => save,
                Err(w) => { self.warning = Some(w); return Err(w); }
            },
        };
        v.pending = Some(then_date && matches!(v.draft, Draft::Title(_)));
        if save.is_none() { self.settled(true); }
        Ok(save)
    }

    pub(crate) fn settled(&mut self, saved: bool) {
        let Some(v) = &mut self.visit else { return };
        let Some(next) = v.pending.take() else { return };
        self.revision = self.revision.wrapping_add(1);
        if !saved {
            self.warning = Some(if matches!(v.draft, Draft::Title(_)) { TITLE_FAILED } else { DATE_FAILED });
        } else {
            if let Draft::Title(t) = &v.draft {
                if t.look != t.initial_look { self.last_look = t.look.clone(); }
            }
            if next {
                self.warning = None;
                v.draft = Draft::Date(Date::open(&v.page, PageMinute::now_with_utc_fallback));
            } else { self.cancel(); }
        }
    }
}

impl Geometry {
    pub(crate) fn with_heading_band(mut self, separate: bool) -> Option<Self> {
        if separate {
            // Keep both the tabs and page list anchored. Only paper loses height.
            let bottom = self.canvas.y + self.canvas.h;
            let h = self.metrics.px(100).min(bottom - self.panel.y - self.metrics.px(8));
            if h < self.metrics.px(88) { return None; }
            self.canvas.y = self.panel.y + h;
            self.canvas.h = bottom - self.canvas.y;
        }
        Some(self)
    }
}

#[derive(PartialEq)]
struct Key {
    g: Geometry,
    page: PageHeading,
    paper: Look,
    pill: Option<Box2>,
    revision: u64,
}
struct Prepared {
    view: Visible,
    key: Key,
    rows: Option<Rows>,
    failed: bool,
}
struct Rows {
    separate: bool,
    patch: HeadingPatch,
    title: Box2,
    date: Box2,
    date_hit: bool,
    layout: Layout,
    pt_per_px: f32,
}
impl Rows {
    fn at(&self, x: f64, y: f64) -> (f32, f32) {
        ((x - f64::from(self.title.x)) as f32 * self.pt_per_px,
            (y - f64::from(self.title.y)) as f32 * self.pt_per_px)
    }
}

fn editor(label: &str, right: bool, size: u8, color: Rgb) -> Editor {
    let mut e = Editor::default();
    e.next.size = size;
    e.next.color = color;
    e.next.face = "Segoe UI".into();
    e.doc.right = right;
    e.paste_plain(label);
    e
}

fn title_editor(label: &str, right: bool, look: &TitleLook, color: Rgb) -> Editor {
    let mut e = Editor::default();
    e.next.size = look.size;
    e.next.color = color;
    e.next.face = look.font.as_str().into();
    e.doc.right = right;
    e.paste_plain(label);
    e
}

impl Prepared {
    fn colors(&self) -> (Rgb, Rgb, Rgb) {
        if super::shapes::luminance(self.key.paper.paper) > 0.4 { (CHROME, OFF, RIM) }
        else { (TEXT, SOFT, OFF) }
    }

    fn new(view: Visible, key: Key, visit: Option<&Visit>) -> Self {
        let mut p = Self { view, key, rows: None, failed: false };
        match p.compose(visit) {
            Ok(rows) => p.rows = rows,
            Err(()) => p.failed = true,
        }
        p
    }

    fn compose(&self, visit: Option<&Visit>) -> Result<Option<Rows>, ()> {
        let Key { g, page, paper, pill, .. } = &self.key;
        let canvas = g.canvas;
        let v = self.view.viewport;
        let dip = f64::from(g.metrics.dpi()) / 96.;
        let separate = page.top_pt.is_none();
        let scale = if separate { g.metrics.page_scale() } else { v.scale() };
        let zoom = scale / g.metrics.page_scale();
        let right = paper.start.right();
        let top = page.top_pt.map_or(g.panel.y, |y| canvas.y + v.guide_y(y.into()).round() as i32);
        let height = if separate { canvas.y - top } else { (75. * scale).round() as i32 };
        if height < 1 || top + height <= if separate { g.panel.y } else { canvas.y }
            || top >= canvas.y + canvas.h { return Ok(None); }
        let start = if separate {
            let inset = g.metrics.px(60).min(canvas.w / 8);
            if right { canvas.x + canvas.w - inset } else { canvas.x + inset }
        } else {
            let anchor = paper.start.edge() + if right { -45. } else { 45. };
            canvas.x + ((anchor - v.scroll_x_pt()) * scale).round() as i32
        };
        let (left, end) = (canvas.x, canvas.x + canvas.w);
        let mut limit = if right { start - left } else { end - start };
        if limit <= 0 || (if right { start - end } else { left - start }) as f64 >= 510. * scale {
            return Ok(None);
        }
        // Badges are projected from the actual sheet plan (not a guessed label).
        if let Some(b) = pill.filter(|b| !separate && canvas.y + b.y < top + height && canvas.y + b.y + b.h > top) {
            limit = if right { start - left - b.x - b.w } else { left + b.x - start };
        }
        let margin = g.metrics.px(16).min(limit.max(0) / 4);
        let max_width = ((limit - margin).min(canvas.w - 2 * margin) as f64 / scale).min(510.) as f32;
        if max_width < 1. { return Ok(None); }
        let (ink, soft, line) = self.colors();
        let draft = visit.and_then(|v| match &v.draft { Draft::Title(t) => Some(t), _ => None });
        let edit = draft.map(|t| &t.editor);
        let look = draft.map_or(&page.title_look, |t| &t.look);
        let color = look.ink(paper.paper);
        let empty = edit.map_or_else(|| page.name.trim().is_empty(), |e| e.doc.is_empty());
        let mut title = if let Some(e) = edit { e.clone() } else {
            let label = if empty && zoom >= 0.5 { "Untitled page".to_owned() }
                else if empty { String::new() }
                else if page.clipped { format!("{}…", page.name) }
                else { page.name.clone() };
            title_editor(&label, right, look, if empty { soft } else { color })
        };
        title.doc.right = right;
        title.next.face = look.font.as_str().into();
        title.next.size = look.size;
        title.next.color = if empty { soft } else { color };
        let width_pt = title_width(&title).ok_or(())?.ceil().max(360.).min(max_width);
        let w = (f64::from(width_pt) * scale).round().max(1.) as i32;
        let x = if right { start - w } else { start };
        if x + w <= left || x >= end { return Ok(None); }
        let row = if separate { height.min(g.metrics.px(88)) / 2 } else { (33. * scale).round() as i32 };
        let split = top + height - row;
        let extra = ((f64::from(title_row_pt(look)) - 33.) * scale).round() as i32;
        let title_height = (row + extra).min(split - top);
        let title_rect = Box2 { x, y: split - title_height, w, h: title_height };
        let date = editor(&page.date_label().unwrap_or_else(|| DATE_UNKNOWN.into()), right, 10, soft);
        let show_clock = zoom >= 0.5 && width_pt >= 44.;
        let clock_pt = if show_clock { 18. } else { 0. };
        let date_width = (heading_width(&date, 400).ok_or(())? + 1.).min(width_pt - clock_pt);
        let date_w = ((date_width + clock_pt) as f64 * scale).round().clamp(1., f64::from(w)) as i32;
        let date_rect = Box2 { x: if right { x + w - date_w } else { x }, y: split, w: date_w, h: row };
        let pt_dip = (dip / scale) as f32;
        let (layout, name) = title_line_at(&title, width_pt, paper.paper, edit.map(|_| pt_dip), scale).ok_or(())?;
        // The prompt is not part of the editor document or its caret map.
        let name = if edit.is_some() && empty && zoom >= 0.5 {
            title_line_at(&title_editor("Untitled page",right,look,soft),width_pt,paper.paper,None,scale).ok_or(())?.1
        } else { name };
        let (_, stamp) = heading_line_at(&date, date_width, 400, paper.paper, None, scale).ok_or(())?;
        // Preserve native screen pixels through 400% at 192 dpi on Surface.
        // Bound extreme views by the same four-megapixel patch limit as Pixels.
        let (pw, ph) = if separate { (w, height) } else { (w.min(5000), height.min(800)) };
        let mut patch = Pixels::new(pw, ph, paper.paper)?;
        let px = pw as f64 / width_pt as f64;
        let scaled_y = |y: i32| (f64::from(y - top) * f64::from(ph) / f64::from(height)).round() as i32;
        let middle = scaled_y(split);
        let y0 = scaled_y(title_rect.y);
        patch.image(&name, Box2 { x: 0, y: y0, w: pw, h: middle-y0 });
        let dw = (px * date_width as f64).round() as i32;
        patch.image(&stamp, Box2 { x: if right { pw-dw } else { 0 }, y: middle, w: dw, h: ph-middle });
        if show_clock {
            let center = dw as f64 + 12. * px;
            patch.clock(if right { pw as f64 - center } else { center }, (ph + middle) as f64 / 2., px, soft);
        }
        let thick = ((if edit.is_some() { 2. * pt_dip } else { 0.75 }) as f64 * px).round().max(1.) as i32;
        patch.fill(Box2 { x: 0, y: middle - thick / 2, w: pw, h: thick }, if edit.is_some() { ink } else { line });
        if let Some((caret, _)) = edit.and_then(|e| layout.cursor(e)) {
            let x = ((f64::from(caret) * px).round() as i32 - thick / 2).clamp(0, (pw - thick).max(0));
            let pad = (middle - y0) / 8;
            patch.fill(Box2 { x, y: y0 + pad, w: thick, h: middle-y0-2*pad }, color);
        }
        let rect = if separate { Box2 { x, y: top, w, h: height } }
            else { Box2 { x: x - canvas.x, y: top - canvas.y, w, h: height } };
        let patch = HeadingPatch { rect, width: pw as usize, height: ph as usize, pixels: Arc::new(patch.bytes) };
        Ok(Some(Rows { separate, patch, title: title_rect, date: date_rect,
            date_hit: zoom >= 0.75, layout, pt_per_px: width_pt / w as f32 }))
    }
}

struct Pixels { w: i32, h: i32, bytes: Vec<u8> }
impl Pixels {
    fn new(w: i32, h: i32, [r,g,b]: Rgb) -> Result<Self, ()> {
        let len = (w as usize).checked_mul(h as usize).filter(|n| *n <= 4_000_000).ok_or(())?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len * 4).map_err(|_| ())?;
        for _ in 0..len { bytes.extend_from_slice(&[b,g,r,0]); }
        Ok(Self { w, h, bytes })
    }
    fn area(&mut self, r: Box2, mut pixel: impl FnMut(i32, i32, Rgb) -> Rgb) {
        for y in r.y.max(0)..(r.y + r.h).min(self.h) {
            for x in r.x.max(0)..(r.x + r.w).min(self.w) {
                let a = ((y * self.w + x) * 4) as usize;
                let src = &mut self.bytes[a..a+3];
                let [r,g,b] = pixel(x,y,[src[2],src[1],src[0]]);
                src.copy_from_slice(&[b,g,r]);
            }
        }
    }
    fn fill(&mut self, r: Box2, ink: Rgb) { self.area(r, |_,_,_| ink); }
    fn image(&mut self, p: &Picture, r: Box2) {
        self.area(r, |x,y,_| {
            let at = |i, side, n| (2 * i + 1) as usize * n / (2 * side) as usize;
            let col = at(x-r.x, r.w, p.width());
            let row = at(y-r.y, r.h, p.height());
            p.pixels()[row * p.width() + col]
        });
    }
    fn clock(&mut self, cx: f64, cy: f64, px: f64, ink: Rgb) {
        let s = 0.75 * px;
        let radius = (8. * s).ceil() as i32 + 1;
        let bounds = Box2 { x: cx as i32 - radius, y: cy as i32 - radius, w: 2*radius+1, h: 2*radius+1 };
        self.area(bounds, |x,y,bg| {
            let (x,y) = ((x as f64 + 0.5 - cx)/s, (y as f64 + 0.5 - cy)/s);
            let hand = |a: f64,b: f64| {
                let t = ((x*a+y*b)/(a*a+b*b)).clamp(0.,1.);
                (x-t*a).hypot(y-t*b)
            };
            let d = (x.hypot(y)-6.5).abs().min(hand(0.,-3.5)).min(hand(2.5,1.5));
            super::shapes::mix(bg, ink, ((0.7-d)*s+0.5) as f32)
        });
    }
}

impl Chrome {
    pub(crate) fn date_rect(&self) -> Option<Box2> {
        self.cells.iter().rev().find(|c| c.role == Role::DateFrame).map(|c| c.rect)
    }
}

impl State {
    pub(crate) fn controls(&self, out: &mut Chrome, pane: Option<Box2>, pane_expected: bool) {
        let Some(p) = self.prepared.as_ref().filter(|p| p.key.g == out.geometry && out.has_bitmap) else { return };
        let g = out.geometry;
        let m = g.metrics;
        let visit = self.visit.as_ref().filter(|v| v.scope == p.view.scope);
        let frozen = visit.is_some_and(|v| v.pending.is_some());
        let rows = p.rows.as_ref();
        if let Some(r) = rows.filter(|r| r.separate) {
            out.targets.heading_band = Some(r.patch.clone());
            for (rect, cmd) in [(r.title,Command::Title), (r.date,Command::Date)] {
                out.add(rect, "", Role::HeadingBand, (!frozen).then_some(Act::Heading(cmd)));
            }
        }
        let warning = self.warning.or_else(|| p.failed.then_some(LOAD_FAILED));
        let Some(Visit { draft: Draft::Date(d), .. }) = visit else {
            if let Some(text) = warning {
                let c = g.canvas;
                let y = rows.map_or(c.y, |r| r.title.y + r.title.h);
                let w = m.px(368).min(g.client().w);
                let x = c.x.clamp(0, g.client().w - w);
                let h = m.px(36);
                let y = y.clamp(0, g.client().h - h);
                out.add(Box2 { x,y,w,h }, text, Role::DateLabel, None).selected = true;
            }
            return;
        };
        let end = g.client().h;
        let limit = pane.filter(|b| b.w > 0 && b.h > 0).map(|b| b.y - m.px(24))
            .unwrap_or_else(|| if pane_expected { g.canvas.y + g.canvas.h * 45 / 100 } else { end })
            .clamp(m.px(88), end);
        // If a docked keyboard leaves less than a full panel, keep all values
        // visible. The second row operates on the selected value only.
        let compact = limit < m.px(228);
        let bare = limit < m.px(124);
        let h = m.px(if bare { 88 } else if compact { 124 } else { 228 });
        let w = m.px(308);
        let right = p.key.paper.start.right();
        let anchor = rows.map_or(g.canvas, |r| r.date);
        let x = (if right { anchor.x + anchor.w - w } else { anchor.x }).clamp(0, g.client().w - w);
        let preferred = rows.map_or(g.canvas.y, |r| r.date.y + r.date.h + m.px(4));
        let y = preferred.clamp(0, limit - h);
        let frame = Box2 {x,y,w,h};
        out.add(frame, "", Role::DateFrame, None);
        let rect = |left,top,right,bottom| Box2 { x: x + m.px(left), y: y + m.px(top),
            w: m.px(right) - m.px(left), h: m.px(bottom) - m.px(top) };
        let shown = d.preview().unwrap_or(d.value);
        let utc_fallback = d.uses_utc_fallback(shown);
        if !bare {
            let summary = warning.map_or_else(|| shown.label_with_utc(utc_fallback), str::to_owned);
            out.add(rect(4,4,304,32), summary, Role::DateLabel, None).selected = warning.is_some();
        }
        let mut button = |r: Box2, text: &str, cmd: Command, enabled: bool, selected: bool| {
            let on = enabled && !frozen;
            out.add(r, text, if on { Role::Button } else { Role::Disabled }, on.then_some(Act::Heading(cmd))).selected = selected;
        };
        let labels = [format!("{:02}",shown.day),
            ["Jan","Feb","Mar","Apr","May","Jun","Jul","Aug","Sep","Oct","Nov","Dec"][shown.month as usize - 1].to_owned(),
            shown.year.to_string(), format!("{:02}",shown.hour), format!("{:02}",shown.minute)];
        let row = if bare { 0 } else if compact { 32 } else { 80 };
        for (i,(a,b)) in [(8,60),(60,120),(120,188),(196,248),(248,300)].into_iter().enumerate() {
            let text = labels[i].as_str();
            let digits = d.digits.as_deref().filter(|_| i == d.field);
            let text = digits.filter(|s| !s.is_empty()).unwrap_or(text);
            // The shortest panel has no summary row; keep the zone beside the time.
            let utc_minute = (i == 4 && utc_fallback && (bare || warning.is_some())).then(|| format!("{text} UTC"));
            button(rect(a,row,b,row+44), utc_minute.as_deref().unwrap_or(text), Command::Value(i), true, i == d.field);
            if !compact {
                button(rect(a,36,b,80), "↑", Command::Step(i,1), true, false);
                button(rect(a,124,b,168), "↓", Command::Step(i,-1), true, false);
            }
        }
        let reset = d.created.is_some() && d.preview() != d.created;
        if compact {
            let a = row+44;
            button(rect(8,a,52,a+44), "↑", Command::Step(d.field,1), true, false);
            button(rect(52,a,96,a+44), "↓", Command::Step(d.field,-1), true, false);
            button(rect(96,a,224,a+44), "Use creation time", Command::Reset, reset, false);
            button(rect(224,a,300,a+44), "Done", Command::Done, true, true);
        } else {
            button(rect(8,176,188,220), "Use creation time", Command::Reset, reset, false);
            button(rect(188,176,300,220), "Done", Command::Done, true, true);
        }
    }
}

pub(super) fn draw_control(out: &mut impl Surface, cache: &mut painter::Cache, m: Metrics,
    cell: &CellPaint, disabled: bool) -> Result<bool, ()> {
    let r = cell.rect;
    // A compact success receipt otherwise shows only the *end* of a long
    // filename. Keep the actual plan's omission visible even without live cuts.
    use crate::pdf_export::{Format, Phase, TITLE_OMITTED};
    if cell.nav == Some(super::Nav::Receipt(Phase::Done, Format::Pdf)) {
        if let Some(file) = cell.text.strip_prefix(TITLE_OMITTED) {
            let line = |y| Box2 {x:r.x+m.px(8),y:r.y+m.px(y),w:r.w-m.px(16),h:m.px(18)};
            out.label(line(4),"PDF saved. Title left out:",WARNING,12,600,Align::Left)?;
            out.label(line(22),"no room above your first cut.",WARNING,12,400,Align::Left)?;
            if r.h + 1 >= m.px(80) {
                out.label(line(40),file,TEXT,12,400,Align::Field {rtl:false})?;
                out.label(line(58),cell.subtitle.as_deref().unwrap_or_default(),SOFT,12,400,Align::Left)?;
            }
            return Ok(true);
        }
    }
    match cell.role {
        Role::DateFrame => {
            super::selection_menu::frame(out,m,r)?;
        }
        Role::DateLabel => {
            if cell.selected { out.fill(r, RAISED)?; }
            out.label(r, &cell.text, if cell.selected { WARNING } else { TEXT },14,600,Align::Center)?;
        }
        Role::ExportHeading => {
            let color = if disabled || cell.action.is_none() { OFF } else { TEXT };
            let side = m.px(18);
            let square = Box2 { x: r.x + m.px(10), y: r.y + (r.h-side)/2, w: side, h: side };
            out.fill(square, color)?;
            out.fill(square.inset(m.px(2),m.px(2)), CHROME)?;
            if cell.selected { out.label(square,"✓",color,14,600,Align::Center)?; }
            if r.w < m.px(140) {
                let text = Box2 { x: r.x + m.px(32), w: r.w - m.px(32), h: r.h/2, ..r };
                out.label(text, "Title and", color, 12, 400, Align::Left)?;
                out.label(Box2 { y: text.y + text.h, ..text }, "date", color, 12, 400, Align::Left)?;
            } else {
                out.label(Box2 { x: r.x + m.px(40), w: r.w-m.px(40), ..r }, &cell.text, color,14,400,Align::Left)?;
            }
        }
        Role::ExportWarning => {
            let top = Box2 { h: r.h/2, ..r };
            out.label(top,"Title left out: no room above",WARNING,12,400,Align::Left)?;
            out.label(Box2 { y: top.y + top.h, ..top }, "your first cut.",WARNING,12,400,Align::Left)?;
        }
        _ => match cell.action {
            Some(Act::Heading(cmd @ (Command::Step(..) | Command::Value(_) | Command::Reset | Command::Done))) => {
                // The floating frame already supplies the raised background.
                // Blend the selected corners into that panel, not the toolbar.
                if cell.selected {
                    super::page_paint::Drawing { out, cache, m }
                        .rounded(r.inset(m.px(1),m.px(1)), 6, PRESS, RAISED, false)?;
                }
                let (size,weight) = match cmd {
                    Command::Value(4) if cell.text.ends_with(" UTC") => (14,600),
                    Command::Value(_) => (16,600),
                    Command::Step(..) => (19,400),
                    _ => (14,400),
                };
                out.label(r,&cell.text,if disabled { OFF } else { TEXT },size,weight,Align::Center)?;
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_ui::{browser::Browser, paint::PanelPaint, FormKind, PagePosition, PenPalette};
    use crate::demo_view::Viewport;
    use nightink::model::{Lines, WritingStart};

    const WHEN: PageMinute = PageMinute { year: 2026, month: 12, day: 31, hour: 15, minute: 48 };
    fn page(name: &str) -> PageHeading {
        PageHeading { name: name.into(), title_look: TitleLook::default(), clipped: false, created_ms: 0,
            created: Some(WHEN), created_utc: false, date: None, top_pt: Some(-75.), export: false }
    }
    fn view(g: Geometry, right: bool, zoom: f64) -> Visible {
        let scale = g.metrics.page_scale() * zoom;
        let x = if right { WritingStart::RIGHT.edge() - f64::from(g.canvas.w)/scale } else { 0. };
        Visible { scope: Scope { session: 1, library: 1, page: 2, activation: 3 },
            generation: 1, viewport: Viewport::with_offset(scale,x,-75.).unwrap(),
            width: g.canvas.w as u32, height: g.canvas.h as u32 }
    }
    fn setup(h: &PageHeading) -> (State, Geometry, Visible, Renderer) {
        let g = Geometry::new(Metrics::new(96), 1136, 800).unwrap().with_heading_band(h.top_pt.is_none()).unwrap();
        let v = view(g,false,1.);
        let (mut s, mut r) = (State::default(),Renderer::default());
        s.prepare_page(v,g,r.paper,Some(h),None,&mut r);
        (s,g,v,r)
    }
    fn chrome(g: Geometry) -> Chrome {
        Chrome { targets: Default::default(), geometry: g, section_line: None, cells: vec![], has_bitmap: true }
    }
    fn press(s: &mut State,c: Command) { s.activate_prepared(c,60.,134.,1000); }
    fn rename(before: &str, after: &str) -> Save {
        Save::Title(TitleChange { before_name: before.into(), after_name: after.into(),
            before_look: TitleLook::default(), after_look: TitleLook::default() })
    }
    fn title(s: &State) -> &Editor {
        let Draft::Title(t) = &s.visit.as_ref().unwrap().draft else { panic!() };
        &t.editor
    }
    #[test]
    fn heading_bounds_follow_paper_not_script_at_zoom_and_dpi_thresholds() {
        for (dpi,width,right,zoom) in [(96,1440,false,1.),(192,1136,true,1.),(96,320,true,0.49),
            (192,320,false,0.50),(96,1136,true,0.74),(192,1440,false,0.75)] {
            let m = Metrics::new(dpi);
            let g = Geometry::with_list(m,m.px(width),m.px(530),false,width>480).unwrap();
            let v = view(g,right,zoom);
            let mut r = Renderer::default();
            r.paper.start = if right { WritingStart::RIGHT } else { WritingStart::LEFT };
            let mut s = State::default();
            for name in ["", "درس امروز", "Biology", &"د".repeat(128)] {
                let page = page(name);
                s.prepare_page(v,g,r.paper,Some(&page),None,&mut r);
                let rows = s.prepared.as_ref().unwrap().rows.as_ref().unwrap();
                let (t,d) = (rows.title,rows.date);
                let inset = if right { g.canvas.w-t.x-t.w } else { t.x };
                assert!((f64::from(inset) - 45.*v.viewport.scale()).abs() <= 1.);
                assert!(t.x >= 0 && t.x+t.w <= g.canvas.w);
                assert_eq!(t.y+t.h,d.y);
                let (x,y) = (f64::from(t.x+t.w/2), f64::from(t.y+t.h/2));
                assert_eq!(s.hit(v,x,y),Some(Command::Title));
                assert_eq!(s.hit(Visible { generation: 7, ..v },x,y),None);
                assert_eq!(s.hit(v,x,f64::from(d.y+d.h)),None);
                for x in [d.x+1,d.x+d.w-1] {
                    assert_eq!(s.hit(v,x.into(),(d.y+d.h/2).into()),(zoom >= 0.75).then_some(Command::Date));
                }
            }
        }
    }
    #[test]
    fn heading_avoids_pill_shelf_and_offscreen_hits_and_never_uses_an_item() {
        let m = Metrics::new(96);
        let mut g = Geometry::new(m,1136,860).unwrap();
        g.canvas.x = 280;
        g.canvas.w -= 280;
        let h = page(&"L".repeat(230));
        let (mut s,mut r) = (State::default(),Renderer::default());
        let v = view(g,false,1.);
        let b = Box2 {x:g.canvas.w-176,y:4,w:164,h:32};
        s.prepare_page(v,g,r.paper,Some(&h),Some(b),&mut r);
        let t = s.prepared.as_ref().unwrap().rows.as_ref().unwrap().title;
        assert!(t.x+t.w <= g.canvas.x+b.x);
        assert_eq!(s.hit(v,f64::from(g.canvas.x+61),130.),Some(Command::Title));
        assert_eq!(s.hit(v,61.,130.),None);
        let down = Visible { viewport: Viewport::new(v.viewport.scale(),0.).unwrap(), ..v };
        s.prepare_page(down,g,r.paper,Some(&h),None,&mut r);
        assert!(s.prepared.as_ref().unwrap().rows.is_none());
        assert!(r.images.is_empty());
    }
    #[test]
    fn heading_edit_local_undo_paste_selection_and_confirmed_retry() {
        let h = page("one two");
        let (mut s,g,v,mut r) = setup(&h);
        press(&mut s,Command::Title);
        assert!(s.active() && s.typing());
        s.activate_prepared(Command::Title,61.,134.,1100);
        s.drag_title(61.,134.);
        assert_eq!(title(&s).copy().unwrap().plain(),"one");
        s.drag_title(560.,134.);
        assert!(!title(&s).range().is_empty());
        assert!(s.key(65,true,false,5));
        assert!(s.key(67,true,false,5));
        s.key(88,true,false,5);
        assert!(title(&s).doc.is_empty());
        s.key(86,true,false,5);
        assert_eq!(title(&s).doc.plain(),"one two");
        s.key(90,true,false,5);
        assert!(title(&s).doc.is_empty());
        s.paste(6,Some("جلسه\r\nدوم\rA\nB"));
        assert!(!s.key(65,false,false,6));
        for u in "🦋".encode_utf16() { s.unit(u); }
        let value = "جلسه دوم A B🦋";
        assert_eq!(title(&s).doc.plain(),value);
        s.prepare_page(v,g,r.paper,Some(&h),None,&mut r);
        let save = s.finish(true).unwrap();
        assert_eq!(save,Some(rename("one two", value)));
        assert!(s.finish(true).is_err());
        s.unit(65);
        s.cancel();
        assert!(s.active() && !s.typing());
        s.settled(false);
        assert!(s.typing());
        let mut out = chrome(g);
        s.controls(&mut out,None,false);
        assert!(out.cells.iter().any(|c| c.text == TITLE_FAILED));
        assert_eq!(s.finish(true).unwrap(),save);
        s.settled(true);
        assert!(s.date_open() && !s.typing());
        assert_eq!(s.finish(false),Ok(None));
        assert!(!s.active());
    }
    #[test]
    fn heading398_style_preview_undo_escape_and_inheritance_wait_for_save() {
        let h = page("");
        let (mut s, g, v, mut r) = setup(&h);
        let large = TitleLook { font: "Arial".into(), size: 28, color: Some([112, 63, 24]) };
        s.last_look = large.clone();
        assert!(s.title_look().is_none());
        press(&mut s, Command::Title);
        assert_eq!(s.title_look(), Some(large.clone()));
        assert!(s.finish(false).unwrap().is_none()); // visiting alone never changes a page
        press(&mut s, Command::Title);
        s.paste(0, Some("Title"));
        s.key(65, true, false, 1);
        let range = title(&s).range();
        let small = TitleLook { size: 12, ..TitleLook::default() };
        s.set_title_look(small.clone());
        assert_eq!(s.title_look(), Some(small.clone()));
        assert_eq!(title(&s).range(), range);
        s.key(90, true, false, 1);
        assert_eq!(s.title_look(), Some(large.clone()));
        s.key(89, true, false, 1);
        assert_eq!(s.title_look(), Some(small.clone()));
        s.key(90, true, false, 1);
        assert_eq!(s.title_look(), Some(large.clone()));
        let default_rows = s.prepared.as_ref().unwrap().rows.as_ref().unwrap();
        let (base_title, base_date) = (default_rows.title, default_rows.date);
        s.prepare_page(v, g, r.paper, Some(&h), None, &mut r);
        let large_rows = s.prepared.as_ref().unwrap().rows.as_ref().unwrap();
        assert!(large_rows.title.y < base_title.y);
        assert_eq!(large_rows.date, base_date);
        s.set_title_look(small.clone());
        s.cancel();
        assert_eq!(s.last_look, large);
        press(&mut s, Command::Title);
        s.paste(0, Some("Save both"));
        s.set_title_look(small.clone());
        let expected = Save::Title(TitleChange { before_name: String::new(), after_name: "Save both".into(),
            before_look: TitleLook::default(), after_look: small.clone() });
        assert_eq!(s.finish(false), Ok(Some(expected.clone())));
        assert_eq!(s.last_look, large);
        s.settled(false);
        assert_eq!(s.last_look, large);
        assert_eq!(s.finish(false), Ok(Some(expected)));
        s.settled(true);
        assert_eq!(s.last_look, small);
    }

    #[test]
    fn heading_legacy_controls_are_not_renamed_on_focus_tab_or_undo() {
        for original in ["A\tB", "پ\u{1}ر", "A\r\nB", "\t", "  "] {
            let (mut s,_,_,_) = setup(&page(original));
            press(&mut s,Command::Title);
            assert_eq!(s.finish(false),Ok(None));
            press(&mut s,Command::Title);
            s.key(65,true,false,1);
            s.unit('X' as u16);
            s.key(90,true,false,1);
            assert_eq!(s.finish(true),Ok(None));
            assert!(s.date_open());
            assert_eq!(s.finish(false),Ok(None));
            press(&mut s,Command::Title);
            s.key(65,true,false,1);
            s.paste(2,Some("New title"));
            assert_eq!(s.finish(false),Ok(Some(rename(original, "New title"))));
        }
    }

    #[test]
    fn heading_bytes_whitespace_cancel_and_clipped_confirmation() {
        let (mut s,_,_,_) = setup(&page("old"));
        press(&mut s,Command::Title);
        s.key(65,true,false,1);
        s.paste(1,Some(&"س".repeat(128)));
        s.unit('س' as u16);
        assert_eq!(s.warning,Some(FULL));
        assert_eq!(title(&s).doc.plain().len(),256);
        s.cancel();
        assert_eq!(s.finish(false),Ok(None));
        press(&mut s,Command::Title);
        s.key(65,true,false,1);
        s.paste(1,Some("   "));
        assert_eq!(s.finish(false),Ok(Some(rename("old", ""))));
        let h = PageHeading { clipped:true, ..page(&"a".repeat(256)) };
        let (mut s,_,_,_) = setup(&h);
        press(&mut s,Command::Title);
        assert!(!s.active());
        let mut b = Browser::default();
        b.scope = Some(nightink::demo_bridge::LibraryScope { opening:1, page:Some(2), activation:3 });
        b.replace_clipped_title(3);
        assert!(b.form.is_none());
        b.replace_clipped_title(2);
        let f = b.form.unwrap();
        assert!(matches!(f.kind,FormKind::ReplaceClipped(2)) && !f.ready());
    }
    #[test]
    fn heading_omission_is_not_truncated_to_the_filename_in_a_short_success_receipt() {
        use crate::pdf_export::{Format, Phase, TITLE_OMITTED};
        #[derive(Default)]
        struct Labels(Vec<String>);
        impl Surface for Labels {
            fn fill(&mut self, _:Box2, _:Rgb) -> Result<(),()> { Ok(()) }
            fn patch(&mut self, _:Box2, _:&[u8]) -> Result<(),()> { Ok(()) }
            fn label(&mut self, _:Box2, s:&str, _:Rgb, _:i32, _:i32, _:Align) -> Result<(),()> {
                self.0.push(s.into()); Ok(())
            }
        }
        let m = Metrics::new(96);
        let mut scene = chrome(Geometry::new(m,720,232).unwrap());
        let cell = scene.add(Box2 {x:0,y:0,w:240,h:44}, format!("{TITLE_OMITTED}{}.pdf", "a".repeat(150)), Role::Info, None);
        let (mut labels, mut cache) = (Labels::default(),painter::Cache::default());
        cell.nav = Some(super::super::Nav::Receipt(Phase::Done,Format::Pdf));
        assert_eq!(draw_control(&mut labels,&mut cache,m,cell,false), Ok(true));
        assert_eq!(labels.0.join(" "), "PDF saved. Title left out: no room above your first cut.");
        cell.nav = Some(super::super::Nav::Receipt(Phase::Failed {safe:false},Format::Pdf));
        assert_eq!(draw_control(&mut labels,&mut cache,m,cell,false), Ok(false));
    }

    #[test]
    fn heading_date_live_draft_persian_input_repeat_reset_and_single_save() {
        let (mut s,_,_,_) = setup(&page(""));
        press(&mut s,Command::Date);
        assert!(!s.typing());
        press(&mut s,Command::Value(1));
        assert!(s.typing());
        s.unit('۲' as u16);
        assert!(s.key(9,false,false,0));
        for u in "۲۰۲۸".encode_utf16() { s.unit(u); }
        press(&mut s,Command::Step(4,1));
        press(&mut s,Command::Step(4,1));
        assert!(!s.typing());
        s.key(38,false,false,0);
        s.key(40,false,false,0);
        let date = PageMinute {year:2028,month:2,day:28,minute:58,..WHEN};
        assert_eq!(s.finish(false),Ok(Some(Save::Date { before:None,after:Some(date) })));
        s.settled(true);
        assert!(!s.active());
        let (mut s,_,_,_) = setup(&PageHeading {date:Some(date),..page("")});
        press(&mut s,Command::Date);
        press(&mut s,Command::Value(2));
        s.unit(55);
        assert_eq!(s.finish(false),Err(DATE_INVALID));
        press(&mut s,Command::Reset);
        assert_eq!(s.finish(false),Ok(Some(Save::Date { before:Some(date),after:None })));
        s.settled(false);
        assert!(s.date_open());
        s.cancel();
        assert!(!s.active());
    }
    #[test]
    fn heading397_clock_with_no_creation_time_opens_adjustable_without_an_implicit_save() {
        let h = PageHeading { created_ms: i64::MAX, created: None, ..page("") };
        let (mut s,g,v,_) = setup(&h);
        let date_target = s.prepared.as_ref().unwrap().rows.as_ref().unwrap().date;
        assert_eq!(s.hit(v, f64::from(date_target.x + 1), f64::from(date_target.y + 1)), Some(Command::Date));
        press(&mut s,Command::Date);
        assert!(s.date_open() && !s.typing());
        let mut popup = chrome(g);
        s.controls(&mut popup,None,false);
        for i in 0..5 {
            for cmd in [Command::Value(i), Command::Step(i,1), Command::Step(i,-1)] {
                assert!(popup.cells.iter().any(|c| c.action == Some(Act::Heading(cmd))));
            }
        }
        assert!(!popup.cells.iter().any(|c| c.action == Some(Act::Heading(Command::Reset))));
        assert_eq!(s.finish(false),Ok(None));
        assert!(!s.date_open());

        let mut d = Date::open(&h, || (WHEN, true));
        assert_eq!(d.preview(), Some(WHEN));
        assert!(d.uses_utc_fallback(WHEN));
        assert!(d.change(Command::Step(4,1)));
        assert_eq!(d.preview(), Some(WHEN.step(4,1)));
        assert!(!d.uses_utc_fallback(d.preview().unwrap()));
        assert!(d.change(Command::Step(4,-1)));
        assert!(d.uses_utc_fallback(d.preview().unwrap()));
        assert_eq!(d.save(), Ok(None));
        assert!(d.change(Command::Value(4)));
        d.digit('۳' as u16);
        assert_eq!(d.save(), Ok(Some(Save::Date { before:None, after:WHEN.replace(4,3) })));
        assert!(h.effective().is_none());
    }

    #[test]
    fn heading397_screen_marks_utc_in_the_heading_and_date_controls() {
        let mut h = page("Title");
        let (mut s, g, v, mut r) = setup(&h);
        let date_width = |s: &State| s.prepared.as_ref().unwrap().rows.as_ref().unwrap().date.w;
        let plain_width = date_width(&s);
        h.created_utc = true;
        s.prepare_page(v,g,r.paper,Some(&h),None,&mut r);
        assert!(date_width(&s) > plain_width);

        let summary = "UTC · Thursday 31 December 2026 · 15:48";
        press(&mut s,Command::Date);
        let mut popup = chrome(g);
        s.controls(&mut popup,None,false);
        assert!(popup.cells.iter().any(|c| c.text == summary));
        let pane = Box2 {x:0,y:112,w:g.client().w,h:100};
        let mut short = chrome(g);
        s.controls(&mut short,Some(pane),true);
        assert!(short.cells.iter().any(|c| c.action == Some(Act::Heading(Command::Value(4))) && c.text == "48 UTC"));
        assert_eq!(s.finish(false),Ok(None));

        h.date = Some(WHEN);
        s.prepare_page(v,g,r.paper,Some(&h),None,&mut r);
        assert_eq!(date_width(&s), plain_width);
        h.date = Some(WHEN.step(4,1));
        let mut d = Date::open(&h, || panic!("a saved override already exists"));
        assert!(!d.uses_utc_fallback(d.preview().unwrap()));
        assert!(d.change(Command::Reset));
        assert!(d.uses_utc_fallback(d.preview().unwrap()));
        assert_eq!(d.save(), Ok(Some(Save::Date { before: h.date, after: None })));
    }

    #[test]
    fn heading_date_panel_guard_retirement_clamping_and_band_on_short_windows() {
        for (dpi,width,height) in [(96,320,180),(192,320,232),(192,1440,840)] {
            let m = Metrics::new(dpi);
            let g = Geometry::new(m,m.px(width),m.px(height)).unwrap().with_heading_band(true).unwrap();
            let v = view(g,false,1.);
            let (mut s,mut r) = (State::default(),Renderer::default());
            s.prepare_page(v,g,r.paper,Some(&PageHeading {top_pt:None,..page("Test")}),None,&mut r);
            let mut clean = chrome(g);
            s.controls(&mut clean,None,false);
            assert_eq!(clean.cells.len(),2);
            for c in &clean.cells { assert!(c.rect.y+c.rect.h <= g.canvas.y); }
            press(&mut s,Command::Date);
            let mut popup = chrome(g);
            let pane = Box2 {x:0,y:m.px(height*2/3),w:g.client().w,h:m.px(height/3)};
            s.controls(&mut popup,Some(pane),true);
            let f = popup.date_rect().unwrap();
            assert!(f.x>=0 && f.x+f.w<=g.client().w && f.y>=0 && f.y+f.h<=pane.y-m.px(24));
            let proof = PanelPaint::default();
            proof.presented_commands(&popup,||500);
            proof.presented_commands(&popup,||panic!("identical rebind"));
            let index = popup.cells.iter().position(|c| c.action == Some(Act::Heading(Command::Value(0)))).unwrap();
            let b = popup.cells[index].rect;
            let (x,y) = (f64::from(b.x+1),f64::from(b.y+1));
            assert_eq!(proof.command_hit(&popup,x,y,Some(699),||950),None);
            assert_eq!(proof.command_hit(&popup,x,y,Some(701),||950),Some(index));
            assert!(proof.menu_input(x,y,false,701));
            assert!(!proof.menu_input(x,y,true,701));
            proof.presented_commands(&clean,||1000);
            assert!(proof.menu_input(x,y,false,1199));
            assert!(!proof.menu_input(x,y,false,1201));
        }
    }
    #[test]
    fn heading_export_is_opt_in_read_back_and_blocked_while_busy() {
        let mut b = Browser::default();
        b.scope = Some(nightink::demo_bridge::LibraryScope {opening:1,activation:3,page:Some(2)});
        b.position = Some(PagePosition {notebook:(11,"Book".into()),section:(20,"Section".into()),
            index:0,total:1,previous:None,next:None});
        b.export_open = true;
        let g = Geometry::new(Metrics::new(96),1440,840).unwrap();
        let scene = |b: &Browser| b.scene(g,nightink::export_layout::ExportMode::A4,Some(&PenPalette::default()),
            Look::default(),Default::default(),Default::default(),None,0,None);
        fn tick(s:&Chrome)->&CellPaint { s.cells.iter().find(|c| c.text == "Title and date").unwrap() }
        let off = scene(&b);
        assert!(!tick(&off).selected);
        assert!(tick(&off).action == Some(Act::Heading(Command::Export(true))));
        b.heading_export(true,true);
        let on = scene(&b);
        assert!(tick(&on).selected && tick(&on).action == Some(Act::Heading(Command::Export(false))));
        assert!(on.cells.iter().any(|c| c.text == "Title left out: no room above your first cut."));
        b.action_pending = true;
        assert!(tick(&scene(&b)).action.is_none());
    }
    #[test]
    fn heading_background_covers_only_its_rules_but_never_ink_or_images() {
        use crate::demo_bitmap::GuideRows;
        use crate::ink::{Sample,Stroke};
        let h = page("Alpha");
        let (mut s,g,v,mut r) = setup(&h);
        r.paper.lines = Lines::Grid;
        r.paper.margin = false;
        r.clear_heading();
        r.render(v.width,v.height,v.viewport,&[],None).unwrap();
        let plain = r.front().unwrap().bytes().to_vec();
        s.prepare_page(v,g,r.paper,Some(&h),None,&mut r);
        r.render(v.width,v.height,v.viewport,&[],None).unwrap();
        let decorated = r.front().unwrap().bytes().to_vec();
        let stride = r.front().unwrap().stride();
        let band_end = v.viewport.guide_y(0.).round() as usize;
        let [red, green, blue] = r.paper.paper;
        let bg = [blue, green, red, 0];
        // At this DPI the upper half-pixel of the first writing line is
        // row 99. Check that stripe, including beneath the patch, against
        // the original paper together with the complete body below it.
        for y in 0..band_end - 1 {
            let row = &decorated[y*stride..y*stride+v.width as usize*4];
            // The title patch is 60..540 here. Both exterior lanes lose
            // their grid, not just the rectangle behind the title letters.
            assert!(row[..60*4].chunks_exact(4).all(|p| p == bg));
            assert!(row[540*4..].chunks_exact(4).all(|p| p == bg));
        }
        assert_ne!(&plain[..band_end*stride], &decorated[..band_end*stride]);
        assert_eq!(&plain[(band_end-1)*stride..], &decorated[(band_end-1)*stride..]);
        let mut desired = GuideRows::default();
        desired.insert(56);
        assert!(r.front().unwrap().late_guide_patch(&desired).unwrap().rows().next().is_none());
        let stroke = Stroke { color:[101,12,220], width_pt:4., highlighter:false,
            samples:vec![Sample { x:100.,y:10.,p:1. },Sample { x:100.,y:-50.,p:1. }] };
        r.render(v.width,v.height,v.viewport,&[&stroke],None).unwrap();
        let i = stride*56+133*4;
        assert_eq!(&r.front().unwrap().bytes()[i..i+3], &[220,12,101]);
        let bg = [7,150,122];
        let (_,img) = heading_line(&Editor::default(),42.,400,bg,None).unwrap();
        r.images.push(nightink::image_asset::PlacedImage { id:100,asset:101,z:1,
            rect:nightink::model::Rect::new((88.,-48.),(130.,-15.)),picture:img });
        r.render(v.width,v.height,v.viewport,&[],None).unwrap();
        assert_eq!(&r.front().unwrap().bytes()[i..i+3], &[122,150,7]);
        s.prepare_page(v,g,r.paper,None,None,&mut r);
        r.images.clear();
        r.render(v.width,v.height,v.viewport,&[],None).unwrap();
        assert!(r.front().unwrap().bytes() == plain);
    }
}
