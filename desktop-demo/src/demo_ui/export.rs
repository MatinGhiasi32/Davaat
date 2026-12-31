//! A direct PDF chooser. Opening it never starts a job. Bind hits to the
//! accepted page activation, library revision, format and collection identity.
use super::*;
use browser::Browser;
use nightink::demo_bridge::{LibraryScope, LibraryVersion, PdfTarget};

// Keep the pre-warning cutoff: the third compact hit starts at 98 DIP
// and needs a full 44 DIP. The notebook is also available from Tools.
fn card_count(m: Metrics, room: i32) -> i32 {
    if room >= m.px(98) + m.px(44) { 3 } else { 2 }
}

// The chooser may omit trailing cards. Bind both layout and read-time
// validation to the same ordered destinations, never to the captions.
fn card_roots(p: &PagePosition) -> [Option<Id>; 3] {
    [None, Some(p.section.0), Some(p.notebook.0)]
}

pub(super) fn format_choice(mode: ExportMode) -> (&'static str, ExportMode) {
    match mode {
        ExportMode::A4 => ("PDF: A4", ExportMode::Continuous),
        ExportMode::Continuous => ("PDF: long", ExportMode::A4),
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct RowChoice {
    scope: LibraryScope,
    mode: ExportMode,
    pub(super) target: PdfTarget,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Choice {
    scope: LibraryScope,
    revision: u64,
    mode: ExportMode,
    root: Option<Id>,
}

impl Browser {
    pub(super) fn row_choice(&self, g: Geometry, id: Id, mode: ExportMode, blocked: bool) -> Option<RowChoice> {
        if blocked || self.reading_lists() { return None; }
        self.row_slot(g, id, mode)
    }

    fn row_slot(&self, g: Geometry, id: Id, mode: ExportMode) -> Option<RowChoice> {
        let scope = self.scope?;
        if scope.page.is_none() || self.export_open || self.action_pending || self.section_pending.is_some()
            || self.form.is_some() || self.trash || self.strip
            || self.moving.is_some() || self.shelf.moving.is_some() || self.shelf.tools
        {
            return None;
        }
        let row = if self.browsing {
            // Compact Manage is bound to the accepted single-window query.
            let row = self.selected.as_ref()?;
            if row.parent != self.parent() || !self.list.snapshot()?.rows.contains(row) { return None; }
            row
        } else {
            let row = if self.tab_menu(id) { self.tab_row()? } else { self.shelf.picked.as_ref()? };
            if !Geometry::fits_lists(g.metrics, g.client().w, g.client().h) || !self.exportable_row(row) {
                return None;
            }
            row
        };
        if row.id != id || row.deleted.is_some() || row.kind == LibraryKind::Notebook { return None; }
        let target = PdfTarget::Row { id, kind: row.kind, parent: row.parent?, revision: self.revision };
        Some(RowChoice { scope, mode, target })
    }

    pub(crate) fn export_row(&self, shown: RowChoice, g: Geometry, owner: &LibraryVersion,
                             mode: ExportMode, ink_selected: bool) -> Option<PdfTarget> {
        let PdfTarget::Row { id, revision, .. } = shown.target else { return None };
        if shown.scope != owner.scope || revision != owner.revision || self.position != owner.position {
            return None;
        }
        (self.row_choice(g, id, mode, ink_selected)? == shown).then_some(shown.target)
    }

    fn current_section(&self, g: Geometry) -> bool {
        let Some(p) = &self.position else { return false };
        let Some(page) = self.scope.and_then(|scope| scope.page) else { return false };
        if Geometry::fits_lists(g.metrics, g.client().w, g.client().h) {
            // An empty tab leaves the previous sheet open. Never silently
            // substitute its section for the one the user is browsing.
            self.listed_section().is_some_and(|row| row.id == p.section.0)
                && self
                    .lists
                    .rows(LibraryKind::Page)
                    .is_some_and(|rows| rows.snapshot.page == Some(page) && !rows.snapshot.rows.is_empty())
        } else {
            // The compact browser has no tabs / three-window query. Its
            // accepted page position and current children query must agree.
            self.book() == Some(p.notebook.0)
                && matches!(self.query(), nightink::library::LibraryQuery::PageList { section, .. } if section == p.section.0)
                && self.list.snapshot().is_some_and(|s| s.page == Some(page) && !s.rows.is_empty())
        }
    }

    fn choice(&self, g: Geometry, mode: ExportMode, ink_selected: bool, root: Option<Id>) -> Option<Choice> {
        if ink_selected || self.reading_lists() { return None; }
        self.choice_slot(g, mode, root)
    }

    fn choice_slot(&self, g: Geometry, mode: ExportMode, root: Option<Id>) -> Option<Choice> {
        let scope = self.scope?;
        let p = self.position.as_ref()?;
        if !self.export_open
            || self.action_pending
            || self.section_pending.is_some()
            || self.form.is_some()
            || scope.page.is_none()
            || !self.normal()
            || self.trash
        {
            return None;
        }
        if let Some(id) = root {
            if id != p.notebook.0 && (id != p.section.0 || !self.current_section(g)) {
                return None;
            }
        }
        Some(Choice { scope, revision: self.revision, mode, root })
    }

    // Called after the shell's second busy check, after pumping the owner.
    // Outer None means refuse, never reinterpret a lost collection as a page.
    pub(crate) fn export_root(
        &self,
        shown: Choice,
        g: Geometry,
        owner: &LibraryVersion,
        mode: ExportMode,
        ink_selected: bool,
    ) -> Option<Option<Id>> {
        if shown.scope != owner.scope || shown.revision != owner.revision || self.position != owner.position {
            return None;
        }
        (self.choice(g, mode, ink_selected, shown.root)? == shown).then_some(shown.root)
    }

    pub(super) fn chooser_frame(&self, g: Geometry, mut panel: Panel<'_>, warning: bool) -> Chrome {
        let m = g.metrics;
        let tall = g.panel.h >= m.px(300);
        let lost = panel.lost;
        let status = panel.status;
        let regular = self.normal() && Geometry::fits_lists(m, g.band.w, g.client().h);
        let mut out = if regular {
            // Keep the accepted, measured workspace header, including the
            // active tab, section line and loss gate. Replace only the list.
            let mut frame = panel.workspace(
                g,
                &pages::Lists::from_owner(&self.lists),
                &self.widths,
                self.first,
                warning,
                &self.shelf,
            );
            frame.cells.retain(|c| c.rect.y < g.panel.y || c.rect.x < g.canvas.x);
            frame
        } else {
            let mut frame = Chrome {
                targets: Default::default(),
                section_line: None,
                geometry: g,
                cells: vec![],
                has_bitmap: true,
            };
            // The chooser controls occupy only the right column on a short
            // window. Keep the path on the left; a warning still takes priority.
            let reserved = if tall || lost != 0 { 0 } else { g.panel.w };
            let room = g.band.w - reserved;
            if room >= m.px(280) {
                if room < m.px(600) && !warning && panel.status == "Saved" {
                    panel.status = "";
                }
                panel.context(&mut frame, warning, reserved, &self.widths);
            }
            panel.band(&mut frame);
            frame
        };
        // With the header hidden or too narrow, give important status its
        // own line inside the borrowed column, not on top of the canvas.
        // Reserve every existing command first, including the third card
        // whenever it would have fitted before a warning arrived.
        if lost == 0 && !status.is_empty() && (warning || status != "Saved" || g.panel.h >= m.px(342))
            && !out.cells.iter().any(|c| c.nav == Some(Nav::Message))
        {
            let inset = if g.strip { m.px(40) } else { 0 };
            let needed = if tall { m.px(216) + m.px(64) } else {
                inset + card_count(m, g.panel.h - inset) * m.px(40)
            };
            let h = m.px(22).min(g.panel.h - needed);
            let line = Box2 { y: g.panel.y + g.panel.h - h, h, ..g.panel }.inset(m.px(12), 0);
            out.add(line, status, if warning { Role::Warning } else { Role::Info }, None).nav = Some(Nav::Message);
        }
        out
    }

    pub(super) fn export_scene(&self, g: Geometry, panel: Panel<'_>, warning: bool) -> Chrome {
        let m = g.metrics;
        let p = self.position.as_ref().unwrap();
        let tall = g.panel.h >= m.px(300);
        let (pdf_mode, ink_selected, lost) = (panel.pdf_mode, panel.ink_selected, panel.lost);
        let mut out = self.chooser_frame(g, panel, warning);
        out.targets.chooser = true;
        if g.band.w < m.px(1100) {
            // Compact title rows borrow spare tab space for Tools. The
            // chooser has its own persistent Tools cell next to Back; do
            // not duplicate it under the acknowledgement strip.
            out.cells.retain(|c| c.action != Some(Act::Utilities) || c.rect.y != g.band.h);
        }
        for c in &mut out.cells {
            if c.action == Some(Act::OpenExport) {
                c.action = Some(Act::CloseExport);
                c.selected = true;
            } else if c.nav == Some(Nav::List) {
                c.selected = self.listed.unwrap_or(g.band.w >= m.px(1000));
            }
        }
        let action = |root| self.choice(g, pdf_mode, ink_selected, root).map(Act::ExportCurrent);
        let (mode, next) = format_choice(pdf_mode);
        // On very short clients the format and dismissal share the context
        // row instead of paginating either of the primary actions.
        let inset = if g.strip && !tall { m.px(40) } else { 0 };
        if tall || lost == 0 {
            let row = if tall {
                Box2 { h: m.px(44), y: g.panel.y + m.px(8), ..g.panel }
            } else if g.strip {
                Box2 { h: inset, ..g.panel }
            } else {
                Box2 { y: g.band.h, h: g.panel.y - g.band.h, ..g.panel }
            };
            let at = |left, right| Box2 { x: row.x + m.px(left), w: m.px(right) - m.px(left), ..row };
            out.add(at(8, 84), "Back", Role::Quiet, Some(Act::CloseExport));
            out.add(at(84, 144), "Tools", Role::Quiet, Some(Act::Utilities));
            out.add(at(144, 232), mode, Role::Button, Some(Act::SetPdfMode(next)))
                .nav = Some(Nav::Shelf(shelf::Tile::Format { compact: true }));
        }
        let pages = self.lists.rows(LibraryKind::Page);
        let page_name = self.page_name()
            .unwrap_or_else(|| format!("Page {} of {}", p.index + 1, p.total));
        let (section, chip) = if self.current_section(g) {
            (p.section.1.clone(), self.shelf.active_color)
        } else if let Some(row) = self.listed_section().filter(|r| r.id != p.section.0) {
            (pages::name(row), Some(row.color))
        } else {
            ("Section unavailable".into(), None)
        };
        let bottom = out.chooser_bottom();
        let room = bottom - g.panel.y - inset;
        let cards = card_count(m, g.panel.h - inset);
        // Keep the caption next to the format and the page, not below the
        // picture export or under an in-flight export receipt.
        let manual = pdf_mode == ExportMode::A4 && self.has_manual_cuts;
        let warn = pdf_mode == ExportMode::A4 && self.title_left_out;
        let picture = bottom - g.panel.y >= m.px(424);
        let warning_h = if warn { m.px(40) } else { 0 };
        let body = if tall { m.px(56) } else { 0 };
        let note = manual && (picture || room - body - warning_h >= m.px(64) + cards * m.px(40));
        if note {
            let y = g.panel.y + if tall { m.px(52) } else { inset };
            let line = Box2 { x: g.panel.x + m.px(12), y, w: g.panel.w - m.px(24), h: m.px(18) };
            out.add(line, "Uses your page cuts", Role::PaperHeading, None);
        }
        // Preserve the established picture/receipt slots and every destination
        // on the shortest clients. At minimum height the tick shares the final
        // row; normally it occupies a full-width 44 DIP row of its own.
        let first = body + if note { m.px(18) } else { 0 };
        let available = room - first;
        let tick_h = m.px(44);
        let inline = !picture && available < cards * m.px(40) + tick_h;
        let warning_fits = picture || available >= cards * m.px(40) + tick_h + warning_h;
        let cards_area = if picture { m.px(288) - first } else {
            available - if inline { 0 } else { tick_h } - if warning_fits { warning_h } else { 0 }
        };
        let pitch = (cards_area / cards).min(m.px(76));
        let gap = m.px(8).min((pitch - m.px(40)).max(0));
        let mut tick = Box2 { x: g.panel.x + m.px(12), w: g.panel.w - m.px(24),
            y: g.panel.y + inset + if picture { m.px(340) } else { first + pitch * cards }, h: tick_h };
        for (i, ((text, name, chip), root)) in [
            ("Export current page", page_name, None),
            ("Export whole section", section, chip),
            ("Export notebook", p.notebook.1.clone(), None),
        ]
        .into_iter()
        .zip(card_roots(p))
        .enumerate()
        {
            // Below the normal minimum height, notebook is still in Tools.
            let i = i as i32;
            if i >= cards { break; }
            let top = first + i * pitch + gap / 2;
            let h = (pitch - gap).min(m.px(64));
            let mut rect = Box2 { x: g.panel.x + m.px(12), y: g.panel.y + inset + top, w: g.panel.w - m.px(24), h };
            if inline && i == cards - 1 {
                let left = rect.x + m.px(128);
                tick = Box2 { x: left, w: rect.x + rect.w - left, y: rect.y, h: rect.h };
                rect.w = left - rect.x;
            }
            let command = action(root);
            let c = out.add(rect, text, if command.is_some() { Role::Button } else { Role::Disabled }, command);
            c.nav = Some(Nav::ExportChoice { chip });
            c.subtitle = Some(name.into_boxed_str());
        }
        let toggle = (lost == 0 && action(None).is_some() && self.receipt.as_ref()
            .is_none_or(|r| r.phase != crate::pdf_export::Phase::Working))
            .then_some(Act::Heading(heading::Command::Export(!self.export_heading)));
        out.add(tick, "Title and date", Role::ExportHeading, toggle).selected = self.export_heading;
        if warn && warning_fits {
            let area = Box2 { y: tick.y + tick.h, h: warning_h, ..tick };
            out.add(area, "Title left out: no room above your first cut.", Role::ExportWarning, None);
        }
        if picture {
            let rect = Box2 { x: g.panel.x + m.px(12), y: g.panel.y + m.px(292),
                w: m.px(228) - m.px(12), h: m.px(336) - m.px(292) };
            let command = action(None).map(|_| Act::SavePicture { chooser: true, revision: self.revision });
            let role = if command.is_some() { Role::Button } else { Role::Disabled };
            out.add(rect, "Save page as picture", role, command).nav = Some(Nav::SavePicture);
        }
        if tall
            && self.listed_section().is_some_and(|r| r.id != p.section.0)
            && pages.as_ref().is_some_and(|r| r.offset == 0 && r.snapshot.rows.is_empty())
        {
            let note = Box2 { x: g.panel.x + m.px(12), y: tick.y + tick.h + warning_h + m.px(4), w: g.panel.w - m.px(24), h: m.px(28) };
            if note.y + note.h <= bottom {
                out.add(note, "No pages in this section", Role::Info, None);
            }
        }
        out
    }
}

impl Chrome {
    // Cards, shape tiles and PDF receipts share the same lower edge.
    pub(crate) fn chooser_bottom(&self) -> i32 {
        let col = self.geometry.panel;
        self.cells.iter().find(|c| c.nav == Some(Nav::Message) && c.rect.y >= col.y)
            .map_or(col.y + col.h, |c| c.rect.y)
    }
}

impl Act {
    pub(crate) fn export_format(&self) -> crate::pdf_export::Format {
        use crate::pdf_export::Format;
        if matches!(self, Self::SavePicture { .. }) { Format::Png } else { Format::Pdf }
    }

    pub(crate) fn pdf_intent(&self) -> bool {
        matches!(self, Self::OpenExport | Self::SavePicture { .. } | Self::ExportCurrent(_) | Self::ExportPdf(_) | Self::ExportTool(_) | Self::ExportRow(_) | Self::SetPdfMode(_))
    }
}

impl Browser {
    pub(crate) fn pdf_visible(&self) -> bool {
        self.export_open || self.shelf.picked.is_some() || self.selected.is_some()
    }

    pub(crate) fn reading_lists(&self) -> bool { self.querying_search || self.querying_lists || self.list.awaiting_reply() }

    /// Only a waiting PDF command may cross an outstanding read. A frame,
    /// the clock guard, and matching Down/Up are still required by the shell.
    pub(crate) fn control_hit(&self, scene: &Chrome, index: usize, tag: crate::demo_lifecycle::PaintTag)
        -> Option<crate::demo_lifecycle::PaintHit>
    {
        let action = scene.cells.get(index)?.action.as_ref()?;
        if !self.study_allows(action) || !self.heading_current(scene, action) { return None; }
        let export = action.pdf_intent();
        if matches!(action, Act::Backup(c) if !self.accepts_backup(*c)) { return None; }
        if (self.transferring() && !matches!(action, Act::Acknowledge(_)) || self.action_pending) && !self.cancel_backup(action) { return None; }
        if self.reading_lists() && !export && !self.cancel_backup(action) { return None; }
        let (lost, ok) = if let Act::Acknowledge(n) = action {
            let target = scene.targets.ok?;
            if target.revision != self.revision || index != 0 || *n == 0 || self.ok_run()? != target.paused
                || scene.targets.scope != self.scope || scene.cells[index].role != Role::Loss { return None; }
            (*n, Some((target, 0)))
        } else { (0, None) };
        Some(crate::demo_lifecycle::PaintHit { tag, index, lost, ok, export, restore: self.restore_hit(action) })
    }

    // A prior toggle or another activation can retire an otherwise identical
    // looking cell while a contact is captured. Never invert an unseen value.
    fn heading_current(&self, scene: &Chrome, action: &Act) -> bool {
        let Act::Heading(cmd) = action else { return true };
        if scene.targets.scope != self.scope || self.scope.is_none_or(|s| s.page.is_none()) { return false; }
        if let heading::Command::Export(next) = cmd {
            return self.export_open && self.normal() && *next != self.export_heading
                && scene.targets.heading_export == self.export_heading
                && !self.action_pending && !self.reading_lists()
                && self.receipt.as_ref().is_none_or(|r| r.phase != crate::pdf_export::Phase::Working);
        }
        true
    }

    pub(crate) fn stage_command(&self, scene: &Chrome, hit: crate::demo_lifecycle::PaintHit,
                                life: &mut crate::demo_lifecycle::Life<impl crate::demo_adapter::DesktopPort>) -> Option<Act> {
        let action = scene.command(hit.index).or_else(|| self.study_reveal(scene, life.viewport(), hit.index))?;
        if !self.study_allows(&action) || !self.heading_current(scene, &action) { return None; }
        if hit.export != action.pdf_intent() || hit.restore != self.restore_hit(&action) { return None; }
        if hit.ok.is_some() || hit.lost != 0 || matches!(action, Act::Acknowledge(_)) {
            let (ok, _) = hit.ok?;
            let proposal = crate::demo_lifecycle::PaintHit { ok: Some((ok, 0)), ..hit };
            return (life.ok_current(hit) && self.control_hit(scene, hit.index, hit.tag) == Some(proposal)
                && action == Act::Acknowledge(hit.lost)).then_some(action);
        }
        if matches!(action, Act::Backup(c) if !self.accepts_backup(c)) { return None; }
        if self.cancel_backup(&action) {
            return (!super::interaction::busy(life) && !life.save_failed() && life.lost_strokes() == 0
                && life.close() == crate::demo_lifecycle::Close::Open).then_some(action);
        }
        if self.transferring() && !matches!(action, Act::Acknowledge(_)) { return None; }
        if !hit.export && !matches!(action, Act::Acknowledge(_)) && !self.can_change(life) { return None; }
        Some(action)
    }

    pub(crate) fn activation(&self) -> Option<LibraryScope> { self.scope }

    pub(crate) fn open_pdf(&mut self, g: Geometry, palette: &PenPalette) -> bool {
        if !self.can_open_export(false) || !self.outside_pen(&Act::OpenExport, palette, g) { return false; }
        self.route_at(g, Act::OpenExport, false, None);
        self.export_open
    }

    pub(crate) fn displayed_pdf(&self, action: &Act, g: Geometry, v:&LibraryVersion, mode:ExportMode) -> bool {
        if self.studying() { return false; }
        if !self.reading_lists() {return self.pdf_target(action,g,v,mode).is_some();}
        // A read may disable hits after the tap. Rebind the same target
        // without granting a hit or allowing snapshot acquisition.
        if self.form.is_some() || self.section_pending.is_some() || self.trash
            || self.scope != Some(v.scope) || self.revision != v.revision || self.position != v.position
        {
            return false;
        }
        match *action {
            Act::ExportCurrent(c) => self.choice_slot(g, mode, c.root) == Some(c),
            Act::ExportRow(c) => matches!(c.target, PdfTarget::Row { id, .. } if self.row_slot(g, id, mode) == Some(c)),
            _ => self.pdf_target(action, g, v, mode).is_some(),
        }
    }

    // After displayed_pdf has rebound the target, require its own slot in
    // the fitted scene. A selected row can survive paging off its actions.
    pub(crate) fn has_pdf_slot(&self, scene: &Chrome, action: &Act) -> bool {
        if self.reading_lists() {
            let disabled = |c: &CellPaint| self.receipt.is_none() && c.action.is_none() && c.role == Role::Disabled;
            match *action {
                Act::ExportRow(row) => {
                    let tile = Nav::Shelf(shelf::Tile::Export { compact: self.browsing });
                    return matches!(row.target, PdfTarget::Row { id, .. } if scene.targets.selected == Some(id))
                        && scene.cells.iter().any(|c| c.nav == Some(tile) && disabled(c));
                }
                Act::ExportCurrent(choice) => {
                    let Some(p) = &self.position else { return false };
                    return scene.targets.chooser && scene.cells.iter()
                        .filter(|c| matches!(c.nav, Some(Nav::ExportChoice { .. })))
                        .zip(card_roots(p))
                        .any(|(c, root)| root == choice.root && disabled(c));
                }
                _ => {}
            }
        }
        scene.cells.iter().any(|c| c.action.as_ref() == Some(action))
    }

    pub(crate) fn pdf_target(&self, action: &Act, g: Geometry, v: &LibraryVersion, mode: ExportMode)
        -> Option<Option<PdfTarget>>
    {
        if self.studying() { return None; }
        if let Act::ExportTool(choice) = action {
            if choice.scope != v.scope || choice.revision != v.revision || self.position != v.position
                || self.tool_choice(g,choice.id,mode).as_ref()!=Some(choice) {return None;}
            return Some(Some(PdfTarget::Collection(choice.id)));
        }
        match *action {
            Act::SavePicture { chooser, revision } => {
                let source = if chooser { self.choice(g, mode, false, None).is_some() }
                    else { !self.chooser_open() && self.selected.is_none() && !g.strip };
                (source && self.picture_available && self.scope == Some(v.scope) && v.scope.page.is_some()
                    && revision == v.revision && self.revision == revision && self.position == v.position
                    && self.form.is_none() && !self.trash && !self.action_pending && self.section_pending.is_none()
                    && self.moving.is_none() && self.shelf.moving.is_none()).then_some(None)
            }
            Act::ExportCurrent(choice) => self.export_root(choice, g, v, mode, false).map(|id| id.map(PdfTarget::Collection)),
            Act::ExportRow(choice) => self.export_row(choice, g, v, mode, false).map(Some),
            Act::ExportPdf(root) if self.form.is_none() && !self.export_open => {
                if let Some(id) = root {
                    let row = self.selected.as_ref()?;
                    if row.id != id || row.parent != self.parent() || row.deleted.is_some() || row.kind != LibraryKind::Notebook
                        || !self.list.snapshot()?.rows.contains(row) { return None; }
                }
                Some(root.map(PdfTarget::Collection))
            }
            _ => None,
        }
    }

    pub(crate) fn pdf_label(&self, action: &Act) -> Option<String> {
        match action {
            Act::ExportTool(choice) => Some(choice.name.clone()),
            Act::ExportRow(_) => self.tab_row().or(self.selected.as_ref()).or(self.shelf.picked.as_ref()).map(pages::name),
            Act::ExportPdf(Some(_)) => self.selected.as_ref().map(pages::name),
            Act::ExportCurrent(Choice { root: Some(id), .. }) => self.position.as_ref().map(|p| {
                if *id == p.section.0 { p.section.1.clone() } else { p.notebook.1.clone() }
            }),
            _ => self.page_name(),
        }
    }

    fn page_name(&self) -> Option<String> {
        let page = self.scope?.page?;
        let section = self.position.as_ref()?.section.0;
        self.lists.rows(LibraryKind::Page).map(|r| r.snapshot).into_iter().chain(self.list.snapshot())
            .flat_map(|s| &s.rows).find(|r| r.kind == LibraryKind::Page && r.id == page
                && r.parent == Some(section) && r.deleted.is_none()).map(pages::name)
    }
}

#[derive(Clone,PartialEq)]
pub(crate) struct ToolChoice {
    scope:LibraryScope, revision:u64, mode:ExportMode, kind:LibraryKind,
    id:Id, parent:Option<Id>, name:String,
}

impl Browser {
    // Tools is not Manage. Use the same displayed, accepted context to
    // build the caption, suggest a filename and validate the final command.
    pub(super) fn tools_position(&self, regular:bool)->Option<PagePosition> {
        let mut shown=self.position.clone()?;
        if regular {
            if let Some(book)=self.lists.rows(LibraryKind::Notebook).and_then(|b|b.snapshot.rows.iter().find(|r|Some(r.id)==self.book() && r.deleted.is_none())) {
                shown.notebook=(book.id,pages::name(book));
            } else if self.book()!=Some(shown.notebook.0) {shown.notebook.1.clear();}
            if let Some(row)=self.listed_section() {shown.section=(row.id,pages::name(row));}
            else {shown.section.1.clear();}
        }
        Some(shown)
    }
    pub(super) fn tool_choice(&self,g:Geometry,id:Id,mode:ExportMode)->Option<ToolChoice> {
        if !self.shelf.tools || !self.normal() || self.export_open || self.form.is_some() || self.trash || self.action_pending || self.section_pending.is_some() {return None;}
        let regular=Geometry::fits_lists(g.metrics,g.client().w,g.client().h);
        let shown=self.tools_position(regular)?;
        let (kind,parent,name)=if shown.section.0==id && (regular || self.current_section(g)) {
            (LibraryKind::Section,Some(shown.notebook.0),shown.section.1)
        } else if shown.notebook.0==id {(LibraryKind::Notebook,None,shown.notebook.1)} else {return None};
        if name.is_empty(){return None;}
        Some(ToolChoice{scope:self.scope?,revision:self.revision,mode,kind,id,parent,name})
    }
}
