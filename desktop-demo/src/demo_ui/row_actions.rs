//! Shared inline editors, actions and move targets.
use super::pages::name;
use super::painter::Rgb;
use super::shelf::{Shelf, Tile};
use super::*;
use nightink::library::{ListRows, MAX_LIBRARY_ROWS};
use LibraryKind::{Notebook, Page, Section};

impl Chrome {
    pub(super) fn tile(&mut self, r: Box2, text: impl Into<String>, tile: Tile, action: Option<Act>, open: bool) {
        self.nav(r, text, Nav::Shelf(tile), action, open);
    }
    pub(super) fn row_back(&mut self, r: Box2, stripe: Option<Rgb>) {
        let joined = self.cells.iter().any(|c| {
            matches!(c.nav, Some(Nav::Shelf(Tile::Band(..)))) && c.rect.x == r.x && c.rect.y + c.rect.h == r.y
        });
        self.tile(r, "", Tile::Band(stripe, joined), None, false);
    }
    pub(super) fn entry(&mut self, r: Box2, row: &LibraryRow, open: bool, action: Option<Act>, dots: Option<bool>) {
        let m = self.geometry.metrics;
        let raised =
            self.cells.last().is_some_and(|c| matches!(c.nav, Some(Nav::Shelf(Tile::Band(..)))) && c.rect.y == r.y);
        let nav = match row.kind {
            Notebook => Nav::Shelf(Tile::Book(row.color, raised)),
            Section => Nav::Shelf(Tile::Section(row.color, raised)),
            Page if raised => Nav::Shelf(Tile::Page(row.level.clamp(0, 2) as i32, row.starred)),
            Page => Nav::Page { indent: row.level.clamp(0, 2) as i32, flag: row.color, starred: row.starred },
        };
        let gap = if row.kind == Page { 58 } else { 56 };
        let w = if dots.is_some() { r.w - m.px(gap) } else { r.w };
        // A browsed empty section can own the editor without becoming the
        // paper's actual section. The active stripe and bold face follow paper.
        let active = if row.kind == Section && self.targets.moving.is_none() {
            self.targets.section == Some(row.id)
        } else { open };
        self.nav(Box2 { w, ..r }, name(row), nav, action, active);
        if let Some(menu_open) = dots {
            let rect = Box2 { x: r.x + w, w: m.px(44), ..r };
            let menu = if !open { Act::ExportMenu(row.clone()) } else if row.kind == Page {
                Act::OpenPageMenu(row.clone())
            } else { Act::ShelfDots(row.clone()) };
            self.tile(rect, "", Tile::Dots(raised || open && row.kind == Page), Some(menu), menu_open);
        }
    }
    pub(super) fn editor(&mut self, area: Box2, form: &Form, color: Rgb, pages: Option<&LibrarySnapshot>) {
        let m = self.geometry.metrics;
        let delete = matches!(form.kind, FormKind::Delete(_));
        let x = area.x + m.px(if area.x == 0 { 18 } else { 12 });
        let field = Box2 { x, y: area.y + m.px(8), w: m.px(206), h: m.px(40) };
        if let FormKind::Delete(id) = form.kind {
            let mut line = |y, text| self.tile(
                Box2 { x: area.x + m.px(18), y: area.y + m.px(y), h: m.px(20), ..field },
                text, Tile::Question, None, false,
            );
            if pages.is_some_and(|s| subpages::group(s, id).is_none()) {
                line(52, "Goes to the recycle bin.");
            } else {
                line(42, "Goes to the recycle bin");
                line(62, if pages.is_some() { "with its subpages." } else { "with its contents." });
            }
        } else {
            self.tile(field, String::from_utf16_lossy(&form.text), Tile::Field(color), None, false);
        }
        let button = Box2 { y: area.y + m.px(if delete { 100 } else { 56 }), w: m.px(98), ..field };
        let (label, tile, other) =
            if delete { ("Delete", Tile::Confirm, "Keep") } else { ("Done", Tile::Done(color), "Cancel") };
        self.tile(button, label, tile, form.ready().then_some(Act::Confirm), false);
        if !form.ready() {
            self.cells.last_mut().unwrap().role = Role::Disabled;
        }
        self.tile(Box2 { x: x + m.px(104), ..button }, other, Tile::Cancel, Some(Act::Cancel), false);
    }
    pub(super) fn actions(&mut self, area: Box2, row: &LibraryRow, rows: &ListRows<'_>, allowed: bool,
                          mode: ExportMode, current: bool) {
        let m = self.geometry.metrics;
        let head = m.px(if row.kind == Notebook { 48 } else { 44 });
        let w = m.px(216);
        let card = Box2 { x: area.x + (area.w - w) / 2, w, y: area.y + head, h: area.h - head };
        self.nav(card, "", Nav::RowMenu, None, false);
        let mut r = Box2 { h: m.px(44), ..card.inset(m.px(1), m.px(1)) };
        if row.kind == Notebook && current {
            self.nav(r, "Export notebook", Nav::Menu, allowed.then_some(Act::OpenExport), false);
            r.y += r.h;
        }
        if row.kind == Page {
            let (indent, outdent) = subpages::levels(rows.snapshot, row.id);
            for (show, label, tile, act) in [
                (indent, "Make subpage", Tile::Indent, Act::Indent),
                (outdent, "Promote subpage", Tile::Outdent, Act::Outdent),
            ] {
                if show {
                    self.tile(r, label, tile, allowed.then_some(act), false);
                    r.y += r.h;
                }
            }
        }
        if row.kind != Notebook {
            let (label, next) = export::format_choice(mode);
            let w = r.w - m.px(94);
            let title = if row.kind == Page { "Export page" } else { "Export section" };
            self.tile(Box2 { w, ..r }, title, Tile::Export { compact: false }, None, false);
            self.tile(Box2 { x: r.x + w, w: r.w - w, ..r }, label, Tile::Format { compact: false },
                      allowed.then_some(Act::SetPdfMode(next)), false);
            r.y += r.h;
            if row.kind == Page {
                let w = r.w / 2;
                self.tile(Box2 { w, ..r }, "Rename", Tile::Rename(Page), allowed.then_some(Act::Rename), false);
                self.tile(Box2 { x: r.x + w, w: r.w - w, ..r }, "Move", Tile::Move(Page), allowed.then_some(Act::Move), false);
                r.y += r.h;
            }
        }
        let mut add = |title, tile, action| {
            self.tile(r, title, tile, allowed.then_some(action), false);
            r.y += r.h;
        };
        if row.kind != Page {
            add("Rename", Tile::Rename(row.kind), Act::Rename);
            add("Move", Tile::Move(row.kind), Act::Move);
        }
        if row.kind == Page {
            let w = if current { r.w / 2 } else { 0 };
            if current {
                self.tile(Box2 { w, ..r }, "Duplicate", Tile::Duplicate,
                    allowed.then_some(Act::Page(LibraryAction::Duplicate { id: row.id })), false);
            }
            self.tile(Box2 { x: r.x + w, w: r.w - w, ..r }, "Delete", Tile::Delete(Page), allowed.then_some(Act::Delete), false);
            return;
        }
        add("Delete", Tile::Delete(row.kind), Act::Delete);
    }
    pub(super) fn note(&mut self, area: Box2, source: &LibraryRow, empty: bool) {
        let m = self.geometry.metrics;
        let r = Box2 { x: area.x + m.px(8), y: area.y + m.px(8), w: area.w - m.px(16), h: m.px(60) };
        self.tile(r, format!("Moving “{}”", name(source)), Tile::Moving { empty }, None, false);
        self.tile(Box2 { x: r.x + r.w - m.px(46), w: m.px(44), ..r }, "", Tile::Cross, Some(Act::Cancel), false);
    }
    pub(super) fn target(&mut self, r: Box2, row: Option<&LibraryRow>, parent: Option<Id>,
                         kind: LibraryKind, color: Rgb, empty: bool) {
        // Placement changes the action and adds a line, not the row's picture.
        self.tile(r, "", Tile::Line(color, kind), None, false);
        if let Some(item) = row {
            self.entry(r, item, false, Some(Act::Put(parent, Placement::Before(item.id))), None);
        } else {
            self.tile(r, if empty { "Here" } else { "Here, at the end" }, Tile::End(kind), Some(Act::Put(parent, Placement::End)), false);
        }
    }
}

