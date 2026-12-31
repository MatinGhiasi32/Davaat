//! Platform-independent browser and action routing shared by the shell and real owner tests.
use super::pages::{Lists, Widths};
use super::*;
use crate::demo_lifecycle::control_list::ControlList;
use nightink::demo_bridge::{LibraryResult, LibraryScope, LibraryVersion};
use nightink::library::{LibraryLists, LibraryQuery};

// A five-row Manage offset is never a 64-row column offset, even in the same section.
pub(crate) enum PageAnchor {
    Manage { section: Id, offset: usize, focus: Option<Id> },
    Column { section: Id, first: usize },
    Star(LibraryRow),
    Shelf(usize),
}

#[derive(Default)]
pub(crate) struct Browser {
    pub(super) scope: Option<LibraryScope>,
    pub(super) export_open: bool,
    pub(crate) picture_available: bool,
    pub(super) shapes_open: bool,
    pub(super) shape_anchor: Option<Shape>,
    pub(super) paper_open: bool,
    pub(super) paper_pane: paper_picker::Pane,
    pub(crate) paper_hints: nightink::demo_bridge::PaperHints,
    setup: bool,
    pub(crate) study: Option<crate::demo_bitmap::study::Study>,
    pub(super) study_hint: &'static str,
    pub(super) study_paper: bool,
    pub(super) room_seen: bool,
    pub(crate) overview: overview::Overview,
    pub(crate) previous_view: Option<crate::view_navigation::JumpOrigin>,
    pub(crate) page_cuts: bool,
    pub(crate) camera_since: Option<std::time::SystemTime>,
    pub(super) last_shape: Option<Shape>,
    first_pen: usize,
    pub(crate) toolbar: Tab,
    pub(crate) receipt: Option<crate::pdf_export::Receipt>,
    chain: Vec<(Id, String)>,
    pub(crate) trash: bool,
    pub(crate) offset: usize,
    pub(crate) panel_page: usize,
    pub(crate) strip: bool,
    pub(crate) prefer_strip: bool, // Only an explicit Show/Hide changes the user's choice.
    pub(crate) revision: u64,
    pub(crate) list: ControlList, // Old forms, move destinations, bin and owner-proved recovery only.
    pub(crate) lists: LibraryLists,
    pub(crate) querying_search: bool,
    pub(crate) opening_match: Option<search::OpeningMatch>,
    pub(crate) querying_lists: bool, // One outstanding route until its exact keyed reply is drained.
    pub(crate) widths: Widths,
    pub(crate) measured: Option<Metrics>,
    pub(crate) shelf: shelf::Shelf,
    pub(super) first: Option<usize>,
    pub(crate) listed: Option<bool>,
    pub(crate) browsing: bool,
    pub(crate) section_pending: Option<Id>,
    pub(crate) creating_section: bool,
    pub(super) tab: Option<sections::Tab>,
    restore_strip: bool,
    pub(crate) pen_redraw: bool, // Wait for a staged outside edit to leave the offer queue.
    pub(crate) action_pending: bool,
    pub(crate) new_page_pending: bool,
    pub(crate) duplicating: bool,
    pub(crate) restore_message: String,
    pub(crate) moved_to: Option<String>,
    pub(crate) page_anchor: Option<PageAnchor>,
    focus: Option<Id>,
    pub(crate) position: Option<nightink::library::PagePosition>,
    pub(super) selected: Option<LibraryRow>,
    pub(crate) moving: Option<LibraryRow>,
    pub(crate) form: Option<Form>,
    pub(crate) status: Status,
    pub(crate) query_status: Status,
}
impl Browser {
    pub(crate) fn destination(&self, action: &LibraryAction) -> Option<Id> {
        match *action {
            LibraryAction::OpenSection { id, .. } => Some(id),
            LibraryAction::SelectSection { id, .. } | LibraryAction::NewPageIn { section: id } => Some(id),
            LibraryAction::Create { kind: LibraryKind::Page, parent, .. }
                if self.shelf.creating == Some(LibraryKind::Page) =>
            {
                parent
            }
            _ => None,
        }
    }
    pub(crate) fn from_tab_plus(&self, action: &LibraryAction) -> bool {
        if let LibraryAction::NewSection { book } = action { return self.book() == Some(*book); }
        // The narrow utility browser is not a tab, even when browsing is false.
        let Some(Form { kind: FormKind::TabSection(book), .. }) = &self.form else { return false };
        self.book() == Some(*book)
            && matches!(action, LibraryAction::Create { kind: LibraryKind::Section, parent: Some(id), .. } if id == book)
    }

