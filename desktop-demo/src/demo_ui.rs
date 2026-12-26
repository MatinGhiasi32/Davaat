//! DPI metrics and the browser's pure, paged panel layout. Each cell has one physical-pixel
//! rectangle: the shell paints it and uses that very rectangle for its occurrence hit map.

use crate::defaults::{NARROW_SPACING_PT, RULE_SPACING_PT, WIDE_SPACING_PT};
use crate::demo_lifecycle::{Eraser, History, Lasso};
use crate::demo_view::{ViewSample, MAX_SCALE, MIN_SCALE};
use nightink::demo_presets::PenPalette;
use nightink::export_layout::ExportMode;
use nightink::library::{LibraryAction, LibraryKind, LibraryRow, LibrarySnapshot, Placement};
use nightink::model::{hex, Id, Lines, Look, PenKind};

pub(crate) mod paint;
mod preset;

pub(crate) const ROWS: usize = 5;
const DPI_96: u32 = 96;
const PANEL_W: i32 = 424;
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
    pub(crate) fn min_client(self) -> (i32, i32) { (self.px(PANEL_W + MIN_CANVAS_W), self.px(MIN_CLIENT_H)) }
    pub(crate) fn font_px(self) -> i32 { self.px(16) }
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
pub(crate) struct Geometry { pub metrics: Metrics, pub panel: Box2, pub canvas: Box2 }
impl Geometry {
    pub(crate) fn new(metrics: Metrics, width: i32, height: i32) -> Option<Self> {
        // Below tracking minimum, a forced snap can still show the full panel, with fewer rows
        // per panel page and a narrower canvas. Each body page always has room for a full row.
        if width < metrics.px(320) || height < metrics.px(180) { return None; }
        let panel_width = metrics.px(PANEL_W).min(width - 1);
        Some(Self { metrics,
            panel: Box2 { x: 0, y: 0, w: panel_width, h: height },
            canvas: Box2 { x: panel_width, y: 0, w: width - panel_width, h: height },
        })
    }
    pub(crate) fn to_canvas(self, point: &mut ViewSample) {
        point.x -= f64::from(self.canvas.x);
        point.y -= f64::from(self.canvas.y);
    }
    fn panel_x(self, dip: i32) -> i32 {
        if self.panel.w == self.metrics.px(PANEL_W) { self.metrics.px(dip) }
        else { ((i64::from(self.panel.w) * i64::from(dip) + i64::from(PANEL_W / 2)) / i64::from(PANEL_W)) as i32 }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) enum Act {
    History(History),
    Books, Up, Trash, Prev, Next, Open(LibraryRow), Pick(LibraryRow),
    New, Rename, Delete, Restore(Id), Move, Place(Placement), Indent, Outdent, Cancel, Confirm,
    Eraser, Lasso, CopyInk, CutInk, PasteInk, DeleteInk,
    Pen(usize), EditPen, Preset(preset::Edit), SetPdfMode(ExportMode), ExportPdf(Option<Id>), PanelPage(usize),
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
#[derive(PartialEq)]
pub(crate) struct CellPaint { pub rect: Box2, pub text: String, pub action: Option<Act>, pub swatch: Option<Swatch> }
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
        self.cells.extend(row.cells.into_iter().map(|c| {
            let x = self.geometry.panel_x(c.left);
            let w = self.geometry.panel_x(c.right) - x;
            CellPaint { rect: Box2 { x, y, w, h: height }, text: c.text, action: c.action, swatch: c.swatch }
        }));
    }
}

struct Cell { left: i32, right: i32, text: String, action: Option<Act>, swatch: Option<Swatch> }
struct Row { height: i32, cells: Vec<Cell> }
impl Row {
    fn new(height: i32) -> Self { Self { height, cells: Vec::new() } }
    fn put(&mut self, left: i32, right: i32, text: impl Into<String>, action: Option<Act>) {
        self.cells.push(Cell { left, right, text: text.into(), action, swatch: None });
    }
    fn info(text: impl Into<String>) -> Self {
        let mut row = Self::new(INFO_H);
        row.put(PAD, PANEL_W - PAD, text, None);
        row
    }
}

