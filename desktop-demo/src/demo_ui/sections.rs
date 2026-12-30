//! Editing a section tab does not navigate the shelf. Only the owner can
//! create its first page, and only the exact accepted row can be changed.
use super::browser::Browser;
use super::shelf::Tile;
use super::*;
use nightink::demo_bridge::LibraryResult;
use nightink::library::{COLORS, MAX_LIBRARY_ROWS};
use LibraryKind::{Notebook, Section};

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Name,
    Color(painter::Rgb),
    SaveThenMore,
    More,
    Delete,
    Move(usize),
}

pub(super) struct Tab {
    id: Id,
    book: Id,
    color: painter::Rgb,
    mode: Mode,
}

impl Browser {
    pub(crate) fn editing_tab(&self) -> bool { self.tab.is_some() }
    pub(crate) fn tab_enter(&self, scene: &Chrome) -> Option<usize> {
        let id = self.tab_row()?.id;
        if self.form.is_none() || scene.targets.scope != self.scope || scene.targets.form != Some(paint::Target::Rename(id)) {
            return None;
        }
        scene.cells.iter().position(|c| c.action == Some(Act::Confirm))
    }
    pub(super) fn tab_menu(&self, id: Id) -> bool {
        self.tab.as_ref().is_some_and(|t| t.id == id && t.mode == Mode::More)
    }

    fn start_tab(&mut self, id: Id, book: Id, color: painter::Rgb, text: &str) {
        self.shelf.close_row();
        self.leave_receipt();
        let mut form = Form::new(FormKind::Rename(id), text);
        form.marked = true;
        self.form = Some(form);
        self.tab = Some(Tab { id, book, color, mode: Mode::Name });
    }

    pub(super) fn edit_created_tab(&mut self, id: Id) {
        if let Some(p) = self.position.as_ref().filter(|p| p.section.0 == id) {
            let (book, name) = (p.notebook.0, p.section.1.clone());
            self.start_tab(id, book, self.shelf.active_color.unwrap_or(COLORS[0]), &name);
        }
    }

    fn end_tab(&mut self) {
        self.tab = None;
        self.leave_form();
        self.shelf.picked = None;
    }

    pub(super) fn tab_row(&self) -> Option<&LibraryRow> {
        let tab = self.tab.as_ref()?;
        let rows = self.lists.rows(Section)?;
        if rows.parent != Some(tab.book) || self.book() != rows.parent { return None; }
        rows.snapshot.rows.iter().find(|r| r.id == tab.id && r.kind == Section && r.parent == rows.parent && r.deleted.is_none())
    }

    fn show_more(&mut self) {
        self.leave_form();
        self.tab.as_mut().unwrap().mode = Mode::More;
    }

    // Called after following the new owner revision. Re-seek a non-current
    // tab too (including one in another notebook or a later window).
    pub(super) fn finish_tab(&mut self, result: &LibraryResult, switching: bool) -> bool {
        let Some(tab) = self.tab.as_mut() else { return false };
        if !matches!(result, LibraryResult::Action(Ok(_))) {
            if self.form.is_some() { tab.mode = Mode::Name; }
            return true;
        }
        let (id, book) = (tab.id, tab.book);
        match tab.mode {
            Mode::Name if !switching => self.end_tab(),
            Mode::Color(c) => {
                tab.color = c;
                tab.mode = Mode::Name;
            }
            Mode::SaveThenMore => {
                tab.mode = Mode::More;
                self.leave_form();
            }
            _ => { self.end_tab(); return false; }
        }
        if self.book() != Some(book) {
            self.shelf.book = Some(book);
            self.lists.reveal(Notebook, book);
            self.lists.show_notebook(book);
        }
        self.lists.reveal(Section, id);
        true
    }

