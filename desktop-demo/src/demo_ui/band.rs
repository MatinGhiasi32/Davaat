//! The toolbar and its hit map share one set of physical rectangles. No paint-time
//! queries: a tap on the slot is bound to the tool shown in that exact scene.
use super::*;
use nightink::model::Pen;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Icon {
    Undo,
    Redo,
    Copy,
    Cut,
    Delete,
    Paste,
    Paper,
    Hide,
    Show,
}

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Tool {
    Pen(Pen),
    Eraser(bool),
    Lasso(bool),
}

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Art {
    Mark(super::page_paint::Mark),
    Command(Icon),
    Tool(Tool),
    Slot(Tool),
}

impl Chrome {
    pub(super) fn add(
        &mut self,
        rect: Box2,
        text: impl Into<String>,
        role: Role,
        action: Option<Act>,
    ) -> &mut CellPaint {
        self.cells.push(CellPaint {
            rect,
            text: text.into(),
            subtitle: None,
            role,
            action,
            intent: None,
            nav: None,
            art: None,
            swatch: None,
            selected: false,
            divider_after: false,
        });
        self.cells.last_mut().unwrap()
    }
}

impl Panel<'_> {
    pub(super) fn context(&self, out: &mut Chrome, warning: bool, pager: i32, widths: &pages::Widths) {
        let g = out.geometry;
        let m = g.metrics;
        let row = if g.strip { g.band } else { Box2 { y: g.band.h, h: g.canvas.y - g.band.h, ..g.band } };
        if self.lost != 0 {
            let label = if g.band.w < m.px(520) {
                if self.lost == 1 {
                    "1 stroke not saved".into()
                } else {
                    format!("{} strokes not saved", self.lost)
                }
            } else if self.lost == 1 {
                "1 stroke was not saved. Please write it again.".into()
            } else {
                format!("{} strokes were not saved. Please write them again.", self.lost)
            };
            out.add(row, label, Role::Loss, Some(Act::Acknowledge(self.lost)));
            return;
        }
        if g.strip {
            return;
        }
        // Use the future tab row for the existing page context and status.
        let message = if self.ink_selected && self.status.is_empty() { "Tap a pen to recolour" } else { self.status };
        let row = Box2 { w: row.w - pager, ..row };
        let reserve = if row.w >= m.px(600) || !message.is_empty() { m.px(280) } else { 0 };
        if let Some(p) = self.position.filter(|_| self.palette.is_some() && row.w >= m.px(320) + reserve) {
            let mut x = m.px(16);
            let arrow = m.px(24);
            let maximum = (row.w - reserve - x - 2 * arrow - m.px(86)) / 2;
            for (name, advance) in [(&p.notebook.1, widths.path[0]), (&p.section.1, widths.path[1])] {
                let w = (advance + m.px(2)).clamp(m.px(32), maximum);
                out.nav(Box2 { x, w, ..row }, name, Nav::Chain { chip: None }, None, false);
                x += w;
                out.nav(Box2 { x, w: arrow, ..row }, "", Nav::Separator, None, false);
                x += arrow;
            }
            out.nav(
                Box2 { x, w: m.px(86), ..row },
                format!("{} of {}", p.index + 1, p.total),
                Nav::Chain { chip: None },
                None,
                false,
            );
        }
        if !message.is_empty() {
            out.add(
                Box2 { x: row.w - reserve, w: reserve - m.px(16), ..row },
                message,
                if warning { Role::Warning } else { Role::Info },
                None,
            )
            .nav = Some(Nav::Message);
        }
    }

    // Return true if the column needs overflow controls.
    pub(super) fn band(&self, out: &mut Chrome) -> bool {
        let g = out.geometry;
        if self.lost != 0 && g.strip {
            return false;
        }
        let m = g.metrics;
        let count = self.palette.map_or(0, |p| p.presets().len()) as i32;
        let tray = 104 + 44 * count + 92;
        // A single, stable Export slot next to Show/Hide. Reserve the same
        // right edge with tabs, on a strip, and while the chooser is open.
        let short = g.band.h == m.px(44);
        let full = !short && g.band.w >= m.px(tray + 464);
        let tiny = short && g.band.w < m.px(348);
        let room = if full { 48 } else if tiny { 40 } else { 44 };
        let command = if full { 56 } else { room };
        // The four minimum-size controls must each own a full rounded
        // 40 DIP even when a fractional scale rounds the shared span down.
        let start = if tiny { m.px(4) + 2 * m.px(40) } else { m.px(96) };
        let right = g.band.w - m.px(if full { 8 } else { 4 });
        let export_width = if short { 64 } else { command };
        // Numbered slots start at one on the right. Share rounded edges so
        // an odd DPI never puts a one-pixel overlap under a neighbouring hit.
        let edge = |n: i32| right - m.px(n * command + if n >= 2 { export_width - command } else { 0 });
        let slot = |n| Box2 { x: edge(n), w: edge(n - 1) - edge(n), ..g.band };
        let mut tray_x = if full {
            ((g.band.w - m.px(tray) + 1) / 2).min(edge(6) - m.px(tray))
        } else {
            start
        };
        let pair = if tiny { 2 * m.px(40) } else { m.px(2 * room) };
        let mut tools = tray_x + if full { m.px(104) } else { pair };
        // Paper yields to pens. At the smallest widths keep the second
        // pen when possible; both Paste and Paper are also in Tools.
        let bank = tools + m.px(count * 40);
        let right_count = if full || bank <= edge(6) { 6 }
            else if bank <= edge(4) { 4 }
            else if tools + m.px(count.min(2) * 40) <= edge(3) { 3 }
            else { 2 };
        let pen_limit = edge(right_count);
        if right_count == 3 {
            // Borrow only the gap after Redo if that fits the last pen.
            let needed = bank - pen_limit;
            if needed > 0 && tray_x - needed >= m.px(4 + 2 * command) {
                tray_x -= needed;
                tools -= needed;
            }
        }
        let pitch = if full || tools + m.px(count * 44) <= pen_limit { 44 } else { 40 };
        let mut visible = count;
        while visible > 0 && tools + m.px(visible * pitch) > pen_limit {
            visible -= 1;
        }
        let replace = self.ink_selected && visible == count && (3..6).contains(&right_count) && !short;
        let button = |out: &mut Chrome, n, label: &str, action, icon| {
            let cell = out.add(slot(n), label, Role::Button, Some(action));
            cell.art = Some(Art::Command(icon));
        };
        // Keep indices as well as positions stable during the three-way swap.
        if replace {
            button(out, 1, "Delete", Act::DeleteInk, Icon::Delete);
            button(out, 2, "Cut", Act::CutInk, Icon::Cut);
            button(out, 3, "Copy", Act::CopyInk, Icon::Copy);
        } else {
            if self.palette.is_some() || g.strip {
                let (name, icon) = if g.strip { ("Show", Icon::Show) } else { ("Hide", Icon::Hide) };
                button(out, 1, name, Act::TogglePanel, icon);
            }
            let enabled = self.position.is_some() && self.palette.is_some() && !self.ink_selected;
            out.nav(slot(2), "Export", Nav::Export, enabled.then_some(Act::OpenExport), false);
        }
        let Some(palette) = self.palette else { return false };
        if !replace && right_count >= 3 {
            button(out, 3, "Paste", Act::PasteInk, Icon::Paste);
        }
        if self.ink_selected && right_count == 6 {
            button(out, 4, "Delete", Act::DeleteInk, Icon::Delete);
            button(out, 5, "Cut", Act::CutInk, Icon::Cut);
            button(out, 6, "Copy", Act::CopyInk, Icon::Copy);
        } else if right_count >= 4 {
            button(out, 4, "Paper", Act::History(History::CyclePaper), Icon::Paper);
        }
        let mut add = |x, w, name: &str, action, selected, art| {
            let cell = out.add(
                Box2 { x, w, ..g.band },
                name,
                if matches!(art, Art::Tool(Tool::Pen(_))) { Role::Pen } else { Role::Button },
                Some(action),
            );
            if let (true, Some(Act::Pen(i)), Art::Tool(Tool::Pen(pen))) = (self.ink_selected, &cell.action, &art) {
                cell.intent = Some(Intent::Recolour(*i, pen.color));
            }
            cell.selected = selected;
            cell.art = Some(art);
        };
        for (i, label, icon, direction) in
            [(0, "Undo", Icon::Undo, History::Undo), (1, "Redo", Icon::Redo, History::Redo)]
        {
            let (left, width) = if full { (8, 52) } else { (4, command) };
            let x = left + i * width;
            let (x, w) = if tiny { (m.px(left) + i * m.px(width), m.px(width)) }
                else { (m.px(x), m.px(x + width) - m.px(x)) };
            add(x, w, label, Act::History(direction), false, Art::Command(icon));
        }
        // A barrel lasso can leave a selection without changing the persistent tool.
        let selecting = self.lasso.selected || self.ink_selected;
        let erasing = self.eraser.selected && !selecting;
        let lasso = Tool::Lasso(self.lasso.rectangle);
        let eraser = Tool::Eraser(self.eraser.whole);
        add(tray_x, m.px(room), "Lasso", Act::Lasso, selecting, Art::Tool(lasso.clone()));
        add(
            tray_x + m.px(room),
            pair - m.px(room),
            "Eraser",
            Act::Eraser,
            erasing,
            Art::Tool(eraser.clone()),
        );
        let first = (palette.selected() as i32 + 1 - visible).max(0);
        for i in 0..visible {
            let slot = (first + i) as usize;
            let selected = !erasing && !selecting && slot == palette.selected();
            let action = if selected { Act::EditPen } else { Act::Pen(slot) };
            let pen = palette.presets()[slot].clone();
            add(
                tools + m.px(i * pitch),
                m.px((i + 1) * pitch) - m.px(i * pitch),
                "",
                action,
                selected,
                Art::Tool(Tool::Pen(pen)),
            );
        }
        if full {
            let (tool, label, action) = if erasing {
                (eraser, if self.eraser.whole { "Whole" } else { "Part" }.into(), Act::Eraser)
            } else if selecting {
                (lasso, if self.lasso.rectangle { "Rectangle" } else { "Free" }.into(), Act::Lasso)
            } else {
                let pen = palette.active_pen();
                (Tool::Pen(pen.clone()), format!("{} mm", pen.width_mm), Act::EditPen)
            };
            let slot_x = tray_x + m.px(tray - 84);
            add(slot_x, tray_x + m.px(tray) - slot_x, &label, action, false, Art::Slot(tool));
        }
        visible < count || right_count < 6
    }
}
