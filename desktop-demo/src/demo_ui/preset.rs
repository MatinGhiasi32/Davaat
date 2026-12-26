//! All editor taps change a private draft. In particular, picking a slot here must never
//! dispatch the browser's Pen action, which can recolour a lasso selection.
use super::{Act, Form, FormKind, Role, Row, Swatch, BUTTON_H};
use nightink::defaults::{PAGE, PENS};
use nightink::demo_presets::{PenPalette, MAX_PRESETS, MAX_WIDTH_MM, MIN_WIDTH_MM};
use nightink::model::{hex, PenKind, HIGHLIGHT_ALPHA};

const WIDTHS: &[f32] = &[
    MIN_WIDTH_MM, 0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.5, 0.6, 0.7, 0.85, 1.0, 1.25, 1.5,
    2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 15.0, 20.0, 25.0, 30.0, 40.0, MAX_WIDTH_MM,
];
const EXTRA: [[u8; 3]; 15] = [
    [255, 255, 255], [189, 193, 200], [112, 118, 128],
    [255, 139, 94], [255, 186, 49], [204, 247, 91], [104, 239, 177], [52, 225, 225], [95, 169, 255],
    [255, 189, 203], [225, 179, 255], [168, 130, 255], [131, 135, 255], [83, 200, 190], [204, 157, 117],
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Edit {
    Colour([u8; 3]), Width(f32), Kind(PenKind), Select(usize), Add, Remove, Move(usize),
}
impl Edit {
    pub(crate) fn apply(self, form: &mut Form) {
        let FormKind::Pen(draft) = &mut form.kind else { return };
        let mut pens = draft.presets().to_vec();
        let mut i = draft.selected();
        match self {
            Self::Colour(c) => pens[i].color = c,
            Self::Width(mm) => pens[i].width_mm = mm,
            Self::Kind(kind) => pens[i].kind = kind,
            Self::Select(slot) => i = slot,
            Self::Add if pens.len() < MAX_PRESETS => { pens.insert(i + 1, pens[i].clone()); i += 1; }
            Self::Remove if pens.len() > 1 => { pens.remove(i); i = i.min(pens.len() - 1); }
            Self::Move(to) if to < pens.len() => { pens.swap(i, to); i = to; }
            _ => return,
        }
        if let Some(next) = PenPalette::new(pens, i) { *draft = next; }
    }
}

impl Row {
    fn tile(&mut self, x: i32, width: i32, color: [u8; 3], text: &str, action: Option<Edit>, selected: bool) {
        let tile = self.label(x, x + width, text, Role::Tile);
        tile.action = action.map(Act::Preset);
        tile.selected = selected;
        tile.swatch = Some(Swatch::Tile(color));
    }
}

pub(super) fn rows(header: &mut Row, draft: &PenPalette) -> Vec<Row> {
    let pen = draft.active_pen();
    let i = draft.selected();
    let n = draft.presets().len();
    let marker = pen.kind == PenKind::Highlighter;

    // Pin the preview and both exits even when the panel fits only one body row.
    let preview = if marker {
        let a = (HIGHLIGHT_ALPHA * 100.0).round() as u16;
        std::array::from_fn(|k| ((u16::from(pen.color[k]) * a + u16::from(PAGE[k]) * (100 - a) + 50) / 100) as u8)
    } else { pen.color };
    header.tile(8, 102, preview, &format!("{}{}/{n}", if marker { "H" } else { "P" }, i + 1), None, false);
    header.label(116, 230, format!("#{}", hex(pen.color)), Role::Info);
    header.put(236, 316, "Done", Some(Act::Confirm));
    header.put(322, 416, "Cancel", Some(Act::Cancel));

    let mut kind = Row::new(BUTTON_H);
    kind.put(8, 208, "Pen", Some(Act::Preset(Edit::Kind(PenKind::Pen)))).selected = !marker;
    kind.put(214, 416, "Highlighter", Some(Act::Preset(Edit::Kind(PenKind::Highlighter)))).selected = marker;
    let mut width = Row::new(BUTTON_H);
    // A custom width from an older build stays exact until a width button is tapped.
    let smaller = WIDTHS.iter().copied().rev().find(|&v| v < pen.width_mm);
    let larger = WIDTHS.iter().copied().find(|&v| v > pen.width_mm);
    width.put(8, 78, "−", smaller.map(|v| Act::Preset(Edit::Width(v))));
    width.label(84, 340, format!("Width: {} mm", pen.width_mm), Role::Info);
    width.put(346, 416, "+", larger.map(|v| Act::Preset(Edit::Width(v))));
    let mut rows = vec![kind, width];

    let colours: Vec<_> = PENS.iter().map(|p| p.color).chain(EXTRA).collect();
    for group in colours.chunks(6) {
        let mut row = Row::new(BUTTON_H);
        for (col, &c) in group.iter().enumerate() {
            row.tile(8 + col as i32 * 69, 63, c, if c == pen.color { "✓" } else { "" }, Some(Edit::Colour(c)), c == pen.color);
        }
        rows.push(row);
    }
    for (k, name) in ["R", "G", "B"].into_iter().enumerate() {
        let mut row = Row::new(BUTTON_H);
        row.label(8, 98, format!("{name} {}", pen.color[k]), Role::Info);
        for (x, delta) in [(104, -16), (183, -1), (262, 1), (341, 16)] {
            let mut c = pen.color;
            c[k] = c[k].saturating_add_signed(delta);
            row.put(x, x + 75, format!("{delta:+}"), (c != pen.color).then_some(Act::Preset(Edit::Colour(c))));
        }
        rows.push(row);
    }

    let mut slots = Row::new(BUTTON_H);
    slots.put(8, 76, "Add", (n < MAX_PRESETS).then_some(Act::Preset(Edit::Add)));
    slots.put(82, 178, "Remove", (n > 1).then_some(Act::Preset(Edit::Remove)));
    slots.put(184, 294, "Move left", i.checked_sub(1).map(|j| Act::Preset(Edit::Move(j))));
    slots.put(300, 416, "Move right", (i + 1 < n).then_some(Act::Preset(Edit::Move(i + 1))));
    rows.push(slots);
    for (group, pens) in draft.presets().chunks(6).enumerate() {
        let mut row = Row::new(BUTTON_H);
        for (col, p) in pens.iter().enumerate() {
            let slot = group * 6 + col;
            let kind = if p.kind == PenKind::Highlighter { "H" } else { "" };
            let label = format!("{kind}{}", slot + 1);
            row.tile(8 + col as i32 * 69, 63, p.color, &label, Some(Edit::Select(slot)), slot == i);
        }
        rows.push(row);
    }
    rows
}