pub(super) fn extent(m: Metrics, kind: LibraryKind, picked: bool, form: Option<&Form>) -> i32 {
    let h = if kind == Notebook { 48 } else { 44 };
    if !picked {
        return m.px(h);
    }
    match form {
        Some(Form { kind: FormKind::Delete(_), .. }) => m.px(152),
        Some(_) => m.px(104),
        None => m.px(h) + 2 * m.px(1) + m.px(44) * if kind == Page { 5 } else { 4 },
    }
}

// Fit whole rows, including a possible in-row editor. If a gesture expands a
// row near the bottom, slide only enough to keep it and both choices on screen.
pub(super) fn visible(
    heights: &[i32],
    limit: i32,
    pager: i32,
    first: Option<usize>,
    focus: usize,
    earlier: bool,
    later: bool,
) -> std::ops::Range<usize> {
    let mut start = first.filter(|i| *i < heights.len()).unwrap_or(0);
    loop {
        let mut y = if earlier || start > 0 { pager } else { 0 };
        let mut end = start;
        while end < heights.len()
            && y + heights[end] + if later || end + 1 < heights.len() { pager } else { 0 } <= limit
        {
            y += heights[end];
            end += 1;
        }
        if first.is_some() || end > focus || start >= focus || end == heights.len() {
            return start..end;
        }
        start += 1;
    }
}

