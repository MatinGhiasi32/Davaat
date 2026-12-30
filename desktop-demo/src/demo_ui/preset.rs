//! All editor taps change a private draft. In particular, picking a slot here must never
//! dispatch the browser's Pen action, which can recolour a lasso selection.
mod draw;
mod sample;
use super::painter::Rgb;
use super::{Act, Box2, CellPaint, Chrome, Form, FormKind, Intent, Nav, Role};
pub(super) use draw::{Face, Stamp};
use nightink::demo_presets::{PenPalette, MAX_PRESETS, MAX_WIDTH_MM, MIN_WIDTH_MM};
use nightink::model::{hex, Pen, PenKind, HIGHLIGHT_ALPHA};
pub(super) use sample::Preview;
use sample::Stroke;

#[rustfmt::skip]
const WIDTHS: &[f32] = &[
    MIN_WIDTH_MM, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.5, 0.6, 0.7, 0.85, 1.0, 1.25, 1.5,
    2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 15.0, 20.0, 25.0, 30.0, 40.0, MAX_WIDTH_MM,
];

// Picker entries are edit targets, not rendered pixels. Keep the existing
// highlighter choices, including their original RGB values, independent.
#[rustfmt::skip]
pub(super) const PEN_COLORS: [u32; 24] = [
    0xFFFFFF, 0x000000, 0xBDC1C8, 0x707680, 0x201F1E,
    0xFFF421, 0xFFBA31, 0xFF8B5E, 0xCC9D75, 0xE71225,
    0xFE22C4, 0xAB008B, 0xFFBDCB, 0xE1B3FF, 0xA882FF,
    0x8387FF, 0x3E78F8, 0x5FA9FF, 0x004F8B, 0x34E1E1,
    0x53C8BE, 0x68EFB1, 0x0ED83E, 0xCCF75B,
];
#[rustfmt::skip]
const MARKER_COLORS: [u32; 24] = [
    0xFFFFFF, 0xEDEBE9, 0xBDC1C8, 0x707680, 0x201F1E,
    0xFFF421, 0xFFBA31, 0xFF8B5E, 0xCC9D75, 0xE71225,
    0xFE22C4, 0xFF66E3, 0xFFBDCB, 0xE1B3FF, 0xA882FF,
    0x8387FF, 0x3E78F8, 0x5FA9FF, 0x75BFFF, 0x34E1E1,
    0x53C8BE, 0x68EFB1, 0x0ED83E, 0xCCF75B,
];
pub(super) fn rgb(v: u32) -> Rgb {
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Part {
    #[default]
    Thickness,
    Colour,
    Tools,
}

#[derive(Default)]
pub(super) struct State {
    part: Part,
    fine: bool,
    leaf: Option<usize>,
    row: usize,
    pub(super) hint: bool,
    pub(super) revision: u64,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Edit {
    Part(Part),
    Fine(bool),
    Leaf(usize),
    Row(usize),
    Colour([u8; 3]),
    Width(f32),
    Kind(PenKind),
    Select(usize),
    Add,
    AddWhite,
    Remove,
    Move(usize),
}
fn white_slot(palette: &PenPalette) -> Option<usize> {
    let white = |p: &Pen| p.kind == PenKind::Pen && p.color == [255; 3];
    if white(palette.active_pen()) { Some(palette.selected()) } else { palette.presets().iter().position(white) }
}

impl Edit {
    pub(crate) fn apply(self, form: &mut Form) {
        let FormKind::Pen(draft) = &mut form.kind else { return };
        let state = &mut form.column;
        state.hint = false;
        if matches!(self, Self::Part(_) | Self::Fine(_) | Self::Leaf(_) | Self::Row(_)) {
            // A switch changes the meaning of whole rows, including taps on
            // identical colours or step labels at their former positions.
            form.preset_id += 1;
            state.row = 0;
        }
        match self {
            Self::Row(row) => {
                state.row = row;
                return;
            }
            Self::Part(part) => {
                state.part = part;
                state.fine = false;
                state.leaf = None;
                return;
            }
            Self::Fine(fine) => {
                state.fine = fine;
                state.leaf = None;
                return;
            }
            Self::Leaf(page) => {
                state.leaf = Some(page);
                return;
            }
            _ => {}
        }
        let mut pens = draft.presets().to_vec();
        let mut i = draft.selected();
        match self {
            Self::Colour(c) => pens[i].color = c,
            Self::Width(mm) => pens[i].width_mm = mm,
            Self::Kind(kind) => pens[i].kind = kind,
            Self::Select(slot) => i = slot,
            Self::Add if pens.len() < MAX_PRESETS => {
                pens.insert(i + 1, pens[i].clone());
                i += 1;
            }
            Self::AddWhite if pens.len() < MAX_PRESETS && white_slot(draft).is_none() => {
                pens.insert(i + 1, Pen { kind: PenKind::Pen, color: [255; 3], width_mm: pens[i].width_mm });
                i += 1;
            }
            Self::Remove if pens.len() > 1 => {
                pens.remove(i);
                i = i.min(pens.len() - 1);
            }
            Self::Move(to) if to < pens.len() => {
                pens.swap(i, to);
                i = to;
            }
            _ => return,
        }
        if let Some(next) = PenPalette::new(pens, i) {
            // Reordering follows the same draft pen. Selecting a different pen
            // (even an identical duplicate), adding or removing starts a new target.
            if !matches!(self, Self::Move(_))
                && (i != draft.selected() || next.presets().len() != draft.presets().len())
            {
                form.preset_id += 1;
                state.leaf = None;
            }
            if next != *draft {
                state.revision += 1;
            }
            *draft = next;
        }
    }
}

/// Compute the sample and its UI rim once. The existing marker rim uses the
/// unblended color; only the sample itself includes the blank paper beneath it.
pub(super) fn sample_ink(pen: &Pen, paper: Rgb) -> (Rgb, bool) {
    let color = pen.color;
    let rim = super::shapes::low_contrast(color, paper);
    if pen.kind == PenKind::Pen {
        return (color, rim);
    }
    let a = (HIGHLIGHT_ALPHA * 100.0).round() as u16;
    let mixed = std::array::from_fn(|k| ((u16::from(color[k]) * a + u16::from(paper[k]) * (100 - a) + 50) / 100) as u8);
    (mixed, rim)
}

/// All x/y coordinates are relative to the column. Round shared edges, not
/// individual cell sizes, including the five equal swatch columns.
struct Column<'a> {
    out: &'a mut Chrome,
    draft: &'a PenPalette,
    paper: Rgb,
    state: &'a State,
}
impl Column<'_> {
    fn add(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        text: impl Into<String>,
        face: Face,
        edit: Option<Edit>,
    ) -> &mut CellPaint {
        let g = self.out.geometry;
        let m = g.metrics;
        let rect =
            Box2 { x: g.panel.x + m.px(x), y: g.panel.y + m.px(y), w: m.px(x + w) - m.px(x), h: m.px(y + h) - m.px(y) };
        let cell = self.out.add(rect, text, Role::Quiet, edit.map(Act::Preset));
        cell.nav = Some(Nav::Preset(face));
        cell
    }

    fn width(&mut self, y: i32) {
        let pen = self.draft.active_pen();
        let mm = pen.width_mm;
        let smaller = WIDTHS.iter().copied().rev().find(|&v| v < mm);
        let larger = WIDTHS.iter().copied().find(|&v| v > mm);
        for (x, label, step, plus) in [(12, "−", smaller, false), (172, "+", larger, true)] {
            let c = self.add(x, y, 56, 44, label, Face::Step(plus), step.map(Edit::Width));
            c.intent = Some(Intent::Width(plus));
            if step.is_none() {
                c.role = Role::Disabled;
            }
        }
        self.add(68, y, 104, 44, format!("{mm} mm"), Face::Width, None);
    }

    fn quick(&mut self, y: i32) {
        let pen = self.draft.active_pen();
        let values = if pen.kind == PenKind::Pen { [0.25, 0.35, 0.5, 0.7, 1.] } else { [2., 3., 4., 6., 8.] };
        for (i, width_mm) in values.into_iter().enumerate() {
            let ink = Stroke::new(&Pen { width_mm, ..*pen }, self.paper);
            self.add(
                10 + 44 * i as i32,
                y,
                44,
                44,
                format!("{width_mm} mm"),
                Face::Quick(ink),
                Some(Edit::Width(width_mm)),
            )
            .selected = width_mm == pen.width_mm;
        }
    }

    fn colours(&mut self, y: i32, room: i32) {
        let pen = self.draft.active_pen();
        let color = pen.color;
        let colors = if pen.kind == PenKind::Pen { &PEN_COLORS } else { &MARKER_COLORS };
        if self.state.fine {
            self.fine(y, room);
            return;
        }
        let rows = (room / 40).min(5) as usize;
        let per_leaf = if rows == 5 { 25 } else { rows * 5 - 1 };
        let active = colors.iter().position(|&v| rgb(v) == color).unwrap_or(24);
        let pages = 25usize.div_ceil(per_leaf);
        let page = self.state.leaf.unwrap_or(active / per_leaf).min(pages - 1);
        for slot in 0..rows * 5 {
            let (label, face, edit, selected) = if slot == per_leaf {
                let next = (page + 1) % pages;
                (
                    if next == 0 { "Earlier colours" } else { "More colours" },
                    Face::Leaf(next == 0),
                    Edit::Leaf(next),
                    false,
                )
            } else {
                let i = page * per_leaf + slot;
                if i > 24 {
                    continue;
                }
                if i == 24 {
                    ("Fine colour", Face::Fine((active == 24).then_some(color)), Edit::Fine(true), active == 24)
                } else {
                    let c = rgb(colors[i]);
                    ("", Face::Disc(c), Edit::Colour(c), i == active)
                }
            };
            let edge = |i: usize| 12 + ((216 * i + 2) / 5) as i32;
            let x = edge(slot % 5);
            let cell = self.add(x, y + (slot / 5) as i32 * 40, edge(slot % 5 + 1) - x, 40, label, face, Some(edit));
            cell.selected = selected;
        }
    }

    fn fine(&mut self, y: i32, room: i32) {
        let pen = self.draft.active_pen();
        let color = pen.color;
        for (k, name) in ["Red", "Green", "Blue"].into_iter().enumerate() {
            if room < 132 && k != self.state.row % 3 {
                continue;
            }
            let row = y + if room < 132 { 0 } else { 44 * k as i32 };
            self.add(100, row, 40, 44, format!("{name} {}", color[k]), Face::Channel(k, color[k]), None);
            for (x, delta) in [(12, -16), (56, -1), (140, 1), (184, 16)] {
                let mut c = color;
                c[k] = c[k].saturating_add_signed(delta);
                let step = (c != color).then_some(Edit::Colour(c));
                let cell = self.add(x, row, 44, 44, format!("{delta:+}"), Face::Delta, step);
                cell.intent = Some(Intent::Channel(k, delta));
                if step.is_none() {
                    cell.role = Role::Disabled;
                }
            }
        }
        if room >= 200 {
            self.add(12, y + 156, 172, 44, format!("#{}", hex(color)), Face::Hex(color), None);
            self.add(184, y + 156, 44, 44, "Colours", Face::Grid, Some(Edit::Fine(false)));
        }
    }

    fn kind(&mut self, y: i32, h: i32) {
        let pen = self.draft.active_pen();
        for (x, kind, name) in [(12, PenKind::Pen, "Pen"), (120, PenKind::Highlighter, "Marker")] {
            self.add(x, y, 108, h, name, Face::Kind(kind, pen.color), Some(Edit::Kind(kind))).selected =
                pen.kind == kind;
        }
    }
    fn order(&mut self, y: i32, words: bool) {
        let i = self.draft.selected();
        let n = self.draft.presets().len();
        let actions = [
            ("Left", i.checked_sub(1).map(Edit::Move), Some(Intent::MovePreset(false))),
            ("Right", (i + 1 < n).then_some(Edit::Move(i + 1)), Some(Intent::MovePreset(true))),
            ("Add", (n < MAX_PRESETS).then_some(Edit::Add), None),
            ("Remove", (n > 1).then_some(Edit::Remove), None),
        ];
        for (j, (label, edit, intent)) in actions.into_iter().enumerate() {
            let cell =
                self.add(12 + j as i32 * 54, y, 54, if words { 48 } else { 44 }, label, Face::Order(j, words), edit);
            cell.intent = intent;
            if edit.is_none() {
                cell.role = Role::Disabled;
            }
        }
    }
}

