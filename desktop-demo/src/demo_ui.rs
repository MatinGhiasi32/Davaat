//! DPI metrics and the browser's pure, paged panel layout. Each cell has one physical-pixel
//! rectangle: the shell paints it and uses that very rectangle for its occurrence hit map.

use crate::defaults::{NARROW_SPACING_PT, RULE_SPACING_PT, WIDE_SPACING_PT};
use crate::demo_lifecycle::{Eraser, History, Lasso};
use crate::view_navigation::Jump;
use crate::demo_view::{ViewSample, MAX_SCALE, MIN_SCALE};
use nightink::demo_presets::PenPalette;
use nightink::export_layout::ExportMode;
use nightink::library::{LibraryAction, LibraryError, LibraryKind, LibraryRow, LibrarySnapshot, PagePosition, Placement};
use nightink::model::{hex, Id, Lines, Look, PenKind};

pub(crate) mod paint;
mod preset;
mod strip;

pub(crate) const ROWS: usize = 5;
// Follow the active row even when a short client splits one list across panel pages.
pub(crate) const FOLLOW_PAGE: usize = usize::MAX;
pub(crate) fn page_list(p: &PagePosition) -> (Vec<(Id, String)>, usize) {
    (vec![p.notebook.clone(), p.section.clone()], p.index / ROWS * ROWS)
}
const DPI_96: u32 = 96;
const PANEL_W: i32 = 424;
const STRIP_W: i32 = 160;
const MIN_CANVAS_W: i32 = 160;
const MIN_CLIENT_H: i32 = 232;
const BUTTON_H: i32 = 40;
const INFO_H: i32 = 28;
const PAD: i32 = 8;
const GAP: i32 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Metrics(u32);
impl Metrics {
    pub(crate) fn new(dpi: u32) -> Self { Self(if dpi == 0 { DPI_96 } else { dpi }) }
    pub(crate) fn px(self, dip: i32) -> i32 {
        ((i64::from(dip) * i64::from(self.0) + i64::from(DPI_96 / 2)) / i64::from(DPI_96)) as i32
    }
    pub(crate) fn dpi(self) -> u32 { self.0 }
    pub(crate) fn page_scale(self) -> f64 { f64::from(self.0) / 72.0 }
    pub(crate) fn rescale_page(self, old: Self, actual_scale: f64) -> f64 {
        // DPI changes the physical base; an independent runtime zoom factor is preserved.
        (actual_scale * (self.page_scale() / old.page_scale())).clamp(MIN_SCALE, MAX_SCALE)
    }
    pub(crate) fn min_client(self) -> (i32, i32) { (self.px(STRIP_W + MIN_CANVAS_W), self.px(MIN_CLIENT_H)) }
    pub(crate) fn strip_for(self, width: i32, prefer_strip: bool) -> bool {
        prefer_strip || width < self.px(PANEL_W + MIN_CANVAS_W)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Box2 { pub x: i32, pub y: i32, pub w: i32, pub h: i32 }
impl Box2 {
    pub(crate) fn contains(self, x: f64, y: f64) -> bool {
        f64::from(self.x) <= x && x < f64::from(self.x + self.w)
            && f64::from(self.y) <= y && y < f64::from(self.y + self.h)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Geometry { pub metrics: Metrics, pub panel: Box2, pub canvas: Box2, pub strip: bool }
impl Geometry {
    #[cfg(test)]
    pub(crate) fn new(metrics: Metrics, width: i32, height: i32) -> Option<Self> {
        Self::layout(metrics, width, height, false)
    }
    pub(crate) fn layout(metrics: Metrics, width: i32, height: i32, strip: bool) -> Option<Self> {
        // Show panel may borrow canvas space. Forced snaps may also be shorter than the
        // tracking minimum, but each panel page must still fit a full body row.
        if width < metrics.min_client().0 || height < metrics.px(180) { return None; }
        let panel_width = metrics.px(if strip { STRIP_W } else { PANEL_W }).min(width - 1);
        Some(Self { metrics, strip,
            panel: Box2 { x: 0, y: 0, w: panel_width, h: height },
            canvas: Box2 { x: panel_width, y: 0, w: width - panel_width, h: height },
        })
    }
    pub(crate) fn to_canvas(self, point: &mut ViewSample) {
        point.x -= f64::from(self.canvas.x);
        point.y -= f64::from(self.canvas.y);
    }
    pub(crate) fn panel_x(self, dip: i32) -> i32 {
        if self.strip || self.panel.w == self.metrics.px(PANEL_W) { self.metrics.px(dip) }
        else { ((i64::from(self.panel.w) * i64::from(dip) + i64::from(PANEL_W / 2)) / i64::from(PANEL_W)) as i32 }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum Act {
    History(History), Acknowledge(usize), TogglePanel, Jump(Jump),
    Books, Up, Trash, Prev, Next, Open(LibraryRow), Pick(LibraryRow), Page(LibraryAction),
    New, Rename, Delete, Restore(Id), Move, Place(Placement), Indent, Outdent, Cancel, Confirm,
    Eraser, Lasso, CopyInk, CutInk, PasteInk, DeleteInk,
    Pen(usize), EditPen, Preset(preset::Edit), SetPdfMode(ExportMode), ExportPdf(Option<Id>), PanelPage(usize),
}
#[derive(Clone, Copy)]
pub(crate) enum Status {
    Info(&'static str), Warning(&'static str), Uncertain,
    Brief { title: &'static str, panel: &'static str },
}
impl Default for Status {
    fn default() -> Self { Self::Info("") }
}
impl Status {
    pub(crate) fn paste_error(title: &'static str, empty: bool) -> Self {
        if empty { Self::Info(title) } else { Self::Brief { title, panel: "Picture not pasted" } }
    }
    pub(crate) fn library_error(error: &LibraryError) -> Self {
        let title = crate::demo_lifecycle::control_list::library_error(error);
        let panel = match error {
            LibraryError::Uncertain(_) => return Self::Uncertain,
            LibraryError::LastPage => "Keep one usable page",
            LibraryError::InvalidName => return Self::Warning(title), // Name forms have a full-width footer.
            LibraryError::InvalidParent | LibraryError::InvalidPosition => "Check the destination",
            LibraryError::NoPreviousPeer => "Needs a peer page above",
            LibraryError::InvalidLevel => "Two indent levels only",
            LibraryError::ParentDeleted => "Recover parent page first",
            LibraryError::InvalidPens => "Check the pen settings",
            LibraryError::StaleNode | LibraryError::UnsupportedNode => "Item unavailable",
            LibraryError::Budget => "Change too large",
            LibraryError::Busy(_) => "Library busy. No change.",
            _ => "No change. Check the list.",
        };
        Self::Brief { title, panel }
    }
    pub(crate) fn panel(self) -> (&'static str, bool) {
        match self {
            Self::Info(text) => (text, false),
            Self::Warning(text) => (text, true),
            // The narrowest shared footer has 199 DIPs for these ASCII warnings (~7 DIP/letter).
            Self::Brief { title, panel } => (if title.len() <= 28 { title } else { panel }, true),
            // Make room for Hide even on forced narrow panels. Keep the full instruction in the title.
            Self::Uncertain => ("Save uncertain. Keep open.", true),
        }
    }
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::Info(text) | Self::Warning(text) => text,
            Self::Brief { title, .. } => title,
            Self::Uncertain => crate::demo_lifecycle::SAVE_UNCONFIRMED,
        }
    }
}
impl Act {
    /// A canvas-only action must leave the displayed panel unchanged.
    pub(crate) fn panel_status(&self, current: Status) -> Status {
        if matches!(self, Self::Jump(_) | Self::ExportPdf(_)) { current } else { Status::default() }
    }
}
pub(crate) enum FormKind { New(LibraryKind, Option<Id>), Rename(Id), Pen(PenPalette), Delete(Id) }
pub(crate) struct Form { pub kind: FormKind, pub text: Vec<u16> }

impl Form {
    pub(crate) fn confirm(&self) -> Result<LibraryAction, &'static str> {
        let name = || String::from_utf16(&self.text).map_err(|_| "Text is not valid Unicode");
        Ok(match self.kind {
            FormKind::New(kind, parent) => LibraryAction::Create { kind, parent, name: name()?, placement: Placement::End },
            FormKind::Rename(id) => LibraryAction::Rename { id, name: name()? },
            FormKind::Delete(id) => LibraryAction::SoftDelete { id },
            FormKind::Pen(ref pens) => LibraryAction::SetPens { pens: pens.clone() },
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Swatch { Line([u8; 3]), Tile([u8; 3]) }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role { Info, Heading, Name, Quiet, Button, Page, Pen, Tile, Disabled, DisabledName, Warning, Loss }
impl Role {
    pub(crate) fn size(self) -> i32 {
        if matches!(self, Self::Heading | Self::Name | Self::DisabledName | Self::Page) { 16 } else { 14 }
    }
}
#[derive(PartialEq)]
pub(crate) struct CellPaint {
    pub rect: Box2, pub text: String, pub action: Option<Act>, pub swatch: Option<Swatch>,
    pub role: Role, pub selected: bool, pub divider_after: bool,
}
impl CellPaint {
    pub(crate) fn swatch_rim(&self) -> bool {
        let color = match self.swatch {
            Some(Swatch::Line(c)) => c,
            Some(Swatch::Tile(c)) if self.action.is_some() && !self.selected => c,
            _ => return false,
        };
        let [red, green, blue] = color.map(u16::from);
        3 * red + 6 * green + blue < 960
    }
    // The existing loss gate remains authoritative. Never dim for ordinary save barriers.
    pub(crate) fn disabled(&self, loss: bool) -> bool {
        matches!(self.role, Role::Disabled | Role::DisabledName)
            || (loss && self.action.is_some() && self.role != Role::Loss)
    }
}
#[derive(PartialEq)]
pub(crate) struct Chrome { pub geometry: Geometry, pub cells: Vec<CellPaint>, pub has_bitmap: bool }
impl Chrome {
    // The target may already permit a canvas again while the displayed scene is recovery.
    pub(crate) fn retain_bitmap(&self, controls_only: bool, geometry: Option<Geometry>) -> bool {
        self.has_bitmap && !controls_only && geometry == Some(self.geometry)
    }
    pub(crate) fn hit(&self, x: f64, y: f64) -> Option<usize> {
        self.cells.iter().position(|c| c.action.is_some() && c.rect.contains(x, y))
    }
    fn push(&mut self, y: i32, row: Row) {
        let height = self.geometry.metrics.px(row.height);
        self.cells.extend(row.cells.into_iter().enumerate().map(|(i, c)| {
            let x = self.geometry.panel_x(c.left);
            let w = self.geometry.panel_x(c.right) - x;
            CellPaint {
                rect: Box2 { x, y, w, h: height }, text: c.text, action: c.action, swatch: c.swatch,
                role: c.role, selected: c.selected, divider_after: row.divider && i == 0,
            }
        }));
    }
}

struct Cell {
    left: i32, right: i32, text: String, action: Option<Act>, swatch: Option<Swatch>,
    role: Role, selected: bool,
}
struct Row { height: i32, cells: Vec<Cell>, divider: bool }
impl Row {
    fn new(height: i32) -> Self { Self { height, cells: Vec::new(), divider: false } }
    fn label(&mut self, left: i32, right: i32, text: impl Into<String>, role: Role) -> &mut Cell {
        self.cells.push(Cell { left, right, text: text.into(), action: None, swatch: None, role, selected: false });
        self.cells.last_mut().expect("new cell")
    }
    // A command without an action is disabled. Prose always uses label(), never put().
    fn put(&mut self, left: i32, right: i32, text: impl Into<String>, action: Option<Act>) -> &mut Cell {
        let role = match action {
            None => Role::Disabled,
            Some(Act::Page(_)) => Role::Page,
            Some(Act::Open(_)) => Role::Name,
            Some(Act::Acknowledge(_)) => Role::Loss,
            Some(Act::Pen(_)) => Role::Pen,
            Some(Act::History(History::Undo | History::Redo) | Act::Eraser | Act::Lasso | Act::TogglePanel
                | Act::CopyInk | Act::CutInk | Act::PasteInk | Act::DeleteInk | Act::Confirm | Act::Restore(_)
                | Act::Place(_) | Act::Preset(_)) => Role::Button,
            _ => Role::Quiet,
        };
        let cell = self.label(left, right, text, role);
        cell.action = action;
        cell
    }
    fn message(text: impl Into<String>, role: Role) -> Self {
        let mut row = Self::new(INFO_H);
        row.label(PAD, PANEL_W - PAD, text, role);
        row
    }
    fn info(text: impl Into<String>) -> Self { Self::message(text, Role::Info) }
}

pub(crate) struct Panel<'a> {
    pub eraser: Eraser,
    pub paper: Look,
    pub lasso: Lasso,
    pub ink_selected: bool,
    pub lost: usize,
    pub pdf_mode: ExportMode,
    pub title: String,
    pub position: Option<&'a PagePosition>,
    pub snapshot: Option<&'a LibrarySnapshot>,
    pub palette: Option<&'a PenPalette>,
    pub unavailable: Option<&'static str>,
    pub status: &'a str,
    pub form: Option<&'a Form>,
    pub trash: bool,
    pub can_create: bool,
    pub prior_items: bool,
    pub moving: bool,
    pub moving_here: bool,
    pub selected: Option<&'a LibraryRow>,
}
impl Panel<'_> {
    // Use the same top row at every height, even on a paged panel or a four-row strip.
    fn header(&self, normal: Row, width: i32) -> Row {
        if self.lost == 0 { return normal; }
        let mut row = Row::new(BUTTON_H);
        // The separate-looking OK shares this entire hit. The title retains the exact count.
        let label = if width == STRIP_W {
            if self.lost > 99_999 { "Ink lost".into() } else { format!("{} lost", self.lost) }
        } else if self.lost == 1 { "1 stroke not saved".into() }
        else if self.lost > 999_999_999 { format!("{} lost", self.lost) }
        else { format!("{} strokes not saved", self.lost) };
        row.put(PAD, width - PAD, label, Some(Act::Acknowledge(self.lost)));
        row
    }

    #[cfg(test)]
    pub(crate) fn scene(self, geometry: Geometry, panel_page: usize) -> Chrome {
        self.scene_with_warning(geometry, panel_page, false)
    }

    pub(crate) fn scene_with_warning(self, geometry: Geometry, panel_page: usize, warning: bool) -> Chrome {
        let m = geometry.metrics;
        let mut out = Chrome { geometry, cells: Vec::new(), has_bitmap: self.palette.is_some() };
        if geometry.strip { return self.strip(out); }
        let mut header = Row::new(BUTTON_H);
        let mut body = if let Some(Form { kind: FormKind::Pen(draft), .. }) = self.form {
            preset::rows(&mut header, draft)
        } else if let Some(form) = self.form {
            // Forms are modal in the original UI. Show the existing prompt, field and complete
            // Confirm/Cancel row together instead of leaving them below a long disabled list.
            header.label(8, 416, "NightInk", Role::Heading);
            Self::form_rows(form)
        } else {
            header.put(8, 110, "Notebooks", Some(Act::Books));
            header.put(116, 178, "Up", Some(Act::Up));
            header.put(184, 310, "Recycle bin", Some(Act::Trash));
            header.put(316, 416, "New", self.can_create.then_some(Act::New));
            self.browser_rows()
        };
        out.push(m.px(PAD), self.header(header, PANEL_W));
        let mut body_top = m.px(PAD) + m.px(BUTTON_H) + m.px(GAP);
        let status_y = geometry.panel.h - m.px(PAD) - m.px(INFO_H);
        let body_bottom = status_y - m.px(GAP);
        let pager_y = body_bottom - m.px(BUTTON_H);
        if let Some(p) = self.position.filter(|_| self.palette.is_some() && self.form.is_none() && !self.moving) {
            let mut quick = Row::new(BUTTON_H);
            let step = |id| Act::Page(LibraryAction::SelectPage { id });
            quick.put(8, 159, "Previous page", p.previous.map(step));
            quick.put(165, 286, "Next page", p.next.map(step));
            quick.put(292, 416, "New page", Some(Act::Page(LibraryAction::NewPage)));
            // Separate ellipsized cells keep long notebook names from hiding the page number.
            let mut line = Row::new(INFO_H);
            line.label(8, 129, &p.notebook.1, Role::Info);
            line.label(129, 260, format!("/ {}", p.section.1), Role::Info);
            line.label(260, 416, format!("/ page {} of {}", p.index + 1, p.total), Role::Info);
            // Pin the shortcuts where there is still room for a full row and the pager.
            for row in [quick, line] {
                let height = m.px(row.height) + m.px(GAP);
                if body_top + height + m.px(BUTTON_H) <= pager_y - m.px(GAP) {
                    out.push(body_top, row);
                    body_top += height;
                } else { body.insert(0, row); }
            }
        }
        let rows_height = |r: &Row| m.px(r.height) + m.px(GAP);
        let body_height: i32 = body.iter().map(rows_height).sum();
        let hide = self.form.is_none() && self.palette.is_some();
        // The toggle shares the status row on a single page, or the page
        // counter on short clients. Keep the pager and every button full size.
        let footer_y = if hide { geometry.panel.h - m.px(PAD) - m.px(BUTTON_H) } else { status_y };
        let paged = body_height > footer_y - body_top;
        let mut pages = vec![Vec::new()];
        let mut y = body_top;
        let available_bottom = if paged { pager_y - m.px(GAP) } else { body_bottom };
        for row in body {
            if y + m.px(row.height) > available_bottom && y > body_top {
                pages.push(Vec::new());
                y = body_top;
            }
            debug_assert!(y + m.px(row.height) <= available_bottom);
            let height = rows_height(&row);
            pages.last_mut().expect("at least one panel page").push((y, row));
            y += height;
        }
        let count = pages.len();
        let page = if panel_page == FOLLOW_PAGE {
            let active = self.snapshot.and_then(|s| s.page);
            pages.iter().position(|rows| rows.iter().any(|(_, row)| row.cells.iter().any(|c|
                matches!(&c.action, Some(Act::Open(r)) if Some(r.id) == active)))).unwrap_or(0)
        } else { panel_page.min(count - 1) };
        let mut visible = pages.swap_remove(page);
        // A seam belongs to the gap between two visible body rows, never to the pager.
        if let Some((_, last)) = visible.last_mut() { last.divider = false; }
        for (y, row) in visible { out.push(y, row); }
        if paged {
            let mut pager = Row::new(BUTTON_H);
            pager.put(8, 121, "Panel back", page.checked_sub(1).map(Act::PanelPage));
            if hide { pager.put(127, 297, format!("Hide panel {}/{count}", page + 1), Some(Act::TogglePanel)); }
            else { pager.label(127, 297, format!("Panel {}/{count}", page + 1), Role::Info); }
            pager.put(303, 416, "Panel next", (page + 1 < count).then_some(Act::PanelPage(page + 1)));
            out.push(pager_y, pager);
        }
        let status_role = if warning { Role::Warning } else { Role::Info };
        if hide && !paged {
            let mut footer = Row::new(BUTTON_H);
            footer.put(8, 124, "Hide panel", Some(Act::TogglePanel));
            footer.label(130, 416, self.status, status_role);
            out.push(footer_y, footer);
        } else { out.push(status_y, Row::message(self.status, status_role)); }
        out
    }

    fn tool_labels(&self) -> (&'static str, &'static str) {
        let lasso = if self.lasso.rectangle { "Rect" } else { "Lasso" };
        let eraser = if self.eraser.whole { "Eraser: whole" } else if self.eraser.selected { "Eraser: part" } else { "Eraser" };
        (lasso, eraser)
    }

    fn pen(&self, row: &mut Row, left: i32, right: i32, palette: &PenPalette, i: usize, next: bool) {
        let pen = &palette.presets()[i];
        let selected = !self.eraser.selected && !self.lasso.selected && !self.ink_selected && palette.selected() == i;
        let text = if next && self.ink_selected { "Recolor".into() } else if next { "Next pen".into() } else {
            format!("{}{}", if pen.kind == PenKind::Highlighter { "H" } else { "" }, i + 1)
        };
        let cell = row.put(left, right, text, Some(Act::Pen(i)));
        cell.selected = selected;
        cell.swatch = Some(Swatch::Line(pen.color));
    }

    fn browser_rows(&self) -> Vec<Row> {
        let controls_only = self.palette.is_none();
        let pageless = controls_only && self.unavailable.is_none();
        let mut heading = Row::new(BUTTON_H);
        heading.divider = true;
        heading.put(8, 76, "Undo", (!controls_only).then_some(Act::History(History::Undo)));
        heading.put(82, 150, "Redo", (!controls_only).then_some(Act::History(History::Redo)));
        let (label, next) = match self.pdf_mode {
            ExportMode::A4 => ("PDF: A4", ExportMode::Continuous),
            ExportMode::Continuous => ("PDF: long", ExportMode::A4),
        };
        heading.put(156, 286, label, (!controls_only).then_some(Act::SetPdfMode(next)));
        let collection = self.selected.filter(|row| row.kind != LibraryKind::Page);
        let label = if collection.is_some() { "Export page" } else { "Export PDF" };
        heading.put(292, 416, label, (!controls_only).then_some(Act::ExportPdf(None)));
        let mut rows = vec![heading];
        if !self.title.is_empty() { rows.push(Row::info(&self.title)); }
        if let Some(snapshot) = self.snapshot {
            if snapshot.rows.is_empty() {
                rows.push(Row::info(if self.trash { "Recycle bin is empty" }
                    else if self.can_create { "Empty — choose New" } else { "Empty" }));
            }
            for row in snapshot.rows.iter().take(ROWS) {
                let mut line = Row::new(BUTTON_H);
                let title = if row.name.is_empty() { "Untitled page" } else { &row.name };
                let left = if row.kind == LibraryKind::Page { 8 + 20 * row.level.clamp(0, 2) as i32 } else { 8 };
                if self.trash {
                    line.label(left, 306, format!("{:?}: {title}", row.kind), Role::Name);
                    line.put(312, 416, "Recover", (self.unavailable.is_none() && row.deleted.is_some()).then_some(Act::Restore(row.id)));
                } else {
                    let can_open = row.kind != LibraryKind::Page || (!pageless && !self.moving
                        && (!controls_only || snapshot.page != Some(row.id)));
                    let name = line.put(left, if controls_only { 416 } else { 306 }, title, can_open.then(|| Act::Open(row.clone())));
                    if !can_open { name.role = Role::DisabledName; }
                    name.selected = can_open && snapshot.page == Some(row.id);
                    if !controls_only {
                        if self.moving_here {
                            line.put(312, 416, "Before", Some(Act::Place(Placement::Before(row.id))));
                        } else {
                            let picked = self.selected.is_some_and(|s| s.id == row.id);
                            line.put(312, 416, if picked { "Selected" } else { "Manage" }, Some(Act::Pick(row.clone()))).selected = picked;
                        }
                    }
                }
                rows.push(line);
            }
            let mut list_nav = Row::new(BUTTON_H);
            list_nav.divider = true;
            list_nav.put(8, 110, "Previous", self.prior_items.then_some(Act::Prev));
            list_nav.put(116, 202, "Next", snapshot.next_offset.map(|_| Act::Next));
            if snapshot.truncated { list_nav.label(208, 416, "List budget reached", Role::Warning); }
            rows.push(list_nav);
        }
        let Some(palette) = self.palette else {
            if let Some(why) = self.unavailable {
                rows.push(Row::message(why, Role::Warning));
                rows.push(Row::info(if self.can_create { "Choose New to make a blank page here" } else { "Scroll or open another page" }));
                rows.push(Row::info("Ink and Undo wait for the page to display"));
            } else {
                rows.push(Row::info("No active page — recover from Recycle bin"));
                rows.push(Row::info("Or open a notebook or section and choose New"));
            }
            return rows;
        };
        if self.moving || (self.selected.is_some() && !self.ink_selected) {
            let mut management = Row::new(BUTTON_H);
            if self.moving {
                management.put(8, 187, "Move here at end", self.moving_here.then_some(Act::Place(Placement::End)));
                management.put(193, 320, "Cancel move", Some(Act::Cancel));
            } else {
                management.put(8, 80, "Rename", Some(Act::Rename));
                management.put(84, 137, "Move", Some(Act::Move));
                management.put(141, 201, "Delete", Some(Act::Delete));
                if self.selected.is_some_and(|row| row.kind == LibraryKind::Page) {
                    management.put(205, 322, "Make subpage", Some(Act::Indent));
                    management.put(326, 416, "Make page", Some(Act::Outdent));
                } else if let Some(row) = collection {
                    management.put(205, 329, "Export PDF", Some(Act::ExportPdf(Some(row.id))));
                }
            }
            rows.push(management);
        }
        let mut jumps = Row::new(BUTTON_H);
        jumps.divider = true;
        jumps.put(8, 118, "Top", Some(Act::Jump(Jump::Top)));
        jumps.put(124, 300, "Last writing", Some(Act::Jump(Jump::Last)));
        jumps.put(306, 416, "100%", Some(Act::Jump(Jump::Normal)));
        rows.push(jumps);
        let mut pens = Row::new(BUTTON_H);
        pens.label(8, 80, if self.ink_selected { "Recolor" } else { "Pens" }, Role::Heading);
        let (lasso, eraser) = self.tool_labels();
        pens.put(84, 154, lasso, Some(Act::Lasso)).selected = self.lasso.selected;
        pens.put(158, 302, eraser, Some(Act::Eraser)).selected = self.eraser.selected;
        pens.put(306, 416, "Edit preset", Some(Act::EditPen));
        rows.push(pens);
        for (group, presets) in palette.presets().chunks(8).enumerate() {
            let mut choices = Row::new(BUTTON_H);
            for col in 0..presets.len() {
                let i = group * 8 + col;
                let x = 8 + col as i32 * 51;
                self.pen(&mut choices, x, x + 47, palette, i, false);
            }
            rows.push(choices);
        }
        let active = palette.active_pen();
        let mut selected = Row::new(BUTTON_H);
        selected.divider = true;
        if self.ink_selected {
            selected.put(8, 84, "Copy", Some(Act::CopyInk));
            selected.put(90, 154, "Cut", Some(Act::CutInk));
            selected.put(160, 296, "Delete items", Some(Act::DeleteInk));
        } else {
            selected.label(8, 296, if self.eraser.selected {
                if self.eraser.whole { "Whole strokes — tap Eraser for part".into() }
                else { "Part — tap Eraser for whole strokes".into() }
            } else if self.lasso.selected && self.lasso.rectangle { "Rect — drag corner to corner".into() }
                else if self.lasso.selected { "Lasso — tap again for Rect".into() }
                else { format!("Selected: #{}   {} mm", hex(active.color), active.width_mm) }, Role::Info);
        }
        selected.put(302, 416, "Paste", Some(Act::PasteInk));
        rows.push(selected);
        let mut paper = Row::new(BUTTON_H);
        paper.put(8, 160, "Paper", Some(Act::History(History::CyclePaper)));
        if self.paper.lines != Lines::Blank {
            let name = match self.paper.rule_spacing_pt() {
                NARROW_SPACING_PT => "Narrow".into(),
                RULE_SPACING_PT => "Normal".into(),
                WIDE_SPACING_PT => "Wide".into(),
                pt => format!("{pt:.2} pt"),
            };
            paper.put(166, 416, format!("Spacing: {name}"), Some(Act::History(History::CycleSpacing)));
        }
        rows.push(paper);
        rows
    }

    fn form_rows(form: &Form) -> Vec<Row> {
        let hint = if matches!(form.kind, FormKind::Delete(_)) {
            "Move this item and its contents to the recycle bin?"
        } else { "Keyboard required: type the new name" };
        let mut rows = vec![Row::info(hint)];
        if !matches!(form.kind, FormKind::Delete(_)) { rows.push(Row::info(String::from_utf16_lossy(&form.text))); }
        let mut buttons = Row::new(BUTTON_H);
        buttons.put(8, 110, "Confirm", Some(Act::Confirm));
        buttons.put(116, 218, "Cancel", Some(Act::Cancel));
        rows.push(buttons);
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo_bitmap::BASE_PAGE_SCALE;
    use crate::demo_view::Viewport;
    use super::preset::Edit;
    use nightink::defaults::PENS;
    use nightink::demo_presets::{MAX_PRESETS, MAX_WIDTH_MM, MIN_WIDTH_MM};
    use nightink::model::Pen;
    use std::collections::BTreeSet;

    const SURFACE_BARS: i32 = 2 * (32 + 48); // Title bar and taskbar, 192 DPI.
    const SCREENS: &[(u32, i32, i32)] = &[
        (192, 1920, 2880 - SURFACE_BARS), (192, 2880, 1920 - SURFACE_BARS), (192, 1440, 1920 - SURFACE_BARS),
        (96, 1920, 1080), (120, 1920, 1080), (144, 2880, 1920), (192, 2880, 1920), (240, 2880, 1920),
        (192, 1440, 480), // small snapped client at 200%
        (120, 760, 360),  // small snapped client at 125%
        (240, 900, 452),  // forced narrower/shorter than the normal window track minimum
    ];

    fn fixture() -> LibrarySnapshot {
        let rows = (1..=ROWS as Id).map(|id| LibraryRow {
            id, parent: Some(23), kind: LibraryKind::Page, name: format!("Synthetic page {id}: {}", "long name ".repeat(12)),
            name_truncated: false, color: [0; 3], level: 0, deleted: None,
        }).collect();
        let pen = Pen { kind: PenKind::Highlighter, color: [60, 120, 180], width_mm: 6.0 };
        let pens = PenPalette::new(vec![pen; MAX_PRESETS], MAX_PRESETS - 1).unwrap();
        LibrarySnapshot { rows, next_offset: Some(10), truncated: false, page: Some(2), pens }
    }

    fn normal(s: &LibrarySnapshot) -> Panel<'_> {
        Panel {
            eraser: Eraser::default(), paper: Look::default(), lasso: Lasso::default(), ink_selected: false, lost: 0,
            pdf_mode: ExportMode::default(),
            position: None, title: "Pages: Synthetic notebook / Long section".into(), snapshot: Some(s), palette: Some(&s.pens),
            unavailable: None, status: "Choose an action for this item", form: None, trash: false,
            can_create: true, prior_items: true, moving: false, moving_here: false, selected: Some(&s.rows[1]),
        }
    }

    use super::paint::{Damage, PanelPaint};
    use crate::demo_lifecycle::{PaintProbe, PaintTag};
    use crate::guide_paint::PaintRect;

    fn repaint(g: Geometry, request: Option<Box2>) -> Damage {
        let c = g.canvas;
        let area = PaintRect { left: request.map_or(0, |r| r.x), top: 0, right: c.x + c.w, bottom: c.h };
        Damage::new(area, c, true)
    }

    #[test]
    fn names_selection_and_disabled_commands_are_data_not_text() {
        let mut s = fixture();
        for row in &mut s.rows { row.name = "* A & B".into(); }
        let g = Geometry::new(Metrics::new(96), 1440, 960).unwrap();
        let mut p = normal(&s);
        p.selected = Some(&s.rows[0]);
        p.prior_items = false;
        p.status = "Previous";
        let scene = p.scene(g, 0);
        validate(&scene);
        let names: Vec<_> = scene.cells.iter().filter(|c| c.role == Role::Name).collect();
        assert_eq!(names.len(), ROWS);
        assert!(names.iter().all(|c| c.text == "* A & B"));
        for (i, c) in names.iter().enumerate() { assert_eq!(c.selected, i == 1); }
        assert!(scene.cells.iter().any(|c| c.selected && matches!(&c.action, Some(Act::Pick(r)) if r.id == 1)));
        assert!(scene.cells.iter().any(|c| c.selected && c.text == "H16" && matches!(c.action, Some(Act::Pen(15)))));
        for role in [Role::Disabled, Role::Info] {
            assert!(scene.cells.iter().any(|c| c.role == role && c.text == "Previous" && c.action.is_none()));
        }
        for mode in 0..3 {
            let mut p = normal(&s);
            match mode { 0 => p.eraser.select(), 1 => p.lasso.select(), _ => p.ink_selected = true }
            assert!(!p.scene(g, 0).cells.iter().any(|c| c.role == Role::Pen && c.selected));
        }
    }

    #[test]
    fn refused_pictures_keep_the_full_reason_but_empty_clipboard_is_a_hint() {
        use nightink::image_asset::{parse_dib, TOO_LARGE};
        let empty = crate::demo_lifecycle::NOTHING_TO_PASTE;
        assert_eq!(Status::paste_error(empty, true).panel(), (empty, false));
        for reason in [TOO_LARGE, parse_dib(&[]).unwrap_err()] {
            let status = Status::paste_error(reason, false);
            assert_eq!(status.text(), reason);
            assert_eq!(status.panel(), ("Picture not pasted", true));
        }
        let limit = Status::library_error(&LibraryError::InvalidLevel);
        assert_eq!(limit.text(), "Pages allow only two levels of indentation");
        assert_eq!(limit.panel(), ("Two indent levels only", true));
    }

    #[test]
    fn stable_style_and_warning_roles_repaint_only_changed_pixels() {
        let s = fixture();
        for strip in [false, true] {
            let g = Geometry::layout(Metrics::new(144), 1920, 1440, strip).unwrap();
            let panel = PanelPaint::default();
            let scene = |status: Status| {
                let mut p = normal(&s);
                let (text, warning) = status.panel();
                p.status = text;
                p.scene_with_warning(g, 0, warning)
            };
            let old = scene(Status::Info("Same text"));
            let warning = Status::Warning("Same text");
            let current = scene(warning);
            panel.painted(repaint(g, None), None);
            // A strip has no status line. The same text with a new role matters only when visible.
            assert_eq!(panel.set(Some((&old, &current))), strip.then_some(g.canvas));
            assert_eq!(current.cells.iter().any(|c| c.role == Role::Warning && c.text == "Same text"), !strip);
            panel.painted(repaint(g, None), None);
            let request = panel.set(Some((&current, &scene(Act::Jump(Jump::Top).panel_status(warning)))));
            assert_eq!(request, Some(g.canvas));
            assert!(!repaint(g, request).panel);
            let mut changed = scene(warning);
            changed.cells.iter_mut().find(|c| c.role == Role::Pen && c.selected).unwrap().selected = false;
            assert_eq!(panel.set(Some((&current, &changed))), None);
        }
    }

    #[test]
    fn exactly_one_pen_is_marked_across_strip_and_paged_panel_boundaries() {
        let mut s = fixture();
        let pen = s.pens.active_pen().clone();
        for count in [1, 9, 10, MAX_PRESETS] {
            s.pens = PenPalette::new(vec![pen.clone(); count], count - 1).unwrap();
            for dpi in [96, 120, 144, 168, 192, 240] {
                let m = Metrics::new(dpi);
                for (w, h) in [(320,180), (480,232), (480,880), (583,880), (584,880), (720,232), (1440,880), (1440,960)] {
                    let strip = m.strip_for(m.px(w), false);
                    assert_eq!(strip, w < 584);
                    let g = Geometry::layout(m, m.px(w), m.px(h), strip).unwrap();
                    let mut marked = Vec::new();
                    let (buttons, _) = actions(|i| {
                        let scene = normal(&s).scene(g, i);
                        for cell in &scene.cells {
                            if let Some(Act::Pen(slot)) = cell.action {
                                assert_eq!(cell.role, Role::Pen);
                                if cell.selected { marked.push(slot); }
                            }
                        }
                        scene
                    });
                    assert_eq!(marked, [count - 1]);
                    assert!(buttons.contains("Toggle panel"));
                }
            }
        }
    }

    #[test]
    fn dividers_only_separate_visible_body_rows() {
        let s = fixture();
        let position = PagePosition { notebook: (17, "Studio".into()), section: (23, "Lighting".into()),
            index: 2, total: 8, previous: Some(1), next: Some(3) };
        let scene = |height, page| {
            let mut p = normal(&s);
            p.selected = None;
            p.title.clear();
            p.position = Some(&position);
            p.scene(Geometry::new(Metrics::new(96), 1440, height).unwrap(), page)
        };
        let tall = scene(880, 0);
        let dividers: Vec<_> = tall.cells.iter().filter(|c| c.divider_after).map(|c| c.rect.y + c.rect.h + 2).collect();
        assert_eq!(dividers, [170, 434, 478, 654]);
        actions(|i| {
            let short = scene(180, i);
            assert!(!short.cells.iter().any(|c| c.divider_after));
            short
        });
    }

    #[test]
    fn panel_noop_jump_keeps_saved_status_through_the_next_pen_preview() {
        use crate::view_navigation::Limits;
        let g = Geometry::new(Metrics::new(192), 2880, 1920 - SURFACE_BARS).unwrap();
        let limits = Limits::new(g.canvas.w, g.canvas.h, g.metrics.page_scale());
        let view = Viewport::new(limits.normal, 0.).unwrap();
        let s = fixture();
        let mut page = normal(&s);
        page.status = "Library updated";
        let uncertain = Act::Jump(Jump::Normal).panel_status(Status::Uncertain);
        assert_eq!(uncertain.panel(), ("Save uncertain. Keep open.", true));
        assert_eq!(uncertain.text(), crate::demo_lifecycle::SAVE_UNCONFIRMED);
        let old = page.scene(g, 0);
        let panel = PanelPaint::default();
        panel.painted(repaint(g, None), Some(PaintTag { generation: 1, raster: 1 }));
        for jump in [Jump::Top, Jump::Normal] {
            assert_eq!(limits.jump(view, jump, None), view);
            let mut preview = normal(&s);
            preview.status = Act::Jump(jump).panel_status(Status::Info("Library updated")).text();
            let next = preview.scene(g, 0);
            let request = panel.set(Some((&old, &next)));
            assert_eq!(request, Some(g.canvas));
            let damage = repaint(g, request);
            assert!(!damage.panel);
            assert_eq!(panel.painted(damage, None), None);
        }
    }

    #[test]
    fn panel_static_through_previews_lifts_saves_and_navigation() {
        check_static_panel(Geometry::new(Metrics::new(192), 2880, 1920).unwrap());
    }

    #[test]
    fn automatic_strip_stays_static_through_previews_lifts_saves_and_navigation() {
        let m = Metrics::new(192);
        let g = Geometry::layout(m, 960, 2880 - SURFACE_BARS, m.strip_for(960, false)).unwrap();
        assert_eq!((g.strip, g.canvas.x, g.canvas.w), (true, 320, 640));
        check_static_panel(g);
    }

    fn check_static_panel(g: Geometry) {
        let s = fixture();
        let mut scene = normal(&s).scene(g, 0);
        let panel = PanelPaint::default();
        assert_eq!(panel.set(None), None);
        let mut tag = PaintTag { generation: 1, raster: 1 };
        assert_eq!(panel.painted(repaint(g, None), Some(tag)), Some(tag));
        let tap = |tag: PaintTag, damaged| {
            let probe = PaintProbe { front: Some(tag), damaged, receipt: None };
            panel.permits(probe, tag, Some(tag.generation))
        };
        let (mut invalidations, mut paints) = (0, 0);
        for _ in 0..250 {
            assert!(tap(tag, false));
            for authoritative in [false, false, false, false, true] {
                if authoritative {
                    assert!(scene.retain_bitmap(false, Some(g)));
                    panel.withdraw(); // Lift/save wait, still showing old pixels.
                    assert!(!tap(tag, false));
                    tag.generation += 1;
                }
                let next = normal(&s).scene(g, 0);
                assert!(scene == next);
                let request = panel.set(Some((&scene, &next)));
                invalidations += usize::from(request.is_none());
                assert_eq!(request, Some(g.canvas));
                assert!(!tap(tag, false));
                tag.raster += 1;
                let damage = repaint(g, request);
                paints += usize::from(damage.panel);
                let receipt = authoritative.then_some(tag);
                assert_eq!(panel.painted(damage, receipt), receipt);
                if authoritative { assert!(!panel.request_retry(tag)); }
                assert_eq!(tap(tag, false), authoritative);
                scene = next;
            }
        }
        assert_eq!((invalidations, paints), (0, 0));
        assert!(tap(tag, false));
        panel.withdraw();
        assert!(!tap(tag, false));
        assert_eq!(panel.navigation(g.canvas), Some(g.canvas));
        assert!(!tap(tag, false));
    }

    #[test]
    fn panel_changes_and_windows_damage_repaint_once_without_stale_hits() {
        let g = Geometry::new(Metrics::new(96), 1920, 1080).unwrap();
        let s = fixture();
        let old = normal(&s).scene(g, 0);
        let mut next = normal(&s);
        next.ink_selected = true;
        let mut new = next.scene(g, 0);
        let panel = PanelPaint::default();
        let a = PaintTag { generation: 1, raster: 1 };
        let b = PaintTag { generation: 2, raster: 2 };
        panel.painted(repaint(g, None), Some(a));
        let change = panel.set(Some((&old, &new)));
        assert_eq!(change, None);
        assert_eq!(panel.get(), None);
        assert_eq!(panel.set(Some((&new, &new))), None); // staged, not painted
        let damage = repaint(g, change);
        assert!(damage.panel);
        assert_eq!(panel.painted(damage, Some(b)), Some(b));
        let probe = PaintProbe { front: Some(b), damaged: true, receipt: None };
        assert!(!panel.permits(probe, b, Some(b.generation)));
        let exposed = Damage::new(PaintRect { left: 8, top: 9, right: 80, bottom: 40 }, g.canvas, true);
        assert!(exposed.panel);
        assert_eq!(panel.painted(exposed, Some(b)), None);
        assert_eq!(panel.get(), Some(b)); // successful repair, no new receipt
        let repaired = PaintProbe { damaged: false, ..probe };
        assert!(!panel.permits(repaired, a, Some(a.generation)));
        assert!(!panel.permits(repaired, b, Some(a.generation)));
        assert!(panel.permits(repaired, b, Some(b.generation)));
        assert_eq!(panel.set(Some((&new, &new))), Some(g.canvas));
        assert!(!repaint(g, Some(g.canvas)).panel);
        let mut other = normal(&s);
        other.ink_selected = true;
        new.cells[0].action = Some(Act::Trash); // identical text, different destination
        assert_eq!(panel.set(Some((&new, &other.scene(g, 0)))), None);
    }

    #[test]
    fn panel_refused_page_retry_cannot_present_previous_page_on_damage() {
        let g = Geometry::new(Metrics::new(96), 1920, 1080).unwrap();
        let mut s = fixture();
        let panel = PanelPaint::default();
        let a = PaintTag { generation: 1, raster: 1 };
        let refused = PaintTag { generation: 2, raster: 2 };
        let b = PaintTag { generation: 3, raster: 3 };
        let page_a = normal(&s).scene(g, 0);
        assert!(page_a.retain_bitmap(false, Some(g)));
        assert!(!page_a.retain_bitmap(false, Geometry::new(Metrics::new(96), 1910, 1080)));
        assert_eq!(panel.painted(repaint(g, None), Some(a)), Some(a));

        panel.clear(); // Scope switch hides A but the renderer still owns its last good bitmap.
        s.page = Some(3);
        let mut controls = normal(&s);
        controls.palette = None;
        controls.unavailable = Some("Page cannot be displayed safely");
        let recovery = controls.scene(g, 0);
        for already_painted in [false, true] {
            assert_eq!(panel.set(None), None);
            if already_painted { assert_eq!(panel.painted(repaint(g, None), Some(refused)), Some(refused)); }
            // Ctrl+S has cleared canvas_refusal before withdrawal. The scene itself vetoes reuse.
            assert!(!recovery.has_bitmap);
            assert!(!recovery.retain_bitmap(false, Some(g)));
            panel.clear();
            // Either a queued first whole-window paint or a later canvas exposure during retry.
            let damage = repaint(g, already_painted.then_some(g.canvas));
            assert_eq!(panel.painted(damage, None), None);
            assert!(!panel.permits(PaintProbe::default(), refused, Some(refused.generation)));
            assert_eq!(panel.get(), None);
        }

        let page_b = normal(&s).scene(g, 0);
        assert!(page_b.has_bitmap);
        assert_eq!(panel.set(None), None);
        assert_eq!(panel.painted(repaint(g, None), Some(b)), Some(b));
        let probe = PaintProbe { front: Some(b), ..PaintProbe::default() };
        assert!(panel.permits(probe, b, Some(b.generation)));
    }

    #[test]
    fn panel_and_canvas_complex_damage_gets_one_whole_retry_per_raster() {
        for strip in [false, true] {
            let g = Geometry::layout(Metrics::new(96), 1920, 1080, strip).unwrap();
            let panel = PanelPaint::default();
            let mut tag = PaintTag { generation: 1, raster: 1 };
            assert_eq!(panel.painted(repaint(g, None), Some(tag)), Some(tag));
            let mixed = || Damage::new(PaintRect { left: 8, top: 0, right: 1920, bottom: 1080 }, g.canvas, false);
            for retry_succeeds in [true, false] {
                tag.raster += 1;
                assert_eq!(panel.navigation(g.canvas), Some(g.canvas));
                assert_eq!(panel.painted(mixed(), Some(tag)), None);
                assert_eq!(panel.get(), None);
                assert!(panel.request_retry(tag));
                assert!(panel.retry_pending(tag));
                let retry = if retry_succeeds { repaint(g, None) } else { mixed() };
                assert_eq!(panel.painted(retry, Some(tag)), retry_succeeds.then_some(tag));
                assert!(!panel.request_retry(tag));
                assert_eq!(panel.retry_pending(tag), !retry_succeeds);
                assert_eq!(panel.get(), retry_succeeds.then_some(tag));
            }
        }
    }

    #[test]
    fn panel_partial_failed_changed_page_resize_dpi_and_recovery_need_full_proof() {
        let s = fixture();
        let g = Geometry::new(Metrics::new(96), 1920, 1080).unwrap();
        let scene = normal(&s).scene(g, 0);
        let tag = PaintTag { generation: 1, raster: 1 };
        let panel = PanelPaint::default();
        for (dpi, width) in [(96, 1910), (144, 1920)] {
            panel.painted(repaint(g, None), Some(tag));
            let resized = normal(&s).scene(Geometry::new(Metrics::new(dpi), width, 1080).unwrap(), 0);
            assert_eq!(panel.set(Some((&scene, &resized))), None);
            assert_eq!(panel.get(), None);
        }
        panel.painted(repaint(g, None), Some(tag));
        panel.clear(); // Page switch or failed draw/EndPaint.
        assert_eq!(panel.set(Some((&scene, &scene))), None);
        for (bottom, covered) in [(1079, true), (1080, false)] {
            let area = PaintRect { left: 0, top: 0, right: 1920, bottom };
            assert_eq!(panel.painted(Damage::new(area, g.canvas, covered), Some(tag)), None);
            assert_eq!(panel.painted(repaint(g, Some(g.canvas)), Some(tag)), None);
            assert_eq!(panel.get(), None);
        }
        assert_eq!(panel.painted(repaint(g, None), Some(tag)), Some(tag));
        assert_eq!(panel.set(None), None); // Controls-only never inherits the prior hit map.
        assert_eq!(panel.painted(repaint(g, Some(g.canvas)), Some(tag)), None);
        assert_eq!(panel.get(), None);
    }

    fn validate(chrome: &Chrome) {
        let (panel, m) = (chrome.geometry.panel, chrome.geometry.metrics);
        assert_eq!(chrome.geometry.canvas.x, panel.w);
        for (i, cell) in chrome.cells.iter().enumerate() {
            let Box2 { x, y, w, h } = cell.rect;
            assert!(x > 0 && y > 0 && w > 0 && h > 0 && x + w < panel.w && y + h < panel.h, "{cell:?}", cell = cell.rect);
            let hit = cell.action.as_ref().map(|_| i);
            assert_eq!(chrome.hit(f64::from(x), f64::from(y)), hit);
            assert_eq!(chrome.hit(f64::from(x + w / 2), f64::from(y + h / 2)), hit);
            if matches!(cell.role, Role::Disabled | Role::DisabledName) { assert!(hit.is_none() && !cell.selected); }
            assert_eq!(chrome.hit(f64::from(x + w - 1), f64::from(y + h - 1)), hit);
            assert_ne!(chrome.hit(f64::from(x + w), f64::from(y)), Some(i));
            assert_ne!(chrome.hit(f64::from(x), f64::from(y + h)), Some(i));
            if hit.is_some() { assert!(h >= m.px(40)); }
            for other in &chrome.cells[i + 1..] {
                let a = other.rect;
                assert!(x + w <= a.x || a.x + a.w <= x || y + h <= a.y || a.y + a.h <= y, "cells overlap");
            }
        }
        assert!(chrome.hit(f64::from(panel.w), 50.0).is_none());
    }

    fn actions(mut scene: impl FnMut(usize) -> Chrome) -> (BTreeSet<String>, usize) {
        let mut actions = BTreeSet::new();
        let mut page = 0;
        loop {
            let chrome = scene(page);
            validate(&chrome);
            let mut next = None;
            for cell in &chrome.cells {
                let name = match cell.action.as_ref() {
                    None => continue,
                    Some(Act::PanelPage(n)) => {
                        if *n > page { next = Some(*n); } else { assert_eq!(page - 1, *n); }
                        continue;
                    }
                    Some(Act::Open(row)) => format!("Open {}", row.id),
                    Some(Act::Pick(row)) => format!("Manage {}", row.id),
                    Some(Act::Restore(id)) => format!("Recover {id}"),
                    Some(Act::Place(Placement::Before(id))) => format!("Before {id}"),
                    Some(Act::Pen(i)) => format!("Pen {i}"),
                    Some(Act::TogglePanel) => "Toggle panel".into(),
                    Some(Act::Jump(jump)) => {
                        assert_eq!(cell.text, match jump { Jump::Top => "Top", Jump::Last => "Last writing", Jump::Normal => "100%" });
                        cell.text.clone()
                    }
                    Some(_) => cell.text.clone(),
                };
                actions.insert(name);
            }
            let Some(n) = next else { break; };
            assert_eq!(n, page + 1);
            page = n;
            assert!(page < 24);
        }
        (actions, page + 1)
    }

    #[test]
    fn lasso_label_toggles_only_when_already_active() {
        let snap = fixture();
        let geometry = Geometry::new(Metrics::new(96), 320, 180).unwrap();
        let mut lasso = Lasso::default();
        for (tap, name) in [(true, "Lasso"), (true, "Rect"), (false, "Rect"), (true, "Rect"), (true, "Lasso")] {
            if tap { lasso.select(); } else { lasso.selected = false; }
            let (buttons, _) = actions(|i| {
                let mut panel = normal(&snap);
                panel.lasso = lasso;
                let scene = panel.scene(geometry, i);
                for c in scene.cells.iter().filter(|c| matches!(c.action, Some(Act::Lasso))) {
                    assert_eq!((c.text.as_str(), c.selected), (name, tap));
                }
                scene
            });
            assert!(buttons.contains(name));
        }
    }

    #[test]
    fn eraser_label_tracks_repeated_taps_and_the_pen_eraser_setting() {
        let snap = fixture();
        let narrow = [96, 120, 144, 168, 192].map(|dpi| (dpi, Metrics::new(dpi).px(320), Metrics::new(dpi).px(180)));
        let mut eraser = Eraser::default();
        let label = |eraser, expected: &str, active| {
            for &(dpi, width, height) in SCREENS.iter().chain(&narrow) {
                let geometry = Geometry::new(Metrics::new(dpi), width, height).unwrap();
                for selected in [false, true] {
                    let (buttons, _) = actions(|i| {
                        let mut panel = normal(&snap);
                        panel.eraser = eraser;
                        panel.ink_selected = selected;
                        let scene = panel.scene(geometry, i);
                        for c in scene.cells.iter().filter(|c| matches!(c.action, Some(Act::Eraser))) {
                            assert_eq!((c.text.as_str(), c.selected), (expected, active));
                        }
                        scene
                    });
                    for name in [expected, "Edit preset", "Paper", "Spacing: Normal"] {
                        assert!(buttons.contains(name), "missing {name} at {dpi} DPI");
                    }
                    assert!(buttons.contains("Paste"));
                    for name in ["Copy", "Cut", "Delete items"] { assert_eq!(buttons.contains(name), selected); }
                }
            }
        };
        eraser.select();
        label(eraser, "Eraser: part", true);
        eraser.select();
        label(eraser, "Eraser: whole", true);
        eraser.selected = false;
        label(eraser, "Eraser: whole", false);
        eraser.select();
        label(eraser, "Eraser: whole", true);
        eraser.select();
        label(eraser, "Eraser: part", true);
    }

    #[test]
    fn full_and_small_clients_keep_every_button_visible_and_exactly_hittable() {
        let snap = fixture();
        for &(dpi, width, height) in SCREENS {
            let m = Metrics::new(dpi);
            let geometry = Geometry::new(m, width, height).unwrap();
            assert_eq!(m.dpi(), dpi);
            assert_eq!(m.px(Role::Name.size()), (16 * dpi / 96) as i32);
            assert_eq!(m.px(Role::Button.size()), ((14 * dpi + 48) / 96) as i32);
            assert_eq!(m.min_client(), (m.px(320), m.px(232)));
            let (all, pages) = actions(|i| normal(&snap).scene(geometry, i));
            for name in ["Notebooks", "Up", "Recycle bin", "New", "Previous", "Next", "Rename", "Move", "Delete", "Edit preset", "Paper", "Spacing: Normal", "Export PDF"] {
                assert!(all.contains(name), "missing {name} at {dpi} DPI");
            }
            for id in 1..=ROWS {
                assert!(all.contains(&format!("Open {id}")));
                assert!(all.contains(&format!("Manage {id}")));
            }
            for slot in 0..MAX_PRESETS { assert!(all.contains(&format!("Pen {slot}"))); }
            assert!(all.contains("Eraser"));
            assert!(all.contains("Make subpage") && all.contains("Make page"));
            assert!(all.contains("Lasso"));
            assert!(all.contains("Toggle panel") && all.contains("Paste"));
            for name in ["Top", "Last writing", "100%"] { assert!(all.contains(name)); }
            assert_eq!(all.len(), 25 + 2 * ROWS + MAX_PRESETS);
            let (selected, _) = actions(|i| {
                let mut panel = normal(&snap);
                panel.ink_selected = true;
                panel.scene(geometry, i)
            });
            assert!(selected.contains("Copy") && selected.contains("Delete items") && !selected.contains("Delete"));
            assert!(selected.contains("Cut") && selected.contains("Paste"));
            for ink_selected in [true, false] {
                let (clipboard, _) = actions(|i| {
                    let mut panel = normal(&snap);
                    panel.ink_selected = ink_selected;
                    panel.scene(geometry, i)
                });
                assert!(clipboard.contains("Paste") && clipboard.contains("Paper"));
                for name in ["Copy", "Cut", "Delete items"] { assert_eq!(clipboard.contains(name), ink_selected); }
            }
            let first = normal(&snap).scene(geometry, 0);
            let toggle = first.cells.iter().find(|c| c.text == "PDF: A4").unwrap();
            let Some(Act::SetPdfMode(mode)) = toggle.action else { panic!("expected PDF toggle") };
            let mut panel = normal(&snap);
            panel.pdf_mode = mode;
            let long = panel.scene(geometry, 0);
            validate(&long);
            let toggle = long.cells.iter().find(|c| c.text == "PDF: long").unwrap();
            assert!(matches!(toggle.action, Some(Act::SetPdfMode(ExportMode::A4))));
            let export = first.cells.iter().find(|c| matches!(c.action, Some(Act::ExportPdf(None)))).unwrap();
            assert_eq!(export.rect.h, m.px(BUTTON_H));
            for (name, direction) in [("Undo", History::Undo), ("Redo", History::Redo)] {
                let button = first.cells.iter().find(|c| c.text == name).unwrap();
                assert!(matches!(button.action, Some(Act::History(d)) if d == direction));
                assert_eq!(button.rect.h, m.px(BUTTON_H));
            }
            assert_eq!(pages == 1, height >= 1080);
            let (moving, _) = actions(|i| {
                let mut panel = normal(&snap);
                panel.moving = true;
                panel.moving_here = true;
                panel.scene(geometry, i)
            });
            for id in 1..=ROWS { assert!(moving.contains(&format!("Before {id}"))); }
            assert!(moving.contains("Move here at end") && moving.contains("Cancel move"));
        }
    }

    #[test]
    fn open_page_follows_the_right_list_and_panel_with_one_tap_controls() {
        let mut snap = fixture();
        snap.page = Some(5);
        let mut p = PagePosition { notebook: (17, "Physics".into()), section: (23, "Week 3".into()),
            index: 9, total: 11, previous: Some(4), next: Some(6) };
        let (chain, offset) = page_list(&p);
        assert_eq!(chain, [p.notebook.clone(), p.section.clone()]);
        assert_eq!(offset, 5);
        assert_eq!(snap.rows[p.index - offset].id, snap.page.unwrap());
        let narrow = [96, 120, 144, 168, 192, 240].map(|dpi| (dpi, Metrics::new(dpi).px(320), Metrics::new(dpi).px(180)));
        for &(dpi, width, height) in SCREENS.iter().chain(&narrow) {
            let geometry = Geometry::new(Metrics::new(dpi), width, height).unwrap();
            let scene = |page, position| {
                let mut panel = normal(&snap);
                panel.title.clear();
                panel.position = Some(position);
                panel.scene(geometry, page)
            };
            let initial = scene(FOLLOW_PAGE, &p);
            validate(&initial);
            assert!(initial.cells.iter().any(|c| c.selected && c.text.starts_with("Synthetic page 5:")));
            if height >= geometry.metrics.px(MIN_CLIENT_H) {
                assert!(initial.cells.iter().any(|c| c.text == "New page"));
            }
            let mut saw_position = false;
            let (all, _) = actions(|i| {
                let chrome = scene(i, &p);
                if let Some(line) = chrome.cells.iter().find(|c| c.text == "Physics") {
                    saw_position = true;
                    for part in ["/ Week 3", "/ page 10 of 11"] {
                        assert!(chrome.cells.iter().any(|c| c.text == part && c.rect.y == line.rect.y));
                    }
                }
                for c in &chrome.cells {
                    let expected = match c.text.as_str() {
                        "Previous page" => LibraryAction::SelectPage { id: 4 },
                        "Next page" => LibraryAction::SelectPage { id: 6 },
                        "New page" => LibraryAction::NewPage,
                        _ => continue,
                    };
                    assert!(matches!(&c.action, Some(Act::Page(a)) if *a == expected));
                }
                chrome
            });
            assert!(saw_position);
            let (original, _) = actions(|i| normal(&snap).scene(geometry, i));
            assert!(original.is_subset(&all));
            for label in ["Previous page", "Next page", "New page"] { assert!(all.contains(label)); }
            // Exercise the populated, selected page in both layouts, including
            // the minimum-height client where only one body row fits at a time.
            for strip in [false, true] {
                let geo = Geometry::layout(geometry.metrics, width, height, strip).unwrap();
                let mut recovery = normal(&snap);
                recovery.palette = None;
                assert!(!recovery.scene(geo, 0).has_bitmap);
                let (buttons, _) = actions(|i| {
                    let mut panel = normal(&snap);
                    panel.position = Some(&p);
                    panel.ink_selected = true;
                    panel.lasso.select();
                    panel.lasso.select();
                    let scene = panel.scene(geo, i);
                    assert!(scene.retain_bitmap(false, Some(geo)));
                    assert!(scene.cells.iter().any(|c| matches!(c.action, Some(Act::TogglePanel))));
                    for c in scene.cells.iter().filter(|c| c.action.is_some()) {
                        if matches!(c.action, Some(Act::Lasso)) { assert!(c.selected && c.text == "Rect"); }
                        if matches!(c.action, Some(Act::Pen(_))) { assert!(!c.selected); }
                        let min = if strip { geo.metrics.px(70) } else { 47 * geo.panel.w / PANEL_W };
                        assert!(c.rect.w >= min, "{} at {dpi} DPI", c.text);
                    }
                    scene
                });
                for name in ["Rect", "Eraser", "Undo", "Redo", "Toggle panel"] { assert!(buttons.contains(name)); }
                for name in ["Previous page", "Next page", "New page", "Copy", "Cut", "Delete items", "Paste", "Top", "Last writing", "100%"] {
                    assert_eq!(buttons.contains(name), !strip, "{name} at {dpi} DPI");
                }
            }
        }
        let geo = Geometry::new(Metrics::new(192), 2880, 1920).unwrap();
        for (index, previous, next, disabled) in [(0, None, Some(6), "Previous page"), (10, Some(4), None, "Next page")] {
            p.index = index; p.previous = previous; p.next = next;
            let mut panel = normal(&snap);
            panel.position = Some(&p);
            let chrome = panel.scene(geo, FOLLOW_PAGE);
            assert!(chrome.cells.iter().any(|c| c.text == disabled && c.role == Role::Disabled && c.action.is_none()));
        }
    }

    #[test]
    fn narrow_client_fits_the_strip_then_returns_to_the_preferred_layout() {
        let snap = fixture();
        // 240% is 230.4 DPI; exercise both adjacent integer DPIs as well as 240 DPI.
        for (dpi, w, h, full) in [(96, 320, 232, 584), (144, 480, 348, 876), (192, 640, 464, 1168),
            (230, 767, 556, 1399), (231, 770, 558, 1405), (240, 800, 580, 1460)] {
            let m = Metrics::new(dpi);
            assert_eq!(m.min_client(), (w, h));
            for prefer_strip in [false, true] {
                let fit = |width| Geometry::layout(m, width, h, m.strip_for(width, prefer_strip)).unwrap();
                let before = fit(full);
                assert_eq!(before.strip, prefer_strip);
                assert!(fit(full - 1).strip);
                let narrow = fit(w);
                assert!(narrow.strip && narrow.canvas.w >= m.px(160));
                let strip = normal(&snap).scene(narrow, 0);
                validate(&strip);
                assert!(matches!(strip.cells[0].action, Some(Act::TogglePanel)));
                assert_eq!(fit(full), before);
            }
            // Explicit Show borrows canvas space. Hide is reachable on every panel page.
            let opened = Geometry::layout(m, w, h, false).unwrap();
            assert!(!opened.strip && opened.canvas.w > 0);
            let (buttons, _) = actions(|i| {
                let scene = normal(&snap).scene(opened, i);
                assert!(scene.cells.iter().any(|c| matches!(c.action, Some(Act::TogglePanel))));
                scene
            });
            for name in ["Notebooks", "Export PDF", "Edit preset", "New"] { assert!(buttons.contains(name)); }
        }
    }

    #[test]
    fn portrait_switch_keeps_zoom_and_requires_fresh_paint_for_each_layout() {
        use crate::view_navigation::Limits;
        let m = Metrics::new(192);
        let fit = |width, show: bool| Geometry::layout(m, width, 2880 - SURFACE_BARS, !show && m.strip_for(width, false)).unwrap();
        let view = Viewport::with_offset(m.page_scale() * 1.5, 73., 47.).unwrap();
        let snap = fixture();
        let paint = PanelPaint::default();
        let mut old = normal(&snap).scene(fit(1920, false), 0);
        let mut tag = PaintTag { generation: 1, raster: 1 };
        assert_eq!(paint.painted(repaint(old.geometry, None), Some(tag)), Some(tag));
        for g in [fit(960, false), fit(960, true), fit(960, false), fit(1920, false)] {
            let limits = Limits::new(g.canvas.w, g.canvas.h, m.page_scale());
            assert_eq!(limits.bound(view.scale(), view.scroll_x_pt(), view.scroll_y_pt()), view);
            let next = normal(&snap).scene(g, 0);
            validate(&next);
            assert_ne!(g.strip, old.geometry.strip);
            assert_eq!(paint.set(Some((&old, &next))), None);
            assert_eq!(paint.get(), None);
            tag.generation += 1;
            tag.raster += 1;
            let probe = PaintProbe { front: Some(tag), ..PaintProbe::default() };
            assert_eq!(paint.painted(repaint(g, Some(g.canvas)), Some(tag)), None);
            assert!(!paint.permits(probe, tag, Some(tag.generation)));
            assert_eq!(paint.painted(repaint(g, None), Some(tag)), Some(tag));
            assert!(paint.permits(probe, tag, Some(tag.generation)));
            old = next;
        }
    }

    #[test]
    fn strip_controls_and_all_pens_are_reachable_at_every_size() {
        let mut snap = fixture();
        let narrow = [96, 120, 144, 168, 192, 240].map(|dpi| (dpi, Metrics::new(dpi).px(320), Metrics::new(dpi).px(180)));
        for &(dpi, w, h) in SCREENS.iter().chain(&narrow) {
            let m = Metrics::new(dpi);
            let full = Geometry::new(m, w, h).unwrap();
            let (buttons, _) = actions(|i| {
                let scene = normal(&snap).scene(full, i);
                assert!(scene.cells.iter().any(|c| matches!(c.action, Some(Act::TogglePanel))));
                for c in scene.cells.iter().filter(|c| c.text == "Paste") { assert!(matches!(c.action, Some(Act::PasteInk))); }
                scene
            });
            assert!(buttons.contains("Paste"));
            let strip = Geometry::layout(m, w, h, true).unwrap();
            for g in [full, strip] {
                for lost in [1, 2] {
                    let mut page = normal(&snap);
                    page.lost = lost;
                    let scene = page.scene(g, 99);
                    validate(&scene);
                    let ok = &scene.cells[0];
                    assert!(matches!(ok.action, Some(Act::Acknowledge(n)) if n == lost));
                    assert_eq!(ok.role, Role::Loss);
                    assert!(!ok.disabled(true));
                    assert!(scene.cells[1..].iter().filter(|c| c.action.is_some()).all(|c| c.disabled(true)));
                    let expected = if g.strip { format!("{lost} lost") } else if lost == 1 { "1 stroke not saved".into() }
                        else { format!("{lost} strokes not saved") };
                    assert_eq!(ok.text, expected);
                    assert!(ok.rect.w - m.px(4) - m.px(3) >= m.px(136));
                    assert_eq!(scene.cells.iter().filter(|c| matches!(c.action, Some(Act::Acknowledge(_)))).count(), 1);
                    let r = ok.rect;
                    for x in [r.x, r.x + r.w / 2, r.x + r.w - 1] {
                        assert_eq!(scene.hit(x.into(), (r.y + r.h / 2).into()), Some(0));
                    }
                }
            }
            let edge = strip.canvas.x;
            assert_eq!(edge, m.px(160));
            assert_eq!(strip.canvas.w, w - edge);
            assert!(strip.canvas.w > full.canvas.w);
            assert!(strip.panel.contains(f64::from(edge - 1), 1.) && !strip.canvas.contains(f64::from(edge - 1), 1.));
            assert!(!strip.panel.contains(f64::from(edge), 1.) && strip.canvas.contains(f64::from(edge), 1.));
            let (buttons, count) = actions(|i| normal(&snap).scene(strip, i));
            assert_eq!(count, 1);
            for name in ["Toggle panel", "Eraser", "Lasso", "Undo", "Redo"] { assert!(buttons.contains(name)); }
            assert!(!buttons.contains("Notebooks"));
            let mut seen = BTreeSet::new();
            for _ in 0..MAX_PRESETS {
                let scene = normal(&snap).scene(strip, 99);
                validate(&scene);
                let mut next = None;
                for c in &scene.cells {
                    assert!(c.rect.w >= m.px(70));
                    if let Some(Act::Pen(i)) = c.action {
                        assert!(c.swatch.is_some());
                        seen.insert(i);
                        if c.text == "Next pen" { next = Some(i); }
                    }
                }
                let Some(i) = next else { break };
                assert_eq!(i, (snap.pens.selected() + 1) % MAX_PRESETS);
                let mut selected = normal(&snap);
                selected.ink_selected = true;
                let recolor = selected.scene(strip, 99);
                validate(&recolor);
                let button = recolor.cells.iter().find(|c| c.text == "Recolor").unwrap();
                assert!(matches!(button.action, Some(Act::Pen(slot)) if slot == i));
                assert!(button.rect.w - m.px(4) - m.px(3) >= m.px(63));
                assert!(snap.pens.select(i));
            }
            assert_eq!(seen.len(), MAX_PRESETS);
        }
    }

    #[test]
    fn management_exports_the_selected_collection_not_the_open_page() {
        let mut snap = fixture();
        for kind in [LibraryKind::Section, LibraryKind::Notebook] {
            snap.rows[1].kind = kind;
            for &(dpi, width, height) in SCREENS {
                let geo = Geometry::new(Metrics::new(dpi), width, height).unwrap();
                let (_, count) = actions(|i| normal(&snap).scene(geo, i));
                let mut targets = Vec::new();
                for page in 0..count {
                    for cell in normal(&snap).scene(geo, page).cells {
                        if let Some(Act::ExportPdf(target)) = cell.action {
                            targets.push((cell.text, target));
                        }
                    }
                }
                assert_eq!(targets, [("Export page".into(), None), ("Export PDF".into(), Some(2))]);
            }
        }
    }

    #[test]
    fn spacing_shows_the_current_size_except_on_blank_paper() {
        let snap = fixture();
        let geometry = Geometry::new(Metrics::new(192), 2880, 1920).unwrap();
        for (lines, spacing, label) in [(Lines::Grid, 24., Some("Spacing: Narrow")),
            (Lines::Ruled, 42., Some("Spacing: Wide")), (Lines::Grid, 14.17, Some("Spacing: 14.17 pt")),
            (Lines::Blank, 24., None)] {
            let mut panel = normal(&snap);
            panel.paper = Look { lines, spacing, ..Look::default() };
            let chrome = panel.scene(geometry, 0);
            let button = chrome.cells.iter().find(|c| matches!(c.action, Some(Act::History(History::CycleSpacing))));
            assert_eq!(button.map(|c| c.text.as_str()), label);
        }
    }

    #[test]
    fn subpages_indent_their_open_buttons_without_moving_manage() {
        let mut snap = fixture();
        for (row, level) in snap.rows.iter_mut().zip([0, 1, 2, i64::MAX, i64::MIN]) { row.level = level; }
        let m = Metrics::new(192);
        let geometry = Geometry::new(m, 2880, 1920).unwrap();
        let chrome = normal(&snap).scene(geometry, 0);
        validate(&chrome);
        let left: Vec<_> = chrome.cells.iter().filter(|c| matches!(c.action, Some(Act::Open(_)))).map(|c| c.rect.x).collect();
        assert_eq!(left, [8, 28, 48, 48, 8].map(|x| m.px(x)));
        assert!(chrome.cells.iter().filter(|c| matches!(c.action, Some(Act::Pick(_)))).all(|c| c.rect.x == m.px(312)));
        assert!(chrome.cells.iter().any(|c| c.text == "Selected" && matches!(&c.action, Some(Act::Pick(row)) if row.id == 2)));
        snap.rows[1].kind = LibraryKind::Section;
        assert!(!normal(&snap).scene(geometry, 0).cells.iter().any(|c| matches!(c.action, Some(Act::Indent | Act::Outdent))));
    }

    #[test]
    fn modal_and_recovery_controls_remain_reachable_when_paged() {
        let mut snap = fixture();
        snap.rows.iter_mut().for_each(|row| row.deleted = Some(1));
        snap.page = None;
        for &(dpi, width, height) in SCREENS {
            let geometry = Geometry::new(Metrics::new(dpi), width, height).unwrap();
            for kind in [FormKind::New(LibraryKind::Page, Some(1)), FormKind::Rename(1), FormKind::Pen(snap.pens.clone()), FormKind::Delete(1)] {
                let form = Form { kind, text: "a synthetic name".encode_utf16().collect() };
                let (controls, _) = actions(|i| {
                    let mut panel = normal(&snap);
                    panel.form = Some(&form);
                    panel.scene(geometry, i)
                });
                if matches!(form.kind, FormKind::Pen(_)) {
                    assert!(controls.contains("Done") && controls.contains("Cancel"));
                    assert!(!controls.contains("Add") && !controls.contains("Move right"));
                } else {
                    assert_eq!(controls, ["Cancel".to_owned(), "Confirm".to_owned()].into());
                }
            }
            let (recovery, _) = actions(|i| {
                let mut panel = normal(&snap);
                panel.palette = None;
                panel.trash = true;
                panel.can_create = false;
                panel.scene(geometry, i)
            });
            assert!(!recovery.contains("Export PDF"));
            assert!(!recovery.contains("Undo") && !recovery.contains("Redo") && !recovery.contains("Paper"));
            assert!(!recovery.contains("Eraser"));
            for id in 1..=ROWS { assert!(recovery.contains(&format!("Recover {id}"))); }
        }
    }

    #[test]
    fn dark_editor_tiles_get_a_rim_until_selected() {
        use nightink::defaults::PAGE;
        let s = fixture();
        let mut form = Form { kind: FormKind::Pen(PenPalette::default()), text: vec![] };
        for selected in [false, true] {
            let mut p = normal(&s);
            p.form = Some(&form);
            let scene = p.scene(Geometry::new(Metrics::new(96), 1440, 960).unwrap(), 0);
            let tile = scene.cells.iter().find(|c| matches!(c.action, Some(Act::Preset(Edit::Colour(PAGE))))).unwrap();
            assert!(matches!(tile.swatch, Some(Swatch::Tile(PAGE))));
            assert_eq!((tile.selected, tile.swatch_rim()), (selected, !selected));
            assert!(!scene.cells[0].swatch_rim()); // Preview is not an action.
            Edit::Colour(PAGE).apply(&mut form);
        }
    }

    #[test]
    fn preset_grid_and_every_editor_action_are_hittable_even_one_row_at_a_time() {
        let snap = fixture();
        let pens = PenPalette::new(snap.pens.presets()[1..].to_vec(), 2).unwrap();
        let form = Form { kind: FormKind::Pen(pens), text: vec![] };
        let narrow = [96, 120, 144, 168, 192].map(|dpi| (dpi, Metrics::new(dpi).px(320), Metrics::new(dpi).px(180)));
        for &(dpi, width, height) in SCREENS.iter().chain(&narrow) {
            let m = Metrics::new(dpi);
            let geometry = Geometry::new(m, width, height).unwrap();
            let mut edits = Vec::new();
            actions(|page| {
                let mut panel = normal(&snap);
                panel.ink_selected = true;
                panel.form = Some(&form);
                let chrome = panel.scene(geometry, page);
                for name in ["Done", "Cancel"] {
                    assert!(chrome.cells.iter().any(|c| c.text == name && c.action.is_some()));
                }
                for c in &chrome.cells {
                    if c.action.is_some() { assert!(c.rect.w >= m.px(46)); }
                    match c.action {
                        Some(Act::Preset(edit)) => { assert!(!edits.contains(&edit)); edits.push(edit); }
                        Some(Act::Confirm | Act::Cancel | Act::PanelPage(_)) | None => {}
                        _ => panic!("a browser action escaped into the modal editor"),
                    }
                }
                chrome
            });
            for pen in PENS { assert!(edits.contains(&Edit::Colour(pen.color))); }
            for i in 0..MAX_PRESETS - 1 { assert!(edits.contains(&Edit::Select(i))); }
            // Colours, fine/coarse RGB, kind and width, management, and every slot.
            assert_eq!(edits.len(), 24 + 12 + 4 + 4 + MAX_PRESETS - 1);
        }
    }

    #[test]
    fn preset_taps_edit_a_copy_until_done_and_reopen_in_order() {
        let mut snap = fixture();
        snap.pens = PenPalette::default();
        let geometry = Geometry::new(Metrics::new(192), 2880, 1920).unwrap();
        let browser = normal(&snap).scene(geometry, 0);
        assert!(browser.cells.iter().any(|c| matches!(c.swatch, Some(Swatch::Line(rgb)) if rgb == PENS[0].color)));
        let open = || Some(Form { kind: FormKind::Pen(snap.pens.clone()), text: vec![] });
        let tap = |form: &mut Option<Form>, label: &str| {
            let mut panel = normal(&snap);
            panel.form = form.as_ref();
            let chrome = panel.scene(geometry, 0);
            let cell = chrome.cells.iter().find(|c| if label == "Blue" {
                matches!(c.action, Some(Act::Preset(Edit::Colour(rgb))) if rgb == PENS[2].color)
            } else { c.text == label }).unwrap();
            let r = cell.rect;
            let hit = chrome.hit((r.x + r.w / 2) as f64, (r.y + r.h / 2) as f64).unwrap();
            match chrome.cells[hit].action {
                Some(Act::Preset(edit)) => edit.apply(form.as_mut().unwrap()),
                Some(Act::Cancel) => { form.take(); }
                Some(Act::Confirm) => return Some(form.as_ref().unwrap().confirm().unwrap()),
                _ => panic!("unexpected tap on {label}"),
            }
            None
        };
        let mut form = open();
        for name in ["Add", "Blue", "+", "Highlighter", "Move right", "Cancel"] {
            assert!(tap(&mut form, name).is_none());
        }
        assert!(form.is_none());
        let mut form = open();
        for name in ["Add", "Blue", "✓", "+16", "+", "Highlighter", "Move right", "Move left", "Move left", "Add", "Remove", "H1"] {
            assert!(tap(&mut form, name).is_none());
        }
        let mut panel = normal(&snap);
        panel.form = form.as_ref();
        let preview = panel.scene(geometry, 0);
        assert_eq!(preview.cells[0].text, "H1/11");
        assert!(preview.cells.iter().any(|c| c.selected && c.text == "H1" && matches!(c.action, Some(Act::Preset(Edit::Select(0))))));
        assert!(preview.cells.iter().any(|c| c.selected && c.text == "Highlighter"));
        assert!(matches!(preview.cells[0].swatch, Some(Swatch::Tile([53, 71, 128]))));
        let Some(LibraryAction::SetPens { pens }) = tap(&mut form, "Done") else { panic!() };
        let setting = pens.encode();
        assert!(setting.starts_with("v1:"));
        let reopened = PenPalette::decode(&setting).unwrap();
        assert_eq!(reopened.selected(), 0);
        assert_eq!(&reopened.presets()[1..], PenPalette::default().presets());
        assert_eq!(*reopened.active_pen(), Pen { kind: PenKind::Highlighter, color: [78, 120, 248], width_mm: 0.4 });
    }

    #[test]
    fn preset_limits_and_custom_widths_survive_other_edits() {
        let pen = Pen { kind: PenKind::Pen, color: [0, 1, 255], width_mm: 0.37123 };
        let mut form = Form { kind: FormKind::Pen(PenPalette::new(vec![pen.clone()], 0).unwrap()), text: vec![] };
        for edit in [Edit::Remove, Edit::Move(1), Edit::Width(0.0), Edit::Width(MAX_WIDTH_MM + 1.0)] {
            edit.apply(&mut form);
        }
        for _ in 0..MAX_PRESETS { Edit::Add.apply(&mut form); }
        let LibraryAction::SetPens { pens } = form.confirm().unwrap() else { panic!() };
        assert_eq!(pens.presets(), vec![pen; MAX_PRESETS]);
        assert_eq!(pens.selected(), MAX_PRESETS - 1);
        for (limit, label) in [(MIN_WIDTH_MM, "−"), (MAX_WIDTH_MM, "+")] {
            Edit::Width(limit).apply(&mut form);
            let snap = fixture();
            let mut panel = normal(&snap);
            panel.form = Some(&form);
            let chrome = panel.scene(Geometry::new(Metrics::new(96), 640, 800).unwrap(), 0);
            assert!(chrome.cells.iter().any(|c| c.text == label && c.role == Role::Disabled && c.action.is_none()));
        }
    }

    #[test]
    fn pointer_and_raster_round_trip_at_each_dpi_and_preserve_runtime_zoom() {
        assert_eq!(Metrics::new(0).page_scale(), BASE_PAGE_SCALE);
        for &(dpi, w, h) in SCREENS {
            let m = Metrics::new(dpi);
            let canvas = Geometry::new(m, w, h).unwrap();
            for zoom in [0.5, 1.0, 2.0] {
                let scale = m.rescale_page(Metrics::new(96), BASE_PAGE_SCALE * zoom);
                assert!((scale - (f64::from(dpi) / 72.0) * zoom).abs() < 1e-12);
                let view = Viewport::with_offset(scale, 73.0, 47.0).unwrap();
                // The exact page coordinate also projects into the physical raster using the
                // very same viewport; shell input only subtracts the painted bitmap origin.
                let (x, y) = view.to_view(73.125, 50.125).unwrap();
                let mut touch = ViewSample { x: x + f64::from(canvas.canvas.x), y, pressure: 0.5 };
                assert!(canvas.canvas.contains(touch.x, touch.y));
                canvas.to_canvas(&mut touch);
                assert_eq!(view.to_page(touch.x, touch.y).unwrap(), (73.125, 50.125));
            }
        }
    }
}