    pub(super) fn tab_action(&mut self, action: Act) -> Option<LibraryAction> {
        if self.action_pending { return None; }
        if let Act::EditSection(row) = action {
            let rows = self.lists.rows(Section)?;
            if self.tab.is_none() && self.form.is_none() && self.normal() && !self.chooser_open()
                && !self.shelf.tools && self.shelf.moving.is_none() && !self.trash
                && row.kind == Section && row.deleted.is_none() && row.parent == self.book()
                && row.parent == rows.parent && rows.snapshot.rows.contains(&row)
            {
                self.start_tab(row.id, row.parent?, row.color, &row.name);
            }
            return None;
        }
        if action == Act::Cancel {
            if let Some(Tab { book, mode: Mode::Move(_), .. }) = &self.tab {
                self.lists.reveal(Notebook, *book);
            }
            self.end_tab();
            return None;
        }
        let row = self.tab_row()?.clone();
        let id = row.id;
        let switch = if let Act::Section(to, preferred) = action {
            if pages::Lists::from_owner(&self.lists).section(to, false) != action
                || !self.lists.rows(Section)?.snapshot.rows.iter().any(|r| r.id == to && r.parent == row.parent && r.deleted.is_none())
            { return None; }
            Some((to, preferred))
        } else { None };
        let tab = self.tab.as_mut()?;
        match (tab.mode, action) {
            (Mode::Name | Mode::Color(_) | Mode::SaveThenMore, Act::SectionColor(target, color))
                if target == id && COLORS.contains(&color) && color != row.color =>
            {
                tab.mode = Mode::Color(color);
                return Some(LibraryAction::SectionColor { id, color });
            }
            (Mode::Name | Mode::Color(_) | Mode::SaveThenMore, act @ (Act::Confirm | Act::SectionMore(_) | Act::Section(..))) => {
                let more = act == Act::SectionMore(id);
                if !more && act != Act::Confirm && switch.is_none() { return None; }
                let form = self.form.as_ref()?;
                let Ok(name) = String::from_utf16(&form.text) else {
                    self.status = Status::Warning("Text is not valid Unicode");
                    return None;
                };
                // A clipped preview must never replace a longer stored name.
                let changed = !name.trim().is_empty() && name != row.name;
                tab.mode = Mode::Name;
                if let Some((to, preferred)) = switch {
                    return Some(LibraryAction::OpenSection { id: to, preferred, rename: changed.then_some((id, name)) });
                }
                if changed {
                    if more { tab.mode = Mode::SaveThenMore; }
                    return Some(LibraryAction::Rename { id, name });
                }
                if more { self.show_more(); } else { self.end_tab(); }
            }
            (Mode::More, Act::Delete) => tab.mode = Mode::Delete,
            (Mode::Delete, Act::Confirm) => return Some(LibraryAction::SoftDelete { id }),
            (Mode::More, Act::Move) => tab.mode = Mode::Move(0),
            (Mode::Move(_), Act::SectionBooks(first)) => tab.mode = Mode::Move(first),
            (Mode::Move(_), Act::PagePart(Part::Window(Notebook, offset))) => {
                let books = self.lists.rows(Notebook)?;
                if books.snapshot.next_offset == Some(offset) || books.offset.checked_sub(MAX_LIBRARY_ROWS) == Some(offset) {
                    tab.mode = Mode::Move(0);
                    self.lists.show_part(Notebook, offset);
                }
            }
            (Mode::Move(_), Act::SectionMoveTo(source, book)) if source == id && book != tab.book => {
                let books = self.lists.rows(Notebook)?;
                if books.snapshot.rows.iter().any(|r| r.id == book && r.kind == Notebook && r.deleted.is_none()) {
                    return Some(LibraryAction::Move { id, parent: Some(book), placement: Placement::End });
                }
            }
            _ => {}
        }
        None
    }

