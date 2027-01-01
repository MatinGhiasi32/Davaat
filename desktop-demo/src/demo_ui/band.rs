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
    Laser(LaserStyle),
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
    CutDot(painter::Rgb),
    Tool(Tool),
    Slot(Tool, painter::Rgb),
    ShapeTile(Shape),
    PaperTile(Lines, bool),
    PaperField,
    Format(super::format::Paint),
    LaserSample(LaserStyle, painter::Rgb),
    LaserDot(painter::Rgb, u8),
    Write(Shape, Pen, painter::Rgb),
}

impl Geometry {
    pub(super) fn overflow_shapes(self) -> bool {
        self.band.w < self.metrics.px(640)
    }

    pub(super) fn show_ruler(self) -> bool { self.band.w >= self.metrics.px(1064) }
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
            hide_loss_ok: false, clip: None,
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
        let row = if g.strip { g.band } else { Box2 { y: g.band.h, h: g.panel.y - g.band.h, ..g.band } };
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
        let paste = at(900);
        let fixed_laser = at(900);
        let cuts = at(700);
        let full = g.band.h > m.px(44) && ruler && at(820 + count * 44);
        let readout = full && at(912 + count * 44);
        let margin = if full { 8 } else { 4 };
        let gap = if full { 16 } else if paste { 8 } else if tabs { 4 } else { 0 };
        let command = if full { 56 } else { 44 };
        let tool = if full { 48 } else { 44 };
        // Both runs use DIP offsets from their own edge, leaving only the
        // space immediately before Shapes free to grow with the window.
        let right = |offset, width| {
            let x = g.band.w - m.px(margin + offset + width);
            Box2 { x, w: g.band.w - m.px(margin + offset) - x, ..g.band }
        };
        if self.palette.is_some() || g.strip {
            let (name, icon) = if g.strip { ("Show", Icon::Show) } else { ("Hide", Icon::Hide) };
            out.add(right(0, command), name, Role::Button, Some(Act::TogglePanel)).art = Some(Art::Command(icon));
        }
        let Some(palette) = self.palette else { return false };
        let mut left = margin;
        let next = |left: &mut i32, width, space| {
            *left += space;
            let x = m.px(*left);
            *left += width;
            Box2 { x, w: m.px(*left) - x, ..g.band }
        };
        if tabs {
            for (name, tab) in [("Draw", Tab::Draw), ("Page", Tab::Page)] {
                let c = out.add(next(&mut left, command, 0), name, Role::Quiet, Some(Act::Toolbar(tab)));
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
            let cell = out.add(next(&mut left, if full { 52 } else { 44 }, if direction == History::Undo { gap } else { 0 }), label, Role::Button, Some(Act::History(direction)));
            cell.art = Some(Art::Command(icon));
        }
        if tabs && self.toolbar == Tab::Page {
            self.page_buttons(out, left + if full { 8 } else { 0 }, right(command, command));
            return !full;
        }
        let mut end = command;
        // Share the same combined budget: one word needs less room than two.
        if paste {
            out.add(right(end, tool), "Paste", Role::Button, Some(Act::PasteInk)).art = Some(Art::Command(Icon::Paste));
            end += tool;
        }
        if cuts {
            let enabled = self.position.is_some();
            let cell = out.add(right(end, command), "Page cuts", if enabled { Role::Button } else { Role::Disabled },
                enabled.then_some(Act::PageCuts));
            cell.art = Some(Art::Command(Icon::PageCuts));
            end += command;
            end += gap;
        }
        if ruler {
            out.add(right(end, tool), "Ruler", Role::Button, Some(Act::Ruler)).art = Some(Art::Command(Icon::Ruler));
            end += tool;
        }
        let mut add = |rect, name: &str, action, selected, art| {
            let cell = out.add(
                rect,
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
        let laser = self.laser_selected;
        let selecting = !laser && (self.lasso.selected || self.ink_selected);
        let erasing = self.eraser.selected && !selecting && !laser;
        let inserting = selecting && self.lasso.in_room() && !self.ink_selected;
        let lasso = Tool::Lasso(self.lasso.rectangle);
        let eraser = Tool::Eraser(self.eraser.whole);
        let shape = self.shape.filter(|_| !selecting && !erasing && !laser);
        add(next(&mut left, tool, gap), "Lasso", Act::Lasso, selecting && !inserting && !self.lasso.rectangle, Art::Tool(Tool::Lasso(false)));
        add(next(&mut left, tool, 0), "Select", Act::SelectRectangle, selecting && !inserting && self.lasso.rectangle, Art::Tool(Tool::Lasso(true)));
        if !tiny { add(next(&mut left, tool, 0), "Insert space", Act::InsertSpace, inserting, Art::Tool(Tool::Room)); }
        add(next(&mut left, tool, gap), "Eraser", Act::Eraser, erasing, Art::Tool(eraser.clone()));
        if !tiny {
            let icon = Tool::Shape(shape, palette.active_pen().clone());
            add(right(end, tool), "Shapes", Act::Shapes, shape.is_some(), Art::Tool(icon));
            end += tool;
        }

        // Sort indices, never the palette: hits and recolours still refer to
        // the original preset. Keep the viewport steady on any visible tap.
        let mut order: Vec<_> = (0..count as usize).collect();
        let marker = |i: usize| palette.presets()[i].kind == PenKind::Highlighter;
        order.sort_by_key(|&i| marker(i));
        let active = order.iter().position(|&i| i == palette.selected()).unwrap();
        // Reserve the separator across a scrolling viewport, but never
        // compress a single-kind bank for an absent separator.
        let mixed = !marker(order[0]) && marker(order[order.len() - 1]);
        let marker_gap = if !mixed || !tabs { 0 } else if full { 8 } else { 4 };
        let fixed = left + marker_gap + gap + end + margin;
        let slots = count + i32::from(fixed_laser);
        let pitch = if !tabs || full || at(fixed + slots * 44) { 44 } else { 40 };
        let mut visible = slots;
        while !full && visible > 1 && !at(fixed + visible * pitch) { visible -= 1; }
        // At fractional DPI two independently rounded edges can leave a
        // 40-DIP hit one pixel short. Budget the minimum in physical pixels,
        // borrowing first from the spare space ahead of Shapes.
        let mut x = m.px(left);
        if pitch == 40 {
            let stop = g.band.w - m.px(end + margin);
            while visible > 1 && x + m.px(marker_gap) + visible * m.px(40) > stop { visible -= 1; }
        }
        let mut slot_rect = |space| {
            if pitch != 40 { return next(&mut left, pitch, space); }
            x += m.px(space);
            let r = Box2 { x, w: m.px(40), ..g.band };
            x += r.w;
            r
        };
        let visible = (visible - i32::from(fixed_laser)) as usize;
        let last = order.len() - visible;
        let first = self.first_pen.min(last).min(active).max((active + 1).saturating_sub(visible));
        // Below 900 the laser borrows the last visible slot; do not scroll
        // the other pens to make room for a now-inactive pen.
        let visible = visible - usize::from(laser && !fixed_laser);
        let split = |i: usize| i > 0 && marker(order[first + i]) && !marker(order[first + i - 1]);
        for (i, &slot) in order[first..first + visible].iter().enumerate() {
            let selected = !erasing && !selecting && !laser && slot == palette.selected();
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
            add(slot_rect(if split(i) { marker_gap } else { 0 }), label, action, selected || room_slot, art);
        }
        if fixed_laser || laser {
            let space = if full { 8 } else if !fixed_laser && split(visible) { marker_gap } else { 0 };
            add(slot_rect(space), "Laser pointer", if laser { Act::EditLaser } else { Act::Laser },
                laser, Art::Tool(Tool::Laser(self.laser)));
        }
        out.targets.first_pen = Some(first);
        if readout {
            let (tool, label, action) = if laser {
                (Tool::Laser(self.laser), "Laser".into(), Some(Act::EditLaser))
            } else if erasing {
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
            out.add(next(&mut left, 84, 8), label, Role::Button, action).art = Some(Art::Slot(tool, self.paper.paper));
        }
        visible < order.len() || !paste
    }
}
