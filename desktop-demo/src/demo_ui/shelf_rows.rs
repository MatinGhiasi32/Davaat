//! Left column: bounded notebook tree or recycle bin, never both.
use super::pages::name;
use super::pages::Lists;
use super::painter::Rgb;
use super::row_actions::{extent, visible};
use super::shelf::{Shelf, Tile};
use super::*;
use nightink::library::{ListRows, MAX_LIBRARY_ROWS};
use LibraryKind::{Notebook, Page, Section};

// A single stream keeps the open book's sections between that book and its
// next sibling. The two owner windows still page independently at 64 rows.
enum Entry<'a> {
    Item(&'a LibraryRow),
    Add(LibraryKind),
    Window(LibraryKind, usize, bool),
    End(Option<Id>),
}
fn window(entries: &mut Vec<Entry<'_>>, list: &ListRows<'_>, kind: LibraryKind, earlier: bool) {
    let next = if earlier {
        (list.offset > 0).then(|| list.offset.saturating_sub(MAX_LIBRARY_ROWS))
    } else {
        list.snapshot.next_offset
    };
    if let Some(offset) = next {
        entries.push(Entry::Window(kind, offset, earlier));
    }
}

impl Panel<'_> {
    pub(super) fn shelf(
        &self,
        out: &mut Chrome,
        lists: &Lists<'_>,
        shelf: &Shelf,
        book: Id,
        section: Option<Id>,
        color: Rgb,
    ) {
        let g = out.geometry;
        let m = g.metrics;
        let area = Box2 { x: 0, w: g.canvas.x, ..g.canvas };
        // Only give up header/footer padding if a full row menu and both
        // 44-DIP pagers would otherwise exceed the available shelf height.
        let room = area.h - extent(m, Notebook, true, None) - 2 * m.px(44);
        let head = Box2 { h: if shelf.picked.is_some() { m.px(60).min(room / 2) } else { m.px(60) }, ..area };
        if let Some(backups) = &shelf.backups {
            backups.paint(out, area, false);
            return;
        }
        if let Some(search) = &shelf.search {
            search.paint(out, area, false);
            return;
        }
        if shelf.bin {
            self.recycle(out, head, shelf);
            return;
        }
        let moving = shelf.moving.as_ref();
        let kind = moving.map(|r| r.kind);
        let note = moving.filter(|r| r.kind != Page || g.panel.w == 0);
        let sections = lists.sections.as_ref().filter(|s| s.parent == Some(book));
        // An unloaded or partial window is not proof of an empty destination.
        let empty = note.is_some_and(|r| {
            let list = match r.kind { Notebook => lists.books.as_ref(), Section => sections, Page => return false };
            list.is_some_and(|l| l.offset == 0 && l.snapshot.next_offset.is_none()
                && !l.snapshot.truncated && l.snapshot.rows.iter().all(|other| other.id == r.id))
        });
        if let Some(r) = note {
            out.note(area, r, empty);
        } else {
            let heading = match shelf.creating {
                Some(Notebook) => "New notebook",
                Some(Section) => "New section",
                _ => "Notebooks",
            };
            out.tile(Box2 { w: m.px(226), ..head }, heading, Tile::Title, None, false);
            let find = moving.is_none() && self.form.is_none() && self.lost == 0;
            out.tile(Box2 {x:m.px(228), y:head.y+m.px(8), w:m.px(44), h:m.px(44)}, "", Tile::FindIcon, find.then_some(Act::Find), false);
        }
        let bottom = area.y + area.h - head.h;
        let footer = Box2 { y: bottom, w: m.px(166), ..head };
        if moving.is_none() {
            out.tile(footer, "Recycle bin", Tile::Bin, Some(Act::ShelfBin), false);
            out.tile(
                Box2 { x: footer.w, w: area.w - footer.w, ..footer },
                "More",
                Tile::More,
                Some(Act::Utilities),
                false,
            );
        }
        let Some(books) = &lists.books else { return };
        let mut entries = vec![];
        let mut focus = 0;
        window(&mut entries, books, Notebook, true);
        for b in &books.snapshot.rows {
            if shelf.picked.as_ref().filter(|r| r.kind == Notebook).map_or(b.id == book, |r| r == b) {
                focus = entries.len();
            }
            if !moving.is_some_and(|r| r.id == b.id) {
                entries.push(Entry::Item(b));
            }
            if b.id != book || kind == Some(Notebook) {
                continue;
            }
            if let Some(rows) = sections {
                window(&mut entries, rows, Section, true);
                for r in &rows.snapshot.rows {
                    if moving.is_some_and(|s| s.id == r.id) {
                        continue;
                    }
                    if shelf.picked.as_ref().map_or(Some(r.id) == section, |picked| picked == r) {
                        focus = entries.len();
                    }
                    entries.push(Entry::Item(r));
                }
                window(&mut entries, rows, Section, false);
                if kind == Some(Section) {
                    entries.push(Entry::End(Some(book)));
                }
                if moving.is_none() {
                    if shelf.creating == Some(Section) {
                        focus = entries.len();
                    }
                    entries.push(Entry::Add(Section));
                }
            }
        }
        window(&mut entries, books, Notebook, false);
        if kind == Some(Notebook) {
            entries.push(Entry::End(None));
        }
        if moving.is_none() {
            if shelf.creating == Some(Notebook) {
                focus = entries.len();
            }
            entries.push(Entry::Add(Notebook));
        }
        let heights: Vec<_> = entries
            .iter()
            .map(|e| match e {
                Entry::Item(row) => {
                    let picked = shelf.picked.as_ref() == Some(row);
                    let h = extent(m, row.kind, picked, self.form);
                    if picked && self.form.is_none() && row.kind == Notebook
                        && self.position.is_none_or(|p| p.notebook.0 != row.id) { h - m.px(44) } else { h }
                }
                Entry::Add(kind) if shelf.creating == Some(*kind) => m.px(104),
                Entry::Add(Section) => m.px(56),
                Entry::Add(Notebook) => m.px(48),
                _ => m.px(44),
            })
            .collect();
        let mut row = Box2 { y: area.y + if note.is_some() { m.px(80) } else { head.h }, h: m.px(44), ..area };
        let range = visible(&heights, bottom - row.y, row.h, shelf.first, focus, false, false);
        if range.start > 0 {
            let previous = range.start.saturating_sub(range.len().max(1));
            out.nav(row, "Earlier", Nav::Earlier, Some(Act::PagePart(Part::Shelf(previous))), false);
            row.y += row.h;
        }
        for i in range.clone() {
            let block = Box2 { h: heights[i], ..row };
            match entries[i] {
                Entry::Item(r) if kind == Some(r.kind) => out.target(block, Some(r), r.parent, r.kind, moving.unwrap().color, empty),
                Entry::Item(r) => {
                    let open = if r.kind == Notebook { r.id == book } else { Some(r.id) == section };
                    let picked = shelf.picked.as_ref() == Some(r);
                    let active = if r.kind == Section && moving.is_none() {
                        out.targets.section == Some(r.id)
                    } else { open };
                    if picked || active && r.kind == Section {
                        let stripe = if !picked && self.form.is_some() { painter::OFF } else { r.color };
                        out.row_back(block, active.then_some(stripe));
                    }
                    let form = self.form.filter(|_| picked);
                    if form.is_none_or(|f| matches!(f.kind, FormKind::Delete(_))) {
                        let action = if r.kind == Notebook {
                            Act::ShelfBook(r.clone())
                        } else {
                            lists.section(r.id, moving.is_some())
                        };
                        let cell = Box2 { h: m.px(if r.kind == Notebook { 48 } else { 44 }), ..row };
                        out.entry(
                            cell,
                            r,
                            open,
                            form.is_none().then_some(action),
                            (moving.is_none() && form.is_none()).then_some(picked),
                        );
                    }
                    if let Some(form) = form {
                        out.editor(block, form, r.color, None);
                    } else if picked {
                        out.actions(block, r, books, !self.ink_selected, self.pdf_mode, self.position.is_some_and(|p| p.notebook.0 == r.id));
                    }
                }
                Entry::Add(k) if shelf.creating == Some(k) => {
                    out.row_back(block, Some(color));
                    if let Some(form) = self.form {
                        out.editor(block, form, color, None);
                    }
                }
                Entry::Add(k) => {
                    let section = k == Section;
                    let (label, action) =
                        if section { ("New section", Act::NewSection(book)) } else { ("New notebook", Act::NewBook) };
                    let area = if section { row } else { block };
                    out.tile(area, label, Tile::Add(section), Some(action), false);
                }
                Entry::End(parent) => {
                    let source = moving.unwrap();
                    out.target(block, None, parent, source.kind, source.color, empty);
                }
                Entry::Window(k, offset, earlier) => {
                    let part = if earlier { "Earlier" } else { "More" };
                    let what = if k == Notebook { "notebooks" } else { "sections" };
                    out.nav(
                        row,
                        format!("{part} {what}"),
                        if earlier { Nav::Earlier } else { Nav::Later },
                        Some(Act::PagePart(Part::Window(k, offset))),
                        false,
                    );
                }
            }
            row.y += block.h;
        }
        if range.end < entries.len() {
            out.nav(row, "More items", Nav::Later, Some(Act::PagePart(Part::Shelf(range.end))), false);
        }
    }

    fn recycle(&self, out: &mut Chrome, head: Box2, shelf: &Shelf) {
        let m = out.geometry.metrics;
        out.tile(head, "Recycle bin", Tile::Back, Some(Act::ShelfBin), false);
        let bottom = out.geometry.client().h - m.px(60);
        out.tile(Box2 { y: bottom, ..head }, "Look in a backup", Tile::BackupLink,
            Some(Act::Backup(backups::Command::Open)), false);
        let Some(s) = self.snapshot else { return };
        let mut r = Box2 { y: head.y + head.h, ..head };
        if s.rows.is_empty() {
            out.nav(r.inset(m.px(18), 0), "Recycle bin is empty", Nav::Empty, None, false);
        }
        let count = ((bottom - r.y) / r.h) as usize;
        let start = shelf.first.filter(|i| *i < s.rows.len()).unwrap_or(0);
        let earlier = start > 0 || self.prior_items;
        if earlier {
            let act = if start > 0 {
                Act::PagePart(Part::Shelf(start.saturating_sub(count - 2)))
            } else {
                Act::PagePart(Part::BinPrev)
            };
            out.nav(r, "Earlier items", Nav::Earlier, Some(act), false);
            r.y += r.h;
        }
        let room = count - usize::from(earlier);
        let more = s.rows.len() - start > room || s.next_offset.is_some();
        let end = s.rows.len().min(start + room - usize::from(more));
        for row in &s.rows[start..end] {
            out.tile(Box2 { w: r.w - m.px(96), ..r }, name(row), Tile::Deleted(row.kind, row.color), None, false);
            let button = Box2 { x: r.w - m.px(90), y: r.y + m.px(10), w: m.px(80), h: m.px(40) };
            out.tile(button, "Recover", Tile::Recover, row.deleted.map(|_| Act::Restore(row.id)), false);
            r.y += r.h;
        }
        if more {
            out.nav(
                r,
                "More items",
                Nav::Later,
                Some(if end < s.rows.len() { Act::PagePart(Part::Shelf(end)) } else { Act::PagePart(Part::BinNext) }),
                false,
            );
        }
    }
}