    // Keep + available without opening the shelf even when the last tab
    // is an overflow button. Borrow only the missing width from its neighbour.
    pub(super) fn keep_tab_plus(&self, out: &mut Chrome) {
        let Some(index) = out.cells.iter().position(|c| c.nav == Some(Nav::Overflow)) else { return };
        let Some(Act::Sections(book)) = out.cells[index].action else { return };
        if !self.current_book(book) || self.lists.rows(Section).is_none_or(|rows| rows.parent != Some(book)) { return; }
        let r = out.cells[index].rect;
        let end = out.cells.iter().filter(|c| c.rect.y == r.y && c.rect.x > r.x).map(|c| c.rect.x)
            .min().unwrap_or(out.geometry.band.w);
        let needed = (r.x + 2 * r.w - end).max(0);
        if needed > 0 {
            let Some(last) = out.cells.iter_mut().filter(|c| matches!(c.nav, Some(Nav::Tab { .. })))
                .max_by_key(|c| c.rect.x) else { return };
            if last.rect.w - needed < r.w { return; }
            last.rect.w -= needed;
            out.cells[index].rect.x -= needed;
        }
        // Match the native tab strip. Do not steal its top edge from the
        // toolbar or its bottom edge from the first line of handwriting.
        out.nav(Box2 { x: r.x + r.w - needed, ..r }, "", Nav::Plus, Some(Act::NewSection(book)), false);
    }