    pub(crate) fn finish_form_action(&mut self, result: &LibraryResult) {
        let open_created = std::mem::take(&mut self.new_page_pending);
        let anchor = self.page_anchor.take();
        self.finish_find(result);
        let section = self.section_pending.take();
        let new_section = std::mem::take(&mut self.creating_section);
        if self.tab.is_some() && self.finish_tab(result, section.is_some()) { return; }
        if let LibraryResult::Action(Ok(receipt)) = result {
            if receipt.created.is_some() && self.kind() == LibraryKind::Page && self.shelf.creating.is_none()
                && !self.trash && !new_section && section.is_none() {
                // A blank page may have been created but its switch refused.
                // A named Create intentionally leaves the current page open.
                self.focus = if open_created { receipt.page } else { receipt.created };
                self.panel_page = FOLLOW_PAGE;
            }
            self.leave_form();
            if self.shelf.creating.take() == Some(LibraryKind::Notebook) {
                if let Some(book) = receipt.created {
                    self.shelf.book = Some(book);
                    self.lists.reveal(LibraryKind::Notebook, book);
                    self.lists.show_notebook(book);
                }
            }
            // A proved toggle stays in its menu. It becomes actionable only
            // when the new owner snapshot contains this exact updated row.
            self.shelf.picked = match anchor {
                Some(PageAnchor::Star(r)) if receipt.page == Some(r.id) => Some(r),
                _ => None,
            };
            self.shelf.moving = None;
            if self.shelf.close_after_edit {
                self.close_shelf();
            }
            self.shelf.close_after_edit = false;
            // A new tab and its first page have already been committed together.
            if let Some(id) = if new_section { receipt.created } else { section } {
                if new_section || self.lists.rows(LibraryKind::Section).is_none() {
                    self.lists.reveal(LibraryKind::Section, id);
                }
                self.show_section(id);
                if new_section { self.edit_created_tab(id); }
            }
        }
    }

