//! Notebooks, sections and pages. Functions here describe edits; nothing changes until `apply`.

use crate::model::*;
use crate::store::{unix_ms, Contents};
use std::collections::HashMap;

pub struct Library {
    pub nodes: HashMap<Id, Node>,
    pub settings: HashMap<String, String>,
    next_node: Id,
    next_item: Id,
    next_asset: Id,
}

const COLORS: [[u8; 3]; 8] = [
    [0x5B, 0x8D, 0xEF], [0x2E, 0xA0, 0x6B], [0xD8, 0x9B, 0x2B], [0xC2, 0x5B, 0xC9],
    [0xE0, 0x5A, 0x5A], [0x2F, 0xA7, 0xB5], [0x8B, 0x7F, 0xE8], [0x9A, 0x8C, 0x7C],
];

impl Library {
    pub fn new(c: Contents) -> Library {
        Library {
            nodes: c.nodes.into_iter().map(|n| (n.id, n)).collect(),
            settings: c.settings,
            next_node: c.next_node,
            next_item: c.next_item,
            next_asset: c.next_asset,
        }
    }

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

    pub fn set(&self, key: &str, value: String) -> Edit {
        let before = self.settings.get(key).cloned().unwrap_or_default();
        if before == value { vec![] } else { vec![Change::Setting { key: key.into(), before, after: value }] }
    }

    /// Living children in order.
    pub fn children(&self, parent: Option<Id>) -> Vec<&Node> {
        let mut v: Vec<&Node> = self.nodes.values().filter(|n| n.parent == parent && n.deleted.is_none()).collect();
        v.sort_by(|a, b| a.pos.total_cmp(&b.pos).then(a.id.cmp(&b.id)));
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
        // A new page looks like the page before it, so a chosen background carries on.
        let siblings = self.children(parent);
        let like = at.checked_sub(1).and_then(|i| siblings.get(i)).filter(|_| kind == Kind::Page);
        let n = Node {
            id,
            parent,
            kind,
            name: name.into(),
            pos: self.position(parent, at, &[]),
            level: like.map_or(0, |n| n.level),
            color: COLORS[(id as usize) % COLORS.len()],
            created: unix_ms(),
            deleted: None,
            style: like.map_or_else(|| self.default_style().for_new_page(), |n| n.style.for_new_page()),
        };
        (id, vec![self.put(n)])
    }

    pub fn default_style(&self) -> PageStyle {
        self.settings.get("page_style").map_or_else(PageStyle::default, |s| PageStyle::decode(s))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn lib() -> Library {
        let c = Contents { nodes: vec![], settings: HashMap::new(), next_node: 1, next_item: 1, next_asset: 1, recovered_stroke: false, kept_draft: None, created: true, old_copy: None };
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
}
