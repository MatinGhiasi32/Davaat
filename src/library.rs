//! Notebooks, sections and pages. Functions here describe edits; nothing changes until `apply`.

use crate::model::*;
use crate::store::{unix_ms, Contents};
use crate::demo_presets::{PenPalette, PEN_PALETTE_KEY};
use crate::editor::EditError;
use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashMap};

mod navigation;
pub(crate) mod fallback;
mod copy;
mod subpages;
mod shortcuts;
mod import_colors;
mod search;
pub(crate) use shortcuts::RECENT;
pub use search::{FindQuery, NameHit, NameResults, NameWindow};
mod names;
pub use navigation::{LibraryLists, ListRows};
pub use subpages::{PageGroup, PageList};
pub use names::name_is_rtl;

pub(crate) const PAPER_DEFAULT: &str = "davaat.new-paper.v1";

pub struct Library {
    pub nodes: HashMap<Id, Node>,
    pub settings: HashMap<String, String>,
    folded: std::collections::HashSet<Id>, // Per opening; never serialized.
    next_node: Id,
    node_limit: Id,
    next_item: Id,
    next_asset: Id,
}

pub const COLORS: [[u8; 3]; 8] = [
    [0x5B, 0x8D, 0xEF], [0x2E, 0xA0, 0x6B], [0xD8, 0x9B, 0x2B], [0xC2, 0x5B, 0xC9],
    [0xE0, 0x5A, 0x5A], [0x2F, 0xA7, 0xB5], [0x8B, 0x7F, 0xE8], [0x9A, 0x8C, 0x7C],
];

pub(crate) const EXPORT_TITLE_DATE: &str = "nightink.export_title_date.v1";

pub(crate) fn display_name(n: &Node) -> &str {
    &n.name[..n.name.floor_char_boundary(MAX_LIBRARY_NAME_BYTES.min(n.name.len()))]
}

impl LibraryRow {
    fn display(n: &Node) -> Self {
        let name = display_name(n);
        LibraryRow { id: n.id, parent: n.parent, kind: LibraryKind::from_kind(n.kind).expect("query filtered kind"),
            starred: false, name: name.to_owned(), name_truncated: name.len() != n.name.len(), color: n.color, level: n.level, deleted: n.deleted }
    }
}

impl Library {
    pub fn new(c: Contents) -> Library {
        Library {
            nodes: c.nodes.into_iter().map(|n| (n.id, n)).collect(),
            settings: c.settings,
            folded: Default::default(),
            next_node: c.next_id,
            node_limit: c.next_id.saturating_add(1 << 32),
            next_item: c.next_id,
            next_asset: c.next_id,
        }
    }

    pub(crate) fn next_item_id(&self) -> Id { self.next_item }
    pub fn item_id(&mut self) -> Id {
        self.next_item += 1;
        self.next_item - 1
    }
    pub fn asset_id(&mut self) -> Id {
        self.next_asset += 1;
        self.next_asset - 1
    }

    pub fn apply(&mut self, e: &[Change]) {
        for c in e {
            match c {
                Change::Node { id, after: Some(n), .. } => drop(self.nodes.insert(*id, (**n).clone())),
                Change::Node { id, after: None, .. } => drop(self.nodes.remove(id)),
                Change::Setting { key, after, .. } => drop(self.settings.insert(key.clone(), after.clone())),
                Change::Item { .. } => {}
            }
        }
    }

    pub fn set(&self, key: &str, mut value: String) -> Edit {
        if key == "page_style" {
            value = PageStyle::text_for_any_page(&value);
        }
        let before = self.settings.get(key).cloned().unwrap_or_default();
        if before == value { vec![] } else { vec![Change::Setting { key: key.into(), before, after: value }] }
    }

    /// Living children in order.
    pub fn children(&self, parent: Option<Id>) -> Vec<&Node> {
        let mut v: Vec<&Node> = self.nodes.values().filter(|n| n.parent == parent && n.deleted.is_none()).collect();
        v.sort_by(|a, b| child_order(a, b));
        v
    }

    /// Exists, and neither it nor anything it is in has been deleted.
    pub fn alive(&self, id: Id) -> bool {
        let mut at = Some(id);
        for _ in 0..8 {
            match at {
                None => return true,
                Some(i) => match self.nodes.get(&i) {
                    Some(n) if n.deleted.is_none() => at = n.parent,
                    _ => return false,
                },
            }
        }
        false
    }

    fn put(&self, n: Node) -> Change {
        Change::Node { id: n.id, before: self.nodes.get(&n.id).cloned().map(Box::new), after: Some(Box::new(n)) }
    }

    /// A position for something placed at index `at` among `parent`'s children, leaving out `skip`.
    fn position(&self, parent: Option<Id>, at: usize, skip: &[Id]) -> f64 {
        let v: Vec<&Node> = self.children(parent).into_iter().filter(|n| !skip.contains(&n.id)).collect();
        let at = at.min(v.len());
        match (at.checked_sub(1).map(|i| v[i].pos), v.get(at).map(|n| n.pos)) {
            (None, None) => 0.0,
            (Some(a), None) => a + 1.0,
            (None, Some(b)) => b - 1.0,
            (Some(a), Some(b)) => (a + b) / 2.0,
        }
    }

    pub fn create(&mut self, kind: Kind, parent: Option<Id>, name: &str, at: usize) -> (Id, Edit) {
        let id = self.next_node;
        self.next_node += 1;
        // Keep the preceding page's level. Paper may have its own library default.
        let siblings = self.children(parent);
        let at = at.min(siblings.len());
        let like = at.checked_sub(1).and_then(|i| siblings.get(i)).copied().filter(|_| kind == Kind::Page);
        let n = Node {
            id,
            parent,
            kind,
            name: name.into(),
            pos: self.position(parent, at, &[]),
            level: like.map_or(0, |n| n.level),
            // The numbers of each opening start 1 << 32 further on.
            color: COLORS[(id + (id >> 32)) as usize % COLORS.len()],
            created: unix_ms(),
            deleted: None,
            style: self.creation_style(kind, like),
        };
        (id, vec![self.put(n)])
    }

    // Override only the new page's copy, never the source style or the stored setting.
    fn creation_style(&self, kind: Kind, like: Option<&Node>) -> PageStyle {
        let mut style = like.map_or_else(|| self.default_style().for_new_page(), |n| n.style.for_new_page());
        if kind == Kind::Page {
            if let Some(default) = self.paper_default() {
                style.copy_paper(*default.look());
            } else {
                style.set_paper(crate::defaults::NEW_PAGE_PAPER);
            }
        }
        style
    }

    // Empty is also the undo preimage of a never-written setting. Until the
    // first explicit choice, retain Build 36's dark gray and inherited ruling.
    pub(crate) fn paper_default(&self) -> Option<PageStyle> {
        self.settings.get(PAPER_DEFAULT).filter(|s| !s.is_empty()).map(|s| PageStyle::decode(s))
    }

    pub fn default_style(&self) -> PageStyle {
        self.settings.get("page_style").map_or_else(PageStyle::default, |s| PageStyle::decode(&PageStyle::text_for_any_page(s)))
    }

    pub fn change(&self, id: Id, f: impl FnOnce(&mut Node)) -> Edit {
        let Some(n) = self.nodes.get(&id) else { return vec![] };
        let mut m = n.clone();
        f(&mut m);
        if m == *n { vec![] } else { vec![self.put(m)] }
    }

    /// A page together with the subpages indented under it.
    pub fn with_subpages(&self, id: Id) -> Vec<Id> {
        let Some(n) = self.nodes.get(&id) else { return vec![] };
        let mut v = vec![id];
        if n.kind == Kind::Page {
            let all = self.children(n.parent);
            if let Some(i) = all.iter().position(|p| p.id == id) {
                v.extend(all[i + 1..].iter().take_while(|p| p.level > n.level).map(|p| p.id));
            }
        }
        v
    }

    /// Puts `id` (with its subpages) at index `at` among `parent`'s other children.
    pub fn move_to(&self, id: Id, parent: Option<Id>, at: usize) -> Edit {
        let ids = self.with_subpages(id);
        let rest: Vec<&Node> = self.children(parent).into_iter().filter(|n| !ids.contains(&n.id)).collect();
        let at = at.min(rest.len());
        let lo = at.checked_sub(1).map(|i| rest[i].pos);
        let hi = rest.get(at).map(|n| n.pos);
        let n = ids.len() as f64;
        let (lo, hi) = match (lo, hi) {
            (None, None) => (0.0, n + 1.0),
            (Some(a), None) => (a, a + n + 1.0),
            (None, Some(b)) => (b - n - 1.0, b),
            (Some(a), Some(b)) => (a, b),
        };
        let step = (hi - lo) / (n + 1.0);
        if step.abs() < 1e-9 {
            // No room left between the neighbours: number everything again.
            let mut order: Vec<Id> = rest.iter().map(|n| n.id).collect();
            order.splice(at..at, ids.iter().copied());
            return order.iter().enumerate().flat_map(|(i, id)| self.change(*id, |n| { n.parent = parent; n.pos = i as f64; })).collect();
        }
        ids.iter().enumerate().flat_map(|(i, id)| self.change(*id, |n| { n.parent = parent; n.pos = lo + step * (i as f64 + 1.0); })).collect()
    }

