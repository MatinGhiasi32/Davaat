//! DPI metrics and the browser's pure, paged panel layout. Each cell has one physical-pixel
//! rectangle: the shell paints it and uses that very rectangle for its occurrence hit map.

use crate::demo_lifecycle::{Eraser, History, Lasso};
use crate::view_navigation::Jump;
use crate::demo_view::{ViewSample, MAX_SCALE, MIN_SCALE};
use nightink::demo_presets::PenPalette;
use nightink::demo_presets::LaserStyle;
use nightink::export_layout::ExportMode;
use nightink::library::{LibraryAction, LibraryError, LibraryKind, LibraryRow, LibrarySnapshot, PagePosition, Placement};
use nightink::model::{ Id, Lines, Look, PenKind};

pub(crate) mod browser;
pub(crate) mod transition;
pub(crate) mod interaction;
pub(crate) mod after_edit;
pub(crate) mod paint;
pub(crate) mod shelf;
mod shelf_paint;
mod sections;
mod shelf_rows;
mod row_actions;
mod subpages;
pub(crate) mod hold;
pub(crate) mod text;
pub(crate) mod heading;
pub(crate) mod format;
mod search;
pub(crate) mod backups;
pub(crate) use search::FindEnter;
mod preset;
pub(crate) mod selection_menu;
mod export;
mod pdf_receipt;
mod band;
mod tray;
mod page_tab;
pub(crate) mod page_scroll;
pub(crate) use page_tab::Tab;
pub(crate) mod pages;
mod page_paint;
mod shapes;
pub(crate) fn laser_edge(color: painter::Rgb, paper: painter::Rgb) -> Option<painter::Rgb> {
    shapes::low_contrast(color, paper).then(|| if shapes::luminance(paper) < 0.23 { painter::TEXT } else { painter::CHROME })
}
mod shape_picker;
mod laser_picker;
mod overview;
pub(crate) mod cuts;
mod paper_picker;
pub(crate) mod study;
use crate::shape_tool::Shape;
pub(crate) mod painter;
use band::Art;
use pages::Nav;

pub(crate) fn selection_color(paper: painter::Rgb) -> painter::Rgb {
    use painter::{CHROME, SOFT, TEXT};
    // luminance already includes the 0.05 contrast offset.
    let background = shapes::luminance(paper);
    let contrast = |color| {
        let value = shapes::luminance(color);
        value.max(background) / value.min(background)
    };
    let better = |a, b| if contrast(a) >= contrast(b) { a } else { b };
    let neutral = better(SOFT, [92, 87, 82]);
    if contrast(neutral) >= 3. { neutral } else { better(TEXT, CHROME) }
}

pub(crate) fn ruler_colors(paper: painter::Rgb) -> [painter::Rgb; 4] {
    use painter::{CHROME, PRESS, RIM, SOFT, TEXT};
    if shapes::luminance(paper) > 0.4 {
        let ground = std::array::from_fn(|i| (f32::from(paper[i]) * 0.92 + f32::from(CHROME[i]) * 0.08).round() as u8);
        [ground, RIM, CHROME, PRESS]
    } else { [crate::demo_bitmap::ROOM_GROUND, SOFT, TEXT, PRESS] }
}

