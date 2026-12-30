//! Search is a view, not a name form: the canvas, Undo and other page shortcuts
//! stay live. At most one read occupies the existing owner mailbox. Retire a
//! stale key on every edit, including when the same letters are typed again.
use super::{browser::Browser, shelf::Tile, *};
use crate::demo_lifecycle::{PaintHit, PaintTag};
use nightink::demo_bridge::{LibraryKey, LibraryResult, LibraryScope, LibraryUpdate, LibraryVersion, TryError};
mod shortcuts;
use nightink::library::{FindQuery, NameResults, NameWindow, MAX_LIBRARY_NAME_BYTES};

pub(crate) struct OpeningMatch {
    hit: nightink::library::NameHit,
    compact: bool,
    close_shelf: bool,
}

#[derive(Default)]
pub(crate) struct Search {
    pub(super) active: Option<Id>,
    text: String,
    all_stars: bool,
    visible: Vec<usize>,
    projected: Option<Geometry>,
    high: Option<u16>,
    window: NameWindow,
    request: Option<LibraryKey>,
    results: Option<NameResults>,
    mark: usize,
    reselect: Option<Id>,
    failed: bool,
}

impl Search {
    pub(crate) fn current(&self) -> Option<Id> {
        Some(self.results.as_ref()?.hits.get(self.mark)?.row.id)
    }

    pub(super) fn refresh(&mut self) {
        // Re-read the same bounded window so opening a result doesn't hide
        // its neighbours. Only the ID and cursor cross the revision boundary.
        if let Some(id) = self.current() {
            self.reselect = Some(id);
        } else if self.reselect.is_none() {
            // A revision interrupted a boundary step. Seek its anchor rather
            // than applying an old direction to a possibly new first/last row.
            if let NameWindow::After(id) | NameWindow::Before(id) = self.window {
                self.window = NameWindow::At(id);
            }
        }
        self.visible.clear();
        self.projected = None;
        self.request = None;
        self.results = None;
        self.failed = false;
    }

    pub(crate) fn edit(&mut self, unit: u16) -> bool {
        // WM_CHAR supplies UTF-16 units. Never display or query half a scalar.
        let pending = self.high.take();
        if unit == 8 {
            if self.text.pop().is_none() {
                return self.back_to_shortcuts();
            }
        } else {
            let c = match unit {
                0..=0x1f | 0x7f => return false,
                0xd800..=0xdbff => {
                    if self.text.len() + 4 <= MAX_LIBRARY_NAME_BYTES {
                        self.high = Some(unit);
                    }
                    return false;
                }
                0xdc00..=0xdfff => {
                    let Some(high) = pending else { return false };
                    let Some(Ok(c)) = char::decode_utf16([high, unit]).next() else { return false };
                    c
                }
                _ => char::from_u32(u32::from(unit)).unwrap(),
            };
            if self.text.len() + c.len_utf8() > MAX_LIBRARY_NAME_BYTES {
                return false;
            }
            self.text.push(c);
        }
        self.all_stars = false;
        self.refresh();
        self.window = NameWindow::First;
        self.reselect = None;
        self.mark = 0;
        true
    }

    fn accept(&mut self, results: NameResults) {
        if let Some(total) = results.starred_total {
            self.reselect = None;
            let first_visit = total.min(44);
            self.mark = if first_visit < results.hits.len() { first_visit } else { 0 };
            self.results = Some(results);
            return;
        }
        self.mark = match self.reselect.take() {
            Some(id) => match results.hits.iter().position(|h| h.row.id == id) {
                Some(index) => index,
                None if self.window != NameWindow::At(id) && (results.earlier || results.more) => {
                    // Displaced: never publish a provisional first row. At(id)
                    // seeks it once, or returns global-first if no longer a match.
                    self.window = NameWindow::At(id);
                    return;
                }
                None => 0,
            },
            None if matches!(self.window, NameWindow::Before(_)) => results.hits.len().saturating_sub(1),
            None => 0,
        };
        self.results = Some(results);
    }