    pub fn delete(&self, id: Id) -> Edit {
        let t = unix_ms();
        self.with_subpages(id).into_iter().flat_map(|i| self.change(i, |n| n.deleted = Some(t))).collect()
    }

    /// Things the user deleted, newest first. What was inside them comes back with them.
    pub fn recycle_bin(&self) -> Vec<&Node> {
        let mut v: Vec<&Node> = self.nodes.values().filter(|n| n.deleted.is_some()).collect();
        v.sort_by(|a, b| b.deleted.cmp(&a.deleted).then(a.pos.total_cmp(&b.pos)));
        v
    }

    /// Brings something back where it was, or into the nearest living place if that is gone too.
    pub fn restore(&mut self, id: Id) -> Edit {
        let Some(n) = self.nodes.get(&id).cloned() else { return vec![] };
        let parent_ok = n.parent.is_none_or(|p| self.alive(p));
        if parent_ok {
            return self.change(id, |n| n.deleted = None);
        }
        let mut edit = vec![];
        let old_section = n.parent.and_then(|p| self.nodes.get(&p));
        let old_book = match n.kind {
            Kind::Page | Kind::Other(_) => old_section.and_then(|s| s.parent),
            Kind::Notebook | Kind::Section => n.parent,
        };
        let book = old_book.filter(|b| self.alive(*b)).or_else(|| self.children(None).first().map(|n| n.id)).unwrap_or_else(|| {
            let (b, e) = self.create(Kind::Notebook, None, "Recovered", 0);
            edit.extend(e);
            b
        });
        let parent = if matches!(n.kind, Kind::Page | Kind::Other(_)) {
            self.children(Some(book)).iter().find(|s| s.name == "Recovered").map(|s| s.id).unwrap_or_else(|| {
                let (s, e) = self.create(Kind::Section, Some(book), "Recovered", usize::MAX);
                edit.extend(e);
                s
            })
        } else {
            book
        };
        let pos = self.position(Some(parent), usize::MAX, &[]);
        edit.extend(self.change(id, |n| {
            n.deleted = None;
            n.parent = Some(parent);
            n.pos = pos;
        }));
        edit
    }

    /// `id` and everything inside it, deleted or not.
    pub fn subtree(&self, id: Id) -> Vec<Id> {
        let mut v = vec![id];
        let mut i = 0;
        while i < v.len() {
            let p = v[i];
            v.extend(self.nodes.values().filter(|n| n.parent == Some(p)).map(|n| n.id));
            i += 1;
        }
        v
    }

    pub fn forget(&mut self, ids: &[Id]) {
        for i in ids {
            self.nodes.remove(i);
        }
    }

    /// The first notebook, so a new user can write at once.
    pub fn starter(&mut self) -> (Id, Edit) {
        let (b, mut e) = self.create(Kind::Notebook, None, "My notebook", 0);
        let (s, e2) = self.create(Kind::Section, Some(b), "Notes", 0);
        let (p, e3) = self.create(Kind::Page, Some(s), "", 0);
        e.extend(e2);
        e.extend(e3);
        (p, e)
    }

    /// The living page to show for a notebook, section or page.
    pub fn page_in(&self, id: Id) -> Option<Id> {
        let n = self.nodes.get(&id).filter(|_| self.alive(id))?;
        if n.kind == Kind::Page {
            return Some(id);
        }
        self.children(Some(id)).iter().find_map(|c| self.page_in(c.id))
    }
}

pub const MAX_LIBRARY_ROWS: usize = 64;
pub const MAX_LIBRARY_OFFSET: usize = 4096;
pub const MAX_LIBRARY_NAME_BYTES: usize = 256;
pub(crate) const MAX_LIBRARY_WRITES: usize = 64;
pub(crate) const MAX_LIBRARY_ROW_BYTES: usize = 16 * 1024;
pub(crate) const MAX_ORDERED_SIBLINGS: usize = 4096;
pub(crate) const ACTIVE_PAGE_KEY: &str = "nightink.active_page.v1";
const IMPORT_PREFIX: &str = "OneNote: ";
fn import_title_key(id: Id) -> String { format!("nightink.import_title.v1.{id}") }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryKind { Notebook, Section, Page }

impl LibraryKind {
    fn from_kind(kind: Kind) -> Option<Self> {
        match kind {
            Kind::Notebook => Some(Self::Notebook), Kind::Section => Some(Self::Section),
            Kind::Page => Some(Self::Page), Kind::Other(_) => None,
        }
    }
    fn kind(self) -> Kind {
        match self { Self::Notebook => Kind::Notebook, Self::Section => Kind::Section, Self::Page => Kind::Page }
    }
    fn parent(self) -> Option<Self> {
        match self { Self::Notebook => None, Self::Section => Some(Self::Notebook), Self::Page => Some(Self::Section) }
    }
}

/// The position is interpreted among living siblings, excluding the moving page and its legacy subpages.
/// A placement that would change a stationary page's inferred subpage parent is invalid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement { End, Before(Id) }

