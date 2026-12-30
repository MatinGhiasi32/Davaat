//! Page IDs are stable and never reused. Keep these out of node rows (including
//! style): old builds leave settings with unknown keys alone. A separate key per
//! page keeps a toggle bounded even if the whole collection is starred.
use super::*;

pub(super) const STAR_PREFIX: &str = "nightink.star.v1.";
const SERIAL: &str = "nightink.star_serial.v1";
pub(crate) const RECENT: &str = "nightink.recent_pages.v1";
const LIMIT: usize = 20;

pub(super) fn positive(s: &str) -> Option<i64> {
    if s.len() > 19 || s.starts_with(['+', '0']) { return None; }
    s.parse().ok().filter(|&id| id > 0)
}

impl Library {
    pub(super) fn star_order(&self, id: Id) -> Option<i64> {
        positive(self.settings.get(&format!("{STAR_PREFIX}{id}"))?)
    }

    pub(super) fn display_row(&self, n: &Node) -> LibraryRow {
        let mut row = LibraryRow::display(n);
        row.starred = n.kind == Kind::Page && self.star_order(n.id).is_some();
        row
    }

    pub(super) fn plan_star(&self, out: &mut Vec<SettingWrite>, id: Id, starred: bool) -> Result<(), LibraryError> {
        self.checked_node(id, true)?;
        if !self.supports_page(id) { return Err(LibraryError::UnsupportedNode); }
        let key = format!("{STAR_PREFIX}{id}");
        let was_starred = match self.settings.get(&key).map(String::as_str) {
            None | Some("0") => false,
            Some(v) if positive(v).is_some() => true,
            Some(_) => return Err(LibraryError::InvalidState), // not our value; don't overwrite it
        };
        if starred == was_starred { return Ok(()); }
        // A logical serial gives a strict order even across clock changes.
        let order = if starred {
            let last = match self.settings.get(SERIAL) {
                None => 0,
                Some(v) => positive(v).ok_or(LibraryError::InvalidState)?,
            };
            let next = last.checked_add(1).ok_or(LibraryError::Budget)?;
            self.plan_setting(out, SERIAL, next.to_string())?;
            next
        } else { 0 };
        self.plan_setting(out, &key, order.to_string())
    }

    // Keep trashed IDs in the same bounded queue; only Find filters dead paths.
    pub(super) fn recent_ids(&self) -> Vec<Id> {
        let mut ids = Vec::with_capacity(LIMIT);
        if let Some(value) = self.settings.get(RECENT).filter(|v| v.len() <= MAX_LIBRARY_ROW_BYTES) {
            for id in value.split(',').filter_map(positive) {
                if !ids.contains(&id) && self.node(id).is_some_and(|n| n.kind == Kind::Page) {
                    ids.push(id);
                    if ids.len() == LIMIT { break; }
                }
            }
        }
        ids
    }

    pub(crate) fn leaving_page(&self, page: Id) -> Option<String> {
        if self.settings.get(RECENT).is_some_and(|v| v.len() > MAX_LIBRARY_ROW_BYTES) {
            return None; // don't block switching or replace an unsupported value
        }
        let ids = std::iter::once(page).chain(self.recent_ids().into_iter().filter(|&id| id != page));
        let value = ids.take(LIMIT).map(|id| id.to_string()).collect::<Vec<_>>().join(",");
        (self.settings.get(RECENT) != Some(&value)).then_some(value)
    }
}
