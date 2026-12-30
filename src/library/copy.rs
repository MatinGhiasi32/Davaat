//! Allocate only through this opening. Reuse normal page placement and the
//! writer's exact library proof; a batch never populates an existing section.
use super::*;
use crate::store::{
    copy::{Copies, Sheet, TOO_MUCH},
    Store,
};
use std::collections::HashSet;
use std::sync::Arc;

fn suffix(base: &str, tail: &str) -> String {
    let end = base.floor_char_boundary(base.len().min(MAX_LIBRARY_NAME_BYTES - tail.len()));
    format!("{}{tail}", base[..end].trim_end())
}
fn unique(rows: &[&Node], name: &str, duplicate: bool) -> String {
    if duplicate && name.is_empty() {
        return String::new();
    }
    let taken: HashSet<_> = rows.iter().map(|n| n.name.as_str()).collect();
    if !duplicate && !taken.contains(name) {
        return name.to_owned();
    }
    let (base, mut index) = name
        .strip_suffix(')')
        .and_then(|n| n.rsplit_once(" ("))
        .and_then(|(base, s)| {
            let i = s.parse::<u32>().ok()?;
            (duplicate && i >= 2).then_some((base, i as u64 + 1))
        })
        .unwrap_or((name, 2));
    loop {
        let candidate = suffix(base, &format!(" ({index})"));
        if !taken.contains(candidate.as_str()) {
            return candidate;
        }
        index += 1;
    }
}

fn preflight<'a>(
    store: &Store,
    pages: impl Iterator<Item = &'a Sheet>,
    remaining: &mut u32,
) -> Result<(), LibraryError> {
    let mut bytes = 64u64 << 20;
    let mut count = 0;
    for sheet in pages {
        count += sheet.item_count();
        bytes += sheet.estimate() * 3; // main file, WAL, indices/overflow pages
    }
    require_copy_space(store, bytes)?;
    *remaining = remaining
        .checked_sub(count as u32)
        .ok_or(LibraryError::Edit(EditError::IdsExhausted))?;
    Ok(())
}

fn require_copy_space(store: &Store, bytes: u64) -> Result<(), LibraryError> {
    if let Some(mode) = store.desktop_backup {
        let available = (mode.available_bytes)(&store.path.with_file_name("backups"));
        if available.is_some_and(|free| free < bytes) {
            return Err(LibraryError::Copy("Not enough disk space."));
        }
        #[cfg(windows)]
        if available.is_none() {
            return Err(LibraryError::Copy("Cannot check free space."));
        }
    }
    Ok(())
}

impl Library {
    fn add_copy_node(
        &mut self,
        plan: &mut LibraryPlan,
        mut node: Node,
    ) -> Result<Node, LibraryError> {
        if self.next_node <= 0 || self.next_node >= self.node_limit {
            return Err(LibraryError::Edit(EditError::IdsExhausted));
        }
        node.id = self.next_node;
        self.next_node += 1;
        node.created = unix_ms();
        if !bounded_node(&node)
            || !name_ok(
                &node.name,
                LibraryKind::from_kind(node.kind).ok_or(LibraryError::UnsupportedNode)?,
            )
        {
            return Err(LibraryError::Budget);
        }
        if self.nodes.contains_key(&node.id) {
            return Err(LibraryError::StaleNode);
        }
        plan.receipt.affected.push(node.id);
        plan.edit.push(self.put(node.clone()));
        Ok(node)
    }

