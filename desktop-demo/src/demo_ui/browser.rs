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

// Keep the source value even after expiry: owner hints can survive many idle turns.
#[derive(Default)]
struct Brief {
    last: String,
    until: u64,
}
impl Brief {
    fn visible(&mut self, text: &str, now: u64) -> bool {
        if self.last != text {
            self.last.clear();
            self.last.push_str(text);
            self.until = now.saturating_add(6_000);
        }
        !text.is_empty() && now < self.until
    }
}

#[derive(Default)]
struct MessageLine {
    saves: [Option<(crate::demo_lifecycle::SaveId, u64)>; crate::demo_lifecycle::SAVE_SLOTS],
    notice: Brief,
    after_edit: Option<(u64, &'static str)>,
    hint: Brief,
    library: Brief,
    export: Brief,
    shown: Option<(String, bool)>,
}

impl MessageLine {
    fn update(&mut self, now: u64, messages: crate::demo_lifecycle::Messages,
              library: (&str, bool), pdf: &str, phase: Option<crate::pdf_export::Phase>) -> bool {
        use crate::pdf_export::Phase;
        // Preserve the start of every outstanding edit, not the age of an
        // uninterrupted run of writing. A proof may arrive under the pen;
        // at lift match only surviving identities, never a reused slot.
        let mut ids = messages.saves;
        if messages.saving && ids.iter().all(Option::is_none) {
            ids[0] = Some(crate::demo_lifecycle::SaveId::Unkeyed);
        }
        self.saves = ids.map(|id| id.map(|id| {
            let since = self.saves.iter().flatten().find(|(old,_)| *old == id).map_or(now, |(_,t)| *t);
            (id, since)
        }));
        let delayed = if let Some(since) = self.saves.iter().flatten().map(|(_,t)| *t).min() {
            match now.saturating_sub(since) {
                15_000.. => Some(("Saving is taking long. Keep Davaat open.", true)),
                3_000.. => Some(("Still saving…", false)),
                _ => None,
            }
        } else { None };
        let mut line = String::new();
        let mut warning = false;
        let mut add = |text: &str, alert| {
            if text.is_empty() || line.split(" — ").any(|part| part == text) { return; }
            if !line.is_empty() { line.push_str(" — "); }
            line.push_str(text);
            warning |= alert;
        };
        // This is a tool-state warning, not a save retry. Keep it visible
        // alongside an unconfirmed save without replacing that warning.
        if let Some((until, text)) = self.after_edit {
            if now < until { add(text, true); } else { self.after_edit = None; }
        }
        if let Some(text) = messages.warning { add(text, true); }
        else if let Some((text, alert)) = delayed { add(text, alert); }
        // An older edit or list hint must not suggest a retry under an
        // unconfirmed save. The independent export still has its own receipt.
        if messages.warning.is_none() {
            let notice = messages.notice.unwrap_or_default();
            if self.notice.visible(notice, now) { add(notice, notice != "Cut. Paste to move."); }
            let hint = messages.hint.unwrap_or_default();
            if self.hint.visible(hint, now) { add(hint, !hint.starts_with("Nothing to ")); }
            if self.library.visible(library.0, now) { add(library.0, library.1); }
        }
        if self.export.visible(pdf, now) || phase == Some(Phase::Working) {
            add(pdf, matches!(phase, Some(Phase::Failed { .. })));
        }
        if self.shown.as_ref().is_some_and(|(old, alert)| old == &line && *alert == warning) { return false; }
        let changed = self.shown.is_some() || !line.is_empty();
        self.shown = Some((line, warning));
        changed
    }
}

#[derive(Default)]
pub(crate) struct Browser {
    messages: MessageLine,
    pub(crate) laser: LaserStyle,
    pub(crate) laser_selected: bool,
    pub(super) laser_pane: Option<laser_picker::Pane>,
    pub(super) scope: Option<LibraryScope>,
    pub(super) export_open: bool,
    pub(super) export_heading: bool,
    pub(super) title_left_out: bool,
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
    pub(crate) has_manual_cuts: bool,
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
    pub(super) pages_scroll: Option<f64>,
    pages_wanted: Option<f64>,
    pages_from_finger: bool,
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
    pub(crate) fn interrupted_action(&mut self, now: u64, tool: bool, erasing: bool) {
        let text = if !tool { "Action expired. Try again." }
            else if erasing { "Eraser still on. Choose tool again." }
            else { "Choose the tool again." };
        self.messages.after_edit = Some((now.saturating_add(6000), text));
    }
    pub(crate) fn clear_action_notice(&mut self) { self.messages.after_edit = None; }

