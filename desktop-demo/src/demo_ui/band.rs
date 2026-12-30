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
    PageCuts,
    Paper,
    Ruler,
    Hide,
    Show,
}

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Tool {
    Pen(Pen),
    Eraser(bool),
    Lasso(bool),
    Room,
    Shape(Option<Shape>, Pen),
}

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Art {
    Mark(super::page_paint::Mark),
    Command(Icon),
    Tool(Tool),
    Slot(Tool, painter::Rgb),
    ShapeTile(Shape),
    PaperTile(Lines, bool),
    PaperField,
    PaperSpacing,
    Write(Shape, Pen, painter::Rgb),
}

impl Geometry {
    pub(super) fn overflow_shapes(self) -> bool {
        self.band.w < self.metrics.px(480)
    }

    pub(super) fn show_ruler(self) -> bool { self.band.w >= self.metrics.px(976) }

    // Reserve room for ten pens before restoring Paste, Paper and Ruler,
    // in that order. The sixth slot is only occupied during a selection.
    fn commands(self, wide: bool, count: i32) -> i32 {
        let at = |width| self.band.w >= self.metrics.px(width);
        if wide || at(1020.max(8 + (13 + count) * 44)) { 6 }
        else if at(932) { 5 }
        else if at(888) { 4 }
        else if at(584) { 3 }
        else { 2 }
    }
}

impl Chrome {
    pub(crate) fn mark_ruler(&mut self, visible: bool) {
        for cell in &mut self.cells {
            if cell.action == Some(Act::Ruler) { cell.selected = visible; }
        }
    }