    pub(crate) fn step(&mut self, down: bool) {
        let Some(results) = &self.results else { return };
        if results.starred_total.is_some() {
            if let Some(index) = self.visible.iter().position(|&i| i == self.mark) {
                let next = if down { index + 1 } else { index.saturating_sub(1) };
                if let Some(&i) = self.visible.get(next) { self.mark = i; }
            }
            return;
        }
        if !down {
            if self.mark > 0 {
                self.mark -= 1;
            } else if results.earlier {
                let Some(first) = results.hits.first() else { return };
                self.window = NameWindow::Before(first.row.id);
                self.results = None;
            }
        } else if self.mark + 1 < results.hits.len() {
            self.mark += 1;
        } else if results.more {
            self.more(results.hits.len());
        }
    }

    fn more(&mut self, end: usize) {
        let Some(results) = &self.results else { return };
        if end < results.hits.len() {
            self.mark = end;
        } else if end == results.hits.len() && results.more {
            let Some(last) = results.hits.last() else { return };
            self.window = NameWindow::After(last.row.id);
            self.results = None;
            self.mark = 0;
        }
    }

    fn result_row(&self, out: &mut Chrome, area: Box2, hit: &nightink::library::NameHit, selected: bool, star: bool) {
        let row = &hit.row;
        out.tile(area, pages::name(row), Tile::Found(row.kind, row.color, Some(row.id) == self.active, star),
            Some(Act::Found(row.id)), selected);
        let cell = out.cells.last_mut().unwrap();
        cell.subtitle = Some(hit.notebook.as_ref().map_or("Notebook", |(_, n)| n.as_str()).into());
        cell.section_name = hit.section.as_deref().map(Into::into);
    }

    pub(super) fn paint(&self, out: &mut Chrome, area: Box2, compact: bool) {
        let m = out.geometry.metrics;
        let rect = |x, y, w, h| Box2 {
            x: area.x + m.px(x),
            y: area.y + m.px(y),
            w: m.px(w),
            h: m.px(h),
        };
        let (field, close, top, height) = if compact {
            (rect(8, 2, 180, 40), rect(192, 2, 40, 40), 44, 48)
        } else {
            (rect(12, 10, 212, 40), rect(228, 8, 44, 44), 60, 56)
        };
        let text = &self.text;
        out.tile(field, text, Tile::FindField, None, false);
        out.tile(close, "", Tile::FindClose, Some(Act::CloseFind), false);
        let mut y = area.y + m.px(top);
        let mut hint = |lines: &[&str]| {
            for &line in lines {
                let h = m.px(20);
                if y + h > area.y + area.h {
                    break;
                }
                out.tile(
                    Box2 {
                        x: area.x + m.px(18),
                        y,
                        w: area.w - m.px(24),
                        h,
                    },
                    line,
                    Tile::Question,
                    None,
                    false,
                );
                y += h;
            }
        };
        if self.failed {
            return hint(&["Search unavailable.", "Edit the name to try again."]);
        }
        let Some(results) = &self.results else { return };
        if results.hits.is_empty() {
            if self.all_stars { return hint(&["No starred pages."]); }
            if text.trim().is_empty() { return hint(&["Finds notebooks, sections and pages", "by name, not your handwriting."]); }
            return hint(&["No name contains this.", "Handwriting is not searched."]);
        }
        let room = area.y + area.h - y;
        let h = m.px(height);
        let body = Box2 { y, h: room, ..area };
        if let Some(total) = results.starred_total { return self.project(out, body, compact, results, total); }
        let fit = room / h;
        if fit < 1 { return; }
        // Lay out at most 64 results. Page one may fit an extra result;
        // each later page needs room for Earlier and, if necessary, More.
        // Walk from the start so paging one step back never skips a row.
        let pager = if fit >= 3 { m.px(44) } else { 0 };
        let mut start = 0;
        let (end, earlier, more) = loop {
            let earlier = pager > 0 && (start > 0 || results.earlier);
            let available = room - if earlier { pager } else { 0 };
            let more = pager > 0 && (results.more || results.hits.len() - start > (available / h) as usize);
            let count = ((available - if more { pager } else { 0 }) / h) as usize;
            let end = (start + count).min(results.hits.len());
            if self.mark < end { break (end, earlier, more); }
            start = end;
        };
        if earlier {
            out.nav(Box2 { y, h: pager, ..area }, if self.all_stars { "Earlier" } else { "Earlier results" },
                Nav::Earlier, Some(Act::EarlierResults(results.hits[start].row.id)), false);
            y += pager;
        }
        for (i, hit) in results.hits[start..end].iter().enumerate() {
            self.result_row(out, Box2 { y, h, ..area }, hit, start + i == self.mark, self.all_stars);
            y += h;
        }
        if more {
            out.nav(Box2 { y, h: pager, ..area }, if self.all_stars { "More" } else { "More results" },
                Nav::Later, Some(Act::MoreResults(results.hits[end - 1].row.id)), false);
        }
    }
}

