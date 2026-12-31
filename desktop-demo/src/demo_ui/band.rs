//! The toolbar and its hit map share one set of physical rectangles. No paint-time
//! queries: a tap on the slot is bound to the tool shown in that exact scene.
use super::*;
use nightink::model::Pen;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Icon {
    Undo,
    Redo,
    Delete,
    Paste,
    PageCuts,
    Picture,
    Camera,
    TextBox,
    AddPhoto,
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
        self.band.w < self.metrics.px(640)
    }

    pub(super) fn show_ruler(self) -> bool { self.band.w >= self.metrics.px(976) }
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
        let message = self.status;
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
        // A single DIP budget keeps the bank stable through both a selection
        // and a tab switch. Round each shared edge just once, including at 125%.
        let at = |width| g.band.w >= m.px(width);
        let tabs = at(480);
        let tiny = g.overflow_shapes();
        let ruler = g.show_ruler();
        let paste = at(932);
        let full = g.band.h > m.px(44) && ruler && at(664 + count * 44);
        let readout = full && at(756 + count * 44);
        let margin = if full { 8 } else { 4 };
        let command = if full { 56 } else { 44 };
        let edge = |n: i32| g.band.w - m.px(margin + n * command);
        let slot = |n| Box2 { x: edge(n), w: edge(n - 1) - edge(n), ..g.band };
        if self.palette.is_some() || g.strip {
            let (name, icon) = if g.strip { ("Show", Icon::Show) } else { ("Hide", Icon::Hide) };
            out.add(slot(1), name, Role::Button, Some(Act::TogglePanel)).art = Some(Art::Command(icon));
        }
        let Some(palette) = self.palette else { return false };
        let mut left = margin;
        let mut next = |width| {
            let x = m.px(left);
            left += width;
            Box2 { x, w: m.px(left) - x, ..g.band }
        };
        if tabs {
            for (name, tab) in [("Draw", Tab::Draw), ("Page", Tab::Page)] {
                let c = out.add(next(command), name, Role::Quiet, Some(Act::Toolbar(tab)));
                c.selected = self.toolbar == tab;
                // A passive workspace hold keeps the toolbar's artwork, but
                // never its actions. Bind the outer corner to the same scene.
                c.art = Some(Art::Mark(page_paint::Mark::Corner {
                    right: tab == Tab::Page, bottom: false,
                    inside: if c.selected { painter::PRESS } else { painter::RAISED }, outside: painter::CHROME,
                }));
            }
        }
        for (label, icon, direction) in [("Undo", Icon::Undo, History::Undo), ("Redo", Icon::Redo, History::Redo)] {
            let cell = out.add(next(if full { 52 } else { 44 }), label, Role::Button, Some(Act::History(direction)));
            cell.art = Some(Art::Command(icon));
        }
        if tabs && self.toolbar == Tab::Page {
            self.page_buttons(out, left + if full { 8 } else { 0 }, slot(2));
            return !full;
        }
        if paste {
            out.add(slot(2), "Paste", Role::Button, Some(Act::PasteInk)).art = Some(Art::Command(Icon::Paste));
        }
        let right_count = if paste { 2 } else { 1 };
        let tray = 296 + count * 44 + if readout { 92 } else { 0 };
        let tray_x = if full {
            ((g.band.w - m.px(tray)) / 2).clamp(m.px(left), edge(2) - m.px(tray))
        } else { m.px(left) };
        let tool_edge = |n| if full { tray_x + m.px(n * 48) } else { m.px(left + n * 44) };
        let slots = if tiny { 3 } else if ruler { 6 } else { 5 };
        let tools = if full { tray_x + m.px(296) } else { tool_edge(slots) };
        let mut visible = count;
        while !full && !at(left + (slots + right_count + visible) * 44 + margin) { visible -= 1; }
        let pen_x = |n| m.px(n * 44).min(edge(right_count) - tools);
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
        tool(0, "Lasso", Act::Lasso, selecting && !inserting && !self.lasso.rectangle, Art::Tool(Tool::Lasso(false)));
        tool(1, "Select", Act::SelectRectangle, selecting && !inserting && self.lasso.rectangle, Art::Tool(Tool::Lasso(true)));
        if !tiny { tool(2, "Insert space", Act::InsertSpace, inserting, Art::Tool(Tool::Room)); }
        tool(if tiny { 2 } else { 3 }, "Eraser", Act::Eraser, erasing, Art::Tool(eraser.clone()));
        if !tiny {
            let icon = Tool::Shape(shape, palette.active_pen().clone());
            tool(4, "Shapes", Act::Shapes, shape.is_some(), Art::Tool(icon));
        }
        if ruler { tool(5, "Ruler", Act::Ruler, false, Art::Command(Icon::Ruler)); }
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
                (eraser, if self.eraser.whole { "Whole" } else { "Part" }.into(), Some(Act::Eraser))
            } else if inserting {
                (Tool::Room, "Space".into(), Some(Act::InsertSpace))
            } else if selecting {
                (lasso, if self.lasso.rectangle { "Rectangle" } else { "Lasso" }.into(), None)
            } else if let Some(shape) = shape {
                (Tool::Shape(Some(shape), palette.active_pen().clone()), shape.label().into(), Some(Act::OpenShapes))
            } else {
                let pen = palette.active_pen();
                (Tool::Pen(pen.clone()), format!("{} mm", pen.width_mm), Some(Act::EditPen))
            };
            let slot_x = tray_x + m.px(tray - 84);
            let rect = Box2 { x: slot_x, w: tray_x + m.px(tray) - slot_x, ..g.band };
            out.add(rect, label, Role::Button, action).art = Some(Art::Slot(tool, self.paper.paper));
        }
        visible < count || !full
    }
}
