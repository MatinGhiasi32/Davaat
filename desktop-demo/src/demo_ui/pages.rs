//! The normal focus path. Each cell binds to a row of the accepted snapshot, never
//! to a row number in a future reply. The shelf shares these exact rows.
use super::painter::{Rgb, EDGE};
use super::*;
use nightink::library::{LibraryLists, ListRows, MAX_LIBRARY_ROWS};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Nav {
    Preset(preset::Face),
    Shelf(shelf::Tile),
    Menu,
    Export,
    ExportChoice { chip: Option<Rgb> },
    SavePicture,
    PdfBadge(crate::pdf_export::Phase),
    Receipt(crate::pdf_export::Phase, crate::pdf_export::Format),
    Book(Rgb),
    Tab { color: Rgb, left: Rgb, right: Rgb, destination: bool },
    Plus,
    Overflow,
    Up,
    Down,
    Count,
    SheetCount,
    Sheet { small: bool, right: bool, paper: Rgb },
    List,
    Message,
    New,
    RowGap(Option<Placement>),
    Lifted(Id, usize),
    LiftedTab(Id, Rgb),
    DropInto(Id),
    RowMenu,
    Fold { folded: bool, raised: bool },
    Page { indent: i32, flag: Rgb, starred: bool },
    Dots,
    Earlier,
    Later,
    EmptySection(Rgb),
    Empty,
    Chain { chip: Option<Rgb> },
    Separator,
}

/// The three list windows are independently absent while being fetched.
/// A missing page window must not look or act like an empty section.
pub(crate) struct Lists<'a> {
    pub owner: Option<&'a LibraryLists>,
    pub books: Option<ListRows<'a>>,
    pub sections: Option<ListRows<'a>>,
    pub pages: Option<ListRows<'a>>,
}
impl<'a> Lists<'a> {
    // A tab can open the remembered page or choose a destination. Bind
    // both meanings to the displayed owner snapshot, not to the next click.
    pub(super) fn section(&self, id: Id, moving: bool) -> Act {
        let preferred = if moving {
            None
        } else {
            self.owner.and_then(|owner| match owner.section_action(id) {
                LibraryAction::SelectSection { preferred, .. } => preferred,
                _ => unreachable!(),
            })
        };
        Act::Section(id, preferred)
    }
    pub(crate) fn from_owner(lists: &'a LibraryLists) -> Self {
        Self {
            owner: Some(lists),
            books: lists.rows(LibraryKind::Notebook),
            sections: lists.rows(LibraryKind::Section),
            pages: lists.rows(LibraryKind::Page),
        }
    }
}

/// Absolute sibling positions keep equal names distinguishable even if a
/// destination tab is outside the visible strip. Never show database IDs.
#[derive(Clone, Copy)]
pub(super) struct Destination<'a> {
    pub row: &'a LibraryRow,
    pub section_number: usize,
}
impl<'a> Lists<'a> {
    fn destination(&self, book: Id) -> Option<Destination<'a>> {
        let pages = self.pages.as_ref()?;
        let sections = self.sections.as_ref()?;
        if sections.parent != Some(book) {
            return None;
        }
        self.books
            .as_ref()?
            .snapshot
            .rows
            .iter()
            .find(|r| r.id == book && r.parent.is_none() && r.deleted.is_none())?;
        let (s, row) = sections
            .indexed()
            .find(|(_, r)| Some(r.id) == pages.parent && r.parent == Some(book) && r.deleted.is_none())?;
        Some(Destination { row, section_number: s + 1 })
    }
}

/// Physical text advances of the current notebook and section window. Only
/// window/DPI changes need a new measurement, never pen, lift or save activity.
#[derive(Default)]
pub(crate) struct Widths {
    tabs: Vec<(Id, i32)>,
    pub path: [i32; 2], // 14 DIP regular, notebook and section separately
}
impl Widths {
    pub(crate) fn measure(lists: &Lists<'_>, mut advance: impl FnMut(&str) -> Result<i32, ()>) -> Result<Self, ()> {
        let mut widths = Vec::new();
        for window in [&lists.books, &lists.sections].into_iter().flatten() {
            for row in &window.snapshot.rows {
                widths.push((row.id, advance(&name(row))?));
            }
        }
        Ok(Self { tabs: widths, ..Self::default() })
    }
    pub(super) fn get(&self, id: Id) -> i32 {
        self.tabs.iter().find(|r| r.0 == id).map_or(0, |r| r.1)
    }
}