/// One dispatch only. A notebook result also needs this proof: opening it is
/// local and would otherwise bypass the owner's page-action revision check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FindEnter {
    pub hit: PaintHit,
    pub id: Id,
    scope: LibraryScope,
    revision: u64,
}

impl FindEnter {
    // First match the consumed hit after the signal drain. Once the action has
    // been resolved, require that exact result again after maintenance.
    pub(crate) fn rechecked(self, current: Option<Self>, hit: PaintHit, action: Option<&Act>) -> bool {
        current == Some(self) && self.hit == hit && action.is_none_or(|a| *a == Act::Found(self.id))
    }
}

impl Browser {
    pub(crate) fn find_ready(
        &self, life: &mut crate::demo_lifecycle::Life<impl crate::demo_adapter::DesktopPort>,
        focused: bool, interrupted: bool,
    ) -> bool {
        focused && !interrupted && self.form.is_none() && !self.reading_lists()
            && life.close() == crate::demo_lifecycle::Close::Open && life.idle_for_library() && self.can_change(life)
    }

    pub(crate) fn marked_result(&self, scene: &Chrome, tag: PaintTag, owner: &LibraryVersion) -> Option<FindEnter> {
        if self.form.is_some() || self.chooser_open()
            || self.scope != Some(owner.scope) || self.revision != owner.revision {
            return None;
        }
        let id = self.shelf.search.as_ref()?.current()?;
        let index = scene.cells.iter().position(|c| c.selected && c.action == Some(Act::Found(id)))?;
        let hit = self.control_hit(scene, index, tag)?;
        Some(FindEnter { hit, id, scope: owner.scope, revision: owner.revision })
    }

    pub(crate) fn open_find(&mut self) {
        if self.transferring() || self.form.is_some()
            || self.shelf.moving.is_some()
            || self.moving.is_some()
            || self.scope.and_then(|scope| scope.page).is_none()
            || self.action_pending
        {
            return;
        }
        if let Some(search) = &mut self.shelf.search {
            // Ctrl+F again after a wide-window jump starts a fresh overview.
            // Never replace a typed query or invalidate an in-flight reply.
            if search.showing_shortcuts() { search.refresh(); }
            return;
        }
        let status = self.query_status;
        self.close_chooser();
        self.close_shelf();
        self.shelf.close_row();
        self.selected = None;
        self.trash = false;
        self.browsing = false;
        self.strip = false;
        self.shelf.tools = false;
        self.shelf.open = true;
        self.shelf.search = Some(Search {
            active: self.scope.and_then(|scope| scope.page),
            ..Search::default()
        });
        self.retire_list();
        if status.panel().1 { self.query_status = status; }
    }

    pub(crate) fn send_find(
        &mut self,
        send: impl FnOnce(u64, FindQuery, NameWindow) -> Result<LibraryKey, TryError>,
    ) -> bool {
        if self.reading_lists() || self.action_pending {
            return false;
        }
        let Some(s) = &mut self.shelf.search else { return false };
        if s.failed || s.results.is_some() || s.request.is_some() {
            return false;
        }
        let query = if s.all_stars { FindQuery::Favourites }
            else if s.text.trim().is_empty() { FindQuery::Shortcuts }
            else { FindQuery::Names(s.text.clone()) };
        let Ok(key) = send(self.revision, query, s.window) else {
            return false;
        };
        s.request = Some(key);
        self.querying_search = true;
        true
    }