    pub(crate) fn copy_plan(
        &mut self,
        action: LibraryAction,
        current: Option<Id>,
        loaded: bool,
        store: &Store,
        remaining: &mut u32,
    ) -> Result<LibraryPlan, LibraryError> {
        let active = current.ok_or(LibraryError::InvalidState)?;
        match action {
            LibraryAction::Duplicate { id } if id == active => {
                let original = self.checked_node(id, true)?.clone();
                let name = unique(
                    &self.slots(LibraryKind::Page, original.parent)?,
                    &original.name,
                    true,
                );
                if !name_ok(&name, LibraryKind::Page) {
                    return Err(LibraryError::InvalidName);
                }
                let mut plan = self.plan(LibraryAction::NewPage, current, loaded)?;
                if plan.edit.len() != 1 {
                    return Err(LibraryError::InvalidPosition);
                }
                let mut sheet = store.sheet(original.clone()).map_err(|e| {
                    LibraryError::Copy(if e.message == TOO_MUCH {
                        TOO_MUCH
                    } else {
                        "Cannot copy this page."
                    })
                })?;
                preflight(store, std::iter::once(&sheet), remaining)?;
                let target = plan
                    .edit
                    .iter_mut()
                    .find_map(|c| match c {
                        Change::Node {
                            before: None,
                            after: Some(n),
                            ..
                        } => Some(n.as_mut()),
                        _ => None,
                    })
                    .ok_or(LibraryError::StaleNode)?;
                target.style = original.style;
                target.color = original.color;
                target.name = name;
                sheet.allocate(self, target.clone())?;
                *target = sheet.node.clone();
                plan.copies = Some(Arc::new(Copies {
                    source: None,
                    sheets: vec![sheet],
                }));
                Ok(plan)
            }
            LibraryAction::BringBack(ready) => {
                let batch = &ready.0;
                let (kind, parent, name) = if let Some(book) = &batch.book {
                    (
                        LibraryKind::Notebook,
                        None,
                        suffix(book, &format!(" ({})", batch.date)),
                    )
                } else {
                    let book = self
                        .page_position(active)
                        .ok_or(LibraryError::InvalidParent)?
                        .notebook
                        .0;
                    (
                        LibraryKind::Section,
                        Some(book),
                        format!("Back from {}", batch.date),
                    )
                };
                let name = unique(&self.slots(kind, parent)?, &name, false);
                let mut plan = self.plan(
                    LibraryAction::Create {
                        kind,
                        parent,
                        name,
                        placement: Placement::End,
                    },
                    current,
                    loaded,
                )?;
                // Even if float positions are exhausted a restore never rewrites another row.
                if plan.edit.len() != 1 {
                    return Err(LibraryError::InvalidPosition);
                }
                let root = plan.receipt.created.ok_or(LibraryError::InvalidState)?;
                preflight(
                    store,
                    batch.sections.iter().flat_map(|(_, pages)| pages),
                    remaining,
                )?;
                let mut sheets = vec![];
                for (i, (name, pages)) in batch.sections.iter().enumerate() {
                    let section = if batch.book.is_some() {
                        self.add_copy_node(
                            &mut plan,
                            Node {
                                id: 0,
                                parent: Some(root),
                                kind: Kind::Section,
                                name: name.clone(),
                                pos: i as f64,
                                level: 0,
                                color: COLORS[i % COLORS.len()],
                                created: 0,
                                deleted: None,
                                style: PageStyle::default(),
                            },
                        )?
                        .id
                    } else {
                        root
                    };
                    let mut order = PageOrder {
                        section: Some(section),
                        before: vec![],
                        after: vec![],
                    };
                    for (pos, s) in pages.iter().enumerate() {
                        let mut sheet = s.clone();
                        let mut node = s.node.clone();
                        node.parent = Some(section);
                        node.pos = pos as f64;
                        node.name = suffix(&node.name, "");
                        sheet.allocate(self, node)?;
                        sheet.node = self.add_copy_node(&mut plan, sheet.node)?;
                        order.after.push((sheet.node.id, sheet.node.level));
                        sheets.push(sheet);
                    }
                    order.check_group_sizes()?;
                    plan.page_orders.push(order);
                }
                plan.receipt.created =
                    Some(sheets.first().ok_or(LibraryError::InvalidState)?.node.id);
                plan.reveal = plan.receipt.created;
                plan.copies = Some(Arc::new(Copies {
                    source: Some(batch.identity.clone()),
                    sheets,
                }));
                Ok(plan)
            }
            _ => Err(LibraryError::InvalidState),
        }
    }
}

impl LibraryPlan {
    pub(crate) fn remaining_room(&self, store: &Store) -> Result<(), LibraryError> {
        let pages = &self
            .copies
            .as_ref()
            .ok_or(LibraryError::InvalidState)?
            .sheets;
        require_copy_space(
            store,
            (64u64 << 20) + pages.iter().map(|p| p.estimate() * 3).sum::<u64>(),
        )
    }
    /// A restored tree is preflighted as one selection, then committed in page
    /// order. Add each fresh container with its first page. Build each
    /// order witness just in time (not a quadratic vector of all prefixes).
    pub(crate) fn page_transactions(mut self) -> impl Iterator<Item = Self> {
        let copies = self.copies.take().expect("only a restore is split");
        let batch = Arc::try_unwrap(copies).expect("new plan, before submission");
        let mut parents = HashMap::new();
        for change in &self.edit {
            if let Change::Node { after: Some(n), .. } = change {
                if n.kind != Kind::Page {
                    parents.insert(n.id, n.as_ref().clone());
                }
            }
        }
        let source = batch.source;
        let mut pages = batch.sheets.into_iter().peekable();
        let mut containers = self
            .edit
            .drain(..)
            .filter(|c| matches!(c,Change::Node{after:Some(n),..} if n.kind!=Kind::Page))
            .collect::<Vec<_>>()
            .into_iter()
            .peekable();
        self.receipt.affected.clear();
        self.page_orders.clear();
        let active = self.before_page;
        let mut first = Some(self);
        let mut section = None;
        let mut order = vec![];
        std::iter::from_fn(move || {
            let sheet = pages.next()?;
            let n = &sheet.node;
            let new_section = n.parent != section;
            if new_section {
                order.clear();
                section = n.parent;
            }
            let before = order.clone();
            order.push((n.id, n.level));
            let mut plan = if let Some(plan) = first.take() {
                plan
            } else {
                let mut guards = vec![];
                let parent = &parents[&section.unwrap()];
                if !new_section {
                    guards.push(parent.clone());
                }
                if let Some(book) = parent.parent.and_then(|id| parents.get(&id)) {
                    guards.push(book.clone());
                }
                LibraryPlan {
                    edit: vec![],
                    guards,
                    settings: vec![],
                    before_page: active,
                    preload: false,
                    fallback: false,
                    growth: None,
                    page_orders: vec![],
                    reveal: Some(n.id),
                    copies: None,
                    receipt: LibraryReceipt {
                        changed: true,
                        created: Some(n.id),
                        affected: vec![],
                        page: active,
                    },
                }
            };
            // Append each new section only when its first page arrives. Empty
            // sections travel with the next page (trailing ones with the last).
            while let Some(Change::Node { id, .. }) = containers.peek() {
                if *id > n.id && pages.peek().is_some() {
                    break;
                }
                plan.receipt.affected.push(*id);
                plan.edit.push(containers.next().unwrap());
            }
            plan.receipt.affected.push(n.id);
            plan.receipt.affected.sort_unstable();
            plan.edit.push(Change::Node {
                id: n.id,
                before: None,
                after: Some(Box::new(n.clone())),
            });
            plan.page_orders.push(PageOrder {
                section,
                before,
                after: order.clone(),
            });
            plan.copies = Some(Arc::new(Copies {
                source: source.clone(),
                sheets: vec![sheet],
            }));
            Some(plan)
        })
    }
}
