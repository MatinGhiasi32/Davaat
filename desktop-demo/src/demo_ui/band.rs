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
    Room,
    Shape(Option<Shape>, Pen),
}

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Art {
    Mark(super::page_paint::Mark),
    Command(Icon),
    Tool(Tool),
    Slot(Tool),
    ShapeTile(Shape),
    PaperTile(Lines, bool),
    PaperField,
    PaperSpacing,
    Write(Shape, Pen),
}

impl Geometry {
    pub(super) fn overflow_shapes(self) -> bool {
        let m = self.metrics;
        // Rounding eight minimum targets separately may cost a few pixels.
        if self.band.h == m.px(44) { self.band.w < m.px(348) }
        else { self.band.w < 8 * m.px(40) }
    }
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
        let tray = 152 + 44 * count + 92;
        // A single, stable Export slot next to Show/Hide. Reserve the same
        // right edge with tabs, on a strip, and while the chooser is open.
        let short = g.band.h == m.px(44);
        let full = !short && g.band.w >= m.px(tray + 464);
        let tiny = g.overflow_shapes();
        let min = m.px(40);
        // Start compact. Only widen cells when the same commands and the
        // whole pen bank still fit. Keep the 44-high Export field at 64.
        let compact_start = if tiny { m.px(4) + 4 * min } else { 5 * min };
        let compact_edge = |n| g.band.w - min * n - if short { m.px(64) - min } else { 0 }
            - if tiny { m.px(4) } else { 0 };
        let bank = compact_start + count * min;
        // Three commands replace Show during selection, so use them only
        // with every pen in view. On overflow keep Show and reserve the
        // three edits only if at least two pens still fit beside them.
        let right_count = if tiny { 2 }
            else if full || bank <= compact_edge(6) { 6 }
            else if bank <= compact_edge(4) { 4 }
            else if bank <= compact_edge(3) { 3 }
            else if compact_start + 2 * min <= compact_edge(4) { 4 }
            else { 2 };
        let roomy = !tiny && right_count >= 3 && m.px(228) + count * min
            <= g.band.w - m.px(4) - m.px(right_count * 44 + if short { 20 } else { 0 });
        let room = if full { 48 } else if roomy { 44 } else { 40 };
        let command = if full { 56 } else { room };
        let margin = if full { 8 } else if roomy || tiny { 4 } else { 0 };
        let right = g.band.w - m.px(margin);
        let export_width = if short { 64 } else { command };
        // Numbered slots start at one on the right. Share rounded edges so
        // an odd DPI never puts a one-pixel overlap under a neighbouring hit.
        let edge = |n: i32| if command == 40 {
            if n < 2 { right - n * min } else { compact_edge(n) }
        } else { right - m.px(n * command + if n >= 2 { export_width - command } else { 0 }) };
        let slot = |n| Box2 { x: edge(n), w: edge(n - 1) - edge(n), ..g.band };
        let tray_x = if full {
            ((g.band.w - m.px(tray) + 1) / 2).min(edge(6) - m.px(tray))
        } else if roomy { m.px(96) } else { m.px(margin) + 2 * min };
        let pair = if room == 40 { 2 * min } else { m.px(2 * room) };
        let tools = if full { tray_x + m.px(152) } else if roomy { m.px(228) } else { compact_start };
        let pen_limit = edge(right_count);
        let pen_x = |n| if full || roomy && tools + m.px(count * 44) <= pen_limit { m.px(n * 44) } else { n * min };
        let mut visible = count;
        while visible > 0 && tools + pen_x(visible) > pen_limit {
            visible -= 1;
        }
        let edit = self.ink_selected && self.palette.is_some() && right_count >= 3;
        let button = |out: &mut Chrome, n, label: &str, action, icon| {
            let cell = out.add(slot(n), label, Role::Button, Some(action));
            cell.art = Some(Art::Command(icon));
        };
        if !(edit && right_count == 3) && (self.palette.is_some() || g.strip) {
            let (name, icon) = if g.strip { ("Show", Icon::Show) } else { ("Hide", Icon::Hide) };
            button(out, 1, name, Act::TogglePanel, icon);
        }
        if !edit || right_count == 6 {
            let enabled = self.position.is_some() && self.palette.is_some() && !self.ink_selected;
            out.nav(slot(2), "Export", Nav::Export, enabled.then_some(Act::OpenExport), false);
            if self.palette.is_some() && right_count >= 3 {
                button(out, 3, "Paste", Act::PasteInk, Icon::Paste);
            }
        }
        let Some(palette) = self.palette else { return false };
        // Replace the leftmost three commands at their painted indices.
        if edit {
            let n = right_count - 2;
            button(out, n, "Delete", Act::DeleteInk, Icon::Delete);
            button(out, n + 1, "Cut", Act::CutInk, Icon::Cut);
            button(out, n + 2, "Copy", Act::CopyInk, Icon::Copy);
        } else if right_count >= 4 {
            button(out, 4, "Paper", Act::Paper, Icon::Paper);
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
                if matches!(art, Art::Tool(Tool::Pen(_)) | Art::Write(..)) { Role::Pen } else { Role::Button },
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
            let (x, w) = if command == 40 { (m.px(left) + i * m.px(width), m.px(width)) }
                else { (m.px(x), m.px(x + width) - m.px(x)) };
            add(x, w, label, Act::History(direction), false, Art::Command(icon));
        }
        // A barrel lasso can leave a selection without changing the persistent tool.
        let selecting = self.lasso.selected || self.ink_selected;
        let erasing = self.eraser.selected && !selecting;
        let lasso = if self.lasso.in_room() { Tool::Room } else { Tool::Lasso(self.lasso.rectangle) };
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
        let shape = self.shape.filter(|_| !selecting && !erasing);
        if !tiny {
            let icon = Tool::Shape(shape, palette.active_pen().clone());
            let x = tray_x + pair;
            let end = if full { tray_x + m.px(144) } else { tools };
            add(x, end - x, "Shapes", Act::Shapes, shape.is_some(), Art::Tool(icon));
        }
        for i in 0..visible {
            let slot = first + i as usize;
            let selected = !erasing && !selecting && slot == palette.selected();
            let action = if selected && shape.is_none() { Act::EditPen } else { Act::Pen(slot) };
            // Without a Shapes button this is the only persistent mode
            // indicator, even on a hidden strip. Keep the same Pen(slot) hit.
            let (label, art) = if let Some(active) = shape.filter(|_| tiny && selected) {
                ("Write", Art::Write(active, palette.active_pen().clone()))
            } else {
                ("", Art::Tool(Tool::Pen(palette.presets()[slot].clone())))
            };
            add(tools + pen_x(i), pen_x(i + 1) - pen_x(i), label, action, selected, art);
        }
        if full {
            let (tool, label, action) = if erasing {
                (eraser, if self.eraser.whole { "Whole" } else { "Part" }.into(), Act::Eraser)
            } else if selecting {
                (lasso, if self.lasso.in_room() { "Room" } else if self.lasso.rectangle { "Rectangle" } else { "Free" }.into(), Act::Lasso)
            } else if let Some(shape) = shape {
                (Tool::Shape(Some(shape), palette.active_pen().clone()), shape.label().into(), Act::OpenShapes)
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
