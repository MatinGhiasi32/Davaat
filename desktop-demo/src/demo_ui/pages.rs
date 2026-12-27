//! The normal focus path. Each cell binds to a row of the accepted snapshot, never
//! to a row number in a future reply. The older browser remains available via Books.
use super::painter::{Rgb, EDGE};
use super::*;
use nightink::library::{LibraryLists, ListRows, MAX_LIBRARY_ROWS};

#[derive(PartialEq, Debug)]
pub(super) enum Nav {
    Menu,
    Book(Rgb),
    Tab { color: Rgb, left: Rgb, right: Rgb },
    Plus,
    Overflow,
    Up,
    Down,
    Count,
    List,
    Message,
    New,
    Page { indent: i32, flag: Rgb },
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
    pub books: Option<ListRows<'a>>,
    pub sections: Option<ListRows<'a>>,
    pub pages: Option<ListRows<'a>>,
}
impl<'a> Lists<'a> {
    pub(crate) fn from_owner(lists: &'a LibraryLists) -> Self {
        Self {
            books: lists.rows(LibraryKind::Notebook),
            sections: lists.rows(LibraryKind::Section),
            pages: lists.rows(LibraryKind::Page),
        }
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
    pub(crate) fn measure(lists: &Lists<'_>, mut advance: impl FnMut(&str) -> i32) -> Self {
        let mut widths = Vec::new();
        for window in [&lists.books, &lists.sections].into_iter().flatten() {
            for row in &window.snapshot.rows {
                widths.push((row.id, advance(&name(row))));
            }
        }
        Self { tabs: widths, ..Self::default() }
    }
    fn get(&self, id: Id) -> i32 {
        self.tabs.iter().find(|r| r.0 == id).map_or(0, |r| r.1)
    }
}

fn name(row: &LibraryRow) -> String {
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
        let role = if nav == Nav::New && action.is_none() { Role::Disabled } else { Role::Info };
        let cell = self.add(rect, text, role, action);
        cell.selected = selected;
        if matches!(nav, Nav::Up | Nav::Down) { cell.intent = Some(Intent::PageStep(nav == Nav::Down)); }
        cell.nav = Some(nav);
    }
}