#[derive(Clone, Debug, PartialEq)]
pub enum LibraryAction {
    SetTitleDateExport(bool),
    Duplicate { id: Id },
    /// One proved page. Submit the same verified handle once per remaining
    /// page, only after success, or drop it between requests to cancel.
    BringBack(crate::backup::restore::Prepared),
    /// A blank sibling of the current page; the editor then tries to select it.
    NewPage,
    /// Append a blank page in the browsed section, then try to open it.
    NewPageIn { section: Id },
    /// Append directly under this page, after all of its descendants, then try to open it.
    NewSubpage { parent: Id },
    SetStarred { id: Id, starred: bool },
    SetPageFold { id: Id, folded: bool },
    Create { kind: LibraryKind, parent: Option<Id>, name: String, placement: Placement },
    Rename { id: Id, name: String },
    Move { id: Id, parent: Option<Id>, placement: Placement },
    /// A drag takes the level of its surviving right neighbour (zero at end).
    /// A notebook target means append to its first section, creating one if empty.
    DropPage { id: Id, target: Id, placement: Placement },
    Indent { id: Id },
    Outdent { id: Id },
    SoftDelete { id: Id },
    Restore { id: Id },
    /// From the normal browser, also recover the subpages deleted with this page.
    RestoreGroup { id: Id },
    SelectPage { id: Id },
    /// Explicit tab activation only: open an existing page or create the first one.
    /// A tap on another tab can also finish a pending inline rename.
    OpenSection { id: Id, preferred: Option<Id>, rename: Option<(Id, String)> },
    /// Append a section and open its first blank page in the same transaction.
    NewSection { book: Id },
    SectionColor { id: Id, color: [u8; 3] },
    /// Selection without creation. A session hint cannot select outside this section.
    SelectSection { id: Id, preferred: Option<Id> },
    SetPens { pens: PenPalette },
    SelectPen { slot: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryQuery {
    /// Visible rows only. `focus` locates a page without translating raw indices on the UI thread.
    PageList { section: Id, offset: usize, limit: usize, focus: Option<Id> },
    Children { parent: Option<Id>, offset: usize, limit: usize },
    Trash { offset: usize, limit: usize },
}

/// Display metadata only: no paper payload, items, assets or raw settings. A long legacy name is
/// clipped at a UTF-8 boundary without ever changing the stored name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryRow {
    pub id: Id,
    pub parent: Option<Id>,
    pub kind: LibraryKind,
    pub name: String,
    pub name_truncated: bool,
    pub starred: bool,
    pub color: [u8; 3],
    pub level: i64,
    pub deleted: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LibrarySnapshot {
    pub page_list: Option<PageList>,
    pub rows: Vec<LibraryRow>,
    pub next_offset: Option<usize>,
    /// A later offset exists but is beyond the query budget. A smaller scope may still be read.
    pub truncated: bool,
    pub page: Option<Id>,
    pub pens: PenPalette,
}

/// The open page's position, independent of which rows the browser is showing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PagePosition {
    pub notebook: (Id, String),
    pub section: (Id, String),
    pub index: usize,
    pub total: usize,
    pub previous: Option<Id>,
    pub next: Option<Id>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryReceipt {
    pub changed: bool,
    /// The nodes actually written, in ascending ID order. A settings-only action has no node IDs.
    pub affected: Vec<Id>,
    pub created: Option<Id>,
    pub page: Option<Id>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryError {
    Copy(&'static str),
    InvalidName,
    InvalidParent,
    InvalidPosition,
    NoPreviousPeer,
    InvalidLevel,
    GroupFull,
    ParentDeleted,
    InvalidPens,
    InvalidState,
    StaleNode,
    UnsupportedNode,
    Budget,
    LastPage,
    NoUncertainAction,
    Edit(EditError),
    /// No write was committed, and no retry is queued. A caller may explicitly issue a new action.
    Busy(String),
    /// Proven noncommit or a stale readback precondition; no automatic retry.
    Rejected(String),
    /// No success or failure proof. The editor owns the original action and freezes conflicting work.
    Uncertain(String),
}

impl LibraryError {
    /// A mutation may have crossed the commit boundary. Keep the existing opening frozen; do
    /// not treat this result as a rejection or retry the action.
    pub fn is_uncertain(&self) -> bool { matches!(self, Self::Uncertain(_)) }
}

#[derive(Clone, Debug)]
pub(crate) struct SettingWrite {
    pub key: String,
    pub before: Option<String>,
    pub after: String,
}

#[derive(Clone, Debug)]
pub(crate) struct LibraryPlan {
    pub copies: Option<std::sync::Arc<crate::store::copy::Copies>>,
    pub edit: Edit,
    pub settings: Vec<SettingWrite>,
    /// Read-only preconditions, including destination/anchor ancestry. The order and contents of
    /// opaque values are never sent through a display DTO or used to construct existing rows.
    pub guards: Vec<Node>,
    pub receipt: LibraryReceipt,
    pub before_page: Option<Id>,
    pub preload: bool,
    pub fallback: bool,
    pub growth: Option<SiblingGrowth>,
    pub page_orders: Vec<PageOrder>,
    pub reveal: Option<Id>,
}

/// One destination can gain living siblings in a single action. Retain the checked counts so
/// the writer can reject a stale group before changing it and prove its exact resulting size.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SiblingGrowth {
    pub parent: Option<Id>,
    pub kind: Kind,
    pub before: usize,
    pub after: usize,
}

impl SiblingGrowth {
    fn checked(kind: LibraryKind, parent: Option<Id>, before: usize, added: usize) -> Result<Self, LibraryError> {
        let after = before.checked_add(added).filter(|n| *n <= MAX_ORDERED_SIBLINGS).ok_or(LibraryError::Budget)?;
        Ok(Self { parent, kind: kind.kind(), before, after })
    }
}

/// Bounded topology witnesses, not full Node rows. Recheck them on the writer so even a
/// same-count change outside the immediate anchors cannot silently change page ownership.
#[derive(Clone, Debug)]
pub(crate) struct PageOrder {
    pub section: Option<Id>,
    pub before: Vec<(Id, i64)>,
    pub after: Vec<(Id, i64)>,
}

impl PageOrder {
    fn checked<'a>(section: Option<Id>, before: &[&Node], after: impl Iterator<Item = &'a Node>, moving: &[&Node]) -> Result<Self, LibraryError> {
        let slot = |n: &Node| (n.id, n.level);
        let before: Vec<_> = before.iter().map(|n| slot(n)).collect();
        let after: Vec<_> = after.map(slot).collect();
        let old_parents: HashMap<_, _> = subpage_parents(&before).collect();
        if subpage_parents(&after).any(|(id, parent)| {
            old_parents.get(&id).is_some_and(|&old| old != parent) && !moving.iter().any(|n| n.id == id)
        }) {
            return Err(LibraryError::InvalidPosition);
        }
        Ok(Self { section, before, after })
    }

    fn insert(section: Option<Id>, before: &[&Node], rest: &[&Node], at: usize, moving: &[&Node]) -> Result<Self, LibraryError> {
        Self::checked(section, before, rest[..at].iter().chain(moving).chain(&rest[at..]).copied(), moving)
    }

    fn recover(revived: &mut Node, siblings: &[&Node]) -> Result<Self, LibraryError> {
        let at = siblings.partition_point(|s| child_order(s, revived).is_lt());
        let section = revived.parent;
        match Self::insert(section, siblings, siblings, at, &[revived]) {
            Err(LibraryError::InvalidPosition) => {} // A living deeper page would be adopted.
            result => return result,
        }

        // The original owner is the nearest strictly shallower predecessor. Between that
        // owner and the next strictly shallower page, moving the insertion slot cannot
        // change its owner. Prefer the first boundary after the contiguous deeper run.
        let prev = siblings[..at].iter().rposition(|s| s.level < revived.level);
        let first = prev.map_or(0, |i| i + 1);
        let end = at + siblings[at..].iter().take_while(|s| s.level >= revived.level).count();
        let owner = prev.map(|i| siblings[i].id);
        for slot in (at + 1..=end).chain((first..at).rev()) {
            let right = siblings.get(slot).copied();
            // Inserting directly before a deeper page would make it the revived row's child.
            if right.is_some_and(|s| s.level > revived.level) { continue; }
            let left = slot.checked_sub(1).map(|i| siblings[i]);
            if !set_restore_position(revived, left, right) { continue; }
            if siblings.partition_point(|s| child_order(s, revived).is_lt()) != slot {
                return Err(LibraryError::InvalidPosition);
            }
            let order = Self::insert(section, siblings, siblings, slot, &[revived])?;
            if subpage_parents(&order.after).find(|&(id, _)| id == revived.id) != Some((revived.id, owner)) {
                return Err(LibraryError::InvalidPosition);
            }
            return Ok(order);
        }
        Err(LibraryError::InvalidPosition)
    }
}

/// Find an order key for just the restored row. Adjacent floats and ties may still fit by ID.
/// Never reindex living rows to make room. Use positive zero, as stored by SQLite REAL.
fn set_restore_position(revived: &mut Node, left: Option<&Node>, right: Option<&Node>) -> bool {
    let (lo, hi) = (left.map(|s| s.pos), right.map(|s| s.pos));
    let nominal = ordered_positions(lo, hi, 1).map(|p| p[0]);
    [nominal, lo.map(f64::next_up), hi.map(f64::next_down), lo, hi].into_iter().flatten().any(|pos| {
        revived.pos = if pos == 0.0 { 0.0 } else { pos };
        pos.is_finite() && left.is_none_or(|s| child_order(s, revived).is_lt())
            && right.is_none_or(|s| child_order(revived, s).is_lt())
    })
}

/// The nearest preceding page with a strictly smaller level is the direct parent. This is
/// the same hierarchy as the contiguous, strictly deeper runs used by `subpage_group`.
fn subpage_parents(slots: &[(Id, i64)]) -> impl Iterator<Item = (Id, Option<Id>)> + '_ {
    let mut ancestors: Vec<(Id, i64)> = vec![];
    slots.iter().map(move |&(id, level)| {
        while ancestors.last().is_some_and(|&(_, l)| l >= level) { ancestors.pop(); }
        let parent = ancestors.last().map(|&(id, _)| id);
        ancestors.push((id, level));
        (id, parent)
    })
}

#[derive(Clone, Copy)]
struct OrderedNode<'a> { node: &'a Node, trash: bool }
impl Eq for OrderedNode<'_> {}
impl PartialEq for OrderedNode<'_> { fn eq(&self, other: &Self) -> bool { self.cmp(other).is_eq() } }
impl PartialOrd for OrderedNode<'_> { fn partial_cmp(&self, other: &Self) -> Option<Ordering> { Some(self.cmp(other)) } }
impl Ord for OrderedNode<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        let deleted = |x: &Self| Reverse(x.trash.then_some(x.node.deleted).flatten());
        deleted(self).cmp(&deleted(other)).then_with(|| child_order(self.node, other.node))
    }
}

fn child_order(a: &Node, b: &Node) -> Ordering {
    a.pos.total_cmp(&b.pos).then(a.id.cmp(&b.id))
}

fn name_ok(name: &str, kind: LibraryKind) -> bool {
    name.len() <= MAX_LIBRARY_NAME_BYTES && !name.chars().any(char::is_control)
        && (kind == LibraryKind::Page || !name.trim().is_empty())
}

fn bounded_node(node: &Node) -> bool {
    node.name.len() <= MAX_LIBRARY_ROW_BYTES && node.style.encode().len() <= MAX_LIBRARY_ROW_BYTES
        && node.pos.is_finite()
}

fn index_of(placement: Placement, siblings: &[&Node]) -> Result<usize, LibraryError> {
    match placement {
        Placement::End => Ok(siblings.len()),
        Placement::Before(anchor) => siblings.iter().position(|n| n.id == anchor).ok_or(LibraryError::InvalidPosition),
    }
}

/// Choose strictly interior finite positions. Equal neighbors (or exhausted float spacing) are
/// handled by a bounded renumber, never by committing an entry at an unintended position.
fn ordered_positions(lo: Option<f64>, hi: Option<f64>, count: usize) -> Option<Vec<f64>> {
    let span = count as f64 + 1.0;
    let (a, b) = match (lo, hi) {
        (None, None) => (0.0, span),
        (Some(a), None) => (a, a + span),
        (None, Some(b)) => (b - span, b),
        (Some(a), Some(b)) => (a, b),
    };
    let mut previous = a;
    (1..=count).map(|i| {
        let t = i as f64 / span;
        let v = a * (1.0 - t) + b * t;
        if !v.is_finite() || !(previous < v && v < b) { return None; }
        previous = v;
        Some(v)
    }).collect()
}

fn in_order_path<'a>(get: impl Fn(Id) -> Option<&'a Node>, id: Id, living: bool) -> Option<[Option<&'a Node>; 3]> {
    if id <= 0 { return None; }
    let mut n = get(id)?;
    let kind = LibraryKind::from_kind(n.kind)?;
    let mut path = [None; 3];
    for i in (0..=kind as usize).rev() {
        if n.id <= 0 || !n.pos.is_finite() || (living && n.deleted.is_some())
            || n.kind != [Kind::Notebook, Kind::Section, Kind::Page][i] { return None; }
        path[i] = Some(n);
        if i > 0 { n = get(n.parent?)?; }
        else if n.parent.is_some() { return None; }
    }
    Some(path)
}

