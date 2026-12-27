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
        // No tab row on a strip or in the compact browser. Export is text,
        // never a caption under an icon (those disappear on small clients).
        let tabs = Geometry::fits_lists(m, g.band.w, g.client().h);
        // On a manual strip, Show leads straight to the tab-row Export. Keep
        // the complete bank if the extra button alone would crowd it out.
        // Compare the same rounded edges as the three-command layout below;
        // the last pen may borrow the four-DIP gap after Redo, Export may not.
        let room_for_bank = g.band.w - m.px(4) - m.px(3 * 44) - m.px(88) - m.px(count * 40);
        let keep_bank = g.tab_return && (m.px(4 + 2 * 44)..m.px(96) + m.px(64)).contains(&room_for_bank);
        let export = self.position.is_some() && self.palette.is_some() && (g.strip || !tabs) && !keep_bank;
        let extra = if export { 64 } else { 0 };
        let full = g.band.h == m.px(68) && g.band.w >= m.px(tray + 464 + extra);
        let tiny = export && g.band.w < m.px(348);
        let room = if full { 48 } else if tiny { 40 } else { 44 };
        let command = if full { 56 } else { room };
        let start = if tiny { 4 + 2 * command } else { 96 };
        let right = g.band.w - m.px(if full { 8 } else { 4 });
        let mut tray_x = if full {
            // Share the rounded physical boundary with Copy, including at the breakpoint.
            ((g.band.w - m.px(tray) + 1) / 2).min(right - m.px(6 * command) - m.px(tray) - m.px(extra))
        } else {
            m.px(start)
        };
        let mut tools = tray_x + m.px(if full { 104 } else { 2 * room });
        // Preserve the full pen bank on half-screen clients when possible.
        let right_count = if full || tools + m.px(count * 40) + m.px(extra) <= right - m.px(6 * command) {
            6
        } else if g.band.w >= m.px(364 + extra) {
            3
        } else {
            1
        };
        let pen_limit = right - m.px(right_count * command) - m.px(extra);
        if export {
            // Selection changes the command, not the space available for pens.
            let action = (!self.ink_selected).then_some(Act::OpenExport);
            out.nav(Box2 { x: pen_limit, w: m.px(extra), ..g.band }, "Export", Nav::Export, action, false);
        }
        if right_count == 3 {
            // Borrow only the gap after Redo if that fits the last pen. Keep
            // the four-DIP right margin and the same tray with or without ink.
            let needed = tools + m.px(count * 40) - pen_limit;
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
        let toggle = if g.strip { ("Show", Icon::Show) } else { ("Hide", Icon::Hide) };
        let replace = self.ink_selected && visible == count && right_count == 3 && g.band.h == m.px(68);
        // In the three-command layout, only reuse Show if the whole bank is
        // at hand. Narrower clients need Show to reach their other pens.
        let mut commands = [
            (toggle.0, Act::TogglePanel, toggle.1),
            ("Paper", Act::History(History::CyclePaper), Icon::Paper),
            ("Paste", Act::PasteInk, Icon::Paste),
            ("Delete", Act::DeleteInk, Icon::Delete),
            ("Cut", Act::CutInk, Icon::Cut),
            ("Copy", Act::CopyInk, Icon::Copy),
        ]
        .into_iter()
        .skip(if replace { 3 } else { 0 });
        if self.palette.is_some() || g.strip {
            let (name, action, icon) = commands.next().unwrap();
            add(right - m.px(command), m.px(command), name, action, false, Art::Command(icon));
        }
        let Some(palette) = self.palette else {
            return false;
        };
        for (i, label, icon, direction) in
            [(0, "Undo", Icon::Undo, History::Undo), (1, "Redo", Icon::Redo, History::Redo)]
        {
            let (left, width) = if full { (8, 52) } else { (4, command) };
            let x = left + i * width;
            add(m.px(x), m.px(x + width) - m.px(x), label, Act::History(direction), false, Art::Command(icon));
        }
        // A barrel lasso can leave a selection without changing the persistent tool.
        let selecting = self.lasso.selected || self.ink_selected;
        let erasing = self.eraser.selected && !selecting;
        let lasso = Tool::Lasso(self.lasso.rectangle);
        let eraser = Tool::Eraser(self.eraser.whole);
        add(tray_x, m.px(room), "Lasso", Act::Lasso, selecting, Art::Tool(lasso.clone()));
        add(
            tray_x + m.px(room),
            m.px(room * 2) - m.px(room),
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
        for (i, (name, action, icon)) in commands.enumerate() {
            let n = 2 + i as i32;
            if n <= right_count && (n <= 3 || self.ink_selected) {
                add(
                    right - m.px(n * command),
                    m.px(n * command) - m.px((n - 1) * command),
                    name,
                    action,
                    false,
                    Art::Command(icon),
                );
            }
        }
        visible < count || right_count < 6
    }
}
