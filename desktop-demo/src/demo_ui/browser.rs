//! Platform-independent browser and action routing shared by the shell and real owner tests.
use super::pages::{Lists, Widths};
use super::*;
use crate::demo_lifecycle::control_list::ControlList;
use nightink::demo_bridge::{LibraryResult, LibraryScope, LibraryVersion};
use nightink::library::{LibraryLists, LibraryQuery};

#[derive(Default)]
pub(crate) struct Browser {
    scope: Option<LibraryScope>,
    chain: Vec<(Id, String)>,
    pub(crate) trash: bool,
    pub(crate) offset: usize,
    pub(crate) panel_page: usize,
    pub(crate) strip: bool,
    pub(crate) prefer_strip: bool, // Only an explicit Show/Hide changes the user's choice.
    pub(crate) revision: u64,
    pub(crate) list: ControlList, // Old forms, move destinations, bin and owner-proved recovery only.
    pub(crate) lists: LibraryLists,
    pub(crate) querying_lists: bool, // One outstanding route until its exact keyed reply is drained.
    pub(crate) widths: Widths,
    pub(crate) measured: Option<Metrics>,
    first: Option<usize>,
    pub(crate) listed: Option<bool>,
    pub(crate) browsing: bool,
    pub(crate) section_pending: Option<Id>,
    pub(crate) creating_section: bool,
    restore_strip: bool,
    pub(crate) action_pending: bool,
    pub(crate) new_page_pending: bool,
    pub(crate) position: Option<nightink::library::PagePosition>,
    selected: Option<LibraryRow>,
    pub(crate) moving: Option<LibraryRow>,
    pub(crate) form: Option<Form>,
    pub(crate) status: Status,
    pub(crate) query_status: Status,
}
impl Browser {
    pub(crate) fn from_tab_plus(&self, action: &LibraryAction) -> bool {
        // The narrow utility browser is not a tab, even when browsing is false.
        let Some(Form { kind: FormKind::TabSection(book), .. }) = &self.form else { return false };
        self.position.as_ref().is_some_and(|p| p.notebook.0 == *book)
            && matches!(action, LibraryAction::Create { kind: LibraryKind::Section, parent: Some(id), .. } if id == book)
    }

    pub(crate) fn finish_form_action(&mut self, result: &LibraryResult) {
        let section = self.section_pending.take();
        let new_section = std::mem::take(&mut self.creating_section);
        if let LibraryResult::Action(Ok(receipt)) = result {
            self.leave_form();
            // Selecting an empty section leaves the old page, line and tab active.
            if let Some(id) = if new_section { receipt.created } else { section } {
                self.show_section(id);
            }
        }
    }

