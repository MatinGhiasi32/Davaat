//! Subpage groups are contiguous runs of strictly deeper rows. The last row of
//! one display window can own a group that continues into the next window.
use super::*;

// Index just beyond each subtree. Compute once per section, not per page, even
// for legacy imports with arbitrary jumps in level.
fn ends(levels: impl Iterator<Item = i64>) -> Vec<usize> {
    let mut stack = Vec::new();
    let mut ends = Vec::new();
    for (i, level) in levels.enumerate() {
        while stack.last().is_some_and(|&(_, l)| l >= level) {
            let (index, _) = stack.pop().unwrap();
            ends[index] = i;
        }
        stack.push((i, level));
        ends.push(0);
    }
    for (index, _) in stack {
        ends[index] = ends.len();
    }
    ends
}

impl PageOrder {
    // Check the final order, including all revived descendants. Imported groups
    // already over budget must still allow unrelated edits and shrinking.
    pub(super) fn check_group_sizes(&self) -> Result<(), LibraryError> {
        if self.after.len() <= MAX_LIBRARY_WRITES {
            return Ok(());
        }
        let mut old = HashMap::new();
        for (i, end) in ends(self.after.iter().map(|r| r.1)).into_iter().enumerate() {
            let size = end - i;
            if size <= MAX_LIBRARY_WRITES {
                continue;
            }
            if old.is_empty() {
                for (j, end) in ends(self.before.iter().map(|r| r.1)).into_iter().enumerate() {
                    old.insert(self.before[j].0, end - j);
                }
            }
            if size > old.get(&self.after[i].0).copied().unwrap_or(0) {
                return Err(LibraryError::GroupFull);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageList {
    pub complete: bool,
    pub focus: Option<Id>,
    pub offset: usize,
    pub total: usize,
    pub any_folded: bool,
    pub new_subpage: Option<Id>,
    pub groups: Vec<PageGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageGroup {
    pub id: Id,
    pub descendants: usize,
    pub folded: bool,
    pub can_indent: bool,
    pub can_outdent: bool,
}

impl Library {
    pub(crate) fn set_fold(&mut self, id: Id, folded: bool, active: Id) -> Result<LibraryReceipt, LibraryError> {
        if !self.supports_page(active) {
            return Err(LibraryError::InvalidState);
        }
        let root = self.checked_node(id, true)?;
        if root.kind != Kind::Page {
            return Err(LibraryError::UnsupportedNode);
        }
        if !(0..=1).contains(&root.level) {
            return Err(LibraryError::InvalidLevel);
        }
        let siblings = self.slots(LibraryKind::Page, root.parent)?;
        let i = index_of(Placement::Before(id), &siblings)?;
        if siblings.get(i + 1).is_none_or(|n| n.level <= root.level) {
            return Err(LibraryError::InvalidState);
        }
        let changed = if folded {
            self.folded.insert(id)
        } else {
            self.folded.remove(&id)
        };
        Ok(LibraryReceipt {
            changed,
            affected: vec![],
            page: Some(active),
            created: None,
        })
    }

    // Only after a proved commit: never change the projection on rejection.
    pub(crate) fn update_folds(&mut self, orders: &[PageOrder], reveal: Option<Id>) {
        if self.folded.is_empty() {
            return;
        }
        for order in orders {
            let focus = order.after.iter().position(|&(id, _)| Some(id) == reveal);
            for (i, end) in ends(order.after.iter().map(|r| r.1)).into_iter().enumerate() {
                if end == i + 1 || focus.is_some_and(|p| i < p && p < end) {
                    self.folded.remove(&order.after[i].0);
                }
            }
        }
    }

    pub(super) fn page_list(
        &self,
        section: Id,
        offset: usize,
        limit: usize,
        focus: Option<Id>,
        page: Option<Id>,
    ) -> Result<LibrarySnapshot, LibraryError> {
        if offset > MAX_LIBRARY_OFFSET || !(1..=MAX_LIBRARY_ROWS).contains(&limit) {
            return Err(LibraryError::Budget);
        }
        self.parent(LibraryKind::Page, Some(section))?;
        let all = match self.slots(LibraryKind::Page, Some(section)) {
            Ok(all) => all,
            Err(LibraryError::Budget) => {
                // A legacy section can exceed the editable sibling limit. Keep
                // the old physical browse surface; no inferred group authority.
                let mut raw = self.bounded_snapshot(
                    LibraryQuery::Children {
                        parent: Some(section),
                        offset,
                        limit,
                    },
                    page,
                )?;
                raw.page_list = Some(PageList {
                    complete: false,
                    focus: None,
                    offset,
                    total: 0,
                    any_folded: false,
                    new_subpage: None,
                    groups: vec![],
                });
                return Ok(raw);
            }
            Err(e) => return Err(e),
        };
        let ends = ends(all.iter().map(|n| n.level));
        let mut new_subpage = None;
        let mut visible = Vec::new();
        let mut hidden_until = 0;
        for (i, n) in all.iter().enumerate() {
            let active = Some(n.id) == page;
            // A hidden open page is the sole exception. Its siblings stay hidden
            // and the fold survives when we leave this section.
            if i < hidden_until && !active {
                continue;
            }
            if active && (0..=1).contains(&n.level) {
                new_subpage = page;
            }
            let descendants = ends[i] - i - 1;
            let folded = descendants != 0 && self.folded.contains(&n.id);
            if folded {
                hidden_until = hidden_until.max(ends[i]);
            }
            visible.push((i, folded));
        }
        let total = visible.len();
        let offset = focus
            .and_then(|id| visible.iter().position(|&(i, _)| all[i].id == id))
            .map_or_else(
                || {
                    if offset < total {
                        offset
                    } else {
                        total.saturating_sub(1) / limit * limit
                    }
                },
                |i| i / limit * limit,
            );
        let (rows, groups) = visible
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|(i, folded)| {
                let n = all[i];
                let size = ends[i] - i;
                let group = &all[i..ends[i]];
                // Never infer peers, depth or capacity from the projected window.
                let can_indent = size <= MAX_LIBRARY_WRITES
                    && group.iter().all(|p| (0..=1).contains(&p.level))
                    && all[..i]
                        .iter()
                        .rposition(|p| p.level <= n.level)
                        .is_some_and(|j| all[j].level == n.level && ends[j] - j + size <= MAX_LIBRARY_WRITES);
                let can_outdent = size <= MAX_LIBRARY_WRITES && group.iter().all(|p| (1..=2).contains(&p.level));
                (
                    LibraryRow::display(n),
                    PageGroup {
                        id: n.id,
                        descendants: if (0..=1).contains(&n.level) { size - 1 } else { 0 },
                        folded,
                        can_indent,
                        can_outdent,
                    },
                )
            })
            .unzip();
        let next = offset + limit;
        Ok(LibrarySnapshot {
            rows,
            page_list: Some(PageList {
                complete: true,
                focus,
                offset,
                total,
                groups,
                new_subpage,
                any_folded: hidden_until != 0,
            }),
            next_offset: (next < total).then_some(next),
            truncated: false,
            page,
            pens: self.owned_pen_palette(),
        })
    }
}