pub(crate) const ROWS: usize = 5;
// Follow the active row even when a short client splits one list across panel pages.
pub(crate) const FOLLOW_PAGE: usize = usize::MAX;
const FOLLOW_MENU: usize = usize::MAX - 1;
pub(crate) fn page_list(p: &PagePosition) -> (Vec<(Id, String)>, usize) {
    (vec![p.notebook.clone(), p.section.clone()], p.index / ROWS * ROWS)
}
const DPI_96: u32 = 96;
const PANEL_W: i32 = 240;
const MIN_CLIENT_W: i32 = 320;
const MIN_CLIENT_H: i32 = 232;
const BUTTON_H: i32 = 40;
const INFO_H: i32 = 28;
const BUILD_LABEL: &str = "Davaat · Build 39.91";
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
    pub(crate) fn min_client(self) -> (i32, i32) { (self.px(MIN_CLIENT_W), self.px(MIN_CLIENT_H)) }
    pub(crate) fn strip_for(self, width: i32, prefer_strip: bool) -> bool {
        prefer_strip || width < self.px(584)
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
pub(crate) struct Geometry {
    pub metrics: Metrics,
    pub band: Box2,
    pub panel: Box2, // zero width when hidden
    pub canvas: Box2,
    pub strip: bool,
}
impl Geometry {
    #[cfg(test)]
    pub(crate) fn new(metrics: Metrics, width: i32, height: i32) -> Option<Self> {
        Self::layout(metrics, width, height, false)
    }
    #[cfg(test)]
    pub(crate) fn layout(metrics: Metrics, width: i32, height: i32, strip: bool) -> Option<Self> {
        Self::with_list(metrics, width, height, strip, true)
    }
    pub(crate) fn fits_lists(metrics: Metrics, width: i32, height: i32) -> bool {
        width >= metrics.px(480) && height >= metrics.px(530)
    }
    pub(crate) fn with_list(metrics: Metrics, width: i32, height: i32, strip: bool, listed: bool) -> Option<Self> {
        if width < metrics.min_client().0 || height < metrics.px(180) { return None; }
        // Explicit Show can borrow space even on the smallest snapped client.
        let column = if strip || !listed { 0 } else { metrics.px(PANEL_W) };
        let band = if height < metrics.px(360) { 44 } else { 68 };
        let top = metrics.px(if strip { band } else { band + 40 });
        Some(Self { metrics, strip,
            band: Box2 { x: 0, y: 0, w: width, h: metrics.px(band) },
            panel: Box2 { x: width - column, y: top, w: column, h: height - top },
            canvas: Box2 { x: 0, y: top, w: width - column, h: height - top },
        })
    }
    pub(crate) fn client(self) -> Box2 {
        Box2 { x: 0, y: 0, w: self.band.w, h: self.canvas.y + self.canvas.h }
    }
    /// Only edges adjoining controls stop ordinary ink. Captured strokes
    /// may still extend past the window's other edges.
    pub(crate) fn canvas_input(self, mut x: f64, mut y: f64, captured: bool) -> bool {
        if captured {
            // Clamp only the edge test, never the sample stored in the page.
            let client = self.client();
            x = x.clamp(0., f64::from(client.w - 1));
            y = y.clamp(0., f64::from(client.h - 1));
        }
        self.canvas.contains(x,y)
    }
    /// Remember crossings before translation, but do not act until the full
    /// optional history (including any points later thinned out) is trusted.
    pub(crate) fn map_history(self, history: &mut [crate::demo_lifecycle::Packet]) -> bool {
        let mut crossed = false;
        for q in history.iter_mut().filter_map(|p| p.point.as_mut()) {
            crossed |= !self.canvas_input(q.x, q.y, true);
            self.to_canvas(q);
        }
        crossed
    }
    pub(crate) fn to_canvas(self, point: &mut ViewSample) {
        point.x -= f64::from(self.canvas.x);
        point.y -= f64::from(self.canvas.y);
    }
}

// These only change the visible slice of a list, never the active item.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Part { Pages { offset: usize, first: usize }, Shelf(usize), Window(LibraryKind, usize), BinPrev, BinNext }

#[derive(Clone, PartialEq)]
pub(crate) enum Act {
    Laser,
    EditLaser,
    LaserPane(laser_picker::Pane),
    SetLaser(LaserStyle),
    History(History), Acknowledge(usize), TogglePanel, Jump(Jump),
    Study(study::Command),
    PageCuts,
    ResetCuts(bool),
    Toolbar(Tab),
    PageSetup,
    Picture(crate::picture::Source),
    TextBox,
    Heading(heading::Command),
    Format(format::Command),
    Text(text::Command),
    Overview, CloseOverview, TurnSheets(usize, u64), Sheet(usize, u64),
    OpenExport, CloseExport, DismissReceipt, ExportCurrent(export::Choice), SavePicture { chooser: bool, revision: u64 },
    ExportMenu(LibraryRow), ExportRow(export::RowChoice), ExportTool(export::ToolChoice),
    ToggleList, ReturnToPages, Sections(Id), Section(Id, Option<Id>), NewSection(Id),
    EditSection(LibraryRow),
    Shelf, ShelfBook(LibraryRow), ShelfDots(LibraryRow), ShelfBin, NewBook, NamedPage(Id), Utilities,
    Find, CloseFind, Found(Id), MoreResults(Id), EarlierResults(Id), AllStars,
    Star { id: Id, starred: bool },
    SectionColor(Id, painter::Rgb),
    SectionMore(Id),
    SectionMoveTo(Id, Id),
    SectionBooks(usize),
    Backup(backups::Command),
    Fold { id: Id, folded: bool, first: usize },
    PagePart(Part), Put(Option<Id>, Placement),
    Books, Up, Trash, Prev, Next, Open(LibraryRow), Pick(LibraryRow), OpenPageMenu(LibraryRow), Page(LibraryAction),
    New, Rename, Delete, Restore(Id), Move, Place(Placement),
    Indent, Outdent, Cancel, Confirm,
    Shapes, OpenShapes, CloseShapes, PickShape(Shape), Paper, ClosePaper,
    InsertSpace,
    SelectRectangle,
    BrowseShapes(Shape),
    PaperPane(paper_picker::Pane),
    Ruler,
    Eraser, Lasso, CopyInk, CutInk, PasteInk, DeleteInk,
    SelectAllInk,
    DuplicateInk,
    SelectionMenu(selection_menu::Command),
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
            LibraryError::GroupFull => "Page group full (64)",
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
            // The message line uses text() for the full instruction.
            Self::Brief { title, panel } => (if title.len() <= 28 { title } else { panel }, true),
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
    pub(crate) fn select_tool<P: crate::demo_lifecycle::Port>(&self, life: &mut crate::demo_lifecycle::Life<P>) {
        if matches!(self, Act::Laser | Act::EditLaser) { life.select_laser(); return; }
        life.laser.leave();
        match self {
            Act::Eraser => {
                life.shape = None;
                if life.selection.is_some() { life.eraser.selected = false; }
                life.selection = None;
                life.lasso.selected = false;
                life.eraser.select();
            }
            Act::InsertSpace => {
                life.shape = None;
                life.selection = None;
                life.eraser.selected = false;
                // Share the lasso trail without changing the remembered barrel mode.
                life.lasso.selected = true;
                life.lasso.room = true;
            }
            Act::Lasso | Act::SelectRectangle => {
                // A temporary barrel selection already puts the lasso in hand.
                if life.selection.is_some() { life.lasso.selected = true; }
                life.select_lasso();
                life.lasso.rectangle = matches!(self, Act::SelectRectangle);
            }
            _ => unreachable!("not a tool action"),
        }
    }

    pub(crate) fn edit_ink<P: crate::demo_adapter::DesktopPort>(
        &self, life: &mut crate::demo_lifecycle::Life<P>, sequence: impl FnOnce() -> u32,
    ) {
        use crate::demo_lifecycle::SelectionAction;
        if *self == Act::SelectAllInk { return life.select_all(); }
        life.selection_action(match self {
            Act::DuplicateInk => SelectionAction::Duplicate,
            Act::CopyInk => SelectionAction::Remember(sequence()),
            Act::CutInk => SelectionAction::Cut(sequence()),
            Act::DeleteInk => SelectionAction::Delete,
            _ => unreachable!("not a selection command"),
        });
    }

    /// A canvas-only action must leave the displayed panel unchanged.
    pub(crate) fn panel_status(&self, current: Status) -> Status {
        if matches!(self, Self::Toolbar(_) | Self::Jump(_) | Self::PageCuts | Self::PageSetup | Self::Overview | Self::CloseOverview | Self::TurnSheets(..) | Self::Sheet(..)
            | Self::OpenExport | Self::CloseExport | Self::ExportPdf(_) | Self::SavePicture { .. }
            | Self::ExportCurrent(_) | Self::ExportRow(_) | Self::Shapes | Self::OpenShapes
            | Self::BrowseShapes(_)
            | Self::PaperPane(_)
            | Self::Ruler
            | Self::PickShape(_) | Self::CloseShapes | Self::Paper | Self::ClosePaper | Self::Find | Self::CloseFind
            | Self::Found(_) | Self::MoreResults(_) | Self::EarlierResults(_) | Self::AllStars) { current } else { Status::default() }
    }
}
pub(crate) enum FormKind {
    New(LibraryKind, Option<Id>),
    // Retain the section-form test seam; section creation no longer opens it in production.
    #[cfg_attr(not(test), allow(dead_code))]
    TabSection(Id),
    Rename(Id), ReplaceClipped(Id), Pen(PenPalette), Delete(Id),
}
pub(crate) struct Form { pub kind: FormKind, pub text: Vec<u16>, pub marked: bool, color: painter::Rgb, preset_id: u64, column: preset::State }

impl Form {
    fn target(&self) -> paint::Target {
        use paint::Target;
        match self.kind {
            FormKind::New(kind, parent) => Target::Create(kind, parent),
            FormKind::TabSection(book) => Target::TabSection(book),
            FormKind::Rename(id) | FormKind::ReplaceClipped(id) => Target::Rename(id),
            FormKind::Delete(id) => Target::Delete(id),
            FormKind::Pen(_) => Target::Palette(self.column.revision),
        }
    }
    pub(super) fn ready(&self) -> bool {
        !matches!(self.kind, FormKind::ReplaceClipped(_)) || !self.text.is_empty()
    }
    pub(crate) fn new(kind: FormKind, text: &str) -> Self {
        Self { kind, marked: false, color: painter::EDGE, text: text.encode_utf16().take(nightink::library::MAX_LIBRARY_NAME_BYTES).collect(), preset_id: 0, column: Default::default() }
    }
    pub(crate) fn edit_name(&mut self, unit: u16, focused: bool) -> bool {
        if !focused || !matches!(self.kind, FormKind::New(..) | FormKind::TabSection(_)
            | FormKind::Rename(_) | FormKind::ReplaceClipped(_)) { return false; }
        if self.marked && (unit == 8 || unit >= 0x20 && unit != 0x7f) {
            self.text.clear();
            self.marked = false;
        }
        if unit == 8 {
            if self.text.pop().is_some_and(|u| (0xdc00..=0xdfff).contains(&u))
                && self.text.last().is_some_and(|u| (0xd800..=0xdbff).contains(u)) { self.text.pop(); }
        } else if unit >= 0x20 && unit != 0x7f && self.text.len() < nightink::library::MAX_LIBRARY_NAME_BYTES {
            self.text.push(unit);
        } else { return false; }
        true
    }
    pub(crate) fn confirm(&self) -> Result<LibraryAction, &'static str> {
        if !self.ready() {return Err("Type a replacement name first");}
        let name = || String::from_utf16(&self.text).map_err(|_| "Text is not valid Unicode");
        Ok(match self.kind {
            FormKind::New(kind, parent) => LibraryAction::Create { kind, parent, name: name()?, placement: Placement::End },
            FormKind::TabSection(book) => LibraryAction::Create {
                kind: LibraryKind::Section, parent: Some(book), name: name()?, placement: Placement::End,
            },
            FormKind::Rename(id) | FormKind::ReplaceClipped(id) => LibraryAction::Rename { id, name: name()? },
            FormKind::Delete(id) => LibraryAction::SoftDelete { id },
            FormKind::Pen(ref pens) => LibraryAction::SetPens { pens: pens.clone() },
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Swatch {
    ManualCut,
    Tile([u8; 3]),
    Paper(Option<[u8; 3]>),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role { Info, Name, Quiet, Button, Page, Pen, Tile, Disabled, DisabledName, Warning, Loss,
    ShapeHeading,
    BuildLabel,
    HeadingBand,
    DateFrame,
    DateLabel,
    ExportHeading,
    ExportWarning,
    SelectionFrame,
    SelectionButton,
    SelectionPressed,
    PaperTitle,
    PaperHeading,
    SetupTile(nightink::demo_bridge::PageSetup),
    SetupButton,
}
impl Role {
    pub(crate) fn size(self) -> i32 {
        if matches!(self, Self::Name | Self::DisabledName | Self::Page) { 15 } else { 14 }
    }
}
// Normally Act is the entire press identity. These operations have a live
// result that changes with each tap, or an implicit target not carried by Act.
#[derive(Clone, Copy, PartialEq)]
enum Intent {
    PageStep(bool), ListStep(bool), Width(bool), Channel(usize, i8), MovePreset(bool),
    Recolour(usize, [u8; 3]),
}

#[derive(PartialEq)]
pub(crate) struct CellPaint {
    // Pixels only. Admission still requires the bound target and an exact publication.
    hide_loss_ok: bool,
    preview: Option<overview::Patch>,
    intent: Option<Intent>,
    nav: Option<Nav>, art: Option<Art>,
    subtitle: Option<Box<str>>,
    section_name: Option<Box<str>>,
    pub(super) clip: Option<Box2>,
    pub rect: Box2, pub text: String, pub action: Option<Act>, pub swatch: Option<Swatch>,
    pub role: Role, pub selected: bool, pub divider_after: bool,
}
impl CellPaint {
    pub(crate) fn floating_message(&self, g: Geometry) -> bool {
        g.strip && self.nav == Some(Nav::Message) && self.rect.x < g.canvas.x + g.canvas.w
    }
    // Dispatch IDs, preset steps and other command targets are not paint.
    // The painter only inspects the action variant (or its absence).
    fn same_picture(&self, other: &Self) -> bool {
        // A fresh A4 cut can still look like the same blank sheet. Request
        // a real control repair so its new tap destination gets a receipt.
        (!matches!(self.action, Some(Act::Sheet(..) | Act::TurnSheets(..))) || self.action == other.action)
            && self.preview == other.preview && self.rect == other.rect && self.role == other.role && self.nav == other.nav && self.art == other.art
            && self.clip == other.clip && self.hide_loss_ok == other.hide_loss_ok
            && self.selected == other.selected && self.divider_after == other.divider_after
            && self.swatch == other.swatch && self.text == other.text && self.subtitle == other.subtitle && self.section_name == other.section_name
            // The same band pen can select ink or a draft. Rebind its hit on
            // the new receipt without repainting the entire unchanged header.
            && (self.role == Role::Pen && self.art.is_some() && self.action.is_some() && other.action.is_some()
                || self.action.as_ref().map(std::mem::discriminant) == other.action.as_ref().map(std::mem::discriminant))
    }
    pub(crate) fn swatch_rim(&self) -> bool {
        let color = match self.swatch {
            Some(Swatch::Tile(c)) if self.action.is_some() && !self.selected => c,
            _ => return false,
        };
        shapes::dim(color)
    }
    // The existing loss gate remains authoritative. Never dim for ordinary save barriers.
    pub(crate) fn disabled(&self, loss: bool) -> bool {
        matches!(self.role, Role::Disabled | Role::DisabledName)
            || (loss && self.role != Role::Loss && (self.action.is_some() || matches!(self.nav,Some(Nav::Shelf(_)))))
    }
}
#[derive(PartialEq)]
pub(crate) struct Chrome { targets: paint::Targets, section_line: Option<[u8; 3]>, pub geometry: Geometry, pub cells: Vec<CellPaint>, pub has_bitmap: bool }
impl Chrome {
    // The target may already permit a canvas again while the displayed scene is recovery.
    pub(crate) fn retain_bitmap(&self, controls_only: bool, geometry: Option<Geometry>) -> bool {
        self.has_bitmap && !controls_only && geometry == Some(self.geometry)
    }
    pub(crate) fn hit(&self, x: f64, y: f64) -> Option<usize> {
        let loss = self.cells.first().is_some_and(|c| c.role == Role::Loss);
        let hit = |c: &CellPaint| c.action.is_some() && !c.disabled(loss) && c.rect.contains(x, y) && c.clip.is_none_or(|clip| clip.contains(x, y));
        if self.format_bounds().is_some_and(|r| r.contains(x, y)) {
            return self.cells.iter().rposition(|c| matches!(c.action, Some(Act::Format(_))) && hit(c));
        }
        if self.date_rect().is_some_and(|r| r.contains(x, y)) {
            return self.cells.iter().rposition(|c| matches!(c.action, Some(Act::Heading(_))) && hit(c)
                && c.role != Role::HeadingBand);
        }
        if let Some(area) = self.tab_popup() {
            // Popup controls sit above the page or an already open shelf.
            if area.contains(x, y) { return self.cells.iter().rposition(hit); }
            return self.cells.iter().position(hit).or_else(|| self.section_outside(x, y, loss));
        }
        self.cells.iter().position(hit)
    }
    fn push(&mut self, x0: i32, y: i32, row: Row) {
        let height = self.geometry.metrics.px(row.height);
        self.cells.extend(row.cells.into_iter().enumerate().map(|(i, c)| {
            let x = x0 + self.geometry.metrics.px(c.left);
            let w = x0 + self.geometry.metrics.px(c.right) - x;
            CellPaint {
                hide_loss_ok: false, clip: None,
                preview: None, intent: c.intent, nav: c.nav, art: None, subtitle: None, section_name: None, rect: Box2 { x, y, w, h: height }, text: c.text, action: c.action, swatch: c.swatch,
                role: c.role, selected: c.selected, divider_after: row.divider && i == 0,
            }
        }));
    }
}

struct Cell {
    intent: Option<Intent>,
    nav: Option<Nav>,
    left: i32, right: i32, text: String, action: Option<Act>, swatch: Option<Swatch>,
    role: Role, selected: bool,
}
struct Row { height: i32, cells: Vec<Cell>, divider: bool, break_before: bool }
impl Row {
    fn new(height: i32) -> Self { Self { height, cells: Vec::new(), divider: false, break_before: false } }
    fn label(&mut self, left: i32, right: i32, text: impl Into<String>, role: Role) -> &mut Cell {
        self.cells.push(Cell { intent: None, nav: None, left, right, text: text.into(), action: None, swatch: None, role, selected: false });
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
            Some(Act::History(History::Undo | History::Redo) | Act::Eraser | Act::Lasso | Act::SelectRectangle | Act::InsertSpace | Act::TogglePanel
                | Act::CopyInk | Act::CutInk | Act::PasteInk | Act::DeleteInk | Act::Confirm | Act::Restore(_)
                | Act::Place(..) | Act::Preset(_)) => Role::Button,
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

// Keep the old browser's action inventory while giving its temporary menu
// the same 44 DIP rhythm and left edge as the page list. Names retain their
// adjoining Manage target, and colour choices stay together as a grid.
fn menu_rows(rows: Vec<Row>) -> Vec<Row> {
    let mut menu = Vec::new();
    for mut row in rows {
        // Prose gets another 6 DIP inside its label. Match the menu's 18 DIP edge.
        if row.height == INFO_H {
            for cell in &mut row.cells { cell.left = 12; }
        }
        if row.height != BUTTON_H || row.cells.iter().any(|c| c.swatch.is_some()) {
            menu.push(row);
            continue;
        }
        let last = row.cells.len().saturating_sub(1);
        for (i,mut cell) in row.cells.into_iter().enumerate() {
            cell.left = 0;
            cell.right = PANEL_W;
            cell.nav = Some(Nav::Menu);
            let divider = (row.divider && i==last) || matches!(cell.action,
                Some(Act::ReturnToPages | Act::EditPen | Act::ExportPdf(None)));
            menu.push(Row {height:44, cells:vec![cell],divider,break_before:row.break_before && i==0});
        }
    }
    menu
}

pub(crate) struct Panel<'a> {
    pub laser: LaserStyle,
    pub laser_selected: bool,
    pub eraser: Eraser,
    pub paper: Look,
    pub lasso: Lasso,
    pub shape: Option<Shape>,
    pub first_pen: usize,
    pub toolbar: Tab,
    pub ink_selected: bool,
    pub lost: usize,
    pub pdf_mode: ExportMode,
    pub receipt_row: Option<Id>,
    pub title: String,
    pub position: Option<&'a PagePosition>,
    pub snapshot: Option<&'a LibrarySnapshot>,
    pub palette: Option<&'a PenPalette>,
    pub unavailable: Option<&'static str>,
    pub status: &'a str,
    pub form: Option<&'a Form>,
    pub trash: bool,
    pub create: Option<(LibraryKind, Option<Id>)>,
    pub prior_items: bool,
    pub moving: Option<(Id, Option<Id>)>,
    pub moving_here: bool,
    pub selected: Option<&'a LibraryRow>,
}
impl Panel<'_> {
    #[cfg(test)]
    pub(crate) fn scene(self, geometry: Geometry, panel_page: usize) -> Chrome {
        self.scene_with_warning(geometry, panel_page, false)
    }

    #[cfg(test)]
    pub(crate) fn scene_with_warning(self, geometry: Geometry, panel_page: usize, warning: bool) -> Chrome {
        self.browser_scene(geometry,panel_page,warning,&pages::Widths::default(),None)
    }

    pub(crate) fn browser_scene(self, geometry: Geometry, panel_page: usize, warning: bool, widths:&pages::Widths, listed_section: Option<Id>) -> Chrome {
        self.utility_scene(geometry,panel_page,warning,widths,listed_section,false)
    }

    fn utility_scene(mut self,geometry:Geometry,panel_page:usize,warning:bool,widths:&pages::Widths,listed_section:Option<Id>,tools:bool)->Chrome {
        let m = geometry.metrics;
        let mut out = Chrome { targets: Default::default(), section_line: None, geometry, cells: Vec::new(), has_bitmap: self.palette.is_some() };
        // The loss acknowledgement must be the first cell, including on a hidden band.
        if self.lost != 0 { self.context(&mut out, warning, 0, widths); }
        let saved = self.palette;
        let pen = self.take_pen();
        let menu = self.position.is_some() && self.form.is_none() && self.palette.is_some() && geometry.panel.h >= m.px(730);
        let body = if let Some(form) = self.form {
            Self::form_rows(form)
        } else {
            let mut compact = self.band(&mut out);
            if let Some(form) = pen {
                // Only wide, visible headers page the underlying menu. Nothing
                // inside the panel, including an in-panel pager, may survive.
                if geometry.strip || self.lost != 0 || geometry.band.w < m.px(840) {
                    if self.lost == 0 { self.context(&mut out, warning, 0, widths); }
                    out.pen_column(form, self.paper.paper);
                    return out;
                }
                // Page count describes the saved tools, not unsaved Add/Remove.
                let draft = self.palette;
                self.palette = saved;
                if draft.zip(saved).is_some_and(|(a,b)| a.presets().len() != b.presets().len()) {
                    let live = std::mem::take(&mut out.cells);
                    compact = self.band(&mut out);
                    out.cells = live;
                }
            }
            if geometry.strip { return out; }
            let mut rows = if tools { self.tools_rows(compact, listed_section, m.dpi()) }
                else { self.browser_rows(compact, listed_section, m.dpi(), geometry.panel.h < m.px(200)) };
            // A long bank can overflow even with Paste still on the band.
            // Retain the full clipboard row only for an active ink selection.
            if compact && !self.ink_selected && self.toolbar == Tab::Draw && geometry.band.w >= m.px(900) {
                rows.retain(|r| !r.cells.iter().any(|c| c.action == Some(Act::PasteInk)));
            }
            if self.palette.is_some() && self.position.is_some() {
                let mut extra = Vec::new();
                let mut moved = |text, action, on| {
                    let mut row = Row::new(44);
                    row.put(8, 232, text, Some(action)).selected = on;
                    extra.push(row);
                };
                if geometry.band.w < m.px(900) {
                    moved("Laser pointer", if self.laser_selected { Act::EditLaser } else { Act::Laser }, self.laser_selected);
                }
                if geometry.band.w < m.px(700) { moved("Page cuts", Act::PageCuts, false); }
                if !geometry.show_ruler() { moved("Ruler", Act::Ruler, false); }
                if geometry.overflow_shapes() {
                    moved("Insert space", Act::InsertSpace, self.lasso.in_room() && !self.ink_selected);
                    moved("Shapes", Act::OpenShapes, false);
                }
                // Keep the Page group together where Paper used to live. On a
                // wide band these actions already have a home in the Page tab.
                if let Some(index) = rows.iter().position(|r| r.cells.iter().any(|c| c.action == Some(Act::Paper))) {
                    self.page_overflow(geometry, &mut extra, tools);
                    rows.splice(index..=index, extra);
                }
            }
            let mut rows = if menu { menu_rows(rows) } else { rows };
            if tools {
                // The long menu already expands grouped actions. Align full-width
                // overflow and compact rows with it, leaving the colour grid intact.
                for row in &mut rows {
                    if row.height < BUTTON_H { continue; }
                    if let [cell] = row.cells.as_mut_slice() {
                        if cell.swatch.is_none() && cell.nav.is_none() {
                            row.height = 44;
                            cell.left = 0;
                            cell.right = PANEL_W;
                            cell.nav = Some(Nav::Menu);
                        }
                    }
                }
                let mut footer = Row::new(INFO_H);
                footer.label(18, PANEL_W - 8, BUILD_LABEL, Role::BuildLabel);
                rows.push(footer);
            }
            rows
        };
        let panel = geometry.panel;
        let top = panel.y + m.px(if panel.h >= m.px(460) { 12 } else { 2 });
        let bottom = panel.y + panel.h;
        // Manage adds a fourth page action row. Keep its full-height rows
        // on the same 44-DIP pitch as the buttons, without shrinking a hit.
        let page_actions = self.selected.is_some_and(|r| r.kind == LibraryKind::Page) && self.form.is_none();
        let pitch = |r: &Row| m.px(r.height) + m.px(match (menu, r.divider) {
            (true, true) => 10,
            (true, false) => 0,
            (false, false) if page_actions && r.height == 44 => 0,
            _ => GAP,
        });
        let paged = body.iter().any(|r| r.break_before) || body.iter().map(pitch).sum::<i32>() > bottom - top;
        let in_header = paged && geometry.band.w >= m.px(840);
        if self.lost == 0 { self.context(&mut out, warning, if in_header { panel.w } else { 0 }, widths); }
        // Never put a permanent control under the writing hand at the foot of the list.
        let pager_y = if in_header { geometry.band.h } else { top };
        let top = if paged && !in_header { top + m.px(44) } else { top };
        let mut pages = vec![Vec::new()];
        let mut y = top;
        for row in body {
            if y != top && (row.break_before || y + pitch(&row) > bottom) {
                pages.push(Vec::new());
                y = top;
            }
            debug_assert!(y + m.px(row.height) <= bottom);
            let step = pitch(&row);
            pages.last_mut().unwrap().push((y, row));
            y += step;
        }
        let count = pages.len();
        let page = if panel_page == FOLLOW_MENU {
            // A compact row may be on a different panel from its actions.
            let find = |levels| pages.iter().position(|rows| rows.iter().any(|(_, row)| row.cells.iter().any(|c|
                if levels { matches!(c.action, Some(Act::Indent | Act::Outdent)) } else { c.action == Some(Act::Rename) })));
            find(true).or_else(|| find(false)).unwrap_or(0)
        } else if panel_page == FOLLOW_PAGE {
            let active = self.snapshot.and_then(|s| s.page_list.as_ref().and_then(|l| l.focus).or(s.page));
            pages.iter().position(|rows| rows.iter().any(|(_, row)| row.cells.iter().any(|c|
                matches!(&c.action, Some(Act::Open(r)) if Some(r.id) == active)))).unwrap_or(0)
        } else { panel_page.min(count - 1) };
        if pen.is_none() {
            let mut visible = pages.swap_remove(page);
            if let Some((_, last)) = visible.last_mut() { last.divider = false; }
            for (y, row) in visible { out.push(panel.x, y, row); }
        }
        if paged && !(in_header && self.lost != 0) {
            let mut pager = Row::new(BUTTON_H);
            pager.put(8, 84, "Back", page.checked_sub(1).map(Act::PanelPage));
            pager.label(84, 156, format!("{}/{count}", page + 1), Role::Info);
            pager.put(156, 232, "More", (page + 1 < count).then_some(Act::PanelPage(page + 1)));
            out.push(panel.x, pager_y, pager);
        }
        if let Some(form) = pen {
            out.pen_column(form, self.paper.paper);
            return out;
        }
        out.targets.preset = self.form.map_or(0, |f| f.preset_id);
        out.targets.form = self.form.map(Form::target);
        out.targets.selected = self.selected.map(|row| row.id);
        out.targets.moving = self.moving.map(|(id, _)| id);
        out.targets.parent = self.moving.and_then(|(_, parent)| parent).or_else(|| self.create.and_then(|(_, p)| p));
        if self.trash { out.targets.bin(self.snapshot, self.palette.is_none()); }
        out
    }

    fn browser_rows(&self, compact: bool, listed_section: Option<Id>, dpi: u32, short: bool) -> Vec<Row> {
        let controls_only = self.palette.is_none();
        let pageless = controls_only && self.unavailable.is_none();
        let collection = self.selected.filter(|row| row.kind == LibraryKind::Notebook);
        let mut rows = Vec::new();
        // With only one row per panel, pair the two navigation commands so
        // that adding the star never adds a trip through another panel.
        let back_to_pages = self.position.is_some() && !controls_only && self.moving.is_none();
        let pair_find = short && back_to_pages && self.selected.is_some_and(|r| r.kind == LibraryKind::Page);
        if back_to_pages {
            let mut back = Row::new(BUTTON_H);
            back.put(8, if pair_find { 118 } else { 232 }, "Back to pages", Some(Act::ReturnToPages));
            if pair_find { back.put(122, 232, "Find by name", Some(Act::Find)); }
            rows.push(back);
        }
        if let Some(p) = self.position.filter(|_| !controls_only && self.moving.is_none()) {
            let mut quick = Row::new(44);
            // Bind the destination into the painted action. Never fall back to the
            // open paper while a different section is waiting for its own list.
            let new_page = match listed_section {
                Some(section) if section != p.section.0 =>
                    self.snapshot.map(|_| Act::Page(LibraryAction::NewPageIn { section })),
                _ => Some(Act::Page(LibraryAction::NewPage)),
            };
            let new_page = new_page.filter(|_| self.structure_allowed());
            quick.put(12, 228, "New page", new_page).nav = Some(Nav::New);
            rows.push(quick);
            let mut turns = Row::new(BUTTON_H);
            let step = |id| Act::Page(LibraryAction::SelectPage { id });
            turns.put(8, 118, "Previous page", p.previous.map(step)).intent = Some(Intent::PageStep(false));
            turns.put(122, 232, "Next page", p.next.map(step)).intent = Some(Intent::PageStep(true));
            rows.push(turns);
        }
        if !self.title.is_empty() { rows.push(Row::info(&self.title)); }
        if !controls_only { self.management_rows(&mut rows); }
        if let Some(snapshot) = self.snapshot {
            if snapshot.rows.is_empty() {
                rows.push(Row::info(if self.trash { "Recycle bin is empty" }
                    else if self.create.is_some() { "Empty" } else { "Empty" }));
            }
            for row in snapshot.rows.iter().take(ROWS) {
                let mut line = Row::new(44);
                let title = if row.name.is_empty() { "Untitled page" } else { &row.name };
                let left = if row.kind == LibraryKind::Page { 8 + 18 * row.level.clamp(0, 2) as i32 } else { 8 };
                if self.trash {
                    line.label(left, 152, format!("{:?}: {title}", row.kind), Role::Name);
                    line.put(156, 232, "Recover", (self.unavailable.is_none() && row.deleted.is_some()).then_some(Act::Restore(row.id)));
                } else {
                    let can_open = row.kind != LibraryKind::Page || (!pageless && self.moving.is_none()
                        && (!controls_only || snapshot.page != Some(row.id)));
                    let group = subpages::group(snapshot, row.id).filter(|_| !controls_only);
                    let right = if controls_only { 232 } else if group.is_some() { 108 } else { 152 };
                    let name = line.put(left, right, title, can_open.then(|| Act::Open(row.clone())));
                    if !can_open { name.role = Role::DisabledName; }
                    name.selected = can_open && snapshot.page == Some(row.id);
                    if let Some(group) = group {
                        let (count, nav, action) = subpages::fold(group, snapshot.page_list.as_ref().unwrap().offset, false);
                        let arrow = line.put(112, 152, count, self.moving.is_none().then_some(action));
                        arrow.nav = Some(nav);
                    }
                    if !controls_only {
                        if self.moving_here {
                            let before = self.moving.filter(|&(source, parent)| {
                                self.structure_allowed() && snapshot.is_move_anchor(source, parent, row.id)
                            });
                            line.put(156, 232, "Before", before.map(|_| Act::Place(Placement::Before(row.id))));
                        } else {
                            let picked = self.selected.is_some_and(|s| s.id == row.id);
                            line.put(156, 232, if picked { "Selected" } else { "Manage" }, Some(Act::Pick(row.clone()))).selected = picked;
                        }
                    }
                }
                rows.push(line);
            }
            let mut list_nav = Row::new(BUTTON_H);
            list_nav.divider = true;
            list_nav.put(8, 118, "Previous", self.prior_items.then_some(Act::Prev)).intent = Some(Intent::ListStep(false));
            list_nav.put(122, 232, "Next", snapshot.next_offset.map(|_| Act::Next)).intent = Some(Intent::ListStep(true));
            rows.push(list_nav);
            if snapshot.truncated { rows.push(Row::message("More pages cannot be shown", Role::Warning)); }
        }
        let mut browse = Row::new(BUTTON_H);
        // Keep the old utilities behind More while viewing the open page list.
        // Pick keeps its actions visible with the managed item.
        browse.break_before = self.title.is_empty() && self.position.is_some()
            && self.palette.is_some() && self.moving.is_none() && !self.trash;
        if !controls_only && !pair_find {
            let mut find = Row::new(BUTTON_H);
            find.break_before = std::mem::take(&mut browse.break_before);
            find.put(8, 232, "Find by name", self.moving.is_none().then_some(Act::Find));
            rows.push(find);
        }
        browse.put(8, 122, "Notebooks", Some(Act::Books));
        browse.put(126, 174, "Up", Some(Act::Up));
        browse.put(178, 232, "New", self.create.filter(|_| self.structure_allowed()).map(|_| Act::New));
        rows.push(browse);
        let mut bin = Row::new(BUTTON_H);
        bin.put(8, 118, "Recycle bin", Some(Act::Trash));
        if !controls_only { bin.put(122, 232, "Edit preset", Some(Act::EditPen)); }
        rows.push(bin);
        if self.trash && !controls_only {
            let mut row = Row::new(BUTTON_H);
            row.put(8, 232, "Look in a backup", Some(Act::Backup(backups::Command::Open)));
            rows.push(row);
        }
        let Some(palette) = self.palette else {
            if let Some(why) = self.unavailable {
                rows.push(Row::message(why, Role::Warning));
                rows.push(Row::info(if self.create.is_some() { "Choose New for a blank page" } else { "Scroll or open another page" }));
                rows.push(Row::info("Ink and Undo need a visible page"));
            } else {
                rows.push(Row::info("Recover a page from Recycle bin"));
                rows.push(Row::info("Or browse and choose New"));
            }
            return rows;
        };
        self.append_tools(&mut rows,compact,palette,collection,dpi);
        rows
    }

    // Until the paper and pen columns land, More keeps the existing tools,
    // including the clipboard on a narrow client. No duplicate library menu.
    fn tools_rows(&self,compact:bool,listed_section:Option<Id>,dpi:u32)->Vec<Row> {
        let mut back=Row::new(BUTTON_H);
        back.put(8,232,"Back to pages",Some(Act::ReturnToPages));
        let mut edit=Row::new(BUTTON_H);
        edit.put(8,232,"Edit preset",Some(Act::EditPen));
        let mut rows=vec![back,edit];
        if let Some(id)=listed_section {
            let mut add=Row::new(BUTTON_H);
            let section=&self.position.unwrap().section.1;
            add.put(8,232,format!("New page in {section}"),Some(Act::NamedPage(id)));
            rows.push(add);
        }
        self.append_tools(&mut rows,compact,self.palette.unwrap(),None,dpi);
        rows
    }

    fn append_tools(&self,rows:&mut Vec<Row>,compact:bool,palette:&PenPalette,collection:Option<&LibraryRow>,_dpi:u32){
        let mut jumps = Row::new(BUTTON_H);
        jumps.divider = true;
        jumps.put(8, 58, "Top", Some(Act::Jump(Jump::Top)));
        jumps.put(62, 170, "Last writing", Some(Act::Jump(Jump::Last)));
        jumps.put(174, 232, "100%", Some(Act::Jump(Jump::Normal)));
        rows.push(jumps);
        let mut fit = Row::new(44);
        fit.put(8, 118, "Fit width", Some(Act::Jump(Jump::FitWidth)));
        fit.put(122, 232, "Next writing", Some(Act::Jump(Jump::Next)));
        rows.push(fit);
        // The open page's Tools, not Manage, Move or Recycle bin.
        if self.position.is_some() && self.selected.is_none() && self.moving.is_none() && !self.trash {
            let mut overview = Row::new(BUTTON_H);
            overview.put(8, 232, "Overview", Some(Act::Overview));
            rows.push(overview);
            let mut select = Row::new(44);
            select.put(8, 232, "Select all ink & pictures", Some(Act::SelectAllInk));
            rows.push(select);
            let mut duplicate = Row::new(44);
            duplicate.put(8, 232, "Duplicate", self.ink_selected.then_some(Act::DuplicateInk));
            rows.push(duplicate);
        }
        // A managed collection is not the Tools menu: keep its export target
        // distinct from the current page, along with its own format switch.
        if self.selected.is_some() {
            let mut pdf = Row::new(BUTTON_H);
            if collection.is_none() {
                // The format switch is beside the managed item. Make the separate
                // open-page shortcut unambiguous, even when it is on another panel.
                pdf.put(8, 232, "Export current page", (!self.ink_selected).then_some(Act::ExportPdf(None)));
            } else {
                let (label, next) = export::format_choice(self.pdf_mode);
                pdf.put(8, 112, label, Some(Act::SetPdfMode(next)));
                pdf.put(116, 232, "Export page", Some(Act::ExportPdf(None)));
            }
            rows.push(pdf);
        }
        if self.position.is_some() && self.selected.is_none() && self.moving.is_none() && !self.trash {
            let mut picture = Row::new(BUTTON_H);
            picture.put(8, 232, "Save as picture", Some(Act::SavePicture { chooser: false, revision: 0 }));
            rows.push(picture);
        }
        if let Some(row) = collection {
            let mut export = Row::new(BUTTON_H);
            export.put(8, 232, "Export PDF", (!self.ink_selected).then_some(Act::ExportPdf(Some(row.id))));
            rows.push(export);
        }
        if self.position.is_some() {
            let mut paper = Row::new(44);
            paper.put(8, 232, "Background & lines", Some(Act::Paper));
            rows.push(paper);
        }
        if self.paper.paper_guides().divider_x_pt.is_some() {
            let mut test = Row::new(BUTTON_H);
            test.put(8, 232, "Test yourself", (!self.ink_selected && self.lost == 0).then_some(Act::Study(study::Command::Start)));
            rows.push(test);
        }
        if compact || self.ink_selected {
            // No cycling through colours to reach a hidden slot: with a selection
            // each intermediate tap would otherwise commit a recolour.
            let mut clipboard = Row::new(44);
            for (i, (name, action)) in [("Copy", Act::CopyInk), ("Cut", Act::CutInk), ("Delete", Act::DeleteInk), ("Paste", Act::PasteInk)].into_iter().enumerate() {
                let left = 8 + i as i32 * 56;
                clipboard.put(left, left + 56, name, (self.ink_selected || i == 3).then_some(action));
            }
            rows.push(clipboard);
        }
        if compact {
            for (group, pens) in palette.presets().chunks(5).enumerate() {
                let mut row = Row::new(BUTTON_H);
                for (col, pen) in pens.iter().enumerate() {
                    let i = group * 5 + col;
                    let left = 10 + col as i32 * 44;
                    let c = row.put(left, left + 44, format!("{}{}", if pen.kind == PenKind::Highlighter { "H" } else { "" }, i + 1), Some(Act::Pen(i)));
                    if self.ink_selected { c.intent = Some(Intent::Recolour(i, pen.color)); }
                    c.role = Role::Tile;
                    c.swatch = Some(Swatch::Tile(pen.color));
                }
                rows.push(row);
            }
        }
    }

    fn structure_allowed(&self) -> bool {
        self.snapshot.and_then(|s| s.page_list.as_ref()).is_none_or(|p| p.complete)
    }

    fn management_rows(&self, rows: &mut Vec<Row>) {
        if self.moving.is_some() {
            let mut row = Row::new(BUTTON_H);
            row.put(8, 130, "Move here at end", (self.moving_here && self.structure_allowed()).then_some(Act::Place(Placement::End)));
            row.put(134, 232, "Cancel move", Some(Act::Cancel));
            rows.push(row);
        } else if let Some(selected) = self.selected {
            // Disable management while recolouring; don't reflow the column.
            let allow = |a| (!self.ink_selected).then_some(a);
            if selected.kind != LibraryKind::Notebook {
                let mut row = Row::new(44);
                let (mode, next) = export::format_choice(self.pdf_mode);
                let title = if selected.kind == LibraryKind::Page { "Export page" } else { "Export section" };
                row.label(8, 136, title, Role::Info).nav = Some(Nav::Shelf(shelf::Tile::Export { compact: true }));
                row.put(136, 232, mode, allow(Act::SetPdfMode(next))).nav = Some(Nav::Shelf(shelf::Tile::Format { compact: true }));
                rows.push(row);
            }
            let mut row = Row::new(BUTTON_H);
            row.put(8, 88, "Rename", allow(Act::Rename));
            row.put(92, 152, "Move", allow(Act::Move).filter(|_| self.structure_allowed()));
            row.put(156, 232, "Delete", allow(Act::Delete).filter(|_| self.structure_allowed()));
            rows.push(row);
            if selected.kind == LibraryKind::Page {
                let levels = self.snapshot.map_or((false,false), |s| subpages::levels(s, selected.id));
                if levels.0 || levels.1 {
                    let mut row = Row::new(44);
                    if levels.0 { row.put(8, if levels.1 { 112 } else { 232 }, "Make subpage", allow(Act::Indent)); }
                    if levels.1 { row.put(if levels.0 { 116 } else { 8 }, 232, "Promote subpage", allow(Act::Outdent)); }
                    rows.push(row);
                }
                let mut row = Row::new(44);
                // Only the active page can be duplicated; the star is available for any live page.
                if self.position.is_some() && self.snapshot.is_some_and(|s| s.page == Some(selected.id)) {
                    row.put(8, 126, "Duplicate", allow(Act::Page(LibraryAction::Duplicate { id: selected.id })));
                }
                let label = if selected.starred { "Remove star" } else { "Add star" };
                row.put(130, 232, label, allow(Act::Star { id: selected.id, starred: !selected.starred }));
                row.divider = true;
                rows.push(row);
            }
        }
    }

    fn form_rows(form: &Form) -> Vec<Row> {
        use shelf::Tile;
        let mut rows = vec![];
        let text = String::from_utf16_lossy(&form.text);
        let (label, tile, other) = if matches!(form.kind, FormKind::Delete(_)) {
            // Keep the target name visible even on the shortest client.
            let mut name = Row::new(20);
            name.label(8, 232, text, Role::Name);
            rows.push(name);
            let mut note = Row::new(20);
            note.label(18, 232, "Goes to the recycle bin", Role::Info).nav = Some(Nav::Shelf(Tile::Question));
            rows.push(note);
            ("Delete", Tile::Confirm, "Keep")
        } else {
            let mut field = Row::new(BUTTON_H);
            field.label(8, 232, text, Role::Name).nav = Some(Nav::Shelf(Tile::Field(form.color)));
            rows.push(field);
            ("Done", Tile::Done(form.color), "Cancel")
        };
        let mut buttons = Row::new(BUTTON_H);
        buttons.put(8, 118, label, form.ready().then_some(Act::Confirm)).nav = Some(Nav::Shelf(tile));
        buttons.put(122, 232, other, Some(Act::Cancel)).nav = Some(Nav::Shelf(Tile::Cancel));
        rows.push(buttons);
        rows
    }
}

#[cfg(test)]
mod band_tests;
#[cfg(test)]
mod page_tests;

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

    // Give command-identity fixtures an explicit owner witness. Runtime controls
    // must not guess eligibility from a partial list of visible neighbors.
    pub(super) fn with_level_actions(snapshot: &mut LibrarySnapshot, id: Id) {
        snapshot.page_list = Some(nightink::library::PageList {
            complete: true, offset: 0, focus: None, total: snapshot.rows.len(), any_folded: false, new_subpage: None,
            move_descendants: Default::default(),
            groups: vec![nightink::library::PageGroup { id, max_level: 0, descendants: 0, folded: false, can_indent: true, can_outdent: true }],
        });
    }

    pub(super) fn fixture() -> LibrarySnapshot {
        let rows = (1..=ROWS as Id).map(|id| LibraryRow {
            id, parent: Some(23), kind: LibraryKind::Page, name: format!("Synthetic page {id}: {}", "long name ".repeat(12)),
            starred: false, name_truncated: false, color: [0; 3], level: 0, deleted: None,
        }).collect();
        let pen = Pen { kind: PenKind::Highlighter, color: [60, 120, 180], width_mm: 6.0 };
        let pens = PenPalette::new(vec![pen; MAX_PRESETS], MAX_PRESETS - 1).unwrap();
        let mut snapshot = LibrarySnapshot { rows, page_list: None, next_offset: Some(10), truncated: false, page: Some(2), pens };
        with_level_actions(&mut snapshot, 2);
        snapshot
    }

    pub(super) fn normal(s: &LibrarySnapshot) -> Panel<'_> {
        Panel {
            toolbar: Tab::Draw,
            laser: LaserStyle::default(), laser_selected: false,
            eraser: Eraser::default(), paper: Look::default(), lasso: Lasso::default(), shape: None, first_pen: 0, ink_selected: false, lost: 0,
            pdf_mode: ExportMode::default(), receipt_row: None,
            position: None, title: "Pages: Synthetic notebook / Long section".into(), snapshot: Some(s), palette: Some(&s.pens),
            unavailable: None, status: "Choose an action for this item", form: None, trash: false,
            create: Some((LibraryKind::Page, Some(23))), prior_items: true, moving: None, moving_here: false, selected: s.rows.get(1),
        }
    }

    use super::paint::{Damage, PanelPaint};
    use crate::demo_lifecycle::{PaintProbe, PaintTag};
    use crate::guide_paint::PaintRect;

    pub(super) fn repaint(g: Geometry, request: Option<Box2>) -> Damage {
        let r = request.unwrap_or(g.client());
        let area = PaintRect { left: r.x, top: r.y, right: r.x+r.w, bottom: r.y+r.h };
        Damage::new(area, g, true)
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
        assert!(scene.cells.iter().any(|c| c.selected && c.role == Role::Pen && matches!(c.action, Some(Act::EditPen))));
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
        let m = Metrics::new(110);
        s.pens = PenPalette::new(vec![s.pens.active_pen().clone()], 0).unwrap();
        for width in [563, 564, 565] {
            let g = Geometry::layout(m, width, m.px(880), true).unwrap();
            let scene = normal(&s).scene(g, 0);
            validate(&scene);
            let marked = scene.cells.iter().filter(|c| c.role == Role::Pen && c.selected).count();
            assert_eq!(marked, 1, "single preset at {width}px and 110 DPI");
        }
        let pen = s.pens.active_pen().clone();
        for count in [1, 9, 10, MAX_PRESETS] {
            s.pens = PenPalette::new(vec![pen.clone(); count], count - 1).unwrap();
            for dpi in [96, 120, 144, 168, 192, 240] {
                let m = Metrics::new(dpi);
                for (w, h) in [(320,180), (480,232), (480,880), (583,880), (584,880), (720,232), (1440,880), (1440,960)] {
                    let strip = m.strip_for(m.px(w), false);
                    assert_eq!(strip, w < 584);
                    let g = Geometry::layout(m, m.px(w), m.px(h), strip).unwrap();
                    let scene = normal(&s).scene(g, 0);
                    validate(&scene);
                    let marked: Vec<_> = scene.cells.iter().filter(|c| c.role == Role::Pen && c.selected).collect();
                    assert_eq!(marked.len(), 1);
                    assert!(matches!(marked[0].action, Some(Act::EditPen)));
                    let (buttons, _) = actions(|i| normal(&s).scene(g,i));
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
        for chrome in [tall,scene(880,1)] {
            assert!(chrome.cells.iter().any(|c| c.divider_after));
            for c in chrome.cells.iter().filter(|c| c.divider_after) {
                assert!(chrome.cells.iter().any(|other| other.rect.y > c.rect.y+c.rect.h));
            }
        }
        actions(|i| {
            let short = scene(180, i);
            for c in short.cells.iter().filter(|c| c.divider_after) {
                assert!(short.cells.iter().any(|other| other.rect.y > c.rect.y + c.rect.h));
            }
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
        assert_eq!((g.strip, g.canvas.x, g.canvas.w), (true, 0, 960));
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
        let exposed = Damage::new(PaintRect { left: 8, top: 9, right: 80, bottom: 40 }, g, true);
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
            let mixed = || Damage::new(PaintRect { left: 8, top: 0, right: 1920, bottom: 1080 }, g, false);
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
            assert_eq!(panel.painted(Damage::new(area, g, covered), Some(tag)), None);
            assert_eq!(panel.painted(repaint(g, Some(g.canvas)), Some(tag)), None);
            assert_eq!(panel.get(), None);
        }
        assert_eq!(panel.painted(repaint(g, None), Some(tag)), Some(tag));
        assert_eq!(panel.set(None), None); // Controls-only never inherits the prior hit map.
        assert_eq!(panel.painted(repaint(g, Some(g.canvas)), Some(tag)), None);
        assert_eq!(panel.get(), None);
    }

    pub(super) fn validate(chrome: &Chrome) {
        let (panel, m) = (chrome.geometry.panel, chrome.geometry.metrics);
        let g = chrome.geometry;
        assert_eq!(g.canvas.x + g.canvas.w, panel.x);
        assert_eq!(g.canvas.y, panel.y);
        let loss = chrome.cells.first().is_some_and(|c| c.role == Role::Loss);
        for (i, cell) in chrome.cells.iter().enumerate() {
            let Box2 { x, y, w, h } = cell.rect;
            assert!(x >= 0 && y >= 0 && w > 0 && h > 0 && x+w <= g.client().w && y+h <= g.client().h, "{:?}", cell.rect);
            assert!(y+h <= g.canvas.y || x >= panel.x, "over page: {:?}",cell.rect);
            let hit = cell.action.as_ref().filter(|_| !cell.disabled(loss)).map(|_| i);
            assert_eq!(chrome.hit(f64::from(x), f64::from(y)), hit);
            assert_eq!(chrome.hit(f64::from(x + w / 2), f64::from(y + h / 2)), hit);
            if matches!(cell.role, Role::Disabled | Role::DisabledName) { assert!(hit.is_none() && !cell.selected); }
            assert_eq!(chrome.hit(f64::from(x + w - 1), f64::from(y + h - 1)), hit);
            assert_ne!(chrome.hit(f64::from(x + w), f64::from(y)), Some(i));
            assert_ne!(chrome.hit(f64::from(x), f64::from(y + h)), Some(i));
            if hit.is_some() { assert!(h >= m.px(40) && w >= m.px(40), "{:?} {}",cell.rect,cell.text); }
            for other in &chrome.cells[i + 1..] {
                let a = other.rect;
                assert!(x + w <= a.x || a.x + a.w <= x || y + h <= a.y || a.y + a.h <= y, "cells overlap");
            }
        }
        assert!(chrome.hit(g.canvas.x.into(), g.canvas.y.into()).is_none());
    }

    pub(super) fn actions(mut scene: impl FnMut(usize) -> Chrome) -> (BTreeSet<String>, usize) {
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
                    Some(Act::EditPen) => "Edit preset".into(),
                    Some(Act::DeleteInk) => "Delete items".into(),
                    Some(Act::Lasso) => "Lasso".into(),
                    Some(Act::Eraser) => "Eraser".into(),
                    Some(Act::TogglePanel) => "Toggle panel".into(),
                    Some(Act::Jump(jump)) => {
                        assert_eq!(cell.text, match jump {
                            Jump::Top => "Top",
                            Jump::Last => "Last writing",
                            Jump::Normal => "100%",
                            Jump::FitWidth => "Fit width",
                            Jump::Return => "Return",
                            Jump::Next => {
                                let m = chrome.geometry.metrics;
                                assert_eq!(cell.rect.h, m.px(44));
                                assert_eq!(cell.rect.w, m.px(232) - m.px(122));
                                "Next writing"
                            }
                        });
                        cell.text.clone()
                    }
                    Some(_) => cell.text.clone(),
                };
                actions.insert(name);
            }
            let Some(n) = next else { break; };
            assert_eq!(n, page + 1);
            page = n;
            // At minimum height each tool needs a page. Four new commands replace one side switch.
            assert!(page <= 35);
        }
        (actions, page + 1)
    }

    #[test]
    fn selector_buttons_are_adjacent_and_hit_their_own_modes_at_all_widths() {
        let s = fixture();
        for &(dpi, width, height) in SCREENS {
            let m = Metrics::new(dpi);
            let g = Geometry::new(m, width, height).unwrap();
            let scene = normal(&s).scene(g, 0);
            let selector = |rect| {
                let act = if rect { Act::SelectRectangle } else { Act::Lasso };
                let i = scene.cells.iter().position(|c| c.action.as_ref() == Some(&act)).unwrap();
                let cell = &scene.cells[i];
                assert!(cell.art == Some(Art::Tool(band::Tool::Lasso(rect))));
                let b = cell.rect;
                assert!(b.w >= m.px(40) && b.h >= m.px(40));
                assert_eq!(scene.hit((b.x + b.w / 2).into(), (b.y + b.h / 2).into()), Some(i));
                b
            };
            let (lasso, select) = (selector(false), selector(true));
            assert_eq!(lasso.x + lasso.w, select.x);
        }
    }

    #[test]
    fn tool_and_slot_dispatch_the_same_mode_and_only_one_tool_is_lowered() {
        use super::band::Tool;
        let s = fixture();
        // A maximum-size pen bank needs a wider client to retain its readout.
        let g = Geometry::new(Metrics::new(96), 1616,880).unwrap();
        for whole in [false, true] {
            let mut p = normal(&s);
            p.eraser = Eraser { whole, selected: true };
            let selected = Tool::Eraser(whole);
            let (label, action) = (if whole { "Whole" } else { "Part" }, Act::Eraser);
            let scene = p.scene(g,0);
            validate(&scene);
            let slot = scene.cells.iter().find(|c| matches!(c.art,Some(Art::Slot(..)))).unwrap();
            assert_eq!(slot.text,label);
            assert!(slot.action.as_ref() == Some(&action));
            assert!(slot.art == Some(Art::Slot(selected.clone(), [0; 3])));
            let lowered: Vec<_> = scene.cells.iter().filter(|c| c.selected && matches!(c.art, Some(Art::Tool(_)))).collect();
            assert_eq!(lowered.len(),1);
            assert!(lowered[0].action.as_ref()==Some(&action));
            assert!(lowered[0].art==Some(Art::Tool(selected)));
        }
    }

    #[test]
    fn lasso_readout_is_passive_and_only_the_chosen_tool_is_lowered() {
        use super::band::Tool;
        let s = fixture();
        // A maximum-size pen bank needs a wider client to retain its readout.
        let g = Geometry::new(Metrics::new(96), 1616,880).unwrap();
        for rectangle in [false, true] {
            let mut p = normal(&s);
            p.lasso = Lasso { rectangle, selected: true, room: false };
            let selected = Tool::Lasso(rectangle);
            let (label, action) = if rectangle { ("Rectangle", Act::SelectRectangle) } else { ("Lasso", Act::Lasso) };
            let scene = p.scene(g,0);
            validate(&scene);
            let slot = scene.cells.iter().find(|c| matches!(c.art,Some(Art::Slot(..)))).unwrap();
            assert_eq!(slot.text,label);
            assert!(slot.action.is_none());
            assert!(slot.art == Some(Art::Slot(selected.clone(), [0; 3])));
            let lowered: Vec<_> = scene.cells.iter().filter(|c| c.selected && matches!(c.art, Some(Art::Tool(_)))).collect();
            assert_eq!(lowered.len(),1);
            assert!(lowered[0].action.as_ref()==Some(&action));
            assert!(lowered[0].art==Some(Art::Tool(selected)));
        }
    }

    #[test]
    fn full_and_small_clients_keep_every_button_visible_and_exactly_hittable() {
        let snap = fixture();
        for &(dpi, width, height) in SCREENS {
            let m = Metrics::new(dpi);
            let geometry = Geometry::new(m, width, height).unwrap();
            assert_eq!(m.dpi(), dpi);
            assert_eq!(m.px(Role::Name.size()), ((15 * dpi + 48) / 96) as i32);
            assert_eq!(m.px(Role::Button.size()), ((14 * dpi + 48) / 96) as i32);
            assert_eq!(m.min_client(), (m.px(320), m.px(232)));
            let (all, _) = actions(|i| normal(&snap).scene(geometry, i));
            for name in ["Notebooks", "Up", "Recycle bin", "New", "Previous", "Next", "Rename", "Move", "Delete", "Edit preset", "Export current page"] {
                assert!(all.contains(name), "missing {name} at {dpi} DPI");
            }
            for id in 1..=ROWS {
                assert!(all.contains(&format!("Open {id}")));
                assert!(all.contains(&format!("Manage {id}")));
            }
            for slot in 0..MAX_PRESETS - 1 { assert!(all.contains(&format!("Pen {slot}"))); }
            assert!(all.contains("Eraser"));
            assert!(all.contains("Make subpage") && all.contains("Promote subpage"));
            assert!(all.contains("Lasso"));
            assert!(all.contains("Toggle panel") && all.contains("Paste"));
            for name in ["Top", "Last writing", "100%", "Fit width"] { assert!(all.contains(name)); }
            assert!(all.contains("Edit preset"));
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
                assert!(clipboard.contains("Paste") && !clipboard.contains("Paper"));
                for name in ["Copy", "Cut", "Delete items"] { assert_eq!(clipboard.contains(name), ink_selected); }
            }
            let first = normal(&snap).scene(geometry, 0);
            for (mode, next) in [(ExportMode::A4,ExportMode::Continuous),(ExportMode::Continuous,ExportMode::A4)] {
                let mut found = false;
                actions(|i| {
                    let mut panel = normal(&snap);
                    panel.pdf_mode = mode;
                    let chrome = panel.scene(geometry,i);
                    found |= chrome.cells.iter().any(|c| matches!(c.action,Some(Act::SetPdfMode(target)) if target==next));
                    chrome
                });
                assert!(found);
            }
            for (name, direction) in [("Undo", History::Undo), ("Redo", History::Redo)] {
                let button = first.cells.iter().find(|c| c.text == name).unwrap();
                assert!(matches!(button.action, Some(Act::History(d)) if d == direction));
                assert_eq!(button.rect.h, geometry.band.h);
            }
            let (moving, _) = actions(|i| {
                let mut panel = normal(&snap);
                panel.moving = Some((2, Some(23)));
                panel.moving_here = true;
                panel.scene(geometry, i)
            });
            for id in 1..=ROWS { assert_eq!(moving.contains(&format!("Before {id}")), id != 2); }
            assert!(moving.contains("Move here at end") && moving.contains("Cancel move"));
        }
    }

    #[test]
    fn select_all_and_duplicate_rows_are_reachable_and_disabled_when_empty() {
        let snap = fixture();
        let m = Metrics::new(96);
        for (width, height) in [(320, 180), (720, 660), (1440, 880)] {
            let mut b = browser::Browser::default();
            b.position = Some(PagePosition { notebook: (17, "Studio".into()), section: (23, "Light".into()),
                index: 0, total: 1, previous: None, next: None });
            b.shelf.tools = true;
            let g = b.geometry(m, width, height, false).unwrap();
            for selected in [false, true] {
                b.picture_available = selected;
                let mut seen = 0;
                actions(|i| {
                    b.panel_page = i;
                    let scene = b.scene(g, ExportMode::A4, Some(&snap.pens), Look::default(), Default::default(),
                        Default::default(), selected.then_some(&[1][..]), 0, None);
                    for c in &scene.cells {
                        let action = match c.text.as_str() {
                            "Select all ink & pictures" => Act::SelectAllInk,
                            "Duplicate" => Act::DuplicateInk,
                            _ => continue,
                        };
                        assert_eq!(c.rect.h, 44);
                        assert!(c.action == selected.then_some(action));
                        seen += 1;
                    }
                    scene
                });
                assert_eq!(seen, 2);
            }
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
                panel.status = "";
                panel.position = Some(position);
                panel.scene(geometry, page)
            };
            let initial = scene(FOLLOW_PAGE, &p);
            validate(&initial);
            assert!(initial.cells.iter().any(|c| c.selected && c.text.starts_with("Synthetic page 5:")));
            if height >= geometry.metrics.px(560) {
                assert!(initial.cells.iter().any(|c| c.text == "New page"));
            }
            let mut saw_position = false;
            let (all, _) = actions(|i| {
                let chrome = scene(i, &p);
                if let Some(line) = chrome.cells.iter().find(|c| c.text == "Physics") {
                    saw_position = true;
                    for part in ["Week 3", "10 of 11"] {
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
            let (tools, _) = actions(|i| {
                let mut panel = normal(&snap);
                panel.position = Some(&p);
                panel.selected = None;
                panel.utility_scene(geometry, i, false, &pages::Widths::default(), None, true)
            });
            assert!(tools.contains("Next writing"));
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
                    panel.lasso.rectangle = true;
                    let scene = panel.scene(geo, i);
                    assert!(scene.retain_bitmap(false, Some(geo)));
                    assert!(!scene.cells.iter().any(|c| c.nav == Some(Nav::Export)));
                    assert!(scene.cells.iter().any(|c| c.action == Some(Act::TogglePanel)));
                    assert!(!scene.cells.iter().any(|c| c.rect.y == 0 && matches!(c.action,
                        Some(Act::CopyInk | Act::CutInk | Act::DeleteInk))));
                    for c in scene.cells.iter().filter(|c| c.action.is_some()) {
                        if matches!(c.art, Some(Art::Tool(band::Tool::Lasso(true)))) { assert!(c.selected); }
                        if matches!(c.action, Some(Act::Pen(_))) { assert!(!c.selected); }
                        let min = geo.metrics.px(40);
                        assert!(c.rect.w >= min, "{} at {dpi} DPI", c.text);
                    }
                    scene
                });
                for name in ["Lasso", "Eraser", "Undo", "Redo", "Toggle panel"] { assert!(buttons.contains(name)); }
                for name in ["Previous page", "Next page", "New page", "Top", "Last writing", "100%"] {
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
            for name in ["Notebooks", "Export current page", "Edit preset", "New"] { assert!(buttons.contains(name)); }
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
        let snap = fixture();
        let narrow = [96, 120, 144, 168, 192, 240].map(|dpi| (dpi, Metrics::new(dpi).px(320), Metrics::new(dpi).px(180)));
        for &(dpi, w, h) in SCREENS.iter().chain(&narrow).chain(&[(96, 480, 880), (192, 960, 1760)]) {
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
                    let expected = if g.band.w < m.px(520) {
                        if lost == 1 { "1 stroke not saved".into() } else { format!("{lost} strokes not saved") }
                    } else if lost == 1 { "1 stroke was not saved. Please write it again.".into() }
                    else { format!("{lost} strokes were not saved. Please write them again.") };
                    assert_eq!(ok.text, expected);
                    assert!(ok.rect.w - m.px(4) - m.px(3) >= m.px(136));
                    assert_eq!(scene.cells.iter().filter(|c| matches!(c.action, Some(Act::Acknowledge(_)))).count(), 1);
                    let r = ok.rect;
                    for x in [r.x, r.x + r.w / 2, r.x + r.w - 1] {
                        assert_eq!(scene.hit(x.into(), (r.y + r.h / 2).into()), Some(0));
                    }
                }
            }
            assert_eq!((strip.canvas.x,strip.canvas.w), (0,w));
            assert!(strip.canvas.w > full.canvas.w);
            let (buttons, count) = actions(|i| normal(&snap).scene(strip, i));
            assert_eq!(count, 1);
            for name in ["Toggle panel", "Eraser", "Lasso", "Undo", "Redo"] { assert!(buttons.contains(name)); }
            assert!(!buttons.contains("Notebooks"));
            // Show always exposes the full overflow bank. Selecting any colour
            // when ink is selected must take a single Pen(i), never a cycle.
            let mut seen = BTreeSet::new();
            actions(|i| {
                let mut p = normal(&snap);
                p.ink_selected = true;
                let scene = p.scene(full,i);
                for c in &scene.cells { if let Some(Act::Pen(i)) = c.action { seen.insert(i); } }
                scene
            });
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
                if kind == LibraryKind::Notebook {
                    assert_eq!(targets, [("Export page".into(), None), ("Export PDF".into(), Some(2))]);
                } else {
                    assert_eq!(targets, [("Export current page".into(), None)]);
                    // The browser binds this cell to a verified row, not a generic collection.
                    assert!((0..count).any(|i| normal(&snap).scene(geo, i).cells.iter().any(|c|
                        c.nav == Some(Nav::Shelf(shelf::Tile::Export { compact: true })) && c.text == "Export section")));
                }
            }
        }
    }

    #[test]
    fn spacing_shows_the_current_size_except_on_blank_paper() {
        let mut b = browser::Browser::default();
        let palette = fixture().pens;
        b.route(Act::Paper, false, None);
        let geometry = b.geometry(Metrics::new(192), 1440, 620, false).unwrap();
        b.route(Act::PaperPane(paper_picker::Pane::Lines), false, None);
        for (lines, spacing, label) in [(Lines::Grid, 24., "8.5 mm"), (Lines::Ruled, 42., "14.8 mm"),
            (Lines::Dotted, 14.17, "5.0 mm"), (Lines::Blank, 24., "8.5 mm")] {
            let paper = Look { lines, spacing, ..Look::default() };
            let chrome = b.scene(geometry, Default::default(), Some(&palette), paper,
                Default::default(), Default::default(), None, 0, None);
            let distance = chrome.cells.iter().find(|c| c.text == label).unwrap();
            assert_eq!(distance.disabled(false), lines == Lines::Blank);
            assert_eq!(chrome.cells.iter().any(|c| matches!(c.action, Some(Act::History(History::Distance(_))))),
                lines != Lines::Blank);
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
        assert_eq!(left, [8, 26, 44, 44, 8].map(|x| geometry.panel.x + m.px(x)));
        assert!(chrome.cells.iter().filter(|c| matches!(c.action, Some(Act::Pick(_)))).all(|c| c.rect.x == geometry.panel.x + m.px(156)));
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
                let form = Form::new(kind, "a synthetic name");
                let (controls, _) = actions(|i| {
                    let mut panel = normal(&snap);
                    panel.form = Some(&form);
                    panel.scene(geometry, i)
                });
                if matches!(form.kind, FormKind::Pen(_)) {
                    assert!(controls.contains("Done") && controls.contains("Cancel"));
                    assert!(!controls.contains("Add") && !controls.contains("Right"));
                } else if matches!(form.kind, FormKind::Delete(_)) {
                    assert_eq!(controls, ["Delete".to_owned(), "Keep".to_owned()].into());
                } else {
                    assert_eq!(controls, ["Cancel".to_owned(), "Done".to_owned()].into());
                }
            }
            let (recovery, _) = actions(|i| {
                let mut panel = normal(&snap);
                panel.palette = None;
                panel.trash = true;
                panel.create = None;
                panel.scene(geometry, i)
            });
            assert!(!recovery.contains("Export PDF"));
            assert!(!recovery.contains("Undo") && !recovery.contains("Redo") && !recovery.contains("Paper"));
            assert!(!recovery.contains("Eraser"));
            for id in 1..=ROWS { assert!(recovery.contains(&format!("Recover {id}"))); }
        }
    }

    #[test]
    fn preset_grid_and_every_editor_action_are_hittable_even_one_row_at_a_time() {
        let narrow = [96,120,144,168,192].map(|dpi| (dpi, Metrics::new(dpi).px(320), Metrics::new(dpi).px(180)));
        for &(dpi, width, height) in SCREENS.iter().chain(&narrow) {
            preset::tests::reachable(Geometry::new(Metrics::new(dpi),width,height).unwrap(), MAX_PRESETS-1);
        }
    }

    #[test]
    fn preset_taps_edit_a_copy_until_done_and_reopen_in_order() {
        let mut snap = fixture();
        snap.pens = PenPalette::default();
        let geometry = Geometry::new(Metrics::new(192), 2880, 1920).unwrap();
        let browser = normal(&snap).scene(geometry, 0);
        assert!(browser.cells.iter().any(|c| matches!(&c.art, Some(Art::Tool(band::Tool::Pen(p))) if p.color == PENS[0].color)));
        let open = || Some(Form::new(FormKind::Pen(snap.pens.clone()), ""));
        let tap = |form: &mut Option<Form>, label: &str| {
            let mut panel = normal(&snap);
            panel.form = form.as_ref();
            let chrome = panel.scene(geometry, 0);
            let cell = chrome.cells.iter().find(|c| if label == "Blue" {
                matches!(c.action, Some(Act::Preset(Edit::Colour(rgb))) if rgb == PENS[2].color)
            } else if label == "First" {
                matches!(c.action, Some(Act::Preset(Edit::Select(0))))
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
        for name in ["Add", "Blue", "+", "Marker", "Right", "Cancel"] {
            assert!(tap(&mut form, name).is_none());
        }
        assert!(form.is_none());
        let mut form = open();
        for name in ["Add", "Blue", "Blue", "Fine colour", "+16", "+", "Marker", "Right", "Left", "Left", "Add", "Remove", "First"] {
            assert!(tap(&mut form, name).is_none());
        }
        let mut panel = normal(&snap);
        panel.form = form.as_ref();
        let preview = panel.scene(geometry, 0);
        assert!(preview.cells.iter().any(|c| c.selected && c.role == Role::Pen && c.action == Some(Act::EditPen)));
        assert!(preview.cells.iter().any(|c| c.selected && c.text == "Marker"));
        assert!(preview.cells.iter().any(|c| matches!(c.nav, Some(Nav::Preset(preset::Face::Sample(ink))) if ink.color == [35,54,112])));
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
        let mut form = Form::new(FormKind::Pen(PenPalette::new(vec![pen.clone()], 0).unwrap()), "");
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
                let mut touch = ViewSample { x: x + f64::from(canvas.canvas.x), y: y + f64::from(canvas.canvas.y), pressure: 0.5 };
                assert!(canvas.canvas.contains(touch.x, touch.y));
                canvas.to_canvas(&mut touch);
                assert_eq!(view.to_page(touch.x, touch.y).unwrap(), (73.125, 50.125));
            }
        }
    }
}

impl Chrome {
    fn setup_column(&mut self, paper: Look, lost: usize) {
        use nightink::demo_bridge::PageSetup;
        let g = self.geometry;
        let (m, col) = (g.metrics, g.panel);
        for cell in &mut self.cells {
            if cell.action == Some(Act::PageSetup) { cell.selected = true; }
        }
        let bottom = self.chooser_bottom();
        let tall = col.h >= m.px(300);
        let header_y = if tall { col.y + m.px(8) } else { g.band.h };
        let rect = |x, w, y, h| Box2 { x: col.x + m.px(x), w: m.px(w), y, h };
        if tall || lost == 0 {
            let h = m.px(44);
            self.add(rect(8, 76, header_y, h), "Back", Role::Quiet, Some(Act::ClosePaper));
            self.add(rect(88, 144, header_y, h), "Page setup", Role::Info, None);
        }
        let top = if tall { col.y + m.px(64) } else { col.y.max(header_y + m.px(44)) };
        let room = bottom - top;
        let compact = room < 3 * m.px(44);
        let gap = m.px(8).min(((room - 3 * m.px(44)) / 2).max(0));
        let h = m.px(72).min((room - 2 * gap) / 3);
        let choices = [
            (PageSetup::Left, "Left to right", "Starts at the left"),
            (PageSetup::Right, "Right to left", "Starts at the right"),
            (PageSetup::Infinite, "Infinite", "Write in every direction"),
        ];
        for (i, (choice, label, detail)) in choices.into_iter().enumerate() {
            // Shortest snap: two across, then Infinite on its own row.
            let pos = if room < m.px(90) {
                rect(8 + i as i32 * 76, 72, top, m.px(44))
            } else if compact {
                if i < 2 { rect(8 + i as i32 * 114, 110, top, m.px(44)) }
                else { rect(8, 224, top + m.px(46), m.px(44)) }
            } else { rect(8, 224, top + i as i32 * (h + gap), h) };
            let selected = choice == PageSetup::current(paper.start);
            let action = Act::History(History::SetSetup(choice, m.dpi()));
            let c = self.add(pos, label, Role::SetupTile(choice), (!selected).then_some(action));
            c.selected = selected;
            c.subtitle = Some(detail.into());
        }
        if room >= m.px(264) {
            self.add(rect(8, 224, top + m.px(240), m.px(22)), "Your writing stays where it is.", Role::ShapeHeading, None);
        }
    }
}

#[test]
fn setup_column_routes_exact_choices_on_narrow_and_wide_pages() {
    use nightink::demo_bridge::PageSetup;
    use nightink::model::PageStyle;
    struct Probe;
    impl painter::Surface for Probe {
        fn fill(&mut self, _: Box2, _: painter::Rgb) -> Result<(), ()> { Ok(()) }
        fn patch(&mut self, r: Box2, pixels: &[u8]) -> Result<(), ()> {
            assert_eq!(pixels.len(), (r.w * r.h * 4) as usize);
            Ok(())
        }
        fn label(&mut self, _: Box2, _: &str, _: painter::Rgb, _: i32, _: i32, _: painter::Align) -> Result<(), ()> { Ok(()) }
    }
    let mut cache = painter::Cache::default();
    let palette = PenPalette::default();
    for (width, height) in [(320, 180), (320, 232), (480, 280), (720, 440), (1440, 900)] {
        for dpi in [96, 144, 192] {
            let m = Metrics::new(dpi);
            for strip in [false, true] {
                let mut b = browser::Browser::default();
                b.strip = strip;
                b.status = Status::Warning("Check the destination");
                b.route(Act::PageSetup, false, None);
                assert!(b.dismissal() == Some(Act::ClosePaper));
                let g = b.geometry(m, m.px(width), m.px(height), false).unwrap();
                for raw in ["", "dir=rtl", "dir=rtl;canvas=infinite"] {
                    let paper = *PageStyle::decode(raw).look();
                    let scene = b.scene(g, Default::default(), Some(&palette), paper,
                        Default::default(), Default::default(), None, 0, None);
                    tests::validate(&scene);
                    scene.draw(&mut Probe, &mut cache).unwrap();
                    let mut count = 0;
                    for (i, cell) in scene.cells.iter().enumerate() {
                        let Role::SetupTile(mode) = cell.role else { continue };
                        let r = cell.rect;
                        assert!(r.x >= g.panel.x && r.x + r.w <= g.panel.x + g.panel.w);
                        assert!(r.y >= g.panel.y && r.y + r.h <= scene.chooser_bottom());
                        assert!(r.h >= m.px(44));
                        if height >= 440 { assert_eq!((r.w, r.h), (m.px(224), m.px(72))); }
                        let chosen = mode == PageSetup::current(paper.start);
                        assert_eq!(cell.selected, chosen);
                        assert!(cell.action == (!chosen).then_some(Act::History(History::SetSetup(mode, dpi))));
                        assert_eq!(scene.hit((r.x + r.w / 2) as f64, (r.y + r.h / 2) as f64), (!chosen).then_some(i));
                        count += 1;
                    }
                    assert_eq!(count, 3);
                }
                b.route(Act::Paper, false, None);
                let paper = b.scene(g, Default::default(), Some(&palette), Look::default(),
                    Default::default(), Default::default(), None, 0, None);
                assert!(!paper.cells.iter().any(|c| matches!(c.role, Role::SetupTile(_)) || c.text.starts_with("Starts ")));
                b.route(Act::ClosePaper, false, None);
                assert!(!b.chooser_open());
            }
        }
    }
}

// A pill owns its contact through lift. This never borrows a drawing tool,
// the eraser, selection, clipboard or a stroke reservation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CutPointer { Tool(crate::demo_lifecycle::Device), Finger(u32) }

// A retained pill can veto a Down, never grant permission to move a cut.
// Keep the veto through the tail even if the replacement frame is painted.
#[derive(Default)]
pub(crate) struct CutVeto(Option<crate::demo_lifecycle::Device>);
impl CutVeto {
    // A live key must match the view. Without one only the same displayed
    // bitmap is eligible, never a resized canvas or a moving projection.
    pub(crate) fn matches_frame(front: Option<(Box2, Option<crate::guide_paint::GuideKey>)>,
        g: Geometry, view: crate::demo_adapter::Visible, displayed: impl FnOnce() -> Option<Geometry>) -> bool {
        if let Some((canvas, key)) = front {
            if canvas != g.canvas { return false; }
            if let Some(key) = key {
                return key.view == (crate::demo_adapter::Visible { generation: key.view.generation, ..view });
            }
        }
        displayed() == Some(g)
    }

    pub(crate) fn retained(&mut self, owner: CutPointer, point: ViewSample, guides: &crate::guide_paint::GuidePaint,
        view: crate::demo_adapter::Visible, right: bool) -> bool {
        if guides.shown_rows(view).cut_at(view.width as usize, right, point.x, point.y).is_none() {
            return false;
        }
        if let CutPointer::Tool(device) = owner { self.0 = Some(device); }
        true
    }

    pub(crate) fn pen_id(&self) -> Option<u32> {
        match self.0 { Some(crate::demo_lifecycle::Device::Pen { id, .. }) => Some(id), _ => None }
    }

    // None is a window-wide loss. A pointer loss must not cancel another pen.
    pub(crate) fn lost(&mut self, pen: Option<u32>) {
        if pen.is_none() || pen == self.pen_id() { self.0 = None; }
    }

    // Only the terminal retires queue time. In particular a hover is not
    // evidence against a new Down retrieved in the same millisecond.
    pub(crate) fn route(&mut self, life: &mut crate::demo_lifecycle::Life<impl crate::demo_lifecycle::Port>,
        device: crate::demo_lifecycle::Device, kind: crate::demo_lifecycle::Kind, contact: bool, queued_ms: u32) -> bool {
        use crate::demo_lifecycle::{Device, Kind};
        let Some(owner) = self.0 else { return false; };
        if kind == Kind::Down {
            // A pen handle can acquire a different pointer ID, or vice versa.
            if owner == device || matches!((owner,device), (Device::Pen { id, native_device },
                Device::Pen { id: other, native_device: handle }) if id == other || native_device == handle) {
                self.0 = None;
            }
            return false;
        }
        if owner != device { return false; }
        if life.bound() == Some(device) { self.0 = None; return false; }
        if kind == Kind::Move && contact { return true; }
        self.0 = None;
        if kind != Kind::Up { return false; }
        life.retire_unrouted(queued_ms);
        true
    }

    pub(crate) fn pen_failure(&mut self, life: &mut crate::demo_lifecycle::Life<impl crate::demo_lifecycle::Port>,
        msg: crate::demo_lifecycle::PenMessage, why: crate::demo_lifecycle::PenFailure) -> bool {
        use crate::demo_lifecycle::{Kind, PenFailure};
        if self.pen_id() != Some(msg.id) { return false; }
        if msg.kind == Kind::Down { self.0 = None; return false; }
        if msg.kind == Kind::Up || why == PenFailure::Cancelled {
            self.0 = None;
            life.retire_unrouted(msg.queued_ms);
        }
        true
    }
}

pub(crate) struct CutPull {
    pub owner: CutPointer,
    pub counter: u64,
    pub scope: crate::demo_lifecycle::Scope,
    pub plan: crate::demo_view::PageGuides,
    pub index: usize,
    pub released: bool,
    pub moved: bool,
    px: f64,
    from: f64,
    offset: f64,
    y: f64,
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct CutPreview {
    pub index: usize,
    pub chosen: Option<f32>,
    pub text: String,
}

impl CutPull {
    pub(crate) fn new(owner: CutPointer, scope: crate::demo_lifecycle::Scope, plan: crate::demo_view::PageGuides,
        index: usize, view: crate::demo_view::Viewport, y: f64, px: f64) -> Self {
        let offset = y - view.guide_y(plan.sheets()[index].end_y_pt);
        Self { owner, scope, plan, index, counter: 0, released: false, moved: false, px, from: y, offset, y }
    }

    pub(crate) fn update(&mut self, y: Option<f64>, up: bool) {
        if self.released { return; }
        if let Some(y) = y.filter(|v| v.is_finite()) {
            self.y = y;
            self.moved |= (y - self.from).abs() >= 4. * self.px;
        }
        self.released = up;
    }

    pub(crate) fn scroll(&self, height: f64, seconds: f64) -> f64 {
        if !self.moved || self.released { return 0.; }
        let step = 480. * self.px * seconds.min(0.1);
        if self.y < 44. * self.px { -step }
        else if self.y > height - 44. * self.px { step } else { 0. }
    }

    pub(crate) fn preview(&self, view: crate::demo_view::Viewport) -> Option<CutPreview> {
        if !self.moved { return None; }
        let map = self.plan.cuts();
        let stop = map.stops[self.index];
        let y = self.y - self.offset;
        let wanted = view.scroll_y_pt() + y / view.scale();
        let min = stop.top + 3. * 72. / 2.54 / stop.scale;
        let chosen = if y >= view.guide_y(stop.automatic) - 8. * self.px { None }
            else { map.nearest(self.index, wanted) };
        let cm = (chosen.map(f64::from).unwrap_or(stop.automatic) - stop.top) * stop.scale * 2.54 / 72.;
        let text = if wanted >= stop.top + 841.89 / stop.scale { "A4 is full".into() }
            else if wanted <= min { "3 cm minimum".into() }
            else { format!("{cm:.0} cm") };
        Some(CutPreview { index: self.index, chosen, text })
    }

    pub(crate) fn menu(&self) -> bool { self.released && !self.moved && self.plan.cuts().has_cuts() }

    pub(crate) fn finish(&self, view: crate::demo_view::Viewport) -> Option<nightink::page_edit::PageEdit> {
        if !self.released { return None; }
        self.plan.cuts().change(self.index, self.preview(view)?.chosen)
    }
}

impl Chrome {
    pub(crate) fn cut_menu(&mut self, pull: &CutPull, view: crate::demo_view::Viewport, right: bool) {
        if !pull.menu() || self.menu_rect().is_some() { return; }
        let g = self.geometry;
        let m = g.metrics;
        let pad = m.px(6);
        let step = m.px(44);
        let one = pull.plan.cuts().stops[pull.index].stored.is_some();
        let h = if one { 2 * step } else { step } + 2 * pad;
        let w = m.px(200).min(g.canvas.w);
        if w < step + 2 * pad || h > g.canvas.h { return; }
        let inset = m.px(12).min(g.canvas.w - w);
        let x = if right { g.canvas.x + inset } else { g.canvas.x + g.canvas.w - inset - w };
        let line = g.canvas.y + view.guide_y(pull.plan.sheets()[pull.index].end_y_pt).round() as i32;
        let below = line + m.px(22);
        let end = g.canvas.y + g.canvas.h;
        let y = if below + h <= end { below } else { line - m.px(22) - h }.clamp(g.canvas.y, end - h);
        self.add(Box2 { x, y, w, h }, "", Role::SelectionFrame, None);
        let row = |i| Box2 { x: x + pad, y: y + pad + i * step, w: w - 2 * pad, h: step };
        let narrow = w < m.px(152);
        if one {
            self.add(row(0), if narrow { "Reset" } else { "Make automatic" }, Role::SelectionButton, Some(Act::ResetCuts(false)));
        }
        self.add(row(i32::from(one)), if narrow { "All" } else { "All cuts automatic" },
            Role::SelectionButton, Some(Act::ResetCuts(true)));
    }
}

pub(crate) fn cut_colors(paper: painter::Rgb) -> (painter::Rgb, painter::Rgb, painter::Rgb) {
    use painter::{CHROME, TEXT, RIM};
    if shapes::luminance(paper) > 0.25 { (CHROME, TEXT, RIM) } else { (TEXT, CHROME, RIM) }
}

#[cfg(test)]
#[test]
fn page_cuts_menu_uses_existing_frame_and_export_note_is_a4_only() {
    use nightink::export_layout::{ExportDocument, ExportPageInput, plan};
    use crate::demo_view::{Viewport, PageGuides};
    use crate::demo_lifecycle::Scope;
    let style = nightink::model::PageStyle::decode("breaks=240");
    let doc = ExportDocument::try_new(&[ExportPageInput { page_id: 1, style: &style, items: &[] }]).unwrap();
    let guides = PageGuides::from_plan(&plan(&doc,ExportMode::A4).unwrap(),1).unwrap();
    let scope = Scope { session: 1, library: 2, page: 1, activation: 3 };
    let view = Viewport::new(1.,0.).unwrap();
    let mut tap = CutPull::new(CutPointer::Finger(3),scope,guides,0,view,240.,1.);
    tap.update(Some(241.),true);
    let pens = tests::fixture().pens;
    for width in [1440,1136,1025,640] {
        let mut b = browser::Browser::default();
        b.position = Some(PagePosition { notebook: (17,"Notebook".into()), section: (23,"First".into()),
            index: 0, total: 1, previous: None, next: None });
        let m = Metrics::new(192);
        let g = b.geometry(m,m.px(width),m.px(800),false).unwrap();
        let scene = |b: &browser::Browser,mode| b.scene(g,mode,Some(&pens),Default::default(),Default::default(),Default::default(),None,0,None);
        let mut menu = scene(&b,ExportMode::A4);
        menu.cut_menu(&tap,view,false);
        assert!(menu.menu_rect().is_some());
        for all in [true,false] {
            let button = menu.cells.iter().find(|c| c.action == Some(Act::ResetCuts(all))).unwrap();
            assert_eq!(button.rect.h,m.px(44));
        }
        // Match the explicit breaks=240 fixture, then repeat without it.
        b.has_manual_cuts = true;
        b.export_open = true;
        let g = b.geometry(m,m.px(width),m.px(800),false).unwrap();
        for mode in [ExportMode::A4,ExportMode::Continuous] {
            let page = b.scene(g,mode,Some(&pens),Default::default(),Default::default(),Default::default(),None,0,None);
            assert_eq!(page.cells.iter().any(|c| c.text == "Uses your page cuts"),mode == ExportMode::A4);
            b.has_manual_cuts = false;
            let plain = b.scene(g,mode,Some(&pens),Default::default(),Default::default(),Default::default(),None,0,None);
            assert!(!plain.cells.iter().any(|c| c.text == "Uses your page cuts"));
            b.has_manual_cuts = true;
        }
    }
}


#[test]
fn heading395_retained_cut_veto_unreadable_tail_does_not_consume_a_rebound_pen() {
    use crate::demo_lifecycle::{Device,Kind,Life,PenFailure,PenMessage,Scope};
    let scope = Scope { session:11, library:22, page:33, activation:1 };
    let mut life = Life::new(scope, crate::demo_view::Viewport::new(1.,0.).unwrap(), crate::pump_tests::Fake::default());
    let owner = Device::Pen { id:7, native_device:9 };
    for next in [Device::Pen { id:7, native_device:10 }, Device::Pen { id:8, native_device:9 }] {
        let mut veto = CutVeto(Some(owner));
        let unreadable = PenMessage { id:7, kind:Kind::Move, queued_ms:10 };
        assert!(veto.pen_failure(&mut life,unreadable,PenFailure::DetailsUnavailable));
        assert!(!veto.pen_failure(&mut life,PenMessage { id:8,kind:Kind::Up,..unreadable },PenFailure::Cancelled));
        veto.lost(Some(8));
        assert_eq!(veto.pen_id(), Some(7));
        assert!(veto.route(&mut life,owner,Kind::Move,true,11));
        assert!(!veto.route(&mut life,next,Kind::Down,true,12));
        assert_eq!(veto.pen_id(),None);
        assert!(!veto.route(&mut life,next,Kind::Move,true,13));
        assert!(!veto.route(&mut life,owner,Kind::Up,false,14));
    }
}