impl Library {
    fn node(&self, id: Id) -> Option<&Node> { self.nodes.get(&id) }

    pub(crate) fn supports_page(&self, id: Id) -> bool {
        in_order_path(|id| self.node(id), id, true).is_some_and(|p| p[2].is_some())
    }

    pub(crate) fn page_position(&self, id: Id) -> Option<PagePosition> {
        let [Some(book), Some(section), Some(page)] = in_order_path(|id| self.node(id), id, true)? else { return None };
        let siblings = self.slots(LibraryKind::Page, page.parent).ok()?;
        let index = siblings.iter().position(|n| n.id == id)?;
        let label = |n: &Node| (n.id, display_name(n).to_owned());
        Some(PagePosition {
            notebook: label(book), section: label(section), index, total: siblings.len(),
            previous: index.checked_sub(1).map(|i| siblings[i].id), next: siblings.get(index + 1).map(|n| n.id),
        })
    }

    pub(crate) fn import_renames(&self) -> Vec<LibraryAction> {
        self.nodes.values().filter(|n| n.kind == Kind::Notebook && n.parent.is_none() && n.deleted.is_none())
            .filter_map(|n| {
                let name = n.name.strip_prefix(IMPORT_PREFIX)?;
                if !name_ok(name, LibraryKind::Notebook) || self.settings.contains_key(&import_title_key(n.id)) {
                    return None;
                }
                Some(LibraryAction::Rename { id: n.id, name: name.to_owned() })
            }).collect()
    }

    pub(crate) fn opening_page(&self) -> Option<Id> {
        self.settings.get(ACTIVE_PAGE_KEY).filter(|s| s.len() <= 19)
            .and_then(|s| s.parse::<Id>().ok().filter(|id| id.to_string() == *s))
            .filter(|&id| self.supports_page(id))
            .or_else(|| self.first_after(&[], None))
    }

    fn first_after(&self, edit: &[Change], current: Option<Id>) -> Option<Id> {
        let replacements: HashMap<_, _> = edit.iter().filter_map(|c| match c {
            Change::Node { id, after: Some(n), .. } => Some((*id, n.as_ref())), _ => None,
        }).collect();
        let get = |id| replacements.get(&id).copied().or_else(|| self.node(id));
        let slots = |[b, s, p]: [Option<&Node>; 3]| Some([b?, s?, p?].map(|n| (n.pos, n.id)));
        let from = current.and_then(|id| in_order_path(|i| self.node(i), id, true)).and_then(slots);
        let mut choice = fallback::Choice::new(from);
        for n in self.nodes.values().filter(|n| !replacements.contains_key(&n.id)).chain(replacements.values().copied()) {
            if n.kind == Kind::Page {
                if let Some(path) = in_order_path(get, n.id, true).and_then(slots) { choice.consider(path); }
            }
        }
        choice.page()
    }

    fn checked_node(&self, id: Id, living: bool) -> Result<&Node, LibraryError> {
        let n = self.node(id).ok_or(LibraryError::StaleNode)?;
        in_order_path(|id| self.node(id), id, false).ok_or(LibraryError::UnsupportedNode)?;
        if living && !self.alive(id) { return Err(LibraryError::InvalidState); }
        Ok(n)
    }

    /// Keep a recovered page in its original notebook where possible. Empty notebooks or
    /// sections are valid destinations; choosing a home does not depend on existing ink/pages.
    fn recovery_parent(&self, node: &Node, kind: LibraryKind) -> Option<Id> {
        let old_book = node.parent.and_then(|id| self.node(id)).and_then(|section| section.parent);
        let paths = self.nodes.values().filter(|n| Some(n.kind) == kind.parent().map(LibraryKind::kind))
            .filter_map(|n| in_order_path(|id| self.node(id), n.id, true));
        match kind {
            LibraryKind::Section => paths.filter_map(|p| p[0]).min_by(|a, b| child_order(a, b)).map(|n| n.id),
            LibraryKind::Page => paths.filter_map(|p| Some((p[0]?, p[1]?))).min_by(|(ab, a), (bb, b)| {
                (Some(ab.id) != old_book).cmp(&(Some(bb.id) != old_book))
                    .then_with(|| child_order(ab, bb)).then_with(|| child_order(a, b))
            }).map(|(_, n)| n.id),
            LibraryKind::Notebook => None,
        }
    }

    fn parent(&self, kind: LibraryKind, parent: Option<Id>) -> Result<(), LibraryError> {
        match (kind.parent(), parent) {
            (None, None) => Ok(()),
            (Some(expected), Some(id)) if self.checked_node(id, true)?.kind == expected.kind() => Ok(()),
            _ => Err(LibraryError::InvalidParent),
        }
    }

    fn slots(&self, kind: LibraryKind, parent: Option<Id>) -> Result<Vec<&Node>, LibraryError> {
        let mut v: Vec<_> = self.nodes.values().filter(|n| n.parent == parent && n.kind == kind.kind()
            && n.deleted.is_none() && n.id > 0 && n.pos.is_finite()).take(MAX_ORDERED_SIBLINGS + 1).collect();
        if v.len() > MAX_ORDERED_SIBLINGS { return Err(LibraryError::Budget); }
        v.sort_unstable_by(|a, b| child_order(a, b));
        Ok(v)
    }

    /// The page this subpage was under is still in the recycle bin. Recovering the subpage
    /// first would silently attach it to an unrelated page.
    fn owner_deleted(&self, page: &Node) -> bool {
        self.nodes.values()
            .filter(|p| p.kind == Kind::Page && p.parent == page.parent && p.level < page.level && child_order(p, page).is_lt())
            .max_by(|a, b| child_order(a, b))
            .is_some_and(|p| p.deleted.is_some())
    }