    pub(crate) fn normal(&self) -> bool {
        !self.browsing && self.position.is_some() && self.form.is_none() && self.moving.is_none() && !self.trash
    }
    pub(crate) fn show_section(&mut self, id: Id) {
        self.first = None;
        self.listed = Some(true);
        self.lists.show_section(id);
        if let Some(p) = self.position.as_ref().filter(|p| p.section.0 == id) {
            use nightink::library::MAX_LIBRARY_ROWS;
            self.lists.show_part(LibraryKind::Page, p.index / MAX_LIBRARY_ROWS * MAX_LIBRARY_ROWS);
        }
    }
    pub(crate) fn follow_page_part(&mut self) {
        use nightink::library::MAX_LIBRARY_ROWS;
        self.first = None;
        let Some(p) = &self.position else { return };
        let offset = p.index / MAX_LIBRARY_ROWS * MAX_LIBRARY_ROWS;
        if self.lists.rows(LibraryKind::Page).is_some_and(|r| r.parent == Some(p.section.0) && r.offset != offset) {
            self.lists.show_part(LibraryKind::Page, offset);
        }
    }
    pub(crate) fn leave_form(&mut self) {
        if self.form.take().is_some() && std::mem::take(&mut self.restore_strip) {
            self.strip = true;
        }
    }
    fn parent(&self) -> Option<Id> {
        self.chain.last().map(|row| row.0)
    }
    fn kind(&self) -> LibraryKind {
        match self.chain.len() {
            0 => LibraryKind::Notebook,
            1 => LibraryKind::Section,
            _ => LibraryKind::Page,
        }
    }
    pub(crate) fn query(&self) -> LibraryQuery {
        if self.trash {
            LibraryQuery::Trash { offset: self.offset, limit: ROWS }
        } else {
            LibraryQuery::Children { parent: self.parent(), offset: self.offset, limit: ROWS }
        }
    }
    pub(crate) fn clear_list(&mut self, offset: usize) {
        self.offset = offset;
        self.retire_list();
        self.selected = None;
        self.leave_form();
    }
    pub(crate) fn retire_list(&mut self) {
        self.list.retire();
        self.query_status = Status::default();
    }
    fn moving_here(&self) -> bool {
        !self.trash && self.moving.as_ref().is_some_and(|r| r.kind == self.kind())
    }
    pub(crate) fn form(&mut self, kind: FormKind, text: &str) {
        self.panel_page = 0;
        self.restore_strip = std::mem::take(&mut self.strip);
        self.form = Some(Form::new(kind, text));
    }
    pub(crate) fn controls_create(&self, current: Option<Id>) -> Option<(LibraryKind, Id)> {
        self.list.controls_create(self.query(), self.kind(), current)
    }
    pub(crate) fn scene(
        &self,
        geometry: Geometry,
        pdf_mode: ExportMode,
        palette: Option<&PenPalette>,
        paper: Look,
        eraser: Eraser,
        lasso: Lasso,
        selection: Option<&[Id]>,
        lost: usize,
        unavailable: Option<&'static str>,
    ) -> Chrome {
        let controls_only = palette.is_none();
        let controls_create = if controls_only && unavailable.is_none() {
            self.controls_create(None)
        } else if controls_only {
            self.list.snapshot().and_then(|s| s.page).and_then(|p| self.controls_create(Some(p)))
        } else {
            None
        };
        let can_create = if controls_only { controls_create.is_some() } else { !self.trash && self.moving.is_none() };
        let title = if self.trash {
            "Recycle bin".into()
        } else {
            self.chain.last().map_or_else(|| "Notebooks".into(), |(_, name)| name.clone())
        };
        let form = self.form.as_ref().filter(|f| {
            !controls_only
                || matches!(f.kind,
            FormKind::New(kind, Some(parent)) if controls_create == Some((kind, parent)))
        });
        let showing_open = !controls_only
            && !self.trash
            && self.moving.is_none()
            && self.position.as_ref().is_some_and(|p| self.parent() == Some(p.section.0));
        let status = if self.status.text().is_empty() || self.query_status.panel().1 && !self.status.panel().1 {
            self.query_status
        } else {
            self.status
        };
        let (text, warning) = status.panel();
        let panel = Panel {
            position: self.position.as_ref(),
            eraser,
            lasso,
            ink_selected: selection.is_some(),
            lost,
            pdf_mode,
            title: if showing_open { String::new() } else { title },
            snapshot: self.list.snapshot(),
            palette,
            paper,
            unavailable,
            status: text,
            form,
            trash: self.trash,
            can_create,
            prior_items: self.offset != 0,
            moving: self.moving.is_some(),
            moving_here: self.moving_here(),
            selected: self.selected.as_ref().filter(|row| self.list.snapshot().is_some_and(|s| s.rows.contains(row))),
        };
        let mut scene = if !controls_only
            && self.normal()
            && Geometry::fits_lists(geometry.metrics, geometry.client().w, geometry.client().h)
        {
            panel.notebook(geometry, &Lists::from_owner(&self.lists), &self.widths, self.first, warning)
        } else {
            let section = if !self.trash && self.kind() == LibraryKind::Page { self.parent() } else { None };
            panel.browser_scene(geometry, self.panel_page, warning, &self.widths, section)
        };
        // Freeze the operation context with this scene. The paint callback must
        // never consult a later selection, activation or browser window.
        scene.targets.scope = self.scope;
        scene.targets.ink = selection.map(|ids| {
            let mut ids = std::rc::Rc::<[Id]>::from(ids);
            std::rc::Rc::make_mut(&mut ids).sort_unstable();
            ids
        });
        scene.targets.section = self.position.as_ref().map(|p| p.section.0);
        scene.targets.parent = self.parent();
        scene.targets.trash = self.trash;
        scene.targets.selected = self.selected.as_ref().map(|r| r.id);
        scene.targets.moving = self.moving.as_ref().map(|r| r.id);
        scene.targets.pen = palette.map(|p| p.selected());
        scene
    }

    pub(crate) fn follow(&mut self, version: LibraryVersion, changed_scope: bool) {
        let follow = changed_scope || self.revision == 0 || self.new_page_pending;
        self.scope = Some(version.scope);
        self.lists.follow(&version);
        self.first = None;
        self.measured = None;
        if follow {
            self.browsing = false;
        }
        self.revision = version.revision;
        self.position = version.position;
        if let Some(p) = self.position.as_ref().filter(|_| follow) {
            let (chain, offset) = crate::demo_ui::page_list(p);
            self.chain = chain;
            self.trash = false;
            self.panel_page = crate::demo_ui::FOLLOW_PAGE;
            self.clear_list(offset);
        } else {
            self.clear_list(0);
        }
        self.moving = None;
    }

    pub(crate) fn toggle_strip(&mut self) {
        self.strip = !self.strip;
        self.prefer_strip = self.strip;
        if !self.strip && self.normal() {
            self.follow_page_part();
        }
    }

    fn pick(&mut self, row: LibraryRow) {
        self.browsing = true;
        self.selected = Some(row);
        self.status = Status::Info("Choose an action for this item");
    }

