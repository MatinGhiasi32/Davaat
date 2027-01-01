//! The shelf, tabs and page list share one owner mailbox, not one display slot.
//! These are display rows only. A recovery action still needs the latest presented proof.
use super::{
    Library, LibraryAction, LibraryError, LibraryKind, LibraryQuery, LibraryRow, LibrarySnapshot,
    MAX_LIBRARY_OFFSET, MAX_LIBRARY_ROWS,
};
use crate::demo_bridge::{
    LibraryKey, LibraryResult, LibraryScope, LibraryUpdate, LibraryVersion, TryError,
};
use crate::model::{Id, Kind};
use std::collections::HashMap;

impl Library {
    // Resolve against all live pages at the moment of selection, never just the visible part.
    pub(super) fn section_page(
        &self,
        section: Id,
        preferred: Option<Id>,
    ) -> Result<Option<Id>, LibraryError> {
        if self.checked_node(section, true)?.kind != Kind::Section {
            return Err(LibraryError::InvalidParent);
        }
        if let Some(page) = preferred.and_then(|id| self.node(id)) {
            if page.parent == Some(section) && self.supports_page(page.id) {
                return Ok(Some(page.id));
            }
        }
        let first = LibraryQuery::Children {
            parent: Some(section),
            offset: 0,
            limit: 1,
        };
        Ok(self
            .bounded_snapshot(first, None)?
            .rows
            .first()
            .map(|r| r.id))
    }
}

/// The position is a zero-based sibling index, not the database's fractional sort key.
pub struct ListRows<'a> {
    pub parent: Option<Id>,
    pub offset: usize,
    pub snapshot: &'a LibrarySnapshot,
}

impl<'a> ListRows<'a> {
    pub fn indexed(&self) -> impl Iterator<Item = (usize, &'a LibraryRow)> {
        (self.offset..).zip(&self.snapshot.rows)
    }
}

enum State {
    Needed,
    Pending(LibraryKey),
    Ready(LibrarySnapshot),
    Failed,
}

struct Window {
    parent: Option<Id>,
    offset: usize,
    // The owner resolves the visible page offset; ancestors are sought window by window.
    seek: Option<Id>,
    state: State,
}

impl Window {
    fn new(parent: Option<Id>, offset: usize, seek: Option<Id>) -> Self {
        Self {
            parent,
            offset,
            seek,
            state: State::Needed,
        }
    }
}

#[derive(Default)]
pub struct LibraryLists {
    version: Option<(LibraryScope, u64)>,
    windows: [Option<Window>; 3], // indexed by LibraryKind, in path order
    adjacent_pages: Option<Window>, // one speculative, overlapping 64-row window
    last_pages: HashMap<Id, Id>,
}

impl LibraryLists {
    /// Call with the bridge's accepted version, not a queued reply. Ink, history and
    /// saves do not change this version and must not retire or reload any of the rows.
    pub fn follow(&mut self, version: &LibraryVersion) -> bool {
        let identity = (version.scope, version.revision);
        if self.version == Some(identity) {
            return false;
        }
        if self
            .version
            .is_some_and(|(scope, _)| scope.opening != version.scope.opening)
        {
            self.last_pages.clear();
        }
        self.version = Some(identity);
        self.adjacent_pages = None;
        let path = version.position.as_ref();
        self.windows = [
            Some(Window::new(None, 0, path.map(|p| p.notebook.0))),
            path.map(|p| Window::new(Some(p.notebook.0), 0, Some(p.section.0))),
            path.map(|p| Window::new(Some(p.section.0), 0, version.scope.page)),
        ];
        if let (Some(p), Some(page)) = (path, version.scope.page) {
            self.last_pages.insert(p.section.0, page);
        }
        true
    }

    pub fn section_action(&self, id: Id) -> LibraryAction {
        LibraryAction::SelectSection {
            id,
            preferred: self.last_pages.get(&id).copied(),
        }
    }

    /// Browsing a destination or an empty section never changes the open page.
    pub fn show_notebook(&mut self, id: Id) {
        self.adjacent_pages = None;
        self.windows[LibraryKind::Section as usize] = Some(Window::new(Some(id), 0, None));
        self.windows[LibraryKind::Page as usize] = None;
    }

    pub fn show_section(&mut self, id: Id) {
        self.adjacent_pages = None;
        self.windows[LibraryKind::Page as usize] = Some(Window::new(Some(id), 0, None));
    }

    /// Locate a just-created notebook/section even when it is on another
    /// bounded window. Reuse follow's keyed ancestor seek and reply checks.
    pub fn reveal(&mut self, kind: LibraryKind, id: Id) {
        if kind == LibraryKind::Page { self.adjacent_pages = None; }
        if let Some(window) = &mut self.windows[kind as usize] {
            *window = Window::new(window.parent, 0, Some(id));
        }
    }