pub(super) fn name(row: &LibraryRow) -> String {
    if row.name_truncated {
        format!("{}…", row.name)
    } else if row.name.is_empty() {
        "Untitled page".into()
    } else {
        row.name.clone()
    }
}

impl Chrome {
    pub(super) fn nav(&mut self, rect: Box2, text: impl Into<String>, nav: Nav, action: Option<Act>, selected: bool) {
        let role = if matches!(nav, Nav::New | Nav::Fold { .. } | Nav::Export) && action.is_none() { Role::Disabled } else { Role::Info };
        let cell = self.add(rect, text, role, action);
        cell.selected = selected;
        if matches!(nav, Nav::Up | Nav::Down) {
            cell.intent = Some(Intent::PageStep(nav == Nav::Down));
        }
        cell.nav = Some(nav);
    }
}

impl Panel<'_> {
    #[cfg(test)]
    pub(crate) fn notebook(
        self,
        g: Geometry,
        lists: &Lists<'_>,
        widths: &Widths,
        first: Option<usize>,
        warning: bool,
    ) -> Chrome {
        self.workspace(g, lists, widths, first, warning, &shelf::Shelf::default())
    }

    pub(super) fn workspace(
        mut self,
        g: Geometry,
        lists: &Lists<'_>,
        widths: &Widths,
        first: Option<usize>,
        warning: bool,
        shelf: &shelf::Shelf,
    ) -> Chrome {
        let mut out =
            Chrome { targets: Default::default(), section_line: None, geometry: g, cells: vec![], has_bitmap: true };
        let pen = self.take_pen();
        let paper = self.position.expect("normal page scene needs its accepted position");
        let mut shown = paper.clone();
        if let Some(book) = shelf.book.filter(|id| *id != paper.notebook.0) {
            let title = lists.books.as_ref().and_then(|b| b.snapshot.rows.iter().find(|r| r.id == book));
            shown.notebook = (book, title.map_or_else(|| "Notebooks".into(), name));
        }
        let book_known = lists
            .books
            .as_ref()
            .is_some_and(|b| b.snapshot.rows.iter().any(|r| r.id == shown.notebook.0 && r.deleted.is_none()));
        let position = &shown;
        out.targets.book = Some(position.notebook.0);
        out.targets.section = Some(paper.section.0);
        out.targets.selected = shelf.picked.as_ref().map(|row| row.id);
        out.targets.moving = shelf.moving.as_ref().map(|row| row.id);
        out.targets.form = self.form.map(Form::target);
        if shelf.bin {
            out.targets.bin(self.snapshot, false);
        }
        let sections = lists.sections.as_ref().filter(|s| s.parent == Some(position.notebook.0));
        let active = sections.and_then(|rows| rows.snapshot.rows.iter().find(|r| r.id == position.section.0));
        let color = active.map(|row| row.color).or(shelf.active_color).unwrap_or(EDGE);
        out.section_line = Some(super::page_paint::colors(color).0);
        if self.lost > 0 {
            self.context(&mut out, warning, 0, widths);
        }
        self.band(&mut out);
        if g.strip {
            if self.lost == 0 {
                self.chain(&mut out, position, lists.pages.as_ref(), color, widths.path[1]);
            }
            if let Some(form) = pen { out.pen_column(form, self.paper.paper); }
            return out;
        }
        let moving_page = shelf.moving.as_ref().filter(|r| r.kind == LibraryKind::Page);
        let destination = moving_page.and_then(|_| lists.destination(position.notebook.0));
        if self.lost == 0 {
            self.tabs(
                &mut out,
                position,
                lists,
                moving_page.is_some(),
                sections,
                widths,
                warning,
                destination.map(|d| d.row.id),
            );
        }
        if g.canvas.x > 0 {
            let section = lists.pages.as_ref().and_then(|p| p.parent);
            self.shelf(&mut out, lists, shelf, position.notebook.0, section, color);
        }
        if g.panel.w > 0 && pen.is_none() {
            if let Some(rows) = lists.pages.as_ref() {
                let listed = sections.and_then(|s| {
                    s.snapshot
                        .rows
                        .iter()
                        .find(|r| Some(r.id) == rows.parent && r.parent == s.parent && r.deleted.is_none())
                });
                if shelf.creating == Some(LibraryKind::Page) {
                    if let Some((form, section)) = self.form.zip(listed) {
                        self.new_page_field(&mut out, form, section);
                    }
                } else if let Some(source) = moving_page {
                    if let Some(to) = destination {
                        self.page_mode(&mut out, rows, shelf, color, first, Some(to));
                    } else {
                        out.note(g.panel, source, false);
                    }
                } else if shelf
                    .picked
                    .as_ref()
                    .is_some_and(|r| r.kind == LibraryKind::Page && rows.snapshot.rows.contains(r))
                {
                    self.page_mode(&mut out, rows, shelf, color, first, None);
                } else {
                    Self::column(&mut out, position, rows, sections, color, first);
                }
            } else if let Some(source) = shelf.moving.as_ref().filter(|r| r.kind == LibraryKind::Page) {
                out.note(g.panel, source, false);
            } else if let Some(rows) = sections.filter(|s| s.snapshot.rows.is_empty()) {
                if rows.offset == 0 {
                    let m = g.metrics;
                    out.nav(
                        Box2 { x: g.panel.x + m.px(18), y: g.panel.y + m.px(12), w: g.panel.w - m.px(36), h: m.px(44) },
                        "No sections yet",
                        Nav::Empty,
                        None,
                        false,
                    );
                }
            }
        }
        // A form has exactly two live choices. A Move keeps navigation, not
        // unrelated edits or a second menu, available.
        for c in &mut out.cells {
            if self.form.is_some() && c.nav == Some(Nav::Count) {
                c.role = Role::Disabled;
            }
            let Some(a) = &c.action else { continue };
            if matches!(a, Act::Acknowledge(_)) {
                continue;
            }
            if lists.pages.as_ref().and_then(|r| r.snapshot.page_list.as_ref()).is_some_and(|p| !p.complete)
                    && (matches!(a, Act::Put(..) | Act::NamedPage(_)) || shelf.page_editor() && matches!(a, Act::Move | Act::Delete))
                || !book_known && matches!(a, Act::NewSection(_) | Act::Page(LibraryAction::NewPageIn { .. }))
                || self.form.is_some() && !matches!(a, Act::Confirm | Act::Cancel)
                || shelf.moving.as_ref().is_some_and(|source| !match a {
                    Act::Put(..) | Act::Cancel | Act::PagePart(Part::Shelf(_) | Part::Window(..)) => true,
                    Act::ShelfBook(_) => source.kind != LibraryKind::Notebook,
                    Act::Section(..) | Act::PagePart(Part::Pages { .. }) | Act::Shelf | Act::Sections(_) => {
                        source.kind == LibraryKind::Page
                    }
                    _ => false,
                })
            {
                c.action = None;
                c.role = Role::Disabled;
            }
        }
        if let Some(form) = pen {
            out.pen_column(form, self.paper.paper);
            return out;
        }
        // An unavailable or retired window never strands a modal editor or
        // exposes its confirmation. Only an explicit dismissal survives.
        if self.form.is_some() && !out.cells.iter().any(|c| matches!(c.action, Some(Act::Cancel))) {
            let m = g.metrics;
            let area = if g.canvas.x > 0 { Box2 { x: 0, w: g.canvas.x, ..g.canvas } } else { g.panel };
            if area.w > 0 {
                out.cells.retain(|c| !area.contains(c.rect.x.into(), c.rect.y.into()));
                out.nav(Box2 { h: m.px(44), ..area }, "Cancel", Nav::Menu, Some(Act::Cancel), false);
            }
        }
        out
    }

    fn chain(&self, out: &mut Chrome, p: &PagePosition, pages: Option<&ListRows<'_>>, chip: Rgb, advance: i32) {
        let g = out.geometry;
        let m = g.metrics;
        let Some(page) = pages.and_then(|r| r.snapshot.rows.iter().find(|row| Some(row.id) == r.snapshot.page)) else {
            return;
        };
        // A hidden-panel breadcrumb uses only spare space. The left group
        // is fixed now, so this is the gap before Shapes, no longer Redo.
        let Some(right) = out.cells.iter().find(|c| c.action == Some(Act::Shapes)).map(|c| c.rect.x) else {
            return;
        };
        let Some(end) = out.cells.iter().filter(|c| c.rect.y == 0 && c.rect.x < right)
            .map(|c| c.rect.x + c.rect.w).max() else { return };
        let left = end + m.px(8);
        let right = right - m.px(8);
        if right - left < m.px(180) {
            return;
        }
        let width = (m.px(28) + advance + m.px(2)).min((right - left - m.px(24)) / 2);
        out.nav(Box2 { x: left, w: width, ..g.band }, &p.section.1, Nav::Chain { chip: Some(chip) }, None, false);
        out.nav(Box2 { x: left + width, w: m.px(24), ..g.band }, "", Nav::Separator, None, false);
        let x = left + width + m.px(24);
        out.nav(Box2 { x, w: right - x, ..g.band }, name(page), Nav::Chain { chip: None }, None, false);
    }

    fn tabs(
        &self,
        out: &mut Chrome,
        p: &PagePosition,
        lists: &Lists<'_>,
        moving: bool,
        sections: Option<&ListRows<'_>>,
        widths: &Widths,
        warning: bool,
        destination: Option<Id>,
    ) {
        let g = out.geometry;
        let m = g.metrics;
        let w = g.band.w;
        let row = Box2 { x: 0, y: g.band.h, w, h: g.panel.y - g.band.h };
        let steps = w - m.px(224);
        let page = |id| Act::Page(LibraryAction::SelectPage { id });
        out.nav(Box2 { x: steps, w: m.px(44), ..row }, "", Nav::Up, p.previous.map(page), false);
        let count = Box2 { x: steps + m.px(44), w: w - m.px(96) - steps - m.px(44), ..row };
        out.nav(count, format!("{} of {}", p.index + 1, p.total), Nav::Count, None, false);
        // On a split screen keep Tools visible when a short, complete tab
        // run fits next to it. Do not trade away a section or its overflow.
        let fits_tools = w >= m.px(900) && sections.is_some_and(|list| {
            if list.offset != 0 || list.snapshot.truncated || list.snapshot.next_offset.is_some()
                || list.snapshot.rows.len() > 3 { return false; }
            let book = (widths.get(p.notebook.0) + m.px(76)).clamp(m.px(90), m.px(220));
            let tabs: i32 = list.snapshot.rows.iter().map(|r|
                (widths.get(r.id) + m.px(40)).clamp(m.px(88), m.px(200)) + m.px(4)).sum();
            book + m.px(12) + tabs + m.px(44) + m.px(60) <= steps
        });
        let steps = if w >= m.px(1100) || fits_tools {
            let left = steps - m.px(60);
            out.add(Box2 { x: left, w: steps - left, ..row }, "Tools", Role::Quiet, Some(Act::Utilities));
            left
        } else { steps };
        out.nav(Box2 { x: w - m.px(96), w: m.px(44), ..row }, "", Nav::Down, p.next.map(page), false);
        out.nav(Box2 { x: w - m.px(48), w: m.px(40), ..row }, "", Nav::List, Some(Act::ToggleList), g.panel.w > 0);
        let message = self.status;
        // Let long instructions use spare tab space, leaving room for the book,
        // one section and overflow. On narrow clients temporarily replace the tabs.
        let reserve = if w >= m.px(1000) {
            m.px(24 + 8 * message.chars().count().min(128) as i32).clamp(m.px(216), steps - m.px(320))
        } else { 0 };
        // A routine refresh must not temporarily hide every section. In
        // compact mode reserve the row for actionable notices instead.
        let routine = !warning && matches!(message, "Library updated" | "Already up to date");
        if !message.is_empty() && (reserve > 0 || !routine) {
            let mut left = if reserve == 0 { m.px(12) } else { steps - reserve };
            if reserve == 0 && g.canvas.x > 0 {
                // The selected notebook is also the shelf's tap-away target.
                let color = lists.books.as_ref().and_then(|b| b.snapshot.rows.iter()
                    .find(|r| r.id == p.notebook.0)).map_or(EDGE, |r| r.color);
                let book = Box2 { w: m.px(100), ..row };
                out.nav(book, &p.notebook.1, Nav::Book(color), Some(Act::Shelf), true);
                left += book.w;
            }
            let cell = out.add(
                Box2 { x: left, w: steps - left - m.px(16), ..row },
                message,
                if warning { Role::Warning } else { Role::Info },
                None,
            );
            cell.nav = Some(Nav::Message);
            if reserve == 0 {
                return;
            }
        }
        let limit = steps - reserve;
        let book = lists.books.as_ref().and_then(|r| r.snapshot.rows.iter().find(|r| r.id == p.notebook.0));
        let book_width = (widths.get(p.notebook.0) + m.px(76)).clamp(m.px(90), m.px(220)).min(limit - m.px(148));
        out.nav(
            Box2 { w: book_width, ..row },
            &p.notebook.1,
            Nav::Book(book.map_or(EDGE, |r| r.color)),
            Some(Act::Shelf),
            g.canvas.x > 0,
        );
        let Some(list) = sections else {
            return;
        };
        let gap = m.px(4);
        let mut x = book_width + m.px(12);
        let start = x;
        let mut places = Vec::new();
        let end = limit - m.px(44);
        let width = |r: &LibraryRow| (widths.get(r.id) + m.px(40)).clamp(m.px(88), m.px(200));
        for section in &list.snapshot.rows {
            let size = width(section);
            if x + size + gap > end {
                break;
            }
            places.push((x, size, section));
            x += size + gap;
        }
        // If the current tab did not fit, reserve the last visible place for it.
        if let Some(row) = list.snapshot.rows.iter().find(|r| r.id == p.section.0) {
            if !places.iter().any(|(_, _, r)| r.id == row.id) {
                let size = width(row).min(end - start - gap);
                while x + size + gap > end {
                    x = places.pop().unwrap().0;
                }
                places.push((x, size, row));
                x += size + gap;
            }
        }
        let more = list.offset != 0
            || list.snapshot.next_offset.is_some()
            || list.snapshot.truncated
            || places.len() < list.snapshot.rows.len();
        if more {
            let hidden = destination.is_some_and(|id| !places.iter().any(|(_, _, r)| r.id == id));
            out.nav(Box2 { x, w: m.px(44), ..row }, "", Nav::Overflow, Some(Act::Sections(p.notebook.0)), hidden);
        } else {
            out.nav(Box2 { x, w: m.px(44), ..row }, "", Nav::Plus, Some(Act::NewSection(p.notebook.0)), false);
        }
        // Paint the joined feet over neighbouring quiet tabs, not underneath them.
        for selected in [false, true] {
            for (i, &(x, w, r)) in places.iter().enumerate() {
                if selected != (r.id == p.section.0) {
                    continue;
                }
                let quiet =
                    |i: usize| places.get(i).map_or(painter::CHROME, |(_, _, r)| super::page_paint::colors(r.color).1);
                let nav = Nav::Tab {
                    color: r.color,
                    left: quiet(i.wrapping_sub(1)),
                    right: quiet(i + 1),
                    destination: destination == Some(r.id),
                };
                out.nav(Box2 { x, w, ..row }, name(r), nav, Some(lists.section(r.id, moving)), selected);
            }
        }
    }

    fn column(
        out: &mut Chrome,
        p: &PagePosition,
        list: &ListRows<'_>,
        sections: Option<&ListRows<'_>>,
        color: Rgb,
        first: Option<usize>,
    ) {
        let g = out.geometry;
        let m = g.metrics;
        let col = g.panel;
        let Some(parent) = list.parent else {
            return;
        };
        let current = parent == p.section.0;
        // The active position proves its own section. For any other destination
        // require an accepted section row under the notebook shown in the tabs.
        let section = sections.and_then(|rows| {
            rows.snapshot.rows.iter().find(|r| {
                r.id == parent
                    && r.kind == LibraryKind::Section
                    && r.parent == Some(p.notebook.0)
                    && r.deleted.is_none()
            })
        });
        let new = if current {
            list.snapshot.page.map(|_| Act::Page(LibraryAction::NewPage))
        } else {
            section.map(|_| Act::Page(LibraryAction::NewPageIn { section: parent }))
        };
        out.page_buttons(list.snapshot, new);
        let mut row = Box2 { y: col.y + m.px(68), h: m.px(44), ..col };
        let capacity = ((col.h - m.px(68)) / row.h) as usize;
        let s = list.snapshot;
        if s.rows.is_empty() {
            // The lit tab still belongs to the paper, not the browsed empty section.
            let x = col.x + m.px(18);
            let right = col.x + col.w - m.px(12);
            if let Some(r) = section.filter(|_| !current) {
                let title = Box2 { x, y: col.y + m.px(74), w: right - x, h: m.px(32) };
                out.nav(title, name(r), Nav::EmptySection(r.color), None, false);
                let x = col.x + m.px(46);
                let note = Box2 { x, y: title.y + title.h, w: right - x, h: title.h };
                out.nav(note, "No pages yet", Nav::Empty, None, false);
            } else {
                let note = if current { "No pages yet" } else { "This section has no pages yet" };
                out.nav(Box2 { x, w: right - x, ..row }, note, Nav::Empty, None, false);
            }
            return;
        }
        let base = list.offset;
        let stop = base + s.rows.len();
        let has_next = s.next_offset.is_some() || s.truncated;
        let stride = capacity - 2; // at least three places, including both navigation rows
        let mut start = first.filter(|i| (base..stop).contains(i)).unwrap_or(base);
        let folded = s.page_list.as_ref().is_some_and(|p| p.any_folded);
        let active = s.rows.iter().position(|r| Some(r.id) == s.page).map(|i| base + i);
        if let Some(index) = active.filter(|_| first.is_none() && current) {
            let last_fits = stop - base + usize::from(base > 0) + usize::from(has_next) <= capacity;
            if !last_fits && index - base >= capacity - 1 - usize::from(base > 0) {
                start = (index - stride / 2).max(base);
                if !has_next {
                    start = start.min(stop - (capacity - 1));
                }
            }
        }
        if start > 0 {
            let offset = if start > base { base } else { base.saturating_sub(MAX_LIBRARY_ROWS) };
            let first = start.saturating_sub(stride).max(offset);
            out.nav(
                row,
                if folded { "Earlier pages".into() } else { format!("{start} earlier pages") },
                Nav::Earlier,
                Some(Act::PagePart(Part::Pages { offset, first })),
                false,
            );
            row.y += row.h;
        }
        let room = capacity - usize::from(start > 0);
        let more = stop - start > room || has_next;
        let end = stop.min(start + room - usize::from(more));
        for (_, r) in list.indexed().skip(start - base).take(end - start) {
            let open = current && s.page == Some(r.id);
            let nav = Nav::Page { indent: r.level.clamp(0, 2) as i32, flag: color, starred: r.starred };
            let action = Act::Page(LibraryAction::SelectPage { id: r.id });
            let w = row.w - m.px(58);
            let name_width = w - if subpages::group(s, r.id).is_some() { m.px(40) } else { 0 };
            out.nav(Box2 { w: name_width, ..row }, name(r), nav, Some(action), open);
            out.fold_arrow(row, w, s, r.id, open, start);
            let menu = if open { Act::OpenPageMenu(r.clone()) } else { Act::ExportMenu(r.clone()) };
            out.tile(Box2 { x: row.x + w, w: m.px(44), ..row }, "", shelf::Tile::Dots(open), Some(menu), false);
            row.y += row.h;
        }
        if more {
            let next = if end < stop { Some(base) } else { s.next_offset };
            let text = if next.is_none() {
                "More pages cannot be shown".into()
            } else if !folded && current && p.total > end {
                format!("{} more pages", p.total - end)
            } else {
                "More pages".into()
            };
            out.nav(row, text, Nav::Later, next.map(|offset| Act::PagePart(Part::Pages { offset, first: end })), false);
        }
    }
}