    pub(crate) fn receive_find(&mut self, reply: LibraryUpdate) {
        self.querying_search = false;
        if matches!(reply.result, LibraryResult::Uncertain) {
            self.query_status = Status::Uncertain;
        }
        let Some(s) = &mut self.shelf.search else { return };
        if s.request.take() != Some(reply.key)
            || reply.key.revision != self.revision
            || Some(reply.key.scope) != self.scope
        {
            return;
        }
        match reply.result {
            LibraryResult::Names(Ok(results)) => s.accept(results),
            LibraryResult::Names(Err(LibraryError::StaleNode)) if s.window != NameWindow::First => {
                s.window = s.reselect.take().map_or(NameWindow::First, NameWindow::At);
            }
            _ => s.failed = true,
        }
    }

    pub(super) fn find_action(&mut self, g: Geometry, action: Act) -> Option<LibraryAction> {
        let search = self.shelf.search.as_mut()?;
        let results = search.results.as_ref()?;
        let id = match action {
            Act::AllStars if results.starred_total.is_some_and(|total| total > 0) => {
                *search = Search { active: search.active, all_stars: true, ..Search::default() };
                return None;
            }
            Act::EarlierResults(first) if results.starred_total.is_none() => {
                search.mark = results.hits.iter().position(|h| h.row.id == first)?;
                search.step(false);
                return None;
            }
            Act::MoreResults(last) if results.starred_total.is_none() => {
                let end = results.hits.iter().position(|h| h.row.id == last)? + 1;
                search.more(end);
                return None;
            }
            Act::Found(id) => id,
            _ => return None,
        };
        search.mark = results.hits.iter().position(|h| h.row.id == id)?;
        let hit = results.hits[search.mark].clone();
        let compact = !self.normal() || !Geometry::fits_lists(g.metrics, g.client().w, g.client().h);
        if hit.row.kind == LibraryKind::Notebook {
            self.shelf.search = None;
            self.show_found_book(id);
            if compact {
                self.browse_found(&hit);
            }
            return None;
        }
        let action = if hit.row.kind == LibraryKind::Section {
            self.lists.section_action(id)
        } else {
            LibraryAction::SelectPage { id }
        };
        self.opening_match = Some(OpeningMatch {
            hit,
            compact,
            close_shelf: g.band.w < g.metrics.px(1000),
        });
        Some(action)
    }

    fn show_found_book(&mut self, id: Id) {
        self.shelf.book = Some(id);
        self.shelf.first = None;
        self.lists.reveal(LibraryKind::Notebook, id);
        self.lists.show_notebook(id);
        if let Some(section) = self
            .position
            .as_ref()
            .filter(|p| p.notebook.0 == id)
            .map(|p| p.section.0)
        {
            self.lists.reveal(LibraryKind::Section, section);
            self.show_section(section);
        }
    }

    pub(super) fn finish_find(&mut self, result: &LibraryResult) {
        let Some(OpeningMatch {
            hit,
            compact,
            close_shelf,
        }) = self.opening_match.take()
        else {
            return;
        };
        if !matches!(result, LibraryResult::Action(Ok(_))) {
            if let Some(s) = &mut self.shelf.search {
                s.refresh();
            }
            return;
        }
        if close_shelf {
            self.close_shelf();
        }
        // Selecting an already open page or section may not produce a new
        // version. Still reveal the matched book, not a previously browsed one.
        if let Some((book, _)) = &hit.notebook {
            self.show_found_book(*book);
        }
        if self.position.is_none() {
            // Legacy sections larger than the editable sibling limit have no
            // PagePosition. Keep Manage and search usable for their pages.
            self.browse_found(&hit);
        } else if hit.row.kind == LibraryKind::Section
            && self.position.as_ref().is_none_or(|p| p.section.0 != hit.row.id)
        {
            // An empty section leaves the old paper active. Keep it browsable.
            self.lists.reveal(LibraryKind::Section, hit.row.id);
            self.show_section(hit.row.id);
            if compact {
                self.browse_found(&hit);
            }
        } else if compact {
            self.route(Act::ReturnToPages, false, None);
        }
    }
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