    // Only the shell submits the resulting action, under its current paint and owner guards.
    pub(crate) fn route(
        &mut self,
        action: Act,
        controls_only: bool,
        controls_create: Option<(LibraryKind, Id)>,
    ) -> Option<LibraryAction> {
        let mut mutation = None;
        match action {
            Act::ReturnToPages => {
                self.browsing = false;
                self.trash = false;
                self.follow_page_part();
                if let Some(p) = &self.position {
                    let (chain, offset) = crate::demo_ui::page_list(p);
                    self.chain = chain;
                    self.clear_list(offset);
                    self.panel_page = crate::demo_ui::FOLLOW_PAGE;
                }
            }
            Act::Sections(id) => {
                let Some(p) = self.position.as_ref().filter(|p| p.notebook.0 == id) else { return None };
                self.chain = vec![p.notebook.clone()];
                self.browsing = true;
                self.clear_list(0);
                self.panel_page = 0;
            }
            Act::Section(id) => mutation = Some(self.lists.section_action(id)),
            Act::NewSection(id) => self.form(FormKind::TabSection(id), ""),
            Act::PagePart { offset, first } => {
                if self.lists.rows(LibraryKind::Page).is_none_or(|rows| rows.offset != offset) {
                    self.lists.show_part(LibraryKind::Page, offset);
                }
                self.first = Some(first);
            }
            Act::Books => {
                self.browsing = true;
                self.chain.clear();
                self.trash = false;
                self.clear_list(0);
                self.panel_page = 0;
            }
            Act::Up => {
                self.chain.pop();
                self.trash = false;
                self.clear_list(0);
                self.panel_page = 0;
            }
            Act::Trash => {
                self.trash = true;
                self.clear_list(0);
                self.panel_page = 0;
            }
            Act::Prev => self.clear_list(self.offset.saturating_sub(ROWS)),
            Act::Next => {
                if let Some(offset) = self.list.snapshot().and_then(|s| s.next_offset) {
                    self.clear_list(offset);
                }
            }
            Act::Page(action) => mutation = Some(action),
            Act::Open(row) if row.kind == LibraryKind::Page => {
                mutation = Some(LibraryAction::SelectPage { id: row.id });
            }
            Act::Open(row) if self.chain.len() < 2 => {
                self.chain.push((row.id, row.name));
                self.clear_list(0);
                self.panel_page = 0;
            }
            Act::Open(_) => return None,
            Act::OpenPageMenu(row) => {
                // Only the dots on the open notebook page enter its utility window.
                let (chain, offset) = page_list(self.position.as_ref()?);
                self.chain = chain;
                self.clear_list(offset);
                self.panel_page = 0;
                self.pick(row);
            }
            Act::Pick(row) => {
                // Manage belongs to the displayed utility window, even on a narrow
                // client where we entered that window automatically, without Books.
                if self.list.snapshot()?.rows.contains(&row) {
                    self.pick(row);
                }
            }
            Act::New => {
                let (kind, parent) = if let Some((kind, parent)) = controls_create {
                    (kind, Some(parent))
                } else {
                    (self.kind(), self.parent())
                };
                self.form(FormKind::New(kind, parent), "");
            }
            Act::Rename => {
                if let Some(row) = self.selected.clone() {
                    self.form(FormKind::Rename(row.id), if row.name_truncated { "" } else { &row.name });
                }
            }
            Act::Delete => {
                if let Some(row) = self.selected.as_ref() {
                    self.form(FormKind::Delete(row.id), "");
                }
            }
            Act::Restore(id) => {
                mutation =
                    Some(if controls_only { LibraryAction::Restore { id } } else { LibraryAction::RestoreGroup { id } })
            }
            Act::Indent => {
                if let Some(row) = &self.selected {
                    mutation = Some(LibraryAction::Indent { id: row.id });
                }
            }
            Act::Outdent => {
                if let Some(row) = &self.selected {
                    mutation = Some(LibraryAction::Outdent { id: row.id });
                }
            }
            Act::Move => {
                self.moving = self.selected.take();
                self.status = Status::Info("Browse to a destination, then choose Before or End");
            }
            Act::Place(placement) => {
                if let Some(row) = self.moving.as_ref() {
                    mutation = Some(LibraryAction::Move { id: row.id, parent: self.parent(), placement });
                }
            }
            Act::Cancel => {
                if self.form.is_none() {
                    self.moving = None;
                }
                self.leave_form();
                self.status = Status::Info("Cancelled");
            }
            Act::Confirm => {
                if let Some(form) = self.form.as_ref() {
                    match form.confirm() {
                        Ok(action) => mutation = Some(action),
                        Err(message) => self.status = Status::Warning(message),
                    }
                }
            }
            _ => unreachable!("not a browser action"),
        }
        mutation
    }
}
