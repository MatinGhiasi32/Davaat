//! The shelf is a second view of the same accepted windows as the tabs. There
//! is no parallel tree, and selecting a destination never edits the library.
use super::browser::Browser;
use super::painter::Rgb;
use super::*;
use LibraryKind::{Notebook, Page, Section};

#[derive(Default)]
pub(crate) struct Shelf {
    pub open: bool,
    pub search: Option<search::Search>,
    pub backups: Option<backups::Panel>,
    pub tools: bool,
    pub bin: bool,
    pub book: Option<Id>,
    pub first: Option<usize>,
    pub picked: Option<LibraryRow>,
    pub moving: Option<LibraryRow>,
    pub creating: Option<LibraryKind>,
    pub active_color: Option<Rgb>,
    pub close_after_edit: bool,
}

impl Shelf {
    pub(crate) fn editing(&self) -> bool {
        self.picked.is_some() || self.creating.is_some()
    }
    pub(crate) fn close_row(&mut self) {
        self.close_after_edit = false;
        self.picked = None;
        self.creating = None;
        self.moving = None;
    }
    pub(super) fn page_editor(&self) -> bool {
        self.creating == Some(Page) || self.picked.as_ref().is_some_and(|r| r.kind == Page)
    }
    pub(super) fn geometry(&self, mut g: Geometry) -> Geometry {
        if self.open && !g.strip && !self.tools {
            let w = g.metrics.px(280);
            if g.panel.w > 0 && g.canvas.w - w < g.metrics.px(480) {
                if self.page_editor() {
                    return g;
                }
                g.panel.x += g.panel.w;
                g.panel.w = 0;
            }
            g.canvas.x = w;
            g.canvas.w = g.panel.x - w;
        }
        g
    }
}

impl Browser {
    pub(crate) fn geometry(&self, m: Metrics, width: i32, height: i32, controls_only: bool) -> Option<Geometry> {
        if self.studying() { return Geometry::study(m, width, height); }
        let mut g = self.ordinary_geometry(m, width, height, controls_only)?;
        if (self.pen_open() || self.chooser_open()) && !controls_only {
            // Keep the strip (and the paper's top) exactly as it was. Borrow
            // only the page-list width. A narrow shelf returns on dismissal.
            if width < m.px(1000) { g.canvas.x = 0; }
            g.panel.w = m.px(PANEL_W);
            g.panel.x = width - g.panel.w;
            g.canvas.w = g.panel.x - g.canvas.x;
        }
        Some(g)
    }
    pub(super) fn ordinary_geometry(&self, m: Metrics, width: i32, height: i32, controls_only: bool) -> Option<Geometry> {
        let regular = !controls_only && self.normal() && Geometry::fits_lists(m, width, height);
        let listed = !regular
            || self.shelf.tools
            || self.shelf.page_editor()
            || self.shelf.moving.as_ref().is_some_and(|r| r.kind == Page)
            || self.listed.unwrap_or(width >= m.px(1000));
        let g = Geometry::with_list(m, width, height, self.strip, listed)?;
        Some(if regular { self.shelf.geometry(g) } else { g })
    }
    // The left Notebooks shelf can be docked alongside the right page list.
    // Do not steal paper intended for another tool or an editor over that shelf.
    pub(crate) fn page_closes_shelf(&self, g: Geometry) -> bool {
        g.canvas.x > 0 && self.shelf.open && self.tab.is_none() && self.form.is_none() && !self.chooser_open()
            && self.shelf.search.is_none() && self.shelf.backups.is_none() && !self.shelf.bin
            && self.shelf.moving.is_none()
    }

    // Bind to the painted, selected notebook toggle. Finger taps use the normal
    // page gesture path: a pan or second finger cancels this candidate.
    pub(crate) fn shelf_paper(&self, scene: &Chrome, x: f64, y: f64) -> Option<usize> {
        if !self.page_closes_shelf(scene.geometry) || !scene.geometry.canvas.contains(x, y) { return None; }
        scene.cells.iter().position(|c| c.selected && c.action == Some(Act::Shelf))
    }