    /// Retire even an outstanding wrong window, without changing a different
    /// browsed section or re-querying an already visible active page.
    pub fn seek_active(&mut self, section: Id, id: Id) {
        self.adjacent_pages = None;
        let Some(window) = &mut self.windows[LibraryKind::Page as usize] else { return };
        if window.parent != Some(section) { return; }
        if matches!(&window.state, State::Ready(s) if s.rows.iter().any(|r| r.id == id)) { return; }
        *window = Window::new(Some(section), 0, Some(id));
    }

    pub fn show_part(&mut self, kind: LibraryKind, offset: usize) {
        if kind == LibraryKind::Page { self.adjacent_pages = None; }
        if let Some(window) = &mut self.windows[kind as usize] {
            if offset <= MAX_LIBRARY_OFFSET {
                *window = Window::new(window.parent, offset, None);
            }
        }
    }

    /// Keep the currently painted window authoritative until an overlapping
    /// replacement is both accepted and actually needed by the viewport.
    pub fn prepare_page_window(&mut self, offset: usize) {
        let Some(current) = &self.windows[LibraryKind::Page as usize] else { return };
        if offset <= MAX_LIBRARY_OFFSET && offset != current.offset
            && !self.adjacent_pages.as_ref().is_some_and(|w| w.offset == offset)
        {
            self.adjacent_pages = Some(Window::new(current.parent, offset, None));
        }
    }

    pub fn use_page_window(&mut self, offset: usize) -> bool {
        if !self.adjacent_pages.as_ref().is_some_and(|w| w.offset == offset && matches!(w.state, State::Ready(_))) {
            return false;
        }
        std::mem::swap(&mut self.windows[LibraryKind::Page as usize], &mut self.adjacent_pages);
        true
    }

    pub fn rows(&self, kind: LibraryKind) -> Option<ListRows<'_>> {
        let window = self.windows[kind as usize].as_ref()?;
        let State::Ready(snapshot) = &window.state else {
            return None;
        };
        Some(ListRows {
            parent: window.parent,
            offset: window.offset,
            snapshot,
        })
    }

    /// Distinguish an in-flight replacement from an intentionally absent or
    /// failed window. Never expose the retired snapshot as an accepted row.
    pub fn refreshing(&self) -> bool {
        let mut pending = false;
        for window in self.windows.iter().flatten() {
            match window.state {
                State::Needed | State::Pending(_) => pending = true,
                State::Failed => return false,
                State::Ready(_) => (),
            }
        }
        pending
    }

    /// Offer one missing part when idle. A busy mailbox doesn't consume the request.
    pub fn send_next(
        &mut self,
        send: impl FnOnce(u64, LibraryQuery) -> Result<LibraryKey, TryError>,
    ) -> Result<bool, TryError> {
        let Some((scope, revision)) = self.version else {
            return Ok(false);
        };
        let Some((kind, window)) = self.windows.iter_mut().enumerate()
            .filter_map(|(i, w)| Some((i, w.as_mut()?)))
            .chain(self.adjacent_pages.as_mut().map(|w| (LibraryKind::Page as usize, w)))
            .find(|(_, w)| matches!(w.state, State::Needed))
        else {
            return Ok(false);
        };
        let query = if kind == LibraryKind::Page as usize {
            LibraryQuery::PageList { section: window.parent.unwrap(), offset: window.offset,
                limit: MAX_LIBRARY_ROWS, focus: window.seek }
        } else {
            LibraryQuery::Children { parent: window.parent, offset: window.offset, limit: MAX_LIBRARY_ROWS }
        };
        let key = send(revision, query)?;
        if key.scope != scope || key.revision != revision {
            return Err(TryError::Stale);
        }
        window.state = State::Pending(key);
        Ok(true)
    }

    /// Match the exact issued key (including serial, opening, activation, revision and
    /// query). A retired reply, even for the same parent and offset, changes nothing.
    pub fn receive(&mut self, reply: LibraryUpdate) -> Result<bool, LibraryResult> {
        let Some(window) = self
            .windows
            .iter_mut()
            .flatten()
            .chain(self.adjacent_pages.as_mut())
            .find(|w| matches!(w.state, State::Pending(key) if key == reply.key))
        else {
            return match reply.result {
                LibraryResult::Snapshot(_) | LibraryResult::Rejected(_) => Ok(false),
                other => Err(other),
            };
        };
        let rows = match reply.result {
            LibraryResult::Snapshot(Ok(rows)) => rows,
            other => {
                window.state = State::Failed;
                return Err(other);
            }
        };
        if let Some(list) = &rows.page_list {
            window.offset = list.offset;
        } else if let (Some(id), Some(next)) = (window.seek, rows.next_offset) {
            if !rows.rows.iter().any(|r| r.id == id) {
                window.offset = next;
                window.state = State::Needed;
                return Ok(false);
            }
        }
        window.state = State::Ready(rows);
        Ok(true)
    }
}