    pub(super) fn paint_tab(&self, out: &mut Chrome) {
        let Some(tab) = &self.tab else { return };
        let g = out.geometry;
        let m = g.metrics;
        let id = tab.id;
        let row = self.tab_row();
        let name = self.form.as_ref().map(|f| String::from_utf16_lossy(&f.text))
            .or_else(|| row.map(pages::name)).unwrap_or_default();
        let editing = self.form.is_some();
        out.targets.form = if editing { Some(paint::Target::Rename(id)) } else { Some(paint::Target::Delete(id)) };
        out.targets.selected = Some(id);
        let tabs_end = out.cells.iter().filter(|c| c.rect.y == g.band.h
            && (c.action == Some(Act::Utilities) || c.nav == Some(Nav::Message)))
            .map(|c| c.rect.x).min().unwrap_or(g.band.w);
        let anchor = out.cells.iter().find(|c| matches!(c.nav, Some(Nav::Tab { .. }))
            && matches!(c.action, Some(Act::Section(n, _)) if n == id)).map(|c| c.rect);
        let width = m.px((32 + name.chars().count().min(26) as i32 * 8).clamp(160, 240));
        let step = m.px(44);
        let right = g.band.w - m.px(if editing { 152 } else { 80 });
        let width = width.min(right - m.px(8));
        let left = anchor.map_or(m.px(12), |r| r.x).min(right - width);
        let field = Box2 { x: left, y: g.canvas.y - step, w: width, h: step };
        let gap = m.px(4);
        // Displace only following tabs. Retire the other commands, not just
        // their pixels: an outside tap is one save, never an ink contact.
        out.cells.retain_mut(|c| {
            if c.rect.y == g.band.h {
                if matches!(c.nav, Some(Nav::Up | Nav::Count | Nav::Down | Nav::List | Nav::Plus | Nav::Overflow)) {
                    return false;
                }
                if let Some(r) = anchor {
                    if c.rect == r { return false; }
                    if c.rect.x > r.x && matches!(c.nav, Some(Nav::Tab { .. })) {
                        c.rect.x += width - r.w;
                        if c.rect.x + c.rect.w + gap > tabs_end { return false; }
                    }
                }
                if c.rect.x + c.rect.w > right || c.rect.x < left + width + gap && c.rect.x + c.rect.w > left - gap {
                    return false;
                }
            }
            if !editing || !matches!(c.action, Some(Act::Section(n, _)) if n != id)
                || !matches!(c.nav, Some(Nav::Tab { .. }))
            {
                c.action = None;
                c.intent = None;
            }
            true
        });
        let color = row.map_or(tab.color, |r| r.color);
        if let Some(form) = &self.form {
            out.tile(field, name, Tile::Field(color), None, form.marked);
        } else {
            out.nav(field, name, Nav::Tab { color, left: painter::CHROME, right: painter::CHROME, destination: false }, None, true);
        }
        let button = Box2 { x: right + gap, w: m.px(68), ..field };
        if editing { out.tile(button, "Done", Tile::Done(color), row.map(|_| Act::Confirm), false); }
        out.tile(Box2 { x: g.band.w - m.px(76), ..button }, "Cancel", Tile::Cancel, Some(Act::Cancel), false);
        let pad = m.px(6);
        let narrow = g.band.w < 9 * step + 2 * pad + 2 * m.px(8);
        let columns = if narrow { 5 } else { 9 };
        let count = if editing { if narrow { 2 } else { 1 } } else { match tab.mode {
            Mode::Delete => 2,
            Mode::Move(_) => 6,
            _ => 3,
        }};
        let w = if editing { columns * step + 2 * pad } else { m.px(216) };
        let x = left.clamp(m.px(8), g.band.w - m.px(8) - w);
        let area = Box2 { x, y: g.canvas.y + m.px(4), w, h: step * count + pad * 2 };
        out.tile(area, "", Tile::TabPopup, None, tab.mode == Mode::More);
        let line = |i| Box2 { x: x + pad, y: area.y + pad + step * i, w: w - 2 * pad, h: step };
        if editing {
            let slot = |i| Box2 { x: x + pad + step * (i % columns), w: step, ..line(i / columns) };
            for (i, c) in COLORS.into_iter().enumerate() {
                out.tile(slot(i as i32), "", Tile::TabColor(c), row.map(|_| Act::SectionColor(id, c)), c == color);
            }
            out.tile(slot(8), "", Tile::TabMore, row.map(|_| Act::SectionMore(id)), false);
        } else if let Some(row) = row {
            match tab.mode {
                Mode::Delete => {
                    out.tile(line(0), "Delete with all pages?", Tile::Question, None, false);
                    out.tile(line(1), "Delete", Tile::Confirm, Some(Act::Confirm), false);
                }
                Mode::Move(first) => {
                    let Some(books) = self.lists.rows(Notebook) else { return };
                    let choices: Vec<_> = books.snapshot.rows.iter().filter(|b| b.id != tab.book).collect();
                    out.tile(line(0), if choices.is_empty() { "No other notebooks" } else { "Move to notebook" }, Tile::Question, None, false);
                    for (i, b) in choices.iter().skip(first).take(4).enumerate() {
                        out.nav(line(i as i32 + 1), pages::name(b), Nav::Menu, Some(Act::SectionMoveTo(id, b.id)), false);
                    }
                    let r = line(5);
                    let window = |offset| Act::PagePart(Part::Window(Notebook, offset));
                    let back = first.checked_sub(4).map(Act::SectionBooks)
                        .or_else(|| books.offset.checked_sub(MAX_LIBRARY_ROWS).map(window));
                    let next = if first + 4 < choices.len() { Some(Act::SectionBooks(first + 4)) }
                        else { books.snapshot.next_offset.map(window) };
                    out.nav(Box2 { w: r.w / 2, ..r }, "Back", Nav::Menu, back, false);
                    out.nav(Box2 { x: r.x + r.w / 2, w: r.w / 2, ..r }, "Next", Nav::Menu, next, false);
                }
                _ => {
                    out.tile(line(0), "Move", Tile::Move(Section), Some(Act::Move), false);
                    out.tile(line(1), "Export section", Tile::Export { compact: false }, None, false);
                    out.tile(line(2), "Delete", Tile::Delete(row.kind), Some(Act::Delete), false);
                }
            }
        }
    }
}

impl Chrome {
    pub(crate) fn tab_popup(&self) -> Option<Box2> {
        if !matches!(self.targets.form, Some(paint::Target::Rename(_) | paint::Target::Delete(_))) { return None; }
        self.cells.iter().find(|c| c.nav == Some(Nav::Shelf(Tile::TabPopup))).map(|c| c.rect)
    }
    pub(super) fn section_outside(&self, x: f64, y: f64, loss: bool) -> Option<usize> {
        if loss || !self.geometry.client().contains(x, y)
            || self.cells.iter().any(|c| matches!(c.nav, Some(Nav::Shelf(Tile::Field(_)))) && c.rect.contains(x, y))
        { return None; }
        let action = if matches!(self.targets.form, Some(paint::Target::Rename(_))) { Act::Confirm } else { Act::Cancel };
        self.cells.iter().position(|c| c.action.as_ref() == Some(&action))
    }
}