impl<'a> super::Panel<'a> {
    // Build the ordinary header and shelf with no inline text form. Only the
    // bank and slot read the new palette. Keep selection/lasso artwork intact.
    pub(super) fn take_pen(&mut self) -> Option<&'a Form> {
        let FormKind::Pen(draft) = &self.form?.kind else { return None };
        self.palette = Some(draft);
        self.form.take()
    }
}

impl Chrome {
    pub(super) fn pen_column(&mut self, form: &Form, paper: Rgb) {
        let FormKind::Pen(draft) = &form.kind else { return };
        self.targets.form = Some(form.target());
        self.targets.preset = form.preset_id;
        let mut visible = 0;
        for cell in &mut self.cells {
            if cell.role != Role::Pen {
                continue;
            }
            visible += 1;
            if let Some(Act::Pen(i)) = cell.action {
                cell.intent = None; // Never run the lasso's Recolour action.
                cell.action = Some(if i == draft.selected() { Act::EditPen } else { Act::Preset(Edit::Select(i)) });
            }
        }
        if self.geometry.panel.w == 0 {
            return;
        }
        Column { out: self, draft, paper, state: &form.column }.layout(visible < draft.presets().len());
    }
}

impl Column<'_> {
    fn layout(&mut self, other_pens: bool) {
        let g = self.out.geometry;
        let m = g.metrics;
        // Largest integral DIP whose far edge is inside the actual client.
        let mut h = (i64::from(g.panel.h) * 96 / i64::from(m.dpi())) as i32;
        if m.px(h.saturating_add(1)) <= g.panel.h {
            h = h.saturating_add(1);
        }
        // Dark paper: white ink contrasts more strongly than black.
        let white = super::shapes::luminance(self.paper) < (0.05_f32 * 1.05).sqrt();
        let extra = 48 * (i32::from(other_pens) + i32::from(white));
        let full = h >= 600 + extra;
        let low = h < 250;
        let header = if full {
            12
        } else if low {
            0
        } else {
            4
        };
        let fill = self.out.section_line.filter(|c| *c != super::painter::EDGE).unwrap_or(super::painter::RAISED);
        for (confirm, label, act) in [(true, "Done", Act::Confirm), (false, "Cancel", Act::Cancel)] {
            let (x, w) = match (full, confirm) {
                (true, true) => (12, 104),
                (true, false) => (124, 104),
                (false, true) => (0, 50),
                (false, false) => (50, 44),
            };
            let face = Face::Exit { confirm, fill, full, hint: self.state.hint };
            self.add(x, header, w, 44, label, face, None).action = Some(act);
        }
        let pen = self.draft.active_pen();
        let ink = Stroke::new(pen, self.paper);
        let faint = ink.color.iter().zip(self.paper).all(|(&c, p)| c.abs_diff(p) <= 32);
        if full {
            if self.state.hint {
                self.add(0, 62, 240, 18, "Done or Cancel first", Face::Hint, None);
            } else if faint {
                self.add(0, 62, 240, 18, "Ink may blend into paper", Face::Hint, None);
            }
            let sample = (h - 524 - extra).min(112);
            self.add(0, 80, 240, sample, "", Face::Sample(ink), None);
            let end = 80 + sample;
            self.width(end + 12);
            self.quick(end + 60);
            self.colours(end + 116, 200);
            self.kind(end + 334, 56);
            self.order(end + 396, true);
            if white { self.white(end + 448, false); }
            if other_pens { self.others(end + 448 + if white { 48 } else { 0 }, false); }
            return;
        }
        let mut start = if low { 48 } else { 60 };
        // Reserve stable space while adjusting a colour, including with repeated taps.
        if h - start >= 64 && (self.state.part != Part::Tools || h - start >= 156) {
            if faint { self.add(0, start, 240, 18, "Ink may blend into paper", Face::Hint, None); }
            start += 20;
        }
        let room = h - start;
        let cramped = room < 136;
        let swatch = pen.color;
        for (i, (part, label)) in
            [(Part::Thickness, "Thickness"), (Part::Colour, "Colour"), (Part::Tools, "Pen or marker")]
                .into_iter()
                .enumerate()
        {
            let selected = self.state.part == part;
            // During a resize below the minimum client, even a single 44-DIP
            // row can still be used. Repeat the active switch to turn rows.
            let row = self.state.row;
            let edit = match part {
                Part::Tools if selected && cramped => Edit::Row((row + 1) % if other_pens || white { 3 } else { 2 }),
                Part::Thickness if selected && room < 88 => Edit::Row((row + 1) % 2),
                Part::Colour if selected && self.state.fine && room < 132 && row < 2 => Edit::Row(row + 1),
                _ => Edit::Part(part),
            };
            self.add(96 + 46 * i as i32, header, 46, 44, label, Face::Switch(part, swatch), Some(edit)).selected =
                selected;
        }
        match self.state.part {
            Part::Thickness if room < 88 => {
                if self.state.row % 2 == 0 {
                    self.width(start)
                } else {
                    self.quick(start)
                }
            }
            Part::Thickness => {
                let gap = if low { 2 } else { 8 };
                let sample = (room - 88 - 2 * gap - if low { 4 } else { 0 }).min(112);
                let y = if sample >= 12 {
                    self.add(0, start, 240, sample, "", Face::Sample(ink), None);
                    start + sample + gap
                } else {
                    start
                };
                self.width(y);
                self.quick(y + 44 + gap.min(room - 88));
            }
            Part::Colour => self.colours(start, room),
            Part::Tools if cramped => match self.state.row % if other_pens || white { 3 } else { 2 } {
                0 => self.kind(start, 44),
                1 => self.order(start, false),
                _ if other_pens => self.others(start, white),
                _ => self.white(start, false),
            },
            Part::Tools => {
                let tight = room < 166 || (white && other_pens && room < 214);
                self.kind(start + if tight { 1 } else { 6 }, if tight { 44 } else { 56 });
                self.order(start + if tight { 46 } else { 70 }, !tight);
                let mut y = start + if tight { 92 } else { 122 };
                let shared = white && other_pens && room < 184;
                if white && !shared {
                    self.white(y, false);
                    y += 48;
                }
                if other_pens { self.others(y, shared); }
            }
        }
    }
    fn white(&mut self, y: i32, between_arrows: bool) {
        let (label, edit) = match white_slot(self.draft) {
            Some(i) => ("Use white pen", (i != self.draft.selected()).then_some(Edit::Select(i))),
            None => ("Add white pen", (self.draft.presets().len() < MAX_PRESETS).then_some(Edit::AddWhite)),
        };
        let (x, w) = if between_arrows { (56, 128) } else { (12, 216) };
        let cell = self.add(x, y, w, 44, label, Face::White, edit);
        if edit.is_none() { cell.role = Role::Disabled; }
    }

    fn others(&mut self, y: i32, white: bool) {
        let pen = self.draft.active_pen();
        let (i, n) = (self.draft.selected(), self.draft.presets().len());
        // In a short panel keep the arrows, sharing their row instead of shrinking the targets.
        if white {
            self.white(y, true);
        } else {
            self.add(56, y, 128, 44, format!("{} of {n}", i + 1), Face::Current(pen.kind, pen.color), None);
        }
        for (x, label, slot) in
            [(12, "Previous pen", i.checked_sub(1)), (184, "Next pen", (i + 1 < n).then_some(i + 1))]
        {
            let cell = self.add(x, y, 44, 44, label, Face::Other(x == 184), slot.map(Edit::Select));
            if slot.is_none() {
                cell.role = Role::Disabled;
            }
        }
    }
}

impl Chrome {
    // A real pen contact on the paper while editing binds to the same
    // dismissal as a tap on the active pen. It is not a painted cell, and
    // never an ink packet. Finger gestures do not use this binding.
    pub(crate) fn pen_paper(&self, x: f64, y: f64) -> Option<usize> {
        (matches!(self.targets.form, Some(super::paint::Target::Palette(_)))
            && self.geometry.canvas.contains(x, y)
            && !self.cells.first().is_some_and(|c| c.role == Role::Loss))
        .then_some(usize::MAX)
    }
    pub(crate) fn command(&self, index: usize) -> Option<Act> {
        if index == usize::MAX && matches!(self.targets.form, Some(super::paint::Target::Palette(_))) {
            return Some(Act::EditPen);
        }
        self.cells.get(index)?.action.clone()
    }
}

#[cfg(test)]
pub(super) mod tests;