    #[cfg(test)]
    pub(crate) fn message_line(&self) -> (&str, bool) {
        self.messages.shown.as_ref().map_or(("", false), |(s, a)| (s.as_str(), *a))
    }

    // Expire only the old results, not a result arriving on this same turn. Don't
    // touch any command, receipt, pending edit or the frozen pixels of a live pen.
    pub(crate) fn next_action(&mut self) {
        let line = &mut self.messages;
        for brief in [&mut line.notice, &mut line.hint, &mut line.library, &mut line.export] {
            brief.until = 0;
        }
    }

    pub(crate) fn update_messages(&mut self, now: u64, pen_down: bool, mut messages: crate::demo_lifecycle::Messages,
                                  text_warning: Option<&'static str>, pdf: &str) -> bool {
        if pen_down { return false; }
        let (library, advice) = self.library_caption(false);
        let query_warning = self.query_status.panel().1;
        let alert = self.status.panel().1 || query_warning;
        let library = if advice.library_uncertain {
            messages.warning = Some(crate::demo_lifecycle::SAVE_UNCONFIRMED);
            ""
        } else if !self.restore_message.is_empty() { library }
        else if self.action_pending { "" }
        else if query_warning && !self.status.panel().1 { self.query_status.text() }
        else if self.status.text() == "Library updated" { self.moved_to.as_deref().unwrap_or("Library updated") }
        else if self.status.text() == "Already up to date" { self.status.text() }
        else { library };
        let library = match library {
            "Saved" | "Saving…" | "Writing…" | "Loading page…" | "Loading list…" => "",
            _ => library,
        };
        // library_caption may borrow the restore detail or move destination.
        let library = library.to_owned();
        messages.warning = messages.warning.or(text_warning);
        self.messages.update(now, messages, (&library, alert), pdf, self.receipt.as_ref().map(|r| r.phase))
    }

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
    pub(super) fn reset_page_scroll(&mut self) {
        self.pages_scroll = None;
        self.pages_wanted = None;
    }
    pub(crate) fn cancel_page_motion(&mut self) {
        // A late owner reply may populate the neighbour cache, but must
        // not resume a braked flick. Preserve accumulated wheel deltas.
        if self.pages_from_finger { self.pages_wanted = None; }
    }
    pub(crate) fn wheel_pages(&mut self, g: Geometry, delta: i16) -> bool {
        self.pages_from_finger = false;
        self.scroll_pages(g, page_scroll::View::wheel(delta))
    }
    pub(crate) fn drag_pages(&mut self, g: Geometry, pixels: f64) -> bool {
        self.pages_from_finger = true;
        self.scroll_pages(g, pixels / f64::from(g.metrics.px(44)))
    }
    pub(crate) fn page_scroll_can_continue(&self, g: Geometry, pixels: f64) -> bool {
        let Some(rows) = self.lists.rows(LibraryKind::Page) else { return false };
        let view = page_scroll::View::new(g, 0.);
        let (lo, hi) = view.visible(&rows);
        let shown = self.pages_scroll.unwrap_or(lo);
        if pixels < 0. { shown > lo || rows.offset > 0 }
        else { shown < hi || rows.snapshot.next_offset.is_some() && rows.offset < nightink::library::MAX_LIBRARY_OFFSET }
    }
    fn scroll_pages(&mut self, g: Geometry, delta: f64) -> bool {
        let Some(rows) = self.lists.rows(LibraryKind::Page) else { return false };
        let view = page_scroll::View::new(g, 0.);
        let old = self.pages_scroll.unwrap_or_else(|| view.initially(&rows, self.first, rows.parent == self.position.as_ref().map(|p| p.section.0)));
        self.pages_wanted = Some(if delta.signum() != (self.pages_wanted.unwrap_or(old) - old).signum() {
            old + delta
        } else { self.pages_wanted.unwrap_or(old) + delta });
        self.first = None;
        self.resume_page_scroll(g)
    }
    pub(crate) fn resume_page_scroll(&mut self, g: Geometry) -> bool {
        let Some(wanted) = self.pages_wanted else { return false };
        let Some(rows) = self.lists.rows(LibraryKind::Page) else { return false };
        let view = page_scroll::View::new(g, 0.);
        let previous = self.pages_scroll;
        let mut switched = false;
        if let Some(offset) = view.replacement(&rows, wanted) {
            self.lists.prepare_page_window(offset);
            switched = self.lists.use_page_window(offset);
        }
        let rows = self.lists.rows(LibraryKind::Page).unwrap();
        let (lo, hi) = view.visible(&rows);
        let shown = wanted.clamp(lo, hi);
        self.pages_scroll = Some(shown);
        self.pages_wanted = view.replacement(&rows, wanted).map(|offset| {
            self.lists.prepare_page_window(offset);
            // Coalesce rapid wheel input without skipping unseen windows.
            wanted.clamp(shown - 32., shown + 32.)
        });
        switched || previous != self.pages_scroll
    }
    pub(crate) fn show_section(&mut self, id: Id) {
        self.reset_page_scroll();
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
        self.reset_page_scroll();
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
    pub(crate) fn heading_export(&mut self, enabled: bool, left_out: bool) {
        self.export_heading = enabled;
        self.title_left_out = enabled && left_out;
    }

    pub(crate) fn replace_clipped_title(&mut self, id: Id) {
        if self.scope.is_some_and(|s| s.page == Some(id)) && self.form.is_none() && !self.action_pending {
            self.form(FormKind::ReplaceClipped(id), "");
        }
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
        let status = self.display_status();
        let status = if status.text().is_empty() || matches!(self.query_status, Status::Uncertain)
            || self.query_status.panel().1 && !status.panel().1
        {
            self.query_status
        } else {
            status
        };
        let (text, warning) = status.panel();
        let text = if !warning && text == "Library updated" { self.moved_to.as_deref().unwrap_or(text) } else { text };
        let (text, warning) = self.messages.shown.as_ref().map_or((text, warning), |(s, a)| (s.as_str(), *a));
        let mut panel = Panel {
            position: self.position.as_ref(),
            laser: self.laser, laser_selected: self.laser_selected,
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
        } else if let Some(pane) = self.laser_pane.filter(|_| !controls_only && self.form.is_none()) {
            let mut out = self.chooser_frame(geometry, panel, warning);
            out.laser_column(self.laser, paper.paper, pane, lost);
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
                panel.workspace_scrolled(
                    geometry,
                    &Lists::from_owner(&self.lists),
                    &self.widths,
                    self.first,
                    warning,
                    &self.shelf,
                    self.pages_scroll,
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
                    if self.has_manual_cuts { cell.swatch = Some(Swatch::ManualCut); }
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
        scene.targets.heading_export = self.export_heading;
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
            if matches!(action, Act::TextBox) && (controls_only || self.position.is_none() || self.scope.is_some_and(|s| s.page.is_none()))
                || busy && matches!(action, Act::Heading(heading::Command::Export(_)))
                || busy && action.pdf_intent() && !matches!(action, Act::OpenExport)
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
        if geometry.strip && lost == 0 && !text.is_empty() && !scene.cells.iter().any(|c| c.nav == Some(Nav::Message)) {
            let m = geometry.metrics;
            let w = m.px(32 + 8 * text.chars().count().min(128) as i32).min(geometry.canvas.w - m.px(16));
            let rect = Box2 { x: geometry.canvas.x + (geometry.canvas.w - w) / 2,
                y: geometry.band.h + m.px(8), w, h: m.px(36) };
            scene.add(rect, text, if warning { Role::Warning } else { Role::Info }, None).nav = Some(Nav::Message);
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
        let keep_scroll = !self.new_page_pending && self.scope.is_some_and(|s| s.opening == version.scope.opening)
            && self.position.as_ref().zip(version.position.as_ref()).is_some_and(|(a, b)| a.section.0 == b.section.0)
            && self.lists.rows(LibraryKind::Page).is_some_and(|r| r.parent == version.position.as_ref().map(|p| p.section.0));
        let saved_offset = keep_scroll.then(|| self.lists.rows(LibraryKind::Page).map(|r| r.offset)).flatten();
        self.pages_wanted = None;
        if !keep_scroll { self.reset_page_scroll(); }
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
        if self.pages_scroll.is_some() {
            if let Some(offset) = saved_offset { self.lists.show_part(LibraryKind::Page, offset); }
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
                    self.reset_page_scroll();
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
        self.laser_pane.is_some() || self.shapes_open || self.paper_open || self.export_open || self.overview.open
    }

    pub(super) fn close_chooser(&mut self) {
        self.laser_pane = None;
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
        if self.shapes_open || self.laser_pane.is_some() { return Some(Act::CloseShapes); }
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
                self.reset_page_scroll();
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

#[cfg(test)]
mod title39 {
    use super::*;
    use crate::demo_lifecycle::{Messages, SAVE_UNCONFIRMED};

    #[test]
    fn glide399_cancel_discards_deferred_touch_but_not_wheel_position() {
        let mut b = Browser::default();
        b.pages_scroll = Some(48.);
        b.pages_wanted = Some(51.5);
        b.pages_from_finger = true;
        b.cancel_page_motion();
        assert_eq!((b.pages_scroll, b.pages_wanted), (Some(48.), None));
        b.pages_from_finger = false;
        b.pages_wanted = Some(48.025);
        b.cancel_page_motion();
        assert_eq!(b.pages_wanted, Some(48.025));
    }

    #[test]
    fn save_clock_stops_on_proof_and_warnings_outlive_actions() {
        let mut b = Browser::default();
        for (now, down, saving, expected, warning) in [
            (100, false, true, "", false), (3099, false, true, "", false),
            (3100, true, true, "", false), (3200, false, true, "Still saving…", false),
            (15099, false, true, "Still saving…", false), (15100, true, true, "Still saving…", false),
            (15101, false, true, "Saving is taking long. Keep Davaat open.", true),
            (15102, true, false, "Saving is taking long. Keep Davaat open.", true),
            (15103, false, false, "", false), (15104, false, true, "", false),
        ] {
            b.update_messages(now, down, Messages { saving, ..Default::default() }, None, "");
            assert_eq!(b.message_line(), (expected, warning));
        }
        for text in ["Could not save. Keep Davaat open.", SAVE_UNCONFIRMED, "Change not saved. Keep Davaat open."] {
            for now in [20_000, 80_000] {
                b.next_action();
                b.update_messages(now, false, Messages { warning: Some(text), ..Default::default() }, None, "");
                assert_eq!(b.message_line(), (text, true));
            }
        }
        b.status = Status::Uncertain;
        b.update_messages(90_000, false, Messages { notice: Some("Busy. Try again shortly."), ..Default::default() }, None, "");
        assert_eq!(b.message_line(), (SAVE_UNCONFIRMED, true));
        b.status = Status::default();
        for (failed, unavailable, retry, expected) in [
            (true, false, false, "Text save unconfirmed. Ctrl+Shift+Q for options."),
            (false, true, false, "Text not saved. Resize or scroll to restore the page."),
            (false, false, true, "Text not saved. Retry or Discard."),
        ] {
            let text = Messages::text_warning(true, failed, unavailable, retry);
            b.update_messages(91_000, false, Messages::default(), text, "");
            assert_eq!(b.message_line(), (expected, true));
        }
        b.update_messages(92_000, false, Messages::default(), None, "");
        assert_eq!(b.message_line(), ("", false));
    }

    #[test]
    fn library_export_and_save_changes_wait_for_lift() {
        let mut b = Browser::default();
        for text in ["Saved", "Saving…", "Writing…", "Loading list…", "Loading page…"] {
            b.status = Status::Info(text);
            b.update_messages(0, false, Messages::default(), None, "");
            assert_eq!(b.message_line(), ("", false));
        }
        for message in ["Library updated", "Already up to date"] {
            b.status = Status::Info(message);
            b.update_messages(1, false, Messages::default(), None, "");
            assert_eq!(b.message_line(), (message, false));
        }
        b.moved_to = Some("Moved to Studio".into());
        b.status = Status::Info("Library updated");
        b.update_messages(2, false, Messages::default(), None, "");
        assert_eq!(b.message_line(), ("Moved to Studio", false));
        b.query_status = Status::Warning("List unavailable");
        b.update_messages(3, false, Messages::default(), None, "");
        assert_eq!(b.message_line(), ("List unavailable", true));
        b.action_pending = true;
        b.restore_message = "Restore paused".into();
        b.update_messages(4, false, Messages::default(), None, "");
        assert_eq!(b.message_line().0, "Restore paused");
        b.action_pending = false;
        b.restore_message.clear();
        b.query_status = Status::default();
        b.status = Status::Brief { title: "Nothing changed. Try again.", panel: "No change" };
        b.update_messages(1, false, Messages::default(), None, "Exporting PDF…");
        assert_eq!(b.message_line(), ("Nothing changed. Try again. — Exporting PDF…", true));
        b.next_action();
        b.status = Status::Uncertain;
        assert!(!b.update_messages(20_000, true, Messages::default(), None, "PDF: page.pdf"));
        assert_eq!(b.message_line(), ("Nothing changed. Try again. — Exporting PDF…", true));
        assert!(b.update_messages(20_001, false, Messages::default(), None, "PDF: page.pdf"));
        assert_eq!(b.message_line().0, format!("{SAVE_UNCONFIRMED} — PDF: page.pdf"));
        b.next_action();
        b.update_messages(20_002, false, Messages::default(), None, "PDF: page.pdf");
        assert_eq!(b.message_line(), (SAVE_UNCONFIRMED, true));
        b.status = Status::default();
        for now in [21_000, 41_000] {
            b.messages.update(now, Messages::default(), ("", false), "Exporting 3 pages…", Some(crate::pdf_export::Phase::Working));
            assert_eq!(b.message_line(), ("Exporting 3 pages…", false));
        }
    }

    fn browser() -> Browser {
        let mut b = Browser::default();
        b.position = Some(PagePosition { notebook: (10, "Studio".into()), section: (11, "نام".into()),
            index: 0, total: 1, previous: None, next: None });
        b
    }

    fn scene(b: &Browser, g: Geometry, lost: usize) -> Chrome {
        b.scene(g, ExportMode::default(), Some(&PenPalette::default()), Look::default(),
            Eraser::default(), Lasso::default(), None, lost, None)
    }

    #[test]
    fn passive_message_in_both_layouts_never_replaces_loss() {
        for dpi in [96, 120, 192] {
            let m = Metrics::new(dpi);
            for w in [1440, 1136, 1025, 720, 480, 320] {
                for strip in [false, true] {
                    let g = Geometry::layout(m, m.px(w), m.px(780), strip).unwrap();
                    let mut b = browser();
                    b.strip = strip;
                    b.update_messages(1, false, Messages { warning: Some(SAVE_UNCONFIRMED), ..Default::default() }, None, "");
                    let shown = scene(&b, g, 0);
                    let c = shown.cells.iter().find(|c| c.nav == Some(Nav::Message)).expect("warning visible");
                    assert_eq!(c.text, SAVE_UNCONFIRMED);
                    assert!(c.role == Role::Warning && c.action.is_none());
                    assert_eq!(c.floating_message(g), strip);
                    assert_eq!(shown.geometry.canvas, g.canvas);
                    if strip {
                        assert_eq!((c.rect.y, c.rect.h), (g.band.h + m.px(8), m.px(36)));
                        assert!((c.rect.x * 2 + c.rect.w - g.band.w).abs() <= 1);
                        assert!(g.canvas_input(c.rect.x.into(), c.rect.y.into(), false));
                    } else { assert_eq!(c.rect.y, g.band.h); }
                    let lost = scene(&b, g, 1);
                    assert!(lost.cells[0].role == Role::Loss && lost.cells[0].action == Some(Act::Acknowledge(1)));
                    assert!(!lost.cells.iter().any(|c| c.nav == Some(Nav::Message)));
                }
            }
        }
    }

    #[test]
    fn passive_tools_footer_is_last_and_full_rows_are_left_aligned() {
        for (w, h) in [(1440, 960), (1136, 780), (1025, 600), (480, 390)] {
            let m = Metrics::new(192);
            let mut b = browser();
            b.shelf.tools = true;
            b.panel_page = usize::MAX - 10;
            let g = Geometry::layout(m, m.px(w), m.px(h), false).unwrap();
            let menu = scene(&b, g, 0);
            let footer = menu.cells.iter().find(|c| c.role == Role::BuildLabel).expect("last page");
            assert_eq!((footer.text.as_str(), footer.rect.h), (BUILD_LABEL, m.px(28)));
            assert!(footer.action.is_none() && menu.hit(footer.rect.x.into(), footer.rect.y.into()).is_none());
            assert!(!menu.cells.iter().any(|c| c.rect.y > footer.rect.y && c.rect.x >= g.panel.x));
            for c in menu.cells.iter().filter(|c| c.action.is_some() && c.rect.y >= g.panel.y && c.rect.w == g.panel.w) {
                assert!(c.nav == Some(Nav::Menu) && c.rect.h == m.px(44));
            }
        }
    }
}
