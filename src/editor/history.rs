//! Page edits and one library-wide paper preference. A Cut move occupies one slot shared by both pages.
use super::*;

struct Entry {
    edit: Edit,
    // Undo and redo retain the original admission ceiling, including mixed pictures.
    cap: usize,
    // Cache the footprint so polling availability needn't scan thousands of eraser fragments.
    pages: BTreeSet<Id>,
}

#[derive(Default)]
pub(super) struct PageHistory {
    done: Vec<Entry>,
    undone: Vec<Entry>,
}

impl PageHistory {
    pub(super) fn push(&mut self, edit: Edit) {
        self.push_with_limit(edit, MAX_ATOMIC_ITEMS);
    }

    pub(super) fn push_with_limit(&mut self, edit: Edit, cap: usize) {
        if edit.is_empty() { return; }
        // An empty footprint is the library-wide paper default, undoable from
        // any page and independent of page moves, trash and page-local redos.
        let pages: BTreeSet<_> = edit.iter().filter_map(|change| match change {
            Change::Item { page, .. } => Some(*page),
            Change::Node { id, .. } => Some(*id), // paper
            Change::Setting { key, .. } if key == crate::library::PAPER_DEFAULT => None,
            Change::Setting { .. } => unreachable!("not a paper preference"),
        }).collect();
        if !self.undone.is_empty() {
            // Walk in replay order. Dropping a move also invalidates later redos
            // on its other page, but not earlier, independent work there.
            let mut changed = pages.clone();
            for i in (0..self.undone.len()).rev() {
                if (changed.is_empty() && self.undone[i].pages.is_empty()) || !changed.is_disjoint(&self.undone[i].pages) {
                    changed.extend(self.undone.remove(i).pages);
                }
            }
        }
        self.done.push(Entry { edit, cap, pages });
        if self.done.len() + self.undone.len() > crate::model::MAX_UNDO {
            // Drop only the oldest applied edit or the farthest future redo.
            if self.undone.is_empty() { self.done.remove(0); } else { self.undone.remove(0); }
        }
    }

    /// A committed row rename supersedes the name component, not the rest of the edit.
    pub(super) fn rebase_page_name(&mut self, page: Id, name: &str) {
        for stack in [&mut self.done, &mut self.undone] {
            stack.retain_mut(|entry| {
                if !entry.pages.contains(&page) { return true; }
                let mut still_touches_page = false;
                entry.edit.retain_mut(|change| {
                    match change {
                        Change::Node { id, before: Some(before), after: Some(after) } if *id == page => {
                            if before.name != after.name {
                                if before.style == after.style { return false; }
                                name.clone_into(&mut before.name);
                                name.clone_into(&mut after.name);
                            }
                            still_touches_page = true;
                        }
                        Change::Node { id, .. } | Change::Item { page: id, .. } if *id == page => {
                            still_touches_page = true;
                        }
                        _ => {}
                    }
                    true
                });
                if !still_touches_page { entry.pages.remove(&page); }
                !entry.edit.is_empty()
            });
        }
    }

    pub(super) fn finish(&mut self, index: usize, undo: bool) {
        if undo { self.undone.push(self.done.remove(index)); }
        else { self.done.push(self.undone.remove(index)); }
    }

    pub(super) fn clear(&mut self) -> bool {
        let reset = !self.done.is_empty() || !self.undone.is_empty();
        self.done.clear();
        self.undone.clear();
        reset
    }
}

impl Editor {
    /// Both painted admission and the write inspect the same whole edit.
    pub(crate) fn history_head(&self, undo: bool) -> Result<Option<(usize, &[Change], usize)>, EditError> {
        let page = self.page_id().ok_or(EditError::NoPage)?;
        let stack = if undo { &self.history.done } else { &self.history.undone };
        let Some(i) = stack.iter().rposition(|e| e.pages.is_empty() || e.pages.contains(&page)) else { return Ok(None) };
        let head = &stack[i];
        if head.pages.len() > 1 {
            // A move must be next on BOTH pages. Never skip it to reach an older edit.
            if stack[i + 1..].iter().any(|e| !e.pages.is_disjoint(&head.pages)) {
                return Err(EditError::HistoryBlocked);
            }
            if head.edit.iter().any(|change| matches!(change,
                Change::Item { page: target, before, after, .. } if *target != page
                    && (if undo { before } else { after }).as_ref().is_some_and(|item| item.stroke().is_some()))) {
                return Err(EditError::HistoryNeedsTargetPage);
            }
        }
        Ok(Some((i, &head.edit, head.cap)))
    }
}