    pub(crate) fn pen_open(&self) -> bool {
        matches!(self.form.as_ref().map(|f| &f.kind), Some(FormKind::Pen(_)))
    }
    /// Called only for a proved occurrence, before History/Paste or any other
    /// dispatch. Never look up the point again after dismissing the column.
    pub(crate) fn outside_pen(&mut self, action: &Act, saved: &PenPalette, g: Geometry) -> bool {
        let Some(Form { kind: FormKind::Pen(draft), column, .. }) = &mut self.form else { return true };
        if matches!(action, Act::Preset(_) | Act::Confirm | Act::Cancel | Act::Acknowledge(_)) {
            return true;
        }
        if draft != saved {
            column.hint = true;
            return false;
        }
        self.leave_form();
        self.pen_redraw = matches!(action, Act::History(_) | Act::PasteInk);
        if *action == Act::ToggleList {
            self.listed = Some(true);
            self.shelf.tools = false;
            if g.band.w < g.metrics.px(1000) { self.close_shelf(); }
            return false;
        }
        !matches!(action, Act::EditPen)
    }
    pub(crate) fn normal(&self) -> bool {
        !self.browsing
            && self.position.is_some()
            && (self.form.is_none() || self.pen_open() || self.shelf.editing() || self.tab.is_some())
            && self.moving.is_none()
            && (!self.trash || self.shelf.bin)
    }
    pub(crate) fn show_section(&mut self, id: Id) {
        self.first = None;
        self.listed = Some(true);
        self.lists.show_section(id);
        if self.position.as_ref().is_some_and(|p| p.section.0 == id) {
            if let Some(page) = self.scope.and_then(|scope| scope.page) {
                self.lists.reveal(LibraryKind::Page, page);
            }
        }
    }
    pub(crate) fn follow_page_part(&mut self) {
        self.first = None;
        let Some(p) = &self.position else { return };
        let Some(id) = self.scope.and_then(|scope| scope.page) else { return };
        self.lists.seek_active(p.section.0, id);
    }
    pub(crate) fn leave_form(&mut self) {
        if self.form.take().is_some() && std::mem::take(&mut self.restore_strip) {
            self.strip = true;
        }
    }
    pub(super) fn parent(&self) -> Option<Id> {
        self.chain.last().map(|row| row.0)
    }
    fn kind(&self) -> LibraryKind {
        match self.chain.len() {
            0 => LibraryKind::Notebook,
            1 => LibraryKind::Section,
            _ => LibraryKind::Page,
        }
    }
    pub(crate) fn query(&self) -> LibraryQuery { self.query_for(false) }
    pub(crate) fn query_for(&self, controls_only: bool) -> LibraryQuery {
        // Recovery grants require the original, unfiltered Children query.
        if !controls_only && !self.trash && self.kind() == LibraryKind::Page && self.scope.is_some_and(|s| s.page.is_some()) {
            return LibraryQuery::PageList { section: self.parent().unwrap(), offset: self.offset, limit: ROWS, focus: self.focus };
        }
        if self.trash {
            LibraryQuery::Trash {
                offset: self.offset,
                limit: if self.shelf.bin { nightink::library::MAX_LIBRARY_ROWS } else { ROWS },
            }
        } else {
            LibraryQuery::Children { parent: self.parent(), offset: self.offset, limit: ROWS }
        }
    }
    pub(crate) fn clear_list(&mut self, offset: usize) {
        self.offset = offset;
        self.focus = None;
        self.retire_list();
        self.selected = None;
        self.leave_form();
    }
    fn visible_offset(&self) -> usize {
        self.list.snapshot().and_then(|s| s.page_list.as_ref()).map_or(self.offset, |p| p.offset)
    }
    pub(crate) fn retire_list(&mut self) {
        self.list.retire();
        self.query_status = Status::default();
    }
    // A changed layout invalidates the row proof, not a same-scope warning.
    // Owner changes and navigation still use the ordinary retirement above.
    pub(crate) fn retire_list_for_geometry(&mut self) {
        let status = self.query_status;
        self.retire_list();
        if status.panel().1 { self.query_status = status; }
    }
    fn moving_here(&self) -> bool {
        !self.trash && self.moving.as_ref().is_some_and(|r| r.kind == self.kind())
    }
    pub(super) fn rename(&mut self, row: &LibraryRow) {
        if row.name_truncated {
            self.form(FormKind::ReplaceClipped(row.id), "");
        } else {
            self.form(FormKind::Rename(row.id), &row.name);
        }
    }
    pub(crate) fn form(&mut self, kind: FormKind, text: &str) {
        self.shelf.search = None;
        self.close_chooser();
        if matches!(kind, FormKind::Pen(_)) {
            // No temporary Show for pens. Do not inherit a prior chooser's restoration.
            self.restore_strip = false;
        } else {
            self.panel_page = 0;
            self.restore_strip = std::mem::take(&mut self.strip);
        }
        let mut form = Form::new(kind, text);
        // Keep the tint when resizing an open shelf editor into the small panel.
        let item = match form.kind {
            FormKind::Rename(id) | FormKind::ReplaceClipped(id) => self.shelf.picked.as_ref()
                .or(self.selected.as_ref()).filter(|row| row.id == id),
            FormKind::New(LibraryKind::Page, Some(id)) => self.listed_section().filter(|row| row.id == id),
            _ => None,
        };
        form.color = item.map(|row| row.color).or(self.shelf.active_color).unwrap_or(painter::EDGE);
        self.form = Some(form);
    }
    pub(crate) fn controls_create(&self, current: Option<Id>) -> Option<(LibraryKind, Id)> {
        self.list.controls_create(self.query_for(true), self.kind(), current)
    }
    #[cfg(test)]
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
        self.scene_with_shape(geometry, pdf_mode, palette, paper, eraser, lasso, None, selection, lost, unavailable)
    }
    pub(crate) fn scene_with_shape(
        &self,
        geometry: Geometry,
        pdf_mode: ExportMode,
        palette: Option<&PenPalette>,
        paper: Look,
        eraser: Eraser,
        lasso: Lasso,
        shape: Option<Shape>,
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
        let create = if controls_only {
            controls_create.map(|(kind, parent)| (kind, Some(parent)))
        } else {
            (!self.trash && self.moving.is_none()).then(|| (self.kind(), self.parent()))
        };
        let title = if self.trash {
            "Recycle bin".into()
        } else {
            self.chain.last().map_or_else(|| "Notebooks".into(), |(_, name)| name.clone())
        };
        let form = self.form.as_ref().filter(|f| {
            self.tab.is_none() && (!controls_only
                || matches!(f.kind,
            FormKind::New(kind, Some(parent)) if controls_create == Some((kind, parent))))
        });
        let showing_open = !controls_only
            && !self.trash
            && self.moving.is_none()
            && self.position.as_ref().is_some_and(|p| self.parent() == Some(p.section.0));
        let status = if self.status.text().is_empty() || matches!(self.query_status, Status::Uncertain)
            || self.query_status.panel().1 && !self.status.panel().1
        {
            self.query_status
        } else {
            self.status
        };
        let (text, warning) = status.panel();
        let text = if !warning && text == "Library updated" { self.moved_to.as_deref().unwrap_or(text) } else { text };
        let mut panel = Panel {
            position: self.position.as_ref(),
            eraser,
            lasso,
            shape,
            first_pen: self.first_pen,
            toolbar: self.toolbar,
            ink_selected: selection.is_some(),
            lost,
            pdf_mode,
            receipt_row: self.receipt.as_ref().and_then(|r| r.row()),
            title: if showing_open { String::new() } else { title },
            snapshot: self.list.snapshot(),
            palette,
            paper,
            unavailable,
            status: text,
            form,
            trash: self.trash,
            create,
            prior_items: self.visible_offset() != 0,
            moving: self.moving.as_ref().map(|r| (r.id, self.parent())),
            moving_here: self.moving_here(),
            selected: self.selected.as_ref().filter(|row| self.list.snapshot().is_some_and(|s| s.rows.contains(row))),
        };
        if let Some(study) = &self.study { return self.study_scene(geometry, panel, study); }
        if let Some(row) = panel.selected {
            panel.title = pages::name(row);
        }
        let regular = Geometry::fits_lists(geometry.metrics, geometry.client().w, geometry.client().h);
        let mut scene = if self.overview.open && !controls_only && lost == 0 && self.form.is_none() {
            let mut out = self.chooser_frame(geometry, panel, warning);
            self.overview.column(&mut out, paper.start.right(), self.previous_view.is_some());
            out
        } else if (self.shapes_open || self.paper_open) && !controls_only && self.form.is_none() {
            let mut out = self.chooser_frame(geometry, panel, warning);
            if self.paper_open && self.setup { out.setup_column(paper, lost); }
            else if self.paper_open { out.paper_column(paper, lost, self.paper_pane, self.paper_hints); } else { out.shape_column(shape, self.shape_anchor.or(shape).or(self.last_shape), lost); }
            out
        } else if self.export_open && !controls_only && self.normal() && self.form.is_none() {
            self.export_scene(geometry, panel, warning)
        } else if let Some(backups) = self.shelf.backups.as_ref().filter(|_| !controls_only && (!regular || !self.normal())) {
            let mut out = Chrome { targets: Default::default(), section_line: None, geometry, cells: vec![], has_bitmap: true };
            panel.context(&mut out, warning, 0, &self.widths);
            panel.band(&mut out);
            backups.paint(&mut out, geometry.panel, true);
            out
        } else if let Some(search) = self.shelf.search.as_ref().filter(|_| !controls_only && (!regular || !self.normal())) {
            let mut out = Chrome { targets: Default::default(), section_line: None, geometry, cells: vec![], has_bitmap: true };
            panel.context(&mut out, warning, 0, &self.widths);
            panel.band(&mut out);
            search.paint(&mut out, geometry.panel, true);
            out
        } else if !controls_only && self.normal() && (regular || self.shelf.tools) {
            if self.shelf.tools {
                let shown = self.tools_position(regular).unwrap();
                let section = (!shown.section.1.is_empty()).then_some(shown.section.0);
                panel.position = Some(&shown);
                let mut tools = panel.utility_scene(geometry, self.panel_page, warning, &self.widths, section, true);
                for c in &mut tools.cells {
                    if let Some(Act::ExportPdf(Some(id))) = c.action {
                        c.action = self.tool_choice(geometry,id,pdf_mode).map(Act::ExportTool);
                        if c.action.is_none() {c.role = Role::Disabled;}
                    }
                }
                tools
            } else {
                panel.workspace(
                    geometry,
                    &Lists::from_owner(&self.lists),
                    &self.widths,
                    self.first,
                    warning,
                    &self.shelf,
                )
            }
        } else {
            // Preserve a shelf move through compact fallback. The destination
            // lists no longer fit, so expose only the source and dismissal.
            if let Some(source) = self.shelf.moving.as_ref().filter(|_| !controls_only) {
                let mut out = Chrome {
                    targets: Default::default(),
                    section_line: None,
                    geometry,
                    cells: vec![],
                    has_bitmap: true,
                };
                panel.context(&mut out, warning, 0, &self.widths);
                let row = Box2 { h: geometry.metrics.px(44), ..geometry.panel };
                out.nav(row, format!("Moving “{}”", pages::name(source)), Nav::Menu, None, false);
                out.nav(Box2 { y: row.y + row.h, ..row }, "Cancel move", Nav::Menu, self.dismissal(), false);
                out.targets.moving = Some(source.id);
                out
            } else {
                let section = if !self.trash && self.kind() == LibraryKind::Page { self.parent() } else { None };
                panel.browser_scene(geometry, self.panel_page, warning, &self.widths, section)
            }
        };
        if let Some(Form { kind: FormKind::Pen(draft), .. }) = form {
            scene.targets.clean_pen = palette == Some(draft);
            // The temporary column is not a request to show the page list.
            let g = geometry;
            if let Some(under) = self.ordinary_geometry(g.metrics, g.client().w, g.client().h, false) {
                for c in &mut scene.cells {
                    if c.nav == Some(Nav::List) { c.selected = under.panel.w > 0; }
                    if matches!(c.nav, Some(Nav::Book(_))) { c.selected = under.canvas.x > 0; }
                    // Compact and Tools columns have no tab line to supply Done's tint.
                    if let Some(Nav::Preset(preset::Face::Exit { confirm: true, fill, .. })) = &mut c.nav {
                        if let Some(color) = self.shelf.active_color {
                            *fill = page_paint::colors(color).0;
                        }
                    }
                }
            }
        }
        for cell in &mut scene.cells {
            if cell.action == Some(Act::Study(study::Command::Start)) && (controls_only || lost != 0
                || selection.is_some() || self.action_pending || self.form.is_some() || self.shelf.backups.is_some()
                || self.shelf.moving.is_some() || self.moving.is_some() || self.trash || self.export_open)
            {
                cell.action = None;
                cell.role = Role::Disabled;
            }
            if cell.action == Some(Act::PageCuts) {
                if controls_only || self.action_pending || lost != 0 || self.form.is_some() && !self.pen_open() || self.shelf.backups.is_some()
                    || self.shelf.moving.is_some() || self.moving.is_some() || self.trash || cell.role == Role::Disabled {
                    cell.action = None;
                    cell.role = Role::Disabled;
                } else {
                    cell.selected = self.page_cuts;
                }
            }
            if cell.nav == Some(Nav::Count) || cell.action == Some(Act::Overview) {
                if controls_only || lost != 0 || self.action_pending || self.form.is_some() && !self.pen_open() || self.shelf.moving.is_some()
                    || self.moving.is_some() || self.shelf.backups.is_some() || self.trash || cell.role == Role::Disabled {
                    cell.action = None;
                    cell.role = Role::Disabled;
                } else {
                    cell.selected = self.overview.open;
                    cell.action = Some(if self.overview.open { Act::CloseOverview } else { Act::Overview });
                }
            }
            if cell.action == Some(Act::OpenShapes) && cell.art.is_none() {
                cell.text = if let Some(active) = shape {
                    cell.selected = true;
                    format!("Shapes: {}", active.label())
                } else {
                    "Choose a shape".into()
                };
            }
        }
        if !self.can_open_export(controls_only) || selection.is_some() || lost != 0 {
            for cell in &mut scene.cells {
                // Loss normally leaves repeatable tools in the command history.
                // Withdraw the entry and chooser commands instead: a Down from
                // the warning must not open, change or start a PDF after OK.
                if matches!(cell.action, Some(Act::OpenExport))
                    || lost != 0 && matches!(cell.nav, Some(Nav::Shelf(shelf::Tile::Format { .. })))
                    || lost != 0 && scene.targets.chooser && matches!(cell.action,
                        Some(Act::CloseExport | Act::ExportCurrent(_) | Act::SetPdfMode(_) | Act::Utilities))
                {
                    cell.action = None;
                    cell.role = Role::Disabled;
                }
            }
        }
        if !controls_only && lost == 0 {
            if self.tab.is_some() {
                self.paint_tab(&mut scene);
            } else if self.normal() && (self.form.is_none() || self.pen_open()) && self.shelf.moving.is_none() {
                self.keep_tab_plus(&mut scene);
            }
        }
        // Bind the row only after layout: a bare panel has no authority to
        // start a job. Loss, pending queries and retired rows fail closed.
        for cell in &mut scene.cells {
            // The Camera slot stays put, even on a narrow toolbar. A fresh painted
            // command is required: the launch tap itself can never insert a file.
            if let (Some(since), Some(Act::Picture(crate::picture::Source::Camera))) = (self.camera_since, &cell.action) {
                cell.text = if cell.rect.w < geometry.metrics.px(100) { "Add photo" } else { "Insert latest" }.into();
                if cell.art.is_some() { cell.art = Some(Art::Command(band::Icon::AddPhoto)); }
                cell.action = Some(Act::Picture(crate::picture::Source::Latest(since)));
            }
            // Bare Tools rows have no authority until bound to this scene.
            if let Some(Act::SavePicture { revision, .. }) = &mut cell.action { *revision = self.revision; }
            if matches!(cell.nav, Some(Nav::Shelf(shelf::Tile::Export { .. }))) {
                let blocked = selection.is_some() || lost != 0 || controls_only;
                cell.action = scene.targets.selected.and_then(|id| self.row_choice(geometry, id, pdf_mode, blocked))
                    .map(Act::ExportRow);
                if cell.action.is_none() { cell.role = Role::Disabled; }
            }
        }
        // Freeze the operation context with this scene. The paint callback must
        // never consult a later selection, activation or browser window.
        scene.targets.scope = self.scope;
        scene.targets.pdf_mode = pdf_mode;
        scene.targets.ink = selection.map(|ids| {
            let mut ids = std::rc::Rc::<[Id]>::from(ids);
            std::rc::Rc::make_mut(&mut ids).sort_unstable();
            ids
        });
        scene.targets.section = self.position.as_ref().map(|p| p.section.0);
        scene.targets.parent = controls_create.map(|(_, parent)| parent).or_else(|| self.parent());
        scene.targets.trash = self.trash;
        scene.targets.pen = match form.map(|f| &f.kind) {
            Some(FormKind::Pen(draft)) => Some(draft.selected()),
            _ => palette.map(|p| p.selected()),
        };
        if !controls_only && lost == 0 && !self.overview.open && self.tab.is_none() { self.show_receipt(&mut scene); }
        // Share the pager guard, but do not paint PDF results over the shape tiles.
        scene.targets.chooser |= self.chooser_open();
        let busy = self.receipt.as_ref().is_some_and(|r| r.phase == crate::pdf_export::Phase::Working);
        for cell in &mut scene.cells {
            let Some(action) = &cell.action else { continue };
            if busy && action.pdf_intent() && !matches!(action, Act::OpenExport)
                || (lost != 0 || selection.is_some()) && matches!(action, Act::ExportPdf(_) | Act::ExportTool(_))
                || matches!(action, Act::Picture(_)) && (controls_only || lost != 0 || self.action_pending)
                || matches!(action, Act::SelectAllInk) && (!self.picture_available || controls_only || lost != 0)
                || matches!(action, Act::SavePicture { .. }) && (!self.picture_available || controls_only
                    || self.scope.is_none_or(|s| s.page.is_none()) || self.form.is_some() || self.action_pending
                    || self.section_pending.is_some() || selection.is_some() || lost != 0)
            {
                cell.action = None;
                cell.role = Role::Disabled;
            }
        }
        scene
    }

    // A speculative layout or an unsaved pen draft must not scroll the saved bank.
    pub(crate) fn note_band_drawn(&mut self, scene: &Chrome) {
        if let Some(s) = &mut self.shelf.search { s.note_shortcuts(scene); }
        if !matches!(scene.targets.form, Some(paint::Target::Palette(_))) {
            if let Some(first) = scene.targets.first_pen { self.first_pen = first; }
        }
    }

    pub(crate) fn follow(&mut self, version: LibraryVersion, changed_scope: bool) {
        self.close_chooser();
        if changed_scope || self.scope != Some(version.scope) {
            self.previous_view = None;
            self.study = None;
            self.study_paper = false;
        }
        let follow = changed_scope || self.revision == 0 || self.new_page_pending;
        let anchor = if matches!(self.page_anchor, Some(PageAnchor::Star(_))) { None } else { self.page_anchor.take() };
        if let Some(search) = &mut self.shelf.search {
            search.active = version.scope.page;
            // A successful tap on a shortcut must not move its neighbours
            // under the next tap. Other revisions still retire every row.
            if self.opening_match.is_none() || !search.showing_shortcuts() { search.refresh(); }
        }
        self.scope = Some(version.scope);
        self.shelf.active_color = version.section_color;
        if self.pen_open() && !follow {
            // SetPens changes the owner revision, not the page being browsed.
            // Re-query the same windows; never carry snapshots to a new key.
            let windows = [LibraryKind::Notebook, LibraryKind::Section, LibraryKind::Page]
                .map(|kind| self.lists.rows(kind).map(|r| (kind, r.parent, r.offset)));
            self.lists.follow(&version);
            if let Some(book) = self.shelf.book { self.lists.show_notebook(book); }
            for (kind, parent, offset) in windows.into_iter().flatten() {
                if let (LibraryKind::Page, Some(section)) = (kind, parent) { self.lists.show_section(section); }
                self.lists.show_part(kind, offset);
            }
            self.measured = None;
            self.revision = version.revision;
            self.position = version.position;
            self.clear_list(self.visible_offset());
            return;
        }
        // A colour has its own owner transaction. Keep the unsubmitted UTF-16
        // draft (including selection) across its same-page revision refresh.
        let draft = self.tab.as_ref().and_then(|_| self.form.take());
        self.lists.follow(&version);
        self.shelf.first = None;
        self.shelf.picked = None;
        self.shelf.moving = None;
        if follow || self.shelf.creating.is_none() && self.section_pending.is_none() {
            self.shelf.book = None;
        }
        if let Some(book) = self.shelf.book {
            self.lists.reveal(LibraryKind::Notebook, book);
            self.lists.show_notebook(book);
        }
        self.first = None;
        self.measured = None;
        if follow {
            if self.shelf.bin {
                self.close_shelf();
            }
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
            self.focus = self.scope.and_then(|s| s.page);
        } else {
            match anchor {
                Some(PageAnchor::Manage {section,offset,focus}) if self.parent() == Some(section) => {
                    self.clear_list(offset);
                    self.focus = focus;
                    if focus.is_some() { self.panel_page = FOLLOW_PAGE; }
                }
                Some(PageAnchor::Column {section,first}) if self.position.as_ref().is_some_and(|p| p.section.0 == section) => {
                    let limit = nightink::library::MAX_LIBRARY_ROWS;
                    self.lists.show_part(LibraryKind::Page, first / limit * limit);
                    self.first = Some(first);
                    self.clear_list(0);
                    self.focus = self.scope.and_then(|s|s.page);
                }
                Some(PageAnchor::Shelf(first)) => {
                    self.shelf.first = Some(first);
                    self.clear_list(0);
                }
                _ => self.clear_list(0),
            }
        }
        self.moving = None;
        if self.tab.is_some() { self.form = draft; }
    }

    pub(crate) fn toggle_strip(&mut self) {
        self.leave_receipt();
        self.close_chooser();
        self.close_shelf();
        self.shelf.close_row();
        self.shelf.tools = false;
        self.strip = !self.strip;
        self.prefer_strip = self.strip;
        if !self.strip && self.normal() {
            self.follow_page_part();
        }
    }

    fn pick(&mut self, row: LibraryRow) {
        self.browsing = true;
        self.panel_page = FOLLOW_MENU;
        self.selected = Some(row);
        self.status = Status::default();
    }

    pub(crate) fn can_open_export(&self, controls_only: bool) -> bool {
        !self.studying() && !controls_only && self.normal() && !self.export_open && !self.action_pending
            && (self.form.is_none() || self.pen_open()) && self.shelf.moving.is_none() && !self.trash
    }

    pub(super) fn chooser_open(&self) -> bool {
        self.shapes_open || self.paper_open || self.export_open || self.overview.open
    }

    pub(super) fn close_chooser(&mut self) {
        self.overview.close();
        self.paper_open = false;
        self.paper_pane = paper_picker::Pane::default();
        if self.export_open { self.leave_receipt(); }
        self.shapes_open = false;
        self.shape_anchor = None;
        self.export_open = false;
    }

    pub(crate) fn dismissal(&self) -> Option<Act> {
        if self.overview.open { return Some(Act::CloseOverview); }
        if self.paper_open { return Some(Act::ClosePaper); }
        if self.shapes_open { return Some(Act::CloseShapes); }
        if self.export_open { return Some(Act::CloseExport); }
        if let Some(b) = &self.shelf.backups { return Some(Act::Backup(b.dismiss())); }
        if self.shelf.search.is_some() { return Some(Act::CloseFind); }
        (self.form.is_some() || self.tab.is_some() || self.shelf.editing() || self.shelf.moving.is_some() || self.moving.is_some())
            .then_some(Act::Cancel)
    }

    // Only the shell submits the resulting action, under its current paint and owner guards.
    pub(crate) fn route(
        &mut self,
        action: Act,
        controls_only: bool,
        controls_create: Option<(LibraryKind, Id)>,
    ) -> Option<LibraryAction> {
        if self.studying() || matches!(action, Act::Study(_)) { return None; }
        if let Act::Toolbar(tab) = action {
            if !controls_only { self.toolbar = tab; }
            return None;
        }
        if let Act::Backup(cmd) = action {
            if !controls_only { self.backup_command(cmd); }
            return None;
        }
        if !controls_only && (self.tab.is_some() || matches!(action, Act::EditSection(_))) {
            return self.tab_action(action);
        }
        if action == Act::Find {
            if !controls_only { self.open_find(); }
            return None;
        }
        if matches!(action, Act::Found(_) | Act::MoreResults(_) | Act::EarlierResults(_) | Act::AllStars | Act::Star { .. }) { return None; }
        if action == Act::CloseFind {
            if !self.shelf.search.as_mut().is_some_and(search::Search::back_to_shortcuts) { self.shelf.search = None; }
            return None;
        }
        if matches!(action, Act::Shelf | Act::OpenPageMenu(_) | Act::ExportMenu(_) | Act::NewSection(_) | Act::OpenExport) {
            self.shelf.search = None;
        }
        if action == Act::DismissReceipt {
            if let Some(r) = &mut self.receipt {
                if r.phase == crate::pdf_export::Phase::Working { r.action = Act::OpenExport; }
                else { self.receipt = None; }
            }
            return None;
        }
        if matches!(action, Act::OpenPageMenu(_) | Act::ExportMenu(_) | Act::ShelfDots(_) | Act::Pick(_)
            | Act::OpenExport | Act::CloseExport | Act::Utilities | Act::Shelf | Act::Cancel) {
            self.leave_receipt();
        }
        if self.pen_open() {
            // Only the explicit Done command can construct a storage mutation.
            // Outside commands have to pass the clean-draft gate first.
            return match action {
                Act::Confirm => self.form.as_ref()?.confirm().ok(),
                Act::Cancel => { self.leave_form(); None }
                _ => None,
            };
        }
        match action {
            Act::Overview if !controls_only && self.form.is_none() && !self.action_pending && self.shelf.backups.is_none() => {
                self.close_chooser();
                self.shelf.search = None;
                self.overview.open = true;
                return None;
            }
            Act::CloseOverview => { self.overview.close(); return None; }
            Act::TurnSheets(first, serial) => { self.overview.turn(first, serial); return None; }
            _ => {}
        }
        if self.chooser_open() && matches!(action, Act::Shelf | Act::Sections(_) | Act::NewSection(_) | Act::Section(..)
            | Act::Page(_) | Act::ShelfBook(_) | Act::ShelfDots(_) | Act::ShelfBin | Act::NewBook | Act::ExportMenu(_)
            | Act::PagePart(_) | Act::Rename | Act::Move | Act::Delete)
        {
            self.close_chooser();
            self.shelf.tools = false;
        }
        if matches!(action, Act::Paper | Act::PageSetup) {
            if !controls_only && self.form.is_none() {
                let setup = action == Act::PageSetup;
                let open = !self.paper_open || self.setup != setup;
                self.close_chooser();
                self.shelf.search = None;
                self.paper_open = open;
                self.setup = setup;
            }
            return None;
        }
        if action == Act::OpenExport {
            if self.can_open_export(controls_only) {
                // Overlay only: Back and the same button restore the exact
                // underlying strip, shelf, row, list part and tools page.
                self.close_chooser();
                self.export_open = true;
            }
            return None;
        }
        if let Act::PaperPane(pane) = action {
            if self.paper_open && !controls_only { self.paper_pane = pane; }
            return None;
        }
        if let Act::BrowseShapes(first) = action {
            if self.shapes_open { self.shape_anchor = Some(first); }
            return None;
        }
        if matches!(action, Act::CloseShapes | Act::CloseExport | Act::ClosePaper) {
            self.close_chooser();
            return None;
        }
        if matches!(action, Act::Rename | Act::Move | Act::Delete | Act::Indent | Act::Outdent) {
            if self.form.is_some() {
                return None;
            }
            if !self.shelf.editing() {
                self.selected.as_ref().filter(|r| self.list.snapshot().is_some_and(|s| s.rows.contains(r)))?;
            }
        }
        if matches!(
            action,
            Act::Shelf
                | Act::ShelfBook(_)
                | Act::ShelfDots(_)
                | Act::ShelfBin
                | Act::PagePart(Part::Shelf(_) | Part::Window(..))
                | Act::NewSection(_)
                | Act::NamedPage(_)
                | Act::NewBook
                | Act::Utilities
                | Act::OpenPageMenu(_)
                | Act::ExportMenu(_)
                | Act::Sections(_)
                | Act::Put(..)
        ) || (self.shelf.editing() || self.shelf.moving.is_some())
            && matches!(
                action,
                Act::Rename | Act::Move | Act::Delete | Act::Indent | Act::Outdent | Act::Cancel | Act::Confirm
            )
        {
            return self.inline_action(action);
        }
        let mut mutation = None;
        match action {
            Act::ReturnToPages => {
                self.shelf.tools = false;
                self.browsing = false;
                self.trash = false;
                if let Some(p) = &self.position {
                    self.shelf.book = None;
                    self.lists.reveal(LibraryKind::Notebook, p.notebook.0);
                    self.lists.show_notebook(p.notebook.0);
                    self.lists.reveal(LibraryKind::Section, p.section.0);
                    self.lists.show_section(p.section.0);
                    if let Some(id) = self.scope.and_then(|s| s.page) { self.lists.reveal(LibraryKind::Page,id); }
                    self.first = None;
                    let (chain, offset) = crate::demo_ui::page_list(p);
                    self.chain = chain;
                    self.clear_list(offset);
                    self.focus = self.scope.and_then(|s| s.page);
                    self.panel_page = crate::demo_ui::FOLLOW_PAGE;
                }
            }
            Act::Section(id, preferred) => {
                if Lists::from_owner(&self.lists).section(id, self.shelf.moving.is_some()) != action {
                    return None;
                }
                if !self
                    .lists
                    .rows(LibraryKind::Section)?
                    .snapshot
                    .rows
                    .iter()
                    .any(|r| r.id == id && r.parent == self.book() && r.deleted.is_none())
                {
                    return None;
                }
                if self.shelf.bin {
                    self.close_shelf();
                }
                self.shelf.picked = None;
                self.shelf.first = None;
                if self.shelf.moving.is_some() {
                    self.show_section(id);
                } else {
                    mutation = Some(LibraryAction::OpenSection { id, preferred, rename: None });
                }
            }
            Act::PagePart(Part::Pages { offset, first }) => {
                self.shelf.picked = None;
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
            Act::Prev | Act::PagePart(Part::BinPrev) => {
                self.shelf.first = None;
                self.clear_list(self.visible_offset().saturating_sub(if self.shelf.bin {
                    nightink::library::MAX_LIBRARY_ROWS
                } else {
                    ROWS
                }));
            }
            Act::Next | Act::PagePart(Part::BinNext) => {
                self.shelf.first = None;
                if let Some(offset) = self.list.snapshot().and_then(|s| s.next_offset) {
                    self.clear_list(offset);
                }
            }
            Act::Fold { .. } => return None, // Only route_at has the displayed layout and row witness.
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
                if !self.trash && self.moving.is_none() {
                    self.form(FormKind::New(kind, parent), "");
                }
            }
            Act::Rename => {
                if let Some(row) = self.selected.clone() {
                    self.rename(&row);
                }
            }
            Act::Delete => {
                if let Some(row) = self.selected.as_ref() {
                    self.form(FormKind::Delete(row.id), &pages::name(row));
                }
            }
            Act::Restore(id) => {
                if !self.trash || !self.list.snapshot()?.rows.iter().any(|r| r.id == id && r.deleted.is_some()) {
                    return None;
                }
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
                if self.moving_here() {
                    let id = self.moving.as_ref()?.id;
                    let parent = self.parent();
                    if let Placement::Before(anchor) = placement {
                        if !self.list.snapshot()?.is_move_anchor(id, parent, anchor) {
                            return None;
                        }
                    }
                    mutation = Some(LibraryAction::Move { id, parent, placement });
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
        if !controls_only && !self.trash && self.kind() == LibraryKind::Page {
            let focus = match mutation.as_ref() {
                Some(LibraryAction::Indent { id } | LibraryAction::Outdent { id } | LibraryAction::Rename { id, .. }
                    | LibraryAction::DropPage { id, .. }
                    | LibraryAction::Move { id, .. }) => Some(*id),
                Some(LibraryAction::SoftDelete { .. } | LibraryAction::Create { .. }) => None,
                _ => return mutation,
            };
            self.page_anchor = Some(PageAnchor::Manage {section:self.parent()?,offset:self.visible_offset(),focus});
        }
        mutation
    }
}

impl Browser {
    pub(super) fn browse_found(&mut self, hit: &nightink::library::NameHit) {
        self.chain = hit.notebook.iter().cloned().collect();
        if let (Some(id), Some(name)) = (hit.row.parent, &hit.section) {
            self.chain.push((id, name.clone()));
        } else {
            self.chain.push((hit.row.id, hit.row.name.clone()));
        }
        self.browsing = true;
        self.panel_page = 0;
        self.clear_list(0);
    }
}