impl Panel<'_> {
    pub(super) fn new_page_field(&self, out: &mut Chrome, form: &Form, section: &LibraryRow) {
        let col = out.geometry.panel;
        let m = out.geometry.metrics;
        let color = section.color;
        let heading = Box2 { x: col.x + m.px(18), w: col.w - m.px(30), h: m.px(52), ..col };
        out.nav(heading, name(section), Nav::EmptySection(color), None, false);
        let block = Box2 { y: col.y + heading.h, h: m.px(104), ..col };
        out.row_back(block, Some(color));
        out.editor(block, form, color, None);
    }
    pub(super) fn page_mode(
        &self,
        out: &mut Chrome,
        pages: &ListRows<'_>,
        shelf: &Shelf,
        color: Rgb,
        first: Option<usize>,
        destination: Option<pages::Destination<'_>>,
    ) {
        let col = out.geometry.panel;
        let m = out.geometry.metrics;
        let source = shelf.moving.as_ref().filter(|r| r.kind == Page);
        let picked = shelf.picked.as_ref().filter(|r| r.kind == Page);
        if source.is_none() {
            out.page_buttons(pages.snapshot, pages.snapshot.page.map(|_| Act::Page(LibraryAction::NewPage)));
        }
        if let Some(to) = destination {
            out.tile(
                Box2 { y: col.y + m.px(72), h: m.px(36), ..col },
                name(to.row),
                Tile::Destination(to.section_number, to.row.color),
                None,
                false,
            );
        }
        // Preserve both pagers and the full menu on short, fractional-DPI clients.
        let top = if source.is_some() { m.px(112) } else {
            m.px(68).min(col.h - extent(m, Page, true, None) - 2 * m.px(44))
        };
        let mut row = Box2 { y: col.y + top, h: m.px(44), ..col };
        let s = pages.snapshot;
        let mut entries = Vec::new();
        let mut heights = Vec::new();
        let mut focus = 0;
        for r in &s.rows {
            if source.is_some_and(|src| !s.is_move_anchor(src.id, pages.parent, r.id)) {
                continue;
            }
            let active = picked == Some(r);
            if active {
                focus = entries.len();
            }
            entries.push(Some(r));
            let mut height = extent(m, Page, active, self.form);
            if active && self.form.is_none() {
                let (indent, outdent) = subpages::levels(s, r.id);
                height -= (i32::from(!indent) + i32::from(!outdent)) * m.px(44);
                if self.receipt_row == Some(r.id) { height = height.max(m.px(172)); }
            }
            heights.push(height);
        }
        let empty = entries.is_empty() && pages.offset == 0 && s.next_offset.is_none() && !s.truncated;
        if let Some(src) = source {
            out.note(col, src, empty);
            entries.push(None);
            heights.push(row.h);
        }
        let base = pages.offset;
        let range = visible(
            &heights,
            col.h - top,
            row.h,
            first.map(|i| i.saturating_sub(base)),
            focus,
            base > 0,
            s.next_offset.is_some(),
        );
        if range.start > 0 || base > 0 {
            let offset = if range.start > 0 { base } else { base.saturating_sub(MAX_LIBRARY_ROWS) };
            let start = if range.start > 0 { base + range.start.saturating_sub(range.len().max(1)) } else { offset };
            out.nav(
                row,
                "Earlier pages",
                Nav::Earlier,
                Some(Act::PagePart(Part::Pages { offset, first: start })),
                false,
            );
            row.y += row.h;
        }
        for i in range.clone() {
            let area = Box2 { h: heights[i], ..row };
            if let Some(to) = destination {
                let group = entries[i].and_then(|r| subpages::group(s, r.id));
                let mut target = row;
                if let Some(g) = group {
                    target.w -= m.px(98);
                    let (count, nav, _) = subpages::fold(g, base + range.start, false);
                    out.nav(Box2 { x: row.x + target.w, w: m.px(40), ..row }, count, nav, None, false);
                }
                out.target(target, entries[i], pages.parent, Page, to.row.color, empty);
            } else if let Some(r) = entries[i] {
                let open = s.page == Some(r.id);
                // Both rows share the raised background and joined corners.
                // Only the open paper carries the section colour, never the page colour.
                if open || Some(r) == picked {
                    out.row_back(area, open.then_some(color));
                }
                let w = row.w - m.px(58);
                let star = Some(r) == picked && self.form.is_none();
                let title = if star {
                    let x = w - m.px(44);
                    let toggle = Act::Star { id: r.id, starred: !r.starred };
                    out.tile(Box2 { x: row.x + x, w: w - x, ..row }, "", Tile::Star(r.starred),
                        (!self.ink_selected).then_some(toggle), false);
                    x
                } else if self.form.is_none() {
                    out.fold_arrow(row, w, s, r.id, open || Some(r) == picked, base + range.start)
                } else { w };
                if Some(r) == picked {
                    if self.form.is_none_or(|f| matches!(f.kind, FormKind::Delete(_))) {
                        let title = if self.form.is_none() { title } else { row.w };
                        out.tile(Box2 { w: title, ..row }, name(r), Tile::Page(r.level.clamp(0, 2) as i32, !star && r.starred), None, open);
                        if self.form.is_none() {
                            out.nav(
                                Box2 { x: row.x + w, w: m.px(44), ..row },
                                "",
                                Nav::Dots,
                                Some(if open { Act::OpenPageMenu(r.clone()) } else { Act::ExportMenu(r.clone()) }),
                                true,
                            );
                        }
                    }
                    if let Some(form) = self.form {
                        out.editor(area, form, color, Some(s));
                    } else {
                        out.actions(area, r, pages, !self.ink_selected, self.pdf_mode, open);
                    }
                } else {
                    let nav = if open { Nav::Shelf(Tile::Page(r.level.clamp(0, 2) as i32, r.starred)) }
                        else { Nav::Page { indent: r.level.clamp(0, 2) as i32, flag: color, starred: r.starred } };
                    out.nav(Box2 { w: title, ..row }, name(r), nav, Some(Act::Page(LibraryAction::SelectPage { id: r.id })), open);
                    let menu = if open { Act::OpenPageMenu(r.clone()) } else { Act::ExportMenu(r.clone()) };
                    out.tile(Box2 { x: row.x + w, w: m.px(44), ..row }, "", Tile::Dots(open), Some(menu), false);
                }
            }
            row.y += area.h;
        }
        if range.end < entries.len() || s.next_offset.is_some() {
            let local = range.end < entries.len();
            let offset = if local { base } else { s.next_offset.unwrap() };
            out.nav(
                row,
                "More pages",
                Nav::Later,
                Some(Act::PagePart(Part::Pages { offset, first: if local { base + range.end } else { offset } })),
                false,
            );
        }
    }
}