pub(crate) struct Panel<'a> {
    pub eraser: Eraser,
    pub paper: Look,
    pub lasso: Lasso,
    pub ink_selected: bool,
    pub can_paste: bool,
    pub pdf_mode: ExportMode,
    pub title: String,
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
    pub(crate) fn scene(self, geometry: Geometry, panel_page: usize) -> Chrome {
        let m = geometry.metrics;
        let mut out = Chrome { geometry, cells: Vec::new(), has_bitmap: self.palette.is_some() };
        let mut header = Row::new(BUTTON_H);
        let body = if let Some(Form { kind: FormKind::Pen(draft), .. }) = self.form {
            preset::rows(&mut header, draft)
        } else if let Some(form) = self.form {
            // Forms are modal in the original UI. Show the existing prompt, field and complete
            // Confirm/Cancel row together instead of leaving them below a long disabled list.
            header.put(8, 416, "NightInk", None);
            Self::form_rows(form)
        } else {
            header.put(8, 110, "Notebooks", Some(Act::Books));
            header.put(116, 178, "Up", Some(Act::Up));
            header.put(184, 310, "Recycle bin", Some(Act::Trash));
            header.put(316, 416, "New", self.can_create.then_some(Act::New));
            self.browser_rows()
        };
        out.push(m.px(PAD), header);
        let body_top = m.px(PAD) + m.px(BUTTON_H) + m.px(GAP);
        let status_y = geometry.panel.h - m.px(PAD) - m.px(INFO_H);
        let body_bottom = status_y - m.px(GAP);
        let rows_height = |r: &Row| m.px(r.height) + m.px(GAP);
        let body_height: i32 = body.iter().map(rows_height).sum();
        let paged = body_height - m.px(GAP) > body_bottom - body_top;
        let pager_y = body_bottom - m.px(BUTTON_H);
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
        let page = panel_page.min(count - 1);
        for (y, row) in pages.swap_remove(page) { out.push(y, row); }
        if paged {
            let mut pager = Row::new(BUTTON_H);
            pager.put(8, 121, "Panel back", page.checked_sub(1).map(Act::PanelPage));
            pager.put(127, 297, format!("Panel {} of {}", page + 1, count), None);
            pager.put(303, 416, "Panel next", (page + 1 < count).then_some(Act::PanelPage(page + 1)));
            out.push(pager_y, pager);
        }
        out.push(status_y, Row::info(self.status));
        out
    }

    fn browser_rows(&self) -> Vec<Row> {
        let controls_only = self.palette.is_none();
        let pageless = controls_only && self.unavailable.is_none();
        let mut heading = Row::new(BUTTON_H);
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
        let mut rows = vec![heading, Row::info(&self.title)];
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
                    line.put(left, 306, format!("{:?}: {title}", row.kind), None);
                    line.put(312, 416, "Recover", (self.unavailable.is_none() && row.deleted.is_some()).then_some(Act::Restore(row.id)));
                } else {
                    let text = if snapshot.page == Some(row.id) { format!("* {title}") } else { title.into() };
                    let can_open = row.kind != LibraryKind::Page || (!pageless && !self.moving
                        && (!controls_only || snapshot.page != Some(row.id)));
                    line.put(left, if controls_only { 416 } else { 306 }, text, can_open.then(|| Act::Open(row.clone())));
                    if !controls_only {
                        let (text, act) = if self.moving_here { ("Before", Act::Place(Placement::Before(row.id))) }
                            else if self.selected.is_some_and(|s| s.id == row.id) { ("Selected", Act::Pick(row.clone())) }
                            else { ("Manage", Act::Pick(row.clone())) };
                        line.put(312, 416, text, Some(act));
                    }
                }
                rows.push(line);
            }
            let mut list_nav = Row::new(BUTTON_H);
            list_nav.put(8, 110, "Previous", self.prior_items.then_some(Act::Prev));
            list_nav.put(116, 202, "Next", snapshot.next_offset.map(|_| Act::Next));
            if snapshot.truncated { list_nav.put(208, 416, "List budget reached", None); }
            rows.push(list_nav);
        }
        let Some(palette) = self.palette else {
            if let Some(why) = self.unavailable {
                rows.push(Row::info(why));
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
        let mut pens = Row::new(BUTTON_H);
        pens.put(8, 80, if self.ink_selected { "Recolour" } else { "Pens" }, None);
        let lasso = match (self.lasso.selected, self.lasso.rectangle) {
            (false, false) => "Lasso",
            (true, false) => "*Lasso",
            (false, true) => "Rect",
            (true, true) => "*Rect",
        };
        pens.put(84, 154, lasso, Some(Act::Lasso));
        let eraser = match (self.eraser.selected, self.eraser.whole) {
            (false, false) => "Eraser",
            (false, true) => "Eraser: whole",
            (true, false) => "*Eraser: part",
            (true, true) => "*Eraser: whole",
        };
        pens.put(158, 302, eraser, Some(Act::Eraser));
        pens.put(306, 416, "Edit preset", Some(Act::EditPen));
        rows.push(pens);
        for (group, presets) in palette.presets().chunks(8).enumerate() {
            let mut choices = Row::new(BUTTON_H);
            for (col, pen) in presets.iter().enumerate() {
                let i = group * 8 + col;
                let x = 8 + col as i32 * 51;
                let selected = if !self.eraser.selected && !self.lasso.selected && !self.ink_selected && palette.selected() == i { "*" } else { "" };
                choices.put(x, x + 47, format!("{selected}{}{}", if pen.kind == PenKind::Highlighter { "H" } else { "" }, i + 1), Some(Act::Pen(i)));
                choices.cells.last_mut().expect("new swatch").swatch = Some(Swatch::Line(pen.color));
            }
            rows.push(choices);
        }
        let active = palette.active_pen();
        let mut selected = Row::new(BUTTON_H);
        if self.ink_selected {
            selected.put(8, 84, "Copy", Some(Act::CopyInk));
            selected.put(90, 154, "Cut", Some(Act::CutInk));
            selected.put(160, 296, "Delete items", Some(Act::DeleteInk));
        } else {
            selected.put(8, 296, if self.eraser.selected {
                if self.eraser.whole { "Whole strokes — tap Eraser for part".into() }
                else { "Part — tap Eraser for whole strokes".into() }
            } else if self.lasso.selected && self.lasso.rectangle { "Rect — drag corner to corner".into() }
                else if self.lasso.selected { "Lasso — tap again for Rect".into() }
                else { format!("Selected: #{}   {} mm", hex(active.color), active.width_mm) }, None);
        }
        if self.can_paste { selected.put(302, 416, "Paste", Some(Act::PasteInk)); }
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

    const SCREENS: &[(u32, i32, i32)] = &[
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
            eraser: Eraser::default(), paper: Look::default(), lasso: Lasso::default(), ink_selected: false, can_paste: false,
            pdf_mode: ExportMode::default(),
            title: "Pages: Synthetic notebook / Long section".into(), snapshot: Some(s), palette: Some(&s.pens),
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
    fn panel_static_through_previews_lifts_saves_and_navigation() {
        let g = Geometry::new(Metrics::new(192), 2880, 1920).unwrap();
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
        next.can_paste = true;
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
        other.can_paste = true;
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
        let g = Geometry::new(Metrics::new(96), 1920, 1080).unwrap();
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
            assert_eq!(panel.get(), retry_succeeds.then_some(tag));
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
        for (tap, name) in [(true, "*Lasso"), (true, "*Rect"), (false, "Rect"), (true, "*Rect"), (true, "*Lasso")] {
            if tap { lasso.select(); } else { lasso.selected = false; }
            let (buttons, _) = actions(|i| {
                let mut panel = normal(&snap);
                panel.lasso = lasso;
                panel.scene(geometry, i)
            });
            assert!(buttons.contains(name));
        }
    }

    #[test]
    fn eraser_label_tracks_repeated_taps_and_the_pen_eraser_setting() {
        let snap = fixture();
        let narrow = [96, 120, 144, 168, 192].map(|dpi| (dpi, Metrics::new(dpi).px(320), Metrics::new(dpi).px(180)));
        let mut eraser = Eraser::default();
        let label = |eraser, expected: &str| {
            for &(dpi, width, height) in SCREENS.iter().chain(&narrow) {
                let geometry = Geometry::new(Metrics::new(dpi), width, height).unwrap();
                for selected in [false, true] {
                    let (buttons, _) = actions(|i| {
                        let mut panel = normal(&snap);
                        panel.eraser = eraser;
                        panel.ink_selected = selected;
                        panel.can_paste = selected;
                        panel.scene(geometry, i)
                    });
                    for name in [expected, "Edit preset", "Paper", "Spacing: Normal"] {
                        assert!(buttons.contains(name), "missing {name} at {dpi} DPI");
                    }
                    for name in ["Copy", "Cut", "Delete items", "Paste"] { assert_eq!(buttons.contains(name), selected); }
                }
            }
        };
        eraser.select();
        label(eraser, "*Eraser: part");
        eraser.select();
        label(eraser, "*Eraser: whole");
        eraser.selected = false;
        label(eraser, "Eraser: whole");
        eraser.select();
        label(eraser, "*Eraser: whole");
        eraser.select();
        label(eraser, "*Eraser: part");
    }

    #[test]
    fn full_and_small_clients_keep_every_button_visible_and_exactly_hittable() {
        let snap = fixture();
        for &(dpi, width, height) in SCREENS {
            let m = Metrics::new(dpi);
            let geometry = Geometry::new(m, width, height).unwrap();
            assert_eq!(m.dpi(), dpi);
            assert_eq!(m.font_px(), (16 * dpi / 96) as i32);
            assert_eq!(m.min_client(), (m.px(584), m.px(232)));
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
            assert_eq!(all.len(), 20 + 2 * ROWS + MAX_PRESETS);
            let (selected, _) = actions(|i| {
                let mut panel = normal(&snap);
                panel.ink_selected = true;
                panel.scene(geometry, i)
            });
            assert!(selected.contains("Copy") && selected.contains("Delete items") && !selected.contains("Delete"));
            assert!(selected.contains("Cut") && !selected.contains("Paste"));
            for ink_selected in [true, false] {
                let (clipboard, _) = actions(|i| {
                    let mut panel = normal(&snap);
                    panel.ink_selected = ink_selected;
                    panel.can_paste = true;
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
            assert!(chrome.cells.iter().any(|c| c.text == label && c.action.is_none()));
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
