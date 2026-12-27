//! A direct PDF chooser. Opening it never starts a job. Bind hits to the
//! accepted page activation, library revision, format and collection identity.
use super::*;
use browser::Browser;
use nightink::demo_bridge::{LibraryScope, LibraryVersion, PdfTarget};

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
    target: PdfTarget,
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
        let scope = self.scope?;
        if blocked || scope.page.is_none() || self.export_open || self.action_pending || self.section_pending.is_some()
            || self.querying_lists || self.list.awaiting_reply() || self.form.is_some() || self.trash || self.strip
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
            let row = self.shelf.picked.as_ref()?;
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
                && self.query()
                    == nightink::library::LibraryQuery::Children {
                        parent: Some(p.section.0),
                        offset: self.offset,
                        limit: ROWS,
                    }
                && self.list.snapshot().is_some_and(|s| s.page == Some(page) && !s.rows.is_empty())
        }
    }

    fn choice(&self, g: Geometry, mode: ExportMode, ink_selected: bool, root: Option<Id>) -> Option<Choice> {
        let scope = self.scope?;
        let p = self.position.as_ref()?;
        if !self.export_open
            || self.action_pending
            || self.section_pending.is_some()
            || ink_selected
            || self.querying_lists
            || self.list.awaiting_reply()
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

    pub(super) fn export_scene(&self, g: Geometry, panel: Panel<'_>, warning: bool) -> Chrome {
        let m = g.metrics;
        let p = self.position.as_ref().unwrap();
        let tall = g.panel.h >= m.px(300);
        let (pdf_mode, ink_selected, lost) = (panel.pdf_mode, panel.ink_selected, panel.lost);
        let status = panel.status;
        let regular = Geometry::fits_lists(m, g.band.w, g.client().h);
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
            if lost != 0 || tall {
                panel.context(&mut frame, warning, 0, &self.widths);
            }
            panel.band(&mut frame);
            frame
        };
        // Hidden tabs and narrow workspaces lack room for status in the header.
        if (regular || g.strip) && lost == 0 && !status.is_empty() && g.panel.h >= m.px(314) + m.px(28)
            && !out.cells.iter().any(|c| c.nav == Some(Nav::Message))
        {
            out.add(Box2 { y: g.panel.y + m.px(314), h: m.px(28), ..g.panel }, status, Role::Info, None);
        }
        out.targets.chooser = true;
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
                Box2 { y: g.band.h, h: g.canvas.y - g.band.h, ..g.panel }
            };
            let at = |left, right| Box2 { x: row.x + m.px(left), w: m.px(right) - m.px(left), ..row };
            out.add(at(8, 84), "Back", Role::Quiet, Some(Act::CloseExport));
            out.add(at(84, 144), "Tools", Role::Quiet, Some(Act::Utilities));
            out.add(at(144, 232), mode, Role::Button, Some(Act::SetPdfMode(next)));
        }
        let page = self.scope.and_then(|s| s.page);
        let pages = self.lists.rows(LibraryKind::Page);
        let page_name = pages
            .as_ref()
            .map(|r| r.snapshot)
            .into_iter()
            .chain(self.list.snapshot())
            .flat_map(|s| &s.rows)
            .find(|r| {
                r.kind == LibraryKind::Page
                    && Some(r.id) == page
                    && r.parent == Some(p.section.0)
                    && r.deleted.is_none()
            })
            .map(pages::name)
            .unwrap_or_else(|| format!("Page {} of {}", p.index + 1, p.total));
        let section = if self.current_section(g) {
            p.section.1.clone()
        } else if let Some(row) = self.listed_section().filter(|r| r.id != p.section.0) {
            pages::name(row)
        } else {
            "Section unavailable".into()
        };
        let (start, pitch, height) = if tall {
            (64, 76, 64)
        } else if g.panel.h - inset >= m.px(192) {
            (4, 62, 56)
        } else {
            (2, 48, 44)
        };
        for (i, (text, name, root)) in [
            ("Export current page", page_name, None),
            ("Export whole section", section, Some(p.section.0)),
            ("Export notebook", p.notebook.1.clone(), Some(p.notebook.0)),
        ]
        .into_iter()
        .enumerate()
        {
            let top = inset + m.px(start + i as i32 * pitch);
            // Below the normal minimum height, notebook is still in Tools.
            if top + m.px(height) > g.panel.h {
                break;
            }
            let rect =
                Box2 { x: g.panel.x + m.px(12), y: g.panel.y + top, w: g.panel.w - m.px(24), h: m.px(height) };
            let command = action(root);
            let c = out.add(rect, text, if command.is_some() { Role::Button } else { Role::Disabled }, command);
            c.nav = Some(Nav::ExportChoice);
            c.subtitle = Some(name.into_boxed_str());
        }
        if tall
            && self.listed_section().is_some_and(|r| r.id != p.section.0)
            && pages.as_ref().is_some_and(|r| r.offset == 0 && r.snapshot.rows.is_empty())
        {
            let note = Box2 { x: g.panel.x + m.px(12), y: g.panel.y + m.px(282), w: g.panel.w - m.px(24), h: m.px(28) };
            if note.y + note.h <= g.client().h {
                out.add(note, "No pages in this section", Role::Info, None);
            }
        }
        out
    }
}