impl Panel<'_> {
    pub(crate) fn notebook(
        self,
        g: Geometry,
        lists: &Lists<'_>,
        widths: &Widths,
        first: Option<usize>,
        warning: bool,
    ) -> Chrome {
        let mut out = Chrome { targets: Default::default(), section_line: None, geometry: g, cells: vec![], has_bitmap: true };
        let position = self.position.expect("normal page scene needs its accepted position");
        let sections = lists.sections.as_ref().filter(|s| s.parent == Some(position.notebook.0));
        let active = sections.and_then(|rows| rows.snapshot.rows.iter().find(|r| r.id == position.section.0));
        let color = active.map_or(EDGE, |row| row.color);
        out.section_line = active.map(|r| super::page_paint::colors(r.color).0);
        if self.lost > 0 {
            self.context(&mut out, warning, 0, widths);
        }
        self.band(&mut out);
        if g.strip {
            if self.lost == 0 {
                self.chain(&mut out, position, lists.pages.as_ref(), color, widths.path[1]);
            }
            return out;
        }
        if self.lost == 0 {
            self.tabs(&mut out, position, lists.books.as_ref(), sections, widths, warning);
        }
        if g.panel.w > 0 {
            if let Some(rows) = lists.pages.as_ref() {
                Self::column(&mut out, position, rows, sections, color, first);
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
        let left = m.px(112);
        let Some(right) = out.cells.iter().find(|c| matches!(c.action, Some(Act::Lasso))).map(|c| c.rect.x) else {
            return;
        };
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
        books: Option<&ListRows<'_>>,
        sections: Option<&ListRows<'_>>,
        widths: &Widths,
        warning: bool,
    ) {
        let g = out.geometry;
        let m = g.metrics;
        let w = g.band.w;
        let row = Box2 { x: 0, y: g.band.h, w, h: g.canvas.y - g.band.h };
        let steps = w - m.px(224);
        let page = |id| Act::Page(LibraryAction::SelectPage { id });
        out.nav(Box2 { x: steps, w: m.px(44), ..row }, "", Nav::Up, p.previous.map(page), false);
        out.nav(
            Box2 { x: steps + m.px(44), w: w - m.px(96) - steps - m.px(44), ..row },
            format!("{} of {}", p.index + 1, p.total),
            Nav::Count,
            None,
            false,
        );
        out.nav(Box2 { x: w - m.px(96), w: m.px(44), ..row }, "", Nav::Down, p.next.map(page), false);
        out.nav(Box2 { x: w - m.px(48), w: m.px(40), ..row }, "", Nav::List, Some(Act::ToggleList), g.panel.w > 0);
        let reserve = if w >= m.px(1000) { m.px(216) } else { 0 };
        let message = if self.ink_selected && !warning { "Tap a pen to recolour" } else { self.status };
        if !message.is_empty() && (warning || reserve > 0) {
            let left = if reserve == 0 { m.px(12) } else { steps - reserve };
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
        let book = books.and_then(|r| r.snapshot.rows.iter().find(|r| r.id == p.notebook.0));
        let book_width = (widths.get(p.notebook.0) + m.px(76)).clamp(m.px(90), m.px(220)).min(limit - m.px(148));
        out.nav(
            Box2 { w: book_width, ..row },
            &p.notebook.1,
            Nav::Book(book.map_or(EDGE, |r| r.color)),
            Some(Act::Books),
            false,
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
            out.nav(Box2 { x, w: m.px(44), ..row }, "", Nav::Overflow, Some(Act::Sections(p.notebook.0)), false);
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
                let nav = Nav::Tab { color: r.color, left: quiet(i.wrapping_sub(1)), right: quiet(i + 1) };
                out.nav(Box2 { x, w, ..row }, name(r), nav, Some(Act::Section(r.id)), selected);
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
        let section = sections.and_then(|rows| rows.snapshot.rows.iter().find(|r| {
            r.id == parent && r.kind == LibraryKind::Section && r.parent == Some(p.notebook.0) && r.deleted.is_none()
        }));
        let new = if current {
            Some(Act::Page(LibraryAction::NewPage))
        } else {
            section.map(|_| Act::Page(LibraryAction::NewPageIn { section: parent }))
        };
        out.nav(
            Box2 { x: col.x + m.px(12), y: col.y + m.px(12), w: col.w - m.px(24), h: m.px(44) },
            "New page",
            Nav::New,
            new,
            false,
        );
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
        if first.is_none() && current && (base..stop).contains(&p.index) {
            let last_fits = stop - base + usize::from(base > 0) + usize::from(has_next) <= capacity;
            if !last_fits && p.index - base >= capacity - 1 - usize::from(base > 0) {
                start = (p.index - stride / 2).max(base);
                if !has_next {
                    start = start.min(stop - (capacity - 1));
                }
            }
        }
        if start > 0 {
            let offset = if start > base { base } else { base.saturating_sub(MAX_LIBRARY_ROWS) };
            let first = start.saturating_sub(stride).max(offset);
            out.nav(row, format!("{start} earlier pages"), Nav::Earlier, Some(Act::PagePart { offset, first }), false);
            row.y += row.h;
        }
        let room = capacity - usize::from(start > 0);
        let more = stop - start > room || has_next;
        let end = stop.min(start + room - usize::from(more));
        for (index, r) in list.indexed().skip(start - base).take(end - start) {
            let open = current && index == p.index && s.page == Some(r.id);
            let nav = Nav::Page { indent: r.level.clamp(0, 2) as i32, flag: color };
            let action = Act::Page(LibraryAction::SelectPage { id: r.id });
            out.nav(Box2 { w: row.w - if open { m.px(58) } else { 0 }, ..row }, name(r), nav, Some(action), open);
            if open {
                out.nav(
                    Box2 { x: row.x + row.w - m.px(58), w: m.px(44), ..row },
                    "",
                    Nav::Dots,
                    Some(Act::OpenPageMenu(r.clone())),
                    false,
                );
            }
            row.y += row.h;
        }
        if more {
            let next = if end < stop { Some(base) } else { s.next_offset };
            let text = if next.is_none() {
                "More pages cannot be shown".into()
            } else if current && p.total > end {
                format!("{} more pages", p.total - end)
            } else {
                "More pages".into()
            };
            out.nav(row, text, Nav::Later, next.map(|offset| Act::PagePart { offset, first: end }), false);
        }
    }
}