    pub(crate) fn compact_fallback(&mut self) {
        if self.shelf.open || self.shelf.editing() || self.shelf.moving.is_some() {
            self.close_shelf();
            self.shelf.close_row();
            self.shelf.tools = false;
        }
    }
    pub(crate) fn toggle_list(&mut self, g: Geometry) {
        self.leave_receipt();
        if self.chooser_open() {
            self.close_chooser();
            self.shelf.tools = false;
            if g.band.w < g.metrics.px(1000) {
                // Unlike Back, choosing the list dismisses the covered shelf.
                // Its hidden menu must not consume the next Escape.
                self.close_shelf();
                self.shelf.close_row();
            }
            self.listed = Some(true);
            return;
        }
        self.shelf.close_row();
        self.shelf.tools = false;
        self.listed = Some(g.panel.w == 0);
        if g.panel.w == 0 {
            if g.band.w < g.metrics.px(1000) {
                self.close_shelf();
            }
            self.follow_page_part();
        }
    }
    pub(super) fn close_shelf(&mut self) {
        self.shelf.search = None;
        if !self.transferring() { self.shelf.backups = None; }
        if self.shelf.bin {
            self.trash = false;
            self.retire_list();
        }
        self.shelf.open = false;
        self.shelf.bin = false;
        self.shelf.first = None;
    }
    pub(super) fn book(&self) -> Option<Id> {
        self.shelf.book.or_else(|| self.position.as_ref().map(|p| p.notebook.0))
    }
    pub(super) fn current_book(&self, id: Id) -> bool {
        self.book() == Some(id)
            && self.lists.rows(Notebook).is_some_and(|b| {
                b.snapshot.rows.iter().any(|r| r.id == id && r.parent.is_none() && r.deleted.is_none())
            })
    }
    pub(super) fn listed_section(&self) -> Option<&LibraryRow> {
        let parent = self.lists.rows(Page)?.parent?;
        let sections = self.lists.rows(Section)?;
        if sections.parent != self.book() || !self.current_book(sections.parent?) {
            return None;
        }
        sections.snapshot.rows.iter().find(|r| r.id == parent && r.parent == sections.parent && r.deleted.is_none())
    }
    // Export has no edit authority. A sibling may open its own export menu
    // without first selecting that page or activating its section.
    pub(super) fn exportable_row(&self, row: &LibraryRow) -> bool {
        let Some(list) = self.lists.rows(row.kind) else { return false };
        row.deleted.is_none() && row.parent.is_some() && row.parent == list.parent
            && list.snapshot.rows.contains(row) && match row.kind {
                Notebook => false,
                Section => self.book() == row.parent && (self.shelf.open || self.tab_menu(row.id)),
                Page => self.position.as_ref().is_some_and(|p| {
                    self.book() == Some(p.notebook.0) && row.parent == Some(p.section.0)
                }) || self.listed_section().is_some_and(|r| row.parent == Some(r.id)),
            }
    }
    // A row menu belongs to the displayed row, not necessarily the open paper.
    // Re-check the accepted owner window on every edit, including confirmation.
    pub(super) fn listed_row(&self, row: &LibraryRow) -> bool {
        if row.kind == Notebook {
            self.shelf.open && row.parent.is_none() && row.deleted.is_none()
                && self.lists.rows(Notebook).is_some_and(|b| b.snapshot.rows.contains(row))
        } else {
            self.exportable_row(row)
        }
    }
    pub(crate) fn route_at(
        &mut self,
        g: Geometry,
        action: Act,
        controls_only: bool,
        create: Option<(LibraryKind, Id)>,
    ) -> Option<LibraryAction> {
        if self.studying() || matches!(action, Act::Study(_)) { return None; }
        if !controls_only && matches!(action, Act::Found(_) | Act::MoreResults(_) | Act::EarlierResults(_) | Act::AllStars) {
            return self.find_action(g, action);
        }
        if let Act::Star { id, starred } = action {
            if controls_only || self.form.is_some() || self.shelf.moving.is_some() || self.moving.is_some() || self.trash {
                return None;
            }
            let valid = |row: &&LibraryRow| row.kind == Page && row.id == id && row.starred != starred && row.deleted.is_none();
            if self.shelf.editing() {
                let row = self.shelf.picked.as_ref().filter(valid).filter(|r| self.listed_row(r))?;
                self.page_anchor = Some(super::browser::PageAnchor::Star(LibraryRow { starred, ..row.clone() }));
            } else {
                let row = self.selected.as_ref().filter(valid)?;
                let list = self.list.snapshot()?;
                if !list.rows.contains(row) { return None; }
                self.page_anchor = Some(super::browser::PageAnchor::Manage {
                    section: row.parent?, offset: self.offset, focus: Some(id),
                });
            }
            return Some(LibraryAction::SetStarred { id, starred });
        }
        if let Act::Fold {id, folded, first} = action {
            if controls_only || self.form.is_some() || self.shelf.moving.is_some() || self.moving.is_some() { return None; }
            let column = self.normal() && Geometry::fits_lists(g.metrics,g.client().w,g.client().h);
            let s = if column { self.lists.rows(Page)?.snapshot } else { self.list.snapshot()? };
            let group = subpages::group(s,id)?;
            let section = s.rows.iter().find(|r| r.id == id && r.kind == Page)?.parent?;
            if group.folded == folded { return None; }
            self.page_anchor = Some(if column { super::browser::PageAnchor::Column {section,first} }
                else { super::browser::PageAnchor::Manage {section,offset:first,focus:None} });
            return Some(LibraryAction::SetPageFold {id,folded});
        }
        if g.band.w < g.metrics.px(1000) && self.shelf.open {
            // A covered shelf returns on its own button just as on Back.
            if self.chooser_open() && action == Act::Shelf {
                self.close_chooser();
                return None;
            }
            if matches!(action, Act::Section(..)) {
                self.close_shelf();
            }
            if matches!(action, Act::Confirm) && self.shelf.creating == Some(Section) {
                self.shelf.close_after_edit = true;
            }
        }
        self.route(action, controls_only, create)
    }
    fn toggle_menu(&mut self, row: LibraryRow) {
        self.shelf.picked = (self.shelf.picked.as_ref() != Some(&row)).then_some(row);
        self.shelf.first = None;
        self.reset_page_scroll();
        self.first = None;
    }
    pub(super) fn inline_action(&mut self, action: Act) -> Option<LibraryAction> {
        match action {
            Act::Sections(id) if self.book() != Some(id) => return None,
            Act::Shelf | Act::Sections(_) => {
                if self.shelf.moving.as_ref().is_some_and(|r| r.kind != Page) {
                    return None;
                }
                let close = action == Act::Shelf && self.shelf.open;
                self.shelf.picked = None;
                self.close_shelf();
                self.shelf.open = !close;
            }
            Act::Utilities => {
                self.close_chooser();
                self.strip = false;
                self.close_shelf();
                self.shelf.close_row();
                self.shelf.tools = true;
                self.panel_page = 0;
            }
            Act::ShelfBin => {
                self.shelf.bin = !self.shelf.bin;
                self.trash = self.shelf.bin;
                self.shelf.first = None;
                self.shelf.close_row();
                self.clear_list(0);
            }
            Act::PagePart(Part::Shelf(first)) => {
                self.shelf.picked = None;
                self.shelf.first = Some(first);
            }
            Act::PagePart(Part::Window(kind, offset)) => {
                self.shelf.picked = None;
                self.lists.show_part(kind, offset);
                self.shelf.first = (kind == Notebook).then_some(0);
            }
            Act::ShelfBook(row)
                if row.kind == Notebook
                    && row.deleted.is_none()
                    && self.lists.rows(Notebook)?.snapshot.rows.contains(&row) =>
            {
                self.shelf.picked = None;
                self.shelf.first = None;
                if self.book() != Some(row.id) {
                    self.shelf.book = Some(row.id);
                    self.lists.show_notebook(row.id);
                    if let Some(p) = self.position.as_ref().filter(|p| p.notebook.0 == row.id) {
                        self.lists.reveal(Section, p.section.0);
                        self.lists.show_section(p.section.0);
                        if let Some(page) = self.scope.and_then(|scope| scope.page) {
                            self.lists.reveal(Page, page);
                        }
                        self.reset_page_scroll();
                        self.first = None;
                    }
                }
            }
            Act::ExportMenu(row) if self.listed_row(&row) => self.toggle_menu(row),
            Act::OpenPageMenu(row) | Act::ShelfDots(row) if self.listed_row(&row) => self.toggle_menu(row),
            Act::NamedPage(id) if self.listed_section()?.id == id => {
                self.shelf.tools = false;
                self.shelf.close_row();
                self.listed = Some(true);
                self.shelf.creating = Some(Page);
                self.form(FormKind::New(Page, Some(id)), "");
            }
            Act::NewSection(book) if self.current_book(book) && self.lists.rows(Section)?.parent == Some(book) => {
                if self.shelf.bin {
                    self.close_shelf();
                }
                self.shelf.close_row();
                self.shelf.tools = false;
                self.shelf.first = None;
                return Some(LibraryAction::NewSection { book });
            }
            Act::NewBook => {
                self.shelf.close_row();
                self.shelf.first = None;
                self.shelf.creating = Some(Notebook);
                self.form(FormKind::New(Notebook, None), "");
            }
            Act::Move => {
                let mut row = self.shelf.picked.take().filter(|r| self.listed_row(r))?;
                if row.kind == Page {
                    row.color = self.shelf.active_color.unwrap_or(row.color);
                }
                self.shelf.moving = Some(row);
            }
            Act::Put(parent, placement) => {
                let source = self.shelf.moving.as_ref()?;
                let rows = self.lists.rows(source.kind)?;
                if rows.parent != parent
                    || match source.kind {
                        Notebook => parent.is_some(),
                        Section => !self.current_book(parent?),
                        Page => self.listed_section()?.id != parent?,
                    }
                {
                    return None;
                }
                if let Placement::Before(id) = placement {
                    if !rows.snapshot.is_move_anchor(source.id, parent, id) {
                        return None;
                    }
                }
                return Some(LibraryAction::Move { id: source.id, parent, placement });
            }
            Act::Cancel => {
                if let Some(source) = self.shelf.moving.as_ref() {
                    if source.kind == Page {
                        if let Some(p) = &self.position {
                            self.shelf.book = None;
                            self.lists.reveal(Notebook, p.notebook.0);
                            self.lists.show_notebook(p.notebook.0);
                            self.lists.reveal(Section, p.section.0);
                            self.show_section(p.section.0);
                        }
                    } else if let Some(book) = source.parent {
                        self.shelf.book = Some(book);
                        self.lists.reveal(Notebook, book);
                        if self.lists.rows(Section).is_none_or(|s| s.parent != Some(book)) {
                            self.lists.show_notebook(book);
                        }
                        self.lists.reveal(Section, source.id);
                    }
                }
                self.leave_form();
                self.shelf.close_row();
            }
            Act::Confirm => {
                let form = self.form.as_ref()?;
                match form.kind {
                    FormKind::TabSection(book)
                        if self.current_book(book) && self.lists.rows(Section)?.parent == Some(book) =>
                    {
                        ()
                    }
                    FormKind::New(Page, Some(id)) if self.listed_section()?.id == id => (),
                    FormKind::New(Notebook, None) if self.lists.rows(Notebook).is_some() => (),
                    FormKind::Delete(id) | FormKind::Rename(id) | FormKind::ReplaceClipped(id)
                        if self.shelf.picked.as_ref().is_some_and(|r| r.id == id && self.listed_row(r)) =>
                    {
                        ()
                    }
                    _ => return None,
                }
                match form.confirm() {
                    Ok(a) => return Some(a),
                    Err(e) => self.status = Status::Warning(e),
                }
            }
            Act::Rename | Act::Delete | Act::Indent | Act::Outdent => {
                let row = self.shelf.picked.clone().filter(|r| self.listed_row(r))?;
                let id = row.id;
                match action {
                    Act::Rename => self.rename(&row),
                    Act::Delete => self.form(FormKind::Delete(id), &pages::name(&row)),
                    Act::Indent => return Some(LibraryAction::Indent { id }),
                    _ => return Some(LibraryAction::Outdent { id }),
                }
            }
            _ => (),
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Tile {
    Title,
    FindIcon,
    Duplicate,
    BackupLink,
    Backup(backups::Icon),
    Bring,
    Progress,
    Notice,
    FindField,
    FindClose,
    FindHeading,
    Star(bool),
    Found(LibraryKind, Rgb, bool, bool),
    Back,
    Page(i32, bool),
    Book(Rgb, bool),
    Section(Rgb, bool),
    Add(bool),
    Bin,
    More,
    Dots(bool),
    Band(Option<Rgb>, bool),
    Export { compact: bool },
    Format { compact: bool },
    Rename(LibraryKind),
    Move(LibraryKind),
    Indent,
    Outdent,
    Delete(LibraryKind),
    Field(Rgb),
    TabPopup,
    TabColor(Rgb),
    TabMore,
    Done(Rgb),
    Cancel,
    Question,
    Confirm,
    Moving { empty: bool },
    Cross,
    Destination(usize, Rgb),
    Line(Rgb, LibraryKind),
    End(LibraryKind),
    Deleted(LibraryKind, Rgb),
    Recover,
}