    pub(super) fn add(
        &mut self,
        rect: Box2,
        text: impl Into<String>,
        role: Role,
        action: Option<Act>,
    ) -> &mut CellPaint {
        self.cells.push(CellPaint {
            hide_loss_ok: false,
            preview: None,
            rect,
            text: text.into(),
            subtitle: None,
            section_name: None,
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
            let ack = out.add(row, label, Role::Loss, Some(Act::Acknowledge(self.lost)));
            // The loss strip replaces every tool, but fresh ink remains legal
            // before OK. Keep the armed mode inside the same guarded hit.
            if g.strip {
                if let Some(shape) = self.shape {
                    ack.subtitle = Some(format!("{} active", shape.label()).into_boxed_str());
                }
            }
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
        // 5 tools, an 8-DIP gap, the pen bank, then a gap and 84-DIP readout.
        // At 1440 a 15/16-pen bank keeps its wide buttons but loses the readout.
        let bank = 248 + 44 * count;
        let tall = g.band.h > m.px(44);
        let readout = tall && g.show_ruler() && g.band.w >= m.px(bank + 92 + 464);
        let full = readout || tall && g.band.w >= m.px(1244.max(bank + 464));
        let tray = bank + if readout { 92 } else { 0 };
        let tiny = g.overflow_shapes();
        let ruler = g.show_ruler();
        let command = if full { 56 } else if tiny { 40 } else { 44 };
        let margin = if full { 8 } else { 4 };
        let right_count = g.commands(full, count);
        // Use the very same rounded edges for painting and hit testing.
        let edge = |n: i32| g.band.w - m.px(margin) - if tiny { n * m.px(40) } else { m.px(n * command) };
        let slot = |n| Box2 { x: edge(n), w: edge(n - 1) - edge(n), ..g.band };
        let tray_x = if full {
            ((g.band.w - m.px(tray) + 1) / 2).min(edge(6) - m.px(tray))
        } else { m.px(margin) + 2 * m.px(command) };
        let room = if full { 48 } else { command };
        let tool_edge = |n| if full { tray_x + m.px(n * room) } else if tiny { tray_x + n * m.px(40) } else { m.px(margin + (n + 2) * room) };
        let tools = if full { tray_x + m.px(248) } else { tool_edge(if tiny { 2 } else if ruler { 5 } else { 4 }) };
        // A single DIP budget avoids losing the last pen when separately
        // rounded left and right groups cost an extra pixel at odd DPIs.
        let mut visible = count;
        let left_count = if ruler { 7 } else { 6 };
        let fits = |n| if tiny {
            tools + n * m.px(40) <= edge(right_count)
        } else {
            m.px(8 + (left_count + right_count + n) * 44) <= g.band.w
        };
        while visible > 0 && !full && !fits(visible) { visible -= 1; }
        let pen_x = |n| {
            let x = if tiny { n * m.px(40) } else { m.px(n * 44) };
            x.min(edge(right_count) - tools)
        };
        let edit = self.ink_selected && self.palette.is_some() && right_count >= 3;
        let button = |out: &mut Chrome, n, label: &str, action, icon| {
            let cell = out.add(slot(n), label, Role::Button, Some(action));
            cell.art = Some(Art::Command(icon));
        };
        if self.palette.is_some() || g.strip {
            let (name, icon) = if g.strip { ("Show", Icon::Show) } else { ("Hide", Icon::Hide) };
            button(out, 1, name, Act::TogglePanel, icon);
        }
        if !edit || right_count >= 5 {
            let enabled = self.position.is_some() && self.palette.is_some() && !self.ink_selected;
            out.nav(slot(2), "Export", Nav::Export, enabled.then_some(Act::OpenExport), false);
        }
        let Some(palette) = self.palette else { return false };
        let spare = if edit { right_count - 3 } else { right_count.min(5) };
        if spare >= 4 || (edit && spare == 3) { button(out, 3, "Paste", Act::PasteInk, Icon::Paste); }
        if edit && right_count == 3 {
            // Never strand an overflow bank by hiding Show. Copy borrows the
            // shape slot; destructive actions stay in the right-hand group.
            button(out, 2, "Delete", Act::DeleteInk, Icon::Delete);
            button(out, 3, "Cut", Act::CutInk, Icon::Cut);
        } else if edit {
            button(out, spare + 1, "Delete", Act::DeleteInk, Icon::Delete);
            button(out, spare + 2, "Cut", Act::CutInk, Icon::Cut);
            button(out, spare + 3, "Copy", Act::CopyInk, Icon::Copy);
        } else {
            if spare == 5 { button(out, 4, "Paper", Act::Paper, Icon::Paper); }
            if spare >= 3 && self.position.is_some() {
                button(out, spare, "Page cuts", Act::PageCuts, Icon::PageCuts);
            }
        }
        // Keep a visible pen under the tip. Move only far enough to reveal a
        // hidden selection or to fill space after widening/removing pens.
        let last = (count - visible) as usize;
        let first = self.first_pen.min(last).min(palette.selected())
            .max((palette.selected() + 1).saturating_sub(visible as usize));
        out.targets.first_pen = Some(first);
        let mut add = |x, w, name: &str, action, selected, art| {
            let cell = out.add(
                Box2 { x, w, ..g.band },
                name,
                if matches!(action, Act::Pen(_)) || matches!(art, Art::Tool(Tool::Pen(_))) { Role::Pen } else { Role::Button },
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
            let (left, width) = if full { (8, 52) } else { (margin, command) };
            let x = left + i * width;
            let (x, w) = if tiny { (m.px(left) + i * m.px(width), m.px(width)) }
                else { (m.px(x), m.px(x + width) - m.px(x)) };
            add(x, w, label, Act::History(direction), false, Art::Command(icon));
        }
        // A barrel lasso can leave a selection without changing the persistent tool.
        let selecting = self.lasso.selected || self.ink_selected;
        let erasing = self.eraser.selected && !selecting;
        let inserting = self.lasso.in_room() && !self.ink_selected;
        let lasso = Tool::Lasso(self.lasso.rectangle);
        let eraser = Tool::Eraser(self.eraser.whole);
        let shape = self.shape.filter(|_| !selecting && !erasing);
        let mut tool = |i, name, action, selected, art| {
            add(tool_edge(i), tool_edge(i + 1) - tool_edge(i), name, action, selected, art);
        };
        tool(0, "Lasso", Act::Lasso, selecting && !inserting, Art::Tool(lasso.clone()));
        if !tiny { tool(1, "Insert space", Act::InsertSpace, inserting, Art::Tool(Tool::Room)); }
        tool(if tiny { 1 } else { 2 }, "Eraser", Act::Eraser, erasing, Art::Tool(eraser.clone()));
        if edit && right_count == 3 {
            tool(3, "Copy", Act::CopyInk, false, Art::Command(Icon::Copy));
        } else if !tiny {
            let icon = Tool::Shape(shape, palette.active_pen().clone());
            tool(3, "Shapes", Act::Shapes, shape.is_some(), Art::Tool(icon));
        }
        if ruler { tool(4, "Ruler", Act::Ruler, false, Art::Command(Icon::Ruler)); }
        for i in 0..visible {
            let slot = first + i as usize;
            let selected = !erasing && !selecting && slot == palette.selected();
            let action = if selected && shape.is_none() { Act::EditPen } else { Act::Pen(slot) };
            // Tiny strips borrow the active pen slot for the mode cue.
            // Its Pen(slot) hit still returns to writing, not the editor.
            let room_slot = tiny && inserting && slot == palette.selected();
            let (label, art) = if room_slot {
                ("Insert space", Art::Tool(Tool::Room))
            } else if let Some(active) = shape.filter(|_| tiny && selected) {
                ("Write", Art::Write(active, palette.active_pen().clone(), self.paper.paper))
            } else {
                ("", Art::Tool(Tool::Pen(palette.presets()[slot].clone())))
            };
            add(tools + pen_x(i), pen_x(i + 1) - pen_x(i), label, action, selected || room_slot, art);
        }
        if readout {
            let (tool, label, action) = if erasing {
                (eraser, if self.eraser.whole { "Whole" } else { "Part" }.into(), Act::Eraser)
            } else if inserting {
                (Tool::Room, "Space".into(), Act::InsertSpace)
            } else if selecting {
                (lasso, if self.lasso.rectangle { "Rectangle" } else { "Free" }.into(), Act::Lasso)
            } else if let Some(shape) = shape {
                (Tool::Shape(Some(shape), palette.active_pen().clone()), shape.label().into(), Act::OpenShapes)
            } else {
                let pen = palette.active_pen();
                (Tool::Pen(pen.clone()), format!("{} mm", pen.width_mm), Act::EditPen)
            };
            let slot_x = tray_x + m.px(tray - 84);
            add(slot_x, tray_x + m.px(tray) - slot_x, &label, action, false, Art::Slot(tool, self.paper.paper));
        }
        visible < count || !full
    }
}