    fn subpage_group<'a>(&'a self, root: &'a Node, siblings: &[&'a Node]) -> Result<Vec<&'a Node>, LibraryError> {
        if root.kind != Kind::Page { return Ok(vec![root]); }
        let at = siblings.iter().position(|n| n.id == root.id).ok_or(LibraryError::StaleNode)?;
        let mut group = vec![root];
        group.extend(siblings[at+1..].iter().copied().take_while(|n| n.level > root.level).take(MAX_LIBRARY_WRITES));
        if group.len() > MAX_LIBRARY_WRITES { return Err(LibraryError::Budget); }
        Ok(group)
    }

    fn change_level(&self, id: Id, indent: bool) -> Result<(Edit, PageOrder), LibraryError> {
        let root = self.checked_node(id, true)?;
        if root.kind != Kind::Page { return Err(LibraryError::UnsupportedNode); }
        let siblings = self.slots(LibraryKind::Page, root.parent)?;
        let group = self.subpage_group(root, &siblings)?;
        if group.iter().any(|n| !bounded_node(n)) { return Err(LibraryError::Budget); }
        let allowed = if indent { 0..=1 } else { 1..=2 };
        if group.iter().any(|n| !allowed.contains(&n.level)) { return Err(LibraryError::InvalidLevel); }
        let start = siblings.partition_point(|n| child_order(n, root).is_lt());
        let mut rest = siblings.clone();
        rest.drain(start..start + group.len());
        let at = if indent {
            // Skip the preceding sibling's children, but never skip across our parent.
            let peer = rest[..start].iter().rev().find(|n| n.level <= root.level);
            if peer.is_none_or(|n| n.level != root.level) { return Err(LibraryError::NoPreviousPeer); }
            start
        } else {
            // Leave later siblings with their own parent instead of adopting them.
            start + rest[start..].iter().take_while(|n| n.level >= root.level).count()
        };
        let mut moved: Vec<_> = group.into_iter().cloned().collect();
        for n in &mut moved { n.level += if indent { 1 } else { -1 }; }
        let after = rest[..at].iter().copied().chain(&moved).chain(rest[at..].iter().copied());
        let order = PageOrder::checked(root.parent, &siblings, after, &[root])?;
        let edit = if at == start { moved.into_iter().map(|n| self.put(n)).collect() }
            else { self.placement_edit(root.parent, &rest, at, moved)? };
        Ok((edit, order))
    }

    fn placement_edit(&self, parent: Option<Id>, destination: &[&Node], at: usize, moving: Vec<Node>) -> Result<Edit, LibraryError> {
        let lo = at.checked_sub(1).map(|i| destination[i].pos);
        let hi = destination.get(at).map(|n| n.pos);
        // Go after deleted pages in the same gap. Between a deleted page and its subpages, a
        // new page would take over those subpages when they are recovered.
        let past_trash = self.nodes.values()
            .filter(|n| n.kind == Kind::Page && n.parent == parent && n.deleted.is_some()
                && hi.is_none_or(|hi| n.pos < hi) && moving.iter().all(|m| m.kind == n.kind && m.id != n.id))
            .map(|n| n.pos).chain(lo).max_by(f64::total_cmp);
        if let Some(positions) = ordered_positions(past_trash, hi, moving.len())
            .or_else(|| ordered_positions(lo, hi, moving.len())) {
            return Ok(moving.into_iter().zip(positions).filter_map(|(mut n, p)| {
                n.parent = parent;
                n.pos = p;
                (self.node(n.id) != Some(&n)).then(|| self.put(n))
            }).collect());
        }
        if destination.len() + moving.len() > MAX_LIBRARY_WRITES || destination.iter().any(|n| !bounded_node(n)) {
            return Err(LibraryError::Budget);
        }
        let mut all: Vec<_> = destination.iter().map(|n| (**n).clone()).collect();
        all.splice(at..at, moving);
        Ok(all.into_iter().enumerate().filter_map(|(i, mut n)| {
            n.parent = parent;
            n.pos = i as f64;
            (self.node(n.id) != Some(&n)).then(|| self.put(n))
        }).collect())
    }

    fn owned_pen_palette(&self) -> PenPalette {
        PenPalette::from_setting(self.settings.get(PEN_PALETTE_KEY).map(String::as_str))
    }

    pub(crate) fn bounded_snapshot(&self, query: LibraryQuery, page: Option<Id>) -> Result<LibrarySnapshot, LibraryError> {
        let (parent, offset, limit, trash, expected) = match query {
            LibraryQuery::PageList { section, offset, limit, focus } => return self.page_list(section, offset, limit, focus, page),
            LibraryQuery::Children { parent, offset, limit } => {
                let expected = match parent {
                    None => Kind::Notebook,
                    Some(id) => match self.checked_node(id, true)?.kind {
                        Kind::Notebook => Kind::Section, Kind::Section => Kind::Page, _ => return Err(LibraryError::InvalidParent),
                    },
                };
                (parent, offset, limit, false, expected)
            }
            LibraryQuery::Trash { offset, limit } => (None, offset, limit, true, Kind::Notebook),
        };
        if offset > MAX_LIBRARY_OFFSET || !(1..=MAX_LIBRARY_ROWS).contains(&limit) { return Err(LibraryError::Budget); }
        let take = offset + limit + 1;
        let mut best = BinaryHeap::new();
        for n in self.nodes.values().filter(|n| if trash {
            n.deleted.is_some() && in_order_path(|id| self.node(id), n.id, false).is_some()
        } else { n.parent == parent && n.kind == expected && n.deleted.is_none() && n.id > 0 && n.pos.is_finite() }) {
            let row = OrderedNode { node: n, trash };
            if best.len() < take { best.push(row); }
            else if best.peek().is_some_and(|max| row < *max) { *best.peek_mut().unwrap() = row; }
        }
        let has_more = best.len() == take;
        let rows = best.into_sorted_vec().into_iter().skip(offset).take(limit).map(|row| self.display_row(row.node)).collect();
        let next = offset + limit;
        Ok(LibrarySnapshot { rows, page_list: None, next_offset: (has_more && next <= MAX_LIBRARY_OFFSET).then_some(next),
            truncated: has_more && next > MAX_LIBRARY_OFFSET, page, pens: self.owned_pen_palette() })
    }

    pub(crate) fn plan(&mut self, action: LibraryAction, current: Option<Id>, loaded: bool) -> Result<LibraryPlan, LibraryError> {
        let mut edit = vec![];
        let mut settings = vec![];
        let mut inputs = vec![];
        let mut created = None;
        let mut explicit_page = None;
        let mut growth = None;
        let mut page_orders = vec![];
        let new_section = matches!(action, LibraryAction::NewSection { .. });
        // Resolve on the owner, never from a missing, folded or paginated UI window.
        // PageOrder also proves the empty section to the writer before insertion.
        let mut open_blank = false;
        let mut rename_tab = None;
        let action = match action {
            LibraryAction::OpenSection { id, preferred, rename } => {
                rename_tab = rename;
                match self.section_page(id, preferred)? {
                    Some(id) => LibraryAction::SelectPage { id },
                    None => {
                        open_blank = true;
                        LibraryAction::NewPageIn { section: id }
                    }
                }
            }
            LibraryAction::NewSection { book } => LibraryAction::Create {
                kind: LibraryKind::Section, parent: Some(book), name: "New section".into(), placement: Placement::End,
            },
            action => action,
        };
        let reveal = match action {
            LibraryAction::Indent { id } | LibraryAction::Outdent { id } | LibraryAction::Move { id, .. }
            | LibraryAction::Restore { id } | LibraryAction::RestoreGroup { id } => Some(id),
            _ => None,
        };
        let mut drag_reveal = None;
        // A legacy disk may already have no living page. Permit explicit recovery steps, but
        // never allow an action to take the last page away from an opening that has one.
        let recover_without_page = current.is_none() && matches!(action, LibraryAction::Create { .. } | LibraryAction::Restore { .. });
        match action {
            LibraryAction::NewPage | LibraryAction::NewPageIn { .. } | LibraryAction::NewSubpage { .. } | LibraryAction::Create { .. } => {
                let subpage = matches!(action, LibraryAction::NewSubpage { .. });
                let (kind, parent, name, placement, template) = if let LibraryAction::Create { kind, parent, name, placement } = action {
                    (kind, parent, name, placement, None)
                } else {
                    let page = self.checked_node(current.ok_or(LibraryError::InvalidState)?, true)?;
                    let (parent, template) = match action {
                        LibraryAction::NewPageIn { section } => (Some(section), None),
                        LibraryAction::NewSubpage { parent } => {
                            if parent != page.id || page.kind != Kind::Page { return Err(LibraryError::InvalidParent); }
                            if !(0..=1).contains(&page.level) { return Err(LibraryError::InvalidLevel); }
                            (page.parent, Some(page))
                        }
                        _ => (page.parent, Some(page)),
                    };
                    (LibraryKind::Page, parent, String::new(), Placement::End, template)
                };
                self.parent(kind, parent)?;
                if !name_ok(&name, kind) { return Err(LibraryError::InvalidName); }
                if self.next_node <= 0 || self.next_node >= self.node_limit { return Err(LibraryError::Edit(EditError::IdsExhausted)); }
                let siblings = self.slots(kind, parent)?;
                growth = Some(SiblingGrowth::checked(kind, parent, siblings.len(), 1)?);
                let (at, like) = if let Some(page) = template {
                    // Insert after the whole group: never take the old page's children away.
                    let first = index_of(Placement::Before(page.id), &siblings)? + 1;
                    let children = siblings[first..].iter().take_while(|n| n.level > page.level).count();
                    (first + children, Some(page))
                } else {
                    let at = index_of(placement, &siblings)?;
                    let like = at.checked_sub(1).and_then(|i| siblings.get(i)).copied().filter(|_| kind == LibraryKind::Page);
                    (at, like)
                };
                let id = self.next_node;
                let mut n = Node { id, parent, kind: kind.kind(), name, pos: 0.0, level: like.map_or(0, |n| n.level) + i64::from(subpage),
                    color: COLORS[(id + (id >> 32)) as usize % COLORS.len()], created: unix_ms(), deleted: None,
                    style: self.creation_style(kind.kind(), like) };
                if !bounded_node(&n) { return Err(LibraryError::Budget); }
                if kind == LibraryKind::Page {
                    page_orders.push(PageOrder::insert(parent, &siblings, &siblings, at, &[&n])?);
                }
                inputs.extend([parent, at.checked_sub(1).map(|i| siblings[i].id), siblings.get(at).map(|n| n.id)].into_iter().flatten());
                // An owner-entered prefix is intentional, unlike an unmarked import.
                if kind == LibraryKind::Notebook && n.name.starts_with(IMPORT_PREFIX) {
                    self.plan_setting(&mut settings, &import_title_key(id), "1".into())?;
                }
                if new_section {
                    if id + 1 >= self.node_limit { return Err(LibraryError::Edit(EditError::IdsExhausted)); }
                    if let Some(i) = siblings.last().and_then(|left| COLORS.iter().position(|&c| c == left.color)) {
                        n.color = COLORS[(i + 1) % COLORS.len()];
                    }
                }
                edit = self.placement_edit(parent, &siblings, at, vec![n])?;
                if new_section {
                    let page = Node { id: id + 1, parent: Some(id), kind: Kind::Page, name: String::new(),
                        pos: 0., level: 0, color: COLORS[((id + 1) as usize) % COLORS.len()], created: unix_ms(),
                        deleted: None, style: self.creation_style(Kind::Page, None) };
                    if !bounded_node(&page) { return Err(LibraryError::Budget); }
                    page_orders.push(PageOrder::insert(Some(id), &[], &[], 0, &[&page])?);
                    explicit_page = Some(page.id);
                    edit.push(self.put(page));
                } else if open_blank {
                    explicit_page = Some(id);
                }
                created = Some(id);
            }
            LibraryAction::NewSection { .. } | LibraryAction::OpenSection { .. } => unreachable!("resolved above"),
            LibraryAction::SectionColor { id, color } => {
                let node = self.checked_node(id, true)?;
                if node.kind != Kind::Section || !COLORS.contains(&color) { return Err(LibraryError::InvalidState); }
                if !bounded_node(node) { return Err(LibraryError::Budget); }
                // Startup can leave migration pending after refusal or page recovery.
                // Protect this explicit choice in the same transaction, not the other blues.
                if color == COLORS[0] && !self.settings.contains_key(import_colors::DONE) {
                    let key = import_colors::keep_key(id);
                    if self.settings.get(&key).is_none_or(String::is_empty) {
                        self.plan_setting(&mut settings, &key, "1".into())?;
                    }
                }
                inputs.push(id);
                edit = self.change(id, |n| n.color = color);
            }
            // Session actions are handled before the editor asks for a write plan.
            LibraryAction::Duplicate { .. } | LibraryAction::BringBack(_) | LibraryAction::SetPageFold { .. } => return Err(LibraryError::InvalidState),
            LibraryAction::Rename { id, name } => {
                let n = self.checked_node(id, true)?;
                if !name_ok(&name, LibraryKind::from_kind(n.kind).unwrap()) { return Err(LibraryError::InvalidName); }
                if !bounded_node(n) { return Err(LibraryError::Budget); }
                // Record this once per notebook in the rename transaction itself. A
                // second prefix, or one deliberately restored later, is user text.
                if n.kind == Kind::Notebook && (name.starts_with(IMPORT_PREFIX)
                    || n.name.starts_with(IMPORT_PREFIX) && n.name != name) {
                    let key = import_title_key(id);
                    if !self.settings.contains_key(&key) { self.plan_setting(&mut settings, &key, "1".into())?; }
                }
                inputs.push(id);
                edit = self.change(id, |n| n.name = name);
            }
            LibraryAction::Indent { id } | LibraryAction::Outdent { id } => {
                let (changes, order) = self.change_level(id, matches!(action, LibraryAction::Indent { .. }))?;
                inputs.push(id);
                edit = changes;
                page_orders.push(order);
            }
            LibraryAction::Move { id, placement, .. } | LibraryAction::DropPage { id, placement, .. } => {
                let root = self.checked_node(id, true)?;
                let kind = LibraryKind::from_kind(root.kind).unwrap();
                let mut new_home = None;
                let dropping = matches!(action, LibraryAction::DropPage { .. });
                let parent = match action {
                    LibraryAction::Move { parent, .. } => parent,
                    LibraryAction::DropPage { target, .. } if kind == LibraryKind::Page => {
                        if self.checked_node(target, true)?.kind == Kind::Notebook {
                            if placement != Placement::End { return Err(LibraryError::InvalidPosition); }
                            let sections = self.slots(LibraryKind::Section, Some(target))?;
                            if let Some(first) = sections.first() { Some(first.id) } else {
                                // Include the new parent in this very edit. Never leave a blank
                                // section behind if the writer refuses the page or its children.
                                let id = self.next_node;
                                if id <= 0 || id >= self.node_limit { return Err(LibraryError::Edit(EditError::IdsExhausted)); }
                                new_home = Some(Node { id, parent: Some(target), kind: Kind::Section,
                                    name: "New section".into(), pos: 0., level: 0,
                                    color: COLORS[(id + (id >> 32)) as usize % COLORS.len()], created: unix_ms(),
                                    deleted: None, style: self.creation_style(Kind::Section, None) });
                                inputs.push(target);
                                Some(id)
                            }
                        } else { Some(target) }
                    }
                    _ => return Err(LibraryError::InvalidParent),
                };
                if new_home.is_none() { self.parent(kind, parent)?; }
                let source = self.slots(kind, root.parent)?;
                let group = self.subpage_group(root, &source)?;
                let target = if parent == root.parent { source.clone() } else {
                    let target = self.slots(kind, parent)?;
                    growth = Some(SiblingGrowth::checked(kind, parent, target.len(), group.len())?);
                    target
                };
                let rest: Vec<_> = target.iter().copied().filter(|n| !group.iter().any(|g| g.id == n.id)).collect();
                let at = index_of(placement, &rest)?;
                if group.iter().any(|n| !bounded_node(n)) { return Err(LibraryError::Budget); }
                let mut moved: Vec<_> = group.iter().copied().cloned().collect();
                if dropping {
                    let level = rest.get(at).map_or(0, |n| n.level);
                    if !(0..=2).contains(&level) || !(0..=2).contains(&root.level) { return Err(LibraryError::InvalidLevel); }
                    for n in &mut moved {
                        n.level = n.level.checked_add(level - root.level).filter(|l| (0..=2).contains(l))
                            .ok_or(LibraryError::InvalidLevel)?;
                    }
                    // Reveal through the root even when it was folded before the drag.
                    drag_reveal = moved.last().map(|n| n.id);
                }
                if kind == LibraryKind::Page {
                    let refs: Vec<_> = moved.iter().collect();
                    page_orders.push(PageOrder::insert(parent, &target, &rest, at, &refs)?);
                    if parent != root.parent {
                        let remaining = source.iter().copied().filter(|n| !group.iter().any(|g| g.id == n.id));
                        page_orders.push(PageOrder::checked(root.parent, &source, remaining, &[])?);
                    }
                }
                inputs.extend(group.iter().map(|n| n.id));
                inputs.extend([parent, at.checked_sub(1).map(|i| rest[i].id), rest.get(at).map(|n| n.id)].into_iter().flatten());
                if parent != root.parent || source.get(at).is_none_or(|n| n.id != id) {
                    edit = self.placement_edit(parent, &rest, at, moved)?;
                } else if dropping && moved[0].level != root.level {
                    edit = moved.into_iter().map(|n| self.put(n)).collect();
                }
                if let Some(section) = new_home {
                    if edit.len() >= MAX_LIBRARY_WRITES { return Err(LibraryError::Budget); }
                    // PageOrder witnesses the complete new page list. Use the extra
                    // sibling-count witness for the notebook's empty section list.
                    growth = Some(SiblingGrowth::checked(LibraryKind::Section, section.parent, 0, 1)?);
                    created = Some(section.id);
                    edit.insert(0, self.put(section));
                }
            }
            LibraryAction::SoftDelete { id } => {
                let root = self.checked_node(id, true)?;
                let mut when = unix_ms();
                let group = if root.kind == Kind::Page {
                    let siblings = self.slots(LibraryKind::Page, root.parent)?;
                    let group = self.subpage_group(root, &siblings)?;
                    let remaining = siblings.iter().copied().filter(|n| !group.iter().any(|g| g.id == n.id));
                    page_orders.push(PageOrder::checked(root.parent, &siblings, remaining, &[])?);
                    // A shared deletion time identifies one batch within this section, even
                    // for two deletes in the same millisecond. No separate on-disk marker.
                    if let Some(last) = self.nodes.values().filter(|n| n.parent == root.parent && n.kind == Kind::Page)
                        .filter_map(|n| n.deleted).max() {
                        when = when.max(last.checked_add(1).ok_or(LibraryError::InvalidState)?);
                    }
                    group
                } else { vec![root] };
                for n in group {
                    if !bounded_node(n) { return Err(LibraryError::Budget); }
                    inputs.push(n.id);
                    edit.extend(self.change(n.id, |node| node.deleted = Some(when)));
                }
            }
            LibraryAction::Restore { id } | LibraryAction::RestoreGroup { id } => {
                let n = self.checked_node(id, false)?;
                if n.deleted.is_none() { return Err(LibraryError::InvalidState); }
                let kind = LibraryKind::from_kind(n.kind).unwrap();
                let group = if kind == LibraryKind::Page && matches!(action, LibraryAction::RestoreGroup { .. }) {
                    let mut batch: Vec<_> = self.nodes.values().filter(|p| p.kind == Kind::Page
                        && p.parent == n.parent && p.deleted == n.deleted).take(MAX_ORDERED_SIBLINGS + 1).collect();
                    if batch.len() > MAX_ORDERED_SIBLINGS { return Err(LibraryError::Budget); }
                    batch.sort_unstable_by(|a, b| child_order(a, b));
                    self.subpage_group(n, &batch)?
                } else { vec![n] };
                if group.iter().any(|p| !bounded_node(p)) { return Err(LibraryError::Budget); }
                inputs.extend(group.iter().map(|p| p.id));
                // Never revive deleted ancestors implicitly. Find a living home instead.
                let parent = if n.parent.is_none_or(|p| self.alive(p)) { n.parent }
                    else { Some(self.recovery_parent(n, kind).ok_or(LibraryError::InvalidParent)?) };
                if kind == LibraryKind::Page && parent == n.parent && self.owner_deleted(n) {
                    return Err(LibraryError::ParentDeleted);
                }
                let siblings = self.slots(kind, parent)?;
                growth = Some(SiblingGrowth::checked(kind, parent, siblings.len(), group.len())?);
                let mut revived: Vec<_> = group.into_iter().cloned().collect();
                for p in &mut revived { p.deleted = None; }
                let mut at = siblings.len();
                if kind == LibraryKind::Page && parent == n.parent {
                    let mut order = PageOrder::recover(&mut revived[0], &siblings)?;
                    at = siblings.partition_point(|s| child_order(s, &revived[0]).is_lt());
                    // Every descendant is deeper than the root, so inserting them together
                    // at this checked boundary cannot adopt a stationary page.
                    order.after.splice(at+1..at+1, revived[1..].iter().map(|p| (p.id, p.level)));
                    page_orders.push(order);
                } else if kind == LibraryKind::Page {
                    // In another section it has no parent page. Do not adopt the last one there.
                    let level = revived[0].level;
                    for p in &mut revived { p.level -= level; }
                    let pages: Vec<_> = revived.iter().collect();
                    page_orders.push(PageOrder::insert(parent, &siblings, &siblings, at, &pages)?);
                }
                // Keep original positions unless another page now splits the group.
                let fits = revived.len() == 1 || (revived[0].pos == n.pos
                    && siblings.get(at).is_none_or(|right| child_order(revived.last().unwrap(), right).is_lt()));
                if parent == n.parent && fits {
                    edit = revived.into_iter().map(|p| self.put(p)).collect();
                } else {
                    inputs.extend(parent);
                    inputs.extend(at.checked_sub(1).map(|i| siblings[i].id));
                    inputs.extend(siblings.get(at).map(|p| p.id));
                    edit = self.placement_edit(parent, &siblings, at, revived)?;
                }
            }
            LibraryAction::SetStarred { id, starred } => {
                inputs.push(id);
                self.plan_star(&mut settings, id, starred)?;
            }
            LibraryAction::SelectPage { id } => {
                self.checked_node(id, true)?;
                if !self.supports_page(id) { return Err(LibraryError::UnsupportedNode); }
                explicit_page = Some(id);
            }
            LibraryAction::SelectSection { id, preferred } => {
                inputs.push(id);
                explicit_page = self.section_page(id, preferred)?;
            }
            LibraryAction::SetTitleDateExport(enabled) => {
                self.plan_setting(&mut settings, EXPORT_TITLE_DATE, if enabled { "1" } else { "0" }.into())?;
            }
            LibraryAction::SetPens { pens } => {
                let encoded = pens.encode();
                self.plan_setting(&mut settings, PEN_PALETTE_KEY, encoded)?;
            }
            LibraryAction::SelectPen { slot } => {
                let mut pens = self.owned_pen_palette();
                if !pens.select(slot) { return Err(LibraryError::InvalidPens); }
                let encoded = pens.encode();
                self.plan_setting(&mut settings, PEN_PALETTE_KEY, encoded)?;
            }
        }
        if let Some((id, name)) = rename_tab {
            let node = self.checked_node(id, true)?;
            if node.kind != Kind::Section { return Err(LibraryError::InvalidState); }
            if !name_ok(&name, LibraryKind::Section) { return Err(LibraryError::InvalidName); }
            if !bounded_node(node) { return Err(LibraryError::Budget); }
            inputs.push(id);
            edit.extend(self.change(id, |n| n.name = name));
        }
        if edit.len() > MAX_LIBRARY_WRITES { return Err(LibraryError::Budget); }
        for order in &page_orders { order.check_group_sizes()?; }
        let after = |id| edit.iter().find_map(|c| match c {
            Change::Node { id: changed, after: Some(n), .. } if *changed == id => Some(n.as_ref()), _ => None,
        }).or_else(|| self.node(id));
        let have_page = current.filter(|&id| in_order_path(after, id, true).is_some_and(|p| p[2].is_some()));
        let fallback = explicit_page.is_none() && have_page.is_none();
        let page = explicit_page.or(have_page).or_else(|| self.first_after(&edit, current));
        if page.is_none() && !recover_without_page { return Err(LibraryError::LastPage); }
        if let Some(page) = page {
            if explicit_page.is_some() || current != Some(page) {
                self.plan_setting(&mut settings, ACTIVE_PAGE_KEY, page.to_string())?;
            }
        }
        let mut affected: Vec<_> = edit.iter().filter_map(|c| match c { Change::Node { id, .. } => Some(*id), _ => None }).collect();
        affected.sort_unstable();
        let mut guards = vec![];
        for id in inputs.into_iter().chain(current).chain(page) {
            if let Some(path) = in_order_path(|id| self.node(id), id, false) {
                guards.extend(path.into_iter().flatten().map(|n| n.id));
            }
        }
        guards.sort_unstable();
        guards.dedup();
        guards.retain(|id| affected.binary_search(id).is_err());
        let guards: Vec<_> = guards.into_iter().map(|id| self.node(id).unwrap()).map(|n| {
            if !bounded_node(n) { return Err(LibraryError::Budget); }
            Ok(n.clone())
        }).collect::<Result<_, _>>()?;
        if let Some(id) = created { self.next_node = id + 1 + i64::from(new_section); }
        Ok(LibraryPlan { copies: None, receipt: LibraryReceipt { changed: !edit.is_empty() || settings.iter().any(|w| w.before.as_ref() != Some(&w.after)), affected,
            created, page }, before_page: current, preload: page.is_some() && (current != page || !loaded),
            fallback, growth, page_orders, edit, settings, guards, reveal: drag_reveal.or(created).or(reveal).or(page.filter(|_| fallback)) })
    }

    pub(crate) fn plan_setting(&self, out: &mut Vec<SettingWrite>, key: &str, after: String) -> Result<(), LibraryError> {
        let before = self.settings.get(key);
        if before.is_some_and(|v| v.len() > MAX_LIBRARY_ROW_BYTES) || after.len() > MAX_LIBRARY_ROW_BYTES { return Err(LibraryError::Budget); }
        out.push(SettingWrite { key: key.to_owned(), before: before.cloned(), after });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    mod navigation;
    mod subpages;
    mod shortcuts;
    mod search;
    mod paper;

    fn lib() -> Library {
        let c = Contents { nodes: vec![], settings: HashMap::new(), next_id: 1, recovered_stroke: false, kept_draft: None, created: true, old_copy: None, checkpoint_copy: None };
        Library::new(c)
    }
    fn names(l: &Library, p: Id) -> String {
        l.children(Some(p)).iter().map(|n| n.name.clone()).collect()
    }
    fn setup() -> (Library, Id, Id) {
        let mut l = lib();
        let (b, e) = l.create(Kind::Notebook, None, "B", 0);
        l.apply(&e);
        let (s, e) = l.create(Kind::Section, Some(b), "S", 0);
        l.apply(&e);
        for (i, n) in ["a", "b", "c", "d"].iter().enumerate() {
            let (_, e) = l.create(Kind::Page, Some(s), n, i);
            l.apply(&e);
        }
        (l, b, s)
    }
    fn page(l: &Library, n: &str) -> Id {
        l.nodes.values().find(|p| p.name == n).unwrap().id
    }

    #[test]
    fn import_colors_empty_keep_after_undo_does_not_protect_import_blue() {
        let (mut l, _, id) = setup();
        let current = page(&l, "a");
        let original = l.nodes[&id].color;
        let action = LibraryAction::SectionColor { id, color: COLORS[0] };
        let plan = l.plan(action.clone(), Some(current), true).unwrap();
        let [keep] = plan.settings.as_slice() else { panic!("expected one keep setting") };
        assert_eq!(keep.key, import_colors::keep_key(id));
        assert!(keep.before.is_none());
        // Metadata isn't on the page undo stack. Exercise the library model's
        // inverse of both parts of the choice, including the absent preimage.
        let mut edit = plan.edit;
        edit.extend(l.set(&keep.key, keep.after.clone()));
        l.apply(&edit);
        let mut history = History::default();
        history.push(edit);
        assert_eq!(l.nodes[&id].color, COLORS[0]);
        assert!(l.import_color_plan(current).unwrap().edit.is_empty());
        l.apply(&history.undo().unwrap());
        assert_eq!(l.nodes[&id].color, original);
        assert!(l.settings[&keep.key].is_empty());
        l.nodes.get_mut(&id).unwrap().color = COLORS[0];
        assert_eq!(l.import_color_plan(current).unwrap().receipt.affected, [id]);
        l.settings.insert(import_colors::DONE.into(), "1".into());
        assert!(l.plan(action, Some(current), true).unwrap().settings.is_empty());
    }

    #[test]
    fn import_colors_limits_are_inclusive_and_never_plan_a_partial_migration() {
        use import_colors::{MAX_ROWS, MAX_TEXT_BYTES};
        for bytes in [false, true] {
            let (mut l, _, section) = setup();
            let current = page(&l, "a");
            // Two existing fixed rows. Clone directly rather than doing thousands
            // of sibling searches or opening a store for a planner boundary test.
            let mut row = l.nodes[&section].clone();
            row.color = COLORS[0];
            let count = if bytes {
                row.name = "x".repeat(8192 - row.style.encoded_text().len());
                MAX_TEXT_BYTES / 8192
            } else { MAX_ROWS - 2 };
            for i in 0..count {
                row.id = 100 + i as Id;
                l.nodes.insert(row.id, row.clone());
            }
            let plan = l.import_color_plan(current).unwrap();
            assert_eq!(plan.edit.len(), count);
            assert_eq!(plan.settings[0].key, import_colors::DONE);
            if bytes { row.name.push('x'); } else { row.id += 1; }
            l.nodes.insert(row.id, row);
            assert!(l.import_color_plan(current).is_none());
            assert!(!l.settings.contains_key(import_colors::DONE));
            assert!(l.nodes.values().filter(|n| n.id >= 100).all(|n| n.color == COLORS[0]));
        }
    }

    #[test]
    fn drop_page_rejects_an_unrepresentable_subtree_and_a_descendant_anchor_before_writing() {
        let (mut l, _, section) = setup();
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| page(&l, n));
        // Two branches, one of them already two levels deep.
        for (id, level) in [(b, 1), (c, 2)] { l.nodes.get_mut(&id).unwrap().level = level; }
        let (child, edit) = l.create(Kind::Page, Some(section), "e", 4);
        l.apply(&edit);
        l.nodes.get_mut(&child).unwrap().level = 1;
        let before = l.nodes.clone();
        for (anchor, error) in [(child, LibraryError::InvalidLevel), (b, LibraryError::InvalidPosition)] {
            let drop = LibraryAction::DropPage { id: a, target: section, placement: Placement::Before(anchor) };
            assert_eq!(l.plan(drop, Some(d), true).unwrap_err(), error);
            assert_eq!(l.nodes, before);
        }
        let drop = LibraryAction::DropPage { id: b, target: section, placement: Placement::Before(child) };
        let plan = l.plan(drop, Some(d), true).unwrap();
        assert_eq!(plan.page_orders.len(), 1);
        assert_eq!(plan.page_orders[0].after, [(a, 0), (d, 0), (b, 1), (c, 2), (child, 1)]);
        assert_eq!(plan.receipt.affected, [b, c]);
        assert_eq!(plan.receipt.page, Some(d));
    }

    #[test]
    fn restore_slot_handles_ties_and_adjacent_floats_without_reindexing() {
        let (l, _, _) = setup();
        let make = |id: Id, pos: f64, level: i64| {
            let mut n = l.nodes[&page(&l, "a")].clone();
            (n.id, n.pos, n.level) = (id, pos, level);
            n
        };
        let a = make(9, 0.0, 0);
        let c = make(15, 4.0, 5); // Arbitrary level jumps do not affect attachment.
        let mut p = make(16, 2.0, 2);
        let b = make(17, 4.0, 0);
        let order = PageOrder::recover(&mut p, &[&a, &c, &b]).unwrap();
        assert_eq!(p.pos, c.pos); // Equal keys, but C < P < B by ID.
        assert_eq!(order.after, [(9, 0), (15, 5), (16, 2), (17, 0)]);
        assert_eq!(subpage_parents(&order.after).collect::<Vec<_>>(),
            [(9, None), (15, Some(9)), (16, Some(9)), (17, None)]);

        let mut p = make(14, 2.0, 2);
        let b = make(17, c.pos.next_up(), 0);
        let order = PageOrder::recover(&mut p, &[&a, &c, &b]).unwrap();
        assert_eq!(p.pos, b.pos); // Adjacent keys: only the upper ID tie is available.
        assert_eq!(order.after, [(9, 0), (15, 5), (14, 2), (17, 0)]);

        let mut p = make(14, 2.0, 2);
        let b = make(13, c.pos.next_up(), 0);
        assert!(matches!(PageOrder::recover(&mut p, &[&a, &c, &b]), Err(LibraryError::InvalidPosition)));
        // Same squeeze, but a later equal-level peer leaves more room under the same owner.
        let mut p = make(14, 2.0, 2);
        let q = make(13, c.pos.next_up(), 2);
        let b = make(17, 6.0, 0);
        let order = PageOrder::recover(&mut p, &[&a, &c, &q, &b]).unwrap();
        assert_eq!(order.after, [(9, 0), (15, 5), (13, 2), (14, 2), (17, 0)]);
        assert!(p.pos > q.pos && p.pos < b.pos);
    }

    #[test]
    fn reorder_undo_and_running_out_of_room() {
        let (mut l, _, s) = setup();
        let e = l.move_to(page(&l, "d"), Some(s), 1);
        l.apply(&e);
        assert_eq!(names(&l, s), "adbc");
        l.apply(&e.iter().rev().map(Change::reversed).collect::<Vec<_>>());
        assert_eq!(names(&l, s), "abcd");
        for _ in 0..200 {
            let e = l.move_to(page(&l, &names(&l, s)[2..3]), Some(s), 1);
            l.apply(&e);
        }
        assert_eq!(names(&l, s).len(), 4);
        let mut pos: Vec<f64> = l.children(Some(s)).iter().map(|n| n.pos).collect();
        pos.dedup();
        assert_eq!(pos.len(), 4);
    }

    #[test]
    fn subpages_move_and_delete_with_their_page() {
        let (mut l, b, s) = setup();
        let e = l.change(page(&l, "c"), |n| n.level = 1);
        l.apply(&e);
        let (s2, e) = l.create(Kind::Section, Some(b), "S2", 9);
        l.apply(&e);
        let e = l.move_to(page(&l, "b"), Some(s2), 0);
        l.apply(&e);
        assert_eq!((names(&l, s), names(&l, s2)), ("ad".into(), "bc".into()));
        let e = l.delete(page(&l, "b"));
        l.apply(&e);
        assert_eq!(names(&l, s2), "");
        assert_eq!(l.recycle_bin().len(), 2);
    }

    #[test]
    fn deleted_things_come_back_even_if_their_home_is_gone() {
        let (mut l, b, s) = setup();
        let a = page(&l, "a");
        for id in [a, s, b] {
            let e = l.delete(id);
            l.apply(&e);
        }
        assert!(!l.alive(a) && l.children(None).is_empty());
        let e = l.restore(a);
        l.apply(&e);
        assert!(l.alive(a));
        let e = l.restore(b);
        l.apply(&e);
        assert!(l.alive(b) && !l.alive(s));
        let e = l.restore(s);
        l.apply(&e);
        assert_eq!(names(&l, s), "bcd");
    }
    #[test]
    fn new_blank_pages_store_dark_gray_even_from_white_templates_and_settings() {
        let (mut l, _, section) = setup();
        let parent = page(&l, "d");
        let white = PageStyle::decode("paper=FFFFFF;lines=dotted;spacing=24;future=x");
        l.nodes.get_mut(&parent).unwrap().style = white.clone();
        l.settings.insert("page_style".into(), white.encode());
        let first = page(&l, "a");
        for action in [
            LibraryAction::NewPageIn { section },
            LibraryAction::NewPage,
            LibraryAction::NewSubpage { parent },
            LibraryAction::Create { kind: LibraryKind::Page, parent: Some(section),
                name: String::new(), placement: Placement::Before(first) },
        ] {
            let plan = l.plan(action, Some(parent), true).unwrap();
            l.apply(&plan.edit);
            let style = &l.nodes[&plan.receipt.created.unwrap()].style;
            assert_eq!(style.look().paper, [32, 31, 30]);
            assert_eq!(style.encode().split(';').filter(|p| p.starts_with("paper=")).collect::<Vec<_>>(), ["paper=201F1E"]);
            assert_eq!((style.look().lines, style.look().spacing), (Lines::Dotted, 24.));
        }
        assert_eq!(l.nodes[&parent].style, white);
        assert_eq!(l.settings["page_style"], white.encode());
    }

    #[test]
    fn a_new_page_gets_the_paper_but_not_what_is_about_another_page() {
        let (mut l, _, s) = setup();
        let has = |l: &Library, id: Id| {
            let s = &l.nodes[&id].style;
            (s.size(), s.breaks().len(), s.groups().len())
        };
        let choose = |s: &mut PageStyle, size: Size| assert!(s.set_size(size) && s.set_breaks(&[500.0]) && s.set_groups(&[vec![1, 2]]));
        let first = l.children(Some(s))[0].id;
        let wide = Size::Custom(900.0, 300.0);
        l.apply(&l.change(first, |n| choose(&mut n.style, wide)));
        let (next, e) = l.create(Kind::Page, Some(s), "", 1);
        l.apply(&e);
        assert_eq!((has(&l, first), has(&l, next)), ((wide, 1, 1), (wide, 0, 0)));
        // The same through the default. What this version does not know may be about a look, and stays in the setting.
        let mut new = PageStyle::decode("later=1");
        choose(&mut new, Size::Custom(300.0, 900.0));
        l.apply(&l.set("page_style", new.encode()));
        let d = l.default_style();
        assert_eq!((d.size(), d.breaks().len(), d.groups().len()), (Size::Custom(300.0, 900.0), 0, 0));
        assert!(l.settings["page_style"].starts_with("later=1;"));
        assert!(l.set("page_style", new.encode()).is_empty());
        // Even if they got in there in another way.
        l.settings.insert("page_style".into(), new.encode());
        let d = l.default_style();
        assert_eq!((d.size(), d.breaks().len(), d.groups().len()), (Size::Custom(300.0, 900.0), 0, 0));
        let (id, e) = l.create(Kind::Page, Some(s), "", 0);
        l.apply(&e);
        assert_eq!(has(&l, id), (Size::Custom(300.0, 900.0), 0, 0));
        // At the end there is a page before it, however far past the end the caller counts.
        let last = l.children(Some(s)).last().unwrap().id;
        l.apply(&l.change(last, |n| choose(&mut n.style, wide)));
        for at in [l.children(Some(s)).len(), 1000, usize::MAX] {
            let (id, e) = l.create(Kind::Page, Some(s), "", at);
            l.apply(&e);
            assert_eq!(l.children(Some(s)).last().unwrap().id, id);
            assert_eq!(has(&l, id), (wide, 0, 0), "{at}");
        }
    }
}
